//! Where the enemy's FOB most likely is, learned from every FOB logged in past matches (#62).
//!
//! People put FOBs in the same places, whichever team they are on. So every FOB in a saved match is
//! a sample: the enemy's, and ours too, because the side we played last time is the side the enemy
//! plays next time. A sample keeps what the match looked like when it was marked: which side built
//! it, that side's faction and main, and the flags it was attacking or defending.
//!
//! **Before any contact** (`Model::prior`) the chance of a FOB on a cell blends two things:
//!   * past FOBs on this map, each a soft spot around where it stood, counting more the better its
//!     match fits this one (same main, same objective, same faction);
//!   * how far from the objective, and on which side of it, FOBs go in general. This is learned from
//!     every map, so it also works where nothing was logged yet.
//!
//! The more past FOBs fit the situation, the less the general habit counts.
//!
//! **During the match** (`Model::locate`) Bayes' rule turns that into where the FOB is now:
//!   * enemies come from somewhere: a contact with a heading points back at its origin, one without
//!     says the origin isn't far. Known spawns and "somewhere else" compete to explain each contact;
//!   * an emplacement or HAB must stand within `FOB_RADIUS` of a radio;
//!   * nothing in water, protection or no-deploy zones, within the FOB spacing of a known enemy FOB,
//!     or where they couldn't have driven yet; little on ground we just cleared.
//!
//! How sharp the spots are and how much faction, objective and habit count is not fixed: `Model::fit`
//! picks what best predicts each past match from the others, and measures how often that works.

use crate::data::Layer;
use crate::emplacement::{buildable, fob_coupling, FOB_EMPLACEMENT_RADIUS, FOB_RADIUS};
use crate::flags::{flag_events, flags_at, situation, Target};
use crate::grid::point_in_poly;
use crate::rules::{Attribution, Factor, Source};
use crate::session::{EditState, FlagEvent, FlagState, FriendlyKind, Mark, MarkKind};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::f32::consts::{PI, TAU};

/// A reported spot is a circle of this radius (m).
pub const SPOT_R: f32 = 75.0;
/// A past FOB counts as "at" a spot within this distance (m), and a prediction as right.
pub const HIT_R: f32 = 100.0;
/// Fewest past FOBs on the map before the settings are fitted and the accuracy is reported.
pub const MIN_FIT: usize = 8;
/// Contacts older than this say nothing about the FOB in use now (s).
const CONTACT_AGE: f32 = 1200.0;

/// The parts of a saved match the model learns from. Reads both a saved session and a record of the
/// homeserver's `/api/v2/history/fobs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PastMatch {
    pub id: String,
    pub layer: String,
    pub my_team: u8,
    #[serde(default)]
    pub team1: Pick,
    #[serde(default)]
    pub team2: Pick,
    #[serde(default)]
    pub marks: Vec<Mark>,
    #[serde(default)]
    pub flag_events: Vec<FlagEvent>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Pick {
    #[serde(default)]
    pub unit: Option<String>,
}

/// What one side was doing: what the model matches past FOBs on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    /// The side building the FOB (1 or 2), its faction and its main.
    pub team: u8,
    pub faction: Option<String>,
    pub main: Option<(f32, f32)>,
    /// The flags that side attacks or defends; weights sum to 1. Empty when unknown.
    pub targets: Vec<Target>,
    /// Match time (s) when this FOB/HAB was placed or when the live match is being evaluated.
    pub t: f32,
    /// Seconds elapsed since the last flag state change up to `t`, if any flag event occurred by `t`.
    pub phase_t: Option<f32>,
}

impl Context {
    /// The situation of `team` at time `t`, from the flags as `my_team` marked them.
    pub fn at(layer: &Layer, state: &EditState, my_team: u8, team: u8, faction: Option<String>, t: f32) -> Context {
        let evs = flag_events(layer, state);
        let phase_t = evs.iter().rev().find(|e| e.t <= t).map(|e| (t - e.t).max(0.0));
        let mut flags = flags_at(layer, state, t);
        // no flag marked well into the match: whoever logged it skipped the flags
        let known = !flags.is_empty() || t < 600.0;
        if team == my_team {
            for s in flags.values_mut() {
                *s = match *s {
                    FlagState::Ours => FlagState::Theirs,
                    FlagState::Theirs => FlagState::Ours,
                    s => s,
                };
            }
        }
        let mut targets = if known { situation(layer, &flags, if team == 1 { 2 } else { 1 }, 1.0, 0.4).targets } else { Vec::new() };
        targets.retain(|t| t.w > 0.0);
        let sum: f32 = targets.iter().map(|t| t.w).sum();
        targets.iter_mut().for_each(|t| t.w /= sum);
        Context { team, faction, main: layer.main_of(team).map(|m| (m.x, m.y)), targets, t: t.max(0.0), phase_t }
    }
}

/// One FOB from a past match.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub match_id: String,
    /// Map variant: positions only compare within one.
    pub variant: String,
    pub x: f32,
    pub y: f32,
    /// Built by our team (else the enemy's).
    pub ours: bool,
    /// 1 for a FOB mark, less for a HAB whose radio wasn't marked.
    pub strength: f32,
    pub ctx: Context,
}

/// The FOBs of a past match. `faction` turns a unit id into its faction.
pub fn samples_of(m: &PastMatch, layer: &Layer, faction: impl Fn(&str) -> Option<String>) -> Vec<Sample> {
    let state = EditState { marks: Vec::new(), flag_events: m.flag_events.clone(), ..Default::default() };
    let enemy = if m.my_team == 1 { 2 } else { 1 };
    let fob = |k: &Mark| match (k.kind, k.friendly) {
        (MarkKind::Fob, _) => Some((false, 1.0)),
        (MarkKind::Friendly, Some(FriendlyKind::Fob)) => Some((true, 1.0)),
        // the radio is near, though not where the HAB is
        (MarkKind::Hab, _) => Some((false, 0.5)),
        (MarkKind::Friendly, Some(FriendlyKind::Hab)) => Some((true, 0.5)),
        _ => None,
    };
    let mut found: Vec<(&Mark, bool, f32)> = m.marks.iter().filter_map(|k| fob(k).map(|(o, s)| (k, o, s))).collect();
    // radios first, so a HAB at a marked radio, or the same radio marked twice, counts once
    found.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.t.total_cmp(&b.0.t)));
    let mut out: Vec<Sample> = Vec::new();
    for (k, ours, strength) in found {
        let near = if strength < 1.0 { FOB_RADIUS } else { 60.0 };
        if out.iter().any(|s| s.ours == ours && (s.x - k.x).hypot(s.y - k.y) <= near) {
            continue;
        }
        let team = if ours { m.my_team } else { enemy };
        let unit = if team == 1 { &m.team1.unit } else { &m.team2.unit };
        let ctx = Context::at(layer, &state, m.my_team, team, unit.as_deref().and_then(&faction), k.t);
        out.push(Sample { match_id: m.id.clone(), variant: layer.variant.clone(), x: k.x, y: k.y, ours, strength, ctx });
    }
    out
}

/// How much each part of the model counts. Fitted once enough FOBs were logged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    /// Size of the soft spot around a past FOB (m).
    pub sigma: f32,
    /// Weight of a past FOB built for a different objective (1 = the objective doesn't matter).
    pub objective: f32,
    /// Weight of a past FOB of a different faction (1 = the faction doesn't matter).
    pub faction: f32,
    /// How many fitting past FOBs the general habit is worth.
    pub habit: f32,
    /// Weight of a past FOB placed at a very different match/phase time (1 = timing doesn't matter).
    pub time: f32,
}

impl Default for Params {
    fn default() -> Self {
        Params { sigma: 50.0, objective: 0.35, faction: 0.6, habit: 5.0, time: 0.15 }
    }
}

const SIGMAS: [f32; 5] = [15.0, 20.0, 30.0, 50.0, 80.0];
/// Index of the default sigma (50 m) in `SIGMAS`.
const SIGMA_DEFAULT: usize = 3;
const OBJECTIVES: [f32; 3] = [0.1, 0.35, 1.0];
const FACTIONS: [f32; 3] = [1.0, 0.6, 0.25];
const HABITS: [f32; 3] = [12.0, 5.0, 2.0];
const TIMES: [f32; 3] = [0.05, 0.15, 0.6];
/// Match-time delta scale (s) for comparing when a past FOB/HAB was placed vs now.
const TIME_SIGMA: f32 = 600.0;
/// Flag-phase time delta scale (s) for comparing how long the current flag state has been active.
const PHASE_SIGMA: f32 = 300.0;

