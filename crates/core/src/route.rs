//! Routes (#121): the way between drawn waypoints along roads and passable ground, the places it can
//! be seen from, and how likely an enemy is to see each part of it.

use crate::field::Field;
use crate::grid::{Grid, Mobility};
use crate::roads::Roads;
use crate::rules::Config;
use crate::session::{Route, RouteMode};
use crate::viewshed::{exposure_grid, viewshed, GridParams, Surface, ViewParams, Viewshed};

/// A waypoint this close to a road lands on it when driving (m).
const SNAP_M: f32 = 60.0;
/// Metres between the spots a route is looked at from, and the most of them.
const SAMPLE_M: f32 = 40.0;
const MAX_SAMPLES: usize = 120;
/// Maximum multiplicative cost added to fully exposed ground at 100% stealth (#397).
/// Guess: at 12.0, exposed ground costs up to 13× covered ground, so the planner takes covered
/// detours around open fields without breaking connectivity.
pub const STEALTH_MAX_PENALTY: f32 = 12.0;
/// Resolution cap for the coarse exposure grid used when optimizing stealth routes (#397).
const STEALTH_GRID_RES: usize = 48;
/// Distances at which an enemy on foot, and one in a vehicle, that has a clear line counts about a
/// third (m). Guesses: a rifle squad can be ignored at 600 m, an autocannon can't.
pub const FOOT_THREAT_M: f32 = 300.0;
pub const VEHICLE_THREAT_M: f32 = 600.0;

/// The grid settings for finding routes: finer than the enemy model's, so the way fits roads and gaps.
pub fn grid_config(cfg: &Config) -> Config {
    Config { max_cells: 640, min_cell: 5.0, ..*cfg }
}

/// A route worked out over the ground.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    /// The way, in map metres.
    pub line: Vec<(f32, f32)>,
    /// Metres and seconds from the start, per point of `line`.
    pub dist: Vec<f32>,
    pub time: Vec<f32>,
    /// Metres of it on a road.
    pub on_road: f32,
    /// Distance-weighted mean and peak exposure (0..1) when an exposure grid was provided (#397).
    pub avg_exposure: f32,
    pub peak_exposure: f32,
    /// Legs with no way through, by the index of the waypoint they start at.
    pub blocked: Vec<usize>,
}

impl Plan {
    pub fn length(&self) -> f32 {
        self.dist.last().copied().unwrap_or(0.0)
    }
    pub fn duration(&self) -> f32 {
        self.time.last().copied().unwrap_or(0.0)
    }

    /// The point `d` metres along, and when it is reached.
    pub fn at(&self, d: f32) -> Option<((f32, f32), f32)> {
        let last = self.line.len().checked_sub(1)?;
        let i = self.dist.partition_point(|v| *v < d).clamp(1.min(last), last);
        let p = i.saturating_sub(1);
        let f = ((d - self.dist[p]) / (self.dist[i] - self.dist[p]).max(1e-3)).clamp(0.0, 1.0);
        let mix = |a: f32, b: f32| a + (b - a) * f;
        Some(((mix(self.line[p].0, self.line[i].0), mix(self.line[p].1, self.line[i].1)), mix(self.time[p], self.time[i])))
    }
}

/// Compute a normalized (0..1) per-cell exposure field aligned with `g` for stealth pathing (#397).
pub fn exposure_field(s: &Surface, g: &Grid, mode: RouteMode, range: f32) -> Vec<f32> {
    let target_h = if mode == RouteMode::Drive { 2.5 } else { 1.8 };
    let res = STEALTH_GRID_RES;
    let params = GridParams {
        res,
        observer_spacing_m: (s.width.max(s.height) / 16.0).max(120.0),
        range_m: range.max(100.0),
        eye_m: 1.8,
        target_m: target_h,
    };
    let raw = exposure_grid(s, &params, |_, _| false);
    let mut out = vec![0.0f32; g.w * g.h];
    for j in 0..g.h {
        let wy = (j as f32 + 0.5) * g.cell;
        let ej = ((wy / s.height) * res as f32).clamp(0.0, (res - 1) as f32) as usize;
        for i in 0..g.w {
            let wx = (i as f32 + 0.5) * g.cell;
            let ei = ((wx / s.width) * res as f32).clamp(0.0, (res - 1) as f32) as usize;
            out[j * g.w + i] = raw[ej * res + ei] as f32 / 255.0;
        }
    }
    out
}

/// Work a drawn route out over `g`: the quickest way from waypoint to waypoint.
pub fn plan(g: &Grid, roads: &Roads, route: &Route, cfg: &Config) -> Plan {
    plan_with_exposure(g, roads, route, cfg, None)
}

