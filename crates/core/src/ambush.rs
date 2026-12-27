//! Ambush and mine spots (#462): the road cells where a few engineers, a mine or an AT team would catch
//! the enemy's logistics and not ours.
//!
//! Every road sample is scored on four things:
//! 1. traffic: how much of the simulated enemy traffic passes, against ours (`supply.rs` flows);
//! 2. channel: how little room a vehicle has to go round (water, bridges, steep ground, buildings, dense
//!    trees within `SIDE_M` of the road);
//! 3. slowdown: sharp bends, climbs and junctions, where a vehicle is slow or has to stop;
//! 4. overwatch: a pocket 40-180 m from the road that sees the kill zone and can't be seen from the road
//!    the enemy comes along (on the 3D scene's `Surface`, so buildings and trees count).
//!
//! All of it is an estimate on simulated trips and a coarse model of the ground; no distance here has been
//! measured in the game. The numbers marked "guess" are guesses.

use crate::grid::Grid;
use crate::roads::{RoadKind, Roads};
use crate::terrain::{COVER_FOREST, COVER_URBAN};
use crate::viewshed::Surface;
use rayon::prelude::*;

/// Ground this far (m) either side of the road counts for the bypass. From the issue.
pub const SIDE_M: f32 = 35.0;
/// The overwatch pocket is this far (m) from the kill zone, at least and at most. From the issue.
pub const OVERWATCH_MIN: f32 = 40.0;
pub const OVERWATCH_MAX: f32 = 180.0;
/// Road sampled this often (m).
const STEP_M: f32 = 30.0;
/// Sideways probe spacing (m).
const PROBE_M: f32 = 5.0;
/// Something taller than this (m) over the ground is a wall, building or dense trees. A guess.
const WALL_M: f32 = 2.5;
/// A turn this sharp (radians) over `BEND_SPAN` metres of road is a full bend. A guess.
const FULL_BEND: f32 = 1.05;
const BEND_SPAN: f32 = 30.0;
/// A climb this steep (rise over run) is a full climb. A guess.
const FULL_GRADE: f32 = 0.12;
/// Another road this close (m) makes a junction.
const JUNCTION_M: f32 = 14.0;
/// Least share of the enemy trips for a road to count, and the share that is plenty.
const MIN_TRAFFIC: f32 = 0.03;
const PLENTY: f32 = 0.3;
/// The kill zone is hit on a vehicle this high (m); a soldier's eye is this high.
const TARGET_H: f32 = 1.5;
const EYE_H: f32 = 1.2;
/// How far back along the road (m) the pocket must stay hidden from.
const APPROACH_M: [f32; 3] = [80.0, 160.0, 240.0];
/// Pockets stay this far (m) from any road.
const OFF_ROAD_M: f32 = 18.0;
/// Sites are this far apart (m) at least, and this many are kept.
const SEPARATION: f32 = 150.0;
pub const SITES: usize = 8;
const MIN_SCORE: f32 = 0.2;
/// How many road samples get the dear overwatch search.
const SHORTLIST: usize = 400;
const RADII: [f32; 7] = [40.0, 60.0, 80.0, 100.0, 125.0, 150.0, 180.0];
const ANGLES: usize = 24;

/// What narrows the road.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Bridge,
    Water,
    Slope,
    Building,
    Trees,
    Open,
}

impl Block {
    pub fn label(self) -> &'static str {
        match self {
            Block::Bridge => "a bridge",
            Block::Water => "water beside the road",
            Block::Slope => "steep ground beside the road",
            Block::Building => "buildings or walls",
            Block::Trees => "dense trees",
            Block::Open => "open ground",
        }
    }
}

/// What slows a vehicle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slow {
    Bend,
    Climb,
    Junction,
    None,
}

impl Slow {
    pub fn label(self) -> &'static str {
        match self {
            Slow::Bend => "a sharp bend",
            Slow::Climb => "a climb",
            Slow::Junction => "a junction",
            Slow::None => "nothing in particular",
        }
    }
}

/// A hidden place to shoot from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overwatch {
    pub x: f32,
    pub y: f32,
    /// Metres from the kill zone.
    pub dist: f32,
    /// 0..1, higher is better.
    pub quality: f32,
}

