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
    if s < 0.0 || v <= 0.0 {
        return None;
    }
    if w.decel <= 0.0 || w.decel_time <= 0.0 {
        return Some(s / v);
    }
    let s_end = s_of_t(w, v, w.decel_time);
    if s <= s_end {
        let disc = v * v - 2.0 * w.decel * s;
        if disc < 0.0 {
            return None;
        }
        // Rationalized quadratic avoids catastrophic f32 cancellation in `v - sqrt(v^2 - 2*a*s)` for small s.
        Some(2.0 * s / (v + disc.sqrt()))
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
    if theta <= 0.0 && dh >= 0.0 {
        return None;
    }
    let y = |d: f32| height_at(w, v, theta, d);
    let mut dmax = 100.0;
    while y(dmax) >= dh {
        dmax *= 2.0;
        if dmax > 100_000.0 {
            return None;
        }
    }
    let peak = argmax(y, 0.0, dmax);
    let yp = y(peak);
    if yp < dh {
        return None;
    }
    if yp == dh {
        return (peak > 0.0).then_some(peak);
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

/// What kind of indirect fire a weapon is, for the radii that come from no data file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeaponClass {
    /// Mortars and the M121 carrier.
    Mortar,
    /// Rocket artillery and the Hell Cannon.
    Rocket,
    /// Automatic grenade launchers.
    Grenade,
}

/// The class of `w`, read from its name.
pub fn class_of(w: &Weapon) -> WeaponClass {
    let n = w.name;
    if n.contains("Mortar") || n.starts_with("M1064") {
        WeaponClass::Mortar
    } else if n.contains("Mk19") || n.contains("AGS") {
        WeaponClass::Grenade
    } else {
        WeaponClass::Rocket
    }
}

/// Health of a soldier: 100 (Squad Wiki, Health). A hit of 100 or more kills outright.
pub const SOLDIER_HP: f32 = 100.0;
/// The damage SquadCalc draws its outer circle at (Deducing Damage Radius): 25 hp, enough to wound.
pub const INJURY_HP: f32 = 25.0;

/// The circles around an impact, in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Radii {
    /// Out to here a hit does at least 100 hp: a kill.
    pub lethal_m: f32,
    /// Out to here a hit does at least 25 hp.
    pub injury_m: f32,
    /// Beyond this the shell does no damage at all (the data's damage end).
    pub damage_edge_m: f32,
    /// How far the blast suppresses. A guess: no source gives Squad's explosive suppression radius.
    pub suppression_m: f32,
}

/// The circles around a ground impact of `w`. Lethal and injury radii follow SquadCalc's Deducing
/// Damage Radius page from the weapon's damage falloff (src/data/weapons.js); the suppression radius
/// is a guess per class.
pub fn radii(w: &Weapon) -> Radii {
    // guesses, not from any source: about the distance players report being suppressed at
    let suppression_m = match class_of(w) {
        WeaponClass::Mortar => 50.0,
        WeaponClass::Rocket => 40.0,
        WeaponClass::Grenade => 20.0,
    };
    Radii {
        lethal_m: w.damage.distance_for(SOLDIER_HP),
        injury_m: w.damage.distance_for(INJURY_HP),
        damage_edge_m: w.damage.end,
        suppression_m,
    }
}

/// Where the shells of one aim point come down: an ellipse on the ground, long in range, narrower
/// across. All estimates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dispersion {
    /// Half the ellipse's size along the line of fire (m).
    pub range_radius_m: f32,
    /// Half its size across the line of fire (m).
    pub cross_radius_m: f32,
    /// Radius that half the shells fall inside (circular error probable, m).
    pub cep_50_m: f32,
    /// Radius that 95 in 100 shells fall inside (m).
    pub r95_m: f32,
    /// How steeply the shell comes down, degrees below the horizon.
    pub descent_deg: f32,
    /// Seconds in the air.
    pub flight_s: f32,
    pub radii: Radii,
}

/// The spread of shells fired by `w` at speed `v` and barrel angle `theta` (rad) at a target `range` m
/// away and `dh` m higher. The weapon's spread (`moa`, the full cone) tilts the barrel by up to half
/// of it either way. Along the line of fire that moves the landing point over the ranges the
/// elevations inside the cone reach at the target's height: wide for steep mortar shots, smallest
/// near 45° where range hardly changes with elevation. Across, it is the cone's half angle times the
/// length of the path, as SquadCalc's Deducing Spread page works it. Assumption: shells land evenly
/// over the ellipse, as a direction drawn evenly from a narrow cone does. None when the shell never
/// reaches the target.
pub fn dispersion_ellipse(w: &Weapon, v: f32, theta: f32, range: f32, dh: f32) -> Option<Dispersion> {
    if v <= 0.0 || range <= 0.0 {
        return None;
    }
    let (h_at, flight_s) = flight_at(w, v, theta, range)?;
    let half = (w.moa / 60.0).to_radians() / 2.0;
    // descent angle from the slope of the path just short of the target
    let dd = (range * 1e-3).max(0.05);
    let (h_before, _) = flight_at(w, v, theta, range - dd)?;
    let descent = (-(h_at - h_before) / dd).atan();
    // the ranges reached across the cone; sampled, since near 45° the edges land short of the middle
    const K: usize = 20;
    let reach: Vec<f32> = (0..=K)
        .filter_map(|k| distance_for_elevation(w, v, (theta - half + 2.0 * half * k as f32 / K as f32) * MILS_PER_RAD, dh))
        .collect();
    if reach.len() < 2 {
        return None;
    }
    let range_radius_m = (reach.iter().copied().fold(f32::NEG_INFINITY, f32::max) - reach.iter().copied().fold(f32::INFINITY, f32::min)) / 2.0;
    // path length to the target, summed along the flight
    const N: usize = 200;
    let (mut len, mut prev) = (0.0f32, (0.0f32, 0.0f32));
    for k in 1..=N {
        let d = range * k as f32 / N as f32;
        let Some((y, _)) = flight_at(w, v, theta, d) else { break };
        len += (d - prev.0).hypot(y - prev.1);
        prev = (d, y);
    }
    let cross_radius_m = half * len;
    Some(Dispersion {
        range_radius_m,
        cross_radius_m,
        cep_50_m: ellipse_radius_holding(range_radius_m, cross_radius_m, 0.5),
        r95_m: ellipse_radius_holding(range_radius_m, cross_radius_m, 0.95),
        descent_deg: descent.to_degrees(),
        flight_s,
        radii: radii(w),
    })
}

