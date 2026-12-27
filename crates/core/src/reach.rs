//! Reach and sight overlay for typed enemy emplacements (#303).
//!
//! Direct-fire emplacements shade the ground they can see (from [`viewshed::viewshed`] over the
//! exposure surface, weapon eye at 1.0 m, target at 1.8 m), capped at their maximum reach.
//! Indirect-fire ("ring") weapons shade only the reachable ground between minimum and maximum range
//! using the firing solver from [`mortar`]. Wire-guided ATGMs (TOW, Kornet; #420) shade the ground
//! they can see between their arming distance and maximum reach, within the launcher's elevation and
//! depression limits. Anti-aircraft guns (ZU-23-2, SPAA autocannon) shade the air above the ground
//! instead: a low-flying helicopter is a target `agl` metres over the top of whatever stands there
//! (trees, buildings: [`Surface::top_at`]), so the ridge or the treeline that hides a man can hide it too.

use crate::mortar;
use crate::session::DeployableKind;
use crate::viewshed::{self, Surface, ViewParams};

/// Eye height of a tripod / emplaced weapon above its ground (m).
pub const EYE_WEAPON: f32 = 1.0;
/// Eye height of a standing target above its ground (m).
pub const EYE_TARGET: f32 = 1.8;

/// Reach of an emplaced TOW or Kornet (m): the same figure the FOB advisor uses (Squad Wiki,
/// "Deployables", see [`crate::fob_advisor::TOW_RANGE_M`]).
pub const ATGM_RANGE_M: f32 = crate::fob_advisor::TOW_RANGE_M;
/// Closest an ATGM can hit (m). An estimate: the real TOW-2's published minimum range is 65 m (the
/// missile arms and gathers onto the sight line); not checked in the game.
pub const ATGM_MIN_RANGE_M: f32 = 65.0;
/// How far the launcher aims up and down from level (degrees). A guess from the real M220 TOW
/// tripod's travel; not checked in the game.
pub const ATGM_ELEV_DEG: f32 = 20.0;
pub const ATGM_DEPR_DEG: f32 = 20.0;

/// What an anti-aircraft gun can reach, and how it is worked out (see [`air_reach`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AirParams {
    /// Slant range to a target (m).
    pub max_range: f32,
    /// A low helicopter, metres above the top of the ground cover.
    pub low_agl: f32,
    /// A high one.
    pub high_agl: f32,
    /// Muzzle height above the ground (m).
    pub gun_height: f32,
    /// How far the barrels can point below level (degrees).
    pub max_depr_deg: f32,
}

/// ZU-23-2: effective range against aircraft about 2.5 km, barrels from -1 to +90 degrees (published
/// figures for the real gun; not checked in the game). The flight heights are the 50 to 150 m band
/// helicopters use to stay low: a choice, not a game figure.
pub const ZU23: AirParams = AirParams { max_range: 2500.0, low_agl: 50.0, high_agl: 150.0, gun_height: 2.0, max_depr_deg: 1.0 };
/// A self-propelled autocannon (SPAA). A guess: Squad's data has no figures, so this takes the ZU-23's
/// reach with a gun carried higher on a hull and a few degrees more depression.
pub const SPAA: AirParams = AirParams { max_range: 2500.0, low_agl: 50.0, high_agl: 150.0, gun_height: 2.5, max_depr_deg: 5.0 };

/// Bits in an air-reach cell: the gun has a clear line to a helicopter flying low there.
pub const AIR_LOW: u8 = 1;
/// The gun has a clear line to one flying high there.
pub const AIR_HIGH: u8 = 2;

/// How an emplacement's covered ground is worked out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReachSpec {
    /// Direct line of sight from the weapon, capped at `max_range` (m).
    Direct {
        max_range: f32,
        /// Optional mortar-table weapon name for elevation-limit filtering.
        mortar_name: Option<&'static str>,
    },
    /// Indirect-fire weapon: reachable ring between `min_distance` and ballistic max range.
    Ring {
        mortar_name: &'static str,
    },
    /// Wire-guided missile: line of sight between `min_range` and `max_range` (m), where the line to
    /// the target is no steeper than `max_elev_deg` up or `max_depr_deg` down.
    Guided {
        min_range: f32,
        max_range: f32,
        max_elev_deg: f32,
        max_depr_deg: f32,
    },
    /// Anti-aircraft gun: clear line to a helicopter at 50 and 150 m above the ground cover.
    Air(AirParams),
}

