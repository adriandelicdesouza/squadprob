//! The hull-down defilade finder (#420) on screen: around one threat, teal where the ground is masked
//! (a covered approach), green where a tank can sit hull down, violet on high ground with a shot onto
//! the threat's roof, and faint red where it is in plain sight. Worked out off the UI thread
//! (`squadprob_core::defilade`) over the 3D scene's sight surface whenever the threat or the surface
//! changes, rasterised once, and drawn as one image in 2D and as a picture for the 3D ground shader.
//! Also the hover line, the legend and the Intel summary.

use crate::assets::Job;
use crate::rollout_overlay::{CachedImage, Picture};
use crate::style;
use egui::{Color32, Pos2, RichText, Vec2};
use squadprob_core::defilade::{defilade, DefiladeGrid, DefiladeKind, DefiladeParams, ATGM_EYE_M, TURRET_M};
use squadprob_core::viewshed::Surface;
use std::sync::Arc;

/// Version tag for the 3D ground's shared texture slot, apart from the rollout picture (bit 42) and
/// the reach blend (bit 41).
pub const PICTURE_TAG: u64 = 1 << 43;

/// What kind of threat the ground is sorted against: it sets the threat's sight height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Threat {
    /// A tank or IFV: sight at turret height.
    #[default]
    Tank,
    /// An emplaced ATGM: sight on its tripod.
    Atgm,
}

impl Threat {
    pub const ALL: [Threat; 2] = [Threat::Tank, Threat::Atgm];

    pub fn label(self) -> &'static str {
        match self {
            Threat::Tank => "Tank",
            Threat::Atgm => "ATGM",
        }
    }

    /// The threat inside a sentence: "640 m from the tank".
    pub fn noun(self) -> &'static str {
        match self {
            Threat::Tank => "tank",
            Threat::Atgm => "ATGM",
        }
    }

    pub fn eye_m(self) -> f32 {
        match self {
            Threat::Tank => TURRET_M,
            Threat::Atgm => ATGM_EYE_M,
        }
    }
}

/// Settings for a threat at a range over a surface: output cells about 1/400 of the range (2 to 8 m),
/// rays stepped at the surface's own cell.
pub fn params_for(threat: Threat, range_m: f32, surface_cell: f32) -> DefiladeParams {
    DefiladeParams {
        threat_eye_m: threat.eye_m(),
        range_m,
        cell: (range_m / 400.0).clamp(2.0, 8.0),
        step: surface_cell.max(0.5),
        ..Default::default()
    }
}

/// What one defilade map depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DefiladeKey {
    pub x_bits: u32,
    pub y_bits: u32,
    pub threat: Threat,
    pub range_bits: u32,
    pub surface_rev: u64,
}

impl DefiladeKey {
    pub fn new(at: (f32, f32), threat: Threat, range_m: f32, surface_rev: u64) -> Self {
        DefiladeKey { x_bits: at.0.to_bits(), y_bits: at.1.to_bits(), threat, range_bits: range_m.to_bits(), surface_rev }
    }

    pub fn at(&self) -> (f32, f32) {
        (f32::from_bits(self.x_bits), f32::from_bits(self.y_bits))
    }

    pub fn range_m(&self) -> f32 {
        f32::from_bits(self.range_bits)
    }
}

/// The defilade map for one threat, kept until the threat or the surface changes, and its picture.
pub struct DefiladeOverlay {
    key: Option<DefiladeKey>,
    job: Option<(DefiladeKey, Job<DefiladeGrid>)>,
    pub grid: Option<Arc<DefiladeGrid>>,
    pub threat: Threat,
    pub img: CachedImage,
}

impl Default for DefiladeOverlay {
    fn default() -> Self {
        DefiladeOverlay { key: None, job: None, grid: None, threat: Threat::default(), img: CachedImage::new("defilade") }
    }
}

