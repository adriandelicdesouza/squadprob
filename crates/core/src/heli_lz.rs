//! Helicopter landing-zone finder (#461): flat, clear ground a helicopter can set down on, 150 to
//! 400 m from an objective, ranked by how well our own positions are kept from seeing it.
//!
//! A candidate is a ~25 m disk (the rotor clearing) on a lattice round each objective. It is thrown out
//! when the ground in it is too steep, any of it is water, or anything stands in it taller than a
//! rock: trees and buildings come from [`Surface::top_at`] (the 3D scene's surface, the same one the
//! sightlines use). The rest are ranked by terrain masking: the share of known friendly positions with
//! a line of sight to the spot, from [`viewshed::viewshed`] over that surface. Fewer is better, since a
//! helicopter that nobody on our side overlooks is also out of the enemy's view from our side's ground.
//! [`assess`] then marks each spot as covered or dead ground to the anti-aircraft guns in
//! [`crate::reach`].
//!
//! All the sizes are estimates, not game figures: Squad's data has no helicopter footprint.

use crate::reach::{self, AirCover, ReachGrid};
use crate::viewshed::{self, Surface, ViewParams};
use rayon::prelude::*;

/// Radius of the rotor clearing (m): about 25 m across. A guess.
pub const CLEARING_RADIUS_M: f32 = 12.5;
/// Nearest and furthest a landing zone is from the objective (m).
pub const MIN_DIST_M: f32 = 150.0;
pub const MAX_DIST_M: f32 = 400.0;
/// Steepest ground to land on (rise over run across the clearing): about 6 degrees. A guess.
pub const MAX_SLOPE: f32 = 0.105;
/// Tallest thing allowed standing in the clearing (m): a rock or a bush.
pub const MAX_OBSTACLE_M: f32 = 1.5;

/// Settings for [`find`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LzParams {
    pub radius: f32,
    pub min_dist: f32,
    pub max_dist: f32,
    pub max_slope: f32,
    pub max_obstacle: f32,
    /// Lattice spacing of the candidates (m).
    pub step: f32,
    /// Spots kept per objective, and the least distance between two of them (m).
    pub per_objective: usize,
    pub min_spacing: f32,
    /// How far our positions are asked to look (m), and the cell of that sight picture.
    pub sight_range: f32,
    pub sight_cell: f32,
    /// Friendly positions used for the masking (the nearest to each spot are not picked: all are used up to this many).
    pub max_watchers: usize,
}

impl Default for LzParams {
    fn default() -> Self {
        LzParams {
            radius: CLEARING_RADIUS_M,
            min_dist: MIN_DIST_M,
            max_dist: MAX_DIST_M,
            max_slope: MAX_SLOPE,
            max_obstacle: MAX_OBSTACLE_M,
            step: 25.0,
            per_objective: 3,
            min_spacing: 60.0,
            sight_range: 1500.0,
            sight_cell: 12.0,
            max_watchers: 8,
        }
    }
}

/// One landing zone.
#[derive(Debug, Clone, PartialEq)]
pub struct Lz {
    pub x: f32,
    pub y: f32,
    /// Index into the objectives it was found for, and the distance to it (m).
    pub objective: usize,
    pub dist: f32,
    /// Rise over run across the clearing.
    pub slope: f32,
    /// Share of the friendly positions that see it (0..1). 0 when there are none to ask.
    pub seen_by: f32,
    /// 0..1, higher is better.
    pub score: f32,
    /// What the anti-aircraft guns can do to a helicopter here. Filled by [`assess`].
    pub cover: AirCover,
}