/// Range data for an enemy deployable type, or `None` when the app has no reliable data for it
/// (machine guns, fortifications, logistics).
pub fn reach_spec(kind: DeployableKind) -> Option<ReachSpec> {
    match kind {
        DeployableKind::Spg => Some(ReachSpec::Direct { max_range: 2600.0, mortar_name: None }),
        DeployableKind::Tow => Some(ReachSpec::Guided {
            min_range: ATGM_MIN_RANGE_M,
            max_range: ATGM_RANGE_M,
            max_elev_deg: ATGM_ELEV_DEG,
            max_depr_deg: ATGM_DEPR_DEG,
        }),
        DeployableKind::AntiAir => Some(ReachSpec::Air(ZU23)),
        DeployableKind::Mortar => Some(ReachSpec::Ring { mortar_name: "Mortar" }),
        DeployableKind::RocketPod => Some(ReachSpec::Ring { mortar_name: "UB-32" }),
        _ => None,
    }
}

/// Covered ground grid for one emplacement (1 = covered/reachable, 0 = clear). Row-major. For
/// anti-aircraft guns the cells hold [`AIR_LOW`] and [`AIR_HIGH`] bits instead.
#[derive(Debug, Clone, PartialEq)]
pub struct ReachGrid {
    /// Map position of the grid's top-left corner (m).
    pub x0: f32,
    pub y0: f32,
    pub cell: f32,
    pub w: usize,
    pub h: usize,
    pub hits: Vec<u8>,
}

/// Compute the covered ground for `kind` placed at `at` (m) on `surface`.
/// Returns `None` when `kind` has no range data.
pub fn compute(surface: &Surface, at: (f32, f32), kind: DeployableKind, cell: f32) -> Option<ReachGrid> {
    let spec = reach_spec(kind)?;
    let cell = cell.max(1.0);
    let diag = surface.width.hypot(surface.height);
    let h0 = surface.ground_at(at.0, at.1);

    match spec {
        ReachSpec::Direct { max_range, mortar_name } => {
            let range = max_range.min(diag);
            let vs = viewshed::viewshed(
                surface,
                at,
                &ViewParams { eye_ref: EYE_WEAPON, eye_obs: EYE_TARGET, range, cell, step: cell * 0.5 },
            );
            let wpn = mortar_name.map(mortar::weapon);
            let mut hits = vs.seen;
            if let Some(w) = wpn {
                for j in 0..vs.h {
                    let y = vs.y0 + (j as f32 + 0.5) * vs.cell;
                    for i in 0..vs.w {
                        let idx = j * vs.w + i;
                        if hits[idx] == 0 {
                            continue;
                        }
                        let x = vs.x0 + (i as f32 + 0.5) * vs.cell;
                        let d = (x - at.0).hypot(y - at.1);
                        let dh = surface.ground_at(x, y) - h0;
                        if mortar::aim(&w, w.velocity, d, dh).is_err() {
                            hits[idx] = 0;
                        }
                    }
                }
            }
            Some(ReachGrid { x0: vs.x0, y0: vs.y0, cell: vs.cell, w: vs.w, h: vs.h, hits })
        }
        ReachSpec::Ring { mortar_name } => {
            let w = mortar::weapon(mortar_name);
            // a shell flies further to lower ground, so the ring reaches as far as the lowest place on
            // the map allows (#362); `aim` then decides for each cell with its own height
            let max_r = mortar::max_range_at(&w, w.velocity, (surface.lowest() - h0).min(0.0)).min(diag);
            let min_r = w.min_distance.max(0.0);
            let x0 = (at.0 - max_r).max(0.0);
            let y0 = (at.1 - max_r).max(0.0);
            let x1 = (at.0 + max_r).min(surface.width);
            let y1 = (at.1 + max_r).min(surface.height);
            let gw = (((x1 - x0) / cell).ceil() as usize).max(1);
            let gh = (((y1 - y0) / cell).ceil() as usize).max(1);
            let mut hits = vec![0u8; gw * gh];
            for j in 0..gh {
                let y = y0 + (j as f32 + 0.5) * cell;
                for i in 0..gw {
                    let x = x0 + (i as f32 + 0.5) * cell;
                    let d = (x - at.0).hypot(y - at.1);
                    if d < min_r || d > max_r {
                        continue;
                    }
                    let dh = surface.ground_at(x, y) - h0;
                    if mortar::aim(&w, w.velocity, d, dh).is_ok() {
                        hits[j * gw + i] = 1;
                    }
                }
            }
            Some(ReachGrid { x0, y0, cell, w: gw, h: gh, hits })
        }
        ReachSpec::Air(p) => Some(air_reach(surface, at, &p, cell)),
        ReachSpec::Guided { min_range, max_range, max_elev_deg, max_depr_deg } => {
            let range = max_range.min(diag);
            let vs = viewshed::viewshed(
                surface,
                at,
                &ViewParams { eye_ref: EYE_WEAPON, eye_obs: EYE_TARGET, range, cell, step: cell * 0.5 },
            );
            let (up, down) = (max_elev_deg.to_radians().tan(), max_depr_deg.to_radians().tan());
            let eye = h0 + EYE_WEAPON;
            let mut hits = vs.seen;
            for j in 0..vs.h {
                let y = vs.y0 + (j as f32 + 0.5) * vs.cell;
                for i in 0..vs.w {
                    let idx = j * vs.w + i;
                    if hits[idx] == 0 {
                        continue;
                    }
                    let x = vs.x0 + (i as f32 + 0.5) * vs.cell;
                    let d = (x - at.0).hypot(y - at.1);
                    let rise = surface.ground_at(x, y) + EYE_TARGET - eye;
                    if d < min_range || rise > up * d || -rise > down * d {
                        hits[idx] = 0;
                    }
                }
            }
            Some(ReachGrid { x0: vs.x0, y0: vs.y0, cell: vs.cell, w: vs.w, h: vs.h, hits })
        }
    }
}