/// Work a drawn route out over `g`, optionally avoiding exposed cells weighted by `route.stealth` (#397).
pub fn plan_with_exposure(g: &Grid, roads: &Roads, route: &Route, cfg: &Config, exposure: Option<&[f32]>) -> Plan {
    let (mode, pace) = match route.mode {
        RouteMode::Drive => (Mobility::Vehicle, cfg.drive_speed),
        RouteMode::Foot => (Mobility::Infantry, cfg.foot_speed),
    };
    let exp = exposure.filter(|e| e.len() == g.w * g.h);
    let stealth = route.stealth.clamp(0.0, 1.0);
    let penalty_weight = stealth * STEALTH_MAX_PENALTY;
    let mut out = Plan::default();
    let mut exp_sum = 0.0f32;
    let stops: Vec<(f32, f32)> = route
        .pts
        .iter()
        .map(|&p| if mode == Mobility::Vehicle { roads.nearest(p.0, p.1, SNAP_M).unwrap_or(p) } else { p })
        .collect();
    let speed = g.speed(mode);
    for (k, leg) in stops.windows(2).enumerate() {
        let found = match exp.filter(|_| penalty_weight > 0.0) {
            Some(e) => g.path_with_penalty(leg[0], leg[1], mode, e, penalty_weight),
            None => g.path(leg[0], leg[1], mode),
        };
        let way = match found {
            Some((cells, _)) => smooth_with_exposure(g, roads, speed, exp.filter(|_| penalty_weight > 0.0), leg[0], leg[1], &cells),
            None => {
                out.blocked.push(k);
                vec![(leg[0], false), (leg[1], false)]
            }
        };
        for (i, &(p, road)) in way.iter().enumerate() {
            let Some(&last) = out.line.last() else {
                out.line.push(p);
                out.dist.push(0.0);
                out.time.push(0.0);
                continue;
            };
            let d = (p.0 - last.0).hypot(p.1 - last.1);
            if d < 0.1 {
                continue;
            }
            // terrain along the piece, and never slower than a crawl
            let n = (d / g.cell).ceil().max(1.0) as usize;
            let mut slow = 0.0f32;
            let mut seg_exp = 0.0f32;
            for j in 0..n {
                let f = (j as f32 + 0.5) / n as f32;
                let c = g.cell_of(last.0 + (p.0 - last.0) * f, last.1 + (p.1 - last.1) * f);
                slow += 1.0 / speed[c].max(0.1);
                if let Some(e) = exp {
                    let ev = e[c].clamp(0.0, 1.0);
                    seg_exp += ev;
                    out.peak_exposure = out.peak_exposure.max(ev);
                }
            }
            slow /= n as f32;
            if exp.is_some() {
                exp_sum += d * (seg_exp / n as f32);
            }
            out.line.push(p);
            out.dist.push(out.length() + d);
            out.time.push(out.duration() + d * slow / pace.max(0.1));
            if road && i > 0 && way[i - 1].1 {
                out.on_road += d;
            }
        }
    }
    if exp.is_some() && out.length() > 0.0 {
        out.avg_exposure = exp_sum / out.length();
    }
    out
}