/// How alike two objectives are, 0..1: 1 for the same flags, 0 for flags far apart.
fn alike(a: &[Target], b: &[Target]) -> f32 {
    let k = |a: &[Target], b: &[Target]| -> f32 {
        a.iter().map(|p| b.iter().map(|q| p.w * q.w * gauss((p.x - q.x).hypot(p.y - q.y), 250.0)).sum::<f32>()).sum()
    };
    if a.is_empty() || b.is_empty() {
        return 0.5;
    }
    (k(a, b) / (k(a, a) * k(b, b)).sqrt().max(1e-9)).min(1.0)
}

fn gauss(d: f32, sigma: f32) -> f32 {
    (-0.5 * (d / sigma) * (d / sigma)).exp()
}

/// How alike two contexts are in match time and flag-phase time, 0..=1.
fn time_alike(a: &Context, b: &Context) -> f32 {
    let match_sim = gauss((a.t - b.t).abs(), TIME_SIGMA);
    match (a.phase_t, b.phase_t) {
        (Some(pa), Some(pb)) => 0.65 * match_sim + 0.35 * gauss((pa - pb).abs(), PHASE_SIGMA),
        _ => match_sim,
    }
}

/// Relevance (0.08..=1.0) of a FOB at `(x, y)` to the active/contested objectives `targets`.
/// Peaks for FOBs supporting the objective within ~350 m and decays beyond that so top FOBs
/// highlight where the fight is actually happening.
fn objective_relevance(x: f32, y: f32, targets: &[Target]) -> f32 {
    if targets.is_empty() {
        return 1.0;
    }
    let tw: f32 = targets.iter().map(|t| t.w).sum::<f32>().max(1e-6);
    let r: f32 = targets
        .iter()
        .map(|t| {
            let d = (x - t.x).hypot(y - t.y);
            let rel = if d <= 350.0 { 1.0 } else { gauss(d - 350.0, 450.0) };
            t.w * rel
        })
        .sum::<f32>()
        / tw;
    0.08 + 0.92 * r.clamp(0.0, 1.0)
}

/// Chance density (per m²) of a FOB at distance `d` from a past one: mostly the same spot, some spill.
fn kernel(d: f32, sigma: f32) -> f32 {
    let g = |s: f32| gauss(d, s) / (TAU * s * s);
    0.8 * g(sigma) + 0.2 * g(3.0 * sigma)
}

/// What decides a past FOB's weight, apart from the parameters.
#[derive(Clone, Copy)]
struct Fit {
    base: f32,
    objective: f32,
    time: f32,
    /// Same faction: Some(true); different: Some(false); None when either is unknown.
    faction: Option<bool>,
}

impl Fit {
    /// Built from the same side of the map.
    fn same_side(&self) -> bool {
        self.base > 0.2
    }
    fn of(s: &Sample, ctx: &Context) -> Fit {
        // sides are told apart by their main, as some layers swap the teams' mains
        let same_side = match (s.ctx.main, ctx.main) {
            (Some(a), Some(b)) => (a.0 - b.0).hypot(a.1 - b.1) < 400.0,
            _ => s.ctx.team == ctx.team,
        };
        Fit {
            // good ground is good ground, but the other side comes from the wrong direction
            base: s.strength * if same_side { 1.0 } else { 0.15 },
            objective: alike(&s.ctx.targets, &ctx.targets),
            time: time_alike(&s.ctx, ctx),
            faction: s.ctx.faction.as_ref().zip(ctx.faction.as_ref()).map(|(a, b)| a == b),
        }
    }
    fn weight(&self, p: &Params) -> f32 {
        let f = match self.faction {
            Some(true) => 1.0,
            Some(false) => p.faction,
            None => (1.0 + p.faction) * 0.5,
        };
        self.base * f * (p.objective + (1.0 - p.objective) * self.objective) * (p.time + (1.0 - p.time) * self.time)
    }
}

/// Distance bands from the objective (m) and what share of FOBs goes in each before anything was
/// logged. These, and `SIDE_SHARE`, are guesses the logged FOBs replace.
const BANDS: [f32; 7] = [75.0, 150.0, 250.0, 400.0, 600.0, 900.0, 1400.0];
const BAND_SHARE: [f32; 8] = [0.03, 0.08, 0.17, 0.25, 0.22, 0.14, 0.07, 0.04];
/// On the side of the objective facing their main, to its flanks, beyond it.
const SIDE_SHARE: [f32; 3] = [0.5, 0.35, 0.15];
/// How many logged FOBs those guesses are worth.
const GUESS_WORTH: f32 = 8.0;

/// Where FOBs go relative to an objective, on any map.
#[derive(Debug, Clone, PartialEq)]
struct Habit {
    n: [[f32; 8]; 3],
}

fn band_side(x: f32, y: f32, t: &Target, main: Option<(f32, f32)>) -> (Option<usize>, usize) {
    let (dx, dy) = (x - t.x, y - t.y);
    let d = dx.hypot(dy);
    let band = BANDS.iter().position(|b| d < *b).unwrap_or(BANDS.len());
    let side = main.map(|m| {
        let (mx, my) = (m.0 - t.x, m.1 - t.y);
        let c = (dx * mx + dy * my) / (d * mx.hypot(my)).max(1.0);
        if c > 0.5 {
            0
        } else if c > -0.5 {
            1
        } else {
            2
        }
    });
    (side, band)
}

impl Habit {
    fn guess() -> Habit {
        let mut n = [[0.0; 8]; 3];
        for (s, row) in n.iter_mut().enumerate() {
            for (b, v) in row.iter_mut().enumerate() {
                *v = GUESS_WORTH * SIDE_SHARE[s] * BAND_SHARE[b];
            }
        }
        Habit { n }
    }
    /// Count a FOB (or take it out again with `sign` -1).
    fn add(&mut self, s: &Sample, sign: f32) {
        for t in &s.ctx.targets {
            let (side, band) = band_side(s.x, s.y, t, s.ctx.main);
            if let Some(side) = side {
                self.n[side][band] = (self.n[side][band] + sign * s.strength * t.w).max(0.0);
            }
        }
    }
    /// Chance per cell (sums to 1) over the cells of `g` marked open.
    fn spread(&self, g: &Frame, open: &[bool], ctx: &Context) -> Vec<f32> {
        let mut out = vec![0.0f32; g.w * g.h];
        for t in &ctx.targets {
            let mut cells = [[0.0f32; 8]; 3];
            let at: Vec<(usize, usize)> = (0..out.len())
                .map(|c| {
                    let (x, y) = g.at(c);
                    let (side, band) = band_side(x, y, t, ctx.main);
                    (side.unwrap_or(1), band)
                })
                .collect();
            for (c, (s, b)) in at.iter().enumerate() {
                if open[c] {
                    cells[*s][*b] += 1.0;
                }
            }
            for (c, (s, b)) in at.iter().enumerate() {
                if open[c] {
                    out[c] += t.w * self.n[*s][*b] / cells[*s][*b];
                }
            }
        }
        if ctx.targets.is_empty() {
            out.fill(1.0);
        }
        // the bands' edges mean nothing: smooth them out
        let r = (60.0 / g.cell).round().max(1.0) as usize;
        for _ in 0..2 {
            out = box_blur(&out, g.w, g.h, r);
        }
        for (v, o) in out.iter_mut().zip(open) {
            if !o {
                *v = 0.0;
            }
        }
        normalise(&mut out);
        out
    }
}

fn normalise(v: &mut [f32]) -> f32 {
    let sum: f32 = v.iter().sum();
    if sum > 0.0 {
        v.iter_mut().for_each(|x| *x /= sum);
    }
    sum
}

fn box_blur(v: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let pass = |src: &[f32], n: usize, lines: usize, at: &dyn Fn(usize, usize) -> usize| {
        let mut out = vec![0.0; src.len()];
        let mut run = vec![0.0f32; n + 1];
        for l in 0..lines {
            for i in 0..n {
                run[i + 1] = run[i] + src[at(l, i)];
            }
            for i in 0..n {
                let (a, b) = (i.saturating_sub(r), (i + r + 1).min(n));
                out[at(l, i)] = (run[b] - run[a]) / (b - a) as f32;
            }
        }
        out
    };
    let a = pass(v, w, h, &|l, i| l * w + i);
    pass(&a, h, w, &|l, i| i * w + l)
}

/// The grid a field is worked out on, covering the map.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    w: usize,
    h: usize,
    cell: f32,
}