/// Obstacles this close to the gun don't block (it stands beside the tree, not in it).
const NEAR_M: f32 = 3.0;
/// A line may graze an obstacle by this much (heightmap noise).
const CLEARANCE_M: f32 = 0.5;

/// Whether a line from `from` to `to` (x, y, height above the base) clears the top of everything between.
fn line_clear(s: &Surface, from: (f32, f32, f32), to: (f32, f32, f32), step: f32) -> bool {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let d = dx.hypot(dy);
    if d <= NEAR_M {
        return true;
    }
    let n = (d / step.max(0.5)).ceil() as usize;
    (1..n).all(|k| {
        let f = k as f32 / n as f32;
        let (x, y) = (from.0 + dx * f, from.1 + dy * f);
        // off the map nothing blocks
        if f * d < NEAR_M || x < 0.0 || y < 0.0 || x >= s.width || y >= s.height {
            return true;
        }
        s.top_at(x, y) - CLEARANCE_M <= from.2 + (to.2 - from.2) * f
    })
}

/// Where an anti-aircraft gun at `at` has a clear shot at a helicopter. For every cell two targets are
/// tried, `low_agl` and `high_agl` metres above the top of the cover there (over [`Surface::top_at`], so
/// treetops and roofs count), and the line to each must clear the cover between and stay within the
/// gun's depression. Cells hold [`AIR_LOW`] and [`AIR_HIGH`] bits; ground out of range stays 0.
pub fn air_reach(surface: &Surface, at: (f32, f32), p: &AirParams, cell: f32) -> ReachGrid {
    use rayon::prelude::*;
    let cell = cell.max(1.0);
    let range = p.max_range.min(surface.width.hypot(surface.height)).max(cell);
    let x0 = (at.0 - range).max(0.0);
    let y0 = (at.1 - range).max(0.0);
    let x1 = (at.0 + range).min(surface.width);
    let y1 = (at.1 + range).min(surface.height);
    let w = (((x1 - x0) / cell).ceil() as usize).max(1);
    let h = (((y1 - y0) / cell).ceil() as usize).max(1);
    let gun = (at.0, at.1, surface.ground_at(at.0, at.1) + p.gun_height);
    let depr = p.max_depr_deg.to_radians().tan();
    let mut hits = vec![0u8; w * h];
    hits.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
        let y = y0 + (j as f32 + 0.5) * cell;
        for (i, out) in row.iter_mut().enumerate() {
            let x = x0 + (i as f32 + 0.5) * cell;
            let d = (x - at.0).hypot(y - at.1);
            if x >= surface.width || y >= surface.height {
                continue;
            }
            let top = surface.top_at(x, y);
            for (agl, bit) in [(p.low_agl, AIR_LOW), (p.high_agl, AIR_HIGH)] {
                let to = (x, y, top + agl);
                // slant range, and the barrels can't point far below level
                if (d * d + (to.2 - gun.2).powi(2)).sqrt() > range || to.2 - gun.2 < -depr * d {
                    continue;
                }
                if line_clear(surface, gun, to, cell * 0.5) {
                    *out |= bit;
                }
            }
        }
    });
    ReachGrid { x0, y0, cell, w, h, hits }
}

