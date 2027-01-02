//! The redrawn map (#174) in the app: gathers what `squadprob_core::topo` draws from, renders the
//! chosen look off the UI thread and hands it to the 2D and 3D maps. The first drawing uses the
//! heightmap that came with the match; it is drawn again once the 1 m ground, the trees and the
//! buildings have loaded.

use super::*;
use crate::assets::Job;
use crate::scenery::Plan;
use squadprob_core::{topo, water};

/// Pixels along the map's longer edge, the size of the real map pictures.
const SIDE: usize = 4096;

struct Drawn {
    img: Arc<egui::ColorImage>,
    tex: egui::TextureHandle,
    /// Which inputs it was drawn from.
    rev: u32,
    /// The contour lines, traced from the same ground; drawn at screen resolution by the 2D map.
    lines: Arc<topo::Contours>,
    /// The picture with the lines painted in, for the 3D ground: made when first wanted.
    look: usize,
    detail: u8,
}

/// How many drawings there are: one per map style but the game's picture.
const LOOKS: usize = 3;
/// The height-coloured drawing, the only one with a roads and buildings choice.
const HEIGHT_LOOK: usize = 2;

#[derive(Default)]
pub(super) struct TopoMap {
    plan: Option<Arc<Plan>>,
    /// Goes up when better inputs arrive.
    rev: u32,
    drawn: [Option<Drawn>; LOOKS],
    job: Option<(usize, u32, u8, Job<(egui::ColorImage, topo::Contours)>)>,
    /// Grades the shown drawing with the contrast and brightness settings (#310).
    grader: crate::tone::Grader,
}

/// Roads and buildings a drawing shows: 0 none, 1 roads, 2 roads and buildings. Only the height
/// colours can leave them out.
pub fn detail(settings: &Settings) -> u8 {
    if look(settings) == Some(HEIGHT_LOOK) { settings.map_detail.min(2) } else { 2 }
}

impl TopoMap {
    /// The 1 m ground, trees and buildings have loaded.
    pub(super) fn set_plan(&mut self, plan: Arc<Plan>) {
        self.plan = Some(plan);
        self.rev += 1;
    }
}

/// Which drawing a map style shows: None for the game's own picture.
pub fn look(settings: &Settings) -> Option<usize> {
    map_style(settings).checked_sub(1)
}

/// What a map is drawn from, apart from its scenery.
pub struct Source {
    pub size: (f32, f32),
    pub map: String,
    pub corners: Option<[f32; 4]>,
    /// The game's picture as it came, before `tone` lifts it.
    pub picture: Option<Arc<image::RgbaImage>>,
    /// The heightmap, used when the scenery has no finer ground.
    pub heights: Option<(Vec<f32>, usize, usize)>,
    pub roads: Arc<squadprob_core::roads::Roads>,
    /// The playable area's box in metres, for the height colours.
    pub playable: Option<[f32; 4]>,
    /// The playable border polygon in metres, used to cull out-of-bounds contours and features (#434).
    pub border: Vec<(f32, f32)>,
}

/// The box round a playable border.
pub fn border_box(border: &[(f32, f32)]) -> Option<[f32; 4]> {
    if border.len() < 3 {
        return None;
    }
    Some(border.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, (x, y)| [b[0].min(*x), b[1].min(*y), b[2].max(*x), b[3].max(*y)]))
}

impl Source {
    /// Draw the map in a `look` (see `look`), and trace its contour lines. Takes seconds: call it off
    /// the UI thread. The lines are not in the picture: they are drawn on top at screen resolution.
    pub fn draw(&self, plan: &Plan, look: usize, detail: u8) -> (egui::ColorImage, topo::Contours) {
        let (w, h) = self.size;
        let picture = self.picture.as_ref().map(|p| (p.as_raw().as_slice(), p.width() as usize, p.height() as usize));
        let heights = plan.ground.as_ref().or(self.heights.as_ref()).map(|(v, a, b)| (v.as_slice(), *a, *b));
        let wet = picture.zip(self.corners).and_then(|(p, c)| water::find(&self.map, p, heights, c));
        let topo_roads = topo::roads_from(&self.roads, picture, w, h);
        let scene = topo::Scene {
            width: w,
            height: h,
            picture,
            heights,
            water: wet.as_deref().map(|m| (m, water::RES)),
            trees: &plan.trees,
            buildings: if detail >= 2 { &plan.buildings } else { &[] },
            roads: if detail >= 1 { &topo_roads } else { &[] },
            paved: if detail >= 1 { &self.roads.paved } else { &[] },
            playable: if look == HEIGHT_LOOK { self.playable } else { None },
            border: &self.border,
            slope_limit: squadprob_core::rules::Config::default().slope_limit,
        };
        let (px, pw, ph) = topo::render(&scene, SIDE, [&topo::DAY, &topo::NIGHT, &topo::HEIGHT][look]);
        (egui::ColorImage::from_rgba_unmultiplied([pw, ph], &px), topo::contour_lines(&scene))
    }
}