impl Frame {
    fn new(width: f32, height: f32, cell: f32) -> Frame {
        let cell = cell.max(width.max(height) / 200.0).max(1.0);
        Frame { w: ((width / cell).ceil() as usize).max(1), h: ((height / cell).ceil() as usize).max(1), cell }
    }
    fn at(&self, c: usize) -> (f32, f32) {
        (((c % self.w) as f32 + 0.5) * self.cell, ((c / self.w) as f32 + 0.5) * self.cell)
    }
    /// Cells within `r` of (x, y).
    fn disc(self, x: f32, y: f32, r: f32) -> impl Iterator<Item = usize> {
        let lo = |v: f32| ((v - r) / self.cell).floor().max(0.0) as usize;
        let hi = |v: f32, n: usize| (((v + r) / self.cell).ceil().max(0.0) as usize).min(n);
        let (i0, i1) = (lo(x), hi(x, self.w));
        (lo(y)..hi(y, self.h)).flat_map(move |j| (i0..i1).map(move |i| j * self.w + i)).filter(move |c| {
            let (cx, cy) = self.at(*c);
            (cx - x).hypot(cy - y) <= r
        })
    }
}

/// The best circles of radius `SPOT_R`: (x, y, share), best first.
fn best_spots(g: &Frame, p: &[f32], most: usize, least: f32) -> Vec<(f32, f32, f32)> {
    let mut left = p.to_vec();
    let mut out = Vec::new();
    while out.len() < most {
        let peak = left.iter().copied().fold(0.0, f32::max);
        if peak <= 0.0 {
            break;
        }
        // the best circle's centre is a strong cell itself, or right next to one
        let best = (0..left.len())
            .filter(|c| left[*c] > 0.1 * peak)
            .map(|c| {
                let (x, y) = g.at(c);
                (c, g.disc(x, y, SPOT_R).map(|k| left[k]).sum::<f32>())
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        let Some((c, share)) = best.filter(|b| b.1 >= least) else { break };
        let (x, y) = g.at(c);
        // centre on the weight inside, finer than the grid
        let (mut sx, mut sy) = (0.0, 0.0);
        for k in g.disc(x, y, SPOT_R) {
            let q = g.at(k);
            sx += q.0 * left[k];
            sy += q.1 * left[k];
        }
        let (x, y) = (sx / share, sy / share);
        for k in g.disc(x, y, 2.0 * SPOT_R) {
            left[k] = 0.0;
        }
        out.push((x, y, share));
    }
    out
}

/// How well the model finds the FOBs of past matches, each predicted from all the others.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Accuracy {
    /// FOBs tested.
    pub n: usize,
    /// Share with the FOB within `HIT_R` of the top spot, and of one of the top three.
    pub top1: f32,
    pub top3: f32,
    /// The same top-three share from distance to the objective alone, without past positions.
    pub habit3: f32,
}

#[derive(Debug, Clone)]
pub struct Model {
    /// Past FOBs on this map.
    pub here: Vec<Sample>,
    /// Past FOBs on every map.
    pub total: usize,
    pub params: Params,
    /// Whether `params` were fitted (else the defaults).
    pub fitted: bool,
    pub accuracy: Option<Accuracy>,
    habit: Habit,
    width: f32,
    height: f32,
}

/// 1 where nothing can be built (water, no-go), on a w x h grid of cells this many metres wide.
pub type Blocked<'a> = (&'a [u8], usize, usize, f32);

/// The match as it stands, for `Model::locate`.
pub struct Live<'a> {
    pub layer: &'a Layer,
    pub t: f32,
    pub marks: &'a [Mark],
    /// Least distance between two FOB radios of one team (m).
    pub fob_spacing: f32,
    pub blocked: Option<Blocked<'a>>,
    /// Earliest time the enemy can be in each cell (`field::arrival_times`), on `blocked`'s grid.
    pub arrival: Option<&'a [f32]>,
    /// Fitted SquadCalc emplacement spots (x, y, weight) coupled within `FOB_EMPLACEMENT_RADIUS` (400 m).
    pub guns: &'a [(f32, f32, f32)],
    /// Past enemy HAB/FOB/rally spots (x, y, weight) from match history.
    pub past_spawns: &'a [(f32, f32, f32)],
}

/// A likely FOB position and what speaks for it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    /// Chance the FOB is within `SPOT_R` of here.
    pub share: f32,
    /// The same chance before this match's sightings.
    pub before: f32,
    /// Past FOBs built here from this side of the map: ours and the enemy's.
    pub past_ours: usize,
    pub past_enemy: usize,
    /// Past FOBs built here from the other side of the map.
    pub past_other: usize,
    /// Contacts this match that point back here.
    pub contacts: usize,
    /// Emplacements and HABs seen that a radio here explains.
    pub built: usize,
}

/// The probability field for one more FOB: the chance per cell, summing to 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Located {
    pub w: usize,
    pub h: usize,
    pub cell: f32,
    pub p: Vec<f32>,
    pub peak: f32,
    pub spots: Vec<Spot>,
    /// How many past FOBs from this side of the map fit the situation, by weight.
    pub evidence: f32,
    /// Contacts, emplacements and HABs of this match that were used.
    pub sightings: usize,
}

impl Located {
    pub fn at(&self, c: usize) -> (f32, f32) {
        Frame { w: self.w, h: self.h, cell: self.cell }.at(c)
    }
    /// Chance the FOB is within `r` of (x, y).
    pub fn within(&self, x: f32, y: f32, r: f32) -> f32 {
        Frame { w: self.w, h: self.h, cell: self.cell }.disc(x, y, r).map(|c| self.p[c]).sum()
    }
}

/// Where a contact came from: its position, its heading and how sharply that points, its weight.
struct Origin {
    id: u64,
    kind: &'static str,
    x: f32,
    y: f32,
    dir: Option<(f32, f32)>,
    w: f32,
}

/// Typical distance between a contact and the FOB it came from (m).
const WALK: f32 = 180.0;
/// How sharply a heading points back at the origin (von Mises concentration).
const HEADING_K: f32 = 4.0;

impl Origin {
    /// Density (per m²) of meeting them here if they came from (sx, sy).
    fn from(&self, sx: f32, sy: f32) -> f32 {
        let (dx, dy) = (self.x - sx, self.y - sy);
        let d = dx.hypot(dy);
        let r = (0.3 + d / WALK) * (-d / WALK).exp() / (TAU * WALK * WALK * 2.3);
        match self.dir {
            Some((ux, uy)) if d > 1.0 => {
                let c = (dx * ux + dy * uy) / d;
                // I0(4) = 11.30: averages to 1 over the circle. A fifth went some other way first.
                r * (0.8 * (HEADING_K * c).exp() / 11.30 + 0.2)
            }
            _ => r,
        }
    }
    /// Whether this contact points back at (x, y).
    fn points_at(&self, x: f32, y: f32) -> bool {
        let (dx, dy) = (self.x - x, self.y - y);
        let d = dx.hypot(dy);
        self.dir.is_some_and(|(ux, uy)| d > 1.0 && d < 900.0 && (dx * ux + dy * uy) / d > 0.87)
    }
}

/// Log-likelihood of a radio at (x, y) given an emplacement or HAB `m` that needs one within `r`.
/// Marks are a little off: it fades over the last metres; weapons couple out to 400 m.
fn built_term(m: &Mark, miss: f32, r: f32, x: f32, y: f32) -> f32 {
    let d = (m.x - x).hypot(m.y - y);
    let inside = if r > FOB_RADIUS {
        0.65 / (1.0 + ((d - FOB_RADIUS) / 15.0).exp()) + 0.35 / (1.0 + ((d - FOB_EMPLACEMENT_RADIUS) / 20.0).exp())
    } else {
        1.0 / (1.0 + ((d - FOB_RADIUS) / 8.0).exp())
    };
    (miss + (1.0 - miss) * inside).ln()
}

/// Log-likelihood from the fitted emplacement spots `guns` (`gmax` the greatest weight) near (x, y).
fn gun_term(guns: &[(f32, f32, f32)], gmax: f32, x: f32, y: f32) -> f32 {
    if guns.is_empty() {
        return 0.0;
    }
    let gs: f32 = guns.iter().map(|&(gx, gy, gw)| (gw / gmax) * fob_coupling((gx - x).hypot(gy - y))).fold(0.0f32, f32::max);
    if gs > 0.0 {
        (1.0 + 2.5 * gs).ln()
    } else {
        0.0
    }
}

/// Log-likelihood of a radio at (x, y) given ground we cleared (`k`) at time `now`: they may build there again later.
fn cleared_term(k: &Mark, now: f32, x: f32, y: f32) -> f32 {
    let inside = if k.poly.len() >= 3 { point_in_poly(x, y, &k.poly) } else { (k.x - x).hypot(k.y - y) <= k.r.unwrap_or(75.0) };
    if inside {
        (1.0 - 0.9 * (-(now - k.t) / 900.0).exp()).ln()
    } else {
        0.0
    }
}

