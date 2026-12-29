//! Supply roads (#364): which roads a side's logistics trucks have to use between their main and their
//! FOBs, and the best places to stop them.
//!
//! A number of drivers each drive from the main to every place a FOB can be. They all look for the quickest
//! way, but each one judges the ground a little differently, so they don't all take the same road. Counting
//! their trips gives the traffic of a whole side. The spots are picked one after the other: the one most
//! trips pass, then the one that catches most of the rest, and so on.
//!
//! Shares are shares of these simulated trips. Nobody has measured real ones, and helicopters and boats
//! don't use the roads.

use crate::data::{Layer, ProtectionZone};
use crate::flags::{flags_at, situation, Target};
use crate::fobmodel::{Context, Live, Located, Model};
use crate::grid::{point_in_poly, Grid, Mobility};
use crate::roads::{RoadKind, Roads};
use crate::rules::Config;
use crate::emplacement::FOB_RADIUS;
use crate::session::{DeployableKind, EditState, FriendlyKind, Mark, MarkId, MarkKind};
use crate::stamina::sprint_time;
use rayon::prelude::*;

/// Someone waiting at a spot catches the trucks that pass within this distance (m). A guess: near enough
/// for a mine on the road or a sure shot at it.
pub const CATCH_R: f32 = 50.0;
/// Spots stay this far (m) out of every main's protection zone, because many servers ban camping the main.
/// A guess: raise it if spots are still too close for the servers you play on.
pub const MAIN_MARGIN: f32 = 300.0;
/// Spots stay this far (m) from a marked FOB. Every trip ends there, so without it the best spot would be
/// the FOB itself. A guess.
pub const FOB_MARGIN: f32 = 250.0;
/// How many spots to pick, and the least share of the trips one has to add.
pub const SPOTS: usize = 3;
const MIN_GAIN: f32 = 0.02;
/// Drivers simulated, and the places a FOB can be that each of them drives to when none is marked.
const DRIVERS: usize = 24;
const PLACES: usize = 64;
/// How differently drivers judge the same ground: the spread of the logarithm of the time they expect it to
/// take, over patches of `PATCH_M`. Guesses.
const TASTE: f32 = 0.25;
const PATCH_M: f32 = 250.0;
/// Trucks unload within the build radius of a radio, so a FOB they can't drive right up to counts as
/// reached from this far (m).
const UNLOAD_R: f32 = 150.0;
/// Wider protection zones (m) than any real one are not believed. The widest real ones are a few hundred metres.
const WIDEST_ZONE: f32 = 5000.0;
/// Spots this close to the best one (as a share of it) are as good.
const AS_GOOD: f32 = 0.95;

/// Somewhere trucks drive to, and how likely.
pub type Place = (f32, f32, f32);

/// A good place to stop trucks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    /// Share of all trips that pass here.
    pub share: f32,
    /// Seconds a truck needs to get here from their main.
    pub drive: f32,
}

/// The traffic of one side's logistics.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Forecast {
    /// Share of the trips through each cell of the grid. Empty when no truck gets anywhere.
    pub flow: Vec<f32>,
    /// Best first.
    pub spots: Vec<Spot>,
    /// Share of the trips that pass at least one of the spots.
    pub together: f32,
}

/// Distance (m) from a point to a protection zone, 0 inside.
pub fn zone_dist(z: &ProtectionZone, x: f32, y: f32) -> f32 {
    if z.shapes.is_empty() {
        return ((x - z.x).hypot(y - z.y) - z.r).max(0.0);
    }
    if z.shapes.iter().any(|s| s.contains(x, y)) {
        return 0.0;
    }
    let mut best = f32::INFINITY;
    for ring in z.shapes.iter().flat_map(|s| s.outlines()) {
        if point_in_poly(x, y, &ring) {
            return 0.0;
        }
        for (i, &b) in ring.iter().enumerate() {
            let a = ring[(i + ring.len() - 1) % ring.len()];
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let u = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
            best = best.min((a.0 + u * dx - x).hypot(a.1 + u * dy - y));
        }
    }
    best
}

/// Distance (m) from a point to the nearest main: its protection zone, or the main itself on a layer
/// without zones.
fn main_dist(layer: &Layer, x: f32, y: f32) -> f32 {
    // three Goose Bay layers have a zone thousands of kilometres wide: a fault in the game's data
    let zones = layer.protection_zones.iter().filter(|z| z.r < WIDEST_ZONE).map(|z| zone_dist(z, x, y));
    let mains = layer.slots.iter().filter(|s| s.team.is_some()).map(|s| (x - s.x).hypot(y - s.y));
    zones.chain(mains).fold(f32::INFINITY, f32::min)
}

