//! The mortar deviation grid (#273): 7 × 7 lines around the target in azimuth and elevation, so a
//! gunner can walk fire off the target. Pure geometry in world metres, drawn by the 2D and 3D views.
//! Built from the ballistics in squadprob_core::mortar.

use squadprob_core::mortar::{self, AimUnit, Arc, Weapon};

/// Azimuth step between lines (degrees) and lines either side of the middle one.
pub const AZ_STEP_DEG: f32 = 2.0;
pub const HALF: i32 = 3;

pub struct Line {
    pub pts: Vec<(f32, f32)>,
    /// Text for the line (elevation or bearing) and where to put it (world metres).
    pub label: String,
    pub label_at: (f32, f32),
    /// The middle line of its direction, through the target.
    pub middle: bool,
}

pub struct Grid {
    /// Lines of the arc the weapon normally fires.
    pub lines: Vec<Line>,
    /// Lines of the other arc, when the target is also reachable on it (near maximum range).
    pub other: Vec<Line>,
    /// Metres between the middle elevation line and the next, for deciding when numbers fit.
    pub step_m: f32,
}

/// Elevation step of the lines: 10 mil, or 1° for weapons laid in degrees.
pub fn elev_step_mils(unit: AimUnit) -> f32 {
    match unit {
        AimUnit::Mils => 10.0,
        AimUnit::Degrees => 6400.0 / 360.0,
    }
}

/// Label for a barrel elevation as the weapon's sight reads it (readout offset applied).
pub fn readout_text(w: &Weapon, barrel_mils: f32) -> String {
    elev_text(w.unit, mortar::readout_mils(w, barrel_mils))
}

pub fn elev_text(unit: AimUnit, mils: f32) -> String {
    match unit {
        AimUnit::Mils => format!("{mils:.0}"),
        AimUnit::Degrees => format!("{:.1}°", mortar::mils_to_degrees(mils)),
    }
}

fn arc_lines(w: &Weapon, v: f32, a: (f32, f32), b: (f32, f32), dh: f32, arc: Arc) -> Vec<Line> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let d0 = dx.hypot(dy);
    let mut out = Vec::new();
    if d0 < 1.0 {
        return out;
    }
    let Some(e0) = mortar::elevation_mils_weapon(w, v, d0, dh, arc) else { return out };
    let h0 = dy.atan2(dx);
    let step = elev_step_mils(w.unit);
    // distance of each elevation line; the high arc gets longer as the elevation drops
    let dist: Vec<Option<f32>> = (-HALF..=HALF).map(|k| mortar::distance_for_elevation(w, v, e0 + k as f32 * step, dh)).collect();
    let (dmin, dmax) = {
        let ds: Vec<f32> = dist.iter().flatten().copied().collect();
        if ds.len() < 2 {
            return out;
        }
        (ds.iter().cloned().fold(f32::MAX, f32::min), ds.iter().cloned().fold(0.0, f32::max))
    };
    let at = |d: f32, az: f32| (a.0 + d * (h0 + az.to_radians()).cos(), a.1 + d * (h0 + az.to_radians()).sin());
    // elevation lines: arcs of constant range across the azimuth fan
    for (i, k) in (-HALF..=HALF).enumerate() {
        let Some(d) = dist[i] else { continue };
        let e = e0 + k as f32 * step;
        let pts: Vec<(f32, f32)> = (0..=12).map(|j| at(d, (j as f32 / 12.0 * 2.0 - 1.0) * HALF as f32 * AZ_STEP_DEG)).collect();
        out.push(Line { pts, label: readout_text(w, e), label_at: at(d, HALF as f32 * AZ_STEP_DEG), middle: k == 0 });
    }
    // azimuth lines: straight rays through the range band
    for j in -HALF..=HALF {
        let az = j as f32 * AZ_STEP_DEG;
        let bearing = crate::radial::bearing_of_heading(h0 + az.to_radians());
        out.push(Line { pts: vec![at(dmin, az), at(dmax, az)], label: format!("{bearing:03.0}°"), label_at: at(dmax, az), middle: j == 0 });
    }
    out
}

/// The grid around target `b` for a shot from `a`, `dh` m up, at muzzle speed `v`.
pub fn grid(w: &Weapon, v: f32, a: (f32, f32), b: (f32, f32), dh: f32) -> Grid {
    let other = if w.arc == Arc::High { Arc::Low } else { Arc::High };
    let d0 = (b.0 - a.0).hypot(b.1 - a.1);
    let step_m = mortar::elevation_mils_weapon(w, v, d0, dh, w.arc)
        .and_then(|e| mortar::distance_for_elevation(w, v, e + elev_step_mils(w.unit), dh))
        .map_or(0.0, |d| (d - d0).abs());
    Grid { lines: arc_lines(w, v, a, b, dh, w.arc), other: arc_lines(w, v, a, b, dh, other), step_m }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_is_seven_by_seven_and_crosses_at_the_target() {
        let w = mortar::weapon("Mortar");
        let (a, b) = ((0.0, 0.0), (600.0, 0.0));
        let g = grid(&w, w.velocity, a, b, 0.0);
        assert_eq!(g.lines.len(), 14);
        let mid_e = g.lines.iter().find(|l| l.middle && l.pts.len() == 13).unwrap();
        assert!(mid_e.pts.iter().any(|p| (p.0 - 600.0).abs() < 1.0 && p.1.abs() < 1.0));
        let mid_a = g.lines.iter().find(|l| l.middle && l.pts.len() == 2).unwrap();
        assert!(mid_a.pts[0].1.abs() < 1e-3 && mid_a.pts[0].0 < 600.0 && mid_a.pts[1].0 > 600.0);
    }
}