/// The contacts at `t` that say something about where infantry comes from.
fn origins(marks: &[Mark], t: f32) -> Vec<Origin> {
    let on: Vec<&Mark> = marks
        .iter()
        .filter(|m| matches!(m.kind, MarkKind::Seen | MarkKind::Sound | MarkKind::Death) && m.t <= t && t - m.t <= CONTACT_AGE)
        .collect();
    on.iter()
        .map(|m| {
            // several marks of one group of enemies are one piece of evidence
            let same = on.iter().filter(|o| (o.x - m.x).hypot(o.y - m.y) < 150.0 && (o.t - m.t).abs() < 180.0).count();
            let moving = m.heading.or_else(|| m.displacement_heading()).filter(|_| m.speed != Some(0.0));
            Origin { id: m.id, kind: m.kind.label(), x: m.x, y: m.y, dir: moving.map(|h| (h.cos(), h.sin())), w: (-(t - m.t) / CONTACT_AGE).exp() / same as f32 }
        })
        .collect()
}

impl Model {
    /// Learn from past FOBs. `variant`, `width` and `height` are the map being played.
    pub fn fit(samples: Vec<Sample>, variant: &str, width: f32, height: f32) -> Model {
        let mut habit = Habit::guess();
        samples.iter().for_each(|s| habit.add(s, 1.0));
        let total = samples.len();
        let here: Vec<Sample> = samples.into_iter().filter(|s| s.variant == variant).collect();
        let mut m = Model { here, total, params: Params::default(), fitted: false, accuracy: None, habit, width, height };
        let matches: HashSet<&str> = m.here.iter().map(|s| s.match_id.as_str()).collect();
        if m.here.len() >= MIN_FIT && matches.len() >= 3 {
            m.tune();
        }
        m
    }

    /// Pick the parameters that best predict each past match from the others, then measure how often
    /// the top spots are right.
    fn tune(&mut self) {
        let g = Frame::new(self.width, self.height, 50.0);
        let open = vec![true; g.w * g.h];
        // the newest matches are enough to judge by
        let tested: Vec<usize> = (self.here.len().saturating_sub(300)..self.here.len()).collect();
        // for each held-out FOB: the habit without its match, and every other match's FOB
        struct Case {
            habit: Vec<f32>,
            habit_here: f32,
            others: Vec<(usize, Fit)>,
        }
        let cases: Vec<Case> = tested
            .iter()
            .map(|&i| {
                let s = &self.here[i];
                let mut h = self.habit.clone();
                self.here.iter().filter(|o| o.match_id == s.match_id).for_each(|o| h.add(o, -1.0));
                let habit = h.spread(&g, &open, &s.ctx);
                let c = |v: f32, n: usize| ((v / g.cell) as usize).min(n - 1);
                let habit_here = habit[c(s.y, g.h) * g.w + c(s.x, g.w)] / (g.cell * g.cell);
                let others = self.here.iter().enumerate().filter(|(_, o)| o.match_id != s.match_id).map(|(j, o)| (j, Fit::of(o, &s.ctx))).collect();
                Case { habit, habit_here, others }
            })
            .collect();

        let mut best = (f32::NEG_INFINITY, self.params);
        for (a, &sigma) in SIGMAS.iter().enumerate() {
            let near: Vec<Vec<f32>> = tested
                .iter()
                .zip(&cases)
                .map(|(&i, c)| c.others.iter().map(|(j, _)| kernel((self.here[i].x - self.here[*j].x).hypot(self.here[i].y - self.here[*j].y), sigma)).collect())
                .collect();
            for (b, &objective) in OBJECTIVES.iter().enumerate() {
                for (c, &faction) in FACTIONS.iter().enumerate() {
                    for (d, &habit) in HABITS.iter().enumerate() {
                        for (e, &time) in TIMES.iter().enumerate() {
                            let p = Params { sigma, objective, faction, habit, time };
                            let mut score = 0.0;
                            for ((case, near), &i) in cases.iter().zip(&near).zip(&tested) {
                                let (mut num, mut den) = (habit * case.habit_here, habit);
                                for ((_, f), k) in case.others.iter().zip(near) {
                                    let w = f.weight(&p);
                                    num += w * k;
                                    den += w;
                                }
                                score += self.here[i].strength * (num / den).max(1e-12).ln();
                            }
                            // a step away from the defaults has to earn it
                            let steps = a.abs_diff(SIGMA_DEFAULT).min(2) + [b, c, d, e].iter().map(|k| k.abs_diff(1)).sum::<usize>();
                            score -= 1.0 * steps as f32;
                            if score > best.0 {
                                best = (score, p);
                            }
                        }
                    }
                }
            }
        }
        self.params = best.1;
        self.fitted = true;

        let (mut n, mut top1, mut top3, mut habit3) = (0, 0, 0, 0);
        for (case, &i) in cases.iter().zip(&tested) {
            let s = &self.here[i];
            if s.strength < 1.0 {
                continue;
            }
            let hit = |spots: &[(f32, f32, f32)]| spots.iter().any(|q| (q.0 - s.x).hypot(q.1 - s.y) <= HIT_R);
            let past: Vec<(f32, f32, f32)> = case.others.iter().map(|(j, f)| (self.here[*j].x, self.here[*j].y, f.weight(&self.params))).collect();
            let spots = best_spots(&g, &self.blend(&g, &open, &case.habit, &past), 3, 0.0);
            n += 1;
            top1 += hit(&spots[..spots.len().min(1)]) as usize;
            top3 += hit(&spots) as usize;
            habit3 += hit(&best_spots(&g, &case.habit, 3, 0.0)) as usize;
        }
        if n >= MIN_FIT {
            let f = |k: usize| k as f32 / n as f32;
            self.accuracy = Some(Accuracy { n, top1: f(top1), top3: f(top3), habit3: f(habit3) });
        }
    }

    /// Past FOBs (x, y, weight) and the general habit as one chance per cell.
    fn blend(&self, g: &Frame, open: &[bool], habit: &[f32], past: &[(f32, f32, f32)]) -> Vec<f32> {
        let area = g.cell * g.cell;
        let mut p: Vec<f32> = habit.iter().map(|v| v * self.params.habit).collect();
        for &(x, y, w) in past {
            for c in g.disc(x, y, 9.0 * self.params.sigma) {
                let (cx, cy) = g.at(c);
                p[c] += w * area * kernel((cx - x).hypot(cy - y), self.params.sigma);
            }
        }
        for (v, o) in p.iter_mut().zip(open) {
            if !o {
                *v = 0.0;
            }
        }
        normalise(&mut p);
        p
    }

    /// Past FOBs on this map with how well each fits `ctx` (1 = fully).
    pub fn weighted(&self, ctx: &Context) -> Vec<(f32, f32, f32)> {
        self.here.iter().map(|s| (s.x, s.y, Fit::of(s, ctx).weight(&self.params))).collect()
    }

    /// Where the side in `ctx` puts a FOB, before anything was seen this match. `live` gives the
    /// ground rules; its marks are not used.
    pub fn prior(&self, ctx: &Context, live: &Live) -> Located {
        self.field(ctx, live, false)
    }

    /// Where the enemy FOB we haven't found is, given everything marked up to `live.t`.
    pub fn locate(&self, ctx: &Context, live: &Live) -> Located {
        self.field(ctx, live, true)
    }