/// Slope and tallest obstacle over the clearing at (x, y), or `None` when part of it is water or off
/// the map. The disk is sampled on a lattice as fine as the surface.
fn clearing(s: &Surface, is_water: &(impl Fn(f32, f32) -> bool + Sync), x: f32, y: f32, p: &LzParams) -> Option<(f32, f32)> {
    let r = p.radius;
    if x - r < 0.0 || y - r < 0.0 || x + r >= s.width || y + r >= s.height {
        return None;
    }
    let step = s.cell.max(2.0).min(r);
    let n = (r / step).ceil() as i32;
    let (mut lo, mut hi, mut tall) = (f32::MAX, f32::MIN, 0f32);
    for j in -n..=n {
        for i in -n..=n {
            let (dx, dy) = (i as f32 * step, j as f32 * step);
            if dx.hypot(dy) > r {
                continue;
            }
            let (px, py) = (x + dx, y + dy);
            if is_water(px, py) {
                return None;
            }
            let g = s.ground_at(px, py);
            lo = lo.min(g);
            hi = hi.max(g);
            tall = tall.max(s.top_at(px, py) - g);
        }
    }
    Some(((hi - lo) / (2.0 * r), tall))
}

/// The best landing zones round each objective, best first within an objective.
///
/// - `is_water(x, y)`: true over water or ground nobody can land on.
/// - `objectives`: the contested flags or likely enemy FOB areas (m).
/// - `friendly`: our known positions (m), which should not see the spot.
pub fn find(s: &Surface, is_water: impl Fn(f32, f32) -> bool + Sync, objectives: &[(f32, f32)], friendly: &[(f32, f32)], p: &LzParams) -> Vec<Lz> {
    // what our positions can see: one sight picture each, summed
    let watchers: Vec<&(f32, f32)> = friendly.iter().take(p.max_watchers).collect();
    let views: Vec<_> = watchers
        .par_iter()
        .map(|w| {
            // the helicopter on the ground: eye 2 m up, a man looking at it from 1.8 m
            viewshed::viewshed(s, **w, &ViewParams { eye_ref: 1.8, eye_obs: 2.0, range: p.sight_range, cell: p.sight_cell, step: p.sight_cell * 0.5 })
        })
        .collect();

    let mut out = Vec::new();
    for (oi, &(ox, oy)) in objectives.iter().enumerate() {
        let step = p.step.max(1.0);
        let n = (p.max_dist / step).ceil() as i32;
        let mut cands: Vec<(f32, f32)> = Vec::new();
        for j in -n..=n {
            for i in -n..=n {
                let (x, y) = (ox + i as f32 * step, oy + j as f32 * step);
                let d = (x - ox).hypot(y - oy);
                if d >= p.min_dist && d <= p.max_dist {
                    cands.push((x, y));
                }
            }
        }
        let mut found: Vec<Lz> = cands
            .par_iter()
            .filter_map(|&(x, y)| {
                let (slope, tall) = clearing(s, &is_water, x, y, p)?;
                if slope > p.max_slope || tall > p.max_obstacle {
                    return None;
                }
                let seen = if views.is_empty() { 0.0 } else { views.iter().filter(|v| v.seen_at(x, y)).count() as f32 / views.len() as f32 };
                let dist = (x - ox).hypot(y - oy);
                // masking counts most; flatter is better; a spot mid-way in the band is better than one at its edge
                let mid = (p.min_dist + p.max_dist) * 0.5;
                let near = 1.0 - ((dist - mid).abs() / ((p.max_dist - p.min_dist) * 0.5)).min(1.0);
                let score = 0.6 * (1.0 - seen) + 0.25 * (1.0 - slope / p.max_slope) + 0.15 * near;
                Some(Lz { x, y, objective: oi, dist, slope, seen_by: seen, score, cover: AirCover::default() })
            })
            .collect();
        // best first; the lattice order breaks ties so the result doesn't depend on thread timing
        found.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.x.total_cmp(&b.x)).then(a.y.total_cmp(&b.y)));
        let mut kept: Vec<Lz> = Vec::new();
        for c in found {
            if kept.len() >= p.per_objective {
                break;
            }
            if kept.iter().all(|k| (k.x - c.x).hypot(k.y - c.y) >= p.min_spacing) {
                kept.push(c);
            }
        }
        out.extend(kept);
    }
    out
}

/// Marks each landing zone with the worst cover the guns (grids from [`reach::air_reach`]) have of it.
pub fn assess(lzs: &mut [Lz], guns: &[ReachGrid]) {
    for z in lzs {
        z.cover = reach::air_cover_at(guns, z.x, z.y);
    }
}

