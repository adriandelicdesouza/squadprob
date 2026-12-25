//! After-action review: a match read back from what was logged. Contacts per minute, how the flags
//! went, the moments that turned it, how long each FOB and HAB stood, and how fresh the intel was.
//!
//! Everything here comes from the session's marks, flag events and outcomes, never from the game. It
//! says what was *logged*: a fight nobody marked is not on the timeline, and an enemy FOB "stood" from
//! when it was marked, not from when it was built.

use crate::data::Layer;
use crate::flags;
use crate::session::{fmt_clock, FlagState, FriendlyKind, Mark, MarkId, MarkKind, OutcomeKind, Session, Side, MATCH_LIMIT_S};
use crate::vehicles::is_heavy;
use std::collections::HashMap;

/// Width of one timeline bucket (s): contacts are counted per minute.
pub const BUCKET_S: f32 = 60.0;

/// A minute counts as a contact spike when it holds at least this many contacts... A guess, tuned by eye
/// so that two scattered sightings are not a "spike".
const SPIKE_MIN: u32 = 3;
/// ...and at least this many times the match's average minute. Also a guess.
const SPIKE_RATIO: f32 = 2.0;
/// The most contact spikes listed: the busiest ones.
const MAX_SPIKES: usize = 5;
/// A mark that ended and an outcome logged this close together (s) are the same event, as in
/// `vehicles::SAME_LOSS_S`.
const SAME_EVENT_S: f32 = 60.0;
/// Intel marked this recently (s) counts as fresh. A guess: about how long a squad stays put.
pub const FRESH_S: f32 = 300.0;

/// One minute of the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct Bucket {
    /// Match time the bucket starts (s).
    pub t0: f32,
    /// Enemy contacts marked in it, by head count (`Mark::count`).
    pub contacts: u32,
    /// `contacts` over the busiest minute's, 0..1.
    pub intensity: f32,
    /// Flags held at the end of the minute: (ours - theirs) / (ours + theirs), -1..+1, 0 when nobody
    /// holds a marked flag. Only flags that were marked count, not the ones they imply.
    pub momentum: f32,
    pub ours: u32,
    pub theirs: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MomentKind {
    FlagFlip,
    FobLost,
    HabLost,
    HeavyKill,
    ContactSpike,
}

impl MomentKind {
    pub fn label(self) -> &'static str {
        match self {
            MomentKind::FlagFlip => "Flag",
            MomentKind::FobLost => "FOB lost",
            MomentKind::HabLost => "HAB lost",
            MomentKind::HeavyKill => "Armour",
            MomentKind::ContactSpike => "Contact spike",
        }
    }
}

/// A turning point of the match.
#[derive(Debug, Clone, PartialEq)]
pub struct Moment {
    pub t: f32,
    pub kind: MomentKind,
    /// The side it went well for; None for a contact spike, which is nobody's.
    pub side: Option<Side>,
    /// Where it happened (world metres), when known.
    pub at: Option<(f32, f32)>,
    /// `at` as a grid reference, empty when unknown.
    pub grid: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnKind {
    Fob,
    Hab,
}

impl SpawnKind {
    pub fn label(self) -> &'static str {
        match self {
            SpawnKind::Fob => "FOB",
            SpawnKind::Hab => "HAB",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// Still up at the end of the review.
    Standing,
    Destroyed,
    /// One of ours that we dug down or moved (`Mark::removed`).
    TakenDown,
}

impl Fate {
    pub fn label(self) -> &'static str {
        match self {
            Fate::Standing => "Standing",
            Fate::Destroyed => "Destroyed",
            Fate::TakenDown => "Taken down",
        }
    }
}

/// How long one FOB or HAB stood.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnLife {
    pub id: MarkId,
    pub kind: SpawnKind,
    /// Whose it was.
    pub side: Side,
    pub x: f32,
    pub y: f32,
    pub grid: String,
    /// When it was marked (s). For an enemy one that is when it was found, so it stood at least this long.
    pub placed: f32,
    /// When it went, if it did before the end of the review.
    pub end: Option<f32>,
    pub fate: Fate,
    /// Seconds from `placed` to `end`, or to the end of the review while it stands.
    pub life: f32,
}

/// How much was marked and how old it was.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Intel {
    /// Every mark in the review.
    pub marks: usize,
    /// Marks about the enemy (everything but our own units and cleared areas).
    pub enemy: usize,
    /// Marks by kind, in `MarkKind::ALL` order, kinds with none left out.
    pub by_kind: Vec<(MarkKind, usize)>,
    /// Enemy marks still standing at the end of the review.
    pub standing: usize,
    /// Their average age at the end of the review (s); None with nothing standing.
    pub avg_age: Option<f32>,
    /// Enemy marks made in the last `FRESH_S`.
    pub fresh: usize,
    /// Enemy marks per minute over the review.
    pub per_min: f32,
    /// The longest stretch without a new enemy mark (start, end), from the first enemy mark on.
    pub longest_gap: Option<(f32, f32)>,
}

/// The whole review.
#[derive(Debug, Clone, PartialEq)]
pub struct AarSummary {
    /// The match or layer name.
    pub title: String,
    pub layer: String,
    /// Match time the review runs to (s); 0 when nothing was logged.
    pub end: f32,
    pub buckets: Vec<Bucket>,
    /// Turning points in time order.
    pub moments: Vec<Moment>,
    /// FOBs and HABs in the order they were marked.
    pub spawns: Vec<SpawnLife>,
    pub intel: Intel,
}

