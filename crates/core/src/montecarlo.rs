//! Monte Carlo deep run (#170) and tactical engagement simulator (#171): many seeded runs of a plan
//! against enemies drawn from the presence field, each stepped through time with sightlines, cover and
//! sound. When asked, a contact is settled as a fight with a Lanchester-style exchange. What comes out
//! are estimates with a 95% band that narrows as the runs come in.
//!
//! Every run draws from its own random stream, made from the seed and the run's number, so the same
//! seed gives the same numbers to the last bit however the runs are split into batches or threads.
//!
//! The rates, ranges and kill rates below marked "guess" have no source: they are starting points to
//! tune against logged matches, not game constants.

use crate::data::{is_air, vehicle_speed, Vehicle};
use crate::field::{evaluate, Field, ModelInput};
use crate::grid::Grid;
use crate::plan::{plan_model_input, Plan, PlanItem, PlanKind};
use crate::roads::Roads;
use crate::route::{self, FOOT_THREAT_M, VEHICLE_THREAT_M};
use crate::rules::Config;
use crate::session::{MarkKind, Route, RouteMode};
use crate::sight::{Sight, CLOSE_M};
use crate::terrain::{COVER_FOREST, COVER_URBAN};
use crate::vehicles::is_heavy;
use crate::viewshed::Viewshed;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::sync::Arc;

/// Seconds per time step. Guess: a vehicle at road speed (18 m/s) moves under 100 m in one.
pub const STEP_S: f32 = 5.0;
/// The most steps a run takes; a longer plan takes longer steps.
const MAX_STEPS: usize = 2000;
/// Enemies further than this from a unit are not checked (m). The detection rate out here is a few
/// percent of the rate up close even for a vehicle.
const MAX_RANGE_M: f32 = 800.0;
/// Metres between the spots along a route whose sightlines are worked out, and the most of them per
/// unit (as `route::look`).
const VIEW_STEP_M: f32 = 40.0;
const MAX_VIEWS: usize = 160;
/// Route segments as in `plan::estimate_plan`, so the two line up segment for segment.
const SEGMENT_STEP_M: f32 = 100.0;
const MAX_SEGMENTS_PER_LEG: usize = 32;
/// Detection rate (per second) of a fire team in the open, with a clear line, close up. Guess: about
/// even odds of being spotted in 9 s at 100 m.
const DETECT_RATE: f32 = 0.08;
/// Within these a target is heard, line or not (m). Guesses: footsteps and voices at
/// `sight::CLOSE_M`, an engine at 150 m, rotors at 600 m.
const SOUND_VEHICLE_M: f32 = 150.0;
const SOUND_HELI_M: f32 = 600.0;
/// Detection rate (per second) of a target that can be heard. Guess.
const SOUND_RATE: f32 = 0.25;
/// How much harder a target is to see in forest and in town (rate multiplier). Guess. Not used when
/// the sightlines already have the trees and buildings in them (`Sight::solid`).
const COVER_FOREST_K: f32 = 0.45;
const COVER_URBAN_K: f32 = 0.35;
/// How much of the fire aimed at infantry in forest and in town still lands. Guess.
const FIGHT_FOREST_K: f32 = 0.6;
const FIGHT_URBAN_K: f32 = 0.5;
/// Enemies this close to a contact join the fight (m). Guess.
const ENGAGE_M: f32 = 300.0;
/// A side breaks off once it is down to this share of what it started the fight with. Guess.
const BREAK_AT: f32 = 0.5;
/// Fire multiplier for the side that saw the other first. Guess.
const SURPRISE_K: f32 = 1.5;
/// Spread of each side's fire (log-normal sigma) from fight to fight. Guess.
const FIGHT_NOISE: f32 = 0.35;
/// Enemy infantry are drawn as fire teams of this many. Guess.
pub const TEAM_SIZE: f32 = 4.0;
const MAX_TEAMS: f32 = 60.0;
/// Enemy infantry are drawn from within this of a route (m).
const SEARCH_M: f32 = 900.0;
/// Share of enemy teams that hold where they are; the rest wander up to `PATROL_M` at half pace. Guesses.
const HOLD_SHARE: f32 = 0.5;
const PATROL_M: f32 = 300.0;
/// With no vehicle seen, the share of the enemy's ground vehicles, and of its helicopters, that come
/// the plan's way. Guesses.
const ROSTER_VEHICLE_SHARE: f32 = 0.15;
const ROSTER_HELI_SHARE: f32 = 0.25;
/// Share of ground vehicles that are tanks or IFVs when the roster doesn't say. Guess.
const DEFAULT_HEAVY_SHARE: f32 = 0.3;
const MAX_VEHICLES: f32 = 8.0;
const MAX_HELIS: f32 = 4.0;
const MAX_VEHICLE_STARTS: usize = 4;
const MAX_DESTS: usize = 4;
/// Seconds before a vehicle from a spawn sets off, on top of the mount delay, at most. Guess.
const VEHICLE_DELAY_S: f32 = 90.0;
const HELI_DELAY_S: f32 = 120.0;
/// Around our armour a helicopter keeps away this far (m). Guess.
pub const AA_RADIUS_M: f32 = 400.0;
/// Two-sided 95% normal quantile.
const Z95: f64 = 1.959_964;

/// How a contact plays out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngageMode {
    /// A unit stops where it is first seen: the run says whether and where, not what then.
    StopAtContact,
    /// The fight is settled: the unit wins and goes on, or breaks off and stops.
    ResolveFight,
}

impl EngageMode {
    pub const ALL: [EngageMode; 2] = [EngageMode::StopAtContact, EngageMode::ResolveFight];
    pub fn label(self) -> &'static str {
        match self {
            EngageMode::StopAtContact => "Stop at contact",
            EngageMode::ResolveFight => "Resolve fights",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SimConfig {
    pub seed: u64,
    pub total_runs: u32,
    /// Runs per batch: the results are updated after each.
    pub batch_size: u32,
    pub engage_mode: EngageMode,
    pub include_vehicles: bool,
    pub include_helicopters: bool,
}

impl Default for SimConfig {
    fn default() -> Self {
        SimConfig { seed: 1, total_runs: 1000, batch_size: 100, engage_mode: EngageMode::StopAtContact, include_vehicles: true, include_helicopters: true }
    }
}

/// A circle a helicopter keeps out of, in map metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreatZone {
    pub x: f32,
    pub y: f32,
    pub r: f32,
}

impl ThreatZone {
    pub fn contains(&self, p: (f32, f32)) -> bool {
        (p.0 - self.x).hypot(p.1 - self.y) < self.r
    }
}

/// Everything the runs read besides the plan. Cheap to clone.
#[derive(Clone)]
pub struct SimWorld {
    pub grid: Arc<Grid>,
    pub roads: Arc<Roads>,
    /// The enemy presence field the enemies are drawn from.
    pub field: Arc<Field>,
    /// Where enemy vehicles and helicopters come from: their main first.
    pub spawns: Vec<(f32, f32)>,
    /// rawType -> roster entry of the enemy unit.
    pub enemy_vehicles: Arc<HashMap<String, Vehicle>>,
    /// The enemy unit's full roster, duplicate rawType slots (different delays) included.
    pub enemy_roster: Arc<Vec<Vehicle>>,
    /// Sightlines over the 3D scene; None while it loads, and then nothing blocks a line.
    pub sight: Option<Arc<Sight>>,
    pub cfg: Config,
    /// Anti-air a helicopter keeps away from, besides our armour in the plan.
    pub air_threats: Vec<ThreatZone>,
}

impl SimWorld {
    /// The world a plan is run in: the field at its fork time from its own snapshot (never the live
    /// marks), with the enemy main and their rallies, HABs and FOBs as spawns. Evaluates the field, so
    /// call it off the UI thread.
    pub fn from_model(plan: &Plan, base: &ModelInput, roads: Arc<Roads>) -> SimWorld {
        let inp = plan_model_input(plan, base);
        let field = Arc::new(evaluate(&inp, plan.fork_t));
        let mut spawns: Vec<(f32, f32)> = inp.layer.main_of(inp.enemy_team()).map(|m| (m.x, m.y)).into_iter().collect();
        for m in &plan.snapshot.marks {
            if matches!(m.kind, MarkKind::Rally | MarkKind::Hab | MarkKind::Fob) && m.t <= plan.fork_t && m.end.is_none_or(|e| e > plan.fork_t) {
                spawns.push((m.x, m.y));
            }
        }
        SimWorld { grid: base.grid.clone(), roads, field, spawns, enemy_vehicles: base.enemy_vehicles.clone(), enemy_roster: base.enemy_roster.clone(), sight: base.sight.clone(), cfg: base.cfg, air_threats: Vec::new() }
    }
}

/// A 95% band around an estimate.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ConfidenceBand {
    pub low: f32,
    pub mid: f32,
    pub high: f32,
}

