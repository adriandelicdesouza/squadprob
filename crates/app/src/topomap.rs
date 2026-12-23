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
    lined: std::cell::OnceCell<Arc<egui::ColorImage>>,
    size: (f32, f32),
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
                    let size = (self.data.meta.width, self.data.meta.height);
                    let img = Arc::new(img);
                    let opts = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
                    t.drawn[l] = Some(Drawn { tex: ctx.load_texture(format!("topo{l}"), img.clone(), opts), img, rev, lines: Arc::new(lines), lined: Default::default(), size, look: l, detail });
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

    /// The drawing for the 3D ground, with a key that changes when the picture does.
    pub(super) fn topo_image(&self, settings: &Settings) -> Option<(Arc<egui::ColorImage>, u32)> {
        let l = look(settings)?;
        let contours = settings.show_contours;
        self.topo.drawn[l].as_ref().map(|d| {
            let img = if contours { d.lined.get_or_init(|| Arc::new(bake(&d.img, &d.lines, d.size, d.look))).clone() } else { d.img.clone() };
            (img, topo_key(d.rev, l, contours, d.detail))
        })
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
const MINOR_FROM_ZOOM: f32 = 0.12;
/// More lines than this on screen and the ordinary ones are left out, whatever the zoom.
const MAX_LINES: usize = 60_000;

/// Draw contour lines over a map, anti-aliased at a constant width on the screen. `to_screen` maps
/// metres to screen points, `zoom` is points per metre and `clip` the visible area.
pub fn paint_contours(painter: &egui::Painter, lines: &topo::Contours, colour: egui::Color32, zoom: f32, clip: egui::Rect, to_screen: impl Fn(f32, f32) -> egui::Pos2) {
    // Project each segment once, cull it against the clip with plain comparisons (same result as
    // `Rect::intersects` on the segment's bounding box), and build the shape only if it is seen.
    let project = |l: &[f32; 4]| -> Option<[egui::Pos2; 2]> {
        let (a, b) = (to_screen(l[0], l[1]), to_screen(l[2], l[3]));
        let out = a.x.max(b.x) < clip.min.x || a.x.min(b.x) > clip.max.x || a.y.max(b.y) < clip.min.y || a.y.min(b.y) > clip.max.y;
        (!out).then_some([a, b])
    };
    let major_stroke = egui::Stroke::new(1.4, colour.gamma_multiply(0.9));
    let minor_stroke = egui::Stroke::new(0.8, colour.gamma_multiply(0.6));
    let major: Vec<egui::Shape> = lines.major.iter().filter_map(project).map(|p| egui::Shape::line_segment(p, major_stroke)).collect();
    if zoom >= MINOR_FROM_ZOOM && major.len() < MAX_LINES {
        let minor: Vec<egui::Shape> = lines.minor.iter().filter_map(project).take(MAX_LINES).map(|p| egui::Shape::line_segment(p, minor_stroke)).collect();
        painter.extend(minor);
    }
    painter.extend(major);
}

/// The picture with the contour lines painted in, for the 3D ground.
fn bake(img: &egui::ColorImage, lines: &topo::Contours, size: (f32, f32), look: usize) -> egui::ColorImage {
    let mut out = img.clone();
    let [w, h] = out.resolution();
    let (kx, ky) = (w as f32 / size.0, h as f32 / size.1);
    let c = line_color(look);
    for (set, half, alpha) in [(&lines.minor, 0.6f32, 0.55f32), (&lines.major, 1.0, 0.85)] {
        for l in set {
            let (a, b) = ([l[0] * kx, l[1] * ky], [l[2] * kx, l[3] * ky]);
            let n = ((b[0] - a[0]).hypot(b[1] - a[1]) * 2.0).ceil().max(1.0) as usize;
            for s in 0..=n {
                let t = s as f32 / n as f32;
                let (x, y) = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
                let (x0, y0) = ((x - half - 1.0).floor().max(0.0) as usize, (y - half - 1.0).floor().max(0.0) as usize);
                for j in y0..=(y + half + 1.0).ceil().max(0.0) as usize {
                    for i in x0..=(x + half + 1.0).ceil().max(0.0) as usize {
                        if i >= w || j >= h {
                            continue;
                        }
                        let d = (i as f32 + 0.5 - x).hypot(j as f32 + 0.5 - y);
                        let cover = (half + 0.5 - d).clamp(0.0, 1.0) * alpha;
                        let p = &mut out.pixels_mut()[j * w + i];
                        let mix = |from: u8, to: u8| (from as f32 + (to as f32 - from as f32) * cover) as u8;
                        *p = egui::Color32::from_rgb(mix(p.r(), c.r()), mix(p.g(), c.g()), mix(p.b(), c.b()));
                    }
                }
            }
        }
    }
    out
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
}