impl Live {
    /// Start or collect the drawing the chosen style needs.
    pub(super) fn update_topo(&mut self, ctx: &egui::Context, settings: &Settings) {
        let t = &mut self.topo;
        if let Some((l, rev, detail, r)) = t.job.as_mut().and_then(|(l, rev, d, j)| j.take().map(|r| (*l, *rev, *d, r))) {
            t.job = None;
            match r {
                Ok((img, lines)) => {
                    let img = Arc::new(img);
                    let opts = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
                    t.drawn[l] = Some(Drawn { tex: ctx.load_texture(format!("topo{l}"), img.clone(), opts), img, rev, lines: Arc::new(lines), look: l, detail });
                }
                Err(e) => self.notice = Some(format!("Couldn't draw the map: {e}")),
            }
        }
        let Some(l) = look(settings) else { return };
        if let Some(d) = &t.drawn[l] {
            if let Some(g) = t.grader.poll(ctx, &d.img, (settings.map_contrast, settings.ground_brightness)) {
                let opts = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
                d.tex.clone().set(g, opts);
            }
        }
        let detail = detail(settings);
        if t.job.is_some() || t.drawn[l].as_ref().is_some_and(|d| d.rev == t.rev && d.detail == detail) {
            return;
        }
        let d = &self.data;
        let plan = t.plan.clone();
        let from = Source {
            size: (d.meta.width, d.meta.height),
            map: d.meta.map_id.clone(),
            corners: d.meta.world_corners,
            picture: d.picture.clone(),
            // the plan's ground is finer than the heightmap that came with the match
            heights: if plan.as_ref().is_some_and(|p| p.ground.is_some()) { None } else { d.heights.clone() },
            roads: d.roads.clone(),
            playable: border_box(&d.layer.border),
            border: d.layer.border.clone(),
        };
        let job = Job::spawn("topo", ctx, move || Ok(from.draw(plan.as_deref().unwrap_or(&Plan::default()), l, detail)));
        t.job = Some((l, t.rev, detail, job));
    }

    /// Regrade the 2D picture (and the 3D minimap inset) when contrast or brightness changed (#276).
    pub(super) fn grade_minimap(&mut self, ctx: &egui::Context, settings: &Settings) {
        let want = (settings.map_contrast, settings.ground_brightness);
        if want == self.minimap_grade {
            return;
        }
        self.minimap_grade = want;
        if let (Some(img), Some(t)) = (&self.data.minimap, &mut self.minimap_tex) {
            let opts = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
            t.set(crate::tone::grade(img, want.0, want.1), opts);
        }
        ctx.request_repaint();
    }

    /// The picture under everything else on the 2D map.
    pub(super) fn base_texture(&self, settings: &Settings) -> Option<&egui::TextureHandle> {
        look(settings).and_then(|l| self.topo.drawn[l].as_ref()).map(|d| &d.tex).or(self.minimap_tex.as_ref())
    }

    /// The drawing for the 3D ground, with a key that changes when the picture does. The contour
    /// lines are not in it: the 3D shader draws them from the heights (#444).
    pub(super) fn topo_image(&self, settings: &Settings) -> Option<(Arc<egui::ColorImage>, u32)> {
        let l = look(settings)?;
        self.topo.drawn[l].as_ref().map(|d| (d.img.clone(), topo_key(d.rev, l, false, d.detail)))
    }

    /// The 3D ground's contour lines: the shader's level step and colour; none when switched off.
    pub(super) fn contour_style(&self, settings: &Settings, v3: &crate::view3d::View3d) -> Option<crate::view3d::ContourStyle> {
        let l = look(settings).filter(|_| settings.show_contours)?;
        let d = self.topo.drawn[l].as_ref()?;
        let c = line_color(d.look);
        Some(crate::view3d::ContourStyle { step: v3.contour_step(), rgb: [c.r(), c.g(), c.b()] })
    }

