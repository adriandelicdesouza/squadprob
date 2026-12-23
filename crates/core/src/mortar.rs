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
    elevation_mils_g(v, d, dh, 1.0)
}

/// As `elevation_mils`, with gravity scaled by `gscale` (SquadCalc's per-weapon gravityScale).
pub fn elevation_mils_g(v: f32, d: f32, dh: f32, gscale: f32) -> Option<f32> {
    elevation_mils_arc(v, d, dh, gscale, Arc::High)
}

/// As `elevation_mils_g`, for either arc: the steep (high) or the flat (low) solution.
pub fn elevation_mils_arc(v: f32, d: f32, dh: f32, gscale: f32, arc: Arc) -> Option<f32> {
    if v <= 0.0 || d <= 0.0 || gscale <= 0.0 {
        return None;
    }
    // y(d) = d·u − g·d²·(1+u²)/(2v²) with u = tan θ, rearranged as a quadratic in u: A·u² − d·u + C = 0
    let a = GRAVITY * gscale * d * d / (2.0 * v * v);
    let c = dh + a;
    let disc = d * d - 4.0 * a * c;
    if disc < 0.0 {
        return None;
    }
    let root = match arc {
        Arc::High => disc.sqrt(),
        Arc::Low => -disc.sqrt(),
    };
    let u = (d + root) / (2.0 * a);
    Some(u.atan() * MILS_PER_RAD)
}

/// Ground distance (m) at which a shell fired at `mils` elevation comes down on a point `dh` m
/// higher (negative: lower) than the muzzle: the inverse of `elevation_mils_arc`, valid for both
/// arcs. It is the descending crossing of the height, so the larger root. None when the shell
/// never reaches that height or the elevation is not a forward shot.
pub fn distance_for_elevation(v: f32, mils: f32, dh: f32, gscale: f32) -> Option<f32> {
    if v <= 0.0 || gscale <= 0.0 || !(0.0..1600.0).contains(&mils) {
        return None;
    }
    let u = (mils / MILS_PER_RAD).tan();
    // y(d) = d·u − k·d²·(1+u²) = dh with k = g·gs/(2v²): k(1+u²)·d² − u·d + dh = 0
    let k = GRAVITY * gscale / (2.0 * v * v);
    let q = k * (1.0 + u * u);
    let disc = u * u - 4.0 * q * dh;
    if disc < 0.0 {
        return None;
    }
    let d = (u + disc.sqrt()) / (2.0 * q);
    if d > 0.0 { Some(d) } else { None }
}

/// Which of the two trajectories a weapon is normally fired on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arc {
    High,
    Low,
}

/// How a weapon's elevation is read off its sight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AimUnit {
    Mils,
    Degrees,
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
    spread_vertical_moa(v, elev, MORTAR_MOA)
}

/// Vertical impact size for a given dispersion in MOA.
pub fn spread_vertical_moa(v: f32, elev: f32, moa: f32) -> f32 {
    let half = (moa / 60.0).to_radians() / 2.0;
    (flat_range(v, elev - half) - flat_range(v, elev + half)).abs()
}

/// Horizontal size of the impact ellipse (m): the dispersion angle times the trajectory length,
/// L = (v²/g)·(sin θ + cos²θ·atanh(sin θ)), following the SquadCalc wiki's Deducing Spread page.
pub fn spread_horizontal(v: f32, elev: f32) -> f32 {
    spread_horizontal_moa(v, elev, MORTAR_MOA)
}

/// Horizontal impact size for a given dispersion in MOA.
pub fn spread_horizontal_moa(v: f32, elev: f32, moa: f32) -> f32 {
    let moa_rad = (moa / 60.0).to_radians();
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

/// SquadCalc's vanilla weapon data (src/data/weapons.js, base game): velocity m/s, gravity scale,
/// and damage at the centre (max, start m, end m, falloff). Credited to sh4rkman/SquadCalc.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weapon {
    pub name: &'static str,
    pub velocity: f32,
    pub gravity_scale: f32,
    pub min_distance: f32,
    pub moa: f32,
    pub damage: Damage,
    /// Elevation shown in mils or degrees.
    pub unit: AimUnit,
    /// The arc this weapon is normally fired on.
    pub arc: Arc,
}

