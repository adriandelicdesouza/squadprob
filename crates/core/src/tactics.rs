//! Tactics: a ticket estimate from what was logged, capture races between the squads heading for a
//! zone, and both teams' Commander assets with their cooldowns and danger zones.
//!
//! Everything here is an estimate built from what the user logged, never read from the game. Single
//! respawns are not logged, so the ticket estimate only counts the events it is told about.
//!
//! The game constants below were given in the build spec from the Squad Wiki and are cited to the page
//! each belongs to; they were not re-checked against the live wiki or the game when this was written.
//! Where the wiki gives no figure, the comment says the value is a guess.

use crate::data::{Layer, Vehicle};
use crate::flags::places;
use crate::session::{point_key, FlagEvent, FlagState, OutcomeKind, Session, Side, DEFAULT_LOSS_TICKETS};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ---------------------------------------------------------------------------------------------
// Tickets
// ---------------------------------------------------------------------------------------------

// Squad Wiki, "Tickets" (https://squad.fandom.com/wiki/Tickets): a team gains 20 tickets for capturing a
// neutral flag and 50 for capturing a flag the enemy held; the team that loses a flag loses 10.
pub const NEUTRAL_CAP_TICKETS: f32 = 20.0;
pub const ENEMY_CAP_TICKETS: f32 = 50.0;
pub const FLAG_LOST_TICKETS: f32 = 10.0;
// Squad Wiki, "Forward Operating Base" (https://squad.fandom.com/wiki/Forward_Operating_Base): a FOB
// radio that bleeds out costs its team 20 tickets.
pub const FOB_RADIO_TICKETS: f32 = 20.0;
// Squad Wiki, "Tickets": each respawn costs one ticket, and a squad holds at most 9 players
// (https://squad.fandom.com/wiki/Squad). A wiped squad is estimated at 9 respawns; squads that are not
// full, or get some players revived, cost less, hence the spread (a guess).
pub const SQUAD_LOSS_TICKETS: f32 = 9.0;
pub const SQUAD_LOSS_SPREAD: f32 = 4.0;
// Squad Wiki, "Advance and Secure" (https://squad.fandom.com/wiki/Advance_and_Secure): in AAS and RAAS
// the team holding fewer flags bleeds tickets. The wiki gives no rate, so 1 ticket a minute is a guess,
// and half of whatever it adds up to is counted as uncertainty.
pub const BLEED_PER_MIN: f32 = 1.0;
pub const BLEED_SPREAD: f32 = 0.5;
/// How far off a class default ticket cost may be, as a share of it (a guess).
const CLASS_COST_SPREAD: f32 = 0.5;

/// Whose a flag is, seen from our side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Owner {
    #[default]
    Neutral,
    Friendly,
    Enemy,
}

impl Owner {
    pub fn other(self) -> Owner {
        match self {
            Owner::Friendly => Owner::Enemy,
            Owner::Enemy => Owner::Friendly,
            Owner::Neutral => Owner::Neutral,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Owner::Neutral => "Neutral",
            Owner::Friendly => "Ours",
            Owner::Enemy => "Enemy",
        }
    }
    /// The owner a flag state says, or None when it says nothing about ownership: unknown, or the
    /// active objective (it stays with whoever held it until it is neutralised).
    fn of(s: FlagState) -> Option<Owner> {
        match s {
            FlagState::Ours => Some(Owner::Friendly),
            FlagState::Theirs => Some(Owner::Enemy),
            FlagState::ConfirmedNeutral => Some(Owner::Neutral),
            FlagState::Active | FlagState::Neutral => None,
        }
    }
}

/// Whether a game mode bleeds tickets from the team holding fewer flags (AAS and RAAS).
pub fn bleeds_in(gamemode: &str) -> bool {
    gamemode.to_uppercase().contains("AAS")
}

/// A guess at a vehicle's ticket cost by class, used only when the roster gives none. The unit data
/// normally has the real cost (SquadCalc's `tickets`).
pub fn class_tickets(class: &str) -> f32 {
    match class {
        "MBT" => 15.0,
        "IFV" | "TD" | "MGS" | "AH" => 10.0,
        "APC" | "RSV" | "SPA" | "SPAA" | "UH" => 8.0,
        _ => DEFAULT_LOSS_TICKETS,
    }
}

/// A vehicle's ticket cost and how far off it may be: the roster's figure is exact, a class default is not.
fn vehicle_cost(roster: &[Vehicle], name: Option<&str>, class: Option<&str>) -> (f32, f32) {
    let mut class = class.map(str::to_string);
    if let Some(v) = name.and_then(|n| roster.iter().find(|v| v.name == n || v.raw_type == n)) {
        if let Some(tk) = v.tickets {
            return (tk, 0.0);
        }
        class = Some(v.veh_type.clone());
    }
    let c = class.map_or(DEFAULT_LOSS_TICKETS, |c| class_tickets(&c));
    (c, c * CLASS_COST_SPREAD)
}

/// Where one side's ticket change came from. Gains are positive, losses negative.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TicketParts {
    pub flags: f32,
    pub bleed: f32,
    pub fobs: f32,
    pub vehicles: f32,
    pub squads: f32,
}

impl TicketParts {
    pub fn total(&self) -> f32 {
        self.flags + self.bleed + self.fobs + self.vehicles + self.squads
    }
}

/// One side's estimated tickets.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SideTickets {
    pub start: f32,
    pub parts: TicketParts,
    /// Plus or minus this many tickets: how far off the estimate may be.
    pub spread: f32,
    /// Tickets a minute this side is bleeding at the moment of the estimate.
    pub bleed_per_min: f32,
}

impl SideTickets {
    pub fn delta(&self) -> f32 {
        self.parts.total()
    }
    pub fn left(&self) -> f32 {
        self.start + self.delta()
    }
    /// The lowest and highest tickets left the estimate allows.
    pub fn range(&self) -> (f32, f32) {
        (self.left() - self.spread, self.left() + self.spread)
    }
    /// Minutes until this side runs out if the bleed goes on as it is and nothing else happens.
    pub fn minutes_to_zero(&self) -> Option<f32> {
        if self.left() <= 0.0 {
            return Some(0.0);
        }
        (self.bleed_per_min > 0.0).then(|| self.left() / self.bleed_per_min)
    }
}