    /// The summit heights to label over the 2D map (lines carrying them) and their colour; none when
    /// switched off or when the map is not topographic.
    pub(super) fn spot_heights(&self, settings: &Settings) -> Option<(Arc<topo::Contours>, egui::Color32)> {
        let l = look(settings).filter(|_| settings.show_spot_heights)?;
        self.topo.drawn[l].as_ref().map(|d| (d.lines.clone(), line_color(d.look)))
    }

    /// The index labels and hollow ticks to draw with the contour lines, and their colour; none when
    /// either the lines or the labels are switched off (#507).
    pub(super) fn contour_labels(&self, settings: &Settings) -> Option<(Arc<topo::Contours>, egui::Color32)> {
        let l = look(settings).filter(|_| settings.show_contours && settings.show_contour_labels)?;
        self.topo.drawn[l].as_ref().map(|d| (d.lines.clone(), line_color(d.look)))
    }

    /// The contour lines to draw over the 2D map, and their colour; none when switched off.
    pub(super) fn contour_lines(&self, settings: &Settings) -> Option<(Arc<topo::Contours>, egui::Color32)> {
        let l = look(settings).filter(|_| settings.show_contours)?;
        self.topo.drawn[l].as_ref().map(|d| (d.lines.clone(), line_color(d.look)))
    }
}

/// The colour of a look's contour lines.
pub fn line_color(look: usize) -> egui::Color32 {
    let [r, g, b] = [&topo::DAY, &topo::NIGHT, &topo::HEIGHT][look].contour_rgb();
    egui::Color32::from_rgb(r, g, b)
}

/// Screen points per metre below which the ordinary lines are left out: they would only be a haze.
const MINOR_FROM_ZOOM: f32 = 0.16;
/// Hard cap on contour segments emitted into one 2D frame mesh so zoomed-out hilly maps stay fast (#432).
const MAX_SCREEN_SEGMENTS: usize = 16_000;
/// Spatial tile grid dimension for fast viewport culling of contour segments (#432).
const TILES: usize = 16;
/// Segments shorter than this many screen points are invisible dust and skipped while zoomed out.
const MIN_SEG_PX: f32 = 0.75;

#[derive(Clone, Copy)]
struct Seg {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    /// Unit perpendicular normal in world (and screen, up to uniform scale) space.
    nx: f32,
    ny: f32,
    /// Segment length in world metres.
    len: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LinesKey {
    major_ptr: usize,
    major_len: usize,
    minor_ptr: usize,
    minor_len: usize,
    sample: [u32; 4],
}

impl LinesKey {
    fn of(lines: &topo::Contours) -> Self {
        let s = lines.major.first().or_else(|| lines.minor.first()).copied().unwrap_or([0.0; 4]);
        Self {
            major_ptr: lines.major.as_ptr() as usize,
            major_len: lines.major.len(),
            minor_ptr: lines.minor.as_ptr() as usize,
            minor_len: lines.minor.len(),
            sample: s.map(f32::to_bits),
        }
    }
}

struct ContourIndex {
    key: LinesKey,
    min_x: f32,
    min_y: f32,
    inv_tx: f32,
    inv_ty: f32,
    major: Vec<Vec<Seg>>,
    minor: Vec<Vec<Seg>>,
}

impl ContourIndex {
    fn build(lines: &topo::Contours) -> Self {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for l in lines.major.iter().chain(&lines.minor) {
            min_x = min_x.min(l[0]).min(l[2]);
            min_y = min_y.min(l[1]).min(l[3]);
            max_x = max_x.max(l[0]).max(l[2]);
            max_y = max_y.max(l[1]).max(l[3]);
        }
        if !min_x.is_finite() {
            min_x = 0.0;
            min_y = 0.0;
            max_x = 1.0;
            max_y = 1.0;
        }
        let span_x = (max_x - min_x).max(1.0);
        let span_y = (max_y - min_y).max(1.0);
        let inv_tx = TILES as f32 / span_x;
        let inv_ty = TILES as f32 / span_y;
        let mut major = vec![Vec::new(); TILES * TILES];
        let mut minor = vec![Vec::new(); TILES * TILES];
        let insert = |src: &[[f32; 4]], dst: &mut [Vec<Seg>]| {
            for l in src {
                let dx = l[2] - l[0];
                let dy = l[3] - l[1];
                let len = dx.hypot(dy);
                if len < 1e-4 {
                    continue;
                }
                let seg = Seg { x0: l[0], y0: l[1], x1: l[2], y1: l[3], nx: -dy / len, ny: dx / len, len };
                let cx = (l[0] + l[2]) * 0.5;
                let cy = (l[1] + l[3]) * 0.5;
                let tx = (((cx - min_x) * inv_tx).floor() as isize).clamp(0, (TILES - 1) as isize) as usize;
                let ty = (((cy - min_y) * inv_ty).floor() as isize).clamp(0, (TILES - 1) as isize) as usize;
                dst[ty * TILES + tx].push(seg);
            }
        };
        insert(&lines.major, &mut major);
        insert(&lines.minor, &mut minor);
        Self { key: LinesKey::of(lines), min_x, min_y, inv_tx, inv_ty, major, minor }
    }

