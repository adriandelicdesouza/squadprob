//! Elevation and sightline cross-section along a route, a bearing or a mortar line: the ground under
//! the path, the buildings and trees on it, the straight line from the start's eye to the end's eye,
//! and which stretches a soldier at the start can see.
//!
//! It reads the same 3D surface as the exposure tool and the squad sight (`viewshed::Surface`, the one
//! `Sight` and `Exposure::surface` hold), so the chart agrees with the map's sightlines. Heights are
//! metres above the surface's `base`, like the surface itself.

use crate::viewshed::Surface;

/// Obstacles this close to either eye don't block, and a line may graze an obstacle by this much.
/// The same values as `viewshed`, so the profile and the sight shading agree.
const NEAR_M: f32 = 3.0;
const CLEARANCE_M: f32 = 0.5;
/// No more samples than this along one path; a longer path takes longer steps.
const MAX_SAMPLES: usize = 4000;

/// Settings for one profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileParams {
    /// Eye of the observer at the start of the path, above its ground (m).
    pub eye_from: f32,
    /// Eye of whoever stands along the path and at its end (m): standing 1.8, prone about 0.5.
    pub eye_to: f32,
    /// Sample spacing (m). 0 takes the surface cell.
    pub step: f32,
}

impl Default for ProfileParams {
    fn default() -> Self {
        ProfileParams { eye_from: 1.8, eye_to: 1.8, step: 0.0 }
    }
}

/// One point along the path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileSample {
    /// Distance along the path from its start (m).
    pub d: f32,
    pub x: f32,
    pub y: f32,
    /// Bare ground (m above base).
    pub ground: f32,
    /// Top of whatever stands there: ground, or the roof or tree crown above it.
    pub top: f32,
    /// Height of the straight line from the start's eye to the end's eye, laid along the path by
    /// distance (m above base). Exact on a straight path.
    pub ray: f32,
    /// How high above its ground someone here must be to be seen from the start (m); 0 when the
    /// ground itself is in sight.
    pub hidden_below: f32,
    /// Someone standing here (`eye_to`) is in sight of the start.
    pub visible: bool,
    /// Steepness of the ground along the path (degrees), uphill positive in the path's direction.
    pub slope_deg: f32,
}

impl ProfileSample {
    /// How tall the building or tree crown here is (m).
    pub fn obstacle(&self) -> f32 {
        (self.top - self.ground).max(0.0)
    }
}

/// A stretch of the path, by distance from its start (m).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval {
    pub from: f32,
    pub to: f32,
}

impl Interval {
    pub fn len(&self) -> f32 {
        self.to - self.from
    }
}

/// The highest ground along the path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crest {
    pub d: f32,
    pub x: f32,
    pub y: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Profile {
    pub samples: Vec<ProfileSample>,
    /// Length of the path (m).
    pub length: f32,
    /// Stretches a standing soldier at the start can see, and the dead ground between them.
    pub visible: Vec<Interval>,
    pub blocked: Vec<Interval>,
    /// Where an obstacle first rises above the start-to-end line (m along the path). None when the
    /// line is clear.
    pub first_block: Option<f32>,
    pub crest: Option<Crest>,
    /// Steepest ground on the path (degrees, either way).
    pub max_slope_deg: f32,
    /// Total metres climbed and descended along the path.
    pub climb: f32,
    pub descent: f32,
    /// The surface's base: add it for heights in game metres.
    pub base: f32,
}

impl Profile {
    /// The end of the path is in sight of the start.
    pub fn end_visible(&self) -> bool {
        self.samples.last().is_some_and(|s| s.visible)
    }

    /// Share of the path's length that is dead ground (0..1).
    pub fn blocked_share(&self) -> f32 {
        if self.length <= 0.0 {
            return 0.0;
        }
        self.blocked.iter().map(Interval::len).sum::<f32>() / self.length
    }

    /// The sample nearest a distance along the path.
    pub fn at(&self, d: f32) -> Option<&ProfileSample> {
        if self.samples.is_empty() {
            return None;
        }
        let i = self.samples.partition_point(|s| s.d < d);
        let i = match i {
            0 => 0,
            i if i >= self.samples.len() => self.samples.len() - 1,
            i if (self.samples[i].d - d) < (d - self.samples[i - 1].d) => i,
            i => i - 1,
        };
        self.samples.get(i)
    }
}