pub const WEAPONS: [Weapon; 8] = [
    Weapon { name: "Mortar", velocity: 110.0, gravity_scale: 1.0, min_distance: 51.0, moa: 50.0, damage: Damage { max: 350.0, start: 0.0, end: 40.0, falloff: 7.0 }, unit: AimUnit::Mils, arc: Arc::High },
    Weapon { name: "Tech.Mortar", velocity: 110.0, gravity_scale: 1.0, min_distance: 51.0, moa: 50.0, damage: Damage { max: 350.0, start: 0.0, end: 40.0, falloff: 7.0 }, unit: AimUnit::Mils, arc: Arc::High },
    Weapon { name: "M1064 M121 (impact)", velocity: 142.0, gravity_scale: 1.0, min_distance: 340.0, moa: 40.0, damage: Damage { max: 400.0, start: 0.0, end: 40.0, falloff: 7.0 }, unit: AimUnit::Mils, arc: Arc::High },
    Weapon { name: "Hell Cannon", velocity: 95.0, gravity_scale: 1.0, min_distance: 0.0, moa: 100.0, damage: Damage { max: 125.0, start: 1.0, end: 50.0, falloff: 1.0 }, unit: AimUnit::Mils, arc: Arc::High },
    Weapon { name: "BM-21 Grad", velocity: 200.0, gravity_scale: 2.0, min_distance: 0.0, moa: 200.0, damage: Damage { max: 140.0, start: 1.0, end: 35.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low },
    Weapon { name: "UB-32", velocity: 300.0, gravity_scale: 2.0, min_distance: 0.0, moa: 300.0, damage: Damage { max: 115.0, start: 5.0, end: 18.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low },
    Weapon { name: "Mk19", velocity: 230.0, gravity_scale: 1.0, min_distance: 10.0, moa: 50.0, damage: Damage { max: 115.0, start: 1.0, end: 15.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low },
    Weapon { name: "BTR-4 AGS", velocity: 190.0, gravity_scale: 1.0, min_distance: 0.0, moa: 15.0, damage: Damage { max: 115.0, start: 1.0, end: 15.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low },
];

/// Weapon by its name, falling back to the standard mortar.
pub fn weapon(name: &str) -> Weapon {
    WEAPONS.iter().copied().find(|w| w.name == name).unwrap_or(WEAPONS[0])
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
    fn distance_for_elevation_round_trips() {
        for (v, d, dh, g) in [(110.0, 600.0, 0.0, 1.0), (110.0, 400.0, 30.0, 1.0), (230.0, 900.0, -20.0, 1.0), (200.0, 1200.0, 0.0, 2.0)] {
            for arc in [Arc::High, Arc::Low] {
                let m = elevation_mils_arc(v, d, dh, g, arc).unwrap();
                let back = distance_for_elevation(v, m, dh, g).unwrap();
                assert!((back - d).abs() < 0.5, "{arc:?} {d} -> {m} mil -> {back}");
            }
        }
        assert!(distance_for_elevation(110.0, 100.0, 5000.0, 1.0).is_none());
    }

    #[test]
    fn low_arc_is_flatter_and_weapons_carry_their_arc() {
        let hi = elevation_mils_arc(230.0, 800.0, 0.0, 1.0, Arc::High).unwrap();
        let lo = elevation_mils_arc(230.0, 800.0, 0.0, 1.0, Arc::Low).unwrap();
        assert!(lo < 800.0 && hi > 800.0);
        assert_eq!(weapon("Mk19").arc, Arc::Low);
        assert_eq!(weapon("UB-32").unit, AimUnit::Degrees);
        assert_eq!((weapon("Mortar").arc, weapon("Mortar").unit), (Arc::High, AimUnit::Mils));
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

    #[test]
    fn weapon_table_and_gravity_scale() {
        assert_eq!(weapon("Mortar").velocity, 110.0);
        assert_eq!(weapon("nope").name, "Mortar");
        // a gravity scale of 2 lowers the solution for the same target
        let a = elevation_mils_g(200.0, 800.0, 0.0, 1.0).unwrap();
        let b = elevation_mils_g(200.0, 800.0, 0.0, 2.0).unwrap();
        assert!((b - a).abs() > 1.0);
        assert!((elevation_mils(110.0, 632.0, 0.0).unwrap() - elevation_mils_g(110.0, 632.0, 0.0, 1.0).unwrap()).abs() < 1e-3);
    }
}