impl ConfidenceBand {
    pub fn width(&self) -> f32 {
        self.high - self.low
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SegmentBand {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub t_start: f32,
    pub t_end: f32,
    /// Chance of being seen on this segment.
    pub risk: ConfidenceBand,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemProgress {
    pub item_id: u64,
    /// Chance the unit is seen at least once.
    pub detection_chance: ConfidenceBand,
    /// Chance it gets to the end of its route.
    pub arrival: ConfidenceBand,
    pub segments: Vec<SegmentBand>,
}

/// The estimates after the runs so far.
#[derive(Debug, Clone, PartialEq)]
pub struct SimProgress {
    pub runs_done: u32,
    pub total_runs: u32,
    /// Chance at least one routed unit is seen.
    pub detection_chance: ConfidenceBand,
    /// Our losses in headcount-equivalents (a vehicle counts as its crew). Zero when stopping at
    /// contact: no fight is played out.
    pub expected_losses: ConfidenceBand,
    /// Chance every routed unit gets to the end of its route.
    pub arrival_success: ConfidenceBand,
    pub items: Vec<ItemProgress>,
}

impl SimProgress {
    pub fn done(&self) -> bool {
        self.runs_done >= self.total_runs
    }
    pub fn fraction(&self) -> f32 {
        if self.total_runs == 0 { 1.0 } else { self.runs_done as f32 / self.total_runs as f32 }
    }
    /// The segment most likely to be seen on, and its unit.
    pub fn riskiest(&self) -> Option<(u64, &SegmentBand)> {
        self.items.iter().flat_map(|i| i.segments.iter().map(move |s| (i.item_id, s))).max_by(|a, b| a.1.risk.mid.total_cmp(&b.1.risk.mid))
    }
}

/// A small seeded random stream (SplitMix64): the same seed gives the same numbers everywhere.
#[derive(Debug, Clone)]
pub struct Rng {
    s: u64,
}

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng { s: seed }
    }
    /// The stream of run `run` under `seed`.
    pub fn for_run(seed: u64, run: u32) -> Rng {
        Rng::new(mix(seed ^ mix((run as u64).wrapping_add(0x9E37_79B9_7F4A_7C15))))
    }
    pub fn next_u64(&mut self) -> u64 {
        self.s = self.s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.s)
    }
    /// Uniform in [0, 1).
    pub fn uniform(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn normal(&mut self) -> f32 {
        let u1 = self.uniform().max(1e-7);
        let u2 = self.uniform();
        (-2.0 * u1.ln()).sqrt() * (TAU * u2).cos()
    }
    pub fn poisson(&mut self, lambda: f32) -> u32 {
        if lambda <= 0.0 {
            return 0;
        }
        let floor = (-(lambda as f64)).exp();
        let (mut k, mut p) = (0u32, 1.0f64);
        loop {
            p *= self.uniform() as f64;
            if p <= floor || k >= 500 {
                return k;
            }
            k += 1;
        }
    }
    pub fn below(&mut self, n: usize) -> usize {
        ((self.uniform() * n as f32) as usize).min(n.saturating_sub(1))
    }
}

/// A timed path: where something is at each moment, standing at the ends before and after.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub pts: Vec<(f32, f32)>,
    pub ts: Vec<f32>,
}

impl Track {
    fn still(p: (f32, f32), t: f32) -> Track {
        Track { pts: vec![p], ts: vec![t] }
    }
    pub fn start(&self) -> f32 {
        self.ts[0]
    }
    pub fn end(&self) -> f32 {
        self.ts[self.ts.len() - 1]
    }
    pub fn at(&self, t: f32) -> (f32, f32) {
        let n = self.pts.len();
        if n == 1 || t <= self.ts[0] {
            return self.pts[0];
        }
        if t >= self.ts[n - 1] {
            return self.pts[n - 1];
        }
        let i = self.ts.partition_point(|v| *v <= t).clamp(1, n - 1);
        let f = ((t - self.ts[i - 1]) / (self.ts[i] - self.ts[i - 1]).max(1e-6)).clamp(0.0, 1.0);
        let (a, b) = (self.pts[i - 1], self.pts[i]);
        (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f)
    }
    fn shifted(&self, dt: f32) -> Track {
        Track { pts: self.pts.clone(), ts: self.ts.iter().map(|t| t + dt).collect() }
    }
    /// Spots every `step` metres along, with the time each is reached; the ends always among them.
    fn along(&self, step: f32) -> Vec<(f32, (f32, f32))> {
        let mut out = vec![(self.ts[0], self.pts[0])];
        for i in 1..self.pts.len() {
            let (a, b) = (self.pts[i - 1], self.pts[i]);
            let d = (b.0 - a.0).hypot(b.1 - a.1);
            let n = (d / step).ceil().max(1.0) as usize;
            for k in 1..=n {
                let f = k as f32 / n as f32;
                out.push((self.ts[i - 1] + (self.ts[i] - self.ts[i - 1]) * f, (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f)));
            }
        }
        out
    }
}

/// What kind of force a unit or an enemy is, for seeing and for fighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arm {
    Infantry,
    /// Trucks, cars, APCs.
    Vehicle,
    /// Tanks, IFVs and gun carriers (`vehicles::is_heavy`).
    Armour,
    Helicopter,
}

/// Elements of `def` put out of the fight per element of `att` per unit of time. Guesses, in
/// proportion only: armour shrugs off rifles, and infantry need numbers to kill a vehicle.
fn kill_rate(att: Arm, def: Arm) -> f32 {
    use Arm::*;
    match (att, def) {
        (Infantry, Infantry) => 1.0,
        (Infantry, Vehicle) => 0.04,
        (Infantry, Armour) => 0.02,
        (Infantry, Helicopter) => 0.02,
        (Vehicle, Infantry) => 2.0,
        (Vehicle, Vehicle) => 0.5,
        (Vehicle, Armour) => 0.2,
        (Vehicle, Helicopter) => 0.15,
        (Armour, Infantry) => 3.0,
        (Armour, Vehicle) => 1.5,
        (Armour, Armour) => 0.8,
        (Armour, Helicopter) => 0.1,
        (Helicopter, Infantry) => 2.5,
        (Helicopter, Vehicle) => 1.0,
        (Helicopter, Armour) => 0.6,
        (Helicopter, Helicopter) => 0.2,
    }
}

impl Arm {
    /// Distance at which this observer's chance of noticing falls to about a third.
    fn eye_range(self) -> f32 {
        if self == Arm::Infantry { FOOT_THREAT_M } else { VEHICLE_THREAT_M }
    }
    /// How easy a target of this kind and strength is to see, against a fire team. Guesses.
    fn size(self, strength: f32) -> f32 {
        match self {
            Arm::Infantry => (strength / TEAM_SIZE).sqrt().clamp(0.5, 2.0),
            Arm::Vehicle => 1.6,
            Arm::Armour => 1.8,
            Arm::Helicopter => 2.5,
        }
    }
    fn heard_within(self) -> f32 {
        match self {
            Arm::Infantry => CLOSE_M,
            Arm::Vehicle | Arm::Armour => SOUND_VEHICLE_M,
            Arm::Helicopter => SOUND_HELI_M,
        }
    }
}

/// Detection rate (per second) of `target` by `observer` at distance `d`. `hidden` is the cover
/// multiplier at the target, `line` whether there is a clear sightline.
fn detect_rate(observer: Arm, target: Arm, strength: f32, hidden: f32, line: bool, d: f32) -> f32 {
    let seen = if line { DETECT_RATE * target.size(strength) * hidden * (-(d / observer.eye_range()).powi(2)).exp() } else { 0.0 };
    let heard = if d <= target.heard_within() { SOUND_RATE } else { 0.0 };
    seen + heard
}

/// An enemy in one run, as drawn at its start.
#[derive(Debug, Clone, PartialEq)]
pub struct SimEnemy {
    pub arm: Arm,
    /// Headcount for infantry; number of vehicles otherwise.
    pub strength: f32,
    /// Where it is over time; it is on the field from the track's start.
    pub track: Track,
}

/// One side of a fight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FightSide {
    pub arm: Arm,
    pub strength: f32,
    /// Share of the fire aimed at it that still lands (1 in the open).
    pub cover: f32,
}

/// Who saw the other first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstSight {
    Neither,
    Friendly,
    Enemy,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FightOutcome {
    pub friendly_won: bool,
    /// What our side has left, in elements.
    pub friendly_left: f32,
    /// The share of each enemy's strength left.
    pub enemy_share_left: f32,
}

/// Settle a fight between one of our units and the enemies near it, with each side's fire varied at
/// random from fight to fight.
pub fn resolve_fight(friendly: FightSide, enemies: &[FightSide], first: FirstSight, rng: &mut Rng) -> FightOutcome {
    let noise = (rng.normal(), rng.normal());
    exchange(friendly, enemies, first, ((FIGHT_NOISE * noise.0).exp(), (FIGHT_NOISE * noise.1).exp()))
}