/// The two ends of a bearing line: from `from`, `length` metres along compass `deg` (0 north,
/// clockwise). The map's y runs south, so north is -y.
pub fn bearing_segment(from: (f32, f32), deg: f32, length: f32) -> [(f32, f32); 2] {
    let a = deg.to_radians();
    [from, (from.0 + a.sin() * length, from.1 - a.cos() * length)]
}

/// Sample the ground, obstacles and sightline along a polyline (two or more map points, metres). The
/// observer stands at the first point. A point further along is in sight when the straight line from
/// the observer's eye to its eye clears everything between, which on a bent path is not the ground
/// along the path but the ground under that straight line.
pub fn sample_elevation_profile(s: &Surface, path: &[(f32, f32)], p: &ProfileParams) -> Profile {
    let length: f32 = path.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
    if path.len() < 2 || !(length > 0.0) {
        return Profile { base: s.base, ..Default::default() };
    }
    let step = if p.step > 0.0 { p.step } else { s.cell }.max(0.25).max(length / MAX_SAMPLES as f32);
    let pts = walk(path, length, step);
    let start = path[0];
    let eye0 = s.ground_at(start.0, start.1) + p.eye_from;
    let end = pts[pts.len() - 1];
    let eye1 = s.ground_at(end.1, end.2) + p.eye_to;
    let straight = path.len() == 2;
    // steepest obstacle slope seen from the start's eye, per sample along a straight path
    let mut prefix: Vec<f32> = Vec::new();
    if straight {
        let mut best = f32::NEG_INFINITY;
        for &(d, x, y) in &pts {
            if d > NEAR_M {
                best = best.max((s.top_at(x, y) - CLEARANCE_M - eye0) / d);
            }
            prefix.push(best);
        }
    }
    let mut samples = Vec::with_capacity(pts.len());
    for &(d, x, y) in &pts {
        let ground = s.ground_at(x, y);
        let top = s.top_at(x, y).max(ground);
        // the straight line's distance from the observer (equal to `d` on a straight path)
        let r = (x - start.0).hypot(y - start.1);
        let horizon = if straight {
            // the last sample that counts sits NEAR_M short of this one
            let lim = pts.partition_point(|q| q.0 <= d - NEAR_M);
            if lim == 0 { f32::NEG_INFINITY } else { prefix[lim - 1] }
        } else {
            horizon_to(s, start, eye0, (x, y), step)
        };
        let need = if horizon.is_finite() && r > 0.0 { eye0 + horizon * r - ground } else { 0.0 };
        let hidden_below = need.max(0.0);
        samples.push(ProfileSample {
            d,
            x,
            y,
            ground,
            top,
            ray: eye0 + (eye1 - eye0) * (d / length),
            hidden_below,
            visible: hidden_below <= p.eye_to,
            slope_deg: 0.0,
        });
    }
    // central differences, one-sided at the ends
    let n = samples.len();
    for i in 0..n {
        let (a, b) = (i.saturating_sub(1), (i + 1).min(n - 1));
        let run = samples[b].d - samples[a].d;
        if run > 0.0 {
            samples[i].slope_deg = ((samples[b].ground - samples[a].ground) / run).atan().to_degrees();
        }
    }
    let (mut climb, mut descent) = (0.0, 0.0);
    for w in samples.windows(2) {
        let dh = w[1].ground - w[0].ground;
        if dh > 0.0 { climb += dh } else { descent -= dh }
    }
    let first_block = samples
        .iter()
        .find(|q| q.d > NEAR_M && q.d < length - NEAR_M && q.top - CLEARANCE_M > q.ray)
        .map(|q| q.d);
    let crest = samples
        .iter()
        .max_by(|a, b| a.ground.total_cmp(&b.ground))
        .map(|q| Crest { d: q.d, x: q.x, y: q.y, height: q.ground });
    let max_slope_deg = samples.iter().map(|q| q.slope_deg.abs()).fold(0.0, f32::max);
    let (visible, blocked) = intervals(&samples, length);
    Profile { samples, length, visible, blocked, first_block, crest, max_slope_deg, climb, descent, base: s.base }
}