/// What `team` is doing at `t`, for `places`. When nothing says which flags are in play, all that are still
/// possible count.
pub fn context(layer: &Layer, state: &EditState, my_team: u8, team: u8, faction: Option<String>, t: f32) -> Context {
    let mut ctx = Context::at(layer, state, my_team, team, faction, t);
    if ctx.targets.is_empty() {
        let open = situation(layer, &flags_at(layer, state, t), my_team, 1.0, 0.4).candidates;
        let flags: Vec<_> = layer.slots.iter().zip(open).filter(|(s, open)| *open && s.team.is_none()).map(|(s, _)| s).collect();
        ctx.targets = flags.iter().map(|s| Target { x: s.x, y: s.y, w: 1.0 / flags.len() as f32 }).collect();
    }
    ctx
}

/// Where the side in `ctx` can have FOBs that nobody has marked: places drawn evenly from what past matches
/// and the usual distance from the flags in play say.
pub fn places(model: &Model, ctx: &Context, live: &Live) -> Vec<Place> {
    let f: Located = model.prior(ctx, live);
    let total: f32 = f.p.iter().sum();
    let step = total / PLACES as f32;
    if step.is_nan() || step <= 0.0 {
        return Vec::new();
    }
    let (mut out, mut sum) = (Vec::with_capacity(PLACES), 0.0);
    for (c, p) in f.p.iter().enumerate() {
        sum += p;
        while out.len() < PLACES && sum > (out.len() as f32 + 0.5) * step {
            let (x, y) = f.at(c);
            out.push((x, y, 1.0));
        }
    }
    out
}

/// A repeatable random number in 0..1.
fn noise(a: u32, b: u32, c: u32) -> f32 {
    let mut h = a.wrapping_mul(0x9E37_79B1) ^ b.wrapping_mul(0x85EB_CA77) ^ c.wrapping_mul(0xC2B2_AE3D);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) >> 8) as f32 / (1u32 << 24) as f32
}

/// How fast driver `k` thinks a truck goes on each cell.
fn judged(g: &Grid, k: u32, taste: f32) -> Vec<f32> {
    // a normal number per corner of the patches, blended smoothly in between
    let corner = |i: u32, j: u32| {
        let (u, v) = (noise(k, i, j).max(1e-6), noise(k ^ 0x5bd1, j, i));
        (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * v).cos()
    };
    let ease = |t: f32| t * t * (3.0 - 2.0 * t);
    let (nw, nh) = ((g.width_m / PATCH_M) as usize + 3, (g.height_m / PATCH_M) as usize + 3);
    let corners: Vec<f32> = (0..nw * nh).map(|c| corner((c % nw) as u32, (c / nw) as u32)).collect();
    g.speed(Mobility::Vehicle)
        .iter()
        .enumerate()
        .map(|(c, &v)| {
            if v <= 0.0 {
                return 0.0;
            }
            let (x, y) = g.center(c);
            let (px, py) = (x / PATCH_M, y / PATCH_M);
            let (i, j) = (px as usize, py as usize);
            let (fx, fy) = (ease(px.fract()), ease(py.fract()));
            let at = |i: usize, j: usize| corners[j * nw + i];
            let top = at(i, j) * (1.0 - fx) + at(i + 1, j) * fx;
            let low = at(i, j + 1) * (1.0 - fx) + at(i + 1, j + 1) * fx;
            v * (taste * (top * (1.0 - fy) + low * fy)).exp()
        })
        .collect()
}

/// Every cell within `r` metres of the cells of a trip, each once.
struct Near {
    offsets: Vec<(i32, i32)>,
    seen: Vec<u32>,
    stamp: u32,
}

impl Near {
    fn new(g: &Grid, r: f32) -> Near {
        let k = (r / g.cell).floor() as i32;
        let offsets = (-k..=k).flat_map(|j| (-k..=k).map(move |i| (i, j))).filter(|(i, j)| (*i as f32).hypot(*j as f32) * g.cell <= r).collect();
        Near { offsets, seen: vec![0; g.w * g.h], stamp: 0 }
    }
    fn each(&mut self, g: &Grid, trip: &[u32], mut f: impl FnMut(usize)) {
        self.stamp += 1;
        for &c in trip {
            let (ci, cj) = ((c as usize % g.w) as i32, (c as usize / g.w) as i32);
            for &(dx, dy) in &self.offsets {
                let (i, j) = (ci + dx, cj + dy);
                if i < 0 || j < 0 || i >= g.w as i32 || j >= g.h as i32 {
                    continue;
                }
                let n = j as usize * g.w + i as usize;
                if self.seen[n] != self.stamp {
                    self.seen[n] = self.stamp;
                    f(n);
                }
            }
        }
    }
}

/// One simulated trip: the cells it passes, and how much it counts. The weights of all trips sum to 1.
#[derive(Debug, Clone)]
pub struct Trip {
    pub cells: Vec<u32>,
    pub w: f32,
}

