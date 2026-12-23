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

/// Why no firing solution was returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AimError {
    /// The target is beyond what the shell can reach.
    OutOfRange,
    /// The solution needs a steeper barrel than the weapon can be raised to.
    TooHigh,
    /// The solution needs a flatter barrel than the weapon can be lowered to.
    TooLow,
}

impl AimError {
    pub fn message(self) -> &'static str {
        match self {
            AimError::OutOfRange => "out of range",
            AimError::TooHigh => "cant aim that high",
            AimError::TooLow => "cant aim that low",
        }
    }
}

impl std::fmt::Display for AimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Distance along the barrel line (m) after `t` s: the shell is braked by `decel` m/s² for
/// `decel_time` s (rocket burn-out), then coasts.
fn s_of_t(w: &Weapon, v: f32, t: f32) -> f32 {
    let tb = t.min(w.decel_time);
    let braked = v * tb - 0.5 * w.decel * tb * tb;
    let vf = v - w.decel * w.decel_time;
    if t > w.decel_time { braked + vf * (t - w.decel_time) } else { braked }
}

/// Inverse of `s_of_t`: the time (s) at which the shell has travelled `s` m along the barrel line.
fn t_of_s(w: &Weapon, v: f32, s: f32) -> Option<f32> {
    if s < 0.0 {
        return None;
    }
    if w.decel <= 0.0 || w.decel_time <= 0.0 {
        return if v > 0.0 { Some(s / v) } else { None };
    }
    let s_end = s_of_t(w, v, w.decel_time);
    if s <= s_end {
        let disc = v * v - 2.0 * w.decel * s;
        if disc < 0.0 {
            return None;
        }
        Some((v - disc.sqrt()) / w.decel)
    } else {
        let vf = v - w.decel * w.decel_time;
        if vf <= 1e-3 { None } else { Some(w.decel_time + (s - s_end) / vf) }
    }
}

fn gravity_of(w: &Weapon) -> f32 {
    GRAVITY * w.gravity_scale
}

/// Height (m, relative to the muzzle) and time (s) of a shell fired at barrel angle `theta` (rad)
/// once it has covered `d` m of ground distance. None if it never gets there.
pub fn flight_at(w: &Weapon, v: f32, theta: f32, d: f32) -> Option<(f32, f32)> {
    let c = theta.cos();
    if c < 1e-4 || d < 0.0 {
        return None;
    }
    let s = d / c;
    let t = t_of_s(w, v, s)?;
    Some((s * theta.sin() - 0.5 * gravity_of(w) * t * t, t))
}

/// First point where the shell's path is blocked: `(ground distance m, shell height above the
/// obstruction m (<= 0))`. `ground(d)` returns the obstruction height (terrain or building top)
/// relative to the muzzle at ground distance `d` from the weapon. The path is sampled every
/// `step` m up to `range`, skipping the launch point; None means the line of fire is clear.
pub fn path_obstruction(
    w: &Weapon,
    v: f32,
    theta: f32,
    range: f32,
    step: f32,
    ground: impl Fn(f32) -> f32,
) -> Option<(f32, f32)> {
    if range <= 0.0 || step <= 0.0 {
        return None;
    }
    let n = (range / step).floor() as u32;
    // stop just short of the target so a target on a slope doesn't count as a hit
    for i in 1..n {
        let d = i as f32 * step;
        let (h, _) = flight_at(w, v, theta, d)?;
        let clearance = h - ground(d);
        if clearance <= 0.0 {
            return Some((d, clearance));
        }
    }
    None
}

fn height_at(w: &Weapon, v: f32, theta: f32, d: f32) -> f32 {
    flight_at(w, v, theta, d).map_or(f32::NEG_INFINITY, |p| p.0)
}

/// Argmax of a unimodal function on [lo, hi] by ternary search.
fn argmax(f: impl Fn(f32) -> f32, mut lo: f32, mut hi: f32) -> f32 {
    for _ in 0..60 {
        let (m1, m2) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
        if f(m1) < f(m2) {
            lo = m1
        } else {
            hi = m2
        }
    }
    (lo + hi) / 2.0
}

