//! The opening rollout map (#419) on screen: who reaches each spot first from the mains, green where
//! we do, amber on the meet-line band, red where the enemy does. Worked out off the UI thread
//! (`squadprob_core::rollout`) whenever an input changes, rasterised once, and drawn as one image: a
//! textured quad in 2D and a picture for the 3D ground shader, so nothing is projected per frame.
//! Also the short readouts for the hover line and the Intel panel.

use crate::assets::Job;
use crate::style;
use egui::{Color32, Pos2, Rect, RichText};
use squadprob_core::data::Layer;
use squadprob_core::grid::Grid;
use squadprob_core::rollout::{compute_rollout, FlagRollout, Lead, RolloutGrid, RolloutInputs, RolloutMode, RolloutSample};
use std::sync::Arc;

/// Version tag for the 3D ground's shared texture slot, apart from the exposure, route and reach
/// pictures (reach uses bit 41).
pub const PICTURE_TAG: u64 = 1 << 42;

/// Green for words on the dark panels (as `style::mark_text` uses for cleared).
const OURS_TEXT: Color32 = Color32::from_rgb(80, 200, 80);
/// Amber for the meet-line, as the search overlay's.
const MEET_TEXT: Color32 = Color32::from_rgb(255, 176, 40);

/// A shading picture for the map: RGBA pixels over a map rectangle, uploaded to the GPU once per
/// change and drawn as a single image.
pub struct CachedImage {
    name: &'static str,
    pub rgba: Vec<u8>,
    pub w: usize,
    pub h: usize,
    /// Map rectangle `[x0, y0, x1, y1]` in metres.
    pub rect: [f32; 4],
    /// Moves on every change.
    pub rev: u64,
    tex: Option<(egui::TextureHandle, u64)>,
}

/// A shading picture for the 3D ground: pixels, width, height, version and map rectangle.
pub type Picture<'a> = (&'a [u8], usize, usize, u64, [f32; 4]);

impl CachedImage {
    pub fn new(name: &'static str) -> Self {
        CachedImage { name, rgba: Vec::new(), w: 0, h: 0, rect: [0.0; 4], rev: 0, tex: None }
    }

    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0 || self.rgba.len() < self.w * self.h * 4
    }

    pub fn set(&mut self, rgba: Vec<u8>, w: usize, h: usize, rect: [f32; 4]) {
        self.rgba = rgba;
        self.w = w;
        self.h = h;
        self.rect = rect;
        self.rev = self.rev.wrapping_add(1);
    }

    /// Drop the picture and its texture.
    pub fn clear(&mut self) {
        if !self.is_empty() || self.tex.is_some() {
            self.rgba = Vec::new();
            self.w = 0;
            self.h = 0;
            self.tex = None;
            self.rev = self.rev.wrapping_add(1);
        }
    }

    /// The picture as an egui texture, uploaded only when it changed.
    pub fn texture(&mut self, ctx: &egui::Context) -> Option<egui::TextureId> {
        if self.is_empty() {
            return None;
        }
        if self.tex.as_ref().is_none_or(|t| t.1 != self.rev) {
            let img = egui::ColorImage::from_rgba_unmultiplied([self.w, self.h], &self.rgba);
            match &mut self.tex {
                Some((t, r)) => {
                    t.set(img, egui::TextureOptions::LINEAR);
                    *r = self.rev;
                }
                None => self.tex = Some((ctx.load_texture(self.name, img, egui::TextureOptions::LINEAR), self.rev)),
            }
        }
        self.tex.as_ref().map(|t| t.0.id())
    }

    /// Draw on the 2D map: `to_screen` takes map metres to screen points.
    pub fn paint(&mut self, ctx: &egui::Context, painter: &egui::Painter, to_screen: impl Fn(f32, f32) -> Pos2) {
        if let Some(tex) = self.texture(ctx) {
            let [x0, y0, x1, y1] = self.rect;
            let r = Rect::from_min_max(to_screen(x0, y0), to_screen(x1, y1));
            painter.image(tex, r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
    }

    /// The picture for the 3D ground, its version marked with `tag` so it can share a texture slot.
    pub fn picture(&self, tag: u64) -> Option<Picture<'_>> {
        (!self.is_empty()).then(|| (self.rgba.as_slice(), self.w, self.h, self.rev | tag, self.rect))
    }
}