/// The trips of drivers `drivers` from `main` to every place. `taste` is how differently they choose.
/// Places no truck can get near are left out.
pub fn trips(g: &Grid, main: (f32, f32), places: &[Place], drivers: std::ops::Range<u32>, taste: f32) -> Vec<Trip> {
    let start = g.cell_of(main.0, main.1);
    // where trucks stop: the same for every driver, as they only differ in how they get there
    let reach = g.geodesic(main.0, main.1, Mobility::Vehicle);
    let k = (UNLOAD_R / g.cell).ceil() as i32;
    let ends: Vec<(usize, f32)> = places
        .iter()
        .filter_map(|&(x, y, w)| {
            let c = g.cell_of(x, y);
            let (ci, cj) = ((c % g.w) as i32, (c / g.w) as i32);
            let near = (-k..=k).flat_map(|j| (-k..=k).map(move |i| (ci + i, cj + j)));
            let cells = near.filter(|(i, j)| *i >= 0 && *j >= 0 && *i < g.w as i32 && *j < g.h as i32).map(|(i, j)| j as usize * g.w + i as usize);
            let dist = |c: usize| {
                let q = g.center(c);
                (q.0 - x).hypot(q.1 - y)
            };
            let open = cells.filter(|&n| reach[n].is_finite() && (n == c || dist(n) <= UNLOAD_R));
            open.min_by(|a, b| dist(*a).total_cmp(&dist(*b))).map(|n| (n, w))
        })
        .collect();
    let total: f32 = ends.iter().map(|e| e.1).sum::<f32>() * drivers.len() as f32;
    if total <= 0.0 {
        return Vec::new();
    }
    drivers
        .into_par_iter()
        .flat_map_iter(|k| {
            let (_, prev) = g.tree(start, &judged(g, k, taste));
            ends.iter()
                .map(|&(end, w)| {
                    let mut cells = vec![end as u32];
                    let mut c = prev[end];
                    while c != u32::MAX {
                        cells.push(c);
                        c = prev[c as usize];
                    }
                    Trip { cells, w: w / total }
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Share of the trips that pass within `CATCH_R` of any of the spots.
pub fn caught(g: &Grid, trips: &[Trip], spots: &[(f32, f32)]) -> f32 {
    let hit = |t: &Trip| {
        t.cells.iter().any(|&c| {
            let (x, y) = g.center(c as usize);
            spots.iter().any(|s| (s.0 - x).hypot(s.1 - y) <= CATCH_R)
        })
    };
    trips.iter().filter(|t| hit(t)).fold(0.0, |sum, t| sum + t.w)
}

/// The best places to stop these trips, best first. `fobs` are the marked FOBs among their destinations.
fn pick(g: &Grid, roads: &Roads, layer: &Layer, trips: &[Trip], flow: &[f32], fobs: &[(f32, f32)]) -> Vec<(f32, f32)> {
    // how far each road cell is from trouble: a main (rules) or a marked FOB (defenders)
    let room: Vec<f32> = (0..flow.len())
        .map(|c| {
            if flow[c] <= 0.0 || !g.is_road(c) {
                return -1.0;
            }
            let (x, y) = g.center(c);
            let fob = fobs.iter().map(|f| (f.0 - x).hypot(f.1 - y)).fold(f32::INFINITY, f32::min);
            (main_dist(layer, x, y) - MAIN_MARGIN).min(fob - FOB_MARGIN)
        })
        .collect();
    let mut near = Near::new(g, CATCH_R);
    let mut gain = vec![0.0f32; flow.len()];
    for t in trips {
        near.each(g, &t.cells, |c| gain[c] += t.w);
    }
    let mut left: Vec<&Trip> = trips.iter().collect();
    let mut out: Vec<(f32, f32)> = Vec::new();
    while out.len() < SPOTS {
        let best = (0..gain.len()).filter(|&c| room[c] > 0.0).map(|c| gain[c]).fold(0.0, f32::max);
        if best < MIN_GAIN {
            break;
        }
        let mut good: Vec<usize> = (0..gain.len()).filter(|&c| room[c] > 0.0 && gain[c] >= best * AS_GOOD).collect();
        // on the busy road itself, not just past the fork where the trucks have left it
        let busiest = good.iter().map(|&c| flow[c]).fold(0.0, f32::max);
        good.retain(|&c| flow[c] >= busiest * 0.8);
        // among equals a bridge, as nobody drives round one, and then the one furthest from trouble
        let bridge = |c: usize| g.water[c] != 0;
        let Some(&c) = good.iter().max_by(|a, b| bridge(**a).cmp(&bridge(**b)).then(room[**a].total_cmp(&room[**b])).then(b.cmp(a))) else { break };
        let (x, y) = g.center(c);
        // on the road's centre line, unless that is a step too close
        let on = roads.nearest(x, y, g.cell).filter(|p| main_dist(layer, p.0, p.1) > MAIN_MARGIN).unwrap_or((x, y));
        out.push(on);
        left.retain(|t| {
            let passes = caught(g, std::slice::from_ref(*t), &[on]) > 0.0;
            if passes {
                near.each(g, &t.cells, |c| gain[c] -= t.w);
            }
            !passes
        });
    }
    out
}

/// Work out the traffic from `main` to `places` and the best spots along it. `fobs` are the marked FOBs
/// among the places.
pub fn forecast(g: &Grid, roads: &Roads, layer: &Layer, main: (f32, f32), places: &[Place], fobs: &[(f32, f32)], cfg: &Config) -> Forecast {
    let trips = trips(g, main, places, 0..DRIVERS as u32, TASTE);
    if trips.is_empty() {
        return Forecast::default();
    }
    let mut flow = vec![0.0f32; g.w * g.h];
    for t in &trips {
        t.cells.iter().for_each(|&c| flow[c as usize] += t.w);
    }
    let at = pick(g, roads, layer, &trips, &flow, fobs);
    let d = g.geodesic(main.0, main.1, Mobility::Vehicle);
    let spots = at.iter().map(|&(x, y)| Spot { x, y, share: caught(g, &trips, &[(x, y)]), drive: d[g.cell_of(x, y)] / cfg.drive_speed.max(0.1) }).collect();
    Forecast { flow, spots, together: caught(g, &trips, &at) }
}

/// Share of one side's simulated trips through each grid cell, from `main` to `places` (#462). Empty when no
/// truck gets anywhere.
pub fn flow(g: &Grid, main: (f32, f32), places: &[Place]) -> Vec<f32> {
    let trips = trips(g, main, places, 0..DRIVERS as u32, TASTE);
    if trips.is_empty() {
        return Vec::new();
    }
    let mut flow = vec![0.0f32; g.w * g.h];
    for t in &trips {
        t.cells.iter().for_each(|&c| flow[c as usize] += t.w);
    }
    flow
}

/// A piece of road and the share of the trips along it.
#[derive(Debug, Clone, PartialEq)]
pub struct Stretch {
    pub line: Vec<(f32, f32)>,
    pub share: f32,
}

/// Length (m) of road that gets one share, and the least share worth showing.
const PIECE_M: f32 = 60.0;
const LEAST: f32 = 0.03;
/// Shares are shown in steps of a tenth, so neighbouring pieces join up.
const STEPS: f32 = 10.0;

/// The roads the trucks use, busiest last.
pub fn stretches(g: &Grid, roads: &Roads, flow: &[f32]) -> Vec<Stretch> {
    let mut out: Vec<Stretch> = Vec::new();
    if flow.len() != g.w * g.h {
        return out;
    }
    let inside = |p: (f32, f32)| p.0 >= 0.0 && p.1 >= 0.0 && p.0 < g.width_m && p.1 < g.height_m;
    for (k, line) in roads.lines.iter().enumerate() {
        if roads.kind(k) == RoadKind::Railroad {
            continue;
        }
        let mut open: Option<Stretch> = None;
        for piece in pieces(line) {
            // the middle value along the piece: a road that is only crossed stays plain
            let mut v: Vec<f32> = samples(&piece, g.cell * 0.5).into_iter().map(|p| if inside(p) { flow[g.cell_of(p.0, p.1)] } else { 0.0 }).collect();
            let m = v.len() / 2;
            let share = *v.select_nth_unstable_by(m, |a, b| a.total_cmp(b)).1;
            let share = if share < LEAST { 0.0 } else { (share * STEPS).ceil() / STEPS };
            match &mut open {
                Some(s) if s.share == share => s.line.extend(&piece[1..]),
                _ => {
                    out.extend(open.take());
                    open = (share > 0.0).then_some(Stretch { line: piece, share });
                }
            }
        }
        out.extend(open);
    }
    out.sort_by(|a, b| a.share.total_cmp(&b.share));
    out
}

/// A line cut into equal pieces of about `PIECE_M`, keeping its corners.
fn pieces(line: &[(f32, f32)]) -> Vec<Vec<(f32, f32)>> {
    let length: f32 = line.windows(2).map(|s| (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1)).sum();
    if length <= 0.0 {
        return Vec::new();
    }
    let n = (length / PIECE_M).round().max(1.0) as usize;
    let each = length / n as f32;
    let mut out: Vec<Vec<(f32, f32)>> = vec![vec![line[0]]];
    let mut done = 0.0;
    for s in line.windows(2) {
        let d = (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1);
        while out.len() < n && done + d >= each * out.len() as f32 {
            let f = ((each * out.len() as f32 - done) / d.max(1e-6)).clamp(0.0, 1.0);
            let p = (s[0].0 + (s[1].0 - s[0].0) * f, s[0].1 + (s[1].1 - s[0].1) * f);
            out.last_mut().unwrap().push(p);
            out.push(vec![p]);
        }
        out.last_mut().unwrap().push(s[1]);
        done += d;
    }
    out
}

/// Points along a line, about `step` metres apart.
fn samples(line: &[(f32, f32)], step: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    for s in line.windows(2) {
        let n = ((s[1].0 - s[0].0).hypot(s[1].1 - s[0].1) / step).ceil().max(1.0) as usize;
        out.extend((0..n).map(|i| {
            let f = (i as f32 + 0.5) / n as f32;
            (s[0].0 + (s[1].0 - s[0].0) * f, s[0].1 + (s[1].1 - s[0].1) * f)
        }));
    }
    out
}

/// Someone who could go and wait at a spot.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub x: f32,
    pub y: f32,
    pub drives: bool,
    /// Seconds before they can set off.
    pub delay: f32,
}

/// The unit that can be at (x, y) first, and in how many seconds.
pub fn soonest(g: &Grid, cfg: &Config, units: &[Unit], x: f32, y: f32) -> Option<(usize, f32)> {
    let c = g.cell_of(x, y);
    let time = |u: &Unit| {
        let d = g.geodesic(u.x, u.y, if u.drives { Mobility::Vehicle } else { Mobility::Infantry })[c];
        u.delay + if u.drives { d / cfg.drive_speed.max(0.1) } else { sprint_time(d).min(d / cfg.foot_speed.max(0.5)) }
    };
    units.iter().map(time).enumerate().filter(|(_, t)| t.is_finite()).min_by(|a, b| a.1.total_cmp(&b.1))
}

// ---- FOB supply starvation (#490) ----

/// Drivers per FOB for the starvation estimate. Fewer than `DRIVERS`: it runs once per FOB.
const FOB_DRIVERS: u32 = 8;
/// Least share of the trips to a FOB that must pass a waiting unit for the FOB to count as pressured. A guess.
pub const PRESSURED_SHARE: f32 = 0.25;
/// Share of the trips that must be cut for a FOB to run dry. A guess.
pub const DRY_SHARE: f32 = 0.5;
/// Seconds a road must stay cut before a FOB probably runs dry (a guess), and the shorter wait when it has
/// emplacements that burn through ammunition quickly.
pub const DRY_AFTER: f32 = 600.0;
pub const DRY_AFTER_BURN: f32 = 240.0;

/// How well a FOB is probably supplied. An estimate: nobody sees a FOB's real ammunition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupplyState {
    Fresh,
    Pressured,
    LikelyDry,
}

impl SupplyState {
    pub fn label(self) -> &'static str {
        match self {
            SupplyState::Fresh => "Fresh",
            SupplyState::Pressured => "Pressured",
            SupplyState::LikelyDry => "Likely dry",
        }
    }
}

/// The supply picture of one FOB, or of a HAB with no FOB near it (its radio is near).
#[derive(Debug, Clone, PartialEq)]
pub struct FobSupplyEstimate {
    pub mark_id: MarkId,
    pub x: f32,
    pub y: f32,
    /// One of our FOBs (the enemy cutting our trucks), else the enemy's.
    pub ours: bool,
    pub state: SupplyState,
    /// Share of the simulated trips to it that pass someone waiting on the road.
    pub cut_share: f32,
    /// Seconds the road has been cut by `t`.
    pub cut_s: f32,
    /// Emplacements within `FOB_RADIUS` that burn ammunition quickly (Mortar, RocketPod, Tow), each once.
    pub burners: Vec<DeployableKind>,
}

fn is_burner(d: DeployableKind) -> bool {
    matches!(d, DeployableKind::Mortar | DeployableKind::RocketPod | DeployableKind::Tow)
}

/// The estimate for every active FOB, and every active HAB with no FOB of its side within `FOB_RADIUS`,
/// of both sides at match time `t`. Who cuts the road: for an enemy FOB, our units that move; for ours,
/// the enemy contacts and weapons. Shares are of simulated trips.
pub fn estimate_fob_supply(g: &Grid, layer: &Layer, marks: &[Mark], my_team: u8, t: f32) -> Vec<FobSupplyEstimate> {
    let active: Vec<&Mark> = marks.iter().filter(|m| m.active_at(t)).collect();
    let mut out = Vec::new();
    for ours in [false, true] {
        let team = if ours { my_team } else if my_team == 1 { 2 } else { 1 };
        let Some(main) = layer.main_of(team) else { continue };
        let is_fob = |m: &&Mark| match (m.kind, m.friendly) {
            (MarkKind::Fob, _) => !ours,
            (MarkKind::Friendly, Some(FriendlyKind::Fob)) => ours,
            _ => false,
        };
        let is_hab = |m: &&Mark| match (m.kind, m.friendly) {
            (MarkKind::Hab, _) => !ours,
            (MarkKind::Friendly, Some(FriendlyKind::Hab)) => ours,
            _ => false,
        };
        let mut sites: Vec<&Mark> = active.iter().filter(|m| is_fob(m)).copied().collect();
        for h in active.iter().filter(|m| is_hab(m)) {
            if !sites.iter().any(|f| (f.x - h.x).hypot(f.y - h.y) <= FOB_RADIUS) {
                sites.push(h);
            }
        }
        // who waits for these trucks
        let cutters: Vec<&Mark> = active
            .iter()
            .filter(|m| match (m.kind, m.friendly) {
                (MarkKind::Friendly, Some(k)) => !ours && k.moves(),
                (MarkKind::Seen | MarkKind::Vehicle | MarkKind::Weapon, _) => ours,
                _ => false,
            })
            .copied()
            .collect();
        // emplacements of this side: the enemy's are Weapon marks, ours Friendly marks
        let kind = if ours { MarkKind::Friendly } else { MarkKind::Weapon };
        let emplacements: Vec<&Mark> = active.iter().filter(|m| m.kind == kind && m.deployable.is_some()).copied().collect();
        for site in sites {
            let mut burners: Vec<DeployableKind> = Vec::new();
            for e in &emplacements {
                let d = e.deployable.unwrap();
                if is_burner(d) && (e.x - site.x).hypot(e.y - site.y) <= FOB_RADIUS && !burners.contains(&d) {
                    burners.push(d);
                }
            }
            let trips = trips(g, (main.x, main.y), &[(site.x, site.y, 1.0)], 0..FOB_DRIVERS, TASTE);
            let spots: Vec<(f32, f32)> = cutters.iter().map(|m| (m.x, m.y)).collect();
            let cut_share = if trips.is_empty() { 0.0 } else { caught(g, &trips, &spots) };
            let since = cutters.iter().filter(|m| caught(g, &trips, &[(m.x, m.y)]) > 0.0).map(|m| m.t).fold(f32::INFINITY, f32::min);
            let cut_s = if since.is_finite() { (t - since.max(site.t)).max(0.0) } else { 0.0 };
            let wait = if burners.is_empty() { DRY_AFTER } else { DRY_AFTER_BURN };
            let state = if cut_share < PRESSURED_SHARE {
                SupplyState::Fresh
            } else if cut_share >= DRY_SHARE && cut_s >= wait {
                SupplyState::LikelyDry
            } else {
                SupplyState::Pressured
            };
            out.push(FobSupplyEstimate { mark_id: site.id, x: site.x, y: site.y, ours, state, cut_share, cut_s, burners });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::VariantMeta;
    use crate::session::{FlagEvent, FlagState};
    use crate::terrain::{TerrainMap, WATER_DEEP};

    /// 2560 m square with a lake down the middle (x 1230 to 1330), the mains left and right at y = 1280.
    fn lake(roads: &[&[(f32, f32)]]) -> (Grid, Roads, Layer) {
        let meta: VariantMeta = serde_json::from_value(serde_json::json!({
            "id": "t", "mapId": "t", "mapName": "t", "width": 2560.0, "height": 2560.0
        }))
        .unwrap();
        let layer: Layer = serde_json::from_value(serde_json::json!({
            "rawName": "T", "name": "T", "variant": "t", "gamemode": "AAS",
            "slots": [
                {"id": "M1", "name": "M1", "x": 100.0, "y": 1280.0, "team": 1, "points": []},
                {"id": "A", "name": "A", "x": 700.0, "y": 1280.0, "points": [{"name": "A", "x": 700.0, "y": 1280.0}]},
                {"id": "B", "name": "B", "x": 1900.0, "y": 1280.0, "points": [{"name": "B", "x": 1900.0, "y": 1280.0}]},
                {"id": "M2", "name": "M2", "x": 2460.0, "y": 1280.0, "team": 2, "points": []}
            ],
            "edges": [["M1", "A"], ["A", "B"], ["B", "M2"]],
            "protectionZones": [
                {"team": 1, "x": 100.0, "y": 1280.0, "r": 100.0},
                {"team": 2, "x": 2460.0, "y": 1280.0, "r": 100.0}
            ]
        }))
        .unwrap();
        let mut t = TerrainMap::empty();
        for j in 0..t.res {
            for i in (t.res / 2 - 10)..(t.res / 2 + 10) {
                t.water[j * t.res + i] = WATER_DEEP;
            }
        }
        let cfg = Config::default();
        let mut g = Grid::build(&meta, None, &t, &[], &cfg);
        let roads = Roads { lines: roads.iter().map(|l| l.to_vec()).collect(), ..Default::default() };
        g.apply_roads(&roads, &cfg);
        (g, roads, layer)
    }

    /// FOBs all over the ground west of the lake; trucks come from the east.
    fn west() -> Vec<Place> {
        (0..30).map(|i| (650.0 + 80.0 * (i % 6) as f32, 500.0 + 350.0 * (i / 6) as f32, 1.0)).collect()
    }

    const EAST: (f32, f32) = (2460.0, 1280.0);

    #[test]
    fn the_bridge_all_trips_must_cross_is_the_best_spot() {
        let (g, roads, layer) = lake(&[&[(400.0, 700.0), (2300.0, 700.0)], &[(2300.0, 700.0), (2300.0, 1280.0)]]);
        let f = forecast(&g, &roads, &layer, EAST, &west(), &[], &Config::default());
        let s = f.spots[0];
        assert!(s.x > 1230.0 && s.x < 1330.0 && (s.y - 700.0).abs() < 1.0, "{s:?}");
        assert!((s.share - 1.0).abs() < 1e-3 && (f.together - 1.0).abs() < 1e-3, "{f:?}", f = (s.share, f.together));
        assert_eq!(f.spots.len(), 1, "nothing is left for a second spot");
        // about 1700 m, mostly on a road (1.5 times 12 m/s)
        assert!(s.drive > 90.0 && s.drive < 160.0, "{}", s.drive);
    }

    #[test]
    fn two_bridges_share_the_trips_and_take_two_spots() {
        let (g, roads, layer) = lake(&[&[(400.0, 700.0), (2300.0, 700.0)], &[(400.0, 1860.0), (2300.0, 1860.0)], &[(2300.0, 700.0), (2300.0, 1860.0)]]);
        let f = forecast(&g, &roads, &layer, EAST, &west(), &[], &Config::default());
        assert!(f.spots.len() >= 2 && f.together > 0.99, "{:?}", (&f.spots, f.together));
        assert!((f.spots[0].y - f.spots[1].y).abs() > 1000.0);
        assert!((f.spots[0].share + f.spots[1].share - 1.0).abs() < 1e-3);
        // the same question gets the same answer
        assert_eq!(f, forecast(&g, &roads, &layer, EAST, &west(), &[], &Config::default()));
    }

    #[test]
    fn spots_keep_clear_of_mains_and_marked_fobs() {
        // one road along the middle, so every place on it is as good as another
        let (g, roads, layer) = lake(&[&[(100.0, 1280.0), (2460.0, 1280.0)]]);
        for fob in [(700.0, 1280.0), (1500.0, 1280.0), (1700.0, 1300.0)] {
            let f = forecast(&g, &roads, &layer, EAST, &[(fob.0, fob.1, 1.0)], &[fob], &Config::default());
            let s = f.spots.first().expect("a spot");
            assert!((s.x - fob.0).hypot(s.y - fob.1) > FOB_MARGIN, "{s:?}");
            assert!(2460.0 - 100.0 - s.x > MAIN_MARGIN && s.x > 200.0 + MAIN_MARGIN, "{s:?}");
            assert!((s.share - 1.0).abs() < 1e-3);
        }
        // too close to their main to stop anyone in between
        let f = forecast(&g, &roads, &layer, EAST, &[(1950.0, 1280.0, 1.0)], &[(1950.0, 1280.0)], &Config::default());
        assert!(f.spots.is_empty() && !f.flow.is_empty());
    }

    #[test]
    fn a_faulty_zone_does_not_hide_every_spot() {
        let (g, roads, mut layer) = lake(&[&[(100.0, 1280.0), (2460.0, 1280.0)]]);
        layer.protection_zones[0].r = 4_672_435.5;
        let f = forecast(&g, &roads, &layer, EAST, &[(700.0, 1280.0, 1.0)], &[], &Config::default());
        assert_eq!(f.spots.len(), 1);
    }

    #[test]
    fn no_way_out_of_the_main_gives_nothing() {
        let (g, roads, layer) = lake(&[]);
        let f = forecast(&g, &roads, &layer, EAST, &west(), &[], &Config::default());
        assert_eq!(f, Forecast::default());
        // roads, but none a truck uses
        let (g, roads, layer) = lake(&[&[(100.0, 100.0), (300.0, 100.0)]]);
        let f = forecast(&g, &roads, &layer, EAST, &[(1900.0, 1280.0, 1.0)], &[], &Config::default());
        assert!(f.spots.is_empty() && !f.flow.is_empty());
    }

    #[test]
    fn only_the_roads_used_are_coloured() {
        let (g, roads, layer) = lake(&[&[(400.0, 1280.0), (2460.0, 1280.0)], &[(1000.0, 200.0), (1000.0, 2400.0)]]);
        let f = forecast(&g, &roads, &layer, EAST, &[(700.0, 1280.0, 1.0)], &[], &Config::default());
        let s = stretches(&g, &roads, &f.flow);
        assert!(!s.is_empty());
        assert!(s.iter().all(|s| s.line.iter().all(|p| p.1 == 1280.0)), "the crossed road stays plain");
        let length: f32 = s.iter().map(|s| (s.line[0].0 - s.line[s.line.len() - 1].0).abs()).sum();
        assert!((length - 1760.0).abs() < 100.0, "{length}");
        assert!(s.iter().all(|s| s.share > 0.85));
    }

    #[test]
    fn places_follow_the_flags_in_play() {
        let (g, _, layer) = lake(&[]);
        let model = Model::fit(Vec::new(), "t", 2560.0, 2560.0);
        let live = Live { layer: &layer, t: 900.0, marks: &[], fob_spacing: 400.0, blocked: Some((&g.water, g.w, g.h, g.cell)), arrival: None, guns: &[], past_spawns: &[] };
        let mean_x = |state: &EditState| {
            let ctx = context(&layer, state, 1, 2, None, 900.0);
            assert!((ctx.targets.iter().map(|t| t.w).sum::<f32>() - 1.0).abs() < 1e-3);
            let p = places(&model, &ctx, &live);
            assert_eq!(p.len(), PLACES);
            p.iter().map(|p| p.0).sum::<f32>() / PLACES as f32
        };
        let mut st = EditState::default();
        // nothing marked: both flags count
        assert_eq!(context(&layer, &st, 1, 2, None, 900.0).targets.len(), 2);
        let any = mean_x(&st);
        // they hold B and attack A, further west
        st.flag_events.push(FlagEvent { t: 100.0, key: crate::session::point_key("B", "B"), state: FlagState::Theirs });
        st.flag_events.push(FlagEvent { t: 100.0, key: crate::session::point_key("A", "A"), state: FlagState::Active });
        assert!(mean_x(&st) < any - 100.0, "{} {any}", mean_x(&st));
    }

    #[test]
    fn the_nearest_unit_in_time_goes() {
        let (g, _, _) = lake(&[&[(100.0, 700.0), (2460.0, 700.0)]]);
        let foot = |x: f32| Unit { x, y: 700.0, drives: false, delay: 0.0 };
        let truck = Unit { x: 100.0, y: 700.0, drives: true, delay: 45.0 };
        let cfg = Config::default();
        // 200 m on foot beats 1100 m by truck; 900 m on foot doesn't
        let (who, t) = soonest(&g, &cfg, &[truck.clone(), foot(1000.0)], 1200.0, 700.0).unwrap();
        assert!(who == 1 && t > 25.0 && t <= 50.0, "{t}");
        let (who, t) = soonest(&g, &cfg, &[truck, foot(2100.0)], 1200.0, 700.0).unwrap();
        assert!(who == 0 && (t - (45.0 + 1100.0 / 18.0)).abs() < 4.0, "{t}");
        assert_eq!(soonest(&g, &cfg, &[], 1200.0, 700.0), None);
    }

    fn at(kind: MarkKind, x: f32, y: f32, t: f32) -> Mark {
        Mark::new(0, kind, x, y, t)
    }

    fn friendly(k: FriendlyKind, x: f32, y: f32, t: f32) -> Mark {
        Mark { friendly: Some(k), ..at(MarkKind::Friendly, x, y, t) }
    }

    /// One road across the map; the enemy (team 2) main is east, so their FOB at x 700 is fed along it.
    fn supply_case(extra: Vec<Mark>, t: f32) -> Vec<FobSupplyEstimate> {
        let (g, _, layer) = lake(&[&[(100.0, 1280.0), (2460.0, 1280.0)]]);
        let mut marks = vec![Mark { id: 1, ..at(MarkKind::Fob, 700.0, 1280.0, 0.0) }];
        marks.extend(extra);
        estimate_fob_supply(&g, &layer, &marks, 1, t)
    }

    #[test]
    fn an_unblocked_fob_is_fresh() {
        let e = supply_case(vec![], 900.0);
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].state, e[0].cut_s, e[0].ours), (SupplyState::Fresh, 0.0, false));
    }

    #[test]
    fn a_recent_road_cut_is_pressured() {
        let e = supply_case(vec![friendly(FriendlyKind::Squad, 1500.0, 1280.0, 800.0)], 900.0);
        assert_eq!(e[0].state, SupplyState::Pressured, "{:?}", e[0]);
        assert!(e[0].cut_share >= DRY_SHARE && (e[0].cut_s - 100.0).abs() < 1e-3);
    }

    #[test]
    fn a_long_cut_with_a_mortar_runs_dry() {
        let mut mortar = at(MarkKind::Weapon, 760.0, 1280.0, 0.0);
        mortar.deployable = Some(DeployableKind::Mortar);
        let cut = friendly(FriendlyKind::Squad, 1500.0, 1280.0, 500.0);
        let e = supply_case(vec![mortar.clone(), cut.clone()], 900.0);
        assert_eq!((e[0].state, e[0].burners.clone()), (SupplyState::LikelyDry, vec![DeployableKind::Mortar]));
        // the same 400 s cut with nothing burning ammunition is only pressured
        assert_eq!(supply_case(vec![cut], 900.0)[0].state, SupplyState::Pressured);
        // a mortar alone, uncut, stays fresh
        assert_eq!(supply_case(vec![mortar], 900.0)[0].state, SupplyState::Fresh);
    }

    #[test]
    fn our_mortar_fob_is_warned_when_the_enemy_sits_on_its_road() {
        let (g, _, layer) = lake(&[&[(100.0, 1280.0), (2460.0, 1280.0)]]);
        let mut mortar = friendly(FriendlyKind::Deployable, 1850.0, 1280.0, 0.0);
        mortar.deployable = Some(DeployableKind::Mortar);
        // our main is west (team 1), so the enemy waits on the road between
        let marks = vec![Mark { id: 1, ..friendly(FriendlyKind::Fob, 1900.0, 1280.0, 0.0) }, mortar, at(MarkKind::Seen, 1000.0, 1280.0, 100.0)];
        let e = estimate_fob_supply(&g, &layer, &marks, 1, 900.0);
        assert_eq!(e.len(), 1);
        assert!(e[0].ours && e[0].state == SupplyState::LikelyDry && e[0].burners == vec![DeployableKind::Mortar], "{:?}", e[0]);
    }
}