/// Turn a staircase of cells into a line: on the road's centre line where there is one, and straight
/// across open ground (without cutting across more-exposed ground when optimizing for stealth).
fn smooth_with_exposure(g: &Grid, roads: &Roads, speed: &[f32], exposure: Option<&[f32]>, from: (f32, f32), to: (f32, f32), cells: &[usize]) -> Vec<((f32, f32), bool)> {
    let last = cells.len() - 1;
    let pts: Vec<((f32, f32), bool)> = cells
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let p = if i == 0 {
                from
            } else if i == last {
                to
            } else {
                g.center(c)
            };
            let on = if g.is_road(c) { roads.nearest(p.0, p.1, g.cell * 1.5) } else { None };
            match on {
                Some(q) if i != 0 && i != last => (q, true),
                on => (p, on.is_some()),
            }
        })
        .collect();
    // a straight cut is fine when it crosses no ground slower (or more exposed) than the way it replaces
    let clear = |a: usize, b: usize| {
        let (p, q) = (pts[a].0, pts[b].0);
        let worst = cells[a..=b].iter().map(|&c| speed[c]).fold(f32::INFINITY, f32::min);
        let worst_exp = exposure.map(|e| cells[a..=b].iter().map(|&c| e[c]).fold(0.0f32, f32::max));
        let n = ((q.0 - p.0).hypot(q.1 - p.1) / (g.cell * 0.5)).ceil().max(1.0) as usize;
        (0..=n).all(|j| {
            let f = j as f32 / n as f32;
            let c = g.cell_of(p.0 + (q.0 - p.0) * f, p.1 + (q.1 - p.1) * f);
            speed[c] >= worst * 0.95 && match (exposure, worst_exp) {
                (Some(e), Some(we)) => e[c] <= we + 0.05,
                _ => true,
            }
        })
    };
    let mut out = vec![pts[0]];
    let mut i = 0;
    while i < last {
        let mut j = i + 1;
        if !pts[i].1 || !pts[j].1 {
            // off the road: as far ahead as can be reached straight, up to where the road starts
            while j < last && !pts[j].1 && j - i < 200 && clear(i, j + 1) {
                j += 1;
            }
        }
        out.push(pts[j]);
        i = j;
    }
    // road points bunch up where cells share a stretch
    let mut kept: Vec<((f32, f32), bool)> = Vec::with_capacity(out.len());
    for (k, p) in out.iter().enumerate() {
        let near = kept.last().is_some_and(|q| (q.0 .0 - p.0 .0).hypot(q.0 .1 - p.0 .1) < 3.0);
        if !near {
            kept.push(*p);
        } else if k + 1 == out.len() {
            if kept.len() > 1 {
                kept.pop();
            }
            kept.push(*p);
        }
    }
    kept
}

/// One spot on the route and what can see it.
#[derive(Debug, Clone)]
pub struct Sample {
    pub at: (f32, f32),
    /// Metres and seconds from the start.
    pub dist: f32,
    pub time: f32,
    pub view: Viewshed,
}

/// The spots along a plan with the ground each can be seen from, out to `range` metres.
pub fn look(s: &Surface, plan: &Plan, mode: RouteMode, range: f32) -> Vec<Sample> {
    if plan.line.len() < 2 {
        return Vec::new();
    }
    // the top of a truck shows over more than a soldier does
    let eye = if mode == RouteMode::Drive { 2.5 } else { 1.8 };
    let n = ((plan.length() / SAMPLE_M).ceil() as usize).clamp(1, MAX_SAMPLES - 1);
    let p = ViewParams { eye_ref: eye, eye_obs: 1.8, range, cell: 8.0, step: s.cell.max(2.0) };
    (0..=n)
        .filter_map(|k| {
            let dist = plan.length() * k as f32 / n as f32;
            plan.at(dist).map(|(at, time)| Sample { at, dist, time, view: viewshed(s, at, &p) })
        })
        .collect()
}

/// How much of the route each spot sees: the places it is exposed from.
pub struct Origins {
    pub x0: f32,
    pub y0: f32,
    pub cell: f32,
    pub w: usize,
    pub h: usize,
    /// Share of the route's spots in sight (0..1) per cell, row-major.
    pub share: Vec<f32>,
}

pub fn origins(samples: &[Sample]) -> Option<Origins> {
    let first = &samples.first()?.view;
    let cell = first.cell;
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for v in samples.iter().map(|s| &s.view) {
        x0 = x0.min(v.x0);
        y0 = y0.min(v.y0);
        x1 = x1.max(v.x0 + v.w as f32 * cell);
        y1 = y1.max(v.y0 + v.h as f32 * cell);
    }
    let (w, h) = (((x1 - x0) / cell).ceil() as usize, ((y1 - y0) / cell).ceil() as usize);
    let mut share = vec![0f32; w * h];
    let one = 1.0 / samples.len() as f32;
    for v in samples.iter().map(|s| &s.view) {
        for j in 0..v.h {
            let y = v.y0 + (j as f32 + 0.5) * cell;
            let row = (((y - y0) / cell) as usize).min(h - 1) * w;
            for i in (0..v.w).filter(|i| v.seen[j * v.w + i] != 0) {
                let x = v.x0 + (i as f32 + 0.5) * cell;
                share[row + (((x - x0) / cell) as usize).min(w - 1)] += one;
            }
        }
    }
    Some(Origins { x0, y0, cell, w, h, share })
}

/// The chance that an enemy with a clear line is near enough to matter.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Risk {
    /// Per sample.
    pub at: Vec<f32>,
    /// At least once along the whole route.
    pub total: f32,
}

