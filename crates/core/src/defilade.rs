//! Armor and ATGM hull-down defilade finder and blind-spot overlay (#420).
//!
//! Around a threat (an enemy tank, ATGM or gun) two viewsheds are cast over the sight surface
//! ([`viewshed::Surface`]): one to where our turret sits ([`TURRET_M`]) and one to where our hull
//! top is ([`HULL_M`]). Comparing them sorts every cell in range:
//! - turret down: neither is seen, so the ground is masked (dead ground for an approach);
//! - hull down: the turret sees the threat over cover that hides the hull;
//! - plunging perch: in plain sight, but high enough above the threat to shoot down onto its roof
//!   ([`PERCH_DEG`] or more);
//! - exposed: in plain sight.
//!
//! Sight is symmetric, as in the exposure tool. These are estimates: the heights are typical, not
//! read from any one vehicle.

use crate::viewshed::{self, Surface, ViewParams};

/// Turret roof / gun sight above the ground (m). An estimate for a main battle tank (T-72 and M1
/// stand about 2.2 to 2.4 m to the turret roof, the sight a little higher).
pub const TURRET_M: f32 = 2.5;
/// Hull top above the ground (m). An estimate for a main battle tank's upper glacis.
pub const HULL_M: f32 = 1.2;
/// Looking down onto a target at least this steeply puts a shot on its roof (degrees). A guess: thin
/// roof armour starts to face a shot well before it is vertical.
pub const PERCH_DEG: f32 = 15.0;
/// Eye of an emplaced ATGM's sight above its ground (m), as [`crate::reach::EYE_WEAPON`].
pub const ATGM_EYE_M: f32 = crate::reach::EYE_WEAPON;

/// `viewshed` lets a line graze an obstacle by this much (its private `CLEARANCE_M`, for heightmap
/// noise). Half a metre swamps the 1.3 m between hull and turret, so the eyes are lowered to leave
/// only [`DEFILADE_CLEARANCE_M`]. Keep in step with `viewshed.rs`; the wall tests below catch drift.
const VIEWSHED_CLEARANCE_M: f32 = 0.5;
/// How much a line may graze cover here (m).
pub const DEFILADE_CLEARANCE_M: f32 = 0.1;

/// What one cell is to the threat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DefiladeKind {
    OutOfRange,
    /// Neither turret nor hull seen: masked dead ground.
    TurretDown,
    /// The turret sees the threat, the hull is hidden.
    HullDown,
    /// Seen, from high ground looking down at [`PERCH_DEG`] or more: a roof shot.
    PlungingPerch,
    /// Seen, turret and hull.
    Exposed,
}

impl DefiladeKind {
    pub const ALL: [DefiladeKind; 5] =
        [DefiladeKind::OutOfRange, DefiladeKind::TurretDown, DefiladeKind::HullDown, DefiladeKind::PlungingPerch, DefiladeKind::Exposed];

    pub fn label(self) -> &'static str {
        match self {
            DefiladeKind::OutOfRange => "Out of range",
            DefiladeKind::TurretDown => "Turret down",
            DefiladeKind::HullDown => "Hull down",
            DefiladeKind::PlungingPerch => "Plunging perch",
            DefiladeKind::Exposed => "Exposed",
        }
    }

    /// One line on what it means for us.
    pub fn hint(self) -> &'static str {
        match self {
            DefiladeKind::OutOfRange => "beyond the threat's range",
            DefiladeKind::TurretDown => "masked, a covered approach",
            DefiladeKind::HullDown => "turret sees it, hull hidden",
            DefiladeKind::PlungingPerch => "high ground, a shot onto its roof",
            DefiladeKind::Exposed => "seen, turret and hull",
        }
    }

    /// Shading on the map, RGBA unmultiplied. Out of range is clear; exposed takes the reach
    /// overlay's enemy red.
    pub fn rgba(self) -> [u8; 4] {
        match self {
            DefiladeKind::OutOfRange => [0, 0, 0, 0],
            DefiladeKind::TurretDown => [40, 190, 180, 110],
            DefiladeKind::HullDown => [60, 210, 90, 150],
            DefiladeKind::PlungingPerch => [175, 95, 235, 150],
            DefiladeKind::Exposed => [220, 60, 50, 64],
        }
    }
}

/// Settings for one [`defilade`] map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DefiladeParams {
    /// The threat's sight above its ground (m): [`TURRET_M`] for a tank, [`ATGM_EYE_M`] for an ATGM.
    pub threat_eye_m: f32,
    pub turret_m: f32,
    pub hull_m: f32,
    pub perch_deg: f32,
    /// How far out (m).
    pub range_m: f32,
    /// Output cell (m).
    pub cell: f32,
    /// Ray step (m); the surface cell is a good value.
    pub step: f32,
}

