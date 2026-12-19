//! Mortar firing solution: the high-angle elevation that lands a shell on a target, from the
//! standard projectile model (no drag, flat gravity). Reimplemented from the ballistics, not
//! copied from any community calculator.

use std::f32::consts::PI;

/// 9.78 m/s²: the value SquadCalc's author found closer in testing than the SDK's 9.8.
pub const GRAVITY: f32 = 9.78;
/// NATO mils: 6400 per full circle.
pub const MILS_PER_RAD: f32 = 6400.0 / (2.0 * PI);

/// Elevation in mils for a shell leaving at `v` m/s to land `d` metres away on a target `dh`
/// metres higher (negative: lower). High-angle (mortar) solution. None when out of reach.
pub fn elevation_mils(v: f32, d: f32, dh: f32) -> Option<f32> {
    if v <= 0.0 || d <= 0.0 {
        return None;
    }
    // y(d) = d·u − g·d²·(1+u²)/(2v²) with u = tan θ, rearranged as a quadratic in u: A·u² − d·u + C = 0
    let a = GRAVITY * d * d / (2.0 * v * v);
    let c = dh + a;
    let disc = d * d - 4.0 * a * c;
    if disc < 0.0 {
        return None;
    }
    let u = (d + disc.sqrt()) / (2.0 * a);
    Some(u.atan() * MILS_PER_RAD)
}

/// Degrees for a mil value (6400 mil per circle, so 360° = 6400 mil).
pub fn mils_to_degrees(mils: f32) -> f32 {
    mils * 360.0 / 6400.0
}

/// Longest flat-ground range at speed `v` (m): v²/g.
pub fn max_range(v: f32) -> f32 {
    v * v / GRAVITY
}

/// Mortar dispersion in mils-of-arc: the standard 50 MOA (about 0.01454 rad), as the SquadCalc wiki
/// (Deducing Spread) uses for the regular mortar.
pub const MORTAR_MOA: f32 = 50.0;

/// Range covered by a shell at elevation `theta` (rad) with speed `v`, on flat ground: v²·sin(2θ)/g.
fn flat_range(v: f32, theta: f32) -> f32 {
    v * v * (2.0 * theta).sin() / GRAVITY
}

/// Vertical size of the impact ellipse (m) for a shell fired at elevation `elev` (rad): the range
/// spread between the low and high edges of the dispersion cone.
pub fn spread_vertical(v: f32, elev: f32) -> f32 {
    let half = (MORTAR_MOA / 60.0).to_radians() / 2.0;
    (flat_range(v, elev - half) - flat_range(v, elev + half)).abs()
}

/// Horizontal size of the impact ellipse (m): the dispersion angle times the trajectory length,
/// L = (v²/g)·(sin θ + cos²θ·atanh(sin θ)), following the SquadCalc wiki's Deducing Spread page.
pub fn spread_horizontal(v: f32, elev: f32) -> f32 {
    let moa_rad = (MORTAR_MOA / 60.0).to_radians();
    let s = elev.sin();
    let len = (v * v / GRAVITY) * (s + elev.cos().powi(2) * s.atanh());
    moa_rad * len.abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_ground_maximum_is_forty_five_degrees() {
        // at the maximum range the high and low solutions meet at 45° (800 mil)
        let v = 100.0;
        let d = max_range(v);
        let m = elevation_mils(v, d, 0.0).unwrap();
        assert!((m - 800.0).abs() < 1.0, "{m}");
    }

    #[test]
    fn beyond_range_has_no_solution() {
        let v = 100.0;
        assert!(elevation_mils(v, max_range(v) * 1.05, 0.0).is_none());
    }

    #[test]
    fn higher_target_is_solved_exactly() {
        let v = 120.0;
        let flat = elevation_mils(v, 800.0, 0.0).unwrap();
        let up = elevation_mils(v, 800.0, 60.0).unwrap();
        // high-angle solution: a target higher up needs slightly less elevation (73.5° → 73.0° at 800 m)
        assert!(up < flat);
        // the shell really lands on the target: check y(d) = dh
        let dh = 60.0;
        let mils = up;
        let u = (mils / MILS_PER_RAD).tan();
        let y = 800.0 * u - GRAVITY * 800.0 * 800.0 * (1.0 + u * u) / (2.0 * v * v);
        assert!((y - dh).abs() < 0.05, "{y}");
    }

    #[test]
    fn spread_matches_the_wiki_worked_example() {
        // SquadCalc's example: elevation 1327 mil (1.305 rad), v = 110 m/s. Wiki: about 31 m deep, 20 m wide.
        let elev = 1.305;
        let deep = spread_vertical(110.0, elev);
        let wide = spread_horizontal(110.0, elev);
        assert!((deep - 31.0).abs() < 2.0, "vertical {deep}");
        assert!((wide - 19.9).abs() < 1.0, "horizontal {wide}");
    }
}
