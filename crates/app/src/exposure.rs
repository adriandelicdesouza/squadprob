//! Exposure tool (#120): hover the map to see where that spot can be seen from, click to place a
//! reference point that keeps its shading. Sight is checked over the terrain plus the buildings and
//! trees of the 3D view (#102), from a standing eye (1.8 m) at both ends, out to the chosen range.
//! Placed points are saved with the match; the shading is the same in 2D and 3D.

use super::*;
use squadprob_core::sight::Sight;
use squadprob_core::viewshed::{viewshed, Surface, ViewParams, Viewshed};

/// Ranges offered in the tool's pick list (m).
pub const RANGES: [f32; 5] = [300.0, 600.0, 1000.0, 1500.0, 2500.0];
pub const EYE_M: f32 = 1.8;
/// Shading for cells that see a placed point, and the point under the cursor.
const PLACED_RGB: [u8; 3] = [255, 112, 40];
const HOVER_RGB: [u8; 3] = [70, 200, 255];
/// A click this close (screen px) to a placed point removes it.
pub const HIT_PX: f32 = 12.0;

/// Surface cell (m): 2 m, coarser on very large maps so the grid stays near 2048 cells a side.
pub fn surface_cell(width: f32, height: f32) -> f32 {
    (width.max(height) / 2048.0).max(2.0)
}

/// The sight surface's ground, taken from the 3D view's terrain mesh (Adrian: sightlines always
/// come from the 3D scene), before the buildings and trees are added.
pub fn surface_3d(width: f32, height: f32, heights: Option<(&[f32], usize, usize)>) -> Surface {
    surface_of(&crate::view3d::Ground::new(width, height, heights))
}

/// The same from a ground that is already built.
pub fn surface_of(g: &crate::view3d::Ground) -> Surface {
    Surface::from_fn(g.w, g.h, surface_cell(g.w, g.h), g.base, |x, y| g.at(x, y))
}

pub struct Exposure {
    pub range: f32,
    pub(super) surface: Option<Arc<Surface>>,
    /// Bumps when the surface changes (the buildings and trees arrived).
    pub(super) surface_rev: u64,
    /// The surface includes buildings and trees.
    pub with_scenery: bool,
    /// Waiting for the 3D buildings and trees before anything is shaded.
    pub loading: bool,
    /// The exposure grid over the 3D scene (#159): being computed, and the surface it was made from.
    grid_job: Option<crate::assets::Job<Vec<u8>>>,
    grid_rev: u64,
    placed: Vec<Viewshed>,
    placed_key: Option<(Vec<(f32, f32)>, Vec<u32>, u32, u64)>,
    hover: Option<Viewshed>,
    hover_elev: f32,
    hover_key: Option<((f32, f32), u32, u32, u64)>,
    /// The composed shading: RGBA, size, extent on the map, and a counter that moves on change.
    pub img: Vec<u8>,
    pub img_w: usize,
    pub img_h: usize,
    pub img_rect: [f32; 4],
    pub rev: u64,
    tex: Option<(egui::TextureHandle, u64)>,
}

impl Default for Exposure {
    fn default() -> Self {
        Exposure {
            range: 1000.0,
            surface: None,
            surface_rev: 0,
            with_scenery: false,
            loading: false,
            grid_job: None,
            grid_rev: 0,
            placed: Vec::new(),
            placed_key: None,
            hover: None,
            hover_elev: 0.0,
            hover_key: None,
            img: Vec::new(),
            img_w: 0,
            img_h: 0,
            img_rect: [0.0; 4],
            rev: 0,
            tex: None,
        }
    }
}

impl Exposure {
    /// Use a surface with the buildings and trees from now on.
    pub fn set_surface(&mut self, s: Surface) {
        self.surface = Some(Arc::new(s));
        self.surface_rev += 1;
        self.with_scenery = true;
    }

    /// The sight surface and its revision, once it is in.
    pub fn surface(&self) -> Option<(Arc<Surface>, u64)> {
        self.surface.clone().map(|s| (s, self.surface_rev))
    }

    pub fn has_image(&self) -> bool {
        self.img_w > 0 && self.img_h > 0
    }

    /// Share of the ground in range that sees the point under the cursor.
    pub fn hover_share(&self) -> Option<f32> {
        self.hover.as_ref().map(|v| v.share())
    }

    fn params(&self, fine: bool, s: &Surface, eye_ref: f32) -> ViewParams {
        let cell = (self.range / 300.0).clamp(2.0, 8.0);
        if fine {
            ViewParams { eye_ref, eye_obs: EYE_M, range: self.range, cell, step: s.cell }
        } else {
            ViewParams { eye_ref, eye_obs: EYE_M, range: self.range, cell: cell * 2.0, step: (s.cell * 2.0).max(cell) }
        }
    }

