//! How far away a heard shot or engine is, for a Sound mark: from the gap between a bullet's crack and
//! the muzzle's thump when there is one, otherwise from how far that kind of sound carries.
//!
//! Crack and thump. A supersonic bullet's crack reaches you about when the bullet passes, `d / v`
//! after the shot; the muzzle report comes at the speed of sound, `d / c`. The gap is
//! `dt = d / c - d / v`, so `d = dt * c * v / (v - c)`. The bullet slows on the way, so `v` is a band.
//!
//! Hearing. Without a gap, the source can be anywhere you could hear it. If it is equally likely
//! anywhere in that circle, a share `k` of the area lies within `R * sqrt(k)`: half within R / sqrt 2.
//!
//! Every hearing radius here is a GUESS: Squad's sound attenuation distances are not in the data
//! this app reads and were not checked in the game. Bullet speeds are ESTIMATES from published
//! real-world muzzle velocities, lowered at the slow end for the bullet slowing in flight.

/// Speed of sound in air at about 20 degrees C (m/s).
pub const C_SOUND: f32 = 343.0;
/// How far off a person's timing of a crack and a thump can be (s). A guess.
pub const TIMING_S: f32 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundClass {
    Rifle,
    Mg,
    Autocannon,
    TankGun,
    AtLaunch,
    MortarFire,
    Helicopter,
    LogiEngine,
}