    fn tile_range(&self, wx0: f32, wy0: f32, wx1: f32, wy1: f32) -> (usize, usize, usize, usize) {
        let tx0 = (((wx0 - self.min_x) * self.inv_tx).floor() as isize - 1).clamp(0, (TILES - 1) as isize) as usize;
        let tx1 = (((wx1 - self.min_x) * self.inv_tx).ceil() as isize + 1).clamp(0, (TILES - 1) as isize) as usize;
        let ty0 = (((wy0 - self.min_y) * self.inv_ty).floor() as isize - 1).clamp(0, (TILES - 1) as isize) as usize;
        let ty1 = (((wy1 - self.min_y) * self.inv_ty).ceil() as isize + 1).clamp(0, (TILES - 1) as isize) as usize;
        (tx0, tx1, ty0, ty1)
    }
}

struct MeshCache {
    index_key: LinesKey,
    colour: egui::Color32,
    zoom_bits: u32,
    /// Origin `(ox, oy)` at which `mesh` vertices were built.
    origin: (f32, f32),
    /// Padded screen clip rect that `mesh` covers at `origin`.
    built_clip: egui::Rect,
    mesh: Arc<egui::Mesh>,
}

struct ContourCaches {
    indices: Vec<Arc<ContourIndex>>,
    mesh: Option<MeshCache>,
}

static CONTOUR_CACHE: std::sync::LazyLock<parking_lot::Mutex<ContourCaches>> =
    std::sync::LazyLock::new(|| parking_lot::Mutex::new(ContourCaches { indices: Vec::new(), mesh: None }));

fn index_for(lines: &topo::Contours) -> Arc<ContourIndex> {
    let key = LinesKey::of(lines);
    let mut guard = CONTOUR_CACHE.lock();
    if let Some(pos) = guard.indices.iter().position(|idx| idx.key == key) {
        let found = guard.indices.remove(pos);
        guard.indices.push(found.clone());
        return found;
    }
    drop(guard);
    let built = Arc::new(ContourIndex::build(lines));
    let mut guard = CONTOUR_CACHE.lock();
    if guard.indices.len() >= 4 {
        guard.indices.remove(0);
    }
    guard.indices.push(built.clone());
    built
}

fn push_quad(mesh: &mut egui::Mesh, ax: f32, ay: f32, bx: f32, by: f32, nx: f32, ny: f32, half_w: f32, col: egui::Color32) {
    let (ox, oy) = (nx * half_w, ny * half_w);
    let base = mesh.vertices.len() as u32;
    let uv = egui::epaint::WHITE_UV;
    mesh.vertices.push(egui::epaint::Vertex { pos: egui::Pos2::new(ax - ox, ay - oy), uv, color: col });
    mesh.vertices.push(egui::epaint::Vertex { pos: egui::Pos2::new(ax + ox, ay + oy), uv, color: col });
    mesh.vertices.push(egui::epaint::Vertex { pos: egui::Pos2::new(bx + ox, by + oy), uv, color: col });
    mesh.vertices.push(egui::epaint::Vertex { pos: egui::Pos2::new(bx - ox, by - oy), uv, color: col });
    mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Build one `egui::Mesh` of visible contour quads for the given affine screen transform.
fn build_contour_mesh(idx: &ContourIndex, colour: egui::Color32, zoom: f32, sx: f32, sy: f32, ox: f32, oy: f32, clip: egui::Rect) -> egui::Mesh {
    let inv_sx = if sx.abs() > 1e-6 { 1.0 / sx } else { 0.0 };
    let inv_sy = if sy.abs() > 1e-6 { 1.0 / sy } else { 0.0 };
    let wx_a = (clip.min.x - ox) * inv_sx;
    let wx_b = (clip.max.x - ox) * inv_sx;
    let wy_a = (clip.min.y - oy) * inv_sy;
    let wy_b = (clip.max.y - oy) * inv_sy;
    let (wx0, wx1) = (wx_a.min(wx_b), wx_a.max(wx_b));
    let (wy0, wy1) = (wy_a.min(wy_b), wy_a.max(wy_b));
    let (tx0, tx1, ty0, ty1) = idx.tile_range(wx0, wy0, wx1, wy1);

    // Count candidate segments in visible tiles first so we can apply an even stride if > budget.
    let mut major_est = 0usize;
    let mut minor_est = 0usize;
    let want_minor = zoom >= MINOR_FROM_ZOOM;
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            let t = ty * TILES + tx;
            major_est += idx.major[t].len();
            if want_minor {
                minor_est += idx.minor[t].len();
            }
        }
    }