    fn clear_image(&mut self) {
        if self.has_image() {
            self.img.clear();
            self.img_w = 0;
            self.img_h = 0;
            self.rev += 1;
        }
    }

    /// Shade every cell of the union of the viewsheds: orange where a placed point is seen (deeper
    /// where several are), blue where the hovered point is, dimmed where in range but hidden.
    fn compose(&mut self) {
        let all: Vec<&Viewshed> = self.placed.iter().chain(self.hover.iter()).collect();
        if all.is_empty() {
            self.clear_image();
            return;
        }
        let cell = all.iter().map(|v| v.cell).fold(f32::MAX, f32::min);
        let x0 = all.iter().map(|v| v.x0).fold(f32::MAX, f32::min);
        let y0 = all.iter().map(|v| v.y0).fold(f32::MAX, f32::min);
        let x1 = all.iter().map(|v| v.x0 + v.w as f32 * v.cell).fold(f32::MIN, f32::max);
        let y1 = all.iter().map(|v| v.y0 + v.h as f32 * v.cell).fold(f32::MIN, f32::max);
        let w = (((x1 - x0) / cell).ceil() as usize).clamp(1, 4096);
        let h = (((y1 - y0) / cell).ceil() as usize).clamp(1, 4096);
        let mut img = vec![0u8; w * h * 4];
        let in_range = |v: &Viewshed, x: f32, y: f32| (x - v.at.0).powi(2) + (y - v.at.1).powi(2) <= v.range * v.range;
        for j in 0..h {
            let y = y0 + (j as f32 + 0.5) * cell;
            for i in 0..w {
                let x = x0 + (i as f32 + 0.5) * cell;
                let placed = self.placed.iter().filter(|v| v.seen_at(x, y)).count();
                let hover = self.hover.as_ref().is_some_and(|v| v.seen_at(x, y));
                let ranged = all.iter().any(|v| in_range(v, x, y));
                let px = &mut img[(j * w + i) * 4..(j * w + i) * 4 + 4];
                if placed > 0 && hover {
                    let c = [(PLACED_RGB[0] as u16 + HOVER_RGB[0] as u16) / 2, (PLACED_RGB[1] as u16 + HOVER_RGB[1] as u16) / 2, (PLACED_RGB[2] as u16 + HOVER_RGB[2] as u16) / 2];
                    px.copy_from_slice(&[c[0] as u8, c[1] as u8, c[2] as u8, 140]);
                } else if placed > 0 {
                    let a = (100 + 35 * (placed - 1)).min(190) as u8;
                    px.copy_from_slice(&[PLACED_RGB[0], PLACED_RGB[1], PLACED_RGB[2], a]);
                } else if hover {
                    px.copy_from_slice(&[HOVER_RGB[0], HOVER_RGB[1], HOVER_RGB[2], 105]);
                } else if ranged {
                    px.copy_from_slice(&[0, 0, 0, 60]);
                }
            }
        }
        self.img = img;
        self.img_w = w;
        self.img_h = h;
        self.img_rect = [x0, y0, x0 + w as f32 * cell, y0 + h as f32 * cell];
        self.rev += 1;
    }

    /// The shading as an egui texture for the 2D map.
    pub fn texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureId> {
        if !self.has_image() {
            return None;
        }
        if self.tex.as_ref().is_none_or(|t| t.1 != self.rev) {
            let img = egui::ColorImage::from_rgba_unmultiplied([self.img_w, self.img_h], &self.img);
            match &mut self.tex {
                Some((t, r)) => {
                    t.set(img, egui::TextureOptions::LINEAR);
                    *r = self.rev;
                }
                None => self.tex = Some((ctx.load_texture("exposure", img, egui::TextureOptions::LINEAR), self.rev)),
            }
        }
        self.tex.as_ref().map(|t| t.0.id())
    }
}