    /// Why the model gives a FOB at (x, y) the chance it does (#441), on the grid `locate` uses. `prior` is the
    /// chance of the cell before this match's sightings, `posterior` after them (both from `prior` / `locate`).
    /// Each factor's `raw_score` is its change to the log-likelihood (`NEG_INFINITY` when it rules the spot
    /// out), so the sightings' scores add up to the log of how much the cell gained or lost against its
    /// neighbours before normalising. Built on request only; `locate` itself is unchanged. Largest first.
    /// `None` when the point is off the map.
    pub fn explain_fob_candidate(&self, ctx: &Context, live: &Live, x: f32, y: f32) -> Option<Attribution> {
        let g = Frame::new(self.width, self.height, 15.0);
        if !(x >= 0.0 && y >= 0.0) {
            return None;
        }
        let (i, j) = ((x / g.cell) as usize, (y / g.cell) as usize);
        if i >= g.w || j >= g.h {
            return None;
        }
        let c = j * g.w + i;
        let (x, y) = g.at(c);
        let (prior, posterior) = (self.prior(ctx, live).p[c], self.locate(ctx, live).p[c]);
        let foe = if ctx.team == 1 { 2 } else { 1 };
        let mut factors: Vec<Factor> = Vec::new();
        let mut add = |rule_id: &str, label: String, learned_weight: f32, raw_score: f32, source: Source| {
            if raw_score != 0.0 {
                factors.push(Factor { rule_id: rule_id.into(), label, learned_weight, raw_score, source });
            }
        };

        // ground nothing can be built on
        let mut zoned = false;
        for z in live.layer.protection_zones.iter().filter(|z| z.is_valid() && z.shapes.is_empty() && (x - z.x).hypot(y - z.y) <= z.r) {
            zoned = true;
            add("protection_zone", "Inside a protection zone".into(), 1.0, f32::NEG_INFINITY, Source::Exclusion { x: z.x, y: z.y, r: z.r });
        }
        if !zoned && !buildable(live.layer, foe, live.blocked, x, y) {
            add("unbuildable", "Water, no-deploy zone or no-go ground".into(), 1.0, f32::NEG_INFINITY, Source::None);
        }
        add(
            "objective_relevance",
            "Distance to the objective the side is playing for".into(),
            self.params.objective,
            objective_relevance(x, y, &ctx.targets).ln(),
            ctx.targets.iter().min_by(|a, b| (a.x - x).hypot(a.y - y).total_cmp(&(b.x - x).hypot(b.y - y))).map_or(Source::None, |t| Source::Exclusion { x: t.x, y: t.y, r: 350.0 }),
        );

        let active = |m: &&Mark| m.active_at(live.t);
        // a radio of theirs we already know: another can't stand within the FOB spacing of it
        for f in live.marks.iter().filter(active).filter(|m| m.kind == MarkKind::Fob) {
            if (f.x - x).hypot(f.y - y) <= live.fob_spacing {
                add("fob_exclusion", "Within FOB spacing of a known FOB".into(), 1.0, f32::NEG_INFINITY, Source::Exclusion { x: f.x, y: f.y, r: live.fob_spacing });
            }
        }
        // where they couldn't have been yet
        if let (Some(a), Some((_, w, h, cell))) = (live.arrival, live.blocked) {
            let (ai, aj) = (((x / cell) as usize).min(w - 1), ((y / cell) as usize).min(h - 1));
            if let Some(&at) = a.get(aj * w + ai).filter(|at| **at > live.t) {
                let origin = live.layer.main_of(ctx.team).map_or((x, y), |m| (m.x, m.y));
                add("road_access", "Enemy could not have travelled here yet".into(), 1.0, f32::NEG_INFINITY, Source::RoadOrigin { x: origin.0, y: origin.1, arrive: at.is_finite().then_some(at) });
            }
        }

        let fobs: Vec<&Mark> = live.marks.iter().filter(active).filter(|m| m.kind == MarkKind::Fob).collect();
        let near_known = |px: f32, py: f32, r: f32| fobs.iter().any(|f| (f.x - px).hypot(f.y - py) <= r);
        let known: Vec<&Mark> = live.marks.iter().filter(active).filter(|m| m.kind.is_spawn()).collect();
        let came = origins(live.marks, live.t);
        for o in &came {
            let other = 1.0 / (PI * 900.0 * 900.0) + known.iter().map(|k| o.from(k.x, k.y)).sum::<f32>();
            add(
                "contact_origin",
                format!("{} {}{}", o.kind, if o.points_at(x, y) { "heading back here" } else { "seen" }, if o.dir.is_some() { " (moving)" } else { "" }),
                o.w,
                o.w * ((o.from(x, y) + other) / other).ln(),
                Source::Mark { id: o.id, kind: o.kind, x: o.x, y: o.y },
            );
        }
        for m in live.marks.iter().filter(active) {
            let (rule, miss, r, label) = match m.kind {
                MarkKind::Weapon => ("emplacement_coupling", 0.03, FOB_EMPLACEMENT_RADIUS, "Emplacement needs a radio within 400 m"),
                MarkKind::Hab => ("hab_radio", 0.01, FOB_RADIUS, "HAB needs a radio within 150 m"),
                _ => continue,
            };
            if near_known(m.x, m.y, r) {
                continue;
            }
            add(rule, label.into(), 1.0 - miss, built_term(m, miss, r, x, y), Source::Mark { id: m.id, kind: m.kind.label(), x: m.x, y: m.y });
        }
        let guns: Vec<(f32, f32, f32)> = live.guns.iter().copied().filter(|(gx, gy, _)| !near_known(*gx, *gy, FOB_EMPLACEMENT_RADIUS)).collect();
        let gmax = guns.iter().map(|g| g.2).fold(0.0f32, f32::max).max(1e-9);
        if let Some(&(gx, gy, _)) = guns.iter().max_by(|a, b| fob_coupling((a.0 - x).hypot(a.1 - y)).total_cmp(&fob_coupling((b.0 - x).hypot(b.1 - y)))) {
            add("gun_spots", "Fitted emplacement spots nearby".into(), 1.0, gun_term(&guns, gmax, x, y), Source::Exclusion { x: gx, y: gy, r: FOB_EMPLACEMENT_RADIUS });
        }
        for k in live.marks.iter().filter(|m| m.kind == MarkKind::Cleared && m.t <= live.t) {
            add("cleared_area", "Ground we cleared".into(), 0.9, cleared_term(k, live.t, x, y), Source::Mark { id: k.id, kind: k.kind.label(), x: k.x, y: k.y });
        }
        Some(Attribution::sorted(prior, posterior, factors))
    }