/// A place on a road to mine or ambush.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Site {
    pub x: f32,
    pub y: f32,
    /// Enemy direction of travel, as a unit vector.
    pub dir: (f32, f32),
    pub score: f32,
    /// Share of the enemy's and of our simulated trips here.
    pub enemy: f32,
    pub friendly: f32,
    /// 0..1: how much room to go round there is not.
    pub channel: f32,
    /// Free width (m) beside the road on its best side, up to `SIDE_M`.
    pub bypass_m: f32,
    pub block: Block,
    pub slowdown: f32,
    pub slow: Slow,
    pub overwatch: Overwatch,
}

/// Everything the scorer reads.
pub struct Inputs<'a> {
    pub grid: &'a Grid,
    pub roads: &'a Roads,
    pub surface: &'a Surface,
    /// Share of the enemy's and of our trips through each grid cell (`supply::flow`).
    pub enemy_flow: &'a [f32],
    pub friendly_flow: &'a [f32],
    /// Where the enemy's trucks start; sets which way they travel along a road.
    pub enemy_main: Option<(f32, f32)>,
    /// Steepest ground (rise over run) a vehicle can cross.
    pub slope_limit: f32,
}

/// The best sites, best first. Empty without roads or enemy traffic.
pub fn score(inp: &Inputs) -> Vec<Site> {
    let g = inp.grid;
    if inp.enemy_flow.len() != g.w * g.h || inp.friendly_flow.len() != g.w * g.h {
        return Vec::new();
    }
    let samples: Vec<Sample> = inp
        .roads
        .lines
        .iter()
        .enumerate()
        .filter(|(k, _)| inp.roads.kind(*k) != RoadKind::Railroad)
        .flat_map(|(k, l)| samples(k, l, inp.enemy_main))
        .collect();
    // cheap parts first, the overwatch search only for the best of them
    let mut part: Vec<(f32, Part)> = samples.par_iter().filter_map(|s| partial(inp, s)).map(|p| (p.0, p.1)).collect();
    part.par_sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    part.truncate(SHORTLIST);
    let mut found: Vec<Site> = part
        .par_iter()
        .filter_map(|(_, p)| {
            let ow = overwatch(inp, p.s.at, p.s.dir)?;
            // traffic carries the score; the other three decide how well it can be used
            let q = 0.4 * p.channel + 0.25 * p.slowdown + 0.35 * ow.quality;
            let score = p.traffic * (0.15 + 0.85 * q);
            Some(Site { x: p.s.at.0, y: p.s.at.1, dir: p.s.dir, score, enemy: p.enemy, friendly: p.friendly, channel: p.channel, bypass_m: p.bypass, block: p.block, slowdown: p.slowdown, slow: p.slow, overwatch: ow })
        })
        .collect();
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut out: Vec<Site> = Vec::new();
    for s in found.into_iter().filter(|s| s.score >= MIN_SCORE) {
        if out.len() < SITES && out.iter().all(|o| (o.x - s.x).hypot(o.y - s.y) >= SEPARATION) {
            out.push(s);
        }
    }
    out
}

/// A point on a road with the way the enemy goes along it.
#[derive(Debug, Clone, Copy)]
struct Sample {
    line: usize,
    /// Distance along the line.
    s: f32,
    at: (f32, f32),
    dir: (f32, f32),
}

struct Part {
    s: Sample,
    traffic: f32,
    enemy: f32,
    friendly: f32,
    channel: f32,
    bypass: f32,
    block: Block,
    slowdown: f32,
    slow: Slow,
}

fn len_of(l: &[(f32, f32)]) -> f32 {
    l.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum()
}

/// The point `s` metres along a line (clamped to its ends) and the direction there.
fn point_at(l: &[(f32, f32)], s: f32) -> ((f32, f32), (f32, f32)) {
    let mut left = s.max(0.0);
    let mut last = ((0.0, 0.0), (1.0, 0.0));
    for w in l.windows(2) {
        let d = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        if d <= 1e-4 {
            continue;
        }
        let dir = ((w[1].0 - w[0].0) / d, (w[1].1 - w[0].1) / d);
        last = (w[1], dir);
        if left <= d {
            return ((w[0].0 + dir.0 * left, w[0].1 + dir.1 * left), dir);
        }
        left -= d;
    }
    last
}