/// Threat at `(ax, ay)` from `f` within `range` metres, weighted by `vis(x, y, cell)`.
/// Updates `worst` per cell so each enemy cell counts once at its peak moment along a route.
pub fn point_threat(
    f: &Field,
    ax: f32,
    ay: f32,
    range: f32,
    worst: &mut Vec<f32>,
    vis: impl Fn(f32, f32, f32) -> f32,
) -> f32 {
    if f.w == 0 || f.h == 0 {
        return 0.0;
    }
    worst.resize(f.w * f.h, 0.0);
    let clamp = |v: f32, n: usize| ((v / f.cell).max(0.0) as usize).min(n - 1);
    let (i0, i1) = (clamp(ax - range, f.w), clamp(ax + range, f.w));
    let (j0, j1) = (clamp(ay - range, f.h), clamp(ay + range, f.h));
    let mut sum = 0f32;
    for j in j0..=j1 {
        for i in i0..=i1 {
            let c = j * f.w + i;
            let (foot, veh) = (f.expected[c], f.vehicles[c]);
            if foot + veh < 1e-6 {
                continue;
            }
            let (x, y) = ((i as f32 + 0.5) * f.cell, (j as f32 + 0.5) * f.cell);
            let d2 = (x - ax).powi(2) + (y - ay).powi(2);
            let near = |r: f32| (-d2 / (r * r)).exp();
            let e = foot * near(FOOT_THREAT_M) + veh * near(VEHICLE_THREAT_M);
            if e < 1e-6 {
                continue;
            }
            let e = e * vis(x, y, f.cell);
            sum += e;
            worst[c] = worst[c].max(e);
        }
    }
    1.0 - (-sum).exp()
}