/// How well the guns cover a helicopter at one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum AirCover {
    /// Dead ground: no gun has a line to it at either height.
    #[default]
    Masked,
    /// Only a helicopter flying high is in view; one flying low is hidden.
    HighOnly,
    /// A helicopter flying low is in view.
    Low,
}

impl ReachGrid {
    /// The [`AIR_LOW`] and [`AIR_HIGH`] bits at a map point (0 outside the grid).
    pub fn bits_at(&self, x: f32, y: f32) -> u8 {
        let (fx, fy) = ((x - self.x0) / self.cell, (y - self.y0) / self.cell);
        if fx < 0.0 || fy < 0.0 {
            return 0;
        }
        let (i, j) = (fx as usize, fy as usize);
        if i < self.w && j < self.h { self.hits[j * self.w + i] } else { 0 }
    }
}

/// The worst cover over all `guns` (grids from [`air_reach`]) at a map point.
pub fn air_cover_at(guns: &[ReachGrid], x: f32, y: f32) -> AirCover {
    guns.iter().map(|g| g.bits_at(x, y)).fold(AirCover::Masked, |best, b| {
        best.max(if b & AIR_LOW != 0 { AirCover::Low } else if b & AIR_HIGH != 0 { AirCover::HighOnly } else { AirCover::Masked })
    })
}

