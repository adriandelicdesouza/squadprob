//! Attack-surface cones (#168): for a fixed position (FOB, HAB, dug-in), which directions the enemy
//! is most likely to approach or fire from. Each direction bin sums the enemy presence field along
//! rays going out from the position, and a sample the position cannot see counts for less: a
//! blocked direction gets less weight than an open one holding the same presence.
//!
//! Pure functions over closures, so the same code serves the live view now and plan mode later.

use std::f32::consts::{PI, TAU};

/// One direction bin. `bearing` is the bin centre in map radians (0 = +x, counter-clockwise in the
/// map's own axes), `half_angle` the half width of the bin, `weight` 0..=1 relative to the strongest
/// bin of the same position, and `share` the bin's fraction of all presence within the radius
/// (0..=1; an evenly spread presence gives each bin about `1 / bins`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cone {
    pub bearing: f32,
    pub half_angle: f32,
    pub weight: f32,
    pub share: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConeParams {
    /// Equal direction bins around the position.
    pub bins: usize,
    /// How far out the rays go (m).
    pub radius: f32,
    /// Sample spacing along each ray (m).
    pub step: f32,
    /// Multiplier for a sample the position cannot see (0..=1). Visible samples count 1.
    pub blocked_factor: f32,
}

impl Default for ConeParams {
    fn default() -> Self {
        ConeParams { bins: 12, radius: 300.0, step: 10.0, blocked_factor: 0.2 }
    }
}

/// Rays inside one bin: the centre and two at a quarter of the bin width either side, which weigh
/// half as much so a bin is read across its width rather than along one line.
const SPREAD: [(f32, f32); 3] = [(0.0, 1.0), (-0.25, 0.5), (0.25, 0.5)];