fn samples(line: usize, l: &[(f32, f32)], main: Option<(f32, f32)>) -> Vec<Sample> {
    let total = len_of(l);
    let n = (total / STEP_M).floor() as usize;
    (0..=n)
        .map(|i| {
            let s = (i as f32 * STEP_M).min(total);
            let (at, mut dir) = point_at(l, s);
            // enemy trucks drive away from their main
            if main.is_some_and(|m| (at.0 - m.0) * dir.0 + (at.1 - m.1) * dir.1 < 0.0) {
                dir = (-dir.0, -dir.1);
            }
            Sample { line, s, at, dir }
        })
        .collect()
}

/// Flow near a point: the most of the nine cells round it, as the centre line may miss the cell a trip used.
fn flow_near(g: &Grid, flow: &[f32], p: (f32, f32)) -> f32 {
    let c = g.cell_of(p.0, p.1);
    let (ci, cj) = ((c % g.w) as i32, (c / g.w) as i32);
    let mut m = 0.0f32;
    for j in -1..=1 {
        for i in -1..=1 {
            let (a, b) = (ci + i, cj + j);
            if a >= 0 && b >= 0 && (a as usize) < g.w && (b as usize) < g.h {
                m = m.max(flow[b as usize * g.w + a as usize]);
            }
        }
    }
    m
}

/// Why a point beside the road can't be driven over, if so.
fn blocker(inp: &Inputs, x: f32, y: f32) -> Option<Block> {
    let g = inp.grid;
    if x < 0.0 || y < 0.0 || x >= g.width_m || y >= g.height_m {
        return Some(Block::Slope);
    }
    let c = g.cell_of(x, y);
    if g.water[c] != 0 {
        return Some(Block::Water);
    }
    if g.slope[c] >= inp.slope_limit {
        return Some(Block::Slope);
    }
    if inp.surface.top_at(x, y) - inp.surface.ground_at(x, y) > WALL_M || g.cover[c] == COVER_URBAN {
        return Some(Block::Building);
    }
    (g.cover[c] == COVER_FOREST).then_some(Block::Trees)
}

/// How far (m) a vehicle can drive beside the road on one side before something stops it, and what.
fn side_run(inp: &Inputs, at: (f32, f32), n: (f32, f32)) -> (f32, Option<Block>) {
    let mut o = PROBE_M;
    while o <= SIDE_M {
        if let Some(b) = blocker(inp, at.0 + n.0 * o, at.1 + n.1 * o) {
            return (o - PROBE_M, Some(b));
        }
        o += PROBE_M;
    }
    (SIDE_M, None)
}

fn partial(inp: &Inputs, s: &Sample) -> Option<(f32, Part)> {
    let g = inp.grid;
    let enemy = flow_near(g, inp.enemy_flow, s.at);
    if enemy < MIN_TRAFFIC {
        return None;
    }
    let friendly = flow_near(g, inp.friendly_flow, s.at);
    let ratio = enemy / (enemy + friendly);
    let traffic = ratio * (enemy / PLENTY).min(1.0).sqrt();
    // channel: the roomiest side decides
    let n = (-s.dir.1, s.dir.0);
    let (l, lb) = side_run(inp, s.at, n);
    let (r, rb) = side_run(inp, s.at, (-n.0, -n.1));
    let bypass = l.max(r);
    let channel = 1.0 - bypass / SIDE_M;
    let block = match (lb, rb) {
        (Some(Block::Water), Some(Block::Water)) => Block::Bridge,
        _ if channel <= 0.0 => Block::Open,
        (a, b) => (if l <= r { a } else { b }).unwrap_or(Block::Open),
    };
    // slowdown
    let line = &inp.roads.lines[s.line];
    let (_, back) = point_at(line, s.s - BEND_SPAN);
    let (_, fwd) = point_at(line, s.s + BEND_SPAN);
    let bend = (back.0 * fwd.0 + back.1 * fwd.1).clamp(-1.0, 1.0).acos() / FULL_BEND;
    let (a, _) = point_at(line, s.s - BEND_SPAN);
    let (b, _) = point_at(line, s.s + BEND_SPAN);
    let run = ((b.0 - a.0).hypot(b.1 - a.1)).max(1.0);
    let climb = ((inp.surface.ground_at(b.0, b.1) - inp.surface.ground_at(a.0, a.1)).abs() / run) / FULL_GRADE;
    let junction = if junction_near(inp.roads, s) { 1.0 } else { 0.0 };
    let parts = [(bend.min(1.0), Slow::Bend), (climb.min(1.0), Slow::Climb), (junction, Slow::Junction)];
    let (slowdown, slow) = parts.iter().copied().fold((0.0, Slow::None), |m, p| if p.0 > m.0 { p } else { m });
    let q = 0.4 * channel + 0.25 * slowdown + 0.35;
    Some((traffic * (0.15 + 0.85 * q), Part { s: *s, traffic, enemy, friendly, channel, bypass, block, slowdown, slow }))
}