impl Live {
    /// Keep the exposure shading current: the placed points' viewsheds when they or the range
    /// change, and the hovered point's while the tool is armed.
    pub(super) fn update_exposure(&mut self, ctx: &egui::Context) {
        // sight comes from the 3D scene, in 2D too (#159): its terrain mesh plus its buildings and
        // trees, loaded from match start. Nothing is shaded until they are in.
        self.start_scenery(ctx);
        self.poll_scenery_job();
        let surface = self.sight_surface();
        self.update_exposure_grid(ctx, surface.as_ref());
        // the enemy model takes its sightlines from the same scene (#95)
        if let Some((s, rev)) = self.exposure.surface().filter(|s| s.1 != self.sight_rev) {
            self.sight_rev = rev;
            self.sight = Some(Arc::new(Sight::new(s, self.exposure.with_scenery)));
            self.push_input(None);
        }
        let active = self.tool == Tool::Exposure;
        if !active && self.session.state.exposure_points.is_empty() {
            self.exposure.placed.clear();
            self.exposure.placed_key = None;
            self.exposure.hover = None;
            self.exposure.hover_key = None;
            self.exposure.clear_image();
            return;
        }
        let Some(s) = surface else {
            self.exposure.loading = true;
            return;
        };
        self.exposure.loading = false;
        let mut changed = false;
        let elevs: Vec<u32> = (0..self.session.state.exposure_points.len())
            .map(|i| self.session.state.exposure_elev(i).to_bits())
            .collect();
        let key = (self.session.state.exposure_points.clone(), elevs, self.exposure.range.to_bits(), self.exposure.surface_rev);
        if self.exposure.placed_key.as_ref() != Some(&key) {
            self.exposure.placed = key
                .0
                .iter()
                .enumerate()
                .map(|(i, &at)| {
                    let p = self.exposure.params(true, &s, EYE_M + self.session.state.exposure_elev(i));
                    viewshed(&s, at, &p)
                })
                .collect();
            self.exposure.placed_key = Some(key);
            changed = true;
        }
        let hover = if active && matches!(self.drag, Drag::None) && self.radial.is_none() { self.hover_world } else { None };
        match hover {
            Some(at) => {
                let elev = self.hover_elev;
                let p = self.exposure.params(false, &s, EYE_M + elev);
                let k = (at, elev.to_bits(), self.exposure.range.to_bits(), self.exposure.surface_rev);
                let moved = self.exposure.hover_key.is_none_or(|(o, oe, r, sr)| {
                    (o.0 - at.0).hypot(o.1 - at.1) >= p.cell * 0.5 || oe != k.1 || r != k.2 || sr != k.3
                });
                if moved {
                    self.exposure.hover = Some(viewshed(&s, at, &p));
                    self.exposure.hover_elev = elev;
                    self.exposure.hover_key = Some(k);
                    changed = true;
                }
            }
            None => {
                if self.exposure.hover.take().is_some() {
                    self.exposure.hover_elev = 0.0;
                    self.exposure.hover_key = None;
                    changed = true;
                }
            }
        }
        if changed {
            self.exposure.compose();
        }
    }

    /// The 3D scene's sight surface, once it can be had: with the buildings and trees when they
    /// loaded, the 3D terrain alone when the map has none. None while they are still loading.
    pub(super) fn sight_surface(&mut self) -> Option<Arc<Surface>> {
        if self.exposure.surface.is_none() {
            if self.scenery_job.is_some() || self.scenery_note.is_none() {
                return None;
            }
            let m = &self.data.meta;
            let hs = self.data.heights.as_ref().map(|(v, w, h)| (v.as_slice(), *w, *h));
            self.exposure.surface = Some(Arc::new(surface_3d(m.width, m.height, hs)));
            self.exposure.surface_rev += 1;
        }
        self.exposure.surface.clone()
    }

    /// The 3D scene's sight surface and its revision, once it can be had.
    pub(super) fn sight_surface_rev(&mut self) -> Option<(Arc<Surface>, u64)> {
        self.sight_surface()?;
        self.exposure.surface()
    }

    /// The map's exposure grid ("how visible a spot is", the Intel overlay and the emplacement
    /// fit) recomputed over the 3D scene in the background (#159), replacing the homeserver's
    /// precomputed one, which only knew the 2D heightmap and the minimap's colours.
    fn update_exposure_grid(&mut self, ctx: &egui::Context, surface: Option<&Arc<Surface>>) {
        if let Some(r) = self.exposure.grid_job.as_mut().and_then(|j| j.take()) {
            self.exposure.grid_job = None;
            if let Ok(g) = r {
                let res = squadprob_core::viewshed::GridParams::default().res;
                self.data.exposure = Some((g.clone(), res));
                self.intel.set_exposure(Some((g, res)), true, self.exposure.with_scenery);
                self.intel.refit_emplacements();
            }
        }
        let Some(s) = surface else { return };
        if self.exposure.grid_rev == self.exposure.surface_rev || self.exposure.grid_job.is_some() {
            return;
        }
        self.exposure.grid_rev = self.exposure.surface_rev;
        let s = s.clone();
        let g = self.data.grid.clone();
        self.exposure.grid_job = Some(crate::assets::Job::spawn("exposure", ctx, move || {
            // no observers in deep water
            let skip = |x: f32, y: f32| {
                let (i, j) = ((x / g.cell) as usize, (y / g.cell) as usize);
                i < g.w && j < g.h && g.water.get(j * g.w + i).is_some_and(|w| *w != 0)
            };
            Ok(squadprob_core::viewshed::exposure_grid(&s, &squadprob_core::viewshed::GridParams::default(), skip))
        }));
    }