impl DefiladeOverlay {
    /// Bring the map up to `want` over `surface`: collect a finished job, and start one when the threat
    /// or the surface changed. `None` clears it. Cheap when nothing changed.
    pub fn sync(&mut self, ctx: &egui::Context, surface: &Arc<Surface>, want: Option<DefiladeKey>) {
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
                // a result for a threat that moved meanwhile is dropped
                Some(Ok(g)) if k == want => {
                    self.key = Some(k);
                    self.img.set(g.rgba(), g.w, g.h, g.rect());
                    self.grid = Some(Arc::new(g));
                }
                Some(_) => {}
            }
        }
        if self.key == Some(want) {
            return;
        }
        let s = surface.clone();
        let p = params_for(want.threat, want.range_m(), s.cell);
        let job = Job::spawn("defilade", ctx, move || Ok(defilade(&s, want.at(), &p)));
        self.job = Some((want, job));
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.job = None;
        self.grid = None;
        self.img.clear();
    }

    /// Still working out the map.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// The kind under a map point, and its distance from the threat (m).
    pub fn sample_at(&self, x: f32, y: f32) -> Option<(DefiladeKind, f32)> {
        let g = self.grid.as_ref()?;
        let k = g.kind_at(x, y);
        (k != DefiladeKind::OutOfRange).then(|| (k, (x - g.at.0).hypot(y - g.at.1)))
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

/// A kind's colour at full strength, for swatches and words on the dark panels.
pub fn kind_color(k: DefiladeKind) -> Color32 {
    let [r, g, b, _] = k.rgba();
    match k {
        DefiladeKind::OutOfRange => style::TEXT_DIM,
        DefiladeKind::Exposed => style::ENEMY_TEXT,
        _ => Color32::from_rgb(r, g, b),
    }
}

/// The hover line: "Hull down estimate · turret sees it, hull hidden · 640 m from the tank".
pub fn hover_line(k: DefiladeKind, dist_m: f32, threat: Threat) -> String {
    format!("{} estimate · {} · {:.0} m from the {}", k.label(), k.hint(), dist_m, threat.noun())
}

/// The hover readout as a coloured label.
pub fn hover_label(ui: &mut egui::Ui, k: DefiladeKind, dist_m: f32, threat: Threat) -> egui::Response {
    ui.label(RichText::new(hover_line(k, dist_m, threat)).color(kind_color(k)).size(12.0))
}

/// A small colour square and its label.
fn swatch(ui: &mut egui::Ui, col: Color32, text: String) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
        ui.painter().rect_filled(r, 2.0, col);
        ui.label(RichText::new(text).color(style::TEXT_DIM).size(12.0));
    });
}

/// The legend, one row per kind shown on the map.
pub fn legend(ui: &mut egui::Ui) {
    for k in DefiladeKind::ALL.into_iter().filter(|k| *k != DefiladeKind::OutOfRange) {
        swatch(ui, kind_color(k), format!("{}: {}", k.label(), k.hint()));
    }
}

/// The Intel panel's summary: the threat, its range and the share of the ground of each kind.
pub fn intel_section(ui: &mut egui::Ui, g: &DefiladeGrid, threat: Threat) {
    ui.label(RichText::new(format!("Defilade from the {} · {:.0} m · estimate", threat.noun(), g.range)).color(style::TEXT).size(13.0));
    let sh = g.shares();
    for (k, s) in DefiladeKind::ALL.into_iter().zip(sh) {
        if k == DefiladeKind::OutOfRange {
            continue;
        }
        swatch(ui, kind_color(k), format!("{}: {:.0}%", k.label(), s * 100.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_lines_read_plainly() {
        assert_eq!(
            hover_line(DefiladeKind::HullDown, 640.4, Threat::Tank),
            "Hull down estimate · turret sees it, hull hidden · 640 m from the tank"
        );
        assert_eq!(
            hover_line(DefiladeKind::TurretDown, 210.0, Threat::Atgm),
            "Turret down estimate · masked, a covered approach · 210 m from the ATGM"
        );
    }

    #[test]
    fn cells_follow_the_range() {
        let p = params_for(Threat::Atgm, 1500.0, 2.0);
        assert_eq!(p.cell, 3.75);
        assert_eq!(p.threat_eye_m, ATGM_EYE_M);
        assert_eq!(params_for(Threat::Tank, 300.0, 2.0).cell, 2.0);
        assert_eq!(params_for(Threat::Tank, 5000.0, 2.0).cell, 8.0);
    }

    #[test]
    fn a_key_gives_back_its_threat() {
        let k = DefiladeKey::new((120.5, 88.0), Threat::Tank, 1000.0, 3);
        assert_eq!(k.at(), (120.5, 88.0));
        assert_eq!(k.range_m(), 1000.0);
    }
}