fn junction_near(roads: &Roads, s: &Sample) -> bool {
    let d2 = JUNCTION_M * JUNCTION_M;
    roads.lines.iter().enumerate().filter(|(k, _)| roads.kind(*k) != RoadKind::Railroad).any(|(k, l)| {
        l.windows(2).enumerate().any(|(i, w)| {
            // the road itself is not a junction, except where it ends beside the sample's own line
            if k == s.line {
                return false;
            }
            let _ = i;
            seg_dist2(s.at, w[0], w[1]) <= d2
        })
    })
}

fn seg_dist2(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let u = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
    let (qx, qy) = (a.0 + u * dx - p.0, a.1 + u * dy - p.1);
    qx * qx + qy * qy
}

/// Is there a clear line between two eyes on the surface? Obstacles right at either end don't count.
pub fn line_of_sight(s: &Surface, a: (f32, f32), ha: f32, b: (f32, f32), hb: f32) -> bool {
    let (za, zb) = (s.ground_at(a.0, a.1) + ha, s.ground_at(b.0, b.1) + hb);
    let d = (b.0 - a.0).hypot(b.1 - a.1);
    let n = (d / s.cell.max(0.5)).ceil().max(1.0) as usize;
    for i in 1..n {
        let f = i as f32 / n as f32;
        let t = d * f;
        if t < 3.0 || d - t < 3.0 {
            continue;
        }
        let (x, y) = (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f);
        if s.top_at(x, y) > za + (zb - za) * f + 0.5 {
            return false;
        }
    }
    true
}

/// The best concealed pocket round `kill`, given the way the enemy comes.
pub fn overwatch(inp: &Inputs, kill: (f32, f32), dir: (f32, f32)) -> Option<Overwatch> {
    let g = inp.grid;
    let ahead: Vec<(f32, f32)> = APPROACH_M.iter().map(|d| (kill.0 - dir.0 * d, kill.1 - dir.1 * d)).collect();
    let mut best: Option<Overwatch> = None;
    for r in RADII {
        for k in 0..ANGLES {
            let a = k as f32 / ANGLES as f32 * std::f32::consts::TAU;
            let p = (kill.0 + r * a.cos(), kill.1 + r * a.sin());
            if p.0 < 0.0 || p.1 < 0.0 || p.0 >= g.width_m || p.1 >= g.height_m {
                continue;
            }
            let c = g.cell_of(p.0, p.1);
            if g.water[c] != 0 || g.slope[c] >= inp.slope_limit || inp.roads.nearest(p.0, p.1, OFF_ROAD_M).is_some() {
                continue;
            }
            if !line_of_sight(inp.surface, p, EYE_H, kill, TARGET_H) {
                continue;
            }
            // hidden from everyone coming along the road: no one up the road sees a man lying there
            if ahead.iter().any(|&q| q.0 >= 0.0 && q.1 >= 0.0 && q.0 < g.width_m && q.1 < g.height_m && line_of_sight(inp.surface, q, EYE_H + 0.6, p, 0.8)) {
                continue;
            }
            let cover = if g.cover[c] == COVER_FOREST || g.cover[c] == COVER_URBAN { 0.25 } else { 0.0 };
            let quality = (0.75 - 0.5 * (r - OVERWATCH_MIN) / (OVERWATCH_MAX - OVERWATCH_MIN) + cover).clamp(0.0, 1.0);
            if best.is_none_or(|b| quality > b.quality) {
                best = Some(Overwatch { x: p.0, y: p.1, dist: r, quality });
            }
        }
    }
    best
}