/// Cones for one position. `density(x, y)` is the enemy presence there (any non-negative scale),
/// `sees(x, y)` whether the position has a clear line of sight to that point. Returns one cone per
/// bin, or an empty list when no presence is reachable within the radius.
pub fn attack_cones(at: (f32, f32), density: impl Fn(f32, f32) -> f32, sees: impl Fn(f32, f32) -> bool, p: &ConeParams) -> Vec<Cone> {
    let bins = p.bins.max(1);
    let half = PI / bins as f32;
    let step = p.step.max(0.5);
    let raw: Vec<f32> = (0..bins)
        .map(|b| {
            let centre = (b as f32 + 0.5) / bins as f32 * TAU;
            let mut sum = 0.0f32;
            for (frac, wt) in SPREAD {
                let a = centre + frac * 2.0 * half;
                let (dx, dy) = (a.cos(), a.sin());
                let mut r = step;
                while r <= p.radius + 1e-3 {
                    let (x, y) = (at.0 + dx * r, at.1 + dy * r);
                    let d = density(x, y).max(0.0);
                    if d > 0.0 {
                        sum += wt * d * if sees(x, y) { 1.0 } else { p.blocked_factor.clamp(0.0, 1.0) };
                    }
                    r += step;
                }
            }
            sum
        })
        .collect();
    let max = raw.iter().copied().fold(0.0f32, f32::max);
    if max <= 0.0 {
        return Vec::new();
    }
    let total: f32 = raw.iter().sum();
    raw.iter()
        .enumerate()
        .map(|(b, &s)| Cone {
            bearing: (b as f32 + 0.5) / bins as f32 * TAU,
            half_angle: half,
            weight: s / max,
            share: s / total,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(cx: f32, cy: f32) -> impl Fn(f32, f32) -> f32 {
        move |x, y| if (x - cx).hypot(y - cy) < 60.0 { 1.0 } else { 0.0 }
    }

    fn bin_of(cones: &[Cone], bearing: f32) -> Cone {
        *cones
            .iter()
            .min_by(|a, b| angle_diff(a.bearing, bearing).total_cmp(&angle_diff(b.bearing, bearing)))
            .unwrap()
    }

    fn angle_diff(a: f32, b: f32) -> f32 {
        let d = (a - b).rem_euclid(TAU);
        d.min(TAU - d)
    }

    #[test]
    fn blocked_direction_weighs_less_than_open_one() {
        let at = (1000.0, 1000.0);
        // presence is even all round; the west side is hidden from the position
        let density = |_: f32, _: f32| 1.0;
        let sees = |x: f32, y: f32| {
            let a = (y - at.1).atan2(x - at.0).rem_euclid(TAU);
            angle_diff(a, PI) > 0.7
        };
        let cones = attack_cones(at, density, sees, &ConeParams::default());
        assert_eq!(cones.len(), 12);
        let open = bin_of(&cones, 0.0);
        let blocked = bin_of(&cones, PI);
        assert!(blocked.weight < open.weight, "blocked {} should be below open {}", blocked.weight, open.weight);
        assert!((open.weight - 1.0).abs() < 1e-6, "open side is the strongest bin");
    }

    #[test]
    fn approach_points_at_the_presence() {
        let at = (1000.0, 1000.0);
        let cones = attack_cones(at, blob(1250.0, 1000.0), |_, _| true, &ConeParams::default());
        let best = cones.iter().max_by(|a, b| a.weight.total_cmp(&b.weight)).unwrap();
        assert!(angle_diff(best.bearing, 0.0) <= best.half_angle + 1e-4);
    }

    #[test]
    fn cones_follow_the_position_when_it_moves() {
        // presence sits due north of the post, so the strongest cone points north
        let presence = blob(1000.0, 1250.0);
        let at = (1000.0, 1000.0);
        let before = attack_cones(at, &presence, |_, _| true, &ConeParams::default());
        let best = before.iter().max_by(|a, b| a.weight.total_cmp(&b.weight)).unwrap();
        assert!(angle_diff(best.bearing, PI / 2.0) <= best.half_angle + 1e-4);

        // the post moves a little toward the presence: the strongest cone still points north
        let moved = (1000.0, 1100.0);
        let shifted = attack_cones(moved, &presence, |_, _| true, &ConeParams::default());
        let best = shifted.iter().max_by(|a, b| a.weight.total_cmp(&b.weight)).unwrap();
        assert!(angle_diff(best.bearing, PI / 2.0) <= best.half_angle + 1e-4);
        assert!(shifted.iter().all(|c| c.weight <= 1.0));

        // moved far to the east, the presence is now to the west: the cones change with the post
        let east = (1400.0, 1000.0);
        let far = attack_cones(east, &presence, |_, _| true, &ConeParams { radius: 500.0, ..Default::default() });
        let best = far.iter().max_by(|a, b| a.weight.total_cmp(&b.weight)).unwrap();
        assert!(angle_diff(best.bearing, 3.0 * PI / 4.0) <= best.half_angle + 0.5, "bearing {}", best.bearing);
    }

    #[test]
    fn shares_sum_to_one_and_track_the_presence() {
        let at = (1000.0, 1000.0);
        let cones = attack_cones(at, blob(1250.0, 1000.0), |_, _| true, &ConeParams::default());
        let total: f32 = cones.iter().map(|c| c.share).sum();
        assert!((total - 1.0).abs() < 1e-4, "shares sum to {total}");
        // a single-direction blob puts most of the presence in one bin
        assert!(cones.iter().any(|c| c.share > 0.25), "strongest share {:?}", cones.iter().map(|c| c.share).fold(0.0, f32::max));
        // even presence spreads evenly: every bin near 1/12
        let even = attack_cones(at, |_, _| 1.0, |_, _| true, &ConeParams::default());
        assert!(even.iter().all(|c| (c.share - 1.0 / 12.0).abs() < 1e-4));
    }

    #[test]
    fn no_presence_gives_no_cones() {
        let cones = attack_cones((0.0, 0.0), |_, _| 0.0, |_, _| true, &ConeParams::default());
        assert!(cones.is_empty());
    }
}
