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

/// Damage falloff of a shell: full damage out to `start` m, none beyond `end` m, shaped by `falloff`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Damage {
    pub max: f32,
    pub start: f32,
    pub end: f32,
    pub falloff: f32,
}

/// The standard mortar, from SquadCalc's Deducing Damage Radius page.
pub const STANDARD_MORTAR_DAMAGE: Damage = Damage { max: 350.0, start: 0.0, end: 40.0, falloff: 7.0 };

impl Damage {
    /// Distance (m) at which the shell still does `hp` damage: End − (hp/Max)^(1/Falloff)·(End − Start).
    pub fn distance_for(&self, hp: f32) -> f32 {
        if hp <= 0.0 || hp > self.max {
            return 0.0;
        }
        self.end - (hp / self.max).powf(1.0 / self.falloff) * (self.end - self.start)
    }
}

/// Ground radius (m) of a damage circle of radius `r` from an airburst at height `h` m, for a
/// target 1.8 m tall: sqrt(r² − (h − 1.8)²). None when the burst is too high to reach the ground.
pub fn ground_radius(r: f32, h: f32) -> Option<f32> {
    let dz = h - 1.8;
    let q = r * r - dz * dz;
    if q < 0.0 { None } else { Some(q.sqrt()) }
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

    #[test]
    fn damage_radii_match_the_wiki() {
        let d = STANDARD_MORTAR_DAMAGE;
        assert!((d.distance_for(100.0) - 6.55).abs() < 0.1);
        assert!((d.distance_for(25.0) - 12.6).abs() < 0.1);
    }

    #[test]
    fn airburst_ground_radius_matches_the_wiki() {
        // M121 airburst: 10 m kill radius at 10 m height gives about 5.72 m on the ground
        assert!((ground_radius(10.0, 10.0).unwrap() - 5.72).abs() < 0.05);
        assert!(ground_radius(5.0, 10.0).is_none());
    }
}