    fn field(&self, ctx: &Context, live: &Live, seen: bool) -> Located {
        let g = Frame::new(self.width, self.height, 15.0);
        // `buildable` asks whether the enemy of a team can build
        let foe = if ctx.team == 1 { 2 } else { 1 };
        let mut open: Vec<bool> = (0..g.w * g.h)
            .map(|c| {
                let (x, y) = g.at(c);
                let inside = live.layer.border.len() < 3 || point_in_poly(x, y, &live.layer.border);
                inside && buildable(live.layer, foe, live.blocked, x, y)
            })
            .collect();
        if !open.contains(&true) {
            open.fill(true);
        }
        let past = self.weighted(ctx);
        let mut before = self.blend(&g, &open, &self.habit.spread(&g, &open, ctx), &past);
        if !live.past_spawns.is_empty() {
            let area = g.cell * g.cell;
            let smax = live.past_spawns.iter().map(|s| s.2).fold(0.0f32, f32::max).max(1e-9);
            for &(px, py, pw) in live.past_spawns {
                let w = (pw / smax) * self.params.habit.max(1.0) * 0.5;
                for c in g.disc(px, py, 9.0 * self.params.sigma) {
                    if open[c] {
                        let (cx, cy) = g.at(c);
                        before[c] += w * area * kernel((cx - px).hypot(cy - py), self.params.sigma);
                    }
                }
            }
        }
        if !ctx.targets.is_empty() {
            for c in 0..before.len() {
                if before[c] > 0.0 {
                    let (x, y) = g.at(c);
                    before[c] *= objective_relevance(x, y, &ctx.targets);
                }
            }
        }
        normalise(&mut before);
        let evidence = self.here.iter().zip(&past).filter(|(s, _)| Fit::of(s, ctx).same_side()).map(|(_, p)| p.2).sum();
        let mut out = Located { w: g.w, h: g.h, cell: g.cell, p: before.clone(), peak: 0.0, spots: Vec::new(), evidence, sightings: 0 };

        let active = |m: &&Mark| m.active_at(live.t);
        let fobs: Vec<&Mark> = live.marks.iter().filter(active).filter(|m| m.kind == MarkKind::Fob).collect();
        let near_known = |x: f32, y: f32, r: f32| fobs.iter().any(|f| (f.x - x).hypot(f.y - y) <= r);
        // what only a radio we haven't found explains, and how surely (emplacements within 400 m, HABs within 150 m)
        let built: Vec<(&Mark, f32, f32)> = live
            .marks
            .iter()
            .filter(active)
            .filter_map(|m| match m.kind {
                MarkKind::Weapon => Some((m, 0.03, FOB_EMPLACEMENT_RADIUS)),
                MarkKind::Hab => Some((m, 0.01, FOB_RADIUS)),
                _ => None,
            })
            .filter(|(m, _, r)| !near_known(m.x, m.y, *r))
            .collect();
        let guns: Vec<(f32, f32, f32)> = if seen {
            live.guns.iter().copied().filter(|(gx, gy, _)| !near_known(*gx, *gy, FOB_EMPLACEMENT_RADIUS)).collect()
        } else {
            Vec::new()
        };
        let gmax = guns.iter().map(|g| g.2).fold(0.0f32, f32::max).max(1e-9);
        let came = if seen { origins(live.marks, live.t) } else { Vec::new() };
        if seen {
            let known: Vec<&Mark> = live.marks.iter().filter(active).filter(|m| m.kind.is_spawn()).collect();
            let cleared: Vec<&Mark> = live.marks.iter().filter(|m| m.kind == MarkKind::Cleared && m.t <= live.t).collect();
            // each contact without the hidden FOB: from a spawn we know, or from anywhere
            let other: Vec<f32> = came.iter().map(|o| 1.0 / (PI * 900.0 * 900.0) + known.iter().map(|k| o.from(k.x, k.y)).sum::<f32>()).collect();
            let mut logp = vec![f32::NEG_INFINITY; out.p.len()];
            for c in 0..out.p.len() {
                if before[c] <= 0.0 {
                    continue;
                }
                let (x, y) = g.at(c);
                if near_known(x, y, live.fob_spacing) {
                    continue;
                }
                let mut l = before[c].ln();
                if let (Some(a), Some((_, w, h, cell))) = (live.arrival, live.blocked) {
                    let (i, j) = (((x / cell) as usize).min(w - 1), ((y / cell) as usize).min(h - 1));
                    if a.get(j * w + i).is_some_and(|a| *a > live.t) {
                        continue;
                    }
                }
                for (o, other) in came.iter().zip(&other) {
                    l += o.w * ((o.from(x, y) + other) / other).ln();
                }
                for (m, miss, r) in &built {
                    l += built_term(m, *miss, *r, x, y);
                }
                l += gun_term(&guns, gmax, x, y);
                for k in &cleared {
                    l += cleared_term(k, live.t, x, y);
                }
                logp[c] = l;
            }
            let top = logp.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            out.p = logp.iter().map(|l| if l.is_finite() { (l - top).exp() } else { 0.0 }).collect();
            normalise(&mut out.p);
            out.sightings = came.len() + built.len();
        }
        out.peak = out.p.iter().copied().fold(0.0, f32::max);
        out.spots = best_spots(&g, &out.p, 5, 0.04)
            .into_iter()
            .map(|(x, y, share)| {
                let here: Vec<(bool, bool)> =
                    self.here.iter().filter(|s| (s.x - x).hypot(s.y - y) <= HIT_R).map(|s| (Fit::of(s, ctx).same_side(), s.ours)).collect();
                let count = |k: (bool, bool)| here.iter().filter(|h| **h == k).count();
                Spot {
                    x,
                    y,
                    share,
                    before: g.disc(x, y, SPOT_R).map(|c| before[c]).sum(),
                    past_ours: count((true, true)),
                    past_enemy: count((true, false)),
                    past_other: here.iter().filter(|h| !h.0).count(),
                    contacts: came.iter().filter(|o| o.points_at(x, y)).count(),
                    built: if seen { built.iter().filter(|(m, _, r)| (m.x - x).hypot(m.y - y) <= *r).count() } else { 0 },
                }
            })
            .collect();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mains west (team 1) and east (team 2), flags A, B, C between them.
    fn layer() -> Layer {
        let slot = |id: &str, team: Option<u8>, order: i32, x: f32| {
            serde_json::json!({"id": id, "name": id, "team": team, "order": order, "x": x, "y": 1500.0,
                "points": if team.is_some() { serde_json::json!([]) } else { serde_json::json!([{"name": id, "x": x, "y": 1500.0}]) }})
        };
        serde_json::from_value(serde_json::json!({
            "rawName": "T", "name": "T", "gamemode": "AAS", "variant": "t",
            "slots": [slot("M1", Some(1), 0, 200.0), slot("A", None, 1, 1000.0), slot("B", None, 2, 1500.0), slot("C", None, 3, 2000.0), slot("M2", Some(2), 4, 2800.0)],
            "lanes": [{"name": "L", "slots": ["M1", "A", "B", "C", "M2"]}]
        }))
        .unwrap()
    }

    fn mark(id: u64, kind: MarkKind, x: f32, y: f32, t: f32) -> Mark {
        Mark::new(id, kind, x, y, t)
    }

    #[test]
    fn a_dragged_contact_gives_the_origin_a_direction() {
        let still = mark(1, MarkKind::Seen, 500.0, 500.0, 0.0);
        let mut dragged = mark(2, MarkKind::Seen, 200.0, 500.0, 0.0);
        dragged.displace((300.0, 0.0), 30.0);
        let o = origins(&[still, dragged], 60.0);
        assert!(o.iter().find(|o| o.id == 1).unwrap().dir.is_none());
        let d = o.iter().find(|o| o.id == 2).unwrap().dir.unwrap();
        assert!(d.0 > 0.99 && d.1.abs() < 1e-3, "{d:?}");
        // a kind that stays put keeps no heading from a drag
        let mut hab = mark(3, MarkKind::Hab, 0.0, 0.0, 0.0);
        hab.displace((50.0, 0.0), 30.0);
        assert_eq!(hab.displacement_heading(), None);
    }

    fn ours(id: u64, x: f32, y: f32, t: f32) -> Mark {
        Mark { friendly: Some(FriendlyKind::Fob), ..mark(id, MarkKind::Friendly, x, y, t) }
    }

    fn game(id: &str, my_team: u8, units: [&str; 2], marks: Vec<Mark>) -> PastMatch {
        let p = |u: &str| Pick { unit: Some(u.into()) };
        PastMatch { id: id.into(), layer: "T".into(), my_team, team1: p(units[0]), team2: p(units[1]), marks, flag_events: Vec::new() }
    }

    fn faction(u: &str) -> Option<String> {
        Some(u.into())
    }

    fn learn(games: &[PastMatch]) -> Model {
        let l = layer();
        Model::fit(games.iter().flat_map(|g| samples_of(g, &l, faction)).collect(), "t", 3000.0, 3000.0)
    }

    fn live<'a>(layer: &'a Layer, marks: &'a [Mark], t: f32) -> Live<'a> {
        Live { layer, t, marks, fob_spacing: 400.0, blocked: None, arrival: None, guns: &[], past_spawns: &[] }
    }

    /// The enemy is team 2 in the match being played.
    fn enemy(f: &str) -> Context {
        Context::at(&layer(), &EditState::default(), 1, 2, faction(f), 0.0)
    }

    fn rnd(seed: &mut u64) -> f32 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*seed >> 40) as f32 / (1u64 << 24) as f32
    }

    #[test]
    fn a_saved_session_reads_as_a_past_match() {
        let mut s = crate::session::Session::new("m1".into(), "T", "t", 2, [Some("USA".into()), None], 0);
        s.state.marks.push(ours(1, 2300.0, 1400.0, 60.0));
        let m: PastMatch = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        let v = samples_of(&m, &layer(), faction);
        assert_eq!(v.len(), 1);
        assert!(v[0].ours && v[0].ctx.team == 2 && v[0].ctx.faction.is_none());
        // team 2's first flag is C, its nearest
        assert_eq!(v[0].ctx.targets.iter().map(|t| t.x).collect::<Vec<_>>(), [2000.0]);
    }

    #[test]
    fn a_hab_counts_only_without_its_radio_and_repeats_count_once() {
        let g = game("a", 1, ["X", "Y"], vec![
            mark(1, MarkKind::Hab, 2300.0, 1000.0, 10.0),
            mark(2, MarkKind::Fob, 2350.0, 1000.0, 90.0),
            mark(3, MarkKind::Fob, 2360.0, 1010.0, 300.0),
            mark(4, MarkKind::Hab, 1500.0, 2500.0, 300.0),
        ]);
        let v = samples_of(&g, &layer(), faction);
        assert_eq!(v.iter().map(|s| (s.x, s.strength)).collect::<Vec<_>>(), [(2350.0, 1.0), (1500.0, 0.5)]);
    }

    #[test]
    fn our_fobs_from_the_side_the_enemy_has_now_teach_the_most() {
        // we were team 2 twice and built at (2300, 1100); as team 1 we built at (700, 1900)
        let m = learn(&[
            game("a", 2, ["X", "Y"], vec![ours(1, 2300.0, 1100.0, 60.0)]),
            game("b", 2, ["X", "Y"], vec![ours(1, 2310.0, 1090.0, 60.0)]),
            game("c", 1, ["Y", "X"], vec![ours(1, 700.0, 1900.0, 60.0)]),
            game("d", 1, ["Y", "X"], vec![ours(1, 700.0, 1900.0, 60.0)]),
        ]);
        let l = layer();
        let f = m.prior(&enemy("Y"), &live(&l, &[], 0.0));
        assert!((f.p.iter().sum::<f32>() - 1.0).abs() < 1e-3);
        let s = f.spots[0];
        assert!((s.x - 2305.0).hypot(s.y - 1095.0) < 40.0, "{s:?}");
        assert_eq!((s.past_ours, s.past_enemy, s.past_other), (2, 0, 0));
        assert_eq!(f.spots.iter().find(|s| (s.x - 700.0).hypot(s.y - 1900.0) < 40.0).map_or(2, |s| s.past_other), 2);
        assert!(f.evidence > 1.0 && f.evidence <= 2.0);
        assert!(f.within(2305.0, 1095.0, 75.0) > 4.0 * f.within(700.0, 1900.0, 75.0));
    }

    #[test]
    fn with_nothing_logged_it_falls_back_on_the_objective() {
        let m = learn(&[]);
        let l = layer();
        let f = m.prior(&enemy("Y"), &live(&l, &[], 0.0));
        // around C (2000, 1500), and rather on team 2's side of it
        assert!(f.within(2000.0, 1500.0, 700.0) > 0.6);
        assert!(f.within(2300.0, 1500.0, 100.0) > 2.0 * f.within(1700.0, 1500.0, 100.0));
        assert!(m.accuracy.is_none() && !m.fitted);
    }

    #[test]
    fn contacts_and_an_emplacement_pick_out_the_fob_in_use() {
        // two usual spots, equally common
        let (a, b) = ((2200.0, 900.0), (2200.0, 2100.0));
        let games: Vec<PastMatch> =
            (0..6).map(|i| { let s = if i % 2 == 0 { a } else { b }; game(&i.to_string(), 2, ["X", "Y"], vec![ours(1, s.0, s.1, 60.0)]) }).collect();
        let m = learn(&games);
        let l = layer();
        let prior = m.locate(&enemy("Y"), &live(&l, &[], 600.0));
        let at = |f: &Located, p: (f32, f32)| f.within(p.0, p.1, 75.0);
        assert!((at(&prior, a) / at(&prior, b) - 1.0).abs() < 0.1);

        // enemies near B flag, walking south-west: from the northern spot
        let mut c = mark(1, MarkKind::Seen, 1950.0, 1200.0, 500.0);
        c.heading = Some((300.0f32).atan2(-250.0));
        let one = m.locate(&enemy("Y"), &live(&l, std::slice::from_ref(&c), 600.0));
        assert!(at(&one, a) > 3.0 * at(&one, b), "{} {}", at(&one, a), at(&one, b));
        assert_eq!(one.spots[0].contacts, 1);

        // and a mortar 100 m from it settles it
        let both = [c, mark(2, MarkKind::Weapon, 2290.0, 940.0, 550.0)];
        let two = m.locate(&enemy("Y"), &live(&l, &both, 600.0));
        assert!(at(&two, a) > 0.6 && at(&two, a) > at(&one, a), "{}", at(&two, a));
        assert_eq!((two.spots[0].built, two.sightings), (1, 2));
    }

    #[test]
    fn a_known_fob_explains_its_own_contacts() {
        let games: Vec<PastMatch> = (0..3).map(|i| game(&i.to_string(), 2, ["X", "Y"], vec![ours(1, 2200.0, 900.0, 60.0), ours(2, 2200.0, 2100.0, 60.0)])).collect();
        let m = learn(&games);
        let l = layer();
        let mut c = mark(1, MarkKind::Seen, 1950.0, 1200.0, 500.0);
        c.heading = Some((300.0f32).atan2(-250.0));
        let marks = [c, mark(2, MarkKind::Fob, 2200.0, 900.0, 550.0), mark(3, MarkKind::Weapon, 2250.0, 900.0, 550.0)];
        let f = m.locate(&enemy("Y"), &live(&l, &marks, 600.0));
        // no second radio within the spacing, and the mortar isn't a clue any more
        assert_eq!(f.within(2200.0, 900.0, 350.0), 0.0);
        assert_eq!(f.sightings, 1);
        assert!((f.spots[0].x - 2200.0).hypot(f.spots[0].y - 2100.0) < 40.0);
    }

    #[test]
    fn unreachable_blocked_and_cleared_ground() {
        let m = learn(&[]);
        let l = layer();
        let mut blocked = vec![0u8; 30 * 30];
        let mut arrival = vec![0.0f32; 30 * 30];
        for j in 0..30 {
            blocked[j * 30 + 21] = 1; // x 2100..2200 is water
            (0..15).for_each(|i| arrival[j * 30 + i] = 900.0); // west half: 15 min away
        }
        let mut c = mark(1, MarkKind::Cleared, 2300.0, 1500.0, 590.0);
        c.r = Some(100.0);
        let marks = [c];
        let v = Live { blocked: Some((&blocked, 30, 30, 100.0)), arrival: Some(&arrival), ..live(&l, &marks, 600.0) };
        let f = m.locate(&enemy("Y"), &v);
        assert_eq!(f.within(2150.0, 1500.0, 30.0), 0.0);
        assert_eq!(f.within(1200.0, 1500.0, 200.0), 0.0);
        assert!(f.within(2300.0, 1500.0, 60.0) < 0.3 * f.within(2300.0, 1700.0, 60.0));
    }

    /// Matches where each faction has its own favourite spots, with some noise and odd ones out.
    fn season(n: usize, by_faction: bool, seed: &mut u64) -> Vec<PastMatch> {
        let spots = [[(2250.0, 1000.0), (1700.0, 800.0)], [(2300.0, 2000.0), (1800.0, 2300.0)]];
        (0..n)
            .map(|i| {
                let f = (rnd(seed) < 0.5) as usize;
                let group = if by_faction { f } else { (rnd(seed) < 0.5) as usize };
                let s = spots[group][(rnd(seed) < 0.3) as usize];
                let (x, y) = if rnd(seed) < 0.15 {
                    (600.0 + 2000.0 * rnd(seed), 500.0 + 2000.0 * rnd(seed))
                } else {
                    (s.0 + 60.0 * (rnd(seed) - 0.5), s.1 + 60.0 * (rnd(seed) - 0.5))
                };
                game(&i.to_string(), 2, ["X", ["Y", "Z"][f]], vec![ours(1, x, y, 60.0)])
            })
            .collect()
    }

    #[test]
    fn accuracy_grows_with_matches_and_faction_counts_only_when_it_matters() {
        let mut seed = 7;
        let few = learn(&season(10, true, &mut seed)).accuracy.unwrap();
        let m = learn(&season(60, true, &mut seed));
        let many = m.accuracy.unwrap();
        assert!(many.top3 > 0.7 && many.top3 >= few.top3 && many.top3 > many.habit3 + 0.3, "{few:?} {many:?}");
        assert_eq!(m.params.faction, 0.25);
        let same = learn(&season(60, false, &mut seed));
        assert!(same.params.faction > 0.25, "{:?}", same.params);
    }

    #[test]
    fn random_fobs_are_not_reported_as_predictable() {
        let mut seed = 3;
        let games: Vec<PastMatch> =
            (0..60).map(|i| game(&i.to_string(), 2, ["X", "Y"], vec![ours(1, 100.0 + 2800.0 * rnd(&mut seed), 100.0 + 2800.0 * rnd(&mut seed), 60.0)])).collect();
        let a = learn(&games).accuracy.unwrap();
        assert!(a.top3 < 0.2, "{a:?}");
    }

    #[test]
    fn active_objective_weights_fob_ranking() {
        let l = layer();
        // Two past FOBs logged when C (2000, 1500) was the target:
        // one at (2200, 1500) (200 m from C, supporting the fight) and one at (800, 1500) (1200 m away).
        let mut st = EditState::default();
        st.flag_events.push(FlagEvent { t: 10.0, key: crate::session::point_key("C", "C"), state: FlagState::Active });
        let games: Vec<PastMatch> = (0..4)
            .map(|i| {
                let mut g = game(&i.to_string(), 2, ["X", "Y"], vec![ours(1, 2200.0, 1500.0, 60.0), ours(2, 800.0, 1500.0, 60.0)]);
                g.flag_events = st.flag_events.clone();
                g
            })
            .collect();
        let m = learn(&games);
        let ctx = Context::at(&l, &st, 1, 2, faction("Y"), 100.0);
        let f = m.locate(&ctx, &live(&l, &[], 100.0));
        assert!(!f.spots.is_empty());
        assert!((f.spots[0].x - 2200.0).hypot(f.spots[0].y - 1500.0) < 75.0, "{:?}", f.spots);
        assert!(f.within(2200.0, 1500.0, 100.0) > 4.0 * f.within(800.0, 1500.0, 100.0));
    }

    #[test]
    fn emplacements_and_past_spawns_couple_within_400m() {
        let (a, b) = ((2200.0, 900.0), (2200.0, 2100.0));
        let games: Vec<PastMatch> =
            (0..4).map(|i| { let s = if i % 2 == 0 { a } else { b }; game(&i.to_string(), 2, ["X", "Y"], vec![ours(1, s.0, s.1, 60.0)]) }).collect();
        let m = learn(&games);
        let l = layer();
        // A SquadCalc emplacement 300 m from `a` (within 400 m) and a past spawn at `a` pull the FOB to `a`.
        let guns = [(2500.0, 900.0, 2.0)];
        let past_spawns = [(2200.0, 900.0, 1.0)];
        let v = Live { guns: &guns, past_spawns: &past_spawns, ..live(&l, &[], 600.0) };
        let f = m.locate(&enemy("Y"), &v);
        assert!(f.within(a.0, a.1, 75.0) > 2.0 * f.within(b.0, b.1, 75.0));

        // A live Weapon mark 300 m from `a` (inside 400 m, outside 150 m) also pulls `a` ahead of `b`.
        let marks = [mark(1, MarkKind::Weapon, 2500.0, 900.0, 550.0)];
        let f2 = m.locate(&enemy("Y"), &live(&l, &marks, 600.0));
        assert!(f2.within(a.0, a.1, 75.0) > 2.0 * f2.within(b.0, b.1, 75.0));
    }

    #[test]
    fn every_enemy_deployable_kind_points_at_a_hidden_fob() {
        use crate::session::DeployableKind;
        let (a, b) = ((2200.0, 900.0), (2200.0, 2100.0));
        let games: Vec<PastMatch> =
            (0..4).map(|i| { let s = if i % 2 == 0 { a } else { b }; game(&i.to_string(), 2, ["X", "Y"], vec![ours(1, s.0, s.1, 60.0)]) }).collect();
        let m = learn(&games);
        let l = layer();
        for d in DeployableKind::ALL {
            // 100 m from `a`, inside the emplacement radius, whatever the kind
            let marks = [Mark { deployable: Some(d), ..mark(1, MarkKind::Weapon, 2300.0, 900.0, 550.0) }];
            let f = m.locate(&enemy("Y"), &live(&l, &marks, 600.0));
            assert!(f.within(a.0, a.1, 75.0) > 2.0 * f.within(b.0, b.1, 75.0), "{d:?}");

            // a known FOB beside it explains the deployable: it no longer counts as built
            let known = [marks[0].clone(), mark(2, MarkKind::Fob, 2320.0, 900.0, 550.0)];
            let g = m.locate(&enemy("Y"), &live(&l, &known, 600.0));
            assert_eq!(g.sightings, 0, "{d:?}");
        }
    }

    #[test]
    fn time_deltas_weight_matching_game_phase_and_flag_timing() {
        let l = layer();
        // Early-game HABs at (2200, 900) placed at t = 120 s; late-game HABs at (2200, 2100) placed at t = 2400 s.
        let mut games = Vec::new();
        for i in 0..4 {
            games.push(game(&format!("early{i}"), 2, ["X", "Y"], vec![mark(1, MarkKind::Hab, 2200.0, 900.0, 120.0)]));
            games.push(game(&format!("late{i}"), 2, ["X", "Y"], vec![mark(1, MarkKind::Hab, 2200.0, 2100.0, 2400.0)]));
        }
        let m = learn(&games);
        // Querying early game (t = 150 s) favours the early-game HAB even before flags are marked.
        let early_ctx = Context::at(&l, &EditState::default(), 1, 2, faction("Y"), 150.0);
        let early_f = m.prior(&early_ctx, &live(&l, &[], 150.0));
        assert!(early_f.within(2200.0, 900.0, 75.0) > 2.5 * early_f.within(2200.0, 2100.0, 75.0));

        // Querying late game (t = 2350 s) favours the late-game HAB.
        let late_ctx = Context::at(&l, &EditState::default(), 1, 2, faction("Y"), 2350.0);
        let late_f = m.prior(&late_ctx, &live(&l, &[], 2350.0));
        assert!(late_f.within(2200.0, 2100.0, 75.0) > 2.5 * late_f.within(2200.0, 900.0, 75.0));

        // Flag-phase delta: both at similar match time, one placed 60 s after flag event vs 1200 s after.
        let mut st_a = EditState::default();
        st_a.flag_events.push(FlagEvent { t: 900.0, key: crate::session::point_key("C", "C"), state: FlagState::Active });
        let mut st_b = EditState::default();
        st_b.flag_events.push(FlagEvent { t: 100.0, key: crate::session::point_key("C", "C"), state: FlagState::Active });
        let ctx_a = Context::at(&l, &st_a, 1, 2, faction("Y"), 960.0);
        let ctx_b = Context::at(&l, &st_b, 1, 2, faction("Y"), 1300.0);
        assert_eq!(ctx_a.phase_t, Some(60.0));
        assert_eq!(ctx_b.phase_t, Some(1200.0));
        assert!(time_alike(&ctx_a, &Context { phase_t: Some(60.0), t: 960.0, ..Default::default() }) > time_alike(&ctx_b, &ctx_a));
    }

    #[test]
    fn explaining_a_candidate_names_the_mortar_the_known_fob_and_road_access() {
        let m = learn(&[]);
        let l = layer();
        let ctx = enemy("Y");
        let marks = [mark(1, MarkKind::Weapon, 2250.0, 1500.0, 550.0), mark(2, MarkKind::Fob, 1500.0, 2500.0, 550.0)];
        let lv = live(&l, &marks, 600.0);

        // 100 m from the mortar: the emplacement term is about ln(1) and the contact-free score is its alone
        let near = m.explain_fob_candidate(&ctx, &lv, 2300.0, 1500.0).unwrap();
        let mortar = near.factors.iter().find(|f| f.rule_id == "emplacement_coupling").expect("mortar factor");
        assert_eq!(mortar.source, Source::Mark { id: 1, kind: "Weapon", x: 2250.0, y: 1500.0 });
        assert!((mortar.learned_weight - 0.97).abs() < 1e-6 && mortar.raw_score.abs() < 0.05, "{mortar:?}");
        // 900 m away it argues strongly against
        let far = m.explain_fob_candidate(&ctx, &lv, 2300.0, 600.0).unwrap();
        let far_mortar = far.factors.iter().find(|f| f.rule_id == "emplacement_coupling").unwrap();
        assert!(far_mortar.raw_score < -3.0, "{far_mortar:?}");
        // the posterior of the near cell rose against its prior, the far one fell
        assert!(near.posterior / near.prior > far.posterior / far.prior);
        let loc = m.locate(&ctx, &lv);
        let c = (1500.0f32 / loc.cell) as usize * loc.w + (2300.0f32 / loc.cell) as usize;
        assert!((near.posterior - loc.p[c]).abs() < 1e-9);

        // within the FOB spacing of the known FOB the spot is ruled out, naming the circle
        let ex = m.explain_fob_candidate(&ctx, &lv, 1500.0, 2300.0).unwrap();
        assert_eq!(ex.posterior, 0.0);
        let f = &ex.factors[0];
        assert_eq!((f.rule_id.as_str(), f.raw_score), ("fob_exclusion", f32::NEG_INFINITY));
        assert_eq!(f.source, Source::Exclusion { x: 1500.0, y: 2500.0, r: 400.0 });

        // no road access yet: the enemy main is the origin
        let arrival = vec![10_000.0f32; 100 * 100];
        let blocked = vec![0u8; 100 * 100];
        let lv = Live { blocked: Some((&blocked, 100, 100, 30.0)), arrival: Some(&arrival), ..live(&l, &marks, 600.0) };
        let road = m.explain_fob_candidate(&ctx, &lv, 2300.0, 1500.0).unwrap();
        let r = road.factors.iter().find(|f| f.rule_id == "road_access").unwrap();
        assert_eq!(r.source, Source::RoadOrigin { x: 2800.0, y: 1500.0, arrive: Some(10_000.0) });
        assert_eq!(road.posterior, 0.0);
        assert!(m.explain_fob_candidate(&ctx, &lv, -5.0, 10.0).is_none());

        // an oversized ProtectionZone does not mark the whole map as zoned
        let mut faulty_layer = layer();
        faulty_layer.protection_zones.push(crate::data::ProtectionZone {
            team: 1,
            x: 1000.0,
            y: 1000.0,
            r: 4_672_435.5,
            shapes: Vec::new(),
            lock_distance: 0.0,
        });
        let faulty_ex = m.explain_fob_candidate(&ctx, &live(&faulty_layer, &marks, 600.0), 2300.0, 1500.0).unwrap();
        assert!(!faulty_ex.factors.iter().any(|f| f.rule_id == "protection_zone"));
        assert!(faulty_ex.posterior > 0.0);
    }
}