/// Bisect a monotone `f` between `lo` and `hi`, where f(lo) and f(hi) have opposite signs.
fn bisect(f: impl Fn(f32) -> f32, mut lo: f32, mut hi: f32) -> f32 {
    let lo_pos = f(lo) > 0.0;
    for _ in 0..60 {
        let mid = (lo + hi) / 2.0;
        if (f(mid) > 0.0) == lo_pos {
            lo = mid
        } else {
            hi = mid
        }
    }
    (lo + hi) / 2.0
}

/// Ground distance (m) at which a shell fired at barrel elevation `mils` comes down on a point `dh` m
/// higher (negative: lower) than the muzzle: the inverse of the elevation solution, valid for both
/// arcs. It is the descending crossing of the height. None when the shell never reaches that
/// height or the elevation is not a forward shot.
pub fn distance_for_elevation(w: &Weapon, v: f32, mils: f32, dh: f32) -> Option<f32> {
    if v <= 0.0 || w.gravity_scale <= 0.0 || !(-1600.0..1600.0).contains(&mils) {
        return None;
    }
    if w.decel <= 0.0 {
        let u = (mils / MILS_PER_RAD).tan();
        // y(d) = d·u − k·d²·(1+u²) = dh with k = g/(2v²): k(1+u²)·d² − u·d + dh = 0
        let k = gravity_of(w) / (2.0 * v * v);
        let q = k * (1.0 + u * u);
        let disc = u * u - 4.0 * q * dh;
        if disc < 0.0 {
            return None;
        }
        let d = (u + disc.sqrt()) / (2.0 * q);
        return if d > 0.0 { Some(d) } else { None };
    }
    let theta = mils / MILS_PER_RAD;
    let y = |d: f32| height_at(w, v, theta, d);
    let mut dmax = 100.0;
    while y(dmax) >= dh {
        dmax *= 2.0;
        if dmax > 100_000.0 {
            return None;
        }
    }
    let peak = argmax(y, 0.0, dmax);
    if y(peak) < dh {
        return None;
    }
    let d = bisect(|d| y(d) - dh, peak, dmax);
    if d > 0.0 { Some(d) } else { None }
}

/// Flat-ground range (m) of a shell at barrel angle `theta` (rad).
fn landing_range(w: &Weapon, v: f32, theta: f32) -> f32 {
    distance_for_elevation(w, v, theta * MILS_PER_RAD, 0.0).unwrap_or(0.0)
}

/// Barrel angle (rad) that lands a shell `d` m away on a target `dh` m higher, on the given arc,
/// with the weapon's elevation limits enforced. The exact quadratic when there is no braking, a
/// search split at the peak of the height curve otherwise.
pub fn aim_rad(w: &Weapon, v: f32, d: f32, dh: f32, arc: Arc) -> Result<f32, AimError> {
    if v <= 0.0 || d <= 0.0 || w.gravity_scale <= 0.0 {
        return Err(AimError::OutOfRange);
    }
    let theta = if w.decel <= 0.0 {
        elevation_mils_arc(v, d, dh, w.gravity_scale, arc).ok_or(AimError::OutOfRange)? / MILS_PER_RAD
    } else {
        let y = |t: f32| height_at(w, v, t, d);
        let (lo, hi) = ((-60.0f32).to_radians(), 89.0f32.to_radians());
        let peak = argmax(y, lo, hi);
        if y(peak) < dh {
            return Err(AimError::OutOfRange);
        }
        match arc {
            Arc::Low if y(lo) >= dh => lo,
            Arc::Low => bisect(|t| y(t) - dh, lo, peak),
            Arc::High if y(hi) >= dh => hi,
            Arc::High => bisect(|t| y(t) - dh, peak, hi),
        }
    };
    let eps = 1e-4;
    if theta > w.max_elev.to_radians() + eps {
        Err(AimError::TooHigh)
    } else if theta < w.min_elev.to_radians() - eps {
        Err(AimError::TooLow)
    } else {
        Ok(theta)
    }
}

/// Barrel elevation in mils for `w` at speed `v` to land `d` m away `dh` m up, on its own arc.
pub fn aim(w: &Weapon, v: f32, d: f32, dh: f32) -> Result<f32, AimError> {
    aim_rad(w, v, d, dh, w.arc).map(|t| t * MILS_PER_RAD)
}