/// What the ticket estimate reads.
pub struct TicketInputs<'a> {
    pub session: &'a Session,
    /// For RAAS layers, which repeat one zone in several lanes: their copies count as one flag.
    pub layer: Option<&'a Layer>,
    /// The units' vehicles, Team 1's then Team 2's.
    pub rosters: [&'a [Vehicle]; 2],
    /// Starting tickets, Team 1's then Team 2's.
    pub start: [f32; 2],
    /// Whether the mode bleeds the team holding fewer flags (see `bleeds_in`).
    pub bleeds: bool,
}

/// Estimated tickets for both sides at one moment, with how far off they may be.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TicketEstimate {
    pub t: f32,
    pub friendly: SideTickets,
    pub enemy: SideTickets,
}

/// Per zone: who holds it, and who held it last (kept through neutral, for the capture bonus).
#[derive(Clone, Copy, Default)]
struct ZoneOwner {
    now: Owner,
    last: Owner,
}

impl TicketEstimate {
    pub fn compute(inp: &TicketInputs, t: f32) -> TicketEstimate {
        let s = inp.session;
        let my = s.my_team;
        let enemy_team = s.enemy_team();
        let roster = |team: u8| inp.rosters[if team == 1 { 0 } else { 1 }];
        let start = |team: u8| inp.start[if team == 1 { 0 } else { 1 }];
        let mut est = TicketEstimate { t, ..Default::default() };
        est.friendly.start = start(my);
        est.enemy.start = start(enemy_team);

        let (fl, bleed, rates) = flag_tickets(inp.layer, &s.state.flag_events, inp.bleeds, t);
        est.friendly.parts.flags = fl.0;
        est.enemy.parts.flags = fl.1;
        est.friendly.parts.bleed = -bleed.0;
        est.enemy.parts.bleed = -bleed.1;
        est.friendly.bleed_per_min = rates.0;
        est.enemy.bleed_per_min = rates.1;
        est.friendly.spread += bleed.0 * BLEED_SPREAD;
        est.enemy.spread += bleed.1 * BLEED_SPREAD;

        let losses = &s.state.losses;
        for l in losses.iter().filter(|l| l.t <= t) {
            let (cost, spread) = if l.tickets > 0.0 { (l.tickets, 0.0) } else { vehicle_cost(roster(l.team), Some(&l.vehicle), None) };
            let side = if l.team == my { &mut est.friendly } else { &mut est.enemy };
            side.parts.vehicles -= cost;
            side.spread += spread;
        }
        for o in s.state.outcomes.iter().filter(|o| o.t <= t) {
            fn pick(est: &mut TicketEstimate, side: Side) -> &mut SideTickets {
                if side == Side::Mine { &mut est.friendly } else { &mut est.enemy }
            }
            match &o.kind {
                OutcomeKind::SquadLost { side, .. } => {
                    let st = pick(&mut est, *side);
                    st.parts.squads -= SQUAD_LOSS_TICKETS;
                    st.spread += SQUAD_LOSS_SPREAD;
                }
                OutcomeKind::FobLost { side } => pick(&mut est, *side).parts.fobs -= FOB_RADIO_TICKETS,
                OutcomeKind::VehicleLost { side, vehicle, vclass } => {
                    // a loss picked from the roster is already in `losses`; count it once
                    if losses.iter().any(|l| l.outcome == Some(o.id)) {
                        continue;
                    }
                    let team = if *side == Side::Mine { my } else { enemy_team };
                    let (cost, spread) = vehicle_cost(roster(team), vehicle.as_deref(), vclass.as_deref());
                    let st = pick(&mut est, *side);
                    st.parts.vehicles -= cost;
                    st.spread += spread;
                }
                OutcomeKind::MatchResult { .. } => {}
            }
        }
        est
    }
}

/// The key every copy of a RAAS zone is counted under.
fn canonical_keys(layer: Option<&Layer>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Some(layer) = layer else { return out };
    let name = |(s, p): (usize, usize)| point_key(&layer.slots[s].id, &layer.slots[s].points[p].name);
    for z in places(layer) {
        let first = name(z[0]);
        for &c in &z {
            out.insert(name(c), first.clone());
        }
    }
    out
}

/// Walks the flag timeline up to `t`. Returns the flag tickets gained or lost (friendly, enemy), the
/// tickets bled (friendly, enemy, as positive numbers) and the bleed rates at `t` (tickets a minute).
/// States set at or before match time 0 are the starting picture, not captures.
fn flag_tickets(layer: Option<&Layer>, events: &[FlagEvent], bleeds: bool, t: f32) -> ((f32, f32), (f32, f32), (f32, f32)) {
    let canon = canonical_keys(layer);
    let mut evs: Vec<&FlagEvent> = events.iter().filter(|e| e.t <= t).collect();
    evs.sort_by(|a, b| a.t.total_cmp(&b.t));
    let mut zones: HashMap<&str, ZoneOwner> = HashMap::new();
    let (mut fl, mut bled) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
    let rates = |zones: &HashMap<&str, ZoneOwner>| {
        if !bleeds {
            return (0.0, 0.0);
        }
        let ours = zones.values().filter(|z| z.now == Owner::Friendly).count();
        let theirs = zones.values().filter(|z| z.now == Owner::Enemy).count();
        match ours.cmp(&theirs) {
            std::cmp::Ordering::Greater => (0.0, BLEED_PER_MIN),
            std::cmp::Ordering::Less => (BLEED_PER_MIN, 0.0),
            std::cmp::Ordering::Equal => (0.0, 0.0),
        }
    };
    let mut prev_t = 0.0f32;
    for e in evs {
        let Some(new) = Owner::of(e.state) else { continue };
        let at = e.t.max(0.0);
        let r = rates(&zones);
        bled.0 += r.0 * (at - prev_t) / 60.0;
        bled.1 += r.1 * (at - prev_t) / 60.0;
        prev_t = at;
        let key = canon.get(&e.key).map_or(e.key.as_str(), |k| k.as_str());
        let z = zones.entry(key).or_default();
        if e.t <= 0.0 {
            *z = ZoneOwner { now: new, last: if new == Owner::Neutral { z.last } else { new } };
            continue;
        }
        if new == z.now {
            continue;
        }
        let mut add = |o: Owner, n: f32| if o == Owner::Friendly { fl.0 += n } else { fl.1 += n };
        if z.now != Owner::Neutral {
            add(z.now, -FLAG_LOST_TICKETS);
        }
        if new != Owner::Neutral {
            let gain = if z.last == new.other() { ENEMY_CAP_TICKETS } else { NEUTRAL_CAP_TICKETS };
            add(new, gain);
            z.last = new;
        }
        z.now = new;
    }
    let r = rates(&zones);
    let end = t.max(prev_t);
    bled.0 += r.0 * (end - prev_t) / 60.0;
    bled.1 += r.1 * (end - prev_t) / 60.0;
    (fl, bled, r)
}