/// Points every `step` metres along the polyline, the corners and the end included: (d, x, y).
fn walk(path: &[(f32, f32)], length: f32, step: f32) -> Vec<(f32, f32, f32)> {
    let mut out = vec![(0.0, path[0].0, path[0].1)];
    let mut at = 0.0;
    for w in path.windows(2) {
        let seg = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        if seg <= 0.0 {
            continue;
        }
        let k = (seg / step).ceil().max(1.0) as usize;
        for j in 1..=k {
            let f = j as f32 / k as f32;
            out.push((at + seg * f, w[0].0 + (w[1].0 - w[0].0) * f, w[0].1 + (w[1].1 - w[0].1) * f));
        }
        at += seg;
    }
    if let Some(last) = out.last_mut() {
        last.0 = length;
    }
    out
}

/// Steepest obstacle slope on the straight line from `from` (eye at `eye`) towards `to`, up to
/// NEAR_M short of it. Minus infinity when nothing counts.
fn horizon_to(s: &Surface, from: (f32, f32), eye: f32, to: (f32, f32), step: f32) -> f32 {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let r = dx.hypot(dy);
    let lim = r - NEAR_M;
    let mut best = f32::NEG_INFINITY;
    if lim <= NEAR_M {
        return best;
    }
    let k = (lim / step).floor() as usize;
    for j in 0..=k {
        let d = (j as f32 * step).min(lim);
        if d <= NEAR_M {
            continue;
        }
        let (x, y) = (from.0 + dx / r * d, from.1 + dy / r * d);
        best = best.max((s.top_at(x, y) - CLEARANCE_M - eye) / d);
    }
    best
}