/// Radius of the circle around the centre that holds share `q` of points spread evenly over an
/// ellipse with half axes `a` and `b`. In polar form the ellipse's edge is at
/// ρ(φ) = 1 / sqrt(cos²φ/a² + sin²φ/b²), so the share inside radius r is
/// ∫ min(r, ρ(φ))² dφ / (2π·a·b), solved for r by bisection.
fn ellipse_radius_holding(a: f32, b: f32, q: f32) -> f32 {
    let (a, b) = (a.max(1e-6) as f64, b.max(1e-6) as f64);
    const N: usize = 720;
    let edge: Vec<f64> = (0..N)
        .map(|k| {
            let phi = (k as f64 + 0.5) / N as f64 * std::f64::consts::TAU;
            1.0 / ((phi.cos() / a).powi(2) + (phi.sin() / b).powi(2)).sqrt()
        })
        .collect();
    let share = |r: f64| edge.iter().map(|&e| r.min(e).powi(2)).sum::<f64>() * (std::f64::consts::TAU / N as f64) / (std::f64::consts::TAU * a * b);
    let (mut lo, mut hi) = (0.0, a.max(b));
    for _ in 0..60 {
        let mid = (lo + hi) / 2.0;
        if share(mid) < q as f64 {
            lo = mid
        } else {
            hi = mid
        }
    }
    ((lo + hi) / 2.0) as f32
}

/// One round of a walking fire mission.
#[derive(Debug, Clone, PartialEq)]
pub struct SalvoShot {
    /// Metres beyond (+) or short of (-) the target.
    pub offset_m: f32,
    pub range_m: f32,
    /// What the sight reads (mils, after any readout offset) and the same in degrees. None when the
    /// weapon can't reach; `error` says why.
    pub mils: Option<f32>,
    pub degrees: Option<f32>,
    pub flight_s: Option<f32>,
    pub error: Option<AimError>,
    /// Wait this long after the first round so every round lands at once (time on target).
    pub fire_after_s: Option<f32>,
}

/// A bracketing fire mission: the same aim walked short and long of the target.
#[derive(Debug, Clone, PartialEq)]
pub struct Salvo {
    /// Three rounds: -step, on target, +step.
    pub three: Vec<SalvoShot>,
    /// Five rounds: -2 steps to +2 steps.
    pub five: Vec<SalvoShot>,
    /// Longest minus shortest flight of the five (s): how far apart the rounds land when fired
    /// together, and how long the tubes must stagger to land at once.
    pub tot_delta_s: f32,
}

/// A walking fire mission for `w` at a target `range` m away and `dh` m higher, stepping `step_m` m
/// each round. Every round is solved on the weapon's own arc, and the time-on-target waits are worked
/// out within each table, so each tube of a multi-tube mission knows when to fire.
pub fn bracketing_salvo(w: &Weapon, range: f32, dh: f32, step_m: f32) -> Salvo {
    let shot = |k: i32| {
        let offset_m = k as f32 * step_m;
        let range_m = range + offset_m;
        let barrel = aim(w, w.velocity, range_m, dh);
        let (mils, flight_s, error) = match barrel {
            Ok(m) => (Some(readout_mils(w, m)), flight_time(w, w.velocity, m, range_m), None),
            Err(e) => (None, None, Some(e)),
        };
        SalvoShot { offset_m, range_m, mils, degrees: mils.map(mils_to_degrees), flight_s, error, fire_after_s: None }
    };
    let table = |ks: &[i32]| {
        let mut v: Vec<SalvoShot> = ks.iter().map(|&k| shot(k)).collect();
        let longest = v.iter().filter_map(|s| s.flight_s).fold(f32::NEG_INFINITY, f32::max);
        for s in &mut v {
            s.fire_after_s = s.flight_s.map(|t| longest - t);
        }
        v
    };
    let five = table(&[-2, -1, 0, 1, 2]);
    let times: Vec<f32> = five.iter().filter_map(|s| s.flight_s).collect();
    let tot_delta_s = if times.is_empty() { 0.0 } else { times.iter().copied().fold(f32::NEG_INFINITY, f32::max) - times.iter().copied().fold(f32::INFINITY, f32::min) };
    Salvo { three: table(&[-1, 0, 1]), five, tot_delta_s }
}

/// The close and far range circles of a weapon (#429), in ground metres from the weapon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangeLimits {
    /// Closer than this no shell lands: the dead zone.
    pub min_m: f32,
    /// Further than this no shell lands.
    pub max_m: f32,
}

impl RangeLimits {
    /// Whether a target `d` m away lies between the two circles.
    pub fn contains(&self, d: f32) -> bool {
        d >= self.min_m && d <= self.max_m
    }
    /// Whether anything at all can be hit: false when the far circle is inside the close one.
    pub fn reachable(&self) -> bool {
        self.max_m > self.min_m
    }
}

/// Barrel degrees to mils.
fn deg_mils(deg: f32) -> f32 {
    deg * 6400.0 / 360.0
}

/// The close and far circles of `w` at speed `v` for a target `dh` m above (negative: below) the
/// muzzle. Close: the weapon's minimum distance from the data, or where the barrel at its limit comes
/// down, whichever is further. The limit is the steepest barrel for a high-angle weapon (a mortar
/// can't land closer than its steepest shot) and the flattest for a low-angle one (the Grad's 14.2°
/// floor keeps it from hitting anything nearer than about 970 m). Far: the height-aware reach
/// (`max_range_at`) when `real_max` is on, else the flat-ground reach (`max_range`). With `real_max`
/// off the height is ignored for both circles, so they stay a matching pair.
pub fn range_limits(w: &Weapon, v: f32, dh: f32, real_max: bool) -> RangeLimits {
    let dh = if real_max { dh } else { 0.0 };
    let max_m = if real_max { max_range_at(w, v, dh) } else { max_range(w, v) };
    let limit = match w.arc {
        Arc::High => w.max_elev,
        Arc::Low => w.min_elev,
    };
    // None at 90° straight up, or below the horizon on flat ground: the barrel limit adds no dead zone
    let edge = distance_for_elevation(w, v, deg_mils(limit), dh).unwrap_or(0.0);
    RangeLimits { min_m: w.min_distance.max(edge), max_m }
}

/// The `WEAPONS` entry an indirect-fire deployable fires, for its range circles. None for direct-fire
/// emplacements (HMG, TOW, AA, SPG) and for everything that isn't a weapon.
pub fn weapon_for_deployable(d: crate::session::DeployableKind) -> Option<&'static str> {
    use crate::session::DeployableKind as D;
    match d {
        D::Mortar => Some("Mortar"),
        // the same pairing as reach.rs uses for the rocket pod's ring
        D::RocketPod => Some("UB-32"),
        _ => None,
    }
}

/// Whether the shells of a firing solution get past what lies along the line of fire (#430).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipStatus {
    /// Every sampled ray of the spread gets through.
    Clear,
    /// The aimed ray gets through, but some of the spread hits an obstacle on the way.
    PartialClip,
    /// The aimed ray itself hits an obstacle.
    Blocked,
}

/// One slice of the spread of shells along the path, `dist_m` from the weapon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConeSample {
    /// Ground distance along the line of fire (m).
    pub dist_m: f32,
    /// Height of the aimed ray relative to the muzzle (m).
    pub nominal_z: f32,
    /// Lowest and highest of the sampled rays here (m, relative to the muzzle). Plain flight heights:
    /// past where a ray comes down it keeps falling, since the ground is not looked at.
    pub low_z: f32,
    pub high_z: f32,
    /// Half the width of the spread across the line of fire here (m).
    pub lateral_half_m: f32,
}

