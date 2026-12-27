//! Helicopter landing zones and their anti-aircraft cover (#461): the work for the background thread and
//! the drawing, which 2D and 3D share (they only differ in how a map point reaches the screen).

use crate::style;
use crate::threat_overlay::ring_runs;
use egui::{Align2, Color32, Pos2, Shape, Stroke, Vec2};
use squadprob_core::grid::Grid;
use squadprob_core::heli_lz::{self, Lz, LzParams, CLEARING_RADIUS_M};
use squadprob_core::reach::{self, AirCover, ReachGrid};
use squadprob_core::viewshed::Surface;

/// Dead ground to the guns: safe to land.
const MASKED: Color32 = Color32::from_rgb(90, 220, 140);
/// Seen only by a helicopter flying high.
const HIGH_ONLY: Color32 = Color32::from_rgb(255, 200, 40);
/// Covered, even for one flying low. Orange, not the enemy's red.
const COVERED: Color32 = Color32::from_rgb(255, 130, 20);

pub fn color(c: AirCover) -> Color32 {
    match c {
        AirCover::Masked => MASKED,
        AirCover::HighOnly => HIGH_ONLY,
        AirCover::Low => COVERED,
    }
}

/// Everything the background job needs, owned.
pub struct Inputs {
    pub surface: std::sync::Arc<Surface>,
    pub grid: std::sync::Arc<Grid>,
    pub objectives: Vec<(f32, f32)>,
    pub friendly: Vec<(f32, f32)>,
    /// Enemy anti-aircraft marks.
    pub guns: Vec<(f32, f32)>,
}

/// Whether the grid marks a point as water or no-go ground.
pub fn blocked(g: &Grid, x: f32, y: f32) -> bool {
    if x < 0.0 || y < 0.0 || g.cell <= 0.0 {
        return true;
    }
    let (i, j) = ((x / g.cell) as usize, (y / g.cell) as usize);
    i >= g.w || j >= g.h || g.water.get(j * g.w + i).is_some_and(|&w| w != 0)
}

/// The landing zones, each marked with what the guns cover.
pub fn work(inp: &Inputs) -> Vec<Lz> {
    let mut lzs = heli_lz::find(&inp.surface, |x, y| blocked(&inp.grid, x, y), &inp.objectives, &inp.friendly, &LzParams::default());
    let cell = (inp.surface.cell * 2.0).max(12.0);
    let guns: Vec<ReachGrid> = inp.guns.iter().map(|&g| reach::air_reach(&inp.surface, g, &reach::ZU23, cell)).collect();
    heli_lz::assess(&mut lzs, &guns);
    lzs
}

/// The spots on the map: a ring at the rotor clearing, a dot, and "LZ 1 · dead ground to AA". With no
/// enemy AA marked the label says nothing about guns.
pub fn draw(painter: &egui::Painter, lzs: &[Lz], guns_known: bool, at: impl Fn(f32, f32) -> Option<Pos2>) {
    for (n, z) in lzs.iter().enumerate() {
        let col = if guns_known { color(z.cover) } else { style::FRIEND_TEXT };
        for run in ring_runs((z.x, z.y), CLEARING_RADIUS_M, &at) {
            painter.add(Shape::line(run.clone(), Stroke::new(4.0, Color32::from_black_alpha(160))));
            painter.add(Shape::line(run, Stroke::new(2.0, col)));
        }
        let Some(p) = at(z.x, z.y) else { continue };
        painter.circle_filled(p, 4.0, col);
        painter.circle_stroke(p, 4.0, Stroke::new(1.0, Color32::from_black_alpha(200)));
        style::label(painter, p + Vec2::new(0.0, 8.0), Align2::CENTER_TOP, &label(n, z, guns_known), 11.0, col);
    }
}

pub fn label(n: usize, z: &Lz, guns_known: bool) -> String {
    let seen = if z.seen_by <= 0.0 { "hidden from us".to_string() } else { format!("seen by {:.0}% of ours", z.seen_by * 100.0) };
    if guns_known {
        format!("LZ {} · {} · {}", n + 1, seen, heli_lz::cover_text(z.cover))
    } else {
        format!("LZ {} · {}", n + 1, seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_grid(side: f32) -> Grid {
        let meta: squadprob_core::data::VariantMeta = serde_json::from_value(serde_json::json!({
            "id": "t", "mapId": "t", "mapName": "Test", "width": side, "height": side, "image": null, "heightmap": null, "fobExclusion": 400.0
        }))
        .unwrap();
        Grid::build(&meta, None, &squadprob_core::terrain::TerrainMap::empty(), &[], &squadprob_core::rules::Config::default())
    }

    fn lz(cover: AirCover, seen_by: f32) -> Lz {
        Lz { x: 100.0, y: 100.0, objective: 0, dist: 200.0, slope: 0.0, seen_by, score: 1.0, cover }
    }

    #[test]
    fn colours_tell_the_covers_apart_and_none_is_enemy_red() {
        let all = [color(AirCover::Masked), color(AirCover::HighOnly), color(AirCover::Low)];
        assert!(all[0] != all[1] && all[1] != all[2] && all[0] != all[2]);
        assert!(all.iter().all(|&c| c != style::ENEMY && c != style::ENEMY_TEXT), "red belongs to the enemy");
    }

    #[test]
    fn labels_name_the_cover_only_when_guns_are_marked() {
        assert_eq!(label(0, &lz(AirCover::Masked, 0.0), true), "LZ 1 · hidden from us · dead ground to AA");
        assert_eq!(label(1, &lz(AirCover::Low, 0.5), true), "LZ 2 · seen by 50% of ours · covered by AA");
        assert_eq!(label(2, &lz(AirCover::HighOnly, 0.25), false), "LZ 3 · seen by 25% of ours");
    }

    #[test]
    fn work_finds_spots_and_marks_the_covered_ones() {
        // an open map with an objective in the middle and a gun beside it
        let surface = std::sync::Arc::new(Surface::new(2000.0, 2000.0, None, 5.0));
        let grid = std::sync::Arc::new(flat_grid(2000.0));
        let mut inp = Inputs { surface, grid, objectives: vec![(1000.0, 1000.0)], friendly: vec![], guns: vec![] };
        let lzs = work(&inp);
        assert_eq!(lzs.len(), 3);
        assert!(lzs.iter().all(|z| z.cover == AirCover::Masked), "no guns, no cover");
        inp.guns = vec![(1000.0, 1000.0)];
        assert!(work(&inp).iter().all(|z| z.cover == AirCover::Low), "a gun on the objective covers the whole band on flat ground");
    }

    #[test]
    fn water_cells_are_blocked_and_the_edge_too() {
        let mut g = flat_grid(1000.0);
        let cell = g.cell;
        let w = g.w;
        g.water[3 * w + 4] = 1;
        assert!(blocked(&g, 4.0 * cell + 1.0, 3.0 * cell + 1.0));
        assert!(!blocked(&g, 500.0, 500.0));
        assert!(blocked(&g, -1.0, 5.0) && blocked(&g, 5000.0, 5.0));
    }
}