impl AarSummary {
    /// Nothing was logged: no marks, no flags, no outcomes.
    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty() && self.moments.is_empty() && self.spawns.is_empty() && self.intel.marks == 0
    }
    /// The busiest minute: (start, contacts).
    pub fn peak(&self) -> Option<(f32, u32)> {
        self.buckets.iter().filter(|b| b.contacts > 0).max_by(|a, b| a.contacts.cmp(&b.contacts).then(b.t0.total_cmp(&a.t0))).map(|b| (b.t0, b.contacts))
    }
    /// Average life (s) of the FOBs and HABs of `side` that went before the end.
    pub fn avg_life(&self, side: Side) -> Option<f32> {
        let ended: Vec<f32> = self.spawns.iter().filter(|s| s.side == side && s.fate != Fate::Standing).map(|s| s.life).collect();
        (!ended.is_empty()).then(|| ended.iter().sum::<f32>() / ended.len() as f32)
    }
}

/// Grid reference like "C4-7": the 300 m square, then the 100 m keypad. The same as the app's
/// `style::grid_ref`, which core can't reach.
pub fn grid_ref(x: f32, y: f32) -> String {
    if !(x >= 0.0 && y >= 0.0) {
        return String::new();
    }
    let mut col = (x / 300.0) as usize;
    let mut letters = String::new();
    loop {
        letters.insert(0, (b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    let row = (y / 300.0) as usize + 1;
    let kx = ((x % 300.0) / 100.0) as usize;
    let ky = ((y % 300.0) / 100.0) as usize;
    format!("{letters}{row}-{}", 7 - ky * 3 + kx)
}

/// The review of the whole session as logged.
pub fn build_aar_summary(session: &Session, layer: &Layer) -> AarSummary {
    build_aar_summary_at(session, layer, None)
}

/// The review up to match time `until` (a live review at the viewed time): later marks, flags and
/// outcomes are left out, and what went later still stands. None reviews everything.
pub fn build_aar_summary_at(session: &Session, layer: &Layer, until: Option<f32>) -> AarSummary {
    let lim = until.unwrap_or(f32::INFINITY);
    let st = &session.state;
    let marks: Vec<&Mark> = st.marks.iter().filter(|m| m.t <= lim).collect();
    let ended = |e: Option<f32>| e.filter(|e| *e <= lim);
    let mut end = 0f32;
    for m in &marks {
        end = end.max(m.t).max(ended(m.end).unwrap_or(0.0));
    }
    for e in st.flag_events.iter().filter(|e| e.t <= lim) {
        end = end.max(e.t);
    }
    for o in st.outcomes.iter().filter(|o| o.t <= lim) {
        end = end.max(o.t);
    }
    // a stopped clock reads the match's last moment; a live review runs to the viewed time
    end = end.max(session.clock.offset.min(lim));
    if let Some(u) = until {
        end = end.max(u);
    }
    let end = end.clamp(0.0, MATCH_LIMIT_S);
    let zones = Zones::of(layer);
    let mut moments = Vec::new();
    let buckets = timeline(&marks, session, &zones, end, lim);
    flag_moments(session, &zones, lim, &mut moments);
    let spawns = spawn_lives(&marks, end, lim);
    spawn_moments(&spawns, session, lim, &mut moments);
    armour_moments(&marks, session, lim, &mut moments);
    spike_moments(&marks, &buckets, &mut moments);
    moments.sort_by(|a, b| a.t.total_cmp(&b.t));
    let intel = intel(&marks, end, lim);
    let title = if session.name.trim().is_empty() { layer.name.clone() } else { session.name.clone() };
    AarSummary { title, layer: layer.name.clone(), end, buckets, moments, spawns, intel }
}

/// The layer's capture zones, each once however many lanes list it (`flags::places`). A flag key the
/// layer doesn't know is a zone of its own, so nothing logged is dropped.
#[derive(Clone)]
struct Zones {
    of_key: HashMap<String, usize>,
    names: Vec<String>,
    at: Vec<Option<(f32, f32)>>,
}

impl Zones {
    fn of(layer: &Layer) -> Zones {
        let mut z = Zones { of_key: HashMap::new(), names: Vec::new(), at: Vec::new() };
        for copies in flags::places(layer) {
            let i = z.names.len();
            let (s0, p0) = copies[0];
            let p = &layer.slots[s0].points[p0];
            z.names.push(p.name.clone());
            z.at.push(Some((p.x, p.y)));
            for (s, p) in copies {
                z.of_key.insert(crate::session::point_key(&layer.slots[s].id, &layer.slots[s].points[p].name), i);
            }
        }
        z
    }
    fn zone(&mut self, key: &str) -> usize {
        if let Some(&i) = self.of_key.get(key) {
            return i;
        }
        let i = self.names.len();
        self.names.push(key.rsplit('/').next().unwrap_or(key).to_string());
        self.at.push(None);
        self.of_key.insert(key.to_string(), i);
        i
    }
}

/// Every flag event up to `lim` as (time, zone, state), in time order. An event on any copy of a zone
/// sets the whole zone, as `flags::flag_events` does.
fn zone_events(session: &Session, zones: &mut Zones, lim: f32) -> Vec<(f32, usize, FlagState)> {
    let mut evs: Vec<_> = session.state.flag_events.iter().filter(|e| e.t <= lim).collect();
    evs.sort_by(|a, b| a.t.total_cmp(&b.t));
    evs.into_iter().map(|e| (e.t, zones.zone(&e.key), e.state)).collect()
}

fn timeline(marks: &[&Mark], session: &Session, zones: &Zones, end: f32, lim: f32) -> Vec<Bucket> {
    if end <= 0.0 && marks.is_empty() && session.state.flag_events.iter().all(|e| e.t > lim) {
        return Vec::new();
    }
    let n = ((end / BUCKET_S).ceil() as usize).max(1);
    let mut buckets: Vec<Bucket> = (0..n).map(|i| Bucket { t0: i as f32 * BUCKET_S, contacts: 0, intensity: 0.0, momentum: 0.0, ours: 0, theirs: 0 }).collect();
    for m in marks.iter().filter(|m| m.kind.is_contact()) {
        let i = ((m.t.max(0.0) / BUCKET_S) as usize).min(n - 1);
        buckets[i].contacts += m.count;
    }
    let peak = buckets.iter().map(|b| b.contacts).max().unwrap_or(0);
    let mut zones = zones.clone();
    let evs = zone_events(session, &mut zones, lim);
    let mut state: Vec<FlagState> = vec![FlagState::Neutral; zones.names.len()];
    let mut next = 0;
    for b in &mut buckets {
        if peak > 0 {
            b.intensity = b.contacts as f32 / peak as f32;
        }
        let close = (b.t0 + BUCKET_S).min(end.max(b.t0));
        while next < evs.len() && evs[next].0 <= close {
            state[evs[next].1] = evs[next].2;
            next += 1;
        }
        b.ours = state.iter().filter(|s| **s == FlagState::Ours).count() as u32;
        b.theirs = state.iter().filter(|s| **s == FlagState::Theirs).count() as u32;
        if b.ours + b.theirs > 0 {
            b.momentum = (b.ours as f32 - b.theirs as f32) / (b.ours + b.theirs) as f32;
        }
    }
    buckets
}

/// A flag that became ours or theirs.
fn flag_moments(session: &Session, zones: &Zones, lim: f32, out: &mut Vec<Moment>) {
    let mut zones = zones.clone();
    let evs = zone_events(session, &mut zones, lim);
    let mut state: Vec<FlagState> = vec![FlagState::Neutral; zones.names.len()];
    for (t, z, s) in evs {
        let was = std::mem::replace(&mut state[z], s);
        if was == s || !matches!(s, FlagState::Ours | FlagState::Theirs) {
            continue;
        }
        let name = &zones.names[z];
        let (side, text) = match (s, was) {
            (FlagState::Ours, FlagState::Theirs) => (Side::Mine, format!("Retook {name}")),
            (FlagState::Ours, _) => (Side::Mine, format!("Took {name}")),
            (_, FlagState::Ours) => (Side::Enemy, format!("Lost {name}")),
            _ => (Side::Enemy, format!("Enemy holds {name}")),
        };
        out.push(moment(t, MomentKind::FlagFlip, Some(side), zones.at[z], text));
    }
}

fn moment(t: f32, kind: MomentKind, side: Option<Side>, at: Option<(f32, f32)>, text: String) -> Moment {
    let grid = at.map(|(x, y)| grid_ref(x, y)).unwrap_or_default();
    Moment { t, kind, side, at, grid, text }
}

/// Whose FOB or HAB a mark is, if it is one. Our own are `Friendly` marks; a FOB or HAB mark with a
/// friendly kind on it is drawn as ours too (`style::mark_palette`).
fn spawn_of(m: &Mark) -> Option<(SpawnKind, Side)> {
    let ours = matches!(m.friendly, Some(FriendlyKind::Fob | FriendlyKind::Hab | FriendlyKind::Rally));
    match (m.kind, m.friendly) {
        (MarkKind::Friendly, Some(FriendlyKind::Fob)) => Some((SpawnKind::Fob, Side::Mine)),
        (MarkKind::Friendly, Some(FriendlyKind::Hab)) => Some((SpawnKind::Hab, Side::Mine)),
        (MarkKind::Fob, _) => Some((SpawnKind::Fob, if ours { Side::Mine } else { Side::Enemy })),
        (MarkKind::Hab, _) => Some((SpawnKind::Hab, if ours { Side::Mine } else { Side::Enemy })),
        _ => None,
    }
}

fn spawn_lives(marks: &[&Mark], end: f32, lim: f32) -> Vec<SpawnLife> {
    let mut out: Vec<SpawnLife> = marks
        .iter()
        .filter_map(|m| {
            let (kind, side) = spawn_of(m)?;
            let gone = m.end.filter(|e| *e <= lim);
            let fate = match gone {
                None => Fate::Standing,
                Some(_) if side == Side::Mine && m.removed => Fate::TakenDown,
                Some(_) => Fate::Destroyed,
            };
            let life = (gone.unwrap_or(end) - m.t).max(0.0);
            Some(SpawnLife { id: m.id, kind, side, x: m.x, y: m.y, grid: grid_ref(m.x, m.y), placed: m.t, end: gone, fate, life })
        })
        .collect();
    out.sort_by(|a, b| a.placed.total_cmp(&b.placed).then(a.id.cmp(&b.id)));
    out
}

/// FOBs and HABs destroyed, from the marks and from FOB losses logged as outcomes. A logged loss
/// close to a destroyed FOB mark of the same side is that FOB, not a second one.
fn spawn_moments(spawns: &[SpawnLife], session: &Session, lim: f32, out: &mut Vec<Moment>) {
    let mut fob_ends: Vec<(f32, Side)> = Vec::new();
    for s in spawns.iter().filter(|s| s.fate == Fate::Destroyed) {
        let t = s.end.unwrap_or(s.placed);
        let kind = if s.kind == SpawnKind::Fob { MomentKind::FobLost } else { MomentKind::HabLost };
        let text = match s.side {
            Side::Mine => format!("Our {} destroyed after {}", s.kind.label(), fmt_clock(s.life)),
            Side::Enemy => format!("Enemy {} destroyed", s.kind.label()),
        };
        if s.kind == SpawnKind::Fob {
            fob_ends.push((t, s.side));
        }
        out.push(moment(t, kind, Some(other(s.side)), Some((s.x, s.y)), text));
    }
    for o in session.state.outcomes.iter().filter(|o| o.t <= lim) {
        let OutcomeKind::FobLost { side } = o.kind else { continue };
        if let Some(i) = fob_ends.iter().position(|(t, s)| *s == side && (t - o.t).abs() <= SAME_EVENT_S) {
            fob_ends.remove(i);
            continue;
        }
        let text = match side {
            Side::Mine => "Our FOB lost".to_string(),
            Side::Enemy => "Enemy FOB destroyed".to_string(),
        };
        out.push(moment(o.t, MomentKind::FobLost, Some(other(side)), o.at, text));
    }
}

fn other(s: Side) -> Side {
    match s {
        Side::Mine => Side::Enemy,
        Side::Enemy => Side::Mine,
    }
}

/// Tanks, IFVs and gun carriers lost (`vehicles::is_heavy`): logged as outcomes, or an enemy heavy
/// vehicle mark that ended (destroyed). A mark and an outcome of one class close together are one kill.
fn armour_moments(marks: &[&Mark], session: &Session, lim: f32, out: &mut Vec<Moment>) {
    let mut kills: Vec<(f32, Side, String)> = Vec::new();
    for o in session.state.outcomes.iter().filter(|o| o.t <= lim) {
        let OutcomeKind::VehicleLost { side, vehicle, vclass } = &o.kind else { continue };
        let Some(class) = vclass.as_deref().filter(|c| is_heavy(c)) else { continue };
        let what = vehicle.clone().unwrap_or_else(|| class.to_string());
        let text = match side {
            Side::Mine => format!("Lost our {what}"),
            Side::Enemy => format!("Killed enemy {what}"),
        };
        kills.push((o.t, *side, class.to_string()));
        out.push(moment(o.t, MomentKind::HeavyKill, Some(other(*side)), o.at, text));
    }
    for m in marks.iter().filter(|m| m.kind == MarkKind::Vehicle) {
        let (Some(e), Some(class)) = (m.end.filter(|e| *e <= lim), m.vclass.as_deref().filter(|c| is_heavy(c))) else { continue };
        if kills.iter().any(|(t, s, c)| *s == Side::Enemy && c == class && (t - e).abs() <= SAME_EVENT_S) {
            continue;
        }
        let what = m.vehicle.clone().unwrap_or_else(|| class.to_string());
        out.push(moment(e, MomentKind::HeavyKill, Some(Side::Mine), Some((m.x, m.y)), format!("Killed enemy {what}")));
    }
}

/// The busiest minutes: at least `SPIKE_MIN` contacts, `SPIKE_RATIO` times the average minute, and
/// busier than the minute before (so a long fight is one spike, at its start).
fn spike_moments(marks: &[&Mark], buckets: &[Bucket], out: &mut Vec<Moment>) {
    if buckets.is_empty() {
        return;
    }
    let mean = buckets.iter().map(|b| b.contacts).sum::<u32>() as f32 / buckets.len() as f32;
    let mut spikes: Vec<usize> = (0..buckets.len())
        .filter(|&i| {
            let c = buckets[i].contacts;
            let before = if i > 0 { buckets[i - 1].contacts } else { 0 };
            let after = buckets.get(i + 1).map_or(0, |b| b.contacts);
            c >= SPIKE_MIN && c as f32 >= SPIKE_RATIO * mean && c > before && c >= after
        })
        .collect();
    spikes.sort_by(|&a, &b| buckets[b].contacts.cmp(&buckets[a].contacts).then(a.cmp(&b)));
    spikes.truncate(MAX_SPIKES);
    for i in spikes {
        let b = &buckets[i];
        // where the minute's contacts were, weighted by head count; when it peaked, its first mark
        let inside: Vec<&&Mark> = marks.iter().filter(|m| m.kind.is_contact() && ((m.t.max(0.0) / BUCKET_S) as usize).min(buckets.len() - 1) == i).collect();
        let n: f32 = inside.iter().map(|m| m.count as f32).sum();
        let at = (n > 0.0).then(|| (inside.iter().map(|m| m.x * m.count as f32).sum::<f32>() / n, inside.iter().map(|m| m.y * m.count as f32).sum::<f32>() / n));
        let t = inside.iter().map(|m| m.t).fold(f32::INFINITY, f32::min);
        let t = if t.is_finite() { t } else { b.t0 };
        out.push(moment(t, MomentKind::ContactSpike, None, at, format!("{} contacts in a minute", b.contacts)));
    }
}

fn intel(marks: &[&Mark], end: f32, lim: f32) -> Intel {
    let mut i = Intel { marks: marks.len(), ..Default::default() };
    for k in MarkKind::ALL {
        let n = marks.iter().filter(|m| m.kind == k).count();
        if n > 0 {
            i.by_kind.push((k, n));
        }
    }
    let enemy: Vec<&&Mark> = marks.iter().filter(|m| !matches!(m.kind, MarkKind::Friendly | MarkKind::Cleared)).collect();
    i.enemy = enemy.len();
    let standing: Vec<f32> = enemy.iter().filter(|m| m.end.is_none_or(|e| e > end.min(lim))).map(|m| (end - m.t).max(0.0)).collect();
    i.standing = standing.len();
    i.avg_age = (!standing.is_empty()).then(|| standing.iter().sum::<f32>() / standing.len() as f32);
    i.fresh = enemy.iter().filter(|m| end - m.t <= FRESH_S).count();
    if end > 0.0 {
        i.per_min = enemy.len() as f32 / (end / 60.0);
    }
    let mut ts: Vec<f32> = enemy.iter().map(|m| m.t.max(0.0)).collect();
    ts.sort_by(f32::total_cmp);
    ts.push(end);
    for w in ts.windows(2) {
        if w[1] - w[0] > i.longest_gap.map_or(0.0, |(a, b)| b - a) {
            i.longest_gap = Some((w[0], w[1]));
        }
    }
    i
}

/// The review as Markdown, to paste into a chat or a document.
pub fn format_aar_markdown(s: &AarSummary) -> String {
    let mut o = format!("# After-action review: {}\n\n", s.title);
    if s.title != s.layer && !s.layer.is_empty() {
        o += &format!("Layer: {}  \n", s.layer);
    }
    o += &format!("Reviewed to: {}\n\n", fmt_clock(s.end));
    if s.is_empty() {
        o += "Nothing was logged yet.\n";
        return o;
    }
    o += "## Timeline\n\n";
    let contacts: u32 = s.buckets.iter().map(|b| b.contacts).sum();
    o += &format!("- Contacts marked: {contacts}\n");
    if let Some((t, n)) = s.peak() {
        o += &format!("- Busiest minute: {} ({n} contacts)\n", fmt_clock(t));
    }
    if let Some(b) = s.buckets.last() {
        o += &format!("- Flags at the end: {} ours, {} theirs (momentum {:+.2})\n", b.ours, b.theirs, b.momentum);
    }
    o += "\n## Key moments\n\n";
    if s.moments.is_empty() {
        o += "None found.\n";
    } else {
        o += "| Time | Grid | What happened |\n|---|---|---|\n";
        for m in &s.moments {
            o += &format!("| {} | {} | {} |\n", fmt_clock(m.t), m.grid, m.text);
        }
    }
    o += "\n## FOBs and HABs\n\n";
    if s.spawns.is_empty() {
        o += "None marked.\n";
    } else {
        o += "| Side | Kind | Grid | Marked | Stood for | Fate |\n|---|---|---|---|---|---|\n";
        for p in &s.spawns {
            let side = if p.side == Side::Mine { "Ours" } else { "Enemy" };
            let stood = if p.fate == Fate::Standing { format!("{} so far", fmt_clock(p.life)) } else { fmt_clock(p.life) };
            o += &format!("| {side} | {} | {} | {} | {stood} | {} |\n", p.kind.label(), p.grid, fmt_clock(p.placed), p.fate.label());
        }
        for (side, who) in [(Side::Mine, "our"), (Side::Enemy, "enemy")] {
            if let Some(a) = s.avg_life(side) {
                o += &format!("\nAverage life of {who} FOBs and HABs that went: {}", fmt_clock(a));
            }
        }
        o += "\n\nAn enemy FOB or HAB counts from when it was marked, so it stood at least that long.\n";
    }
    o += "\n## Intel\n\n";
    let kinds: Vec<String> = s.intel.by_kind.iter().map(|(k, n)| format!("{} {n}", k.label())).collect();
    o += &format!("- Marks: {} ({})\n", s.intel.marks, kinds.join(", "));
    o += &format!("- About the enemy: {} ({:.1} a minute)\n", s.intel.enemy, s.intel.per_min);
    match s.intel.avg_age {
        Some(a) => o += &format!("- Still standing at the end: {}, on average {} old\n", s.intel.standing, fmt_clock(a)),
        None => o += "- Still standing at the end: none\n",
    }
    o += &format!("- Marked in the last {} minutes: {}\n", (FRESH_S / 60.0) as u32, s.intel.fresh);
    if let Some((a, b)) = s.intel.longest_gap {
        o += &format!("- Longest stretch without an enemy mark: {} ({} to {})\n", fmt_clock(b - a), fmt_clock(a), fmt_clock(b));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Lane, Point, Slot};
    use crate::session::{FlagEvent, Outcome, Snapshot};

    fn slot(id: &str, team: Option<u8>, x: f32, pts: &[(&str, f32)]) -> Slot {
        Slot {
            id: id.into(),
            order: 0,
            team,
            name: id.into(),
            x,
            y: 450.0,
            points: pts.iter().map(|(n, px)| Point { name: (*n).into(), x: *px, y: 450.0, r: 50.0, shapes: vec![] }).collect(),
        }
    }

    /// M1 - A - B - M2, and a RAAS-style copy: lane "south" lists A again as its own slot A'.
    fn layer() -> Layer {
        Layer {
            raw_name: "L".into(),
            name: "Test layer".into(),
            gamemode: "RAAS".into(),
            version: None,
            variant: "v".into(),
            team1: Default::default(),
            team2: Default::default(),
            slots: vec![
                slot("M1", Some(1), 0.0, &[("Main", 0.0)]),
                slot("A", None, 650.0, &[("Farm", 650.0)]),
                slot("A2", None, 650.0, &[("Farm", 650.0)]),
                slot("B", None, 1500.0, &[("Mill", 1500.0)]),
                slot("M2", Some(2), 3000.0, &[("Main", 3000.0)]),
            ],
            edges: vec![],
            lanes: vec![
                Lane { name: "north".into(), slots: vec!["M1".into(), "A".into(), "B".into(), "M2".into()] },
                Lane { name: "south".into(), slots: vec!["M1".into(), "A2".into(), "B".into(), "M2".into()] },
            ],
            protection_zones: vec![],
            no_deploy_zones: vec![],
            border: vec![],
            camera: None,
            units: Default::default(),
            default_units: Default::default(),
        }
    }

    fn session() -> Session {
        Session::new("s".into(), "L", "v", 1, [None, None], 0)
    }

    fn mark(id: MarkId, kind: MarkKind, x: f32, y: f32, t: f32) -> Mark {
        Mark::new(id, kind, x, y, t)
    }

    fn flag(t: f32, key: &str, state: FlagState) -> FlagEvent {
        FlagEvent { t, key: key.into(), state }
    }

    fn outcome(id: u64, t: f32, kind: OutcomeKind, at: Option<(f32, f32)>) -> Outcome {
        Outcome { id, t, kind, logged_at: 0, snapshot: Snapshot::default(), at, units: vec![] }
    }

    #[test]
    fn an_empty_session_has_an_empty_review() {
        let s = build_aar_summary(&session(), &layer());
        assert!(s.is_empty());
        assert_eq!((s.end, s.buckets.len(), s.moments.len(), s.spawns.len()), (0.0, 0, 0, 0));
        assert_eq!(s.intel, Intel::default());
        assert_eq!((s.peak(), s.avg_life(Side::Mine)), (None, None));
        assert_eq!(s.title, "Test layer");
        let md = format_aar_markdown(&s);
        assert!(md.contains("Nothing was logged yet."), "{md}");
        assert!(!md.contains("## Key moments"));
        // a layer with no flags at all (Jensen's Range) is fine too
        let mut bare = layer();
        bare.slots.clear();
        bare.lanes.clear();
        assert!(build_aar_summary(&session(), &bare).is_empty());
    }

    #[test]
    fn contacts_fall_in_their_minute_by_head_count() {
        let mut s = session();
        s.state.marks = vec![
            mark(1, MarkKind::Seen, 0.0, 0.0, 0.0),
            Mark { count: 4, ..mark(2, MarkKind::Seen, 0.0, 0.0, 59.9) },
            mark(3, MarkKind::Sound, 0.0, 0.0, 60.0),
            mark(4, MarkKind::Vehicle, 0.0, 0.0, 150.0),
            mark(5, MarkKind::Death, 0.0, 0.0, 179.0),
            // not contacts: our squad, a cleared area, a bearing, an impact
            mark(6, MarkKind::Friendly, 0.0, 0.0, 10.0),
            mark(7, MarkKind::Cleared, 0.0, 0.0, 10.0),
            mark(8, MarkKind::Bearing, 0.0, 0.0, 10.0),
            mark(9, MarkKind::Impact, 0.0, 0.0, 10.0),
        ];
        let r = build_aar_summary(&s, &layer());
        // the review runs to the last mark at 2:59, so three minutes
        assert_eq!(r.end, 179.0);
        let counts: Vec<u32> = r.buckets.iter().map(|b| b.contacts).collect();
        assert_eq!(counts, [5, 1, 2]);
        let t0: Vec<f32> = r.buckets.iter().map(|b| b.t0).collect();
        assert_eq!(t0, [0.0, 60.0, 120.0]);
        // intensity is against the busiest minute: 5/5, 1/5, 2/5
        let int: Vec<f32> = r.buckets.iter().map(|b| b.intensity).collect();
        assert_eq!(int, [1.0, 0.2, 0.4]);
        assert_eq!(r.peak(), Some((0.0, 5)));
    }

    #[test]
    fn a_stopped_clock_and_a_review_time_set_the_length() {
        let mut s = session();
        s.clock.offset = 600.0;
        s.state.marks.push(mark(1, MarkKind::Seen, 0.0, 0.0, 30.0));
        let r = build_aar_summary(&s, &layer());
        assert_eq!((r.end, r.buckets.len()), (600.0, 10));
        // reviewed at 2:00: the clock's later time is not reached yet, and a later mark is left out
        s.state.marks.push(mark(2, MarkKind::Seen, 0.0, 0.0, 300.0));
        let r = build_aar_summary_at(&s, &layer(), Some(120.0));
        assert_eq!((r.end, r.buckets.len(), r.intel.marks), (120.0, 2, 1));
        // nothing runs past Squad's two hour limit
        s.state.marks.push(mark(3, MarkKind::Seen, 0.0, 0.0, 9000.0));
        assert_eq!(build_aar_summary(&s, &layer()).end, MATCH_LIMIT_S);
    }

    #[test]
    fn momentum_counts_each_zone_once_at_the_end_of_its_minute() {
        let mut s = session();
        s.state.flag_events = vec![
            flag(10.0, "A/Farm", FlagState::Ours),
            // the same zone in the other lane: still one flag
            flag(20.0, "A2/Farm", FlagState::Ours),
            flag(70.0, "B/Mill", FlagState::Theirs),
            flag(130.0, "A/Farm", FlagState::Theirs),
            flag(200.0, "B/Mill", FlagState::Active),
        ];
        let r = build_aar_summary(&s, &layer());
        let m: Vec<(u32, u32, f32)> = r.buckets.iter().map(|b| (b.ours, b.theirs, b.momentum)).collect();
        // 0:00-1:00 Farm ours; 1:00-2:00 Farm ours, Mill theirs; 2:00-3:00 both theirs; 3:00-3:20 Mill contested
        assert_eq!(m, [(1, 0, 1.0), (1, 1, 0.0), (0, 2, -1.0), (0, 1, -1.0)]);
    }

    #[test]
    fn flag_flips_are_turning_points_with_their_grid() {
        let mut s = session();
        s.state.flag_events = vec![
            flag(10.0, "A/Farm", FlagState::Active),
            flag(40.0, "A/Farm", FlagState::Ours),
            // set again on its copy: no change, no moment
            flag(45.0, "A2/Farm", FlagState::Ours),
            flag(300.0, "A2/Farm", FlagState::Theirs),
            flag(400.0, "A/Farm", FlagState::Ours),
            flag(500.0, "B/Mill", FlagState::Theirs),
            // a key the layer doesn't know still shows, without a place
            flag(600.0, "X/Ghost", FlagState::Ours),
        ];
        let r = build_aar_summary(&s, &layer());
        let got: Vec<(f32, &str, Option<Side>, &str)> = r.moments.iter().map(|m| (m.t, m.text.as_str(), m.side, m.grid.as_str())).collect();
        // Farm is at (650, 450): column C, row 2, keypad 4 (see style::grid_ref's tests)
        assert_eq!(
            got,
            [
                (40.0, "Took Farm", Some(Side::Mine), "C2-4"),
                (300.0, "Lost Farm", Some(Side::Enemy), "C2-4"),
                (400.0, "Retook Farm", Some(Side::Mine), "C2-4"),
                (500.0, "Enemy holds Mill", Some(Side::Enemy), "F2-4"),
                (600.0, "Took Ghost", Some(Side::Mine), ""),
            ]
        );
        assert!(r.moments.iter().all(|m| m.kind == MomentKind::FlagFlip));
    }

    #[test]
    fn fob_and_hab_lifespans() {
        let mut s = session();
        let ours = |id, fk, t, end: Option<f32>, removed| Mark { friendly: Some(fk), end, removed, ..mark(id, MarkKind::Friendly, 650.0, 450.0, t) };
        s.state.marks = vec![
            // our FOB up at 1:00, destroyed at 11:00
            ours(1, FriendlyKind::Fob, 60.0, Some(660.0), false),
            // our HAB up at 2:00, dug down at 5:00
            ours(2, FriendlyKind::Hab, 120.0, Some(300.0), true),
            // an enemy FOB found at 4:00, destroyed at 9:00
            Mark { end: Some(540.0), ..mark(3, MarkKind::Fob, 1500.0, 450.0, 240.0) },
            // an enemy HAB found at 8:00, still up
            mark(4, MarkKind::Hab, 1500.0, 450.0, 480.0),
            // our squad is not a spawn
            ours(5, FriendlyKind::Squad, 0.0, Some(900.0), false),
        ];
        s.clock.offset = 1200.0;
        let r = build_aar_summary(&s, &layer());
        let got: Vec<(MarkId, SpawnKind, Side, Fate, f32)> = r.spawns.iter().map(|p| (p.id, p.kind, p.side, p.fate, p.life)).collect();
        assert_eq!(
            got,
            [
                (1, SpawnKind::Fob, Side::Mine, Fate::Destroyed, 600.0),
                (2, SpawnKind::Hab, Side::Mine, Fate::TakenDown, 180.0),
                (3, SpawnKind::Fob, Side::Enemy, Fate::Destroyed, 300.0),
                // stood from 8:00 to the end at 20:00
                (4, SpawnKind::Hab, Side::Enemy, Fate::Standing, 720.0),
            ]
        );
        assert_eq!(r.spawns[0].grid, "C2-4");
        // ours that went: (600 + 180) / 2; the enemy's: only the FOB went
        assert_eq!(r.avg_life(Side::Mine), Some(390.0));
        assert_eq!(r.avg_life(Side::Enemy), Some(300.0));
        // the destroyed ones are turning points, the dug-down HAB is not
        let lost: Vec<(f32, MomentKind, Option<Side>)> = r.moments.iter().map(|m| (m.t, m.kind, m.side)).collect();
        assert_eq!(lost, [(540.0, MomentKind::FobLost, Some(Side::Mine)), (660.0, MomentKind::FobLost, Some(Side::Enemy))]);
        assert_eq!(r.moments[1].text, "Our FOB destroyed after 10:00");
        // reviewed at 10:00 our FOB still stands, 9 minutes in
        let r = build_aar_summary_at(&s, &layer(), Some(600.0));
        let fob = r.spawns.iter().find(|p| p.id == 1).unwrap();
        assert_eq!((fob.fate, fob.end, fob.life), (Fate::Standing, None, 540.0));
        assert!(r.spawns.iter().all(|p| p.id != 4 || p.life == 120.0));
    }

    #[test]
    fn a_logged_fob_loss_next_to_a_destroyed_mark_is_one_moment() {
        let mut s = session();
        s.state.marks.push(Mark { friendly: Some(FriendlyKind::Fob), end: Some(600.0), ..mark(1, MarkKind::Friendly, 0.0, 0.0, 0.0) });
        s.state.outcomes.push(outcome(1, 630.0, OutcomeKind::FobLost { side: Side::Mine }, None));
        // a second loss, far from any mark, is its own
        s.state.outcomes.push(outcome(2, 1500.0, OutcomeKind::FobLost { side: Side::Mine }, Some((10.0, 10.0))));
        // and the enemy losing one at the same moment as ours is not ours
        s.state.outcomes.push(outcome(3, 610.0, OutcomeKind::FobLost { side: Side::Enemy }, None));
        let r = build_aar_summary(&s, &layer());
        let got: Vec<(f32, Option<Side>, &str)> = r.moments.iter().map(|m| (m.t, m.side, m.grid.as_str())).collect();
        assert_eq!(got, [(600.0, Some(Side::Enemy), "A1-7"), (610.0, Some(Side::Mine), ""), (1500.0, Some(Side::Enemy), "A1-7")]);
    }

    #[test]
    fn heavy_armour_kills_count_once_and_light_vehicles_not_at_all() {
        let mut s = session();
        let veh = |side, class: &str| OutcomeKind::VehicleLost { side, vehicle: None, vclass: Some(class.into()) };
        s.state.outcomes = vec![
            outcome(1, 300.0, veh(Side::Enemy, "MBT"), Some((650.0, 450.0))),
            outcome(2, 400.0, veh(Side::Mine, "IFV"), None),
            outcome(3, 500.0, veh(Side::Enemy, "LTV"), None),
            outcome(4, 550.0, OutcomeKind::VehicleLost { side: Side::Enemy, vehicle: Some("T-90A".into()), vclass: None }, None),
        ];
        s.state.marks = vec![
            // the MBT logged at 5:00 was also ended on the map: one kill
            Mark { vclass: Some("MBT".into()), end: Some(310.0), ..mark(1, MarkKind::Vehicle, 650.0, 450.0, 200.0) },
            // an enemy MGS ended on the map with no outcome: a kill of its own
            Mark { vclass: Some("MGS".into()), vehicle: Some("Stryker MGS".into()), end: Some(800.0), ..mark(2, MarkKind::Vehicle, 0.0, 0.0, 700.0) },
            // an APC ending is not heavy armour
            Mark { vclass: Some("APC".into()), end: Some(900.0), ..mark(3, MarkKind::Vehicle, 0.0, 0.0, 700.0) },
        ];
        let r = build_aar_summary(&s, &layer());
        let got: Vec<(f32, &str, Option<Side>)> = r.moments.iter().filter(|m| m.kind == MomentKind::HeavyKill).map(|m| (m.t, m.text.as_str(), m.side)).collect();
        assert_eq!(got, [(300.0, "Killed enemy MBT", Some(Side::Mine)), (400.0, "Lost our IFV", Some(Side::Enemy)), (800.0, "Killed enemy Stryker MGS", Some(Side::Mine))]);
    }

    #[test]
    fn contact_spikes_are_the_busy_minutes_with_where_they_were() {
        let mut s = session();
        // ten quiet minutes with one contact each, then 6 contacts in minute 5 and 4 in minute 6
        s.state.marks = (0..10).map(|i| mark(i, MarkKind::Sound, 0.0, 0.0, i as f32 * 60.0 + 5.0)).collect();
        s.state.marks.push(Mark { count: 2, ..mark(20, MarkKind::Seen, 900.0, 300.0, 310.0) });
        s.state.marks.push(Mark { count: 3, ..mark(21, MarkKind::Seen, 1200.0, 600.0, 320.0) });
        s.state.marks.push(Mark { count: 3, ..mark(22, MarkKind::Seen, 0.0, 0.0, 370.0) });
        let r = build_aar_summary(&s, &layer());
        assert_eq!(r.buckets[5].contacts, 6);
        assert_eq!(r.buckets[6].contacts, 4);
        // mean = (10 + 5 + 3) / 10 = 1.8, so 6 >= 3.6 is a spike; minute 6 follows a busier one
        let spikes: Vec<&Moment> = r.moments.iter().filter(|m| m.kind == MomentKind::ContactSpike).collect();
        assert_eq!(spikes.len(), 1);
        let m = spikes[0];
        // its first contact, at 5:05 (the quiet sound mark of that minute)
        assert_eq!((m.t, m.side, m.text.as_str()), (305.0, None, "6 contacts in a minute"));
        // weighted by head count: x = (0*1 + 900*2 + 1200*3) / 6 = 900, y = (0 + 600 + 1800) / 6 = 400
        assert_eq!(m.at, Some((900.0, 400.0)));
        // (900, 400): column D, row 2, the keypad's middle row at its left edge, so 4
        assert_eq!(m.grid, "D2-4");
        // a match that is busy throughout has no spike
        let mut flat = session();
        flat.state.marks = (0..10).map(|i| Mark { count: 5, ..mark(i, MarkKind::Seen, 0.0, 0.0, i as f32 * 60.0 + 30.0) }).collect();
        assert!(build_aar_summary(&flat, &layer()).moments.is_empty());
    }

    #[test]
    fn intel_counts_kinds_ages_and_gaps() {
        let mut s = session();
        s.state.marks = vec![
            mark(1, MarkKind::Seen, 0.0, 0.0, 0.0),
            mark(2, MarkKind::Seen, 0.0, 0.0, 120.0),
            Mark { end: Some(400.0), ..mark(3, MarkKind::Rally, 0.0, 0.0, 180.0) },
            mark(4, MarkKind::Sound, 0.0, 0.0, 540.0),
            mark(5, MarkKind::Friendly, 0.0, 0.0, 30.0),
            mark(6, MarkKind::Cleared, 0.0, 0.0, 30.0),
        ];
        s.clock.offset = 600.0;
        let r = build_aar_summary(&s, &layer());
        let i = &r.intel;
        assert_eq!((i.marks, i.enemy), (6, 4));
        assert_eq!(i.by_kind, [(MarkKind::Seen, 2), (MarkKind::Sound, 1), (MarkKind::Rally, 1), (MarkKind::Cleared, 1), (MarkKind::Friendly, 1)]);
        // standing at 10:00: the two sightings and the sound (the rally was burned); ages 600, 480, 60
        assert_eq!(i.standing, 3);
        assert_eq!(i.avg_age, Some(380.0));
        // marked from 5:00 on: the sound only
        assert_eq!(i.fresh, 1);
        assert_eq!(i.per_min, 0.4);
        // enemy marks at 0, 2:00, 3:00, 9:00, then the end at 10:00: the gap is 3:00 to 9:00
        assert_eq!(i.longest_gap, Some((180.0, 540.0)));
    }

    #[test]
    fn markdown_has_every_section() {
        let mut s = session();
        s.name = "Evening match".into();
        s.state.flag_events.push(flag(60.0, "A/Farm", FlagState::Ours));
        s.state.marks.push(mark(1, MarkKind::Seen, 650.0, 450.0, 30.0));
        s.state.marks.push(Mark { end: Some(240.0), ..mark(2, MarkKind::Fob, 650.0, 450.0, 120.0) });
        let md = format_aar_markdown(&build_aar_summary(&s, &layer()));
        for want in [
            "# After-action review: Evening match",
            "Layer: Test layer",
            "Reviewed to: 4:00",
            "- Contacts marked: 1",
            "- Busiest minute: 0:00 (1 contacts)",
            "- Flags at the end: 1 ours, 0 theirs (momentum +1.00)",
            "| 1:00 | C2-4 | Took Farm |",
            "| 4:00 | C2-4 | Enemy FOB destroyed |",
            "| Enemy | FOB | C2-4 | 2:00 | 2:00 | Destroyed |",
            "Average life of enemy FOBs and HABs that went: 2:00",
            "- Marks: 2 (Seen 1, FOB 1)",
            "- Still standing at the end: 1, on average 3:30 old",
            "- Longest stretch without an enemy mark: 2:00 (2:00 to 4:00)",
        ] {
            assert!(md.contains(want), "missing {want:?} in\n{md}");
        }
        assert!(md.is_ascii());
    }

    #[test]
    fn grid_refs_match_the_map_grid() {
        // the worked values of style::grid_ref's tests
        assert_eq!(grid_ref(10.0, 10.0), "A1-7");
        assert_eq!(grid_ref(250.0, 250.0), "A1-3");
        assert_eq!(grid_ref(650.0, 450.0), "C2-4");
        assert_eq!(grid_ref(860.0, 450.0), "C2-6");
        assert_eq!(grid_ref(26.0 * 300.0 + 1.0, 1.0), "AA1-7");
        assert_eq!(grid_ref(-1.0, 5.0), "");
        assert_eq!(grid_ref(f32::NAN, 5.0), "");
    }
}