/// The spread of a firing solution checked against the ground along its path.
#[derive(Debug, Clone, PartialEq)]
pub struct FlightCone {
    pub status: ClipStatus,
    /// Share of the 25 sampled rays that hit something, 0 to 1. An estimate of the share of shells
    /// lost on the way, if shells spread evenly over the cone.
    pub clip_fraction: f32,
    /// `(dist_m, clearance_m)`: the nearest point at which any ray hits, and the deepest any ray goes
    /// into an obstacle (m, negative). None when every ray is clear.
    pub worst_clip: Option<(f32, f32)>,
    /// The envelope of the spread along the path, from the weapon to the target.
    pub samples: Vec<ConeSample>,
}

/// Envelope slices in `FlightCone::samples`, not counting the one at the weapon.
const CONE_SLICES: usize = 32;

/// The spread of shells fired by `w` at speed `v` and barrel angle `theta` (rad) at a target `range` m
/// away and `dh` m higher, checked against `ground_at(along_m, lateral_m)`: the height of whatever
/// stands there (terrain, a wall, a tree) relative to the muzzle, `along_m` down the line of fire and
/// `lateral_m` to its right. The weapon's spread (`moa`, the full cone) is taken as two standard
/// deviations either way, an assumption, and sampled by a fixed 5 x 5 grid of rays at -2, -1, 0, +1
/// and +2 sigma in elevation and in azimuth, the corners pulled in onto the edge of the cone. Each ray
/// is followed up to the target or to where it comes down at the target's height, whichever is
/// nearer, and stops one step short of that, as `path_obstruction` does, so the target's own ground
/// doesn't count as a hit. All of it is an estimate.
pub fn flightpath_cone(w: &Weapon, v: f32, theta: f32, range: f32, dh: f32, ground_at: impl Fn(f32, f32) -> f32) -> FlightCone {
    let empty = FlightCone { status: ClipStatus::Clear, clip_fraction: 0.0, worst_clip: None, samples: Vec::new() };
    if v <= 0.0 || range <= 0.0 || !theta.is_finite() {
        return empty;
    }
    let half = (w.moa / 60.0).to_radians() / 2.0;
    let sigma = half / 2.0;
    // (elevation offset, azimuth offset) of each ray, the aimed one first
    let mut rays: Vec<(f32, f32)> = vec![(0.0, 0.0)];
    for i in -2i32..=2 {
        for j in -2i32..=2 {
            if (i, j) == (0, 0) {
                continue;
            }
            let (mut de, mut da) = (i as f32 * sigma, j as f32 * sigma);
            let r = de.hypot(da);
            if r > half {
                (de, da) = (de * half / r, da * half / r);
            }
            rays.push((de, da));
        }
    }
    // about 600 steps over the path, never coarser than 2 m so a wall near the weapon is not stepped over
    let step = (range / 600.0).clamp(0.25, 2.0);
    let mut hits = 0usize;
    let mut first_hit = f32::INFINITY;
    let mut deepest = 0.0f32;
    let mut center_hit = false;
    for (k, &(de, da)) in rays.iter().enumerate() {
        let (el, ca) = (theta + de, da.cos());
        // where this ray comes down at the target's height, measured down the line of fire
        let lands = distance_for_elevation(w, v, el * MILS_PER_RAD, dh).map_or(range, |s| s * ca);
        let limit = range.min(lands);
        let n = (limit / step).floor() as u32;
        let mut hit: Option<f32> = None;
        let mut low = 0.0f32;
        for i in 1..n {
            let d = i as f32 * step;
            let Some((h, _)) = flight_at(w, v, el, d / ca) else { break };
            let clearance = h - ground_at(d, d * da.tan());
            if clearance <= 0.0 {
                hit.get_or_insert(d);
                low = low.min(clearance);
            }
        }
        if let Some(d) = hit {
            hits += 1;
            first_hit = first_hit.min(d);
            deepest = deepest.min(low);
            if k == 0 {
                center_hit = true;
            }
        }
    }
    let status = if center_hit {
        ClipStatus::Blocked
    } else if hits > 0 {
        ClipStatus::PartialClip
    } else {
        ClipStatus::Clear
    };
    let samples = (0..=CONE_SLICES)
        .filter_map(|k| {
            let d = range * k as f32 / CONE_SLICES as f32;
            let (nominal_z, _) = flight_at(w, v, theta, d)?;
            let (mut low_z, mut high_z) = (nominal_z, nominal_z);
            for &(de, da) in &rays {
                if let Some((h, _)) = flight_at(w, v, theta + de, d / da.cos()) {
                    low_z = low_z.min(h);
                    high_z = high_z.max(h);
                }
            }
            Some(ConeSample { dist_m: d, nominal_z, low_z, high_z, lateral_half_m: d * half.tan() })
        })
        .collect();
    FlightCone {
        status,
        clip_fraction: hits as f32 / rays.len() as f32,
        worst_clip: if hits > 0 { Some((first_hit, deepest)) } else { None },
        samples,
    }
}

// ---- Counter-battery: where did the shell come from (#506) ----

/// Default angular tolerance (degrees, each side) of a heard thump bearing.
pub const THUMP_TOL_DEG: f32 = 10.0;
/// How far a timed thump-to-impact gap may be off (s): the thump and the burst are both judged by ear and eye.
pub const GAP_TOL_S: f32 = 1.0;

/// What is known about one impact, to work back to the tube that fired it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReverseOriginInput {
    /// Where the shell landed (map metres, y south).
    pub impact: (f32, f32),
    /// The weapon that fired: a mortar or a rocket pod. Anything else has no origin to estimate.
    pub weapon: crate::session::DeployableKind,
    /// Compass degrees (0 = north, clockwise) from the impact towards the heard tube thump.
    pub bearing_deg: Option<f32>,
    /// How far off the bearing may be (degrees, each side).
    pub tol_deg: f32,
    /// Seconds between the thump of the shot and the shell landing, as timed.
    pub gap_s: Option<f32>,
    /// Height of the impact over the firing point (m); 0 when unknown.
    pub dh: f32,
    /// Use the height-aware reach for the far limit.
    pub real_max: bool,
}

impl ReverseOriginInput {
    pub fn new(impact: (f32, f32), weapon: crate::session::DeployableKind) -> Self {
        ReverseOriginInput { impact, weapon, bearing_deg: None, tol_deg: THUMP_TOL_DEG, gap_s: None, dh: 0.0, real_max: false }
    }
}

/// How far from the impact the firing point may be, and in which direction.
#[derive(Debug, Clone, PartialEq)]
pub struct OriginBand {
    pub weapon: &'static str,
    pub min_range_m: f32,
    pub likely_range_m: f32,
    pub max_range_m: f32,
    /// Map-plane angles (atan2(y, x); 0 = east, y south) of the sector's two edges, when a bearing was heard.
    pub sector: Option<(f32, f32)>,
    /// The likely-range arc as map points: the sector, or the whole circle with no bearing.
    pub arc: Vec<(f32, f32)>,
}

/// Map-plane angle (atan2(y, x), y south) of a compass bearing (0 = north, clockwise).
fn compass_to_angle(deg: f32) -> f32 {
    let r = deg.to_radians();
    (-r.cos()).atan2(r.sin())
}