impl Default for DefiladeParams {
    fn default() -> Self {
        DefiladeParams {
            threat_eye_m: TURRET_M,
            turret_m: TURRET_M,
            hull_m: HULL_M,
            perch_deg: PERCH_DEG,
            range_m: crate::fob_advisor::TOW_RANGE_M,
            cell: 4.0,
            step: 2.0,
        }
    }
}

/// The sorted cells around one threat, row-major, y south.
#[derive(Debug, Clone, PartialEq)]
pub struct DefiladeGrid {
    /// Map position of the grid's top-left corner (m).
    pub x0: f32,
    pub y0: f32,
    pub cell: f32,
    pub w: usize,
    pub h: usize,
    pub kind: Vec<DefiladeKind>,
    /// The threat and the range it was worked out for.
    pub at: (f32, f32),
    pub range: f32,
}

/// Sort the ground around a threat at `at` out to `p.range_m`.
pub fn defilade(s: &Surface, at: (f32, f32), p: &DefiladeParams) -> DefiladeGrid {
    // lower every eye by the same amount: the obstacles then stand that much taller against the line
    // of sight, which leaves a graze allowance of DEFILADE_CLEARANCE_M instead of viewshed's own
    let drop = (VIEWSHED_CLEARANCE_M - DEFILADE_CLEARANCE_M).max(0.0);
    let vp = |eye_obs: f32| ViewParams { eye_ref: p.threat_eye_m - drop, eye_obs: eye_obs - drop, range: p.range_m, cell: p.cell, step: p.step };
    let turret = viewshed::viewshed(s, at, &vp(p.turret_m));
    let hull = viewshed::viewshed(s, at, &vp(p.hull_m));
    // both grids share their extent: it depends only on the point, the range and the cell
    debug_assert!(turret.w == hull.w && turret.h == hull.h);
    let threat_eye = s.ground_at(at.0, at.1) + p.threat_eye_m;
    let perch = p.perch_deg.to_radians().tan();
    let r2 = turret.range * turret.range;
    let mut kind = vec![DefiladeKind::OutOfRange; turret.w * turret.h];
    for j in 0..turret.h {
        let y = turret.y0 + (j as f32 + 0.5) * turret.cell;
        for i in 0..turret.w {
            let x = turret.x0 + (i as f32 + 0.5) * turret.cell;
            let d2 = (x - at.0).powi(2) + (y - at.1).powi(2);
            if d2 > r2 || x >= s.width || y >= s.height {
                continue;
            }
            let c = j * turret.w + i;
            let (t, h) = (turret.seen[c] != 0, hull.seen[c] != 0);
            kind[c] = if !t && !h {
                DefiladeKind::TurretDown
            } else if !h {
                DefiladeKind::HullDown
            } else if s.ground_at(x, y) + p.turret_m - threat_eye >= perch * d2.sqrt() {
                DefiladeKind::PlungingPerch
            } else {
                // the turret hidden while the hull is seen (an overhang) still leaves the hull to hit
                DefiladeKind::Exposed
            };
        }
    }
    DefiladeGrid { x0: turret.x0, y0: turret.y0, cell: turret.cell, w: turret.w, h: turret.h, kind, at, range: turret.range }
}

impl DefiladeGrid {
    /// The kind at a map point; out of range off the grid.
    pub fn kind_at(&self, x: f32, y: f32) -> DefiladeKind {
        let (fx, fy) = ((x - self.x0) / self.cell, (y - self.y0) / self.cell);
        if !(fx >= 0.0 && fy >= 0.0) {
            return DefiladeKind::OutOfRange;
        }
        let (i, j) = (fx as usize, fy as usize);
        if i < self.w && j < self.h { self.kind[j * self.w + i] } else { DefiladeKind::OutOfRange }
    }

    /// Share of the in-range cells of each kind, in [`DefiladeKind::ALL`] order (out of range is 0).
    pub fn shares(&self) -> [f32; 5] {
        let mut n = [0usize; 5];
        for k in &self.kind {
            n[DefiladeKind::ALL.iter().position(|a| a == k).unwrap_or(0)] += 1;
        }
        let total: usize = n[1..].iter().sum();
        let mut out = [0f32; 5];
        if total > 0 {
            for i in 1..5 {
                out[i] = n[i] as f32 / total as f32;
            }
        }
        out
    }