/// The site nearest to a point within `r` metres of it.
pub fn site_near(sites: &[Site], x: f32, y: f32, r: f32) -> Option<usize> {
    sites.iter().enumerate().map(|(i, s)| (i, (s.x - x).hypot(s.y - y))).filter(|d| d.1 <= r).min_by(|a, b| a.1.total_cmp(&b.1)).map(|d| d.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::VariantMeta;
    use crate::rules::Config;
    use crate::terrain::{TerrainMap, WATER_DEEP};

    fn meta() -> VariantMeta {
        VariantMeta { id: "t".into(), map_id: "t".into(), map_name: "t".into(), width: 2560.0, height: 2560.0, image: None, heightmap: None, fob_exclusion: 400.0, world_corners: None, squadcalc3d: None }
    }

    /// A road along y = 1000, optionally with a lake across it (a bridge) and a wall of hills beside it.
    fn grid(terrain: &TerrainMap, roads: &Roads) -> Grid {
        let cfg = Config::default();
        let mut g = Grid::build(&meta(), None, terrain, &[], &cfg);
        g.apply_roads(roads, &cfg);
        g
    }

    fn road() -> Roads {
        Roads { lines: vec![vec![(100.0, 1000.0), (2400.0, 1000.0)]], ..Default::default() }
    }

    fn flows(g: &Grid, e: f32, f: f32) -> (Vec<f32>, Vec<f32>) {
        let mk = |v: f32| (0..g.w * g.h).map(|c| if (g.center(c).1 - 1000.0).abs() < 25.0 { v } else { 0.0 }).collect::<Vec<f32>>();
        (mk(e), mk(f))
    }

    fn inp<'a>(g: &'a Grid, r: &'a Roads, s: &'a Surface, e: &'a [f32], f: &'a [f32]) -> Inputs<'a> {
        Inputs { grid: g, roads: r, surface: s, enemy_flow: e, friendly_flow: f, enemy_main: Some((0.0, 1000.0)), slope_limit: Config::default().veh_slope_limit }
    }

    /// A ridge 60 m south of the road, tall enough to hide behind: the ground a hill gives.
    fn hilly() -> Surface {
        Surface::from_fn(2560.0, 2560.0, 4.0, 0.0, |x, y| if (1060.0..1100.0).contains(&y) && (1000.0..1400.0).contains(&x) { 12.0 } else { 0.0 })
    }

    #[test]
    fn line_of_sight_is_blocked_by_a_ridge() {
        let s = hilly();
        assert!(line_of_sight(&s, (1200.0, 1020.0), 1.2, (1200.0, 1050.0), 1.5));
        assert!(!line_of_sight(&s, (1200.0, 1000.0), 1.2, (1200.0, 1150.0), 0.8));
    }

    #[test]
    fn a_bridge_over_a_lake_is_a_channel_and_open_road_is_not() {
        let mut t = TerrainMap::empty();
        // lake across the road from x = 1200 to 1360
        for j in 0..t.res {
            for i in 0..t.res {
                let x = (i as f32 + 0.5) / t.res as f32 * 2560.0;
                if (1200.0..1360.0).contains(&x) {
                    t.water[j * t.res + i] = WATER_DEEP;
                }
            }
        }
        let r = road();
        let g = grid(&t, &r);
        let (e, f) = flows(&g, 0.5, 0.0);
        let s = Surface::from_fn(2560.0, 2560.0, 4.0, 0.0, |_, _| 0.0);
        let i = inp(&g, &r, &s, &e, &f);
        // bridge: water both sides
        let sm = Sample { line: 0, s: 1180.0, at: (1280.0, 1000.0), dir: (1.0, 0.0) };
        let p = partial(&i, &sm).unwrap().1;
        assert_eq!(p.block, Block::Bridge, "{}", p.bypass);
        assert!(p.channel > 0.9);
        // open road far from the lake
        let sm = Sample { line: 0, s: 500.0, at: (600.0, 1000.0), dir: (1.0, 0.0) };
        let p = partial(&i, &sm).unwrap().1;
        assert!(p.channel < 0.01 && p.bypass >= SIDE_M, "{}", p.bypass);
    }

    #[test]
    fn traffic_is_enemy_against_friendly() {
        let r = road();
        let g = grid(&TerrainMap::empty(), &r);
        let s = Surface::from_fn(2560.0, 2560.0, 4.0, 0.0, |_, _| 0.0);
        let sm = Sample { line: 0, s: 500.0, at: (600.0, 1000.0), dir: (1.0, 0.0) };
        let (e, f) = flows(&g, 0.3, 0.0);
        let ours = partial(&inp(&g, &r, &s, &e, &f), &sm).unwrap().0;
        let (e, f) = flows(&g, 0.3, 0.9);
        let shared = partial(&inp(&g, &r, &s, &e, &f), &sm).unwrap().0;
        assert!(ours > shared * 3.0, "{ours} vs {shared}");
        let (e, f) = flows(&g, 0.01, 0.0);
        assert!(partial(&inp(&g, &r, &s, &e, &f), &sm).is_none());
    }

    #[test]
    fn a_bend_and_a_junction_slow_traffic() {
        let r = Roads { lines: vec![vec![(100.0, 1000.0), (800.0, 1000.0), (800.0, 1700.0)], vec![(1500.0, 900.0), (1500.0, 1100.0)]], ..Default::default() };
        let g = grid(&TerrainMap::empty(), &r);
        let s = Surface::from_fn(2560.0, 2560.0, 4.0, 0.0, |_, _| 0.0);
        let all = vec![0.5; g.w * g.h];
        let none = vec![0.0; g.w * g.h];
        let i = inp(&g, &r, &s, &all, &none);
        let at = |l: usize, d: f32| point_at(&r.lines[l], d);
        let mk = |l: usize, d: f32| Sample { line: l, s: d, at: at(l, d).0, dir: at(l, d).1 };
        let bend = partial(&i, &mk(0, 700.0)).unwrap().1;
        assert_eq!((bend.slow, bend.slowdown >= 0.99), (Slow::Bend, true));
        let straight = partial(&i, &mk(0, 300.0)).unwrap().1;
        assert_eq!(straight.slow, Slow::None);
        // a sample of the first road next to the second one
        let r2 = Roads { lines: vec![vec![(100.0, 1000.0), (2000.0, 1000.0)], vec![(1500.0, 990.0), (1500.0, 1400.0)]], ..Default::default() };
        let j = Sample { line: 0, s: 1400.0, at: (1500.0, 1000.0), dir: (1.0, 0.0) };
        assert!(junction_near(&r2, &j));
        assert!(!junction_near(&r2, &Sample { s: 600.0, at: (700.0, 1000.0), ..j }));
    }

    #[test]
    fn overwatch_hides_behind_the_ridge_from_the_approach() {
        let r = road();
        let g = grid(&TerrainMap::empty(), &r);
        let s = hilly();
        let (e, f) = flows(&g, 0.5, 0.0);
        let i = inp(&g, &r, &s, &e, &f);
        // kill zone at x = 1200; the ridge (x 1000..1400, y 1060..1100) is south of the road
        let ow = overwatch(&i, (1200.0, 1000.0), (1.0, 0.0)).expect("a pocket");
        assert!((OVERWATCH_MIN..=OVERWATCH_MAX).contains(&ow.dist));
        assert!(line_of_sight(&s, (ow.x, ow.y), EYE_H, (1200.0, 1000.0), TARGET_H));
        assert!(!line_of_sight(&s, (1200.0 - 80.0, 1000.0), 1.8, (ow.x, ow.y), 0.8));
        // on a table flat enough that everything sees everything, there is none
        let flat = Surface::from_fn(2560.0, 2560.0, 4.0, 0.0, |_, _| 0.0);
        assert!(overwatch(&inp(&g, &r, &flat, &e, &f), (1200.0, 1000.0), (1.0, 0.0)).is_none());
    }

    #[test]
    fn the_best_sites_are_apart_and_on_enemy_roads() {
        let r = road();
        let g = grid(&TerrainMap::empty(), &r);
        let s = hilly();
        let (e, f) = flows(&g, 0.6, 0.0);
        let sites = score(&inp(&g, &r, &s, &e, &f));
        assert!(!sites.is_empty());
        for w in sites.windows(2) {
            assert!(w[0].score >= w[1].score);
        }
        for a in &sites {
            assert!((a.y - 1000.0).abs() < 1.0 && (820.0..1580.0).contains(&a.x), "{a:?}");
            assert!((980.0..1580.0).contains(&a.overwatch.x), "overwatch uses the ridge: {a:?}");
            assert!(sites.iter().filter(|b| (b.x - a.x).hypot(b.y - a.y) < SEPARATION).count() == 1);
        }
        assert_eq!(site_near(&sites, sites[0].x + 5.0, sites[0].y, 20.0), Some(0));
        // without enemy traffic: nothing
        let none = vec![0.0; g.w * g.h];
        assert!(score(&inp(&g, &r, &s, &none, &f)).is_empty());
    }
}