/// Time (s) from the thump heard at the impact to the shell landing, for a firing point `d` m away.
/// None when the weapon can't reach that far.
fn gap_at(w: &Weapon, d: f32, dh: f32) -> Option<f32> {
    let mils = elevation_mils_weapon(w, w.velocity, d, dh, w.arc)?;
    let t = flight_time(w, w.velocity, mils, d)?;
    Some(t - d / crate::acoustics::C_SOUND)
}

/// The range in `[lo, hi]` where the thump-to-impact gap is `dt`: the first crossing on a grid, refined
/// by bisection; the closest grid point when the gap is outside what the weapon gives.
fn range_for_gap(w: &Weapon, dt: f32, dh: f32, lo: f32, hi: f32) -> Option<f32> {
    const N: usize = 200;
    let step = (hi - lo) / N as f32;
    let mut prev: Option<(f32, f32)> = None;
    let mut best: Option<(f32, f32)> = None;
    for k in 0..=N {
        let d = lo + step * k as f32;
        let Some(g) = gap_at(w, d, dh) else { continue };
        if best.is_none_or(|b| (g - dt).abs() < (b.1 - dt).abs()) {
            best = Some((d, g));
        }
        if let Some((pd, pg)) = prev {
            if (pg - dt) * (g - dt) <= 0.0 {
                let (mut a, mut b) = (pd, d);
                for _ in 0..30 {
                    let m = 0.5 * (a + b);
                    match gap_at(w, m, dh) {
                        Some(gm) if (gm - dt) * (pg - dt) > 0.0 => a = m,
                        _ => b = m,
                    }
                }
                return Some(0.5 * (a + b));
            }
        }
        prev = Some((d, g));
    }
    best.map(|b| b.0)
}

/// Smallest and largest thump-to-impact gap (s) the weapon achieves over `[lo, hi]`, or None if unreachable.
fn gap_span(w: &Weapon, dh: f32, lo: f32, hi: f32) -> Option<(f32, f32)> {
    const N: usize = 200;
    let step = (hi - lo) / N as f32;
    let mut span: Option<(f32, f32)> = None;
    for k in 0..=N {
        if let Some(g) = gap_at(w, lo + step * k as f32, dh) {
            span = Some(span.map_or((g, g), |(a, b)| (a.min(g), b.max(g))));
        }
    }
    span
}

/// Work back from an impact to the band the firing tube must be in (#506). An estimate: no drag, no wind,
/// flat ground unless `dh` says otherwise. The range limits are the weapon's own; a timed gap narrows
/// them, a heard bearing turns the ring into a sector.
pub fn reverse_origin(inp: &ReverseOriginInput) -> Option<OriginBand> {
    let name = weapon_for_deployable(inp.weapon)?;
    let w = weapon(name);
    let lim = range_limits(&w, w.velocity, inp.dh, inp.real_max);
    if !lim.reachable() {
        return None;
    }
    let (mut min_r, mut max_r) = (lim.min_m, lim.max_m);
    let mut likely = 0.5 * (min_r + max_r);
    if let Some(dt) = inp.gap_s.filter(|g| g.is_finite() && *g > 0.0) {
        // Out-of-range gap clues should yield None rather than collapsing to a zero-width ring.
        let (g_lo, g_hi) = gap_span(&w, inp.dh, min_r, max_r)?;
        if dt + GAP_TOL_S < g_lo || dt - GAP_TOL_S > g_hi {
            return None;
        }
        let d = range_for_gap(&w, dt, inp.dh, min_r, max_r)?;
        // High-angle mortars have shorter flight time at longer range, so gap(d) decreases with d;
        // low-angle rockets increase with d. Taking min/max of both tolerance bounds handles both.
        let lo_r = range_for_gap(&w, (dt - GAP_TOL_S).max(0.0), inp.dh, min_r, max_r).unwrap_or(min_r);
        let hi_r = range_for_gap(&w, dt + GAP_TOL_S, inp.dh, min_r, max_r).unwrap_or(max_r);
        likely = d;
        min_r = lo_r.min(hi_r).min(d).max(min_r);
        max_r = lo_r.max(hi_r).max(d).min(max_r);
    }
    let bearing = inp.bearing_deg.filter(|b| b.is_finite());
    let tol = if inp.tol_deg.is_nan() { 0.0 } else { inp.tol_deg.clamp(0.0, 180.0) };
    // 180 deg tolerance covers the full circle rather than an inverted or empty sector.
    let bearing = bearing.filter(|_| tol < 180.0);
    let sector = bearing.map(|b| (compass_to_angle(b - tol), compass_to_angle(b + tol)));
    const STEPS: usize = 48;
    let arc = (0..=STEPS)
        .map(|k| {
            let f = k as f32 / STEPS as f32;
            let a = match bearing {
                Some(b) => compass_to_angle(b - tol + 2.0 * tol * f),
                None => f * 2.0 * PI,
            };
            (inp.impact.0 + likely * a.cos(), inp.impact.1 + likely * a.sin())
        })
        .collect();
    Some(OriginBand { weapon: name, min_range_m: min_r, likely_range_m: likely, max_range_m: max_r, sector, arc })
}

/// Shortest signed angle difference, in (-pi, pi].
fn wrap_pi(a: f32) -> f32 {
    let mut a = a % (2.0 * PI);
    if a > PI {
        a -= 2.0 * PI;
    } else if a <= -PI {
        a += 2.0 * PI;
    }
    a
}

impl OriginBand {
    /// Whether a map point lies inside the band: between the two ranges and inside the sector.
    pub fn contains(&self, impact: (f32, f32), p: (f32, f32)) -> bool {
        let (dx, dy) = (p.0 - impact.0, p.1 - impact.1);
        let d = dx.hypot(dy);
        if d < self.min_range_m || d > self.max_range_m {
            return false;
        }
        match self.sector {
            None => true,
            Some((a0, a1)) => {
                // the sector runs clockwise on the compass, which is a growing angle with y south
                let width = (a1 - a0).rem_euclid(2.0 * PI);
                let mid = a0 + width * 0.5;
                wrap_pi(dy.atan2(dx) - mid).abs() <= width * 0.5 + 1e-4
            }
        }
    }
}

/// Candidate firing points inside the band on `step`-metre cells, kept only where `buildable(x, y)` says
/// the enemy can set a tube up (not water, not a protection zone). Pass `emplacement::buildable` in it.
pub fn origin_cells(band: &OriginBand, impact: (f32, f32), step: f32, buildable: impl Fn(f32, f32) -> bool) -> Vec<(f32, f32)> {
    let step = step.max(1.0);
    let n = (band.max_range_m / step).ceil() as i32;
    let mut out = Vec::new();
    for j in -n..=n {
        for i in -n..=n {
            let p = (impact.0 + i as f32 * step, impact.1 + j as f32 * step);
            if band.contains(impact, p) && buildable(p.0, p.1) {
                out.push(p);
            }
        }
    }
    out
}