/// Risk along the route from the enemy field. `field_at` gives the field at the time a sample is
/// reached (seconds from the start), so the enemy moves while we do.
pub fn risk(samples: &[Sample], mut field_at: impl FnMut(f32) -> std::sync::Arc<Field>) -> Risk {
    let mut out = Risk::default();
    // each cell's enemies count once over the route, at their worst moment
    let mut worst: Vec<f32> = Vec::new();
    for s in samples {
        let f = field_at(s.time);
        out.at.push(point_threat(&f, s.at.0, s.at.1, s.view.range, &mut worst, |x, y, cell| {
            s.view.seen_share(x, y, cell)
        }));
    }
    out.total = 1.0 - (-worst.iter().sum::<f32>()).exp();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::VariantMeta;
    use crate::terrain::TerrainMap;
    use std::sync::Arc;

    fn grid(roads: &Roads) -> (Grid, Config) {
        let meta = VariantMeta {
            id: "t".into(),
            map_id: "t".into(),
            map_name: "t".into(),
            width: 2000.0,
            height: 2000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        let cfg = Config::default();
        let mut g = Grid::build(&meta, None, &TerrainMap::empty(), &[], &grid_config(&cfg));
        g.apply_roads(roads, &cfg);
        (g, cfg)
    }

    #[test]
    fn a_drive_follows_the_road_and_a_walk_goes_straight() {
        let roads = Roads { lines: vec![vec![(200.0, 1000.0), (600.0, 850.0), (1400.0, 850.0), (1800.0, 1000.0)]], ..Default::default() };
        let (g, cfg) = grid(&roads);
        let r = Route { mode: RouteMode::Drive, pts: vec![(210.0, 1020.0), (1790.0, 1020.0)], stealth: 0.0 };
        let p = plan(&g, &roads, &r, &cfg);
        assert!(p.on_road > 0.95 * p.length(), "{} of {} on the road", p.on_road, p.length());
        assert!(p.line.iter().all(|q| roads.nearest(q.0, q.1, 2.0).is_some()), "stays on the centre line");
        let ((_, y), _) = p.at(p.length() * 0.5).unwrap();
        assert!((y - 850.0).abs() < 2.0, "{y}");
        assert!((p.duration() - p.length() / (cfg.drive_speed * cfg.road_factor)).abs() < 5.0, "{} s", p.duration());

        let p = plan(&g, &roads, &Route { mode: RouteMode::Foot, ..r }, &cfg);
        assert!((p.length() - 1580.0).abs() < 5.0 && p.line.len() < 5, "{} m in {} points", p.length(), p.line.len());
    }

    #[test]
    fn a_leg_with_no_way_through_is_reported() {
        let mut t = TerrainMap::empty();
        for j in 0..t.res {
            for i in t.res / 2 - 5..t.res / 2 + 5 {
                t.water[j * t.res + i] = crate::terrain::WATER_DEEP;
            }
        }
        let meta = VariantMeta {
            id: "t".into(),
            map_id: "t".into(),
            map_name: "t".into(),
            width: 2000.0,
            height: 2000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        let cfg = Config::default();
        let g = Grid::build(&meta, None, &t, &[], &grid_config(&cfg));
        let r = Route { mode: RouteMode::Foot, pts: vec![(200.0, 200.0), (500.0, 500.0), (1700.0, 500.0)], stealth: 0.0 };
        assert_eq!(plan(&g, &Roads::default(), &r, &cfg).blocked, vec![1]);
    }

    #[test]
    fn risk_peaks_beside_the_enemy_unless_a_wall_hides_the_road() {
        let roads = Roads { lines: vec![vec![(200.0, 1000.0), (1800.0, 1000.0)]], ..Default::default() };
        let (g, cfg) = grid(&roads);
        let p = plan(&g, &roads, &Route { mode: RouteMode::Drive, pts: vec![(200.0, 1000.0), (1800.0, 1000.0)], stealth: 0.0 }, &cfg);
        // four enemies 150 m north of the road at x = 1300
        let (w, cell) = (200usize, 10.0f32);
        let mut expected = vec![0f32; w * w];
        expected[85 * w + 130] = 4.0;
        let f = Arc::new(Field { w, h: w, cell, t: 0.0, vehicles: vec![0.0; w * w], intel: vec![0.0; w * w], total: 4.0, expected });
        let open = Surface::new(2000.0, 2000.0, None, 2.0);
        let s = look(&open, &p, RouteMode::Drive, 1000.0);
        let r = risk(&s, |_| f.clone());
        let top = (0..s.len()).max_by(|a, b| r.at[*a].total_cmp(&r.at[*b])).unwrap();
        assert!((s[top].at.0 - 1300.0).abs() < 45.0, "worst at {:?}", s[top].at);
        assert!(r.at[top] > 0.9 && r.at[0] < 0.05 && r.total >= r.at[top], "{} {} {}", r.at[top], r.at[0], r.total);
        let o = origins(&s).unwrap();
        assert!(o.share.iter().all(|v| (0.0..=1.001).contains(v)) && o.share.iter().any(|v| *v > 0.5));

        let mut walled = open.clone();
        for x in (0..2000).step_by(200).map(|x| x as f32) {
            walled.raise_footprint([(x, 940.0), (x + 200.0, 940.0), (x + 200.0, 946.0), (x, 946.0)], 12.0, false);
        }
        let r = risk(&look(&walled, &p, RouteMode::Drive, 1000.0), |_| f.clone());
        assert!(r.total < 0.01, "hidden, but {}", r.total);
    }

    #[test]
    fn stealth_route_takes_covered_detour_over_open_shortcut() {
        let (g, cfg) = grid(&Roads::default());
        // Direct horizontal strip at y=1000 is completely exposed; north/south detours are hidden.
        let mut exp = vec![0.0f32; g.w * g.h];
        for j in 0..g.h {
            let y = (j as f32 + 0.5) * g.cell;
            if (y - 1000.0).abs() < 260.0 {
                for i in 0..g.w {
                    let x = (i as f32 + 0.5) * g.cell;
                    if x > 400.0 && x < 1600.0 {
                        exp[j * g.w + i] = 1.0;
                    }
                }
            }
        }
        let pts = vec![(200.0, 1000.0), (1800.0, 1000.0)];
        let fast = plan_with_exposure(&g, &Roads::default(), &Route { mode: RouteMode::Foot, pts: pts.clone(), stealth: 0.0 }, &cfg, Some(&exp));
        let stealth = plan_with_exposure(&g, &Roads::default(), &Route { mode: RouteMode::Foot, pts, stealth: 1.0 }, &cfg, Some(&exp));

        assert!(fast.length() < 1650.0, "fastest should go straight: {}", fast.length());
        assert!(fast.avg_exposure > 0.6, "fastest crosses open ground: {}", fast.avg_exposure);
        assert!(stealth.length() > fast.length() + 200.0, "stealth should detour around exposure: {} vs {}", stealth.length(), fast.length());
        assert!(stealth.avg_exposure < fast.avg_exposure * 0.25, "stealth must be far less exposed: {} vs {}", stealth.avg_exposure, fast.avg_exposure);
    }

    #[test]
    fn old_route_json_without_stealth_loads_as_fastest() {
        let r: Route = serde_json::from_str(r#"{"mode":"Foot","pts":[[100.0,200.0],[300.0,400.0]]}"#).unwrap();
        assert_eq!(r.mode, RouteMode::Foot);
        assert_eq!(r.stealth, 0.0);
        assert_eq!(r.pts.len(), 2);
    }
}