// ---------------------------------------------------------------------------------------------
// Capture races
// ---------------------------------------------------------------------------------------------

// Squad Wiki, "Advance and Secure" (https://squad.fandom.com/wiki/Advance_and_Secure): a held flag takes
// 60 s to neutralise and a neutral flag 60 s to capture at the base rate. More players over the minimum
// capture faster in the game; the race here uses the base rate, so its times are estimates.
pub const NEUTRALISE_S: f32 = 60.0;
pub const CAPTURE_S: f32 = 60.0;
/// Two arrivals or finishes this close (s) are too close to call: ETAs are straight-line estimates (a guess).
pub const CLOSE_S: f32 = 10.0;

/// Seconds to walk or drive straight from `from` to `to` at `speed` m/s. None when it isn't moving.
pub fn eta(from: (f32, f32), to: (f32, f32), speed: f32) -> Option<f32> {
    (speed > 0.0).then(|| (to.0 - from.0).hypot(to.1 - from.1) / speed)
}

/// A squad heading for a zone: where it is, how fast it moves (m/s) and how many players it has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Squad {
    pub x: f32,
    pub y: f32,
    pub speed: f32,
    pub players: u32,
}

/// The first arrival of a side's squads at `zone` (s), and how many players arrive with it (those within
/// `CLOSE_S` of the first).
pub fn side_eta(squads: &[Squad], zone: (f32, f32)) -> Option<(f32, u32)> {
    let etas: Vec<(f32, u32)> = squads.iter().filter_map(|s| eta((s.x, s.y), zone, s.speed).map(|e| (e, s.players))).collect();
    let first = etas.iter().map(|e| e.0).min_by(f32::total_cmp)?;
    Some((first, etas.iter().filter(|e| e.0 <= first + CLOSE_S).map(|e| e.1).sum()))
}

/// Seconds a side needs on the point to own it, from who holds it now.
pub fn time_to_own(owner: Owner, side: Owner) -> f32 {
    if owner == side {
        0.0
    } else if owner == Owner::Neutral {
        CAPTURE_S
    } else {
        NEUTRALISE_S + CAPTURE_S
    }
}

/// One capture zone with both sides heading for it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CaptureRace {
    pub owner: Owner,
    /// Seconds until the first squad of each side arrives; None when none is coming.
    pub friendly_eta: Option<f32>,
    pub enemy_eta: Option<f32>,
    pub friendly_players: u32,
    pub enemy_players: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RaceVerdict {
    /// Nobody is coming and nobody holds it.
    NoContest,
    /// Its owner keeps it: nobody else is coming.
    Holds(Owner),
    /// `side` owns it `at` seconds from now before the other side gets there.
    Takes { side: Owner, at: f32 },
    /// Both sides are on the point `from` seconds from now before either finishes: a fight decides.
    /// `lean` is the side with more players, Neutral when they are even.
    Contested { from: f32, lean: Owner },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaceResult {
    pub verdict: RaceVerdict,
    /// Seconds between the winner finishing and the other side arriving (positive), or how long the
    /// other side was on the point before the first could finish (negative, when contested).
    pub margin_s: f32,
    /// Too close to call on estimated ETAs.
    pub close: bool,
}

impl CaptureRace {
    pub fn from_squads(owner: Owner, zone: (f32, f32), friendly: &[Squad], enemy: &[Squad]) -> CaptureRace {
        let f = side_eta(friendly, zone);
        let e = side_eta(enemy, zone);
        CaptureRace { owner, friendly_eta: f.map(|f| f.0), enemy_eta: e.map(|e| e.0), friendly_players: f.map_or(0, |f| f.1), enemy_players: e.map_or(0, |e| e.1) }
    }

    fn eta_of(&self, side: Owner) -> Option<f32> {
        if side == Owner::Friendly { self.friendly_eta } else { self.enemy_eta }
    }

    pub fn evaluate(&self) -> RaceResult {
        // each side that doesn't hold it and is coming: when it would own it, unopposed
        let done = |side: Owner| self.eta_of(side).filter(|_| self.owner != side).map(|e| e + time_to_own(self.owner, side));
        let first = [Owner::Friendly, Owner::Enemy].into_iter().filter_map(|s| done(s).map(|d| (s, d))).min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((side, at)) = first else {
            let verdict = if self.owner == Owner::Neutral { RaceVerdict::NoContest } else { RaceVerdict::Holds(self.owner) };
            return RaceResult { verdict, margin_s: f32::INFINITY, close: false };
        };
        let other = self.eta_of(side.other()).unwrap_or(f32::INFINITY);
        let margin = other - at;
        let close = margin.abs() < CLOSE_S;
        if margin >= 0.0 {
            return RaceResult { verdict: RaceVerdict::Takes { side, at }, margin_s: margin, close };
        }
        let lean = match self.friendly_players.cmp(&self.enemy_players) {
            std::cmp::Ordering::Greater => Owner::Friendly,
            std::cmp::Ordering::Less => Owner::Enemy,
            std::cmp::Ordering::Equal => Owner::Neutral,
        };
        let from = other.max(self.eta_of(side).unwrap_or(0.0));
        RaceResult { verdict: RaceVerdict::Contested { from, lean }, margin_s: margin, close }
    }
}

/// Both sides attacking each other's flag at once. When both are neutralised before either is captured,
/// the match is "double neutral" and the side that captures first gains the flag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DoubleNeutral {
    /// When we neutralise their flag, and they ours (s from now). None when that side isn't attacking.
    pub friendly_neutral_at: Option<f32>,
    pub enemy_neutral_at: Option<f32>,
    pub friendly_capture_at: Option<f32>,
    pub enemy_capture_at: Option<f32>,
    /// Both flags are neutral at the same time before either is captured.
    pub double: bool,
    /// The side that captures first; Neutral when nobody attacks or it is too close to call.
    pub winner: Owner,
    /// Seconds between the two captures.
    pub margin_s: f32,
}