/// What the rollout map depends on. `data_rev` must move when the map, layer or roads change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RolloutKey {
    pub my_team: u8,
    pub mode: RolloutMode,
    pub our_delay_bits: u32,
    pub enemy_delay_bits: u32,
    pub data_rev: u64,
}

impl RolloutKey {
    pub fn new(my_team: u8, mode: RolloutMode, our_delay_s: f32, enemy_delay_s: f32, data_rev: u64) -> Self {
        RolloutKey { my_team, mode, our_delay_bits: our_delay_s.to_bits(), enemy_delay_bits: enemy_delay_s.to_bits(), data_rev }
    }
}

/// The rollout map, kept until its inputs change, and its picture.
pub struct RolloutOverlay {
    key: Option<RolloutKey>,
    job: Option<(RolloutKey, Job<RolloutGrid>)>,
    pub grid: Option<Arc<RolloutGrid>>,
    /// Why there is no map, when it failed (a layer without two mains).
    pub error: Option<String>,
    pub img: CachedImage,
}

impl Default for RolloutOverlay {
    fn default() -> Self {
        RolloutOverlay { key: None, job: None, grid: None, error: None, img: CachedImage::new("rollout") }
    }
}

impl RolloutOverlay {
    /// Bring the map up to `want`: collect a finished job, and start one when the inputs changed.
    /// `None` clears it (the overlay is off). Cheap when nothing changed.
    pub fn sync(&mut self, ctx: &egui::Context, grid: &Arc<Grid>, layer: &Arc<Layer>, want: Option<RolloutKey>) {
        let Some(want) = want else {
            self.clear();
            return;
        };
        if let Some((k, mut job)) = self.job.take() {
            match job.take() {
                None => {
                    self.job = Some((k, job));
                    return;
                }
                // a result for inputs that changed meanwhile is dropped
                Some(r) if k == want => self.finish(k, r),
                Some(_) => {}
            }
        }
        if self.key == Some(want) {
            return;
        }
        let (g, l) = (grid.clone(), layer.clone());
        let our = f32::from_bits(want.our_delay_bits);
        let enemy = f32::from_bits(want.enemy_delay_bits);
        let job = Job::spawn("rollout", ctx, move || {
            let inp = RolloutInputs { grid: &*g, layer: &*l, my_team: want.my_team, mode: want.mode, our_delay_s: our, enemy_delay_s: enemy };
            compute_rollout(&inp).ok_or_else(|| "This layer has no main for one side".to_string())
        });
        self.job = Some((want, job));
    }

    fn finish(&mut self, k: RolloutKey, r: Result<RolloutGrid, String>) {
        self.key = Some(k);
        match r {
            Ok(g) => {
                self.img.set(g.rgba(), g.w, g.h, g.rect());
                self.grid = Some(Arc::new(g));
                self.error = None;
            }
            Err(e) => {
                self.grid = None;
                self.img.clear();
                self.error = Some(e);
            }
        }
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.job = None;
        self.grid = None;
        self.error = None;
        self.img.clear();
    }

    /// Still working out the map.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Arrival times under a map point.
    pub fn sample_at(&self, x: f32, y: f32) -> Option<RolloutSample> {
        self.grid.as_ref()?.rollout_at(x, y)
    }

    /// Draw on the 2D map.
    pub fn draw_2d(&mut self, ctx: &egui::Context, painter: &egui::Painter, to_screen: impl Fn(f32, f32) -> Pos2) {
        self.img.paint(ctx, painter, to_screen);
    }

    /// The picture for the 3D ground shader.
    pub fn picture(&self) -> Option<Picture<'_>> {
        self.img.picture(PICTURE_TAG)
    }
}

/// The mode saved in the settings (`Settings::rollout_mode`): 0 wheeled, 1 tracked, 2 on foot. Anything
/// else reads as wheeled.
pub fn mode_of(i: u8) -> RolloutMode {
    RolloutMode::ALL.get(i as usize).copied().unwrap_or_default()
}

/// Seconds as minutes and seconds: 134 is "2:14". A dash where there is no time.
pub fn fmt_clock(s: Option<f32>) -> String {
    match s.filter(|v| v.is_finite() && *v >= 0.0) {
        Some(v) => {
            let t = v.round() as u64;
            format!("{}:{:02}", t / 60, t % 60)
        }
        None => "-".into(),
    }
}

/// The difference in arrival, enemy minus ours: "+16 s" when we are first, "-16 s" when they are.
pub fn fmt_delta(s: &RolloutSample) -> String {
    match (s.our_s, s.enemy_s) {
        (Some(_), None) => "only we get there".into(),
        (None, Some(_)) => "only they get there".into(),
        _ => format!("{:+} s", s.delta_s.round() as i64),
    }
}