    /// The map as RGBA, `w * h * 4` bytes row-major with y south (see [`DefiladeKind::rgba`]).
    pub fn rgba(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.w * self.h * 4];
        for (px, k) in out.chunks_exact_mut(4).zip(&self.kind) {
            px.copy_from_slice(&k.rgba());
        }
        out
    }

    /// The grid's extent `[x0, y0, x1, y1]` in metres, for placing the RGBA image.
    pub fn rect(&self) -> [f32; 4] {
        [self.x0, self.y0, self.x0 + self.w as f32 * self.cell, self.y0 + self.h as f32 * self.cell]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Flat ground with a wall `h` m high running north-south at x = 600 (2 m thick, y 400 to 600),
    /// 100 m east of a tank at (500, 500).
    fn walled(h: f32) -> Surface {
        let mut s = Surface::new(1000.0, 1000.0, None, 2.0);
        s.raise_footprint([(599.0, 400.0), (601.0, 400.0), (601.0, 600.0), (599.0, 600.0)], h, false);
        s
    }

    fn params() -> DefiladeParams {
        DefiladeParams { range_m: 400.0, ..Default::default() }
    }

    #[test]
    fn a_low_wall_gives_hull_down_behind_it() {
        // worked by hand: from the threat's 2.5 m sight, the line to a hull top (1.2 m) 6 m behind the
        // wall passes the wall at 2.5 - 1.3 * 100 / 106 = 1.27 m, under its 1.6 m top; the line to a
        // turret (2.5 m) is level at 2.5 m, over it
        let g = defilade(&walled(1.6), (500.0, 500.0), &params());
        assert_eq!(g.kind_at(606.0, 500.0), DefiladeKind::HullDown);
        assert_eq!(g.kind_at(608.0, 490.0), DefiladeKind::HullDown);
        // in front of the wall, and round its end, is in plain sight
        assert_eq!(g.kind_at(560.0, 500.0), DefiladeKind::Exposed);
        assert_eq!(g.kind_at(650.0, 750.0), DefiladeKind::Exposed);
        assert_eq!(g.kind_at(950.0, 500.0), DefiladeKind::OutOfRange);
    }

    #[test]
    fn a_tall_wall_gives_turret_down_behind_it() {
        // a 4 m wall is over the level 2.5 m line to the turret as well
        let g = defilade(&walled(4.0), (500.0, 500.0), &params());
        assert_eq!(g.kind_at(606.0, 500.0), DefiladeKind::TurretDown);
        assert_eq!(g.kind_at(700.0, 500.0), DefiladeKind::TurretDown);
        assert_eq!(g.kind_at(560.0, 500.0), DefiladeKind::Exposed);
    }

    #[test]
    fn high_ground_looking_down_is_a_perch() {
        // ground climbs at 45 degrees east of x = 500 to a 60 m plateau; the threat stands at x = 400
        let s = Surface::from_fn(1000.0, 1000.0, 2.0, 0.0, |x, _| (x - 500.0).clamp(0.0, 60.0));
        let g = defilade(&s, (400.0, 500.0), &DefiladeParams { range_m: 400.0, ..Default::default() });
        // at x = 555 the ground is 55 m up and 155 m away: atan(55 / 155) = 19.5 degrees
        assert_eq!(g.kind_at(555.0, 500.0), DefiladeKind::PlungingPerch);
        // at x = 520, 20 m up over 120 m: 9.5 degrees, seen but no roof shot
        assert_eq!(g.kind_at(520.0, 500.0), DefiladeKind::Exposed);
        assert_eq!(g.kind_at(300.0, 500.0), DefiladeKind::Exposed);
    }

    #[test]
    fn the_raster_and_shares_follow_the_kinds() {
        let g = defilade(&walled(4.0), (500.0, 500.0), &params());
        let img = g.rgba();
        assert_eq!(img.len(), g.w * g.h * 4);
        let px = |x: f32, y: f32| {
            let c = (((y - g.y0) / g.cell) as usize * g.w + ((x - g.x0) / g.cell) as usize) * 4;
            [img[c], img[c + 1], img[c + 2], img[c + 3]]
        };
        assert_eq!(px(700.0, 500.0), DefiladeKind::TurretDown.rgba());
        assert_eq!(px(560.0, 500.0), DefiladeKind::Exposed.rgba());
        assert_eq!(px(101.0, 101.0), [0, 0, 0, 0]);
        let sh = g.shares();
        assert_eq!(sh[0], 0.0);
        assert!((sh.iter().sum::<f32>() - 1.0).abs() < 1e-4);
        // the wall's shadow is the quarter of the circle between the rays to its ends, less the
        // triangle in front of it: (pi 400^2 / 4 - 100 * 200 / 2) / (pi 400^2) = 0.23
        assert!((sh[1] - 0.23).abs() < 0.02 && sh[4] > 0.7, "{sh:?}");
        assert_eq!(g.rect(), [100.0, 100.0, 900.0, 900.0]);
    }
}