/// The race of our squads to their held flag (`friendly_eta`) against theirs to ours (`enemy_eta`),
/// each uncontested at the base rate.
pub fn double_neutral(friendly_eta: Option<f32>, enemy_eta: Option<f32>) -> DoubleNeutral {
    let fnu = friendly_eta.map(|e| e + NEUTRALISE_S);
    let enu = enemy_eta.map(|e| e + NEUTRALISE_S);
    let fc = fnu.map(|n| n + CAPTURE_S);
    let ec = enu.map(|n| n + CAPTURE_S);
    let double = match (fnu, enu, fc, ec) {
        (Some(a), Some(b), Some(c), Some(d)) => a.max(b) < c.min(d),
        _ => false,
    };
    let (winner, margin_s) = match (fc, ec) {
        (Some(a), Some(b)) if (a - b).abs() < CLOSE_S => (Owner::Neutral, (a - b).abs()),
        (Some(a), Some(b)) => (if a < b { Owner::Friendly } else { Owner::Enemy }, (a - b).abs()),
        (Some(_), None) => (Owner::Friendly, f32::INFINITY),
        (None, Some(_)) => (Owner::Enemy, f32::INFINITY),
        (None, None) => (Owner::Neutral, 0.0),
    };
    DoubleNeutral { friendly_neutral_at: fnu, enemy_neutral_at: enu, friendly_capture_at: fc, enemy_capture_at: ec, double, winner, margin_s }
}

// ---------------------------------------------------------------------------------------------
// Commander assets
// ---------------------------------------------------------------------------------------------

// Squad Wiki, "Commander" (https://squad.fandom.com/wiki/Commander):
// - UAV: 10 min cooldown, 60 s in the air.
// - Close air support: 15 min cooldown, arrives 35 s after the call, strafes a 150 m strip.
// - Artillery barrage: 60 s to arrive, 60 s of fire, 150 m across.
// - Creeping barrage: 60 s to arrive, 60 s of fire, a 150 m wide and 300 m long corridor.
// - The two barrages share one 30 min heavy cooldown, and after any fire mission the other fire missions
//   wait 15 min (the rotation rule).
pub const UAV_COOLDOWN_S: f32 = 600.0;
pub const UAV_ACTIVE_S: f32 = 60.0;
pub const CAS_COOLDOWN_S: f32 = 900.0;
pub const CAS_ARRIVAL_S: f32 = 35.0;
pub const CAS_STRIP_M: f32 = 150.0;
/// A guess: the wiki gives the strip's length but not its width or how long the pass takes.
pub const CAS_STRIP_W_M: f32 = 30.0;
pub const CAS_ACTIVE_S: f32 = 10.0;
pub const HEAVY_COOLDOWN_S: f32 = 1800.0;
pub const ARTY_ARRIVAL_S: f32 = 60.0;
pub const ARTY_ACTIVE_S: f32 = 60.0;
pub const ARTY_DIAMETER_M: f32 = 150.0;
pub const CREEP_WIDTH_M: f32 = 150.0;
pub const CREEP_LENGTH_M: f32 = 300.0;
pub const ROTATION_S: f32 = 900.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CommanderAsset {
    #[default]
    Uav,
    Cas,
    Artillery,
    CreepingBarrage,
}

impl CommanderAsset {
    pub const ALL: [CommanderAsset; 4] = [CommanderAsset::Uav, CommanderAsset::Cas, CommanderAsset::Artillery, CommanderAsset::CreepingBarrage];
    pub fn label(self) -> &'static str {
        match self {
            CommanderAsset::Uav => "UAV",
            CommanderAsset::Cas => "Air strike",
            CommanderAsset::Artillery => "Artillery barrage",
            CommanderAsset::CreepingBarrage => "Creeping barrage",
        }
    }
    /// Its own cooldown from the call (s).
    pub fn cooldown_s(self) -> f32 {
        match self {
            CommanderAsset::Uav => UAV_COOLDOWN_S,
            CommanderAsset::Cas => CAS_COOLDOWN_S,
            CommanderAsset::Artillery | CommanderAsset::CreepingBarrage => HEAVY_COOLDOWN_S,
        }
    }
    /// Seconds from the call until it arrives.
    pub fn arrival_s(self) -> f32 {
        match self {
            CommanderAsset::Uav => 0.0,
            CommanderAsset::Cas => CAS_ARRIVAL_S,
            CommanderAsset::Artillery | CommanderAsset::CreepingBarrage => ARTY_ARRIVAL_S,
        }
    }
    /// Seconds it stays once it arrives.
    pub fn active_s(self) -> f32 {
        match self {
            CommanderAsset::Uav => UAV_ACTIVE_S,
            CommanderAsset::Cas => CAS_ACTIVE_S,
            CommanderAsset::Artillery | CommanderAsset::CreepingBarrage => ARTY_ACTIVE_S,
        }
    }
    /// The two barrages, which share the heavy cooldown.
    pub fn heavy(self) -> bool {
        matches!(self, CommanderAsset::Artillery | CommanderAsset::CreepingBarrage)
    }
    /// Assets that fire, so they fall under the rotation rule and have a danger zone. The UAV only watches.
    pub fn fires(self) -> bool {
        self != CommanderAsset::Uav
    }
}

/// One Commander asset called, ours or the enemy's. Every field has a default, so older or partial
/// saves still load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CommanderStrike {
    pub id: u64,
    /// Team that called it (1 or 2).
    pub team: u8,
    pub asset: CommanderAsset,
    /// Match second of the call.
    pub t: f32,
    /// Where it was aimed (map metres).
    pub x: f32,
    pub y: f32,
    /// Radians clockwise from east: the strafing run or the way the barrage creeps.
    pub heading: f32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl CommanderStrike {
    pub fn new(id: u64, team: u8, asset: CommanderAsset, t: f32, x: f32, y: f32, heading: f32) -> CommanderStrike {
        CommanderStrike { id, team, asset, t, x, y, heading, note: String::new() }
    }
    /// When it arrives.
    pub fn hits_at(&self) -> f32 {
        self.t + self.asset.arrival_s()
    }
    /// When it is over.
    pub fn ends_at(&self) -> f32 {
        self.hits_at() + self.asset.active_s()
    }
    /// The ground it covers, map metres; None for the UAV, which only watches. The CAS strip is centred on
    /// the aim point; the creeping barrage starts at it and creeps along the heading (an assumption).
    pub fn zone(&self) -> Option<Vec<(f32, f32)>> {
        let p = (self.x, self.y);
        match self.asset {
            CommanderAsset::Uav => None,
            CommanderAsset::Cas => Some(strip(p, self.heading, CAS_STRIP_M / 2.0, CAS_STRIP_M / 2.0, CAS_STRIP_W_M / 2.0)),
            CommanderAsset::Artillery => Some(circle(p, ARTY_DIAMETER_M / 2.0, 32)),
            CommanderAsset::CreepingBarrage => Some(strip(p, self.heading, 0.0, CREEP_LENGTH_M, CREEP_WIDTH_M / 2.0)),
        }
    }
}