    /// Place a reference point, or remove the placed one under the click.
    pub(super) fn exposure_click(&mut self, w: (f32, f32), elev: f32, hit: Option<usize>) {
        self.edit(|st, _| match hit {
            Some(i) if i < st.exposure_points.len() => st.remove_exposure(i),
            _ => st.push_exposure(w.0, w.1, elev),
        });
    }

    /// The placed reference point drawn nearest a screen point, within `HIT_PX`.
    pub(super) fn exposure_hit(&self, pos: Pos2, to_screen: impl Fn(usize, f32, f32) -> Option<Pos2>) -> Option<usize> {
        self.session
            .state
            .exposure_points
            .iter()
            .enumerate()
            .filter_map(|(i, p)| to_screen(i, p.0, p.1).map(|q| (i, q.distance(pos))))
            .filter(|(_, d)| *d <= HIT_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Reference points and range rings on the 2D map.
    pub(super) fn draw_exposure(&mut self, ctx: &egui::Context, painter: &egui::Painter, rect: Rect) {
        if let Some(tex) = self.exposure.texture(ctx) {
            let [x0, y0, x1, y1] = self.exposure.img_rect;
            let r = Rect::from_min_max(self.to_screen(rect, x0, y0), self.to_screen(rect, x1, y1));
            painter.image(tex, r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        let range_px = self.exposure.range * self.view.zoom;
        let ring = |c: Pos2, col: Color32| {
            painter.circle_stroke(c, range_px, Stroke::new(1.0, col.gamma_multiply(0.7)));
        };
        for p in &self.session.state.exposure_points {
            let c = self.to_screen(rect, p.0, p.1);
            ring(c, rgb(PLACED_RGB));
            draw_ref_point(painter, c, rgb(PLACED_RGB));
        }
        if let (Some(v), true) = (&self.exposure.hover, self.tool == Tool::Exposure) {
            let c = self.to_screen(rect, v.at.0, v.at.1);
            ring(c, rgb(HOVER_RGB));
            draw_ref_point(painter, c, rgb(HOVER_RGB));
        }
    }

    /// Reference points on the 3D ground or building surfaces (the shading is drawn by the terrain shader).
    pub(super) fn draw3d_exposure(&self, v3: &crate::view3d::View3d, painter: &egui::Painter) {
        let draw_pt = |x: f32, y: f32, elev: f32, col: Color32| {
            let eye = v3.project(v3.on_ground(x, y, elev + EYE_M));
            let base = v3.project(v3.on_ground(x, y, elev));
            if let (Some(a), Some(b)) = (base, eye) {
                painter.line_segment([a, b], Stroke::new(1.5, col.gamma_multiply(0.85)));
                painter.circle_filled(a, 2.5, col.gamma_multiply(0.85));
            }
            if let Some(c) = eye {
                draw_ref_point(painter, c, col);
            }
        };
        for (i, p) in self.session.state.exposure_points.iter().enumerate() {
            draw_pt(p.0, p.1, self.session.state.exposure_elev(i), rgb(PLACED_RGB));
        }
        if let (Some(v), true) = (&self.exposure.hover, self.tool == Tool::Exposure) {
            draw_pt(v.at.0, v.at.1, self.exposure.hover_elev, rgb(HOVER_RGB));
        }
    }

    /// One line for the HUD while the tool is armed.
    pub(super) fn exposure_hud(&self) -> String {
        let r = self.exposure.range;
        if self.exposure.loading {
            return format!("Exposure {r:.0} m · loading the 3D buildings and trees…");
        }
        let what = if self.exposure.with_scenery { "3D terrain, buildings, trees" } else { "3D terrain (no buildings or trees for this map)" };
        match self.exposure.hover_share() {
            Some(s) => format!("Exposure {r:.0} m · seen from {:.0}% of the ground in range · {what}", s * 100.0),
            None => format!("Exposure {r:.0} m · hover to preview, click to place or remove · {what}"),
        }
    }
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// A reference point: ringed dot with an eye-height tick.
fn draw_ref_point(painter: &egui::Painter, c: Pos2, col: Color32) {
    painter.circle_filled(c, 6.5, Color32::from_black_alpha(170));
    painter.circle_stroke(c, 6.5, Stroke::new(2.0, col));
    painter.circle_filled(c, 2.5, col);
}

#[cfg(test)]
mod sight_surface_tests {
    use super::super::testlive;

    /// No terrain-only surface is built before the scenery load has been started (#514).
    #[test]
    fn sight_surface_waits_for_scenery_start() {
        let (mut l, ctx) = testlive::live();
        assert!(l.sight_surface().is_none());
        l.start_scenery(&ctx);
        assert!(l.sight_surface().is_some());
    }
}
