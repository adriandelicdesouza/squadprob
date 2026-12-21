//! How far a soldier can run in a given time, with stamina (#154).
//!
//! These are estimates, not values from the game files. A model where sprinting drains stamina and
//! pace falls linearly below half was fitted to the community timed runs at
//! <https://squadacademy.me/infantry/stamina/> (100-500 m, game version not given; fit error about
//! 0.4 s). Patch 10.4 (2026-04-30) then cut the standing sprint burn by 30 % and raised stamina by
//! an amount it doesn't state, taken here as 15 %. Kit weight isn't modelled (no data); slope is
//! already in the grid's distances. Replace the constants if exact values turn up.

/// Sprint pace while stamina is above half (m/s).
pub const SPRINT: f32 = 5.0;
/// Sprint pace with no stamina left (m/s).
pub const EXHAUSTED: f32 = 3.65;
/// Seconds of sprinting from full stamina to none in the timed runs, before patch 10.4.
const EMPTY_BEFORE_10_4: f32 = 26.3;
/// The same since 10.4: 30 % less burn, about 15 % more stamina.
pub const EMPTY: f32 = EMPTY_BEFORE_10_4 / 0.7 * 1.15;

/// Metres covered in `t` seconds of sprinting from full stamina on flat open ground.
pub fn sprint_distance(t: f32) -> f32 {
    distance(t, EMPTY)
}

/// Seconds to sprint `d` metres from full stamina on flat open ground.
pub fn sprint_time(d: f32) -> f32 {
    time(d, EMPTY)
}

/// Full pace for the first half of the bar, a steady slowdown over the second, then exhausted.
fn distance(t: f32, empty: f32) -> f32 {
    let t = t.max(0.0);
    let half = empty * 0.5;
    let fading = (t - half).clamp(0.0, half);
    let slowdown = (SPRINT - EXHAUSTED) / half;
    SPRINT * t.min(half) + SPRINT * fading - 0.5 * slowdown * fading * fading + EXHAUSTED * (t - empty).max(0.0)
}

fn time(d: f32, empty: f32) -> f32 {
    let half = empty * 0.5;
    let d_half = SPRINT * half;
    let d_empty = distance(empty, empty);
    if d <= d_half {
        d.max(0.0) / SPRINT
    } else if d <= d_empty {
        let slowdown = (SPRINT - EXHAUSTED) / half;
        half + (SPRINT - (SPRINT * SPRINT - 2.0 * slowdown * (d - d_half)).max(0.0).sqrt()) / slowdown
    } else {
        empty + (d - d_empty) / EXHAUSTED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_timed_runs() {
        for (d, t) in [(100.0, 20.0), (200.0, 48.0), (300.0, 75.0), (400.0, 102.0), (500.0, 130.0)] {
            let got = time(d, EMPTY_BEFORE_10_4);
            assert!((got - t).abs() < 1.0, "{d} m: {got} s, timed {t} s");
        }
    }

    #[test]
    fn faster_since_10_4() {
        for d in [150.0, 300.0, 1000.0] {
            assert!(sprint_time(d) < time(d, EMPTY_BEFORE_10_4));
        }
    }

    #[test]
    fn time_and_distance_are_inverse_and_increasing() {
        let mut last = -1.0;
        for i in 0..400 {
            let t = i as f32;
            let d = sprint_distance(t);
            assert!(d > last);
            assert!((sprint_time(d) - t).abs() < 0.05, "t {t} d {d}");
            last = d;
        }
    }
}