/// Cells of an air-reach grid by cover: `(low, high only)`. The high-only cells are the low-altitude
/// valleys: the gun sees a helicopter there only when it climbs.
pub fn air_cell_counts(g: &ReachGrid) -> (usize, usize) {
    let low = g.hits.iter().filter(|&&b| b & AIR_LOW != 0).count();
    let high_only = g.hits.iter().filter(|&&b| b & AIR_LOW == 0 && b & AIR_HIGH != 0).count();
    (low, high_only)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_at(g: &ReachGrid, x: f32, y: f32) -> u8 {
        let i = ((x - g.x0) / g.cell).floor() as isize;
        let j = ((y - g.y0) / g.cell).floor() as isize;
        if i < 0 || j < 0 || i as usize >= g.w || j as usize >= g.h {
            return 0;
        }
        g.hits[j as usize * g.w + i as usize]
    }

    #[test]
    fn ridge_blocks_direct_reach() {
        let mut s = Surface::new(1000.0, 1000.0, None, 10.0);
        // tall ridge running north-south at x = 400..440
        for x in (400..=440).step_by(5) {
            for y in (100..=900).step_by(5) {
                s.raise(x as f32, y as f32, 60.0);
            }
        }
        let g = compute(&s, (200.0, 500.0), DeployableKind::Spg, 10.0).expect("SPG has reach data");
        assert_eq!(grid_at(&g, 320.0, 500.0), 1, "near side of ridge should be shaded");
        assert_eq!(grid_at(&g, 650.0, 500.0), 0, "ground behind ridge must not be shaded");
    }

    #[test]
    fn ring_weapon_clears_inside_min_range() {
        let s = Surface::new(2000.0, 2000.0, None, 20.0);
        let g = compute(&s, (1000.0, 1000.0), DeployableKind::Mortar, 20.0).expect("Mortar has reach data");
        assert_eq!(grid_at(&g, 1010.0, 1000.0), 0, "inside minimum range must stay clear");
        assert_eq!(grid_at(&g, 1400.0, 1000.0), 1, "mid-range should be shaded");
    }

    /// From a 100 m hill the shaded ground goes as far as the calculator says the weapon can shoot (#362).
    #[test]
    fn weapons_on_a_hill_reach_further() {
        // a round hill 100 m high and 100 m across in the middle of flat ground
        let hill = |x: f32, y: f32| if (x - 1600.0).hypot(y - 1600.0) < 50.0 { 100.0 } else { 0.0 };
        for (kind, name) in [(DeployableKind::Mortar, "Mortar"), (DeployableKind::RocketPod, "UB-32")] {
            let s = Surface::from_fn(3200.0, 3200.0, 10.0, 0.0, hill);
            let w = mortar::weapon(name);
            let far = mortar::max_range_at(&w, w.velocity, -100.0);
            let flat = mortar::max_range(&w, w.velocity);
            assert!(far > flat + 30.0, "{name}: {far} against {flat} on flat ground");
            let g = compute(&s, (1600.0, 1600.0), kind, 10.0).unwrap();
            let shaded = (0..g.w * g.h)
                .filter(|&k| g.hits[k] == 1)
                .map(|k| (g.x0 + ((k % g.w) as f32 + 0.5) * g.cell - 1600.0).hypot(g.y0 + ((k / g.w) as f32 + 0.5) * g.cell - 1600.0))
                .fold(0.0, f32::max);
            assert!((shaded - far).abs() < 15.0, "{name}: shaded to {shaded}, can shoot {far}");
        }
    }

    #[test]
    fn unknown_type_returns_none() {
        let s = Surface::new(500.0, 500.0, None, 10.0);
        for k in [DeployableKind::Hmg, DeployableKind::AmmoCrate, DeployableKind::Sandbags] {
            assert!(reach_spec(k).is_none(), "{k:?} has no range data");
            assert!(compute(&s, (250.0, 250.0), k, 10.0).is_none(), "{k:?} should produce no grid");
        }
    }

    #[test]
    fn atgm_reach_runs_from_its_arming_distance_to_its_range() {
        let s = Surface::new(4000.0, 4000.0, None, 10.0);
        let Some(ReachSpec::Guided { max_range, min_range, .. }) = reach_spec(DeployableKind::Tow) else { panic!("TOW is guided") };
        assert_eq!((max_range, min_range), (1500.0, 65.0));
        let g = compute(&s, (2000.0, 2000.0), DeployableKind::Tow, 10.0).expect("TOW has reach data");
        assert_eq!(grid_at(&g, 2030.0, 2000.0), 0, "inside the arming distance");
        assert_eq!(grid_at(&g, 2100.0, 2000.0), 1);
        assert_eq!(grid_at(&g, 3000.0, 2000.0), 1, "1000 m on flat ground");
        assert_eq!(grid_at(&g, 2000.0, 3480.0), 1);
        assert_eq!(grid_at(&g, 2000.0, 3600.0), 0, "beyond 1500 m");
    }

    #[test]
    fn atgm_on_a_cliff_cannot_aim_steeply_down() {
        // a 100 m sheer cliff at x = 510; the launcher stands 2 m from its edge
        let s = Surface::from_fn(3000.0, 3000.0, 10.0, 0.0, |x, _| if x < 510.0 { 100.0 } else { 0.0 });
        let g = compute(&s, (508.0, 505.0), DeployableKind::Tow, 10.0).unwrap();
        // the cell centred on (625, 505): 117 m out and 99.2 m down from the sight, atan(99.2 / 117)
        // = 40 degrees, past the 20 degree limit
        assert_eq!(grid_at(&g, 625.0, 505.0), 0);
        // (905, 505): 397 m out, atan(99.2 / 397) = 14 degrees
        assert_eq!(grid_at(&g, 905.0, 505.0), 1);
        // level along the clifftop
        assert_eq!(grid_at(&g, 305.0, 505.0), 1);
    }

    /// A flat map: a helicopter at 50 or 150 m is in view out to the slant range, and only inside it.
    #[test]
    fn aa_on_flat_ground_covers_out_to_its_slant_range() {
        let s = Surface::new(6000.0, 6000.0, None, 10.0);
        let g = compute(&s, (3000.0, 3000.0), DeployableKind::AntiAir, 10.0).expect("ZU-23 has reach data");
        assert_eq!(grid_at(&g, 3500.0, 3000.0), AIR_LOW | AIR_HIGH);
        // 2 m gun, target 50 m up: slant range sqrt(d^2 + 48^2) <= 2500 gives d <= 2499.5
        assert_eq!(grid_at(&g, 5490.0, 3000.0), AIR_LOW | AIR_HIGH, "2490 m out");
        assert_eq!(grid_at(&g, 5520.0, 3000.0), 0, "2520 m out is past 2500 m");
        // 150 m up: sqrt(d^2 + 148^2) <= 2500 gives d <= 2495.6, so 2495 m is the last cell centre in it
        assert_eq!(grid_at(&g, 5495.0, 3000.0) & AIR_HIGH, AIR_HIGH);
    }

    #[test]
    fn a_low_ridge_masks_only_the_low_flyer() {
        // crest 20 m at x = 1200, gun at x = 1000 (2 m up). Target at x = 1700 (700 m out), 50 m up:
        // line at the crest = 2 + 48 * 200 / 700 = 15.7 m (< 19.5 m, blocked); 150 m up:
        // 2 + 148 * 200 / 700 = 44.3 m (clear)
        let mut s = Surface::new(3000.0, 3000.0, None, 10.0);
        for x in (1195..=1205).step_by(5) {
            for y in (0..3000).step_by(5) {
                s.raise(x as f32, y as f32, 20.0);
            }
        }
        let g = compute(&s, (1000.0, 1500.0), DeployableKind::AntiAir, 10.0).unwrap();
        // the cell at 1705 is 705 m out; same result as 700 m to within the margins above
        assert_eq!(grid_at(&g, 1705.0, 1500.0), AIR_HIGH, "low hidden, high in view");
        assert_eq!(air_cover_at(&[g.clone()], 1705.0, 1500.0), AirCover::HighOnly);
        let (low, high_only) = air_cell_counts(&g);
        assert!(high_only > 0 && low > high_only, "valley strip is a part of the cover: {low} low, {high_only} high only");
    }

    /// Treetops count: a 40 m forest between the gun and the target hides a low helicopter over it.
    #[test]
    fn the_target_flies_over_the_cover_not_the_ground() {
        let mut s = Surface::new(3000.0, 3000.0, None, 10.0);
        for x in (1500..=1700).step_by(5) {
            for y in (1400..=1600).step_by(5) {
                s.raise(x as f32, y as f32, 40.0);
            }
        }
        let g = compute(&s, (1000.0, 1500.0), DeployableKind::AntiAir, 10.0).unwrap();
        // over the middle of the forest the 50 m target is 90 m up: line from 2 m at 600 m out needs
        // the clear height at the nearest forest edge (500 m out) 2 + 88 * 500 / 600 = 75 m > 40 m: clear
        assert_eq!(grid_at(&g, 1600.0, 1500.0), AIR_LOW | AIR_HIGH);
    }

    /// A gun on a hill can't point steeply down: ground below its depression limit is not covered.
    #[test]
    fn a_gun_cannot_depress_below_its_limit() {
        // 200 m cliff at x < 510, ground below 0; gun 2 m from the edge. A 50 m target 100 m out is
        // 152 m below the muzzle (202 m - 50): far steeper than the 1 degree limit.
        let s = Surface::from_fn(3000.0, 3000.0, 10.0, 0.0, |x, _| if x < 510.0 { 200.0 } else { 0.0 });
        let g = compute(&s, (508.0, 1500.0), DeployableKind::AntiAir, 10.0).unwrap();
        assert_eq!(grid_at(&g, 605.0, 1500.0), 0, "below the depression limit");
        // along the clifftop it is level: covered
        assert_eq!(grid_at(&g, 305.0, 1500.0), AIR_LOW | AIR_HIGH);
        // far out, 2500 m: 152 / 2000 = 4.3 degrees: still below -1 degree
        assert_eq!(grid_at(&g, 2400.0, 1500.0), 0);
    }

    #[test]
    fn worst_cover_wins_across_guns() {
        let s = Surface::new(2000.0, 2000.0, None, 10.0);
        let a = air_reach(&s, (500.0, 1000.0), &ZU23, 10.0);
        let mut b = a.clone();
        b.hits.iter_mut().for_each(|v| *v &= AIR_HIGH);
        assert_eq!(air_cover_at(&[b.clone()], 700.0, 1000.0), AirCover::HighOnly);
        assert_eq!(air_cover_at(&[b, a], 700.0, 1000.0), AirCover::Low);
        assert_eq!(air_cover_at(&[], 700.0, 1000.0), AirCover::Masked);
    }

    #[test]
    fn spaa_has_its_own_numbers() {
        assert_ne!(ZU23, SPAA);
        let s = Surface::new(3000.0, 3000.0, None, 10.0);
        let g = air_reach(&s, (1500.0, 1500.0), &SPAA, 10.0);
        assert_eq!(grid_at(&g, 2000.0, 1500.0), AIR_LOW | AIR_HIGH);
    }
}