/// Short plain-English line for a spot, for the map label and the legend.
pub fn cover_text(c: AirCover) -> &'static str {
    match c {
        AirCover::Masked => "dead ground to AA",
        AirCover::HighOnly => "AA sees it only from high",
        AirCover::Low => "covered by AA",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat() -> Surface {
        Surface::new(2000.0, 2000.0, None, 5.0)
    }
    const OBJ: (f32, f32) = (1000.0, 1000.0);
    fn go(s: &Surface, water: impl Fn(f32, f32) -> bool + Sync, friendly: &[(f32, f32)]) -> Vec<Lz> {
        find(s, water, &[OBJ], friendly, &LzParams::default())
    }

    #[test]
    fn spots_stay_in_the_band_round_the_objective() {
        let lz = go(&flat(), |_, _| false, &[]);
        assert_eq!(lz.len(), 3);
        for z in &lz {
            let d = (z.x - OBJ.0).hypot(z.y - OBJ.1);
            assert!((150.0..=400.0).contains(&d), "{d}");
            assert!((d - z.dist).abs() < 1e-3);
        }
    }

    #[test]
    fn spots_keep_their_distance_from_each_other() {
        let lz = go(&flat(), |_, _| false, &[]);
        for (i, a) in lz.iter().enumerate() {
            for b in &lz[i + 1..] {
                assert!((a.x - b.x).hypot(a.y - b.y) >= 60.0);
            }
        }
    }

    #[test]
    fn water_is_never_picked() {
        // water everywhere east of the objective
        let lz = find(&flat(), |x, _| x > 1000.0, &[OBJ], &[], &LzParams { per_objective: 9, ..LzParams::default() });
        assert!(!lz.is_empty());
        assert!(lz.iter().all(|z| z.x + CLEARING_RADIUS_M <= 1000.0), "{lz:?}");
        assert!(go(&flat(), |_, _| true, &[]).is_empty(), "no land, no spots");
    }

    #[test]
    fn steep_ground_is_refused() {
        // 20% slope from west to east: 0.2 > 0.105 everywhere
        let s = Surface::from_fn(2000.0, 2000.0, 5.0, 0.0, |x, _| x * 0.2);
        assert!(go(&s, |_, _| false, &[]).is_empty());
        // 5% is fine: across the 25 m disk the ground rises 1.25 m
        let s = Surface::from_fn(2000.0, 2000.0, 5.0, 0.0, |x, _| x * 0.05);
        let lz = go(&s, |_, _| false, &[]);
        assert_eq!(lz.len(), 3);
        for z in lz {
            assert!((z.slope - 0.05).abs() < 0.02, "{}", z.slope);
        }
    }

    #[test]
    fn a_wood_or_a_building_blocks_the_clearing() {
        let mut s = flat();
        // forest over the whole east half of the band, 20 m tall; a 30 m building would do the same
        for x in (1000..2000).step_by(2) {
            for y in (0..2000).step_by(2) {
                s.raise(x as f32, y as f32, 20.0);
            }
        }
        let lz = find(&s, |_, _| false, &[OBJ], &[], &LzParams { per_objective: 9, ..LzParams::default() });
        assert!(!lz.is_empty());
        assert!(lz.iter().all(|z| z.x + CLEARING_RADIUS_M < 1000.0), "all in the open west half: {lz:?}");
        // one tree-sized obstacle 1 m high doesn't count, a 3 m one does
        let mut s = flat();
        s.raise(1200.0, 1000.0, 1.0);
        let (_, tall) = clearing(&s, &|_, _| false, 1200.0, 1000.0, &LzParams::default()).unwrap();
        assert!((tall - 1.0).abs() < 1e-3);
        s.raise(1200.0, 1000.0, 3.0);
        let (_, tall) = clearing(&s, &|_, _| false, 1200.0, 1000.0, &LzParams::default()).unwrap();
        assert!(tall > MAX_OBSTACLE_M);
    }

    #[test]
    fn the_map_edge_is_off_limits() {
        // an objective in the corner: nothing within the band can have its clearing off the map
        let lz = find(&flat(), |_, _| false, &[(10.0, 10.0)], &[], &LzParams { per_objective: 50, min_spacing: 1.0, ..LzParams::default() });
        assert!(!lz.is_empty());
        assert!(lz.iter().all(|z| z.x >= CLEARING_RADIUS_M && z.y >= CLEARING_RADIUS_M));
    }

    /// A ridge between our position and the objective hides the far side from us: those spots rank first.
    #[test]
    fn spots_behind_a_ridge_from_us_rank_first() {
        let mut s = flat();
        // north-south ridge 60 m high at x = 900..930, our men west of it
        for x in (900..=930).step_by(2) {
            for y in (0..2000).step_by(2) {
                s.raise(x as f32, y as f32, 60.0);
            }
        }
        let friendly = [(500.0, 1000.0)];
        let lz = go(&s, |_, _| false, &friendly);
        assert_eq!(lz.len(), 3);
        assert!(lz[0].seen_by == 0.0, "best spot is hidden from our post: {:?}", lz[0]);
        assert!(lz[0].x > 930.0, "and so lies behind the ridge: {:?}", lz[0]);
        assert!(lz.windows(2).all(|w| w[0].score >= w[1].score), "best first");
    }

    #[test]
    fn seen_by_is_the_share_of_watchers() {
        let mut s = flat();
        for x in (900..=930).step_by(2) {
            for y in (0..2000).step_by(2) {
                s.raise(x as f32, y as f32, 60.0);
            }
        }
        // one watcher west of the ridge, one east of it on open ground: the east one sees spots on the east
        let lz = find(&s, |_, _| false, &[OBJ], &[(500.0, 1000.0), (1150.0, 1000.0)], &LzParams { per_objective: 40, min_spacing: 1.0, ..LzParams::default() });
        let east = lz.iter().find(|z| z.x > 1000.0 && (z.y - 1000.0).abs() < 100.0).expect("a spot east of the objective");
        assert_eq!(east.seen_by, 0.5, "only the east watcher sees it");
    }

    #[test]
    fn no_objectives_no_spots() {
        assert!(find(&flat(), |_, _| false, &[], &[(500.0, 500.0)], &LzParams::default()).is_empty());
    }

    #[test]
    fn spots_are_covered_or_dead_ground_to_the_guns() {
        let s = flat();
        let mut lz = go(&s, |_, _| false, &[]);
        // a ZU-23 on the objective covers every spot in 400 m on flat ground
        let aa = reach::air_reach(&s, OBJ, &reach::ZU23, 10.0);
        assess(&mut lz, &[aa]);
        assert!(lz.iter().all(|z| z.cover == AirCover::Low));
        // a gun in the corner with a 500 m reach is over 1300 m from every spot: out of range
        let far = reach::air_reach(&s, (50.0, 50.0), &reach::AirParams { max_range: 500.0, ..reach::ZU23 }, 10.0);
        assess(&mut lz, &[far]);
        assert!(lz.iter().all(|z| z.cover == AirCover::Masked));
        assess(&mut lz, &[]);
        assert!(lz.iter().all(|z| z.cover == AirCover::Masked));
    }

    /// A low ridge between the gun and the spot hides a low helicopter but not a high one.
    #[test]
    fn a_ridge_between_the_gun_and_the_spot_masks_a_low_approach() {
        let mut s = flat();
        for x in (1195..=1205).step_by(5) {
            for y in (0..2000).step_by(5) {
                s.raise(x as f32, y as f32, 20.0);
            }
        }
        // gun at x = 1000, spot at x = 1700: see the matching numbers in reach.rs
        let gun = reach::air_reach(&s, (1000.0, 1000.0), &reach::ZU23, 10.0);
        let mut lz = vec![Lz { x: 1705.0, y: 1000.0, objective: 0, dist: 0.0, slope: 0.0, seen_by: 0.0, score: 0.0, cover: AirCover::Low }];
        assess(&mut lz, &[gun]);
        assert_eq!(lz[0].cover, AirCover::HighOnly);
        assert_eq!(cover_text(lz[0].cover), "AA sees it only from high");
    }
}