    let major_stride = (major_est / MAX_SCREEN_SEGMENTS).max(1);
    let cap_verts = (major_est.min(MAX_SCREEN_SEGMENTS) + if want_minor { minor_est.min(MAX_SCREEN_SEGMENTS / 2) } else { 0 }) * 4;
    let mut mesh = egui::Mesh::default();
    mesh.vertices.reserve(cap_verts);
    mesh.indices.reserve(cap_verts / 4 * 6);

    let min_world_len = if zoom > 1e-5 { MIN_SEG_PX / zoom } else { 0.0 };
    let major_col = colour.gamma_multiply(0.88);
    let minor_col = colour.gamma_multiply(0.52);

    let mut emitted = 0usize;
    // Draw minor contours first so major lines sit crisply on top.
    if want_minor && major_est < MAX_SCREEN_SEGMENTS {
        let minor_budget = MAX_SCREEN_SEGMENTS.saturating_sub(major_est.min(MAX_SCREEN_SEGMENTS / 2));
        let minor_stride = (minor_est / minor_budget.max(1)).max(1);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                for (k, seg) in idx.minor[ty * TILES + tx].iter().enumerate() {
                    if k % minor_stride != 0 || seg.len < min_world_len {
                        continue;
                    }
                    let (ax, ay) = (seg.x0 * sx + ox, seg.y0 * sy + oy);
                    let (bx, by) = (seg.x1 * sx + ox, seg.y1 * sy + oy);
                    if ax.max(bx) < clip.min.x || ax.min(bx) > clip.max.x || ay.max(by) < clip.min.y || ay.min(by) > clip.max.y {
                        continue;
                    }
                    push_quad(&mut mesh, ax, ay, bx, by, seg.nx, seg.ny, 0.45, minor_col);
                    emitted += 1;
                    if emitted >= minor_budget {
                        break;
                    }
                }
                if emitted >= minor_budget {
                    break;
                }
            }
            if emitted >= minor_budget {
                break;
            }
        }
    }

    let mut major_emitted = 0usize;
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            for (k, seg) in idx.major[ty * TILES + tx].iter().enumerate() {
                if k % major_stride != 0 || seg.len < min_world_len * 0.7 {
                    continue;
                }
                let (ax, ay) = (seg.x0 * sx + ox, seg.y0 * sy + oy);
                let (bx, by) = (seg.x1 * sx + ox, seg.y1 * sy + oy);
                if ax.max(bx) < clip.min.x || ax.min(bx) > clip.max.x || ay.max(by) < clip.min.y || ay.min(by) > clip.max.y {
                    continue;
                }
                push_quad(&mut mesh, ax, ay, bx, by, seg.nx, seg.ny, 0.75, major_col);
                major_emitted += 1;
                if major_emitted >= MAX_SCREEN_SEGMENTS {
                    return mesh;
                }
            }
        }
    }
    mesh
}

/// The label of a summit spot height: whole metres.
pub fn spot_label(h: f32) -> String {
    format!("{} m", h.round() as i32)
}

/// The label of a saddle or pass spot height: whole metres with a pass glyph (#535).
pub fn saddle_label(h: f32) -> String {
    format!(")( {}", spot_label(h))
}