/// Lanchester's square law: with `a` our strength and `b` theirs, `alpha` our kill rate and `beta`
/// theirs, alpha (a0² - a²) = beta (b0² - b²) holds through the fight. Each side's rate is its average
/// against the other side's mix, less what cover stops, more for whoever saw first. The fight lasts
/// until one side is down to `BREAK_AT` of where it began. `luck` multiplies each side's fire.
fn exchange(f: FightSide, enemies: &[FightSide], first: FirstSight, luck: (f32, f32)) -> FightOutcome {
    let b0: f32 = enemies.iter().map(|e| e.strength).sum();
    let a0 = f.strength;
    if b0 <= 0.0 {
        return FightOutcome { friendly_won: true, friendly_left: a0, enemy_share_left: 0.0 };
    }
    if a0 <= 0.0 {
        return FightOutcome { friendly_won: false, friendly_left: 0.0, enemy_share_left: 1.0 };
    }
    let mut alpha = enemies.iter().map(|e| e.strength * kill_rate(f.arm, e.arm) * e.cover).sum::<f32>() / b0;
    let mut beta = enemies.iter().map(|e| e.strength * kill_rate(e.arm, f.arm)).sum::<f32>() / b0 * f.cover;
    alpha *= luck.0;
    beta *= luck.1;
    match first {
        FirstSight::Friendly => alpha *= SURPRISE_K,
        FirstSight::Enemy => beta *= SURPRISE_K,
        FirstSight::Neither => {}
    }
    let (alpha, beta) = (alpha.max(1e-6), beta.max(1e-6));
    let keep = 1.0 - BREAK_AT * BREAK_AT;
    // their strength once we are down to the break point
    let b2 = b0 * b0 - alpha / beta * keep * a0 * a0;
    if b2 >= (BREAK_AT * b0).powi(2) {
        FightOutcome { friendly_won: false, friendly_left: BREAK_AT * a0, enemy_share_left: b2.sqrt() / b0 }
    } else {
        let a2 = a0 * a0 - beta / alpha * keep * b0 * b0;
        FightOutcome { friendly_won: true, friendly_left: a2.max(0.0).sqrt(), enemy_share_left: BREAK_AT }
    }
}