/// Runs of visible and hidden samples as stretches of the path. A change between two samples is put
/// half way between them.
fn intervals(samples: &[ProfileSample], length: f32) -> (Vec<Interval>, Vec<Interval>) {
    let (mut vis, mut hid) = (Vec::new(), Vec::new());
    let Some(first) = samples.first() else { return (vis, hid) };
    let (mut from, mut cur) = (0.0, first.visible);
    for w in samples.windows(2) {
        if w[1].visible != w[0].visible {
            let mid = (w[0].d + w[1].d) * 0.5;
            let run = Interval { from, to: mid };
            if cur { vis.push(run) } else { hid.push(run) }
            from = mid;
            cur = w[1].visible;
        }
    }
    let run = Interval { from, to: length };
    if cur { vis.push(run) } else { hid.push(run) }
    (vis, hid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat() -> Surface {
        Surface::new(1000.0, 1000.0, None, 2.0)
    }

    /// A ridge across the map at x = 300, 40 m high, its flanks falling 0.4 m per metre.
    fn ridge() -> Surface {
        Surface::from_fn(1000.0, 1000.0, 1.0, 0.0, |x, _| (40.0 - (x - 300.0).abs() * 0.4).max(0.0))
    }

    #[test]
    fn flat_ground_is_all_in_sight() {
        let p = sample_elevation_profile(&flat(), &[(100.0, 500.0), (400.0, 900.0)], &ProfileParams::default());
        // a 3-4-5 triangle: 300 east, 400 south
        assert!((p.length - 500.0).abs() < 1e-3);
        assert_eq!(p.samples.first().unwrap().d, 0.0);
        assert_eq!(p.samples.last().unwrap().d, p.length);
        assert!(p.blocked.is_empty());
        assert_eq!(p.visible, vec![Interval { from: 0.0, to: 500.0 }]);
        assert!(p.end_visible() && p.first_block.is_none());
        assert_eq!(p.max_slope_deg, 0.0);
        assert_eq!((p.climb, p.descent), (0.0, 0.0));
        // eye to eye over flat ground: the ray stays 1.8 m up
        assert!(p.samples.iter().all(|q| (q.ray - 1.8).abs() < 1e-4 && q.hidden_below == 0.0));
    }

    #[test]
    fn slope_of_a_ramp_in_degrees() {
        // rises 1 m every 10 m eastwards: atan(0.1) = 5.711 degrees
        let s = Surface::from_fn(1000.0, 1000.0, 2.0, 0.0, |x, _| x * 0.1);
        let p = sample_elevation_profile(&s, &[(100.0, 500.0), (500.0, 500.0)], &ProfileParams::default());
        let mid = p.at(250.0).unwrap();
        assert!((mid.slope_deg - 5.711).abs() < 0.05, "{}", mid.slope_deg);
        // the other way it is downhill
        let back = sample_elevation_profile(&s, &[(500.0, 500.0), (100.0, 500.0)], &ProfileParams::default());
        assert!((back.at(250.0).unwrap().slope_deg + 5.711).abs() < 0.05);
        // 400 m at 1:10 climbs 40 m (to within a cell either end)
        assert!((p.climb - 40.0).abs() < 0.5, "{}", p.climb);
        assert_eq!(p.descent, 0.0);
        assert!(p.blocked.is_empty(), "a ramp facing you hides nothing");
    }

    #[test]
    fn a_ridge_hides_its_far_side() {
        let p = sample_elevation_profile(&ridge(), &[(100.0, 500.0), (600.0, 500.0)], &ProfileParams::default());
        let crest = p.crest.unwrap();
        assert!((crest.d - 200.0).abs() < 2.0 && (crest.height - 40.0).abs() < 0.5, "{crest:?}");
        // the near slope is in sight, everything past the crest is not
        assert!(p.at(150.0).unwrap().visible);
        assert_eq!(p.blocked.len(), 1);
        let dead = p.blocked[0];
        assert!(dead.from > 200.0 && dead.from < 215.0, "{dead:?}");
        assert_eq!(dead.to, 500.0);
        assert!(!p.end_visible());
        // worked example at x = 400 (d = 300), flat ground behind the ridge: the steepest line from
        // the 1.8 m eye grazes the crest, 0.5 m clearance off, slope (40 - 0.5 - 1.8) / 200 = 0.1885;
        // at 300 m that line is 1.8 + 0.1885 * 300 = 58.35 m up
        let q = p.at(300.0).unwrap();
        assert!((q.hidden_below - 58.35).abs() < 1.0, "{}", q.hidden_below);
        // the flank is 0.4 m per metre: atan(0.4) = 21.8 degrees
        assert!((p.max_slope_deg - 21.8).abs() < 0.3, "{}", p.max_slope_deg);
        assert!((p.climb - 40.0).abs() < 1.0 && (p.descent - 40.0).abs() < 1.0);
        assert!(p.first_block.is_some_and(|d| d > 100.0 && d < 200.0));
    }

    #[test]
    fn a_building_blocks_the_line_and_counts_as_obstacle() {
        let mut s = flat();
        // a 10 m block from x = 300 to 310 across the path
        s.raise_footprint([(300.0, 450.0), (310.0, 450.0), (310.0, 550.0), (300.0, 550.0)], 10.0, false);
        let p = sample_elevation_profile(&s, &[(100.0, 500.0), (600.0, 500.0)], &ProfileParams::default());
        let on = p.at(205.0).unwrap();
        assert!((on.obstacle() - 10.0).abs() < 1e-3 && on.ground == 0.0);
        assert!(p.first_block.is_some_and(|d| (d - 200.0).abs() < 2.5), "{:?}", p.first_block);
        assert!(p.at(150.0).unwrap().visible && !p.end_visible());
        // the wall's front edge sets the horizon: (10 - 0.5 - 1.8) / 200 = 0.0385 per metre; at the
        // end, 500 m out: 1.8 + 0.0385 * 500 = 21.05 m
        let end = p.samples.last().unwrap();
        assert!((end.hidden_below - 21.05).abs() < 0.5, "{}", end.hidden_below);
        assert_eq!(p.blocked.len(), 1);
        // the roof's first cells (200 and 202 m) are in sight themselves; the shadow begins just past
        // them, at the midpoint to the first hidden sample (about 203 m)
        assert!(p.blocked[0].from > 200.0 && p.blocked[0].from < 205.0, "{:?} {:?}", p.blocked,p.samples.iter().filter(|q| q.d > 195.0 && q.d < 212.0).map(|q| (q.d, q.top, q.visible)).collect::<Vec<_>>());
        assert!((p.blocked_share() - 0.6).abs() < 0.01, "{}", p.blocked_share());
    }

    #[test]
    fn a_bent_path_uses_the_straight_line_from_the_start() {
        let mut s = flat();
        // a tall block off the path, on the straight line from (100, 500) to (400, 200)
        s.raise_footprint([(240.0, 340.0), (260.0, 340.0), (260.0, 360.0), (240.0, 360.0)], 20.0, false);
        let path = [(100.0, 500.0), (400.0, 500.0), (400.0, 200.0)];
        let p = sample_elevation_profile(&s, &path, &ProfileParams::default());
        assert!((p.length - 600.0).abs() < 1e-3);
        assert!(p.samples.iter().all(|q| q.obstacle() == 0.0), "nothing stands on the path itself");
        assert!(p.at(300.0).unwrap().visible, "the corner is in sight");
        assert!(!p.end_visible(), "the block hides the far end");
        assert!(p.blocked.last().is_some_and(|b| b.to == 600.0));
    }

    #[test]
    fn a_prone_target_is_hidden_where_a_standing_one_is_not() {
        let mut s = flat();
        // a 2 m wall at x = 300 to 302 (its cells reach x = 304)
        s.raise_footprint([(300.0, 450.0), (302.0, 450.0), (302.0, 550.0), (300.0, 550.0)], 2.0, false);
        let path = [(100.0, 500.0), (320.0, 500.0)];
        // the line over the wall's far cell from a 1.8 m eye: slope (2 - 0.5 - 1.8) / 202 = -0.001485,
        // so at 220 m it is 1.8 - 0.001485 * 220 = 1.473 m up. A standing eye clears it, a prone one doesn't
        let stand = sample_elevation_profile(&s, &path, &ProfileParams::default());
        let prone = sample_elevation_profile(&s, &path, &ProfileParams { eye_to: 0.5, ..Default::default() });
        assert!(stand.end_visible());
        assert!(!prone.end_visible());
        let h = prone.samples.last().unwrap().hidden_below;
        assert!((h - 1.473).abs() < 0.01, "{h}");
    }

    #[test]
    fn bearing_segment_follows_the_compass() {
        let close = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
        assert!(close(bearing_segment((0.0, 0.0), 0.0, 100.0)[1], (0.0, -100.0)), "north is up the map");
        assert!(close(bearing_segment((0.0, 0.0), 90.0, 100.0)[1], (100.0, 0.0)));
        assert!(close(bearing_segment((0.0, 0.0), 180.0, 100.0)[1], (0.0, 100.0)));
        // 45 degrees: 100 / sqrt 2 = 70.71 each way
        assert!(close(bearing_segment((10.0, 10.0), 45.0, 100.0)[1], (80.711, -60.711)));
    }

    #[test]
    fn degenerate_paths_give_an_empty_profile() {
        let s = flat();
        assert!(sample_elevation_profile(&s, &[], &ProfileParams::default()).samples.is_empty());
        assert!(sample_elevation_profile(&s, &[(5.0, 5.0)], &ProfileParams::default()).samples.is_empty());
        let p = sample_elevation_profile(&s, &[(5.0, 5.0), (5.0, 5.0)], &ProfileParams::default());
        assert!(p.samples.is_empty() && p.at(3.0).is_none() && p.blocked_share() == 0.0);
    }

    #[test]
    fn long_paths_are_capped_and_at_finds_the_nearest() {
        let s = Surface::new(20000.0, 20000.0, None, 10.0);
        let p = sample_elevation_profile(&s, &[(0.0, 0.0), (15000.0, 0.0)], &ProfileParams { step: 0.5, ..Default::default() });
        assert!(p.samples.len() <= MAX_SAMPLES + 2, "{}", p.samples.len());
        let q = p.at(7501.0).unwrap();
        assert!((q.d - 7501.0).abs() <= 15000.0 / MAX_SAMPLES as f32);
        assert_eq!(p.at(-5.0).unwrap().d, 0.0);
        assert_eq!(p.at(1e9).unwrap().d, 15000.0);
    }
}