/// Draws a small `)(` pass glyph centred on `p` (#535).
pub fn paint_pass_glyph(painter: &egui::Painter, p: egui::Pos2, colour: egui::Color32) {
    let stroke = egui::Stroke::new(1.2, colour);
    for side in [-1.0f32, 1.0] {
        let pts = [
            p + egui::vec2(side * 3.0, -3.5),
            p + egui::vec2(side * 1.3, 0.0),
            p + egui::vec2(side * 3.0, 3.5),
        ];
        painter.add(egui::Shape::line(pts.to_vec(), stroke));
    }
}

/// Label the major summits with a dot and their height (#460), and major saddles/passes with a
/// pass glyph and their height (#535). Only those inside `clip` are drawn.
pub fn paint_spot_heights(painter: &egui::Painter, lines: &topo::Contours, colour: egui::Color32, clip: egui::Rect, to_screen: impl Fn(f32, f32) -> egui::Pos2) {
    let wide = clip.expand(40.0);
    for s in &lines.peaks {
        let p = to_screen(s.x, s.y);
        if !wide.contains(p) {
            continue;
        }
        painter.circle_filled(p, 2.0, colour);
        painter.text(p + egui::vec2(4.0, -2.0), egui::Align2::LEFT_BOTTOM, spot_label(s.h), egui::FontId::proportional(10.5), colour);
    }
    for s in &lines.saddles {
        let p = to_screen(s.x, s.y);
        if !wide.contains(p) {
            continue;
        }
        paint_pass_glyph(painter, p, colour);
        painter.text(p + egui::vec2(5.0, -2.0), egui::Align2::LEFT_BOTTOM, spot_label(s.h), egui::FontId::proportional(10.5), colour);
    }
}

/// Screen points per metre below which hollow ticks are left out: they would only be a haze.
const TICKS_FROM_ZOOM: f32 = 0.1;
/// Screen points per metre below which index labels are left out: they would crowd each other.
const LABELS_FROM_ZOOM: f32 = 0.25;

/// Tick the hollows and write the height along the index contour lines (#507). Only what is inside
/// `clip` is drawn, and nothing at all when zoomed far out. `zoom` is points per metre.
pub fn paint_contour_labels(painter: &egui::Painter, lines: &topo::Contours, colour: egui::Color32, zoom: f32, clip: egui::Rect, to_screen: impl Fn(f32, f32) -> egui::Pos2) {
    let wide = clip.expand(40.0);
    if zoom >= TICKS_FROM_ZOOM {
        let stroke = egui::Stroke::new(0.9, colour.gamma_multiply(0.85));
        for t in &lines.depressions {
            let (a, b) = (to_screen(t[0], t[1]), to_screen(t[2], t[3]));
            if wide.contains(a) || wide.contains(b) {
                painter.line_segment([a, b], stroke);
            }
        }
    }
    if zoom < LABELS_FROM_ZOOM {
        return;
    }
    let halo = if colour.r() as u32 + colour.g() as u32 + colour.b() as u32 > 384 { egui::Color32::from_black_alpha(180) } else { egui::Color32::from_white_alpha(190) };
    for l in &lines.index_labels {
        let p = to_screen(l.x, l.y);
        if !wide.contains(p) {
            continue;
        }
        let galley = painter.layout_no_wrap(spot_label(l.elev_m), egui::FontId::proportional(10.0), colour);
        // text turns about its top left corner: put the middle of it on the line
        let (s, c) = l.angle_rad.sin_cos();
        let half = galley.size() * 0.5;
        let at = p - egui::vec2(c * half.x - s * half.y, s * half.x + c * half.y);
        for d in [egui::vec2(1.0, 0.0), egui::vec2(-1.0, 0.0), egui::vec2(0.0, 1.0), egui::vec2(0.0, -1.0)] {
            let mut sh = egui::epaint::TextShape::new(at + d, galley.clone(), halo);
            sh.override_text_color = Some(halo);
            painter.add(sh.with_angle(l.angle_rad));
        }
        painter.add(egui::epaint::TextShape::new(at, galley, colour).with_angle(l.angle_rad));
    }
}