impl SoundClass {
    pub const ALL: [SoundClass; 8] = [
        SoundClass::Rifle,
        SoundClass::Mg,
        SoundClass::Autocannon,
        SoundClass::TankGun,
        SoundClass::AtLaunch,
        SoundClass::MortarFire,
        SoundClass::Helicopter,
        SoundClass::LogiEngine,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SoundClass::Rifle => "Rifle",
            SoundClass::Mg => "Machine gun",
            SoundClass::Autocannon => "Autocannon",
            SoundClass::TankGun => "Tank gun",
            SoundClass::AtLaunch => "AT launch",
            SoundClass::MortarFire => "Mortar firing",
            SoundClass::Helicopter => "Helicopter",
            SoundClass::LogiEngine => "Logi engine",
        }
    }

    /// How far the sound carries (m). Guesses, see the module notes.
    pub fn radius(self) -> f32 {
        match self {
            SoundClass::Rifle => 800.0,
            SoundClass::Mg => 1000.0,
            SoundClass::Autocannon => 1500.0,
            SoundClass::TankGun => 2500.0,
            SoundClass::AtLaunch => 600.0,
            SoundClass::MortarFire => 1000.0,
            SoundClass::Helicopter => 1500.0,
            SoundClass::LogiEngine => 300.0,
        }
    }

    /// Average bullet speed over the flight (slow, typical, fast; m/s) for rounds that crack. None for
    /// sounds with no supersonic round. Estimates: 5.56 mm leaves at about 900 to 940 m/s and 7.62x39
    /// at about 715; 30 mm APDS about 1120 and HE about 960; 120 and 125 mm sabot 1650 to 1750 and HEAT
    /// about 1100.
    pub fn speeds(self) -> Option<(f32, f32, f32)> {
        match self {
            SoundClass::Rifle => Some((650.0, 850.0, 930.0)),
            SoundClass::Mg => Some((650.0, 820.0, 915.0)),
            SoundClass::Autocannon => Some((850.0, 980.0, 1120.0)),
            SoundClass::TankGun => Some((1000.0, 1500.0, 1750.0)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    CrackThump,
    Hearing,
}

/// A distance band (m) for a heard sound, and how far that sound carries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    pub min: f32,
    pub likely: f32,
    pub max: f32,
    pub radius: f32,
    pub method: Method,
}

impl Estimate {
    /// The crack-thump distance is further than this sound should carry: the gap was mistimed, or the
    /// sound is something else.
    pub fn past_hearing(&self) -> bool {
        self.likely > self.radius
    }
}

/// Distance for a crack-to-thump gap `dt` (s) and bullet speed `v` (m/s).
pub fn crack_thump_distance(dt: f32, v: f32) -> f32 {
    if v <= C_SOUND {
        return f32::INFINITY;
    }
    dt.max(0.0) * C_SOUND * v / (v - C_SOUND)
}

/// Estimate the distance to a heard sound. `gap` is the crack-to-thump delay (s) if it was timed; it is
/// ignored for sounds with no supersonic round.
pub fn estimate(class: SoundClass, gap: Option<f32>) -> Estimate {
    let radius = class.radius();
    match (class.speeds(), gap.filter(|g| g.is_finite())) {
        (Some((slow, mid, fast)), Some(dt)) => Estimate {
            // a fast bullet means a short distance for the same gap
            min: crack_thump_distance(dt - TIMING_S, fast),
            likely: crack_thump_distance(dt, mid),
            max: crack_thump_distance(dt + TIMING_S, slow),
            radius,
            method: Method::CrackThump,
        },
        _ => Estimate {
            // 10%, 50% and all of the circle's area
            min: radius * 0.1f32.sqrt(),
            likely: radius * std::f32::consts::FRAC_1_SQRT_2,
            max: radius,
            radius,
            method: Method::Hearing,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn one_second_of_rifle_crack_and_thump() {
        // 1 / (1/343 - 1/850) = 1 / (0.0029155 - 0.0011765) = 575.05 m
        let e = estimate(SoundClass::Rifle, Some(1.0));
        assert_eq!(e.method, Method::CrackThump);
        assert!(close(e.likely, 575.05, 0.1), "{}", e.likely);
        // fastest bullet, early timing: 0.9 * 343 * 930 / 587 = 489.09
        assert!(close(e.min, 489.09, 0.1), "{}", e.min);
        // slowest bullet, late timing: 1.1 * 343 * 650 / 307 = 798.85
        assert!(close(e.max, 798.85, 0.1), "{}", e.max);
        assert!(e.min < e.likely && e.likely < e.max && !e.past_hearing());
    }

    #[test]
    fn tank_gun_gap() {
        // 0.5 * 343 * 1500 / 1157 = 222.34 m
        let e = estimate(SoundClass::TankGun, Some(0.5));
        assert!(close(e.likely, 222.34, 0.05), "{}", e.likely);
    }

    #[test]
    fn longer_gaps_are_further() {
        let mut last = -1.0;
        for k in 0..30 {
            let d = estimate(SoundClass::Mg, Some(k as f32 * 0.1)).likely;
            assert!(d > last);
            last = d;
        }
        // a rifle round at 2 s is further than a rifle should be heard
        assert!(estimate(SoundClass::Rifle, Some(2.0)).past_hearing());
    }

    #[test]
    fn no_gap_and_no_negative_distances() {
        let e = estimate(SoundClass::Rifle, Some(0.0));
        assert_eq!((e.min, e.likely), (0.0, 0.0));
        assert!(close(e.max, 0.1 * 343.0 * 650.0 / 307.0, 0.01));
        assert_eq!(estimate(SoundClass::Rifle, Some(-3.0)).likely, 0.0);
        assert!(crack_thump_distance(1.0, 300.0).is_infinite(), "a subsonic round makes no crack");
    }

    #[test]
    fn sounds_without_a_crack_use_hearing_range() {
        // the gap is ignored for an engine: R = 300, half the area within 300 / sqrt 2 = 212.13
        let e = estimate(SoundClass::LogiEngine, Some(1.0));
        assert_eq!(e.method, Method::Hearing);
        assert!(close(e.likely, 212.13, 0.01));
        // 10% of the area within 300 * sqrt 0.1 = 94.87
        assert!(close(e.min, 94.87, 0.01));
        assert_eq!(e.max, 300.0);
        // a rifle with no timed gap, or a NaN one, falls back too
        assert_eq!(estimate(SoundClass::Rifle, None).method, Method::Hearing);
        assert_eq!(estimate(SoundClass::Rifle, Some(f32::NAN)).method, Method::Hearing);
    }

    #[test]
    fn half_the_circle_lies_within_r_over_root_two() {
        // count grid points in a disc of radius 1 to check the area share separately
        let (mut inside, mut near) = (0u32, 0u32);
        let n = 1000;
        let r_half = estimate(SoundClass::Mg, None).likely / SoundClass::Mg.radius();
        for j in 0..n {
            for i in 0..n {
                let (x, y) = ((i as f32 + 0.5) / n as f32 * 2.0 - 1.0, (j as f32 + 0.5) / n as f32 * 2.0 - 1.0);
                let r = x.hypot(y);
                if r <= 1.0 {
                    inside += 1;
                    near += (r <= r_half) as u32;
                }
            }
        }
        assert!(close(near as f32 / inside as f32, 0.5, 0.002));
    }

    #[test]
    fn every_class_has_a_label_and_radius() {
        for c in SoundClass::ALL {
            assert!(!c.label().is_empty() && c.radius() > 0.0);
            if let Some((a, b, d)) = c.speeds() {
                assert!(C_SOUND < a && a < b && b < d, "{}", c.label());
            }
        }
        assert!(SoundClass::ALL.len() <= 9);
    }
}