fn seg_dist(c: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let u = (((c.0 - a.0) * dx + (c.1 - a.1) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
    (a.0 + u * dx - c.0).hypot(a.1 + u * dy - c.1)
}

/// A helicopter's way from `from` to `to`: straight legs that keep out of every zone, the shortest
/// over the corners of a polygon round each one. A zone round either end is flown into: that is where
/// it takes off or lands. None when the zones close the way.
pub fn heli_path(from: (f32, f32), to: (f32, f32), zones: &[ThreatZone]) -> Option<Vec<(f32, f32)>> {
    let zones: Vec<ThreatZone> = zones.iter().filter(|z| !z.contains(from) && !z.contains(to)).copied().collect();
    let clear = |a: (f32, f32), b: (f32, f32)| zones.iter().all(|z| seg_dist((z.x, z.y), a, b) >= z.r);
    if clear(from, to) {
        return Some(vec![from, to]);
    }
    // the sides between neighbouring corners pass just outside the circle
    const K: usize = 12;
    let out = 1.02 / (PI / K as f32).cos();
    let mut nodes = vec![from, to];
    for z in &zones {
        for i in 0..K {
            let a = i as f32 / K as f32 * TAU;
            let p = (z.x + z.r * out * a.cos(), z.y + z.r * out * a.sin());
            if zones.iter().all(|o| !o.contains(p)) {
                nodes.push(p);
            }
        }
    }
    let n = nodes.len();
    let mut dist = vec![f32::INFINITY; n];
    let mut prev = vec![usize::MAX; n];
    let mut done = vec![false; n];
    dist[0] = 0.0;
    loop {
        let Some(u) = (0..n).filter(|&i| !done[i] && dist[i].is_finite()).min_by(|a, b| dist[*a].total_cmp(&dist[*b])) else { break };
        if u == 1 {
            break;
        }
        done[u] = true;
        for v in 0..n {
            if done[v] {
                continue;
            }
            let d = dist[u] + (nodes[v].0 - nodes[u].0).hypot(nodes[v].1 - nodes[u].1);
            if d < dist[v] && clear(nodes[u], nodes[v]) {
                dist[v] = d;
                prev[v] = u;
            }
        }
    }
    if !dist[1].is_finite() {
        return None;
    }
    let mut path = vec![nodes[1]];
    let mut c = 1;
    while c != 0 {
        c = prev[c];
        path.push(nodes[c]);
    }
    path.reverse();
    Some(path)
}

/// `p`, moved just outside any zone it is in. None when that lands it in another.
fn outside(mut p: (f32, f32), zones: &[ThreatZone]) -> Option<(f32, f32)> {
    for _ in 0..4 {
        let Some(z) = zones.iter().find(|z| z.contains(p)) else { return Some(p) };
        let (dx, dy) = (p.0 - z.x, p.1 - z.y);
        let l = dx.hypot(dy);
        let u = if l > 1e-3 { (dx / l, dy / l) } else { (1.0, 0.0) };
        p = (z.x + u.0 * z.r * 1.05, z.y + u.1 * z.r * 1.05);
    }
    zones.iter().all(|z| !z.contains(p)).then_some(p)
}

struct Segment {
    from: (f32, f32),
    to: (f32, f32),
    t_start: f32,
    t_end: f32,
}

/// One of our routed units, with what every run shares about it.
struct Unit {
    item_id: u64,
    arm: Arm,
    strength: f32,
    /// Headcount-equivalents per element lost.
    per_head: f32,
    track: Track,
    /// Who can see the unit from where, at spots along its route, by when it is there.
    views: Vec<(f32, Arc<Viewshed>)>,
    segments: Vec<Segment>,
}

impl Unit {
    fn new(item: &PlanItem, sight: Option<&Sight>) -> Unit {
        let (arm, strength, per_head) = match item.kind {
            PlanKind::Squad => (Arm::Infantry, 9.0, 1.0),
            PlanKind::Vehicle => (Arm::Vehicle, 1.0, 3.0),
            PlanKind::Hab => (Arm::Infantry, 2.0, 1.0),
            PlanKind::Rally | PlanKind::Fob => (Arm::Infantry, 1.0, 1.0),
        };
        let track = Track { pts: item.route.iter().map(|w| (w.x, w.y)).collect(), ts: item.route.iter().map(|w| w.t).collect() };
        let views = match sight {
            Some(s) => {
                let spots = track.along(VIEW_STEP_M);
                let every = spots.len().div_ceil(MAX_VIEWS).max(1);
                let last = spots.len() - 1;
                spots.iter().enumerate().filter(|(i, _)| i % every == 0 || *i == last).map(|(_, (t, p))| (*t, s.from(p.0, p.1, MAX_RANGE_M))).collect()
            }
            None => Vec::new(),
        };
        let mut segments = Vec::new();
        for leg in item.route.windows(2) {
            let dist = (leg[1].x - leg[0].x).hypot(leg[1].y - leg[0].y);
            let n = ((dist / SEGMENT_STEP_M).ceil() as usize).clamp(1, MAX_SEGMENTS_PER_LEG);
            for k in 0..n {
                let (f0, f1) = (k as f32 / n as f32, (k + 1) as f32 / n as f32);
                let mix = |a: f32, b: f32, f: f32| a + (b - a) * f;
                segments.push(Segment {
                    from: (mix(leg[0].x, leg[1].x, f0), mix(leg[0].y, leg[1].y, f0)),
                    to: (mix(leg[0].x, leg[1].x, f1), mix(leg[0].y, leg[1].y, f1)),
                    t_start: mix(leg[0].t, leg[1].t, f0),
                    t_end: mix(leg[0].t, leg[1].t, f1),
                });
            }
        }
        Unit { item_id: item.id, arm, strength, per_head, track, views, segments }
    }

    /// Whether someone at `q` has a clear line to the unit at time `t`. Without sightlines nothing blocks.
    fn line(&self, t: f32, q: (f32, f32)) -> bool {
        if self.views.is_empty() {
            return true;
        }
        let i = self.views.partition_point(|v| v.0 < t);
        let i = if i == 0 {
            0
        } else if i == self.views.len() || t - self.views[i - 1].0 < self.views[i].0 - t {
            i - 1
        } else {
            i
        };
        let v = &self.views[i].1;
        (q.0 - v.at.0).hypot(q.1 - v.at.1) <= CLOSE_M || v.seen_at(q.0, q.1)
    }

    fn segment_at(&self, t: f32) -> usize {
        self.segments.partition_point(|s| s.t_end < t).min(self.segments.len().saturating_sub(1))
    }
}

/// What every run of one plan shares: our units, and where enemies can be drawn from and go.
struct Prepared {
    units: Vec<Unit>,
    t0: f32,
    t1: f32,
    grid: Arc<Grid>,
    /// The sightlines have the trees and buildings in them, so ground cover doesn't hide anyone again.
    solid: bool,
    foot_speed: f32,
    mount_delay: f32,
    inf_cells: Vec<(f32, f32)>,
    inf_cdf: Vec<f32>,
    inf_mass: f32,
    field_cell: f32,
    /// Vehicle starts with their weights, and the way from each to each destination (times from 0).
    veh_starts: Vec<f32>,
    veh_routes: Vec<Vec<Track>>,
    veh_from_field: bool,
    veh_lambda: f32,
    heavy_share: f32,
    heli_paths: Vec<Track>,
    heli_lambda: f32,
}

impl Prepared {
    fn new(plan: &Plan, world: &SimWorld, config: &SimConfig) -> Prepared {
        let solid = world.sight.as_ref().is_some_and(|s| s.solid);
        let units: Vec<Unit> = plan.items.iter().filter(|i| i.route.len() >= 2).map(|i| Unit::new(i, world.sight.as_deref())).collect();
        let t0 = units.iter().map(|u| u.track.start()).fold(f32::INFINITY, f32::min);
        let t1 = units.iter().map(|u| u.track.end()).fold(f32::NEG_INFINITY, f32::max);
        let spots: Vec<(f32, f32)> = units.iter().flat_map(|u| u.track.along(100.0)).map(|s| s.1).collect();

        // enemy infantry: the field near our routes
        let f = &world.field;
        let (mut inf_cells, mut inf_cdf, mut inf_mass) = (Vec::new(), Vec::new(), 0.0f32);
        if !spots.is_empty() {
            let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
            for s in &spots {
                (x0, y0, x1, y1) = (x0.min(s.0), y0.min(s.1), x1.max(s.0), y1.max(s.1));
            }
            for c in 0..f.w * f.h {
                let v = f.expected[c];
                if v < 1e-4 {
                    continue;
                }
                let (x, y) = (((c % f.w) as f32 + 0.5) * f.cell, ((c / f.w) as f32 + 0.5) * f.cell);
                if x < x0 - SEARCH_M || x > x1 + SEARCH_M || y < y0 - SEARCH_M || y > y1 + SEARCH_M {
                    continue;
                }
                if spots.iter().any(|s| (s.0 - x).hypot(s.1 - y) <= SEARCH_M) {
                    inf_mass += v;
                    inf_cells.push((x, y));
                    inf_cdf.push(inf_mass);
                }
            }
        }

        // where vehicles and helicopters head: spots along our routes
        let mut dests: Vec<(f32, f32)> = Vec::new();
        for u in &units {
            for k in 1..=MAX_DESTS {
                dests.push(u.track.at(u.track.start() + (u.track.end() - u.track.start()) * k as f32 / MAX_DESTS as f32));
            }
        }
        if dests.len() > MAX_DESTS {
            let every = dests.len().div_ceil(MAX_DESTS);
            dests = dests.into_iter().step_by(every).collect();
        }

        // enemy vehicles: from where the field has them, else from their spawns by the roster
        let roster: Vec<&Vehicle> = {
            let mut v: Vec<&Vehicle> = world.enemy_roster.iter().collect();
            v.sort_by(|a, b| a.raw_type.cmp(&b.raw_type));
            v
        };
        let ground_n: f32 = roster.iter().filter(|v| !is_air(&v.veh_type)).map(|v| v.count as f32).sum();
        let heavy_n: f32 = roster.iter().filter(|v| is_heavy(&v.veh_type)).map(|v| v.count as f32).sum();
        let heavy_share = if ground_n > 0.0 { heavy_n / ground_n } else { DEFAULT_HEAVY_SHARE };
        let (mut starts, mut veh_lambda, mut veh_from_field) = (Vec::<((f32, f32), f32)>::new(), 0.0, false);
        if config.include_vehicles && !dests.is_empty() {
            let vmass: f32 = f.vehicles.iter().sum();
            if vmass > 0.05 {
                let mut cells: Vec<usize> = (0..f.w * f.h).filter(|&c| f.vehicles[c] > 1e-3).collect();
                cells.sort_by(|a, b| f.vehicles[*b].total_cmp(&f.vehicles[*a]).then(a.cmp(b)));
                for c in cells {
                    let p = (((c % f.w) as f32 + 0.5) * f.cell, ((c / f.w) as f32 + 0.5) * f.cell);
                    let near = starts.iter().enumerate().map(|(i, s)| (i, (s.0 .0 - p.0).hypot(s.0 .1 - p.1))).min_by(|a, b| a.1.total_cmp(&b.1));
                    match near {
                        Some((i, d)) if d < 150.0 || starts.len() >= MAX_VEHICLE_STARTS => starts[i].1 += f.vehicles[c],
                        _ => starts.push((p, f.vehicles[c])),
                    }
                }
                (veh_lambda, veh_from_field) = (vmass.min(MAX_VEHICLES), true);
            } else if ground_n > 0.0 {
                starts = world.spawns.iter().take(MAX_VEHICLE_STARTS).map(|s| (*s, 1.0)).collect();
                veh_lambda = (ROSTER_VEHICLE_SHARE * ground_n).min(MAX_VEHICLES);
            }
        }
        // on a map with roads they drive from road to road
        let on_road = |p: (f32, f32)| if world.roads.lines.is_empty() { p } else { world.roads.nearest(p.0, p.1, f32::INFINITY).unwrap_or(p) };
        let veh_routes: Vec<Vec<Track>> = starts
            .iter()
            .map(|(s, _)| {
                dests
                    .iter()
                    .filter_map(|d| {
                        let r = Route { mode: RouteMode::Drive, pts: vec![on_road(*s), on_road(*d)], stealth: 0.0, avoid_threats: false };
                        let way = route::plan(&world.grid, &world.roads, &r, &world.cfg);
                        (way.blocked.is_empty() && way.line.len() >= 2).then(|| Track { pts: way.line, ts: way.time })
                    })
                    .collect()
            })
            .collect();

        // helicopters: from their main, point to point, round our armour and any anti-air
        let air_n: f32 = roster.iter().filter(|v| is_air(&v.veh_type)).map(|v| v.count as f32).sum();
        let mut heli_paths = Vec::new();
        let mut heli_lambda = 0.0;
        if let Some(&from) = world.spawns.first().filter(|_| config.include_helicopters && air_n > 0.0) {
            let mut zones = world.air_threats.clone();
            for u in units.iter().filter(|u| u.arm != Arm::Infantry) {
                zones.extend(u.track.along(AA_RADIUS_M).into_iter().map(|(_, p)| ThreatZone { x: p.0, y: p.1, r: AA_RADIUS_M }));
            }
            for i in plan.items.iter().filter(|i| i.kind == PlanKind::Vehicle && i.route.len() < 2) {
                zones.push(ThreatZone { x: i.x, y: i.y, r: AA_RADIUS_M });
            }
            let speed = vehicle_speed("UH");
            for d in dests.iter().filter_map(|d| outside(*d, &zones)) {
                if let Some(pts) = heli_path(from, d, &zones) {
                    let mut ts = vec![0.0];
                    for w in pts.windows(2) {
                        ts.push(ts[ts.len() - 1] + (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1) / speed);
                    }
                    heli_paths.push(Track { pts, ts });
                }
            }
            heli_lambda = (ROSTER_HELI_SHARE * air_n).min(MAX_HELIS);
        }

        Prepared {
            units,
            t0,
            t1,
            grid: world.grid.clone(),
            solid,
            foot_speed: world.cfg.foot_speed.max(0.5),
            mount_delay: world.cfg.mount_delay,
            inf_cells,
            inf_cdf,
            inf_mass,
            field_cell: f.cell,
            veh_starts: starts.iter().map(|s| s.1).collect(),
            veh_routes,
            veh_from_field,
            veh_lambda,
            heavy_share,
            heli_paths,
            heli_lambda,
        }
    }

    /// Cover multiplier on being seen at `p`.
    fn hidden(&self, arm: Arm, p: (f32, f32)) -> f32 {
        if arm == Arm::Helicopter || self.solid {
            return 1.0;
        }
        match self.grid.cover[self.grid.cell_of(p.0, p.1)] {
            COVER_FOREST => COVER_FOREST_K,
            COVER_URBAN => COVER_URBAN_K,
            _ => 1.0,
        }
    }

    /// Share of fire on a unit at `p` that lands.
    fn fight_cover(&self, arm: Arm, p: (f32, f32)) -> f32 {
        if arm != Arm::Infantry {
            return 1.0;
        }
        match self.grid.cover[self.grid.cell_of(p.0, p.1)] {
            COVER_FOREST => FIGHT_FOREST_K,
            COVER_URBAN => FIGHT_URBAN_K,
            _ => 1.0,
        }
    }

    /// The enemies of one run.
    fn sample(&self, rng: &mut Rng) -> Vec<SimEnemy> {
        let mut out = Vec::new();
        let g = &self.grid;
        let teams = if self.inf_mass > 0.0 { rng.poisson((self.inf_mass / TEAM_SIZE).min(MAX_TEAMS)) } else { 0 };
        for _ in 0..teams {
            let r = rng.uniform() * self.inf_mass;
            let i = self.inf_cdf.partition_point(|c| *c <= r).min(self.inf_cells.len() - 1);
            let half = self.field_cell * 0.5;
            let c = self.inf_cells[i];
            let p = (c.0 + (rng.uniform() * 2.0 - 1.0) * half, c.1 + (rng.uniform() * 2.0 - 1.0) * half);
            let hold = rng.uniform() < HOLD_SHARE;
            let (a, d) = (rng.uniform() * TAU, rng.uniform() * PATROL_M);
            let goal = ((p.0 + a.cos() * d).clamp(0.0, g.width_m - 1.0), (p.1 + a.sin() * d).clamp(0.0, g.height_m - 1.0));
            let walk = (goal.0 - p.0).hypot(goal.1 - p.1);
            let track = if hold || walk < 1.0 || g.speed_inf[g.cell_of(goal.0, goal.1)] <= 0.0 {
                Track::still(p, self.t0)
            } else {
                Track { pts: vec![p, goal], ts: vec![self.t0, self.t0 + walk / (self.foot_speed * 0.5)] }
            };
            out.push(SimEnemy { arm: Arm::Infantry, strength: TEAM_SIZE, track });
        }
        let total: f32 = self.veh_starts.iter().sum();
        if total > 0.0 {
            for _ in 0..rng.poisson(self.veh_lambda) {
                let r = rng.uniform() * total;
                let (mut s, mut acc) = (self.veh_starts.len() - 1, 0.0);
                for (i, w) in self.veh_starts.iter().enumerate() {
                    acc += w;
                    if r < acc {
                        s = i;
                        break;
                    }
                }
                let pick = rng.uniform();
                let heavy = rng.uniform() < self.heavy_share;
                let delay = if self.veh_from_field { rng.uniform() * 30.0 } else { self.mount_delay + rng.uniform() * VEHICLE_DELAY_S };
                let ways = &self.veh_routes[s];
                if ways.is_empty() {
                    continue;
                }
                let way = &ways[((pick * ways.len() as f32) as usize).min(ways.len() - 1)];
                out.push(SimEnemy { arm: if heavy { Arm::Armour } else { Arm::Vehicle }, strength: 1.0, track: way.shifted(self.t0 + delay) });
            }
        }
        if !self.heli_paths.is_empty() {
            for _ in 0..rng.poisson(self.heli_lambda) {
                let way = &self.heli_paths[rng.below(self.heli_paths.len())];
                let delay = rng.uniform() * HELI_DELAY_S;
                out.push(SimEnemy { arm: Arm::Helicopter, strength: 1.0, track: way.shifted(self.t0 + delay) });
            }
        }
        out
    }
}

/// What happened in one run.
struct RunOutcome {
    detected: bool,
    losses: f32,
    arrived: bool,
    unit_detected: Vec<bool>,
    unit_arrived: Vec<bool>,
    seg_seen: Vec<Vec<bool>>,
}

fn run_one(prep: &Prepared, config: &SimConfig, run: u32) -> RunOutcome {
    let mut rng = Rng::for_run(config.seed, run);
    let mut enemies = prep.sample(&mut rng);
    let (nu, ne) = (prep.units.len(), enemies.len());
    let mut out = RunOutcome {
        detected: false,
        losses: 0.0,
        arrived: false,
        unit_detected: vec![false; nu],
        unit_arrived: vec![false; nu],
        seg_seen: prep.units.iter().map(|u| vec![false; u.segments.len()]).collect(),
    };
    if nu == 0 {
        return out;
    }
    let mut strength: Vec<f32> = prep.units.iter().map(|u| u.strength).collect();
    let mut stopped = vec![false; nu];
    let mut alive = vec![true; ne];
    // the step at which each enemy saw each unit, and each unit each enemy; -1 not yet
    let mut they_saw = vec![-1i32; nu * ne];
    let mut we_saw = vec![-1i32; nu * ne];
    let span = (prep.t1 - prep.t0).max(0.0);
    let steps = ((span / STEP_S).ceil() as usize).clamp(1, MAX_STEPS);
    let dt = (span / steps as f32).max(1e-3);
    for s in 0..=steps {
        // land exactly on t1 at the last step so f32 rounding cannot leave t < track end
        let t = if s == steps && span > 0.0 { prep.t1 } else { prep.t0 + s as f32 * dt };
        let step = s as i32;
        for (ui, u) in prep.units.iter().enumerate() {
            if stopped[ui] || out.unit_arrived[ui] || t < u.track.start() {
                continue;
            }
            let p = u.track.at(t);
            let hidden = prep.hidden(u.arm, p);
            let mut contact: Option<usize> = None;
            for (ei, e) in enemies.iter().enumerate() {
                if !alive[ei] || t < e.track.start() {
                    continue;
                }
                let q = e.track.at(t);
                let d = (q.0 - p.0).hypot(q.1 - p.1);
                if d > MAX_RANGE_M {
                    continue;
                }
                // a helicopter is above whatever is in the way
                let line = e.arm == Arm::Helicopter || u.line(t, q);
                let them = detect_rate(e.arm, u.arm, strength[ui], hidden, line, d);
                let us = detect_rate(u.arm, e.arm, e.strength, prep.hidden(e.arm, q), line, d);
                // both drawn every time, so the stream stays in step until the runs part ways
                let (a, b) = (rng.uniform(), rng.uniform());
                let k = ui * ne + ei;
                if we_saw[k] < 0 && b < 1.0 - (-us * dt).exp() {
                    we_saw[k] = step;
                }
                if they_saw[k] < 0 && a < 1.0 - (-them * dt).exp() {
                    they_saw[k] = step;
                    out.detected = true;
                    out.unit_detected[ui] = true;
                    let seg = u.segment_at(t);
                    if let Some(v) = out.seg_seen[ui].get_mut(seg) {
                        *v = true;
                    }
                    contact.get_or_insert(ei);
                }
            }
            if let Some(ei) = contact {
                match config.engage_mode {
                    EngageMode::StopAtContact => stopped[ui] = true,
                    EngageMode::ResolveFight => {
                        let k = ui * ne + ei;
                        let first = match we_saw[k] {
                            w if w >= 0 && w < step => FirstSight::Friendly,
                            w if w == step => FirstSight::Neither,
                            _ => FirstSight::Enemy,
                        };
                        let near: Vec<usize> = (0..ne)
                            .filter(|&j| {
                                alive[j] && t >= enemies[j].track.start() && (j == ei || {
                                    let q = enemies[j].track.at(t);
                                    (q.0 - p.0).hypot(q.1 - p.1) <= ENGAGE_M
                                })
                            })
                            .collect();
                        let sides: Vec<FightSide> = near
                            .iter()
                            .map(|&j| {
                                let e = &enemies[j];
                                FightSide { arm: e.arm, strength: e.strength, cover: prep.fight_cover(e.arm, e.track.at(t)) }
                            })
                            .collect();
                        let me = FightSide { arm: u.arm, strength: strength[ui], cover: prep.fight_cover(u.arm, p) };
                        let r = resolve_fight(me, &sides, first, &mut rng);
                        out.losses += (strength[ui] - r.friendly_left).max(0.0) * u.per_head;
                        strength[ui] = r.friendly_left;
                        for &j in &near {
                            if r.friendly_won {
                                alive[j] = false;
                            } else {
                                enemies[j].strength *= r.enemy_share_left;
                            }
                        }
                        if !r.friendly_won {
                            stopped[ui] = true;
                        }
                    }
                }
            }
            if !stopped[ui] && t >= u.track.end() {
                out.unit_arrived[ui] = true;
            }
        }
    }
    out.arrived = out.unit_arrived.iter().all(|a| *a);
    out
}

/// Running sums for one estimate. Added to in run order, so the sums are the same to the bit.
#[derive(Debug, Clone, Copy, Default)]
struct Tally {
    n: f64,
    sum: f64,
    sum2: f64,
}

impl Tally {
    fn add(&mut self, v: f64) {
        self.n += 1.0;
        self.sum += v;
        self.sum2 += v * v;
    }
    fn hit(&mut self, b: bool) {
        self.add(if b { 1.0 } else { 0.0 });
    }
    /// A chance, with the Wilson score interval: sound near 0 and 1 and with few runs.
    fn chance(&self) -> ConfidenceBand {
        let n = self.n;
        if n <= 0.0 {
            return ConfidenceBand::default();
        }
        let p = self.sum / n;
        let z2 = Z95 * Z95;
        let den = 1.0 + z2 / n;
        let centre = (p + z2 / (2.0 * n)) / den;
        let half = Z95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / den;
        ConfidenceBand { low: (centre - half).max(0.0) as f32, mid: p as f32, high: (centre + half).min(1.0) as f32 }
    }
    /// A mean that can't be negative, with the normal interval.
    fn mean(&self) -> ConfidenceBand {
        let n = self.n;
        if n <= 0.0 {
            return ConfidenceBand::default();
        }
        let m = self.sum / n;
        if n < 2.0 {
            return ConfidenceBand { low: m as f32, mid: m as f32, high: m as f32 };
        }
        let var = ((self.sum2 - n * m * m) / (n - 1.0)).max(0.0);
        let half = Z95 * (var / n).sqrt();
        ConfidenceBand { low: (m - half).max(0.0) as f32, mid: m as f32, high: (m + half) as f32 }
    }
}

/// Runs a plan batch by batch. Make a new one when the plan, the world or the settings change.
pub struct Simulator {
    prep: Prepared,
    config: SimConfig,
    next: u32,
    total: u32,
    detected: Tally,
    losses: Tally,
    arrived: Tally,
    unit_detected: Vec<Tally>,
    unit_arrived: Vec<Tally>,
    seg_seen: Vec<Vec<Tally>>,
}

impl Simulator {
    /// Works out what the runs share: our sightlines, and the ways enemy vehicles and helicopters can
    /// take. Can take a moment on a big map; keep it off the UI thread.
    pub fn new(plan: &Plan, world: &SimWorld, config: SimConfig) -> Simulator {
        let prep = Prepared::new(plan, world, &config);
        // with no routed unit there is nothing to run
        let total = if prep.units.is_empty() { 0 } else { config.total_runs };
        let nu = prep.units.len();
        let seg_seen = prep.units.iter().map(|u| vec![Tally::default(); u.segments.len()]).collect();
        Simulator {
            prep,
            config,
            next: 0,
            total,
            detected: Tally::default(),
            losses: Tally::default(),
            arrived: Tally::default(),
            unit_detected: vec![Tally::default(); nu],
            unit_arrived: vec![Tally::default(); nu],
            seg_seen,
        }
    }

    pub fn config(&self) -> &SimConfig {
        &self.config
    }

    pub fn is_done(&self) -> bool {
        self.next >= self.total
    }

    /// The enemies run `run` starts with: who, and where they go.
    pub fn enemies_for_run(&self, run: u32) -> Vec<SimEnemy> {
        self.prep.sample(&mut Rng::for_run(self.config.seed, run))
    }

    /// Do the next batch of runs (in parallel) and return the estimates so far.
    pub fn run_batch(&mut self) -> SimProgress {
        let end = self.next.saturating_add(self.config.batch_size.max(1)).min(self.total);
        let (prep, config) = (&self.prep, &self.config);
        let outs: Vec<RunOutcome> = (self.next..end).into_par_iter().map(|r| run_one(prep, config, r)).collect();
        for o in outs {
            self.detected.hit(o.detected);
            self.losses.add(o.losses as f64);
            self.arrived.hit(o.arrived);
            for (i, u) in o.unit_detected.iter().enumerate() {
                self.unit_detected[i].hit(*u);
            }
            for (i, u) in o.unit_arrived.iter().enumerate() {
                self.unit_arrived[i].hit(*u);
            }
            for (tallies, seen) in self.seg_seen.iter_mut().zip(&o.seg_seen) {
                for (t, s) in tallies.iter_mut().zip(seen) {
                    t.hit(*s);
                }
            }
        }
        self.next = end;
        self.progress()
    }

    pub fn progress(&self) -> SimProgress {
        let items = self
            .prep
            .units
            .iter()
            .enumerate()
            .map(|(i, u)| ItemProgress {
                item_id: u.item_id,
                detection_chance: self.unit_detected[i].chance(),
                arrival: self.unit_arrived[i].chance(),
                segments: u
                    .segments
                    .iter()
                    .zip(&self.seg_seen[i])
                    .map(|(s, t)| SegmentBand { from: s.from, to: s.to, t_start: s.t_start, t_end: s.t_end, risk: t.chance() })
                    .collect(),
            })
            .collect();
        SimProgress {
            runs_done: self.next,
            total_runs: self.total,
            detection_chance: self.detected.chance(),
            expected_losses: self.losses.mean(),
            arrival_success: self.arrived.chance(),
            items,
        }
    }
}

/// All the runs at once.
pub fn simulate(plan: &Plan, world: &SimWorld, config: SimConfig) -> SimProgress {
    let mut sim = Simulator::new(plan, world, config);
    let mut p = sim.progress();
    while !sim.is_done() {
        p = sim.run_batch();
    }
    p
}

#[cfg(test)]
mod tests {
    #[test]
    fn duplicate_raw_type_roster_slots_are_all_counted() {
        let mk = |delay: u32| -> Vehicle {
            serde_json::from_value(serde_json::json!({"type": "Heli", "rawType": "BP_Heli", "vehType": "UH", "count": 2, "delay": delay})).unwrap()
        };
        let (a, b) = (mk(0), mk(600));
        let mut w = world(open_grid(), Roads::default(), field(&[], &[]));
        w.spawns = vec![(1000.0, 1950.0)];
        w.enemy_vehicles = Arc::new(HashMap::from([(a.raw_type.clone(), a.clone())]));
        w.enemy_roster = Arc::new(vec![a.clone()]);
        let one = Prepared::new(&walk_plan(), &w, &cfg(EngageMode::StopAtContact, 50).clone()).heli_lambda;
        w.enemy_roster = Arc::new(vec![a, b]);
        let two = Prepared::new(&walk_plan(), &w, &cfg(EngageMode::StopAtContact, 50).clone()).heli_lambda;
        assert!(one > 0.0 && two > one, "both slots count: {one} vs {two}");
    }

    use super::*;
    use crate::data::VariantMeta;
    use crate::plan::{time_route, Plans};
    use crate::session::EditState;
    use crate::terrain::TerrainMap;
    use crate::viewshed::Surface;

    const FIELD_CELL: f32 = 20.0;

    fn meta() -> VariantMeta {
        VariantMeta {
            id: "mc".into(),
            map_id: "mc".into(),
            map_name: "mc".into(),
            width: 2000.0,
            height: 2000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        }
    }

    /// A field on the 2 km test map with `foot` enemies and `veh` vehicles at the given spots.
    fn field(foot: &[((f32, f32), f32)], veh: &[((f32, f32), f32)]) -> Field {
        let w = (2000.0 / FIELD_CELL) as usize;
        let cell = |p: (f32, f32)| (p.1 / FIELD_CELL) as usize * w + (p.0 / FIELD_CELL) as usize;
        let (mut expected, mut vehicles) = (vec![0f32; w * w], vec![0f32; w * w]);
        for &(p, m) in foot {
            expected[cell(p)] += m;
        }
        for &(p, m) in veh {
            vehicles[cell(p)] += m;
        }
        let total = expected.iter().sum();
        Field { w, h: w, cell: FIELD_CELL, t: 0.0, intel: expected.clone(), expected, vehicles, total }
    }

    fn world(grid: Grid, roads: Roads, field: Field) -> SimWorld {
        SimWorld {
            grid: Arc::new(grid),
            roads: Arc::new(roads),
            field: Arc::new(field),
            spawns: Vec::new(),
            enemy_vehicles: Arc::new(HashMap::new()),
            enemy_roster: Arc::new(Vec::new()),
            sight: None,
            cfg: Config::default(),
            air_threats: Vec::new(),
        }
    }

    fn open_grid() -> Grid {
        Grid::build(&meta(), None, &TerrainMap::empty(), &[], &Config::default())
    }

    /// A plan with one squad walking east along y = 1000 at 4 m/s, from x = 200 to 1800 (400 s).
    fn walk_plan() -> Plan {
        let mut plans = Plans::default();
        let id = plans.fork(&EditState::default(), 0.0, "Walk");
        let p = plans.get_mut(id).unwrap();
        let u = p.add_item(PlanKind::Squad, "SQ1", 200.0, 1000.0);
        let line = |a: (f32, f32), b: (f32, f32)| Some((b.0 - a.0).hypot(b.1 - a.1));
        p.set_route(u, time_route(0.0, 4.0, &[(200.0, 1000.0), (1000.0, 1000.0), (1800.0, 1000.0)], line).unwrap());
        p.clone()
    }

    /// Four enemies 150 m north of the middle of the walk: on average one fire team.
    fn team_north() -> Field {
        field(&[((1000.0, 850.0), 4.0)], &[])
    }

    fn cfg(mode: EngageMode, runs: u32) -> SimConfig {
        SimConfig { seed: 7, total_runs: runs, batch_size: 50, engage_mode: mode, include_vehicles: true, include_helicopters: true }
    }

    fn bits(p: &SimProgress) -> Vec<u32> {
        let mut v = vec![p.runs_done, p.total_runs];
        let mut band = |b: &ConfidenceBand| v.extend([b.low.to_bits(), b.mid.to_bits(), b.high.to_bits()]);
        band(&p.detection_chance);
        band(&p.expected_losses);
        band(&p.arrival_success);
        for i in &p.items {
            band(&i.detection_chance);
            band(&i.arrival);
            for s in &i.segments {
                band(&s.risk);
            }
        }
        v
    }

    #[test]
    fn final_step_lands_on_t1_when_the_span_rounds_down() {
        let w = world(open_grid(), Roads::default(), field(&[], &[]));
        let mut prep = Prepared::new(&walk_plan(), &w, &cfg(EngageMode::StopAtContact, 1));
        let t1 = 13.560_000_4f32;
        prep.t0 = 0.0;
        prep.t1 = t1;
        let track = &mut prep.units[0].track;
        track.pts = vec![(200.0, 1000.0), (250.0, 1000.0)];
        track.ts = vec![0.0, t1];
        // the stepped time falls short of t1 without the clamp
        let span = prep.t1 - prep.t0;
        let steps = ((span / STEP_S).ceil() as usize).clamp(1, MAX_STEPS);
        let dt = (span / steps as f32).max(1e-3);
        assert!(prep.t0 + steps as f32 * dt < t1, "precondition: un-clamped final step falls short of t1");
        let out = run_one(&prep, &cfg(EngageMode::StopAtContact, 1), 0);
        assert!(out.arrived, "unit must arrive on the final step");
        assert_eq!(out.unit_arrived, vec![true; prep.units.len()]);
    }

    #[test]
    fn the_same_seed_gives_the_same_numbers_to_the_bit() {
        let w = world(open_grid(), Roads::default(), team_north());
        let plan = walk_plan();
        let a = simulate(&plan, &w, cfg(EngageMode::ResolveFight, 300));
        let b = simulate(&plan, &w, cfg(EngageMode::ResolveFight, 300));
        assert_eq!(bits(&a), bits(&b));
        assert!(a.detection_chance.mid > 0.0 && a.expected_losses.mid > 0.0, "{a:?}");
        // however the runs are split into batches
        let c = simulate(&plan, &w, SimConfig { batch_size: 7, ..cfg(EngageMode::ResolveFight, 300) });
        assert_eq!(bits(&a), bits(&c));
        // and another seed draws other enemies
        let d = simulate(&plan, &w, SimConfig { seed: 8, ..cfg(EngageMode::ResolveFight, 300) });
        assert_ne!(bits(&a), bits(&d));
    }

    #[test]
    fn the_band_narrows_as_runs_come_in() {
        let w = world(open_grid(), Roads::default(), team_north());
        let mut sim = Simulator::new(&walk_plan(), &w, cfg(EngageMode::ResolveFight, 800));
        let mut seen: Vec<SimProgress> = Vec::new();
        while !sim.is_done() {
            let p = sim.run_batch();
            if [50, 100, 200, 400, 800].contains(&p.runs_done) {
                seen.push(p);
            }
        }
        assert_eq!(seen.len(), 5);
        let p = &seen[4];
        assert!(p.detection_chance.mid > 0.2 && p.detection_chance.mid < 0.8, "a middling chance, so the test means something: {p:?}");
        for w in seen.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            assert!(b.detection_chance.width() < a.detection_chance.width(), "detection {} -> {}", a.detection_chance.width(), b.detection_chance.width());
            assert!(b.arrival_success.width() < a.arrival_success.width(), "arrival {} -> {}", a.arrival_success.width(), b.arrival_success.width());
            assert!(b.expected_losses.width() < a.expected_losses.width(), "losses {} -> {}", a.expected_losses.width(), b.expected_losses.width());
        }
        // each estimate sits inside its band
        for b in [p.detection_chance, p.expected_losses, p.arrival_success] {
            assert!(b.low <= b.mid && b.mid <= b.high, "{b:?}");
        }
        // with four times the runs the band is about half as wide (1 / sqrt 4)
        let k = seen[4].detection_chance.width() / seen[2].detection_chance.width();
        assert!((0.4..0.6).contains(&k), "{k}");
    }

    #[test]
    fn stopping_at_contact_and_fighting_part_ways_only_after_contact() {
        let w = world(open_grid(), Roads::default(), team_north());
        let plan = walk_plan();
        let stop = simulate(&plan, &w, cfg(EngageMode::StopAtContact, 400));
        let fight = simulate(&plan, &w, cfg(EngageMode::ResolveFight, 400));
        // up to the first contact both runs are the same
        assert_eq!(stop.detection_chance, fight.detection_chance);
        assert!(stop.detection_chance.mid > 0.2);
        // stopping plays no fight out, so nobody is lost, and a seen unit never gets there
        assert_eq!(stop.expected_losses.mid, 0.0);
        assert!((stop.arrival_success.mid - (1.0 - stop.detection_chance.mid)).abs() < 1e-6, "{stop:?}");
        // a squad of nine mostly beats a fire team of four and goes on, at some cost
        assert!(fight.expected_losses.mid > 0.0);
        assert!(fight.arrival_success.mid > stop.arrival_success.mid + 0.1, "fight {:?} stop {:?}", fight.arrival_success, stop.arrival_success);
        // so later segments are seen more often when fights are fought: the squad is still there to be seen
        let (s, f) = (&stop.items[0].segments, &fight.items[0].segments);
        assert!(f.iter().zip(s).all(|(f, s)| f.risk.mid >= s.risk.mid));
    }

    #[test]
    fn a_fight_follows_the_square_law() {
        let inf = |n: f32| FightSide { arm: Arm::Infantry, strength: n, cover: 1.0 };
        // nine against four in the open: they break at two, and 81 - 0.75 * 16 = 69 is left of our 81
        let r = exchange(inf(9.0), &[inf(4.0)], FirstSight::Neither, (1.0, 1.0));
        assert!(r.friendly_won && (r.friendly_left - 69f32.sqrt()).abs() < 1e-4, "{r:?}");
        // four against nine: we break at two, they are left with sqrt(81 - 0.75 * 16)
        let r = exchange(inf(4.0), &[inf(9.0)], FirstSight::Neither, (1.0, 1.0));
        assert!(!r.friendly_won && r.friendly_left == 2.0 && (r.enemy_share_left - 69f32.sqrt() / 9.0).abs() < 1e-4, "{r:?}");
        // even numbers: whoever saw first, or sits in cover, wins
        let even = |me: FightSide, first| exchange(me, &[inf(6.0)], first, (1.0, 1.0)).friendly_won;
        assert!(even(inf(6.0), FirstSight::Friendly) && !even(inf(6.0), FirstSight::Enemy));
        assert!(even(FightSide { cover: FIGHT_FOREST_K, ..inf(6.0) }, FirstSight::Neither));
        // a tank sees off a fire team; a full squad beats a light vehicle but not a tank
        let tank = FightSide { arm: Arm::Armour, strength: 1.0, cover: 1.0 };
        assert!(exchange(tank, &[inf(4.0)], FirstSight::Neither, (1.0, 1.0)).friendly_won);
        assert!(!exchange(inf(9.0), &[FightSide { arm: Arm::Armour, ..tank }], FirstSight::Neither, (1.0, 1.0)).friendly_won);
        assert!(exchange(inf(9.0), &[FightSide { arm: Arm::Vehicle, ..tank }], FirstSight::Neither, (1.0, 1.0)).friendly_won);
    }

    /// A road from the north-west running east, then south-east, then east again, 200 m north of the
    /// walk at its eastern end; the vehicles are seen at its western end.
    fn road_world() -> (SimWorld, Roads) {
        let roads = Roads { lines: vec![vec![(100.0, 300.0), (900.0, 300.0), (1400.0, 800.0), (1900.0, 800.0)]], ..Default::default() };
        let cfg = route::grid_config(&Config::default());
        let mut g = Grid::build(&meta(), None, &TerrainMap::empty(), &[], &cfg);
        g.apply_roads(&roads, &Config::default());
        (world(g, roads.clone(), field(&[], &[((300.0, 300.0), 2.0)])), roads)
    }

    #[test]
    fn vehicles_keep_to_the_roads() {
        let (w, roads) = road_world();
        let sim = Simulator::new(&walk_plan(), &w, cfg(EngageMode::StopAtContact, 50));
        let mut n = 0;
        for run in 0..20 {
            for e in sim.enemies_for_run(run).iter().filter(|e| e.arm != Arm::Infantry) {
                n += 1;
                assert!(matches!(e.arm, Arm::Vehicle | Arm::Armour), "{e:?}");
                assert!(e.track.pts.iter().all(|p| roads.nearest(p.0, p.1, 2.0).is_some()), "off the road: {:?}", e.track.pts);
                let mid = e.track.at((e.track.start() + e.track.end()) * 0.5);
                assert!(roads.nearest(mid.0, mid.1, 6.0).is_some(), "half way at {mid:?}");
                // set off from where they were seen, and the way is timed
                assert!((e.track.pts[0].0 - 310.0).abs() < 30.0 && (e.track.pts[0].1 - 300.0).abs() < 1.0, "{:?}", e.track.pts[0]);
                assert!(e.track.ts.windows(2).all(|t| t[1] >= t[0]) && e.track.end() > e.track.start());
            }
        }
        assert!(n >= 20, "two vehicles a run on average, {n} in 20 runs");
        // none when vehicles are left out
        let none = Simulator::new(&walk_plan(), &w, SimConfig { include_vehicles: false, ..cfg(EngageMode::StopAtContact, 50) });
        assert!((0..20).all(|r| none.enemies_for_run(r).is_empty()));
    }

    #[test]
    fn helicopters_fly_straight_legs_round_threat_zones() {
        // the way east is blocked by a zone in the middle
        let zone = ThreatZone { x: 500.0, y: 0.0, r: 200.0 };
        assert_eq!(heli_path((0.0, 0.0), (1000.0, 0.0), &[]), Some(vec![(0.0, 0.0), (1000.0, 0.0)]));
        let p = heli_path((0.0, 0.0), (1000.0, 0.0), &[zone]).unwrap();
        assert_eq!((p[0], p[p.len() - 1]), ((0.0, 0.0), (1000.0, 0.0)));
        assert!(p.len() >= 3 && p.windows(2).all(|w| seg_dist((zone.x, zone.y), w[0], w[1]) >= zone.r), "{p:?}");
        // and not far round: the tangent path is 2 sqrt(500² - 200²) + an arc, about 1124 m
        let len: f32 = p.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
        assert!(len < 1170.0, "{len}");
        // a ring of zones closes the way in; a zone on the landing spot is flown into
        let ring: Vec<ThreatZone> = (0..16).map(|i| { let a = i as f32 / 16.0 * TAU; ThreatZone { x: 1000.0 + 300.0 * a.cos(), y: 300.0 * a.sin(), r: 80.0 } }).collect();
        assert_eq!(heli_path((0.0, 0.0), (1000.0, 0.0), &ring), None);
        assert_eq!(heli_path((0.0, 0.0), (1000.0, 0.0), &[ThreatZone { x: 1000.0, y: 0.0, r: 50.0 }]).map(|p| p.len()), Some(2));

        // in the runs: from their main to our route, never into the anti-air
        let mut w = world(open_grid(), Roads::default(), field(&[], &[]));
        w.spawns = vec![(1000.0, 1950.0)];
        let uh: Vehicle = serde_json::from_value(serde_json::json!({"type": "Heli", "rawType": "BP_Heli", "vehType": "UH", "count": 4})).unwrap();
        w.enemy_roster = Arc::new(vec![uh.clone()]);
        w.enemy_vehicles = Arc::new(HashMap::from([(uh.raw_type.clone(), uh)]));
        w.air_threats = vec![ThreatZone { x: 1000.0, y: 1500.0, r: 250.0 }, ThreatZone { x: 1400.0, y: 1350.0, r: 150.0 }];
        let sim = Simulator::new(&walk_plan(), &w, cfg(EngageMode::StopAtContact, 50));
        let mut n = 0;
        for run in 0..30 {
            for e in sim.enemies_for_run(run) {
                assert_eq!(e.arm, Arm::Helicopter);
                n += 1;
                let pts = &e.track.pts;
                assert_eq!(pts[0], (1000.0, 1950.0));
                assert!((pts[pts.len() - 1].1 - 1000.0).abs() < 1.0, "lands on the route: {pts:?}");
                for z in &w.air_threats {
                    assert!(pts.windows(2).all(|s| seg_dist((z.x, z.y), s[0], s[1]) >= z.r), "into {z:?}: {pts:?}");
                }
                // at helicopter speed, leg by leg
                for (i, s) in pts.windows(2).enumerate() {
                    let d = (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1);
                    assert!((e.track.ts[i + 1] - e.track.ts[i] - d / vehicle_speed("UH")).abs() < 1e-3);
                }
            }
        }
        assert!(n >= 10, "one a run on average, {n} in 30 runs");
        // our own armour on the route is kept away from too
        let mut plan = walk_plan();
        let v = plan.add_item(PlanKind::Vehicle, "BTR", 1000.0, 1100.0);
        let line = |a: (f32, f32), b: (f32, f32)| Some((b.0 - a.0).hypot(b.1 - a.1));
        plan.set_route(v, time_route(0.0, 10.0, &[(1000.0, 1100.0), (1000.0, 1300.0)], line).unwrap());
        let sim = Simulator::new(&plan, &w, cfg(EngageMode::StopAtContact, 50));
        for e in (0..30).flat_map(|r| sim.enemies_for_run(r)) {
            let end = e.track.pts[e.track.pts.len() - 1];
            assert!((end.0 - 1000.0).hypot(end.1 - 1100.0) >= AA_RADIUS_M, "{end:?}");
        }
        assert!(Simulator::new(&walk_plan(), &w, SimConfig { include_helicopters: false, ..cfg(EngageMode::StopAtContact, 50) }).enemies_for_run(0).is_empty());
    }

    #[test]
    fn a_wall_in_the_way_hides_the_route() {
        let plan = walk_plan();
        let open = Surface::new(2000.0, 2000.0, None, 2.0);
        let mut walled = open.clone();
        // 12 m high, all along the north side of the walk, 54 m off it; the enemies are beyond
        for x in (0..2000).step_by(200).map(|x| x as f32) {
            walled.raise_footprint([(x, 940.0), (x + 200.0, 940.0), (x + 200.0, 946.0), (x, 946.0)], 12.0, false);
        }
        let chance = |s: Surface| {
            let mut w = world(open_grid(), Roads::default(), team_north());
            w.sight = Some(Arc::new(Sight::new(Arc::new(s), true)));
            simulate(&plan, &w, cfg(EngageMode::StopAtContact, 300)).detection_chance
        };
        let (seen, hidden) = (chance(open), chance(walled));
        assert!(seen.mid > 0.3, "{seen:?}");
        assert!(hidden.high < seen.low && hidden.mid < 0.5 * seen.mid, "behind the wall {hidden:?}, in the open {seen:?}");
    }

    #[test]
    fn cover_on_the_route_lowers_the_chance_of_being_seen() {
        let plan = walk_plan();
        let mut forest = open_grid();
        for c in 0..forest.w * forest.h {
            if (forest.center(c).1 - 1000.0).abs() < 100.0 {
                forest.cover[c] = COVER_FOREST;
            }
        }
        // a team 500 m off, so that being seen isn't near certain either way
        let far = || field(&[((1000.0, 500.0), 4.0)], &[]);
        let chance = |g: Grid| simulate(&plan, &world(g, Roads::default(), far()), cfg(EngageMode::StopAtContact, 400)).detection_chance;
        let (open, trees) = (chance(open_grid()), chance(forest));
        assert!(trees.mid < open.mid && trees.high < open.high, "in the trees {trees:?}, in the open {open:?}");
        // the same checked straight: a fire team at 150 m in the open sees a squad about twice as fast
        let rate = |hidden| detect_rate(Arm::Infantry, Arm::Infantry, 9.0, hidden, true, 150.0);
        assert!((rate(1.0) / rate(COVER_FOREST_K) - 1.0 / COVER_FOREST_K).abs() < 1e-4);
        assert_eq!(detect_rate(Arm::Infantry, Arm::Infantry, 9.0, 1.0, false, 150.0), 0.0, "no line and too far to hear");
        assert!(detect_rate(Arm::Infantry, Arm::Helicopter, 1.0, 1.0, false, 500.0) > 0.0, "rotors are heard");
    }

    #[test]
    fn a_plan_without_routes_runs_nothing() {
        let mut plans = Plans::default();
        let id = plans.fork(&EditState::default(), 0.0, "");
        plans.get_mut(id).unwrap().add_item(PlanKind::Squad, "SQ1", 500.0, 500.0);
        let p = simulate(plans.get(id).unwrap(), &world(open_grid(), Roads::default(), team_north()), cfg(EngageMode::ResolveFight, 100));
        assert!(p.done() && p.runs_done == 0 && p.items.is_empty());
        assert_eq!(p.detection_chance, ConfidenceBand::default());
    }

    #[test]
    fn a_world_from_the_model_has_their_main_and_spawns() {
        use crate::field::tests_support::test_input;
        use crate::session::Mark;
        let base = test_input(vec![]);
        let mut plan = walk_plan();
        plan.snapshot.marks.push(Mark::new(1, MarkKind::Rally, 1500.0, 500.0, 0.0));
        plan.snapshot.marks.push(Mark { end: Some(0.0), ..Mark::new(2, MarkKind::Hab, 1500.0, 1500.0, 0.0) });
        let w = SimWorld::from_model(&plan, &base, Arc::new(Roads::default()));
        assert_eq!(w.spawns, vec![(1900.0, 1000.0), (1500.0, 500.0)]);
        assert!(w.field.total > 0.0);
        // walking up to their main is seen
        let p = simulate(&plan, &w, cfg(EngageMode::StopAtContact, 100));
        assert!(p.detection_chance.mid > 0.5, "{p:?}");
    }

    #[test]
    fn the_stream_is_seeded() {
        let draw = |seed| { let mut r = Rng::new(seed); (0..8).map(|_| r.next_u64()).collect::<Vec<_>>() };
        assert_eq!(draw(3), draw(3));
        assert_ne!(draw(3), draw(4));
        let mut r = Rng::new(11);
        let n = 20000;
        let (mut sum, mut pois) = (0.0f64, 0u64);
        for _ in 0..n {
            let u = r.uniform();
            assert!((0.0..1.0).contains(&u));
            sum += u as f64;
            pois += r.poisson(3.0) as u64;
        }
        assert!((sum / n as f64 - 0.5).abs() < 0.01 && (pois as f64 / n as f64 - 3.0).abs() < 0.05);
        assert_ne!(Rng::for_run(1, 0).next_u64(), Rng::for_run(1, 1).next_u64());
    }
}
