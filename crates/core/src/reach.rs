//! Reach and sight overlay for typed enemy emplacements (#303).
//!
//! Direct-fire emplacements shade the ground they can see (from [`viewshed::viewshed`] over the
//! exposure surface, weapon eye at 1.0 m, target at 1.8 m), capped at their maximum reach.
//! Indirect-fire ("ring") weapons shade only the reachable ground between minimum and maximum range
//! using the firing solver from [`mortar`]. Wire-guided ATGMs (TOW, Kornet; #420) shade the ground
//! they can see between their arming distance and maximum reach, within the launcher's elevation and
//! depression limits.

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
}

/// Range data for an enemy deployable type, or `None` when the app has no reliable data for it
/// (machine guns, ZU-23-2, fortifications, logistics).
pub fn reach_spec(kind: DeployableKind) -> Option<ReachSpec> {
    match kind {
        DeployableKind::Spg => Some(ReachSpec::Direct { max_range: 2600.0, mortar_name: None }),
        DeployableKind::Tow => Some(ReachSpec::Guided {
            min_range: ATGM_MIN_RANGE_M,
            max_range: ATGM_RANGE_M,
            max_elev_deg: ATGM_ELEV_DEG,
            max_depr_deg: ATGM_DEPR_DEG,
        }),
        DeployableKind::Mortar => Some(ReachSpec::Ring { mortar_name: "Mortar" }),
        DeployableKind::RocketPod => Some(ReachSpec::Ring { mortar_name: "UB-32" }),
        _ => None,
    }
}

/// Covered ground grid for one emplacement (1 = covered/reachable, 0 = clear). Row-major.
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
        for k in [DeployableKind::Hmg, DeployableKind::AntiAir, DeployableKind::AmmoCrate, DeployableKind::Sandbags] {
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
}