/// One line: "Ours: 2:14 · Enemy: 1:58 (-16 s)".
pub fn sample_line(s: &RolloutSample) -> String {
    format!("Ours: {} · Enemy: {} ({})", fmt_clock(s.our_s), fmt_clock(s.enemy_s), fmt_delta(s))
}

pub fn lead_text(l: Lead) -> &'static str {
    match l {
        Lead::Ours => "We get there first",
        Lead::DeadHeat => "Meet-line",
        Lead::Theirs => "Enemy gets there first",
    }
}

/// The lead's colour for words on the dark panels.
pub fn lead_color(l: Lead) -> Color32 {
    match l {
        Lead::Ours => OURS_TEXT,
        Lead::DeadHeat => MEET_TEXT,
        Lead::Theirs => style::ENEMY_TEXT,
    }
}

/// The hover line: "Rollout estimate · Meet-line · Ours: 2:14 · Enemy: 2:09 (-5 s)".
pub fn hover_line(s: &RolloutSample) -> String {
    format!("Rollout estimate · {} · {}", lead_text(s.lead), sample_line(s))
}

/// The Intel panel's list: one row per capture zone still in play, first contact soonest first.
pub fn intel_section(ui: &mut egui::Ui, mode: RolloutMode, flags: &[FlagRollout]) {
    ui.label(RichText::new(format!("Opening rollout · {} · estimate", mode.label().to_lowercase())).color(style::TEXT).size(13.0));
    if flags.is_empty() {
        ui.label(RichText::new("No capture zone either side can reach").color(style::TEXT_DIM).size(12.0));
        return;
    }
    let mut rows: Vec<&FlagRollout> = flags.iter().collect();
    // the soonest either side can be there
    let first = |f: &FlagRollout| f.sample.our_s.unwrap_or(f32::INFINITY).min(f.sample.enemy_s.unwrap_or(f32::INFINITY));
    rows.sort_by(|a, b| first(a).total_cmp(&first(b)));
    for f in rows {
        ui.horizontal(|ui| {
            ui.label(RichText::new(&f.name).color(style::TEXT).size(12.0));
            ui.label(RichText::new(sample_line(&f.sample)).color(lead_color(f.sample.lead)).size(12.0));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(our: Option<f32>, enemy: Option<f32>) -> RolloutSample {
        let delta = enemy.unwrap_or(f32::INFINITY) - our.unwrap_or(f32::INFINITY);
        RolloutSample { our_s: our, enemy_s: enemy, delta_s: delta, lead: Lead::of(delta) }
    }

    #[test]
    fn clock_and_delta_read_as_the_issue_shows() {
        assert_eq!(fmt_clock(Some(134.0)), "2:14");
        assert_eq!(fmt_clock(Some(59.6)), "1:00");
        assert_eq!(fmt_clock(None), "-");
        assert_eq!(fmt_clock(Some(f32::INFINITY)), "-");
        assert_eq!(sample_line(&sample(Some(134.0), Some(118.0))), "Ours: 2:14 · Enemy: 1:58 (-16 s)");
        assert_eq!(sample_line(&sample(Some(100.0), Some(120.0))), "Ours: 1:40 · Enemy: 2:00 (+20 s)");
        assert_eq!(fmt_delta(&sample(Some(100.0), None)), "only we get there");
        assert_eq!(fmt_delta(&sample(None, Some(100.0))), "only they get there");
    }

    #[test]
    fn saved_modes_read_back() {
        assert_eq!(mode_of(0), RolloutMode::Wheeled);
        assert_eq!(mode_of(1), RolloutMode::Tracked);
        assert_eq!(mode_of(2), RolloutMode::Foot);
        assert_eq!(mode_of(9), RolloutMode::Wheeled);
    }

    #[test]
    fn the_picture_changes_version_only_when_set() {
        let mut img = CachedImage::new("t");
        assert!(img.picture(PICTURE_TAG).is_none());
        img.set(vec![0; 16], 2, 2, [0.0, 0.0, 20.0, 20.0]);
        let v = img.picture(PICTURE_TAG).unwrap().3;
        assert_eq!(img.picture(PICTURE_TAG).unwrap().3, v);
        assert_ne!(v & PICTURE_TAG, 0);
        img.clear();
        assert!(img.picture(PICTURE_TAG).is_none());
    }
}