/// Weight each candidate origin by a prior (the FOB-hunt search chances round a HAB, or the FOB model's
/// presence), normalised to sum 1, best first. A zero prior everywhere gives equal weights.
pub fn score_origins(cells: &[(f32, f32)], prior: impl Fn(f32, f32) -> f32) -> Vec<(f32, f32, f32)> {
    let mut v: Vec<(f32, f32, f32)> = cells.iter().map(|c| (c.0, c.1, prior(c.0, c.1).max(0.0))).collect();
    let sum: f32 = v.iter().map(|c| c.2).sum();
    let n = v.len() as f32;
    for c in &mut v {
        c.2 = if sum > 0.0 { c.2 / sum } else { 1.0 / n.max(1.0) };
    }
    v.sort_by(|a, b| b.2.total_cmp(&a.2));
    v
}

/// The FOB-hunt prior for `score_origins`: the chance a radio is within 50 m of the point, summed over
/// the searches round the HABs we know about.
pub fn fobhunt_prior(searches: &[crate::fobhunt::Search], x: f32, y: f32) -> f32 {
    searches.iter().map(|s| s.within(x, y, 50.0)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_origin_without_clues_is_the_weapons_limits() {
        use crate::session::DeployableKind as D;
        assert!(reverse_origin(&ReverseOriginInput::new((0.0, 0.0), D::Hmg)).is_none());
        let b = reverse_origin(&ReverseOriginInput::new((100.0, 100.0), D::Mortar)).unwrap();
        let w = weapon("Mortar");
        let lim = range_limits(&w, w.velocity, 0.0, false);
        assert_eq!((b.weapon, b.min_range_m, b.max_range_m), ("Mortar", lim.min_m, lim.max_m));
        assert!(b.sector.is_none() && b.arc.len() > 8);
        assert!(reverse_origin(&ReverseOriginInput::new((0.0, 0.0), D::RocketPod)).is_some_and(|b| b.weapon == "UB-32"));
    }

    #[test]
    fn a_timed_gap_gives_back_the_range_it_came_from() {
        use crate::session::DeployableKind as D;
        let w = weapon("Mortar");
        let d = 700.0;
        let gap = gap_at(&w, d, 0.0).unwrap();
        let mut inp = ReverseOriginInput::new((0.0, 0.0), D::Mortar);
        inp.gap_s = Some(gap);
        let b = reverse_origin(&inp).unwrap();
        assert!((b.likely_range_m - d).abs() < 2.0, "{}", b.likely_range_m);
        assert!(b.min_range_m < d && d < b.max_range_m);
        assert!(b.max_range_m - b.min_range_m < 1000.0);
    }

    #[test]
    fn a_bearing_makes_a_sector_pointing_that_way() {
        use crate::session::DeployableKind as D;
        let mut inp = ReverseOriginInput::new((1000.0, 1000.0), D::Mortar);
        inp.bearing_deg = Some(90.0);
        inp.tol_deg = 10.0;
        let b = reverse_origin(&inp).unwrap();
        let r = 0.5 * (b.min_range_m + b.max_range_m);
        // due east is in, due west and due north are out
        assert!(b.contains((1000.0, 1000.0), (1000.0 + r, 1000.0)));
        assert!(!b.contains((1000.0, 1000.0), (1000.0 - r, 1000.0)));
        assert!(!b.contains((1000.0, 1000.0), (1000.0, 1000.0 - r)));
        // north-up: bearing 0 is towards smaller y
        inp.bearing_deg = Some(0.0);
        let n = reverse_origin(&inp).unwrap();
        assert!(n.contains((1000.0, 1000.0), (1000.0, 1000.0 - r)));
        assert!(n.arc.iter().all(|p| p.1 < 1000.0));
    }

    #[test]
    fn out_of_range_thump_gap_returns_none() {
        use crate::session::DeployableKind as D;
        for kind in [D::Mortar, D::RocketPod] {
            let mut too_high = ReverseOriginInput::new((0.0, 0.0), kind);
            too_high.gap_s = Some(500.0);
            assert!(reverse_origin(&too_high).is_none());
        }
        let mut too_low_mortar = ReverseOriginInput::new((0.0, 0.0), D::Mortar);
        too_low_mortar.gap_s = Some(8.0);
        assert!(reverse_origin(&too_low_mortar).is_none());
    }

    #[test]
    fn wide_sector_tolerance_and_full_circle_behave_accurately() {
        use crate::session::DeployableKind as D;
        let c = (1000.0, 1000.0);
        let mut inp = ReverseOriginInput::new(c, D::Mortar);
        inp.bearing_deg = Some(90.0);
        inp.tol_deg = 120.0;
        let b = reverse_origin(&inp).unwrap();
        let r = 0.5 * (b.min_range_m + b.max_range_m);
        assert!(b.contains(c, (c.0 + r, c.1)));
        assert!(b.contains(c, (c.0, c.1 + r)));
        assert!(b.contains(c, (c.0, c.1 - r)));
        assert!(!b.contains(c, (c.0 - r, c.1)));

        inp.tol_deg = 180.0;
        let full = reverse_origin(&inp).unwrap();
        assert!(full.sector.is_none());
        assert!(full.contains(c, (c.0 - r, c.1)));
    }

    #[test]
    fn origin_cells_skip_unbuildable_ground_and_scores_sum_to_one() {
        use crate::session::DeployableKind as D;
        let b = reverse_origin(&ReverseOriginInput::new((1500.0, 1500.0), D::Mortar)).unwrap();
        let all = origin_cells(&b, (1500.0, 1500.0), 100.0, |_, _| true);
        let dry = origin_cells(&b, (1500.0, 1500.0), 100.0, |x, _| x < 1500.0);
        assert!(!dry.is_empty() && dry.len() < all.len());
        assert!(dry.iter().all(|c| c.0 < 1500.0));
        let s = score_origins(&dry, |x, _| if x < 1000.0 { 3.0 } else { 1.0 });
        assert!((s.iter().map(|c| c.2).sum::<f32>() - 1.0).abs() < 1e-3);
        assert!(s[0].2 >= s[s.len() - 1].2 && s[0].0 < 1000.0);
        let flat = score_origins(&dry, |_, _| 0.0);
        assert!((flat[0].2 - 1.0 / dry.len() as f32).abs() < 1e-6);
    }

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

    #[test]
    fn circle_shares_of_an_even_ellipse() {
        // even disc of radius R: share inside r is (r/R)², so CEP = R/√2 and R95 = R·√0.95
        assert!((ellipse_radius_holding(10.0, 10.0, 0.5) - 7.0711).abs() < 0.01);
        assert!((ellipse_radius_holding(10.0, 10.0, 0.95) - 9.7468).abs() < 0.01);
        // a 10 x 5 ellipse, checked by counting a fine grid of points inside it
        let (a, b) = (10.0f64, 5.0f64);
        let n = 800;
        let mut inside: Vec<f64> = Vec::new();
        for i in 0..n {
            for j in 0..n {
                let x = -a + (i as f64 + 0.5) * 2.0 * a / n as f64;
                let y = -b + (j as f64 + 0.5) * 2.0 * b / n as f64;
                if (x / a).powi(2) + (y / b).powi(2) <= 1.0 {
                    inside.push(x.hypot(y));
                }
            }
        }
        inside.sort_by(f64::total_cmp);
        for q in [0.5, 0.95] {
            let want = inside[(q * inside.len() as f64) as usize] as f32;
            let got = ellipse_radius_holding(a as f32, b as f32, q as f32);
            assert!((got - want).abs() < 0.03, "{q}: {got} vs {want}");
        }
    }

    #[test]
    fn dispersion_matches_the_wiki_worked_example() {
        // SquadCalc's Deducing Spread example: standard mortar, 1327 mil (1.305 rad), 110 m/s, about
        // 31 m deep and 19.9 m wide, so half axes of about 15.5 m and 10 m
        let w = weapon("Mortar");
        let range = distance_for_elevation(&w, 110.0, 1.305 * MILS_PER_RAD, 0.0).unwrap();
        let d = dispersion_ellipse(&w, 110.0, 1.305, range, 0.0).unwrap();
        assert!((d.range_radius_m - 15.5).abs() < 1.0, "range {}", d.range_radius_m);
        assert!((d.cross_radius_m - 9.95).abs() < 0.5, "cross {}", d.cross_radius_m);
        assert!(d.cep_50_m > d.cross_radius_m / 2.0f32.sqrt() && d.cep_50_m < d.range_radius_m / 2.0f32.sqrt());
        assert!(d.r95_m > d.cep_50_m && d.r95_m < d.range_radius_m);
        // no drag on flat ground: it comes down as steeply as it went up (74.8°), in 2·v·sinθ/g s
        assert!((d.descent_deg - 1.305f32.to_degrees()).abs() < 0.2, "{}", d.descent_deg);
        assert!((d.flight_s - 2.0 * 110.0 * 1.305f32.sin() / GRAVITY).abs() < 0.05);
        // lethal and wound circles from the same wiki
        assert!((d.radii.lethal_m - 6.55).abs() < 0.1 && (d.radii.injury_m - 12.6).abs() < 0.1);
    }

    #[test]
    fn dispersion_is_tightest_in_range_near_forty_five_degrees() {
        // dR/dθ = 2v²·cos 2θ / g is zero at 45°, so the range spread there is far smaller than for a
        // steep shot, while the cross spread grows with the longer path
        let w = weapon("Mortar");
        let flat = |deg: f32| {
            let t = deg.to_radians();
            let r = distance_for_elevation(&w, 110.0, t * MILS_PER_RAD, 0.0).unwrap();
            dispersion_ellipse(&w, 110.0, t, r, 0.0).unwrap()
        };
        let (mid, steep) = (flat(46.0), flat(80.0));
        assert!(mid.range_radius_m < steep.range_radius_m / 4.0, "{} vs {}", mid.range_radius_m, steep.range_radius_m);
        // a target below the gun is reached further out, with a longer path across
        let t = 1.2;
        let up = dispersion_ellipse(&w, 110.0, t, distance_for_elevation(&w, 110.0, t * MILS_PER_RAD, 30.0).unwrap(), 30.0).unwrap();
        let down = dispersion_ellipse(&w, 110.0, t, distance_for_elevation(&w, 110.0, t * MILS_PER_RAD, -30.0).unwrap(), -30.0).unwrap();
        assert!(down.cross_radius_m > up.cross_radius_m);
        assert!(dispersion_ellipse(&w, 0.0, t, 500.0, 0.0).is_none());
        assert!(dispersion_ellipse(&w, 110.0, t, 0.0, 0.0).is_none());
    }

    #[test]
    fn radii_per_class() {
        assert_eq!(class_of(&weapon("Mortar")), WeaponClass::Mortar);
        assert_eq!(class_of(&weapon("M1064 M121 (impact)")), WeaponClass::Mortar);
        assert_eq!(class_of(&weapon("BM-21 Grad")), WeaponClass::Rocket);
        assert_eq!(class_of(&weapon("Hell Cannon")), WeaponClass::Rocket);
        assert_eq!(class_of(&weapon("AGS-17")), WeaponClass::Grenade);
        assert_eq!(class_of(&weapon("Mk19 (tripod)")), WeaponClass::Grenade);
        // Grad falls off linearly (falloff 1): 35 − (hp/140)·(35 − 1)
        let r = radii(&weapon("BM-21 Grad"));
        assert!((r.lethal_m - (35.0 - 100.0 / 140.0 * 34.0)).abs() < 1e-3, "{}", r.lethal_m);
        assert!((r.injury_m - (35.0 - 25.0 / 140.0 * 34.0)).abs() < 1e-3);
        assert_eq!(r.damage_edge_m, 35.0);
        for w in WEAPONS {
            let r = radii(&w);
            assert!(r.lethal_m <= r.injury_m && r.injury_m <= r.damage_edge_m, "{}", w.name);
        }
    }

    #[test]
    fn bracketing_salvo_walks_the_rounds() {
        // worked example, standard mortar at 600 m on flat ground: tan θ = (d + √(d² − 4a²)) / 2a with
        // a = g·d²/2v² = 145.49, so θ = 75.50° (1342 mil), and the flight is d / (v·cos θ) = 21.8 s
        let w = weapon("Mortar");
        let s = bracketing_salvo(&w, 600.0, 0.0, 50.0);
        assert_eq!(s.three.iter().map(|r| r.offset_m).collect::<Vec<_>>(), [-50.0, 0.0, 50.0]);
        assert_eq!(s.five.iter().map(|r| r.range_m).collect::<Vec<_>>(), [500.0, 550.0, 600.0, 650.0, 700.0]);
        let mid = &s.three[1];
        assert!((mid.mils.unwrap() - 1342.1).abs() < 0.5, "{:?}", mid.mils);
        assert!((mid.degrees.unwrap() - 75.50).abs() < 0.02);
        assert!((mid.flight_s.unwrap() - 21.78).abs() < 0.03, "{:?}", mid.flight_s);
        // the high arc climbs less for a longer shot, so the long round flies shortest
        let m: Vec<f32> = s.five.iter().map(|r| r.mils.unwrap()).collect();
        assert!(m.windows(2).all(|p| p[0] > p[1]));
        let tof = |d: f32| {
            let t = elevation_mils(110.0, d, 0.0).unwrap() / MILS_PER_RAD;
            d / (110.0 * t.cos())
        };
        assert!((s.tot_delta_s - (tof(500.0) - tof(700.0))).abs() < 0.05, "{}", s.tot_delta_s);
        // time on target: the short round goes first, the long one waits out the difference
        assert_eq!(s.three[0].fire_after_s, Some(0.0));
        let wait = s.three[2].fire_after_s.unwrap();
        assert!((wait - (tof(550.0) - tof(650.0))).abs() < 0.05, "{wait}");
        for r in &s.five {
            assert!((r.fire_after_s.unwrap() + r.flight_s.unwrap() - tof(500.0)).abs() < 0.05);
        }
    }

    #[test]
    fn bracketing_salvo_reads_the_sight_and_flags_rounds_out_of_reach() {
        // the technical mortar's sight reads 5° under the barrel
        let s = bracketing_salvo(&weapon("Tech.Mortar"), 600.0, 0.0, 50.0);
        let plain = bracketing_salvo(&weapon("Mortar"), 600.0, 0.0, 50.0);
        assert!((plain.three[1].degrees.unwrap() - s.three[1].degrees.unwrap() - 5.0).abs() < 0.01);
        // the standard mortar reaches about 1237 m: the last two rounds of a walk from 1200 m can't go
        let far = bracketing_salvo(&weapon("Mortar"), 1200.0, 0.0, 25.0);
        assert!(far.five[2].mils.is_some() && far.five[4].mils.is_none());
        assert_eq!(far.five[4].error, Some(AimError::OutOfRange));
        assert_eq!(far.five[4].fire_after_s, None);
        // and too close is too steep
        let near = bracketing_salvo(&weapon("Mortar"), 60.0, 0.0, 20.0);
        assert_eq!(near.five[0].error, Some(AimError::TooHigh));
        // a target 40 m up needs a different aim than one on the flat
        let up = bracketing_salvo(&weapon("Mortar"), 600.0, 40.0, 50.0);
        assert!(up.three[1].mils.unwrap() < plain.three[1].mils.unwrap());
    }

    /// Flat-ground range without drag, R = v²·sin 2θ / (g·scale): a separate worked formula.
    fn flat_range(v: f32, deg: f32, gscale: f32) -> f32 {
        v * v * (2.0 * deg.to_radians()).sin() / (GRAVITY * gscale)
    }

    #[test]
    fn range_limits_give_the_dead_zone_and_the_reach() {
        // standard mortar: the steepest barrel (88.875°) comes down 48.6 m out, inside the data's 51 m
        let m = weapon("Mortar");
        assert!((flat_range(110.0, 88.875, 1.0) - 48.57).abs() < 0.05);
        let r = range_limits(&m, m.velocity, 0.0, false);
        assert_eq!(r.min_m, 51.0);
        // 45° is inside its limits, so the reach is v²/g
        assert!((r.max_m - 110.0 * 110.0 / GRAVITY).abs() < 1.0, "{}", r.max_m);
        // M121: its 85° limit comes down at 358 m, past the data's 340 m; its 50° floor caps the reach
        let c = weapon("M1064 M121 (impact)");
        let r = range_limits(&c, c.velocity, 0.0, false);
        assert!((r.min_m - flat_range(142.0, 85.0, 1.0)).abs() < 0.5, "{}", r.min_m);
        assert!((r.min_m - 358.0).abs() < 0.5);
        assert!((r.max_m - flat_range(142.0, 50.0, 1.0)).abs() < 1.0, "{}", r.max_m);
        assert!(r.contains(1000.0) && !r.contains(300.0) && !r.contains(2100.0) && r.reachable());
        // Grad, low arc: its 14.2° floor keeps it off anything nearer than about 972 m
        let g = weapon("BM-21 Grad");
        let r = range_limits(&g, g.velocity, 0.0, false);
        assert!((r.min_m - flat_range(200.0, 14.2, 2.0)).abs() < 0.5, "{}", r.min_m);
        assert!((r.min_m - 972.6).abs() < 1.0);
        assert!((r.max_m - 200.0 * 200.0 / (GRAVITY * 2.0)).abs() < 3.0, "{}", r.max_m);
        // and the aim agrees on both sides of the close circle
        assert_eq!(aim(&g, g.velocity, r.min_m - 20.0, 0.0), Err(AimError::TooLow));
        assert!(aim(&g, g.velocity, r.min_m + 20.0, 0.0).is_ok());
        // Hell Cannon goes up to 90°: no dead zone from its barrel
        let h = weapon("Hell Cannon");
        let r = range_limits(&h, h.velocity, 0.0, false);
        assert_eq!(r.min_m, 0.0);
        assert!((r.max_m - 95.0 * 95.0 / GRAVITY).abs() < 1.0);
        // low-angle weapons that can point level or below: only the data's minimum distance
        assert_eq!(range_limits(&weapon("Mk19"), 230.0, 0.0, false).min_m, 10.0);
        assert_eq!(range_limits(&weapon("Mk19 (tripod)"), 230.0, 0.0, false).min_m, 10.0);
        let u = weapon("UB-32");
        let r = range_limits(&u, u.velocity, 0.0, false);
        assert_eq!(r.min_m, 0.0);
        assert!((r.max_m - 2082.0).abs() < 8.0, "{}", r.max_m);

        // Technical UB-32 (min_elev = 0.0, decel = 50.0) has no dead zone on flat ground (#549).
        let tu = weapon("Technical UB-32");
        let rt = range_limits(&tu, tu.velocity, 0.0, false);
        assert_eq!(rt.min_m, 0.0);
        assert!(rt.contains(50.0));
        assert!(aim(&tu, tu.velocity, 50.0, 0.0).is_ok());
        assert!(distance_for_elevation(&tu, tu.velocity, 0.0, 0.0).is_none());
        // Small-s flight time avoids f32 cancellation in t_of_s.
        let t_small = t_of_s(&tu, 300.0, 1e-4).unwrap();
        assert!((t_small - 1e-4 / 300.0).abs() < 1e-9, "{t_small}");
    }

    #[test]
    fn range_limits_follow_the_target_height_when_asked() {
        let m = weapon("Mortar");
        let flat = range_limits(&m, m.velocity, 0.0, false);
        // off: the height is ignored for both circles
        assert_eq!(range_limits(&m, m.velocity, 30.0, false), flat);
        assert_eq!(range_limits(&m, m.velocity, -50.0, false), flat);
        // on: a target below is reached further out, one above less far
        assert!(range_limits(&m, m.velocity, -50.0, true).max_m > flat.max_m + 20.0);
        assert!(range_limits(&m, m.velocity, 50.0, true).max_m < flat.max_m - 20.0);
        // M121 at 85° onto a point 30 m up: z(t) = v·sinθ·t − g·t²/2 = 30 on the way down, so
        // t = (v·sinθ + √(v²·sin²θ − 2·g·30)) / g, and the ground distance is v·cosθ·t (about 355 m)
        let c = weapon("M1064 M121 (impact)");
        let th = 85.0f32.to_radians();
        let vs = 142.0 * th.sin();
        let t = (vs + (vs * vs - 2.0 * GRAVITY * 30.0).sqrt()) / GRAVITY;
        let want = 142.0 * th.cos() * t;
        let r = range_limits(&c, c.velocity, 30.0, true);
        assert!((r.min_m - want).abs() < 0.5, "{} vs {want}", r.min_m);
        assert!(r.min_m > 340.0 && r.min_m < 358.0);
        // a target far above anything the shell reaches: nothing between the circles
        let r = range_limits(&m, m.velocity, 5000.0, true);
        assert!(!r.reachable() && !r.contains(500.0));
    }

    #[test]
    fn indirect_fire_deployables_name_their_weapon() {
        use crate::session::DeployableKind;
        assert_eq!(weapon_for_deployable(DeployableKind::Mortar), Some("Mortar"));
        assert_eq!(weapon_for_deployable(DeployableKind::RocketPod), Some("UB-32"));
        for d in [DeployableKind::Hmg, DeployableKind::Tow, DeployableKind::AntiAir, DeployableKind::Spg, DeployableKind::AmmoCrate, DeployableKind::Hesco] {
            assert_eq!(weapon_for_deployable(d), None, "{d:?}");
        }
        // every name it gives is a real table entry, not the mortar fallback
        for d in DeployableKind::ALL {
            if let Some(n) = weapon_for_deployable(d) {
                assert!(WEAPONS.iter().any(|w| w.name == n), "{d:?} -> {n}");
            }
        }
    }

    /// Height of a no-drag shell at ground distance `d`: z = d·tanθ − g·d² / (2·v²·cos²θ).
    fn z_of(v: f32, theta: f32, d: f32) -> f32 {
        d * theta.tan() - GRAVITY * d * d / (2.0 * v * v * theta.cos().powi(2))
    }

    fn mortar_600() -> (Weapon, f32) {
        let w = weapon("Mortar");
        let theta = aim_rad(&w, 110.0, 600.0, 0.0, Arc::High).unwrap();
        (w, theta)
    }

    #[test]
    fn cone_over_open_ground_is_clear() {
        let (w, theta) = mortar_600();
        let c = flightpath_cone(&w, 110.0, theta, 600.0, 0.0, |_, _| 0.0);
        assert_eq!((c.status, c.clip_fraction, c.worst_clip), (ClipStatus::Clear, 0.0, None));
        assert_eq!(c.samples.len(), 33);
        assert_eq!((c.samples[0].dist_m, c.samples[32].dist_m), (0.0, 600.0));
        // the aimed ray lands on the target
        assert!(c.samples[32].nominal_z.abs() < 0.1, "{}", c.samples[32].nominal_z);
        for s in &c.samples {
            assert!((s.nominal_z - z_of(110.0, theta, s.dist_m)).abs() < 0.05, "{s:?}");
            assert!(s.low_z <= s.nominal_z && s.nominal_z <= s.high_z);
        }
        // across: half of the 50 MOA cone (25 arc minutes) either side, 4.36 m wide at 600 m
        assert!((c.samples[32].lateral_half_m - 600.0 * (25.0f32 / 60.0).to_radians().tan()).abs() < 1e-3);
        assert!((c.samples[32].lateral_half_m - 4.363).abs() < 0.01);
        // mid-flight the spread is a few metres tall: the steepest ray against the flattest
        let mid = &c.samples[16];
        let half = (25.0f32 / 60.0).to_radians();
        assert!((mid.high_z - z_of(110.0, theta + half, 300.0)).abs() < 0.1, "{mid:?}");
        assert!((mid.low_z - z_of(110.0, theta - half, 300.0)).abs() < 0.1, "{mid:?}");
        // a low-arc rocket over open ground: clear too, though some rays come down short
        let u = weapon("UB-32");
        let t = aim_rad(&u, 300.0, 1000.0, 0.0, Arc::Low).unwrap();
        assert_eq!(flightpath_cone(&u, 300.0, t, 1000.0, 0.0, |_, _| 0.0).status, ClipStatus::Clear);
        // nothing to check
        assert_eq!(flightpath_cone(&w, 110.0, theta, 0.0, 0.0, |_, _| 0.0).samples.len(), 0);
        assert_eq!(flightpath_cone(&w, 0.0, theta, 600.0, 0.0, |_, _| 0.0).status, ClipStatus::Clear);
    }

    #[test]
    fn a_wall_near_the_tube_clips_the_low_side_of_the_cone() {
        let (w, theta) = mortar_600();
        let half = (25.0f32 / 60.0).to_radians();
        // a wall 10 to 16 m out, three quarters of the way from the aimed ray down to the flattest ray
        let (zc, zl) = (z_of(110.0, theta, 10.0), z_of(110.0, theta - half, 10.0));
        assert!(zc - zl > 0.5, "{zc} {zl}");
        let top = zc + 0.75 * (zl - zc);
        let wall = |along: f32, _: f32| if (10.0..16.0).contains(&along) { top } else { 0.0 };
        let c = flightpath_cone(&w, 110.0, theta, 600.0, 0.0, wall);
        assert_eq!(c.status, ClipStatus::PartialClip);
        // the rays more than 3/4 of the half angle low: straight down (-2 sigma, 0) and the two beside
        // it pulled onto the cone's edge (-2, ±1 sigma at 0.89 of the half angle)
        assert!((c.clip_fraction - 3.0 / 25.0).abs() < 1e-6, "{}", c.clip_fraction);
        let (d, clear) = c.worst_clip.unwrap();
        assert!((d - 10.0).abs() < 1e-3, "{d}");
        assert!(clear < 0.0 && clear >= zl - top - 0.01, "{clear}");
        // raise the wall past the aimed ray and the shot is blocked
        let high = zc + 0.2;
        let c = flightpath_cone(&w, 110.0, theta, 600.0, 0.0, |a, _| if (10.0..16.0).contains(&a) { high } else { 0.0 });
        assert_eq!(c.status, ClipStatus::Blocked);
        assert!(c.clip_fraction > 0.5 && c.clip_fraction < 1.0, "{}", c.clip_fraction);
    }

    #[test]
    fn a_building_beside_the_line_of_fire_clips_one_side() {
        let (w, theta) = mortar_600();
        // a tall building from 8 to 14 m out, starting 1 cm right of the line of fire
        let right = |along: f32, lat: f32| if (8.0..14.0).contains(&along) && lat > 0.01 { 1000.0 } else { 0.0 };
        let c = flightpath_cone(&w, 110.0, theta, 600.0, 0.0, right);
        assert_eq!(c.status, ClipStatus::PartialClip);
        // the two columns of rays aimed right: 10 of 25
        assert!((c.clip_fraction - 0.4).abs() < 1e-6, "{}", c.clip_fraction);
        assert!((c.worst_clip.unwrap().0 - 8.0).abs() < 1e-3);
        let left = |along: f32, lat: f32| if (8.0..14.0).contains(&along) && lat < -0.01 { 1000.0 } else { 0.0 };
        assert!((flightpath_cone(&w, 110.0, theta, 600.0, 0.0, left).clip_fraction - 0.4).abs() < 1e-6);
    }

    #[test]
    fn an_obstacle_on_the_aimed_ray_blocks() {
        let (w, theta) = mortar_600();
        // a tall hill mid-path stops every ray
        let hill = |along: f32, _: f32| if (280.0..320.0).contains(&along) { 5000.0 } else { 0.0 };
        let c = flightpath_cone(&w, 110.0, theta, 600.0, 0.0, hill);
        assert_eq!((c.status, c.clip_fraction), (ClipStatus::Blocked, 1.0));
        let (d, clear) = c.worst_clip.unwrap();
        assert!((280.0..320.0).contains(&d) && clear < -1000.0, "{d} {clear}");
        // a thin pole right on the line of fire: only the middle column, but the aimed ray is in it
        let pole = |along: f32, lat: f32| if (10.0..13.0).contains(&along) && lat.abs() < 1e-3 { 1000.0 } else { 0.0 };
        let c = flightpath_cone(&w, 110.0, theta, 600.0, 0.0, pole);
        assert_eq!(c.status, ClipStatus::Blocked);
        assert!((c.clip_fraction - 5.0 / 25.0).abs() < 1e-6, "{}", c.clip_fraction);
    }
}