/// As `aim`, on an arc of the caller's choosing; None when out of reach or outside the limits.
pub fn elevation_mils_weapon(w: &Weapon, v: f32, d: f32, dh: f32, arc: Arc) -> Option<f32> {
    aim_rad(w, v, d, dh, arc).ok().map(|t| t * MILS_PER_RAD)
}

/// What the weapon's sight reads (mils) for a barrel elevation `barrel_mils`.
pub fn readout_mils(w: &Weapon, barrel_mils: f32) -> f32 {
    barrel_mils - w.readout_offset * 6400.0 / 360.0
}

/// Time of flight (s) to a target `d` m away at barrel elevation `mils`.
pub fn flight_time(w: &Weapon, v: f32, mils: f32, d: f32) -> Option<f32> {
    flight_at(w, v, mils / MILS_PER_RAD, d).map(|p| p.1)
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

/// Longest flat-ground range (m) at speed `v` within the weapon's elevation limits.
pub fn max_range(w: &Weapon, v: f32) -> f32 {
    let (lo, hi) = (w.min_elev.to_radians(), w.max_elev.to_radians());
    if w.decel <= 0.0 {
        let th = 45.0f32.to_radians().clamp(lo, hi);
        return (v * v * (2.0 * th).sin() / gravity_of(w)).max(0.0);
    }
    let th = argmax(|t| landing_range(w, v, t), lo, hi);
    landing_range(w, v, th)
}

/// Longest ground range (m) at speed `v` to a point `dh` m above (negative: below) the muzzle, within
/// the weapon's elevation limits and counting either arc. 0 when nothing at that height is reachable.
pub fn max_range_at(w: &Weapon, v: f32, dh: f32) -> f32 {
    let (lo, hi) = (w.min_elev.to_radians(), w.max_elev.to_radians());
    let reach = |t: f32| distance_for_elevation(w, v, t * MILS_PER_RAD, dh).unwrap_or(0.0);
    const N: usize = 64;
    let step = (hi - lo) / N as f32;
    let (mut best, mut best_t) = (0.0f32, lo);
    for k in 0..=N {
        let t = lo + step * k as f32;
        let r = reach(t);
        if r > best {
            (best, best_t) = (r, t);
        }
    }
    if best <= 0.0 {
        return 0.0;
    }
    let th = argmax(reach, (best_t - step).max(lo), (best_t + step).min(hi));
    reach(th).max(best)
}

/// Elevation text with the thousands dropped (1193 → "193") when `last3` is on. Only mil weapons are
/// ever shortened; degree weapons always get the full reading.
pub fn short_elev_text(w: &Weapon, mils: f32, last3: bool) -> String {
    match w.unit {
        AimUnit::Degrees => format!("{:.1}°", mils_to_degrees(mils)),
        AimUnit::Mils if last3 => format!("{:03}", (mils.round() as i32).unsigned_abs() % 1000),
        AimUnit::Mils => format!("{:.0}", mils),
    }
}

/// Both firing solutions for a target, as barrel mils: (low arc, high arc), each None when that arc has
/// no valid solution within the weapon's limits.
pub fn both_arcs(w: &Weapon, v: f32, d: f32, dh: f32) -> (Option<f32>, Option<f32>) {
    (elevation_mils_weapon(w, v, d, dh, Arc::Low), elevation_mils_weapon(w, v, d, dh, Arc::High))
}

/// Mortar dispersion in mils-of-arc: the standard 50 MOA (about 0.01454 rad), as the SquadCalc wiki
/// (Deducing Spread) uses for the regular mortar.
pub const MORTAR_MOA: f32 = 50.0;

/// Vertical size of the impact ellipse (m) for a shell fired at barrel elevation `elev` (rad): the
/// range spread between the low and high edges of the dispersion cone.
pub fn spread_vertical(w: &Weapon, v: f32, elev: f32) -> f32 {
    spread_vertical_moa(w, v, elev, MORTAR_MOA)
}

/// Vertical impact size for a given dispersion in MOA.
pub fn spread_vertical_moa(w: &Weapon, v: f32, elev: f32, moa: f32) -> f32 {
    let half = (moa / 60.0).to_radians() / 2.0;
    (landing_range(w, v, elev - half) - landing_range(w, v, elev + half)).abs()
}

/// Horizontal size of the impact ellipse (m): the dispersion angle times the trajectory length,
/// L = (v²/g)·(sin θ + cos²θ·atanh(sin θ)), following the SquadCalc wiki's Deducing Spread page.
pub fn spread_horizontal(w: &Weapon, v: f32, elev: f32) -> f32 {
    spread_horizontal_moa(w, v, elev, MORTAR_MOA)
}

/// Horizontal impact size for a given dispersion in MOA. With braking the path length is summed
/// numerically along the flight.
pub fn spread_horizontal_moa(w: &Weapon, v: f32, elev: f32, moa: f32) -> f32 {
    let moa_rad = (moa / 60.0).to_radians();
    if w.decel <= 0.0 {
        let s = elev.sin();
        let len = (v * v / gravity_of(w)) * (s + elev.cos().powi(2) * s.atanh());
        return moa_rad * len.abs();
    }
    let range = landing_range(w, v, elev);
    const N: usize = 200;
    let (mut len, mut prev) = (0.0, (0.0, 0.0));
    for k in 1..=N {
        let d = range * k as f32 / N as f32;
        let y = height_at(w, v, elev, d);
        if !y.is_finite() {
            break;
        }
        len += (d - prev.0).hypot(y - prev.1);
        prev = (d, y);
    }
    moa_rad * len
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
    /// Braking (m/s²) along the barrel direction for `decel_time` s after launch (UB-32 rockets).
    pub decel: f32,
    pub decel_time: f32,
    /// Barrel elevation limits in degrees.
    pub min_elev: f32,
    pub max_elev: f32,
    /// Degrees the sight reads below the true barrel angle (Tech.Mortar).
    pub readout_offset: f32,
}

pub const WEAPONS: [Weapon; 12] = [
    Weapon { name: "Mortar", velocity: 110.0, gravity_scale: 1.0, min_distance: 51.0, moa: 50.0, damage: Damage { max: 350.0, start: 0.0, end: 40.0, falloff: 7.0 }, unit: AimUnit::Mils, arc: Arc::High, decel: 0.0, decel_time: 0.0, min_elev: 45.0, max_elev: 88.875, readout_offset: 0.0 },
    Weapon { name: "Tech.Mortar", velocity: 110.0, gravity_scale: 1.0, min_distance: 51.0, moa: 50.0, damage: Damage { max: 350.0, start: 0.0, end: 40.0, falloff: 7.0 }, unit: AimUnit::Mils, arc: Arc::High, decel: 0.0, decel_time: 0.0, min_elev: 45.0, max_elev: 88.8, readout_offset: 5.0 },
    Weapon { name: "M1064 M121 (impact)", velocity: 142.0, gravity_scale: 1.0, min_distance: 340.0, moa: 40.0, damage: Damage { max: 400.0, start: 0.0, end: 40.0, falloff: 7.0 }, unit: AimUnit::Mils, arc: Arc::High, decel: 0.0, decel_time: 0.0, min_elev: 50.0, max_elev: 85.0, readout_offset: 0.0 },
    Weapon { name: "Hell Cannon", velocity: 95.0, gravity_scale: 1.0, min_distance: 0.0, moa: 100.0, damage: Damage { max: 125.0, start: 1.0, end: 50.0, falloff: 1.0 }, unit: AimUnit::Mils, arc: Arc::High, decel: 0.0, decel_time: 0.0, min_elev: 10.0, max_elev: 90.0, readout_offset: 0.0 },
    Weapon { name: "BM-21 Grad", velocity: 200.0, gravity_scale: 2.0, min_distance: 0.0, moa: 200.0, damage: Damage { max: 140.0, start: 1.0, end: 35.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low, decel: 0.0, decel_time: 0.0, min_elev: 14.2, max_elev: 55.0, readout_offset: 0.0 },
    Weapon { name: "UB-32", velocity: 300.0, gravity_scale: 2.0, min_distance: 0.0, moa: 300.0, damage: Damage { max: 115.0, start: 5.0, end: 18.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low, decel: 50.0, decel_time: 2.0, min_elev: -25.0, max_elev: 35.0, readout_offset: 0.0 },
    Weapon { name: "Mk19", velocity: 230.0, gravity_scale: 1.0, min_distance: 10.0, moa: 50.0, damage: Damage { max: 115.0, start: 1.0, end: 15.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low, decel: 0.0, decel_time: 0.0, min_elev: -45.0, max_elev: 30.0, readout_offset: 0.0 },
    Weapon { name: "M1064 M121 (airburst)", velocity: 142.0, gravity_scale: 1.0, min_distance: 340.0, moa: 40.0, damage: Damage { max: 400.0, start: 0.0, end: 40.0, falloff: 7.0 }, unit: AimUnit::Mils, arc: Arc::High, decel: 0.0, decel_time: 0.0, min_elev: 50.0, max_elev: 85.0, readout_offset: 0.0 },
    Weapon { name: "AGS-17", velocity: 185.0, gravity_scale: 1.0, min_distance: 0.0, moa: 15.0, damage: Damage { max: 115.0, start: 1.0, end: 15.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low, decel: 0.0, decel_time: 0.0, min_elev: -3.3, max_elev: 46.7, readout_offset: 0.0 },
    Weapon { name: "Technical UB-32", velocity: 300.0, gravity_scale: 2.0, min_distance: 0.0, moa: 300.0, damage: Damage { max: 115.0, start: 5.0, end: 18.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low, decel: 50.0, decel_time: 2.0, min_elev: 0.0, max_elev: 50.0, readout_offset: 0.0 },
    Weapon { name: "Mk19 (tripod)", velocity: 230.0, gravity_scale: 1.0, min_distance: 10.0, moa: 50.0, damage: Damage { max: 115.0, start: 1.0, end: 15.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low, decel: 0.0, decel_time: 0.0, min_elev: 0.0, max_elev: 20.0, readout_offset: 0.0 },
    Weapon { name: "BTR-4 AGS", velocity: 190.0, gravity_scale: 1.0, min_distance: 0.0, moa: 15.0, damage: Damage { max: 115.0, start: 1.0, end: 15.0, falloff: 1.0 }, unit: AimUnit::Degrees, arc: Arc::Low, decel: 0.0, decel_time: 0.0, min_elev: -3.3, max_elev: 46.7, readout_offset: 0.0 },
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
        let d = v * v / GRAVITY;
        let m = elevation_mils(v, d, 0.0).unwrap();
        assert!((m - 800.0).abs() < 1.0, "{m}");
    }

    #[test]
    fn open_path_is_clear_and_hill_blocks() {
        let w = weapon("");
        let v = 100.0;
        let d = 600.0;
        let theta = aim_rad(&w, v, d, 0.0, Arc::High).unwrap();
        // flat ground at muzzle level: clear
        assert!(path_obstruction(&w, v, theta, d, 10.0, |_| 0.0).is_none());
        // a tall hill mid-path blocks the shell
        let hill = |x: f32| if (280.0..320.0).contains(&x) { 5000.0 } else { 0.0 };
        let hit = path_obstruction(&w, v, theta, d, 10.0, hill).unwrap();
        assert!((280.0..320.0).contains(&hit.0) && hit.1 <= 0.0);
    }

    #[test]
    fn beyond_range_has_no_solution() {
        let v = 100.0;
        assert!(elevation_mils(v, v * v / GRAVITY * 1.05, 0.0).is_none());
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
        let w = weapon("Mortar");
        let deep = spread_vertical(&w, 110.0, elev);
        let wide = spread_horizontal(&w, 110.0, elev);
        assert!((deep - 31.0).abs() < 2.0, "vertical {deep}");
        assert!((wide - 19.9).abs() < 1.0, "horizontal {wide}");
    }

    #[test]
    fn distance_for_elevation_round_trips() {
        for (v, d, dh, g) in [(110.0, 600.0, 0.0, 1.0), (110.0, 400.0, 30.0, 1.0), (230.0, 900.0, -20.0, 1.0), (200.0, 1200.0, 0.0, 2.0)] {
            for arc in [Arc::High, Arc::Low] {
                let m = elevation_mils_arc(v, d, dh, g, arc).unwrap();
                let w = Weapon { gravity_scale: g, ..weapon("Mortar") };
                let back = distance_for_elevation(&w, v, m, dh).unwrap();
                assert!((back - d).abs() < 0.5, "{arc:?} {d} -> {m} mil -> {back}");
            }
        }
        assert!(distance_for_elevation(&weapon("Mortar"), 110.0, 100.0, 5000.0).is_none());
    }

    #[test]
    fn ub32_matches_the_spec_table() {
        let w = weapon("UB-32");
        for (d, deg, tof) in [(500.0, 4.51, 2.01), (1000.0, 11.72, 4.61), (1500.0, 20.06, 7.48)] {
            let m = aim(&w, w.velocity, d, 0.0).unwrap();
            let got = mils_to_degrees(m);
            assert!((got - deg).abs() < 0.05, "{d} m: {got}°");
            let t = flight_time(&w, w.velocity, m, d).unwrap();
            assert!((t - tof).abs() < 0.02, "{d} m: {t} s");
        }
    }

    #[test]
    fn max_ranges_respect_the_elevation_limits() {
        let r = |n: &str| {
            let w = weapon(n);
            max_range(&w, w.velocity)
        };
        assert!((r("UB-32") - 2082.0).abs() < 8.0, "{}", r("UB-32"));
        assert!((r("BM-21 Grad") - 2045.0).abs() < 3.0, "{}", r("BM-21 Grad"));
        assert!((r("Mortar") - 1237.0).abs() < 3.0, "{}", r("Mortar"));
    }

    #[test]
    fn height_aware_range_and_short_text() {
        let w = weapon("Mortar");
        let flat = max_range(&w, w.velocity);
        assert!((max_range_at(&w, w.velocity, 0.0) - flat).abs() < 3.0);
        assert!(max_range_at(&w, w.velocity, -50.0) > flat);
        assert!(max_range_at(&w, w.velocity, 50.0) < flat);
        assert_eq!(short_elev_text(&w, 1193.0, true), "193");
        assert_eq!(short_elev_text(&w, 1193.0, false), "1193");
        let g = weapon("BM-21 Grad");
        assert_eq!(short_elev_text(&g, 1193.0, true), "67.1°");
        let (lo, hi) = both_arcs(&weapon("Hell Cannon"), 95.0, 400.0, 0.0);
        assert!(lo.is_some() && hi.is_some());
    }

    #[test]
    fn limits_give_clear_errors_and_the_sight_reads_offset() {
        let g = weapon("BM-21 Grad");
        assert!(elevation_mils_weapon(&g, g.velocity, 900.0, 0.0, g.arc).is_none());
        assert_eq!(aim(&g, g.velocity, 900.0, 0.0), Err(AimError::TooLow));
        assert_eq!(aim(&g, g.velocity, 5000.0, 0.0), Err(AimError::OutOfRange));
        let m = weapon("Mortar");
        assert_eq!(aim(&m, m.velocity, 40.0, 0.0), Err(AimError::TooHigh));
        let t = weapon("Tech.Mortar");
        let barrel = 45.0 / 360.0 * 6400.0;
        assert!((mils_to_degrees(readout_mils(&t, barrel)) - 40.0).abs() < 1e-3);
        assert_eq!(readout_mils(&m, barrel), barrel);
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
    fn new_weapons_solve_within_their_limits() {
        for (n, lo, hi) in [("AGS-17", -3.3, 46.7), ("Technical UB-32", 0.0, 50.0), ("M1064 M121 (airburst)", 50.0, 85.0), ("Mk19 (tripod)", 0.0, 20.0)] {
            let w = weapon(n);
            assert_eq!(w.name, n);
            assert_eq!((w.min_elev, w.max_elev), (lo, hi));
            let reach = max_range(&w, w.velocity);
            assert!(reach > 100.0, "{n}: {reach}");
            for f in [0.5, 0.8] {
                let d = (reach * f).max(w.min_distance + 1.0);
                let m = aim(&w, w.velocity, d, 0.0).unwrap_or_else(|e| panic!("{n} {d}: {e}"));
                let deg = mils_to_degrees(m);
                assert!(deg >= lo - 0.01 && deg <= hi + 0.01, "{n}: {deg}°");
            }
            // far beyond what the shell can physically reach, whatever the limits
            assert_eq!(aim(&w, w.velocity, 100_000.0, 0.0), Err(AimError::OutOfRange));
        }
        // 4000 m is within the shell's physical reach (about 5400 m) but needs ~24°, past the tripod's 20°
        let t = weapon("Mk19 (tripod)");
        assert_eq!(aim(&t, t.velocity, 4000.0, 0.0), Err(AimError::TooHigh));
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