/// Draw contour lines over a 2D map as one cached GPU mesh (#432). `to_screen` maps metres to
/// screen points (affine scale + offset), `zoom` is points per metre and `clip` the visible area.
pub fn paint_contours(painter: &egui::Painter, lines: &topo::Contours, colour: egui::Color32, zoom: f32, clip: egui::Rect, to_screen: impl Fn(f32, f32) -> egui::Pos2) {
    if lines.major.is_empty() && lines.minor.is_empty() {
        return;
    }
    let p0 = to_screen(0.0, 0.0);
    let px = to_screen(1000.0, 0.0);
    let py = to_screen(0.0, 1000.0);
    let sx = (px.x - p0.x) * 0.001;
    let sy = (py.y - p0.y) * 0.001;
    let (ox, oy) = (p0.x, p0.y);
    let idx = index_for(lines);
    let zoom_bits = zoom.to_bits();

    // Fast path: reuse cached mesh directly if stationary, or translate if panned inside the padded margin.
    {
        let guard = CONTOUR_CACHE.lock();
        if let Some(c) = &guard.mesh {
            if c.index_key == idx.key && c.colour == colour && c.zoom_bits == zoom_bits {
                let dx = ox - c.origin.0;
                let dy = oy - c.origin.1;
                if dx.abs() < 1e-3 && dy.abs() < 1e-3 && c.built_clip.contains_rect(clip) {
                    if !c.mesh.is_empty() {
                        painter.add(egui::Shape::Mesh(c.mesh.clone()));
                    }
                    return;
                }
                // Shifted viewport in built-mesh coordinates: still inside the padded build rect?
                let shifted = clip.translate(egui::Vec2::new(-dx, -dy));
                if c.built_clip.contains_rect(shifted) {
                    if !c.mesh.is_empty() {
                        let mut moved = (*c.mesh).clone();
                        let delta = egui::Vec2::new(dx, dy);
                        for v in &mut moved.vertices {
                            v.pos += delta;
                        }
                        painter.add(egui::Shape::Mesh(Arc::new(moved)));
                    }
                    return;
                }
            }
        }
    }

    // Build with a 25% viewport margin so short pans reuse the mesh without re-culling.
    let pad = clip.size() * 0.25;
    let padded = clip.expand2(pad);
    let mesh = Arc::new(build_contour_mesh(&idx, colour, zoom, sx, sy, ox, oy, padded));
    if !mesh.is_empty() {
        painter.add(egui::Shape::Mesh(mesh.clone()));
    }
    CONTOUR_CACHE.lock().mesh = Some(MeshCache {
        index_key: idx.key,
        colour,
        zoom_bits,
        origin: (ox, oy),
        built_clip: padded,
        mesh,
    });
}

/// The 3D overlay's cache key: changes whenever the drawing does (inputs, style, contour lines or
/// roads and buildings). Each is a digit of its own, so no two drawings share a key.
fn topo_key(rev: u32, look: usize, contours: bool, detail: u8) -> u32 {
    let (look, detail) = (look as u32 % LOOKS as u32, u32::from(detail.min(2)));
    rev.wrapping_mul(LOOKS as u32 * 6).wrapping_add(look * 6 + u32::from(contours) * 3 + detail)
}

#[cfg(test)]
mod tests {
    use super::{topo_key, LOOKS};