/// A circle as a polygon of `n` corners, counter-clockwise on screen.
fn circle(c: (f32, f32), r: f32, n: usize) -> Vec<(f32, f32)> {
    (0..n).map(|i| {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        (c.0 + r * a.cos(), c.1 + r * a.sin())
    }).collect()
}

/// A rectangle along `heading` from `back` metres behind `p` to `fwd` ahead, `half_w` either side.
fn strip(p: (f32, f32), heading: f32, back: f32, fwd: f32, half_w: f32) -> Vec<(f32, f32)> {
    let (dy, dx) = heading.sin_cos();
    let (nx, ny) = (-dy, dx);
    let at = |along: f32, side: f32| (p.0 + dx * along + nx * side, p.1 + dy * along + ny * side);
    vec![at(-back, -half_w), at(fwd, -half_w), at(fwd, half_w), at(-back, half_w)]
}

/// Whether a point lies inside a polygon (even-odd rule).
pub fn poly_contains(poly: &[(f32, f32)], x: f32, y: f32) -> bool {
    let mut inside = false;
    let mut j = poly.len().wrapping_sub(1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Why an asset can't be called yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    /// Its own cooldown.
    Own,
    /// The 30 min cooldown the two barrages share.
    HeavyPool,
    /// 15 min after another fire mission.
    Rotation,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AssetPhase {
    Ready,
    /// On its way, seconds until it arrives.
    Inbound(f32),
    /// Firing or flying, seconds left.
    Active(f32),
    /// Seconds until it can be called again.
    Cooling(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AssetStatus {
    pub asset: CommanderAsset,
    /// Match second it could or can be called again (0 when nothing ever held it).
    pub ready_at: f32,
    pub phase: AssetPhase,
    /// What holds it back the longest; None when ready.
    pub lock: Option<Lock>,
}

/// A strike's ground while it is on its way or firing.
#[derive(Debug, Clone, PartialEq)]
pub struct DangerZone {
    pub strike: u64,
    pub team: u8,
    pub asset: CommanderAsset,
    pub poly: Vec<(f32, f32)>,
    /// Not arrived yet: the ground is about to be hit.
    pub inbound: bool,
    pub hits_at: f32,
    pub ends_at: f32,
}

impl DangerZone {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        poly_contains(&self.poly, x, y)
    }
    /// The middle of the zone, for a label.
    pub fn centre(&self) -> (f32, f32) {
        let n = self.poly.len().max(1) as f32;
        let s = self.poly.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
        (s.0 / n, s.1 / n)
    }
}

/// Both teams' Commander calls, as logged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CommanderTracker {
    pub strikes: Vec<CommanderStrike>,
    pub next_id: u64,
}

impl CommanderTracker {
    /// Log a call; returns its id.
    pub fn call(&mut self, team: u8, asset: CommanderAsset, t: f32, x: f32, y: f32, heading: f32) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        self.strikes.push(CommanderStrike::new(id, team, asset, t, x, y, heading));
        id
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let n = self.strikes.len();
        self.strikes.retain(|s| s.id != id);
        self.strikes.len() != n
    }

    /// When `team` can call `asset` again, from the calls made up to `t`, and what holds it back longest.
    pub fn ready_at(&self, team: u8, asset: CommanderAsset, t: f32) -> (f32, Option<Lock>) {
        let mut best = (0.0f32, None);
        for s in self.strikes.iter().filter(|s| s.team == team && s.t <= t) {
            let lock = if s.asset == asset {
                Some((s.t + asset.cooldown_s(), Lock::Own))
            } else if s.asset.heavy() && asset.heavy() {
                Some((s.t + HEAVY_COOLDOWN_S, Lock::HeavyPool))
            } else if s.asset.fires() && asset.fires() {
                Some((s.t + ROTATION_S, Lock::Rotation))
            } else {
                None
            };
            if let Some((at, why)) = lock {
                if at > best.0 {
                    best = (at, Some(why));
                }
            }
        }
        if best.0 <= t {
            best.1 = None;
        }
        best
    }

    /// Every asset of `team` at match time `t`.
    pub fn status(&self, team: u8, t: f32) -> Vec<AssetStatus> {
        CommanderAsset::ALL
            .into_iter()
            .map(|asset| {
                let (ready_at, lock) = self.ready_at(team, asset, t);
                let last = self.strikes.iter().filter(|s| s.team == team && s.asset == asset && s.t <= t).max_by(|a, b| a.t.total_cmp(&b.t));
                let phase = match last {
                    Some(s) if t < s.hits_at() => AssetPhase::Inbound(s.hits_at() - t),
                    Some(s) if t < s.ends_at() => AssetPhase::Active(s.ends_at() - t),
                    _ if ready_at > t => AssetPhase::Cooling(ready_at - t),
                    _ => AssetPhase::Ready,
                };
                AssetStatus { asset, ready_at, phase, lock }
            })
            .collect()
    }

    /// The ground being hit or about to be at `t`, both teams.
    pub fn danger_zones(&self, t: f32) -> Vec<DangerZone> {
        self.strikes
            .iter()
            .filter(|s| s.t <= t && t < s.ends_at())
            .filter_map(|s| {
                Some(DangerZone { strike: s.id, team: s.team, asset: s.asset, poly: s.zone()?, inbound: t < s.hits_at(), hits_at: s.hits_at(), ends_at: s.ends_at() })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Outcome, Snapshot, VehicleLoss};

    fn session() -> Session {
        Session::new("t".into(), "L", "v", 1, [None, None], 0)
    }
    fn flag(t: f32, key: &str, state: FlagState) -> FlagEvent {
        FlagEvent { t, key: key.into(), state }
    }
    fn outcome(id: u64, t: f32, kind: OutcomeKind) -> Outcome {
        Outcome { id, t, kind, logged_at: 0, snapshot: Snapshot::default(), at: None, units: vec![] }
    }
    fn veh(name: &str, class: &str, tickets: Option<f32>) -> Vehicle {
        let mut j = serde_json::json!({"type": name, "rawType": format!("BP_{name}"), "vehType": class});
        if let Some(tk) = tickets {
            j["tickets"] = tk.into();
        }
        serde_json::from_value(j).unwrap()
    }
    fn est(s: &Session, rosters: [&[Vehicle]; 2], bleeds: bool, t: f32) -> TicketEstimate {
        TicketEstimate::compute(&TicketInputs { session: s, layer: None, rosters, start: [250.0, 250.0], bleeds }, t)
    }
    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn flag_caps_follow_the_ticket_rules() {
        let mut s = session();
        s.state.flag_events = vec![
            // the starting picture, not captures
            flag(0.0, "A/A", FlagState::Ours),
            flag(0.0, "E/E", FlagState::Theirs),
            // we take neutral B: +20
            flag(300.0, "B/B", FlagState::Ours),
            // E is neutralised: they lose 10
            flag(600.0, "E/E", FlagState::ConfirmedNeutral),
            // we capture E, which they held last: +50
            flag(900.0, "E/E", FlagState::Ours),
            // an active objective says nothing about who holds it
            flag(950.0, "A/A", FlagState::Active),
        ];
        let e = est(&s, [&[], &[]], false, 1200.0);
        assert!(near(e.friendly.parts.flags, 70.0) && near(e.enemy.parts.flags, -10.0), "{e:?}");
        assert!(near(e.friendly.left(), 320.0) && near(e.enemy.left(), 240.0));
        // they take B straight back from us: they +50, we -10
        s.state.flag_events.push(flag(1000.0, "B/B", FlagState::Theirs));
        let e = est(&s, [&[], &[]], false, 1200.0);
        assert!(near(e.friendly.parts.flags, 60.0) && near(e.enemy.parts.flags, 40.0), "{e:?}");
        // nothing after the viewed time counts
        let e = est(&s, [&[], &[]], false, 299.0);
        assert_eq!((e.friendly.delta(), e.enemy.delta()), (0.0, 0.0));
    }

    #[test]
    fn holding_more_flags_bleeds_the_enemy() {
        let mut s = session();
        s.state.flag_events = vec![flag(0.0, "A/A", FlagState::Ours), flag(0.0, "E/E", FlagState::Theirs), flag(300.0, "B/B", FlagState::Ours), flag(600.0, "E/E", FlagState::ConfirmedNeutral)];
        // 2 flags to 1 from 300 s, 2 to 0 from 600 s: they bleed from 300 s to 1200 s, 15 minutes at 1 a minute
        let e = est(&s, [&[], &[]], true, 1200.0);
        assert!(near(e.enemy.parts.bleed, -15.0) && near(e.friendly.parts.bleed, 0.0), "{e:?}");
        assert!(near(e.enemy.spread, 7.5));
        assert_eq!((e.enemy.bleed_per_min, e.friendly.bleed_per_min), (1.0, 0.0));
        // 250 - 10 (lost E) - 15 (bled) = 225 left, at 1 a minute
        assert!(near(e.enemy.left(), 225.0));
        assert!(near(e.enemy.minutes_to_zero().unwrap(), 225.0));
        assert_eq!(e.friendly.minutes_to_zero(), None, "we aren't bleeding");
        // no bleed in modes without it
        assert_eq!(est(&s, [&[], &[]], false, 1200.0).enemy.parts.bleed, 0.0);
        assert!(bleeds_in("RAAS") && bleeds_in("AAS") && !bleeds_in("Invasion") && !bleeds_in("Destruction"));
    }

    #[test]
    fn raas_copies_of_one_zone_are_one_flag() {
        let l: Layer = serde_json::from_str(
            r#"{"rawName":"L","name":"L","gamemode":"RAAS","variant":"v","slots":[
                {"id":"A","name":"A","x":0,"y":0,"points":[{"name":"Hill","x":100,"y":100}]},
                {"id":"B","name":"B","x":0,"y":0,"points":[{"name":"Hill","x":100,"y":100}]}]}"#,
        )
        .unwrap();
        let mut s = session();
        // set in one lane, neutralised in the other: one flag, so they lose 10 and we gain 50 once
        s.state.flag_events = vec![flag(0.0, "A/Hill", FlagState::Theirs), flag(100.0, "B/Hill", FlagState::ConfirmedNeutral), flag(200.0, "A/Hill", FlagState::Ours)];
        let e = TicketEstimate::compute(&TicketInputs { session: &s, layer: Some(&l), rosters: [&[], &[]], start: [200.0, 200.0], bleeds: false }, 300.0);
        assert!(near(e.friendly.parts.flags, 50.0) && near(e.enemy.parts.flags, -10.0), "{e:?}");
    }

    #[test]
    fn fob_vehicle_and_squad_losses_cost_tickets() {
        let mut s = session();
        let ours = [veh("M1A2", "MBT", Some(15.0))];
        let theirs = [veh("BTR-80", "APC", None), veh("T-90A", "MBT", Some(20.0))];
        // a roster loss with its cost: exact
        s.state.losses.push(VehicleLoss { team: 1, vehicle: "M1A2".into(), t: 100.0, tickets: 15.0, respawn_min: 15.0, outcome: Some(7) });
        s.state.outcomes = vec![
            // the same loss logged as an outcome: not counted twice
            outcome(7, 100.0, OutcomeKind::VehicleLost { side: Side::Mine, vehicle: Some("M1A2".into()), vclass: None }),
            // their BTR has no cost in the roster: the APC default of 8, plus or minus 4
            outcome(8, 200.0, OutcomeKind::VehicleLost { side: Side::Enemy, vehicle: Some("BP_BTR-80".into()), vclass: None }),
            // their T-90A by name: 20, exact
            outcome(9, 250.0, OutcomeKind::VehicleLost { side: Side::Enemy, vehicle: Some("T-90A".into()), vclass: None }),
            outcome(10, 300.0, OutcomeKind::FobLost { side: Side::Enemy }),
            outcome(11, 400.0, OutcomeKind::SquadLost { side: Side::Mine, label: "SQ2".into() }),
            outcome(12, 500.0, OutcomeKind::MatchResult { winner: Side::Mine, tickets_left: None }),
        ];
        let e = est(&s, [&ours, &theirs], false, 1000.0);
        assert!(near(e.friendly.parts.vehicles, -15.0) && near(e.friendly.parts.squads, -9.0), "{e:?}");
        assert!(near(e.friendly.spread, 4.0));
        // 8 + 20 = 28 in vehicles, 20 for the radio
        assert!(near(e.enemy.parts.vehicles, -28.0) && near(e.enemy.parts.fobs, -20.0), "{e:?}");
        assert!(near(e.enemy.spread, 4.0));
        assert!(near(e.enemy.left(), 202.0));
        assert_eq!(e.enemy.range(), (198.0, 206.0));
        // a vehicle off the roster with only a class: its class default
        s.state.outcomes.push(outcome(13, 600.0, OutcomeKind::VehicleLost { side: Side::Enemy, vehicle: None, vclass: Some("IFV".into()) }));
        assert!(near(est(&s, [&ours, &theirs], false, 1000.0).enemy.parts.vehicles, -38.0));
        // a loss logged before tickets were kept: from the roster
        s.state.losses.push(VehicleLoss { team: 2, vehicle: "T-90A".into(), t: 700.0, tickets: 0.0, respawn_min: 0.0, outcome: None });
        assert!(near(est(&s, [&ours, &theirs], false, 1000.0).enemy.parts.vehicles, -58.0));
    }

    #[test]
    fn team_two_reads_its_own_side() {
        let mut s = session();
        s.my_team = 2;
        s.state.losses.push(VehicleLoss { team: 2, vehicle: "X".into(), t: 10.0, tickets: 6.0, respawn_min: 0.0, outcome: None });
        let e = TicketEstimate::compute(&TicketInputs { session: &s, layer: None, rosters: [&[], &[]], start: [300.0, 200.0], bleeds: false }, 20.0);
        assert_eq!((e.friendly.start, e.enemy.start, e.friendly.left()), (200.0, 300.0, 194.0));
    }

    #[test]
    fn minutes_to_zero_divides_what_is_left_by_the_bleed() {
        let side = SideTickets { start: 90.0, parts: TicketParts { bleed: -30.0, ..Default::default() }, spread: 0.0, bleed_per_min: 1.0 };
        assert_eq!(side.minutes_to_zero(), Some(60.0));
        let gone = SideTickets { start: 10.0, parts: TicketParts { squads: -18.0, ..Default::default() }, ..Default::default() };
        assert_eq!(gone.minutes_to_zero(), Some(0.0));
    }

    #[test]
    fn a_squad_that_gets_there_first_takes_a_neutral_flag() {
        // 300 m at 5 m/s is 60 s; the enemy 600 m at 4 m/s is 150 s; capture takes 60 s, done at 120 s
        let r = CaptureRace::from_squads(Owner::Neutral, (0.0, 0.0), &[Squad { x: 300.0, y: 0.0, speed: 5.0, players: 6 }], &[Squad { x: 0.0, y: 600.0, speed: 4.0, players: 9 }]);
        assert_eq!((r.friendly_eta, r.enemy_eta), (Some(60.0), Some(150.0)));
        let v = r.evaluate();
        assert_eq!(v.verdict, RaceVerdict::Takes { side: Owner::Friendly, at: 120.0 });
        assert!(near(v.margin_s, 30.0) && !v.close);
    }

    #[test]
    fn an_enemy_flag_needs_neutralising_first() {
        // we arrive at 60 s and need 60 + 60 s, done at 180 s; they arrive back at 150 s: a fight from 150 s
        let r = CaptureRace { owner: Owner::Enemy, friendly_eta: Some(60.0), enemy_eta: Some(150.0), friendly_players: 6, enemy_players: 9 };
        let v = r.evaluate();
        assert_eq!(v.verdict, RaceVerdict::Contested { from: 150.0, lean: Owner::Enemy });
        assert!(near(v.margin_s, -30.0));
        // they don't come back: ours at 180 s
        let v = CaptureRace { enemy_eta: None, ..r }.evaluate();
        assert_eq!(v.verdict, RaceVerdict::Takes { side: Owner::Friendly, at: 180.0 });
        // nobody attacks it: they keep it
        assert_eq!(CaptureRace { friendly_eta: None, ..r }.evaluate().verdict, RaceVerdict::Holds(Owner::Enemy));
        assert_eq!(CaptureRace::default().evaluate().verdict, RaceVerdict::NoContest);
        // they finish at 125 s, we arrive at 130 s: theirs, but too close to call
        let v = CaptureRace { owner: Owner::Neutral, friendly_eta: Some(130.0), enemy_eta: Some(65.0), friendly_players: 3, enemy_players: 3 }.evaluate();
        assert_eq!(v.verdict, RaceVerdict::Takes { side: Owner::Enemy, at: 125.0 });
        assert!(v.close);
        assert!(side_eta(&[Squad { x: 0.0, y: 0.0, speed: 0.0, players: 9 }], (10.0, 0.0)).is_none(), "a squad that holds still never arrives");
    }

    #[test]
    fn squads_arriving_together_add_up() {
        let fr = [Squad { x: 100.0, y: 0.0, speed: 5.0, players: 4 }, Squad { x: 140.0, y: 0.0, speed: 5.0, players: 5 }, Squad { x: 1000.0, y: 0.0, speed: 5.0, players: 9 }];
        // 20 s and 28 s arrive together; 200 s doesn't
        assert_eq!(side_eta(&fr, (0.0, 0.0)), Some((20.0, 9)));
    }

    #[test]
    fn the_double_neutral_race_goes_to_the_first_capture() {
        // we are 120 s from their flag, they 150 s from ours: neutral at 180 s and 210 s, captured at
        // 240 s and 270 s. Both are neutral from 210 s before the first capture at 240 s.
        let d = double_neutral(Some(120.0), Some(150.0));
        assert_eq!((d.friendly_neutral_at, d.enemy_neutral_at, d.friendly_capture_at, d.enemy_capture_at), (Some(180.0), Some(210.0), Some(240.0), Some(270.0)));
        assert!(d.double && d.winner == Owner::Friendly && near(d.margin_s, 30.0));
        // they are 200 s out: neutral at 260 s, after ours is captured at 240 s, so never double neutral
        let d = double_neutral(Some(120.0), Some(200.0));
        assert!(!d.double && d.winner == Owner::Friendly && near(d.margin_s, 80.0));
        // 5 s apart is too close to call
        assert_eq!(double_neutral(Some(100.0), Some(95.0)).winner, Owner::Neutral);
        assert_eq!(double_neutral(None, Some(95.0)).winner, Owner::Enemy);
    }

    #[test]
    fn the_barrages_share_thirty_minutes_and_cas_fifteen() {
        let mut c = CommanderTracker::default();
        c.call(2, CommanderAsset::Artillery, 100.0, 0.0, 0.0, 0.0);
        // both barrages wait until 100 + 1800 = 1900 s
        assert_eq!(c.ready_at(2, CommanderAsset::Artillery, 500.0), (1900.0, Some(Lock::Own)));
        assert_eq!(c.ready_at(2, CommanderAsset::CreepingBarrage, 500.0), (1900.0, Some(Lock::HeavyPool)));
        // the air strike waits out the rotation: 100 + 900 = 1000 s
        assert_eq!(c.ready_at(2, CommanderAsset::Cas, 500.0), (1000.0, Some(Lock::Rotation)));
        // the UAV only watches, so nothing holds it
        assert_eq!(c.ready_at(2, CommanderAsset::Uav, 500.0), (0.0, None));
        // the other team's calls are theirs alone
        assert_eq!(c.ready_at(1, CommanderAsset::Artillery, 500.0), (0.0, None));
        // a call made after the viewed time doesn't count yet
        assert_eq!(c.ready_at(2, CommanderAsset::Artillery, 50.0), (0.0, None));
        // CAS at 1000 s: CAS again at 1900 s, and the barrages until 1900 s either way
        c.call(2, CommanderAsset::Cas, 1000.0, 0.0, 0.0, 0.0);
        assert_eq!(c.ready_at(2, CommanderAsset::Cas, 1200.0), (1900.0, Some(Lock::Own)));
        // past it, the time it came free stays and nothing holds it
        assert_eq!(c.ready_at(2, CommanderAsset::Artillery, 1950.0), (1900.0, None));
        // a UAV at 2000 s: ready again at 2600 s, holding nothing else back
        c.call(2, CommanderAsset::Uav, 2000.0, 0.0, 0.0, 0.0);
        assert_eq!(c.ready_at(2, CommanderAsset::Uav, 2100.0).0, 2600.0);
        assert_eq!(c.ready_at(2, CommanderAsset::Cas, 2100.0), (1900.0, None));
    }

    #[test]
    fn status_walks_through_inbound_active_cooling_ready() {
        let mut c = CommanderTracker::default();
        c.call(1, CommanderAsset::Cas, 100.0, 0.0, 0.0, 0.0);
        let cas = |t: f32| c.status(1, t).into_iter().find(|s| s.asset == CommanderAsset::Cas).unwrap().phase;
        // arrives at 135 s, strafes until 145 s, ready at 1000 s
        assert_eq!(cas(110.0), AssetPhase::Inbound(25.0));
        assert_eq!(cas(140.0), AssetPhase::Active(5.0));
        assert_eq!(cas(400.0), AssetPhase::Cooling(600.0));
        assert_eq!(cas(1000.0), AssetPhase::Ready);
        let st = c.status(1, 400.0);
        assert_eq!(st.len(), 4);
        assert_eq!(st.iter().find(|s| s.asset == CommanderAsset::Artillery).unwrap().phase, AssetPhase::Cooling(600.0));
    }

    #[test]
    fn danger_zones_have_the_cited_shapes_and_times() {
        let mut c = CommanderTracker::default();
        c.call(2, CommanderAsset::Artillery, 100.0, 1000.0, 1000.0, 0.0);
        c.call(2, CommanderAsset::Cas, 100.0, 500.0, 500.0, 0.0);
        c.call(1, CommanderAsset::CreepingBarrage, 100.0, 0.0, 0.0, std::f32::consts::FRAC_PI_2);
        c.call(1, CommanderAsset::Uav, 100.0, 0.0, 0.0, 0.0);
        let z = c.danger_zones(120.0);
        assert_eq!(z.len(), 3, "the UAV has no danger zone");
        assert!(z.iter().all(|z| z.inbound));
        let arty = &z[0];
        // 150 m across: every corner 75 m from the aim point
        assert!(arty.poly.iter().all(|p| near((p.0 - 1000.0).hypot(p.1 - 1000.0), 75.0)));
        assert!(arty.contains(1070.0, 1000.0) && !arty.contains(1080.0, 1000.0));
        assert!(near(arty.centre().0, 1000.0) && near(arty.centre().1, 1000.0));
        // the strip runs east, 75 m each side of the aim point and 15 m wide each way
        let cas = &z[1];
        assert!(cas.contains(570.0, 510.0) && !cas.contains(580.0, 500.0) && !cas.contains(500.0, 520.0));
        // the creeping barrage runs 300 m south from the aim point, 75 m either side
        let creep = &z[2];
        assert!(creep.contains(70.0, 290.0) && creep.contains(-70.0, 10.0));
        assert!(!creep.contains(0.0, -10.0) && !creep.contains(0.0, 310.0) && !creep.contains(80.0, 150.0));
        // CAS hits at 135 s and is gone at 145 s; the barrages hit at 160 s and stop at 220 s
        let at = |t: f32| c.danger_zones(t).iter().map(|z| (z.asset, z.inbound)).collect::<Vec<_>>();
        assert_eq!(at(140.0), [(CommanderAsset::Artillery, true), (CommanderAsset::Cas, false), (CommanderAsset::CreepingBarrage, true)]);
        assert_eq!(at(160.0), [(CommanderAsset::Artillery, false), (CommanderAsset::CreepingBarrage, false)]);
        assert!(at(220.0).is_empty() && at(99.0).is_empty());
    }

    #[test]
    fn strikes_save_and_partial_ones_load() {
        let mut c = CommanderTracker::default();
        c.call(2, CommanderAsset::CreepingBarrage, 10.0, 1.0, 2.0, 0.5);
        let back: CommanderTracker = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        let s: CommanderStrike = serde_json::from_str(r#"{"asset":"cas","t":30}"#).unwrap();
        assert_eq!((s.asset, s.t, s.team, s.heading, s.note.as_str()), (CommanderAsset::Cas, 30.0, 0, 0.0, ""));
        let empty: CommanderTracker = serde_json::from_str("{}").unwrap();
        assert!(empty.strikes.is_empty());
        assert!(c.remove(1) && !c.remove(1));
    }
}