    #[test]
    fn redrawn_texture_grade_follows_settings() {
        use std::sync::Arc;
        let ctx = egui::Context::default();
        let img = Arc::new(egui::ColorImage::new([2, 2], vec![egui::Color32::from_rgb(180, 90, 40); 4]));
        let mut g = crate::tone::Grader::default();
        let mut get = |want| {
            for _ in 0..500 {
                if let Some(i) = g.poll(&ctx, &img, want) {
                    return i;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("never graded")
        };
        assert!(Arc::ptr_eq(&get((1.0, 1.0)), &img));
        assert_eq!(get((1.5, 0.7)).pixels(), crate::tone::grade(&img, 1.5, 0.7).pixels());
    }

    #[test]
    fn key_changes_when_contours_toggle() {
        for rev in [0, 1, 7] {
            for look in 0..LOOKS {
                assert_ne!(topo_key(rev, look, false, 2), topo_key(rev, look, true, 2));
            }
        }
    }

    #[test]
    fn every_drawing_has_its_own_key() {
        let mut keys = std::collections::HashSet::new();
        for rev in 0..5 {
            for look in 0..LOOKS {
                for contours in [false, true] {
                    for detail in 0..3 {
                        assert!(keys.insert(topo_key(rev, look, contours, detail)), "{rev} {look} {contours} {detail}");
                    }
                }
            }
        }
    }

    #[test]
    fn contour_mesh_culls_and_bounds_segments() {
        let mut lines = squadprob_core::topo::Contours::default();
        // 50,000 segments spread across 4000x4000 m
        for k in 0..50_000usize {
            let x = (k % 250) as f32 * 16.0;
            let y = (k / 250) as f32 * 20.0;
            lines.major.push([x, y, x + 10.0, y + 6.0]);
        }
        let idx = super::ContourIndex::build(&lines);
        let clip = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(800.0, 600.0));
        // Zoomed in: only a small corner fits in the viewport, so far fewer than 50,000 quads are emitted
        let mesh_in = super::build_contour_mesh(&idx, egui::Color32::WHITE, 1.0, 1.0, 1.0, 0.0, 0.0, clip);
        assert!(!mesh_in.is_empty());
        assert!(mesh_in.vertices.len() / 4 < 4_000, "spatial cull missed: {} quads", mesh_in.vertices.len() / 4);
        assert_eq!(mesh_in.indices.len(), mesh_in.vertices.len() / 4 * 6);
        // Zoomed all the way out: capped at MAX_SCREEN_SEGMENTS
        let mesh_out = super::build_contour_mesh(&idx, egui::Color32::WHITE, 0.2, 0.2, 0.2, 0.0, 0.0, clip);
        assert!(mesh_out.vertices.len() / 4 <= super::MAX_SCREEN_SEGMENTS);
    }

    #[test]
    fn spot_heights_read_in_whole_metres() {
        assert_eq!(super::spot_label(141.6), "142 m");
        assert_eq!(super::spot_label(98.2), "98 m");
        assert_eq!(super::saddle_label(112.4), ")( 112 m");
    }

    #[test]
    fn paint_spot_heights_draws_peaks_and_saddles() {
        let ctx = egui::Context::default();
        let lines = squadprob_core::topo::Contours {
            peaks: vec![squadprob_core::topo::Spot { x: 100.0, y: 100.0, h: 142.0 }],
            saddles: vec![squadprob_core::topo::Spot { x: 200.0, y: 150.0, h: 112.0 }],
            ..Default::default()
        };
        let clip = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(400.0, 400.0));
        let mut out = ctx.run_ui(Default::default(), |ui| {
            super::paint_spot_heights(ui.painter(), &lines, egui::Color32::WHITE, clip, |x, y| egui::Pos2::new(x, y));
        });
        assert!(!out.shapes.is_empty());
        out.textures_delta.clear();
    }

    #[test]
    fn paint_contours_reuses_cached_mesh_when_stationary_and_panning() {
        use std::sync::Arc;
        let ctx = egui::Context::default();
        let lines = squadprob_core::topo::Contours {
            major: vec![[100.0, 100.0, 200.0, 150.0], [300.0, 200.0, 400.0, 250.0]],
            minor: vec![[120.0, 120.0, 180.0, 140.0]],
            ..Default::default()
        };
        let clip = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(800.0, 600.0));
        // Frame 1: builds cache
        ctx.run_ui(Default::default(), |ui| {
            super::paint_contours(ui.painter(), &lines, egui::Color32::WHITE, 0.5, clip, |x, y| egui::Pos2::new(x * 0.5, y * 0.5));
        }).textures_delta.clear();
        let first_ptr = super::CONTOUR_CACHE.lock().mesh.as_ref().map(|c| Arc::as_ptr(&c.mesh));
        assert!(first_ptr.is_some());
        // Frame 2: identical transform reuses exact cached Arc<Mesh>
        ctx.run_ui(Default::default(), |ui| {
            super::paint_contours(ui.painter(), &lines, egui::Color32::WHITE, 0.5, clip, |x, y| egui::Pos2::new(x * 0.5, y * 0.5));
        }).textures_delta.clear();
        let second_ptr = super::CONTOUR_CACHE.lock().mesh.as_ref().map(|c| Arc::as_ptr(&c.mesh));
        assert_eq!(first_ptr, second_ptr);
        // Frame 3: small pan within 25% margin translates without replacing cache entry
        ctx.run_ui(Default::default(), |ui| {
            super::paint_contours(ui.painter(), &lines, egui::Color32::WHITE, 0.5, clip, |x, y| egui::Pos2::new(x * 0.5 + 30.0, y * 0.5 + 20.0));
        }).textures_delta.clear();
        let third_ptr = super::CONTOUR_CACHE.lock().mesh.as_ref().map(|c| Arc::as_ptr(&c.mesh));
        assert_eq!(first_ptr, third_ptr);
    }
}
