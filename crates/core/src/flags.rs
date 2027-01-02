//! Flag reasoning: which point of each cluster is live, which lanes are still possible, and where
//! the enemy is likely heading (objectives to attack and defend, and the lane corridor between them).

use crate::data::{Layer, Slot};
use crate::session::{point_key, EditState, FlagEvent, FlagState};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub x: f32,
    pub y: f32,
    pub w: f32,
}

#[derive(Debug, Clone)]
pub struct Route {
    pub pts: Vec<(f32, f32)>,
    pub w: f32,
}

/// The state of one slot (a flag cluster) given point states.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlotView {
    pub state: FlagState,
    /// Position of the live point if one is confirmed, else the cluster centre.
    pub x: f32,
    pub y: f32,
    /// Index of the confirmed point, if any.
    pub live: Option<usize>,
}

fn rank(s: FlagState) -> u8 {
    match s {
        FlagState::Active => 4,
        FlagState::Theirs => 3,
        FlagState::Ours => 2,
        FlagState::ConfirmedNeutral => 1,
        FlagState::Neutral => 0,
    }
}

pub fn slot_view(slot: &Slot, flags: &BTreeMap<String, FlagState>) -> SlotView {
    let mut best: Option<(usize, FlagState)> = None;
    for (i, p) in slot.points.iter().enumerate() {
        if let Some(&s) = flags.get(&point_key(&slot.id, &p.name)) {
            if s.confirms() && best.is_none_or(|(_, b)| rank(s) > rank(b)) {
                best = Some((i, s));
            }
        }
    }
    match best {
        Some((i, s)) => SlotView { state: s, x: slot.points[i].x, y: slot.points[i].y, live: Some(i) },
        None => SlotView { state: FlagState::Neutral, x: slot.x, y: slot.y, live: None },
    }
}

/// A point is ruled out when another point of its cluster is confirmed.
pub fn point_ruled_out(slot: &Slot, idx: usize, flags: &BTreeMap<String, FlagState>) -> bool {
    match slot_view(slot, flags).live {
        Some(l) => l != idx,
        None => false,
    }
}

/// The physical capture zones of a layer: each entry lists every (slot, point) that stands for the
/// same zone on the ground. RAAS layers repeat a zone in every lane that can use it (Manicouagan
/// RAAS lists Diefenbunker in four lanes), so one zone is often several points (#155).
pub fn places(layer: &Layer) -> Vec<Vec<(usize, usize)>> {
    let mut out: Vec<Vec<(usize, usize)>> = Vec::new();
    for (si, s) in layer.slots.iter().enumerate().filter(|(_, s)| s.team.is_none()) {
        for (pi, p) in s.points.iter().enumerate() {
            let same = |&(a, b): &(usize, usize)| {
                let q = &layer.slots[a].points[b];
                let d = (p.x - q.x).hypot(p.y - q.y);
                d < 5.0 || (d < 30.0 && p.name == q.name)
            };
            match out.iter_mut().find(|z| same(&z[0])) {
                Some(z) => z.push((si, pi)),
                None => out.push(vec![(si, pi)]),
            }
        }
    }
    out
}

/// The keys of every copy of the zone `key` names, itself included.
pub fn copies_of(layer: &Layer, key: &str) -> Vec<String> {
    let name = |&(s, p): &(usize, usize)| point_key(&layer.slots[s].id, &layer.slots[s].points[p].name);
    let zone = places(layer).into_iter().find(|z| z.iter().any(|c| name(c) == key));
    zone.map_or_else(|| vec![key.to_string()], |z| z.iter().map(name).collect())
}

/// The session's flag events with each one repeated for every copy of its zone, in time order.
pub fn flag_events(layer: &Layer, state: &EditState) -> Vec<FlagEvent> {
    if state.flag_events.is_empty() {
        return Vec::new();
    }
    let mut copies: HashMap<String, Vec<String>> = HashMap::new();
    for z in places(layer).iter().filter(|z| z.len() > 1) {
        let mut keys: Vec<String> = z.iter().map(|&(s, p)| point_key(&layer.slots[s].id, &layer.slots[s].points[p].name)).collect();
        keys.sort_unstable();
        keys.dedup();
        for k in &keys {
            copies.insert(k.clone(), keys.clone());
        }
    }
    let mut evs: Vec<&FlagEvent> = state.flag_events.iter().collect();
    evs.sort_by(|a, b| a.t.total_cmp(&b.t));
    evs.into_iter()
        .flat_map(|e| {
            let keys = copies.get(&e.key).cloned().unwrap_or_else(|| vec![e.key.clone()]);
            keys.into_iter().map(|key| FlagEvent { t: e.t, key, state: e.state })
        })
        .collect()
}

/// Flag states at time `t`, the same for every copy of a zone. Read flags through this, not
/// `EditState::flags_at`, wherever the layer is at hand.
pub fn flags_at(layer: &Layer, state: &EditState, t: f32) -> BTreeMap<String, FlagState> {
    let mut out: BTreeMap<String, FlagState> = flag_events(layer, state).into_iter().filter(|e| e.t <= t).map(|e| (e.key, e.state)).collect();
    out.retain(|_, s| *s != FlagState::Neutral);
    out
}

/// Which lanes the confirmed zones leave possible.
struct LaneFit {
    /// Per confirmed zone that sits on some lane: the lane slots it can be.
    picks: Vec<Vec<usize>>,
    on_lane: Vec<bool>,
    ok: Vec<usize>,
    /// The picks need two zones of one cluster, so `ok` only asks that a lane has them all.
    loose: bool,
    split: bool,
}

/// True when every pick can take its own slot of the lane (a cluster has one live zone), leaving
/// out slot `skip`.
fn lane_fits(lane: &[usize], picks: &[Vec<usize>], skip: Option<usize>) -> bool {
    fn go(lane: &[usize], picks: &[Vec<usize>], used: &mut Vec<usize>) -> bool {
        let Some((first, rest)) = picks.split_first() else { return true };
        for &s in first {
            if lane.contains(&s) && !used.contains(&s) {
                used.push(s);
                if go(lane, rest, used) {
                    return true;
                }
                used.pop();
            }
        }
        false
    }
    go(lane, picks, &mut skip.into_iter().collect())
}

fn lane_fit(layer: &Layer, flags: &BTreeMap<String, FlagState>, seqs: &[Vec<usize>]) -> LaneFit {
    // only flags that sit on a lane are evidence for which lane is live; a pick off every lane says nothing
    let on_lane: Vec<bool> = (0..layer.slots.len()).map(|i| seqs.iter().any(|q| q.contains(&i))).collect();
    let set = |&(s, p): &(usize, usize)| flags.get(&point_key(&layer.slots[s].id, &layer.slots[s].points[p].name)).is_some_and(|f| f.confirms());
    let mut picks: Vec<Vec<usize>> = Vec::new();
    if !flags.is_empty() {
        for z in places(layer).iter().filter(|z| z.iter().any(set)) {
            let mut slots: Vec<usize> = z.iter().map(|&(s, _)| s).filter(|&s| on_lane[s]).collect();
            slots.dedup();
            if !slots.is_empty() {
                picks.push(slots);
            }
        }
    }
    let mut ok: Vec<usize> = (0..seqs.len()).filter(|&l| lane_fits(&seqs[l], &picks, None)).collect();
    let loose = ok.is_empty() && !picks.is_empty();
    if loose {
        ok = (0..seqs.len()).filter(|&l| picks.iter().all(|p| p.iter().any(|s| seqs[l].contains(s)))).collect();
    }
    let split = ok.is_empty() && !picks.is_empty();
    LaneFit { picks, on_lane, ok, loose, split }
}

/// One capture zone as the map shows it: a single flag however many lanes list it.
#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    /// The point that stands for the zone (its lowest-numbered copy still possible).
    pub slot: usize,
    pub point: usize,
    /// Every (slot, point) that is this zone.
    pub copies: Vec<(usize, usize)>,
    /// Still in play. The map draws the open zones and only those can be clicked.
    pub open: bool,
    /// The state the user set, Neutral if none.
    pub state: FlagState,
    /// The state the other picks imply, when the user set none.
    pub implied: Option<FlagState>,
    /// Its number in the capture sequence from our main.
    pub number: Option<usize>,
}

/// The layer's capture zones, each listed once. Drawing and hit testing both go through this list,
/// so a zone that is drawn can always be picked and a hidden one can't take the click (#155).
pub fn zones(layer: &Layer, flags: &BTreeMap<String, FlagState>, my_team: u8) -> Vec<Zone> {
    let seqs = lane_seqs(layer, if my_team == 1 { 2 } else { 1 });
    let fit = lane_fit(layer, flags, &seqs);
    let sit = situation(layer, flags, my_team, 1.0, 0.4);
    let sn = snap(layer, flags, my_team);
    // a slot can still hold another zone when some possible lane fits the picks without it
    let free: Vec<bool> = (0..layer.slots.len())
        .map(|si| {
            if !fit.on_lane[si] || fit.loose {
                return sit.candidates[si] && slot_view(&layer.slots[si], flags).live.is_none();
            }
            fit.ok.iter().any(|&l| seqs[l].contains(&si) && lane_fits(&seqs[l], &fit.picks, Some(si)))
        })
        .collect();
    places(layer)
        .into_iter()
        .map(|copies| {
            let state = copies
                .iter()
                .filter_map(|&(s, p)| flags.get(&point_key(&layer.slots[s].id, &layer.slots[s].points[p].name)).copied())
                .max_by_key(|&s| rank(s))
                .unwrap_or_default();
            // a zone the user set always stays, so it can be changed back
            let mut live: Vec<(usize, usize)> = copies.iter().copied().filter(|&(s, _)| if state.confirms() { sit.candidates[s] } else { free[s] }).collect();
            let open = state.confirms() || !live.is_empty();
            if live.is_empty() {
                live = copies.clone();
            }
            let (slot, point) = live.iter().copied().min_by_key(|&(s, _)| sn.numbers[s].unwrap_or(usize::MAX)).unwrap_or(copies[0]);
            let first = sn.implied.get(&slot).copied();
            let implied = first.filter(|_| !state.confirms() && live.iter().all(|(s, _)| sn.implied.get(s).copied() == first));
            Zone { slot, point, copies, open, state, implied, number: sn.numbers[slot] }
        })
        .collect()
}

pub struct Situation {
    pub slots: Vec<SlotView>,
    /// (lane index, weight) for lanes still consistent with confirmed flags.
    pub lanes: Vec<(usize, f32)>,
    /// True when the confirmed flags don't fit one lane (picks on different lanes). The lane
    /// weights then come from how many confirmed flags each lane explains, as in v1.
    pub split: bool,
    pub targets: Vec<Target>,
    pub routes: Vec<Route>,
    /// Per slot: still possible. A lane slot is possible only while some lane that is still
    /// consistent with the picks runs through it; slots off every lane (FOBs, extras) stay possible.
    /// Eliminated lanes are not drawn, so their slots are hidden.
    pub candidates: Vec<bool>,
}

/// Lane slot sequences ordered from the enemy main toward ours.
fn lane_seqs(layer: &Layer, enemy_team: u8) -> Vec<Vec<usize>> {
    let idx: BTreeMap<&str, usize> = layer.slots.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
    let mut seqs: Vec<Vec<usize>> = layer
        .lanes
        .iter()
        .map(|l| l.slots.iter().filter_map(|s| idx.get(s.as_str()).copied()).collect::<Vec<_>>())
        .filter(|s: &Vec<usize>| s.len() >= 2)
        .collect();
    if seqs.is_empty() {
        // no lane list (RAAS graph and Invasion layers): every main-to-main path through the links
        seqs = graph_lanes(layer);
    }
    if seqs.is_empty() {
        // no lane data at all: all flags in order
        let mut all: Vec<usize> = (0..layer.slots.len()).collect();
        all.sort_by_key(|&i| (layer.slots[i].team.map(|t| if t == 1 { -1 } else { 1 }).unwrap_or(0), layer.slots[i].order));
        if !all.is_empty() {
            seqs.push(all);
        }
    }
    for s in &mut seqs {
        // orient: start at the enemy main if it's on the lane, else from the end nearer to it
        let first_team = layer.slots[s[0]].team;
        let last_team = layer.slots[*s.last().unwrap()].team;
        let flip = if first_team == Some(enemy_team) {
            false
        } else if last_team == Some(enemy_team) {
            true
        } else if let Some(m) = layer.main_of(enemy_team) {
            let d = |i: usize| (layer.slots[i].x - m.x).hypot(layer.slots[i].y - m.y);
            d(*s.last().unwrap()) < d(s[0])
        } else {
            false
        };
        if flip {
            s.reverse();
        }
    }
    seqs
}

/// Most lanes read from a layer's link graph; more paths than this are cut off.
const MAX_GRAPH_LANES: usize = 1024;

/// Lanes for a layer that only has links between flags (no lane list): every path from Team 1's
/// main to Team 2's along the links that visits no flag twice. Squad rolls a RAAS graph lane by
/// walking the layer's links from one main to the other without revisiting a cluster, so a lane
/// can take a cross link or a shortcut (Yehorivka RAAS: the quarry straight to the airfield), not
/// only steps one link further out. The links run from Team 1's side to Team 2's (nodeA to nodeB),
/// as squadlanes reads them; where that gives no path, the links are read both ways.
fn graph_lanes(layer: &Layer) -> Vec<Vec<usize>> {
    let n = layer.slots.len();
    let idx: BTreeMap<&str, usize> = layer.slots.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
    let (Some(m1), Some(m2)) = (
        layer.slots.iter().position(|s| s.team == Some(1)),
        layer.slots.iter().position(|s| s.team == Some(2)),
    ) else {
        return Vec::new();
    };
    let build = |both_ways: bool| {
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (a, b) in &layer.edges {
            let (Some(&ia), Some(&ib)) = (idx.get(a.as_str()), idx.get(b.as_str())) else { continue };
            if ia != ib {
                adj[ia].push(ib);
                if both_ways {
                    adj[ib].push(ia);
                }
            }
        }
        for v in &mut adj {
            v.sort_unstable();
            v.dedup();
        }
        adj
    };
    fn walk(layer: &Layer, adj: &[Vec<usize>], m2: usize, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if out.len() >= MAX_GRAPH_LANES {
            return;
        }
        let at = *path.last().unwrap();
        if at == m2 {
            out.push(path.clone());
            return;
        }
        for &q in &adj[at] {
            // mains are the ends of a lane, never a step on it
            if path.contains(&q) || (q != m2 && layer.slots[q].team.is_some()) {
                continue;
            }
            path.push(q);
            walk(layer, adj, m2, path, out);
            path.pop();
        }
    }
    for both_ways in [false, true] {
        let adj = build(both_ways);
        let mut out: Vec<Vec<usize>> = Vec::new();
        walk(layer, &adj, m2, &mut vec![m1], &mut out);
        out.retain(|p| p.len() >= 3);
        if !out.is_empty() {
            return out;
        }
    }
    Vec::new()
}

/// The team that attacks on an Invasion layer, None on other modes. Invasion attackers capture the
/// flags in order from their main; the defenders hold every flag at the start and can't retake one
/// once it falls. Squad's Invasion layers put the attackers in Team 1 (their main is where the flag
/// order starts).
pub fn invasion_attacker(layer: &Layer) -> Option<u8> {
    layer.gamemode.to_lowercase().contains("invasion").then_some(1)
}

pub fn situation(
    layer: &Layer,
    flags: &BTreeMap<String, FlagState>,
    my_team: u8,
    objective_w: f32,
    defend_w: f32,
) -> Situation {
    let enemy_team = if my_team == 1 { 2 } else { 1 };
    let slots: Vec<SlotView> = layer.slots.iter().map(|s| slot_view(s, flags)).collect();
    let seqs = lane_seqs(layer, enemy_team);
    // a lane is ruled out when it can't hold every confirmed zone
    let LaneFit { picks, on_lane, mut ok, split, .. } = lane_fit(layer, flags, &seqs);
    let lanes: Vec<(usize, f32)> = if split {
        // picks that no single lane explains: the lane that explains the most picks wins outright,
        // and only a tie between lanes shares the weight
        ok = (0..seqs.len()).collect();
        let hits: Vec<usize> = ok.iter().map(|&l| picks.iter().filter(|p| p.iter().any(|s| seqs[l].contains(s))).count()).collect();
        let best = hits.iter().copied().max().unwrap_or(0);
        let winners: Vec<usize> = ok.iter().zip(&hits).filter(|(_, &h)| h == best).map(|(&l, _)| l).collect();
        let w = 1.0 / winners.len() as f32;
        winners.into_iter().map(|l| (l, w)).collect()
    } else {
        if ok.is_empty() {
            ok = (0..seqs.len()).collect();
        }
        let wl = 1.0 / ok.len() as f32;
        ok.iter().map(|&l| (l, wl)).collect()
    };

    let mut tw: BTreeMap<usize, f32> = BTreeMap::new();
    let active: Vec<usize> = (0..slots.len()).filter(|&i| slots[i].state == FlagState::Active).collect();
    if !active.is_empty() {
        for i in active {
            tw.insert(i, objective_w);
        }
    } else {
        let inv = invasion_attacker(layer);
        for &l in &ok {
            let wl = lanes.iter().find(|(x, _)| *x == l).map_or(0.0, |(_, w)| *w);
            let seq = &seqs[l];
            match inv {
                Some(att) if att != enemy_team => {
                    // Enemy defending Invasion: all non-Ours capture slots remain defender-held;
                    // the last non-Ours capture slot along seq (from defender main) is the frontline.
                    if let Some(&d) = seq.iter().rfind(|&&si| layer.slots[si].team.is_none() && slots[si].state != FlagState::Ours) {
                        *tw.entry(d).or_default() += defend_w * wl;
                    }
                }
                Some(_) => {
                    // Enemy attacking Invasion: furthest Theirs capture slot along seq (from attacker main)
                    // is their frontline (prior slots are fallen); the next capture slot after it is their target.
                    let last_idx = seq.iter().rposition(|&si| layer.slots[si].team.is_none() && slots[si].state == FlagState::Theirs);
                    if let Some(idx) = last_idx {
                        *tw.entry(seq[idx]).or_default() += defend_w * wl;
                        if let Some(&next) = seq[idx + 1..].iter().find(|&&si| layer.slots[si].team.is_none()) {
                            *tw.entry(next).or_default() += 0.6 * objective_w * wl;
                        }
                    } else if let Some(&first) = seq.iter().find(|&&si| layer.slots[si].team.is_none()) {
                        *tw.entry(first).or_default() += 0.6 * objective_w * wl;
                    }
                }
                None => {
                    // walk from the enemy main: first slot they don't hold is the next attack; the last one
                    // they hold is what they defend
                    let mut last_theirs: Option<usize> = None;
                    for &si in seq {
                        let s = &layer.slots[si];
                        let theirs = s.team == Some(enemy_team) || slots[si].state == FlagState::Theirs;
                        if theirs {
                            last_theirs = Some(si);
                            continue;
                        }
                        if s.team.is_none() {
                            *tw.entry(si).or_default() += 0.6 * objective_w * wl;
                        }
                        break;
                    }
                    if let Some(d) = last_theirs {
                        if layer.slots[d].team.is_none() {
                            *tw.entry(d).or_default() += defend_w * wl;
                        }
                    }
                }
            }
        }
        if tw.is_empty() {
            for (i, s) in layer.slots.iter().enumerate() {
                if s.team.is_none() {
                    tw.insert(i, 0.3 * objective_w);
                }
            }
        }
    }
    let targets = tw.into_iter().map(|(i, w)| Target { x: slots[i].x, y: slots[i].y, w }).collect();
    let routes = ok
        .iter()
        .map(|&l| Route {
            pts: seqs[l].iter().map(|&i| (slots[i].x, slots[i].y)).collect(),
            w: lanes.iter().find(|(x, _)| *x == l).map_or(0.0, |(_, w)| *w),
        })
        .collect();
    let candidates: Vec<bool> = (0..layer.slots.len())
        .map(|i| !on_lane[i] || ok.iter().any(|&l| seqs[l].contains(&i)))
        .collect();
    Situation { slots, lanes, split, targets, routes, candidates }
}

/// An enemy-held frontline objective and the adjacent objective they can advance to along a live
/// lane (#436).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrontlineTransit {
    pub from_slot: usize,
    pub to_slot: usize,
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub w: f32,
}

/// Frontline enemy objectives paired with the adjacent next objective toward our main along every
/// consistent lane (#436). Empty when the enemy is defending Invasion (defenders cannot retake
/// fallen flags) or holds no capture zone.
pub fn enemy_transits(layer: &Layer, flags: &BTreeMap<String, FlagState>, my_team: u8) -> Vec<FrontlineTransit> {
    let enemy_team = if my_team == 1 { 2 } else { 1 };
    if invasion_attacker(layer).is_some_and(|a| a != enemy_team) {
        return Vec::new();
    }
    let slots: Vec<SlotView> = layer.slots.iter().map(|s| slot_view(s, flags)).collect();
    let seqs = lane_seqs(layer, enemy_team);
    let LaneFit { picks, mut ok, split, .. } = lane_fit(layer, flags, &seqs);
    let lanes: Vec<(usize, f32)> = if split {
        ok = (0..seqs.len()).collect();
        let hits: Vec<usize> = ok.iter().map(|&l| picks.iter().filter(|p| p.iter().any(|s| seqs[l].contains(s))).count()).collect();
        let best = hits.iter().copied().max().unwrap_or(0);
        let winners: Vec<usize> = ok.iter().zip(&hits).filter(|(_, &h)| h == best).map(|(&l, _)| l).collect();
        let w = 1.0 / winners.len().max(1) as f32;
        winners.into_iter().map(|l| (l, w)).collect()
    } else {
        if ok.is_empty() {
            ok = (0..seqs.len()).collect();
        }
        let wl = 1.0 / ok.len().max(1) as f32;
        ok.iter().map(|&l| (l, wl)).collect()
    };
    let mut edges: BTreeMap<(usize, usize), f32> = BTreeMap::new();
    for (l, wl) in lanes {
        if wl <= 0.0 {
            continue;
        }
        let seq = &seqs[l];
        let last_theirs = seq
            .iter()
            .enumerate()
            .rfind(|&(_, &si)| layer.slots[si].team.is_none() && slots[si].state == FlagState::Theirs)
            .map(|(idx, _)| idx);
        let Some(idx) = last_theirs else { continue };
        let from_slot = seq[idx];
        let Some(&to_slot) = seq.get(idx + 1) else { continue };
        if layer.slots[to_slot].team.is_some() || slots[to_slot].state == FlagState::Theirs {
            continue;
        }
        *edges.entry((from_slot, to_slot)).or_default() += wl;
    }
    edges
        .into_iter()
        .map(|((from_slot, to_slot), w)| FrontlineTransit {
            from_slot,
            to_slot,
            from: (slots[from_slot].x, slots[from_slot].y),
            to: (slots[to_slot].x, slots[to_slot].y),
            w,
        })
        .collect()
}

/// Consistent lane slot sequences oriented from our main toward the enemy main, with their weights (#433).
pub fn frontline_lanes(layer: &Layer, flags: &BTreeMap<String, FlagState>, my_team: u8) -> Vec<(Vec<usize>, f32)> {
    let enemy_team = if my_team == 1 { 2 } else { 1 };
    let seqs = lane_seqs(layer, enemy_team);
    let LaneFit { picks, mut ok, split, .. } = lane_fit(layer, flags, &seqs);
    let lanes: Vec<(usize, f32)> = if split {
        ok = (0..seqs.len()).collect();
        let hits: Vec<usize> = ok.iter().map(|&l| picks.iter().filter(|p| p.iter().any(|s| seqs[l].contains(s))).count()).collect();
        let best = hits.iter().copied().max().unwrap_or(0);
        let winners: Vec<usize> = ok.iter().zip(&hits).filter(|(_, &h)| h == best).map(|(&l, _)| l).collect();
        let w = 1.0 / winners.len().max(1) as f32;
        winners.into_iter().map(|l| (l, w)).collect()
    } else {
        if ok.is_empty() {
            ok = (0..seqs.len()).collect();
        }
        let wl = 1.0 / ok.len().max(1) as f32;
        ok.iter().map(|&l| (l, wl)).collect()
    };
    lanes
        .into_iter()
        .map(|(l, wl)| {
            let mut rev = seqs[l].clone();
            rev.reverse();
            (rev, wl)
        })
        .collect()
}

/// The lanes the picks point to, read from our main outward: flags confirmed on a lane imply the
/// states of the other flags on it, every flag gets its number in the capture sequence, and the
/// next flag to pick is the lowest-numbered one nothing has decided.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snap {
    /// The lane index, when one lane carries the picks.
    pub lane: Option<usize>,
    /// How many lanes are still possible.
    pub lanes: usize,
    /// Slot index -> state implied by the picks, for slots the user hasn't set. Where several lanes
    /// are still possible, only states every one of them agrees on.
    pub implied: BTreeMap<usize, FlagState>,
    /// The first flag in the sequence from our main that nothing has decided yet.
    pub next: Option<usize>,
    /// The possible lanes' flags in capture order from our main (slot indices), by number.
    pub order: Vec<usize>,
    /// Per slot: its number in the capture sequence, 1 for the first flag out from our main. Flags
    /// that are alternatives for the same step (a cluster's other branches) share a number. None for
    /// mains and flags on no lane.
    pub numbers: Vec<Option<usize>>,
}

/// What the picks on one lane (flags from our main outward) imply for the lane's other flags.
fn lane_implied(
    lane: &[usize],
    state: impl Fn(usize) -> Option<FlagState>,
    my_team: u8,
    attacker: Option<u8>,
) -> BTreeMap<usize, FlagState> {
    let mut out = BTreeMap::new();
    if let Some(att) = attacker {
        // Invasion: the attackers hold an unbroken run from their main up to the furthest flag they
        // took; every other flag is still the defenders'
        let (att_state, def_state) = if att == my_team { (FlagState::Ours, FlagState::Theirs) } else { (FlagState::Theirs, FlagState::Ours) };
        let from_att: Vec<usize> = if att == my_team { lane.to_vec() } else { lane.iter().rev().copied().collect() };
        let front = from_att.iter().rposition(|&q| state(q) == Some(att_state));
        for (p, &q) in from_att.iter().enumerate() {
            if state(q).is_none() {
                out.insert(q, if front.is_some_and(|f| p < f) { att_state } else { def_state });
            }
        }
        return out;
    }
    // AAS / RAAS: each team captures in order from its own main, so a team's flags are an unbroken
    // run from its main. A flag we hold makes the ones behind it ours; one they hold makes the ones
    // beyond it (toward their main) theirs.
    for (p, &si) in lane.iter().enumerate() {
        match state(si) {
            Some(FlagState::Ours) | Some(FlagState::Active) => {
                for &q in &lane[..p] {
                    if state(q).is_none() {
                        out.insert(q, FlagState::Ours);
                    }
                }
            }
            Some(FlagState::Theirs) => {
                for &q in &lane[p + 1..] {
                    if state(q).is_none() {
                        out.insert(q, FlagState::Theirs);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub fn snap(layer: &Layer, flags: &BTreeMap<String, FlagState>, my_team: u8) -> Snap {
    let enemy_team = if my_team == 1 { 2 } else { 1 };
    let sit = situation(layer, flags, my_team, 1.0, 0.4);
    let seqs = lane_seqs(layer, enemy_team);
    let ours_first = |l: usize| -> Vec<usize> {
        seqs.get(l).map(|q| q.iter().rev().copied().filter(|&i| layer.slots[i].team.is_none()).collect()).unwrap_or_default()
    };
    let live: Vec<usize> = sit.lanes.iter().map(|(l, _)| *l).filter(|&l| l < seqs.len()).collect();
    let mut out = Snap { numbers: vec![None; layer.slots.len()], lanes: live.len(), ..Default::default() };
    if live.len() == 1 {
        out.lane = Some(live[0]);
    }
    // numbers: the slot's step on the lanes still possible; a slot on none of them (an eliminated
    // lane) takes its step on any lane
    let all: Vec<usize> = (0..seqs.len()).collect();
    for pool in [&live, &all] {
        let mut found: Vec<Option<usize>> = vec![None; layer.slots.len()];
        for &l in pool {
            for (p, &si) in ours_first(l).iter().enumerate() {
                if found[si].is_none_or(|n| p + 1 < n) {
                    found[si] = Some(p + 1);
                }
            }
        }
        for (n, f) in out.numbers.iter_mut().zip(found) {
            if n.is_none() {
                *n = f;
            }
        }
    }
    let state = |i: usize| flags_of(layer, flags, i);
    let attacker = invasion_attacker(layer);
    // implied states: what every live lane through the slot agrees on
    let mut votes: BTreeMap<usize, Option<FlagState>> = BTreeMap::new();
    for &l in &live {
        let lane = ours_first(l);
        let imp = lane_implied(&lane, &state, my_team, attacker);
        for &q in &lane {
            if state(q).is_some() {
                continue;
            }
            let v = imp.get(&q).copied();
            votes.entry(q).and_modify(|e| if *e != v { *e = None }).or_insert(v);
        }
    }
    out.implied = votes.into_iter().filter_map(|(q, v)| v.map(|s| (q, s))).collect();
    let mut order: Vec<usize> = live.iter().flat_map(|&l| ours_first(l)).collect();
    order.sort_unstable();
    order.dedup();
    order.sort_by_key(|&i| (out.numbers[i].unwrap_or(usize::MAX), i));
    out.next = order.iter().copied().find(|&q| state(q).is_none() && !out.implied.contains_key(&q));
    out.order = order;
    out
}

/// Which set each capture point belongs to: a set is a group of capture points joined by the layer's
/// edges (main bases excluded). Sets are numbered from 1 in the order of their lowest slot order.
/// Main bases and slots with no edges get `None`.
pub fn flag_sets(layer: &Layer) -> Vec<Option<usize>> {
    let n = layer.slots.len();
    let idx: BTreeMap<&str, usize> = layer.slots.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut Vec<usize>, x: usize) -> usize {
        let mut x = x;
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let mut linked = vec![false; n];
    for (a, b) in &layer.edges {
        let (Some(&ia), Some(&ib)) = (idx.get(a.as_str()), idx.get(b.as_str())) else { continue };
        if layer.slots[ia].team.is_some() || layer.slots[ib].team.is_some() {
            continue;
        }
        linked[ia] = true;
        linked[ib] = true;
        let (ra, rb) = (find(&mut parent, ia), find(&mut parent, ib));
        parent[ra] = rb;
    }
    // number the groups by their lowest order
    let mut groups: BTreeMap<usize, i32> = BTreeMap::new();
    for i in 0..n {
        if linked[i] && layer.slots[i].team.is_none() {
            let r = find(&mut parent, i);
            let o = layer.slots[i].order;
            groups.entry(r).and_modify(|m| *m = (*m).min(o)).or_insert(o);
        }
    }
    let mut ranked: Vec<(i32, usize)> = groups.iter().map(|(&r, &o)| (o, r)).collect();
    ranked.sort();
    let num: BTreeMap<usize, usize> = ranked.iter().enumerate().map(|(k, &(_, r))| (r, k + 1)).collect();
    (0..n)
        .map(|i| {
            if !linked[i] || layer.slots[i].team.is_some() {
                None
            } else {
                num.get(&find(&mut parent, i)).copied()
            }
        })
        .collect()
}

/// The flags to mark ours along with point `key` when the user sets it ours: the undecided flags
/// behind it that every lane still possible runs through. Branches that only some lanes take
/// (alternatives for one step) are left implied, not marked, since only one of them is in play. So
/// is a cluster with several zones: marking one would be a guess that hides the others (#155).
pub fn chain_before(layer: &Layer, flags: &BTreeMap<String, FlagState>, key: &str, my_team: u8) -> Vec<usize> {
    let enemy_team = if my_team == 1 { 2 } else { 1 };
    let mut f = flags.clone();
    f.insert(key.to_string(), FlagState::Ours);
    let seqs = lane_seqs(layer, enemy_team);
    let live: Vec<usize> = situation(layer, &f, my_team, 1.0, 0.4).lanes.iter().map(|(l, _)| *l).filter(|&l| l < seqs.len()).collect();
    snap(layer, &f, my_team)
        .implied
        .into_iter()
        .filter(|&(q, s)| s == FlagState::Ours && layer.slots[q].points.len() == 1 && live.iter().all(|&l| seqs[l].contains(&q)))
        .map(|(q, _)| q)
        .collect()
}

/// The state a slot's own flags give it, if the user set one.
pub fn flags_of_slot(layer: &Layer, flags: &BTreeMap<String, FlagState>, i: usize) -> Option<FlagState> {
    flags_of(layer, flags, i)
}

fn flags_of(layer: &Layer, flags: &BTreeMap<String, FlagState>, i: usize) -> Option<FlagState> {
    let s = &layer.slots[i];
    let v = slot_view(s, flags);
    if v.live.is_some() {
        Some(v.state)
    } else {
        None
    }
}

/// One capture zone that nobody has confirmed yet, with the chance it is in play this match.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneProb {
    /// Point key of the copy that stands for the zone.
    pub key: String,
    pub name: String,
    pub x: f32,
    pub y: f32,
    /// The slot of that copy.
    pub slot_index: usize,
    /// Chance (0..=1) that the zone is one of this match's flags.
    pub prob: f32,
    /// Lanes still possible that can hold the zone.
    pub matching_lanes: usize,
    /// Lanes still possible.
    pub total_valid_lanes: usize,
}

/// What the lanes and their clusters say about each zone, given the confirmed ones.
struct LaneOdds {
    zones: Vec<Vec<(usize, usize)>>,
    confirmed: Vec<bool>,
    /// Lanes still possible.
    valid: Vec<usize>,
    /// Per zone: summed chance over the possible lanes that the picks hold and the zone is in play,
    /// and how many of those lanes can hold it.
    per_zone: Vec<(f64, usize)>,
    /// Per lane (all lanes): the chance its clusters roll every pick the best lanes hold.
    like: Vec<f64>,
    /// Per zone, per lane: the part of `like` where the zone is in play. Empty for confirmed zones.
    with: Vec<Vec<f64>>,
    /// Summed chance over the possible lanes that the picks hold.
    total: f64,
}

/// The exact chances behind `raas_point_probabilities`. Assumptions, so the result is an estimate:
/// every lane is as likely as any other before the match, and each cluster on the lane takes one of
/// its zones at random, each as likely. The confirmed zones are the evidence: a lane's weight is the
/// chance its clusters roll every confirmed zone, and a zone's chance is the weighted share of rolls
/// that hold it. Rolls are counted with a walk along the lane that keeps which confirmed zones it has
/// met so far, so a zone listed in two clusters of one lane is handled exactly. When no lane can hold
/// every confirmed zone, the lanes that hold the most of them are used.
fn lane_odds(layer: &Layer, flags: &BTreeMap<String, FlagState>) -> LaneOdds {
    let seqs = lane_seqs(layer, 2);
    let zones = places(layer);
    let mut zone_of: Vec<Vec<usize>> = layer.slots.iter().map(|s| vec![usize::MAX; s.points.len()]).collect();
    for (zi, z) in zones.iter().enumerate() {
        for &(s, p) in z {
            zone_of[s][p] = zi;
        }
    }
    let on_lane: Vec<bool> = (0..layer.slots.len()).map(|i| seqs.iter().any(|q| q.contains(&i))).collect();
    let set = |&(s, p): &(usize, usize)| flags.get(&point_key(&layer.slots[s].id, &layer.slots[s].points[p].name)).is_some_and(|f| f.confirms());
    let confirmed: Vec<bool> = zones.iter().map(|z| z.iter().any(set)).collect();
    // one bit per confirmed zone on some lane; a zone off every lane says nothing about the lane
    let mut bit: Vec<u64> = vec![0; zones.len()];
    let mut picks = 0u32;
    for (zi, z) in zones.iter().enumerate() {
        if confirmed[zi] && picks < 64 && z.iter().any(|&(s, _)| on_lane[s]) {
            bit[zi] = 1 << picks;
            picks += 1;
        }
    }
    // chance of each set of confirmed zones a lane's rolls can meet, with zone `ban` never rolled
    let rolls = |lane: &[usize], ban: Option<usize>| -> HashMap<u64, f64> {
        let mut cur: HashMap<u64, f64> = HashMap::from([(0, 1.0)]);
        for &si in lane.iter().filter(|&&si| layer.slots[si].team.is_none() && !layer.slots[si].points.is_empty()) {
            let w = 1.0 / layer.slots[si].points.len() as f64;
            let mut next: HashMap<u64, f64> = HashMap::new();
            for (&m, &p) in &cur {
                for &zi in &zone_of[si] {
                    if zi == usize::MAX || Some(zi) == ban {
                        continue;
                    }
                    *next.entry(m | bit[zi]).or_default() += p * w;
                }
            }
            cur = next;
        }
        cur
    };
    let full: Vec<HashMap<u64, f64>> = seqs.iter().map(|l| rolls(l, None)).collect();
    let best = full.iter().flat_map(|d| d.iter().filter(|(_, &p)| p > 0.0).map(|(m, _)| m.count_ones())).max().unwrap_or(0);
    let hold = |d: &HashMap<u64, f64>| d.iter().filter(|(m, _)| m.count_ones() == best).map(|(_, p)| p).sum::<f64>();
    let like: Vec<f64> = full.iter().map(hold).collect();
    let valid: Vec<usize> = (0..seqs.len()).filter(|&l| like[l] > 1e-12).collect();
    let total: f64 = valid.iter().map(|&l| like[l]).sum();
    let mut with: Vec<Vec<f64>> = vec![Vec::new(); zones.len()];
    let per_zone: Vec<(f64, usize)> = zones
        .iter()
        .enumerate()
        .map(|(zi, z)| {
            if confirmed[zi] {
                return (0.0, 0);
            }
            let mut acc = (0.0, 0);
            with[zi] = vec![0.0; seqs.len()];
            for &l in &valid {
                if !z.iter().any(|&(s, _)| seqs[l].contains(&s)) {
                    continue;
                }
                let w = (like[l] - hold(&rolls(&seqs[l], Some(zi)))).max(0.0);
                if w > 1e-12 {
                    acc.0 += w;
                    acc.1 += 1;
                    with[zi][l] = w;
                }
            }
            acc
        })
        .collect();
    LaneOdds { zones, confirmed, valid, per_zone, like, with, total }
}

/// The chance (0..=1) that each unconfirmed capture zone is in play, over every lane the confirmed
/// zones still allow, most likely first. An estimate: see `lane_odds` for what it assumes. Each zone
/// is listed once, however many lanes repeat it.
pub fn raas_point_probabilities(layer: &Layer, flags: &BTreeMap<String, FlagState>) -> Vec<ZoneProb> {
    let odds = lane_odds(layer, flags);
    let seqs = lane_seqs(layer, 2);
    let mut out: Vec<ZoneProb> = odds
        .zones
        .iter()
        .enumerate()
        .filter(|&(zi, _)| !odds.confirmed[zi])
        .map(|(zi, z)| {
            // stand for the zone by its first copy on a lane still possible
            let on_valid = |&&(s, _): &&(usize, usize)| odds.valid.iter().any(|&l| seqs[l].contains(&s));
            let &(s, p) = z.iter().find(on_valid).unwrap_or(&z[0]);
            let pt = &layer.slots[s].points[p];
            let (w, n) = odds.per_zone[zi];
            ZoneProb {
                key: point_key(&layer.slots[s].id, &pt.name),
                name: pt.name.clone(),
                x: pt.x,
                y: pt.y,
                slot_index: s,
                prob: if odds.total > 0.0 { (w / odds.total).clamp(0.0, 1.0) as f32 } else { 0.0 },
                matching_lanes: n,
                total_valid_lanes: odds.valid.len(),
            }
        })
        .collect();
    out.sort_by(|a, b| b.prob.total_cmp(&a.prob).then_with(|| a.name.cmp(&b.name)));
    out
}

/// How far confirming one zone would narrow the lanes.
#[derive(Debug, Clone, PartialEq)]
pub struct NarrowingHint {
    pub key: String,
    pub name: String,
    /// Lanes possible now, and once the zone is confirmed.
    pub lanes_before: usize,
    pub lanes_after: usize,
    /// The zone's chance of being in play now.
    pub prob: f32,
    /// False when no lane can hold the zone along with the zones already confirmed.
    pub fits: bool,
}

impl NarrowingHint {
    /// Short text for the map, like "Confirming Gold Mine narrows 12 lanes to 3".
    pub fn text(&self) -> String {
        let lanes = |n: usize| if n == 1 { "1 lane".to_string() } else { format!("{n} lanes") };
        if !self.fits {
            format!("{} does not fit the confirmed flags", self.name)
        } else if self.lanes_after >= self.lanes_before {
            format!("Confirming {} leaves {}", self.name, lanes(self.lanes_before))
        } else {
            format!("Confirming {} narrows {} to {}", self.name, lanes(self.lanes_before), self.lanes_after)
        }
    }
}

/// What confirming the zone `key` (any copy of it) would do to the number of possible lanes. None when
/// no capture zone has that key.
pub fn raas_narrowing_hint(layer: &Layer, flags: &BTreeMap<String, FlagState>, key: &str) -> Option<NarrowingHint> {
    let zi = places(layer).iter().position(|z| z.iter().any(|&(s, p)| point_key(&layer.slots[s].id, &layer.slots[s].points[p].name) == key))?;
    let before = lane_odds(layer, flags);
    let prob = if before.confirmed[zi] {
        1.0
    } else if before.total > 0.0 {
        (before.per_zone[zi].0 / before.total) as f32
    } else {
        0.0
    };
    let mut f = flags.clone();
    for k in copies_of(layer, key) {
        f.entry(k).or_insert(FlagState::ConfirmedNeutral);
    }
    let after = lane_odds(layer, &f);
    let (s, p) = before.zones[zi][0];
    Some(NarrowingHint {
        key: key.to_string(),
        name: layer.slots[s].points[p].name.clone(),
        lanes_before: before.valid.len(),
        lanes_after: after.valid.len(),
        prob,
        // with the zone set, some lane must still roll every confirmed zone
        fits: before.confirmed[zi] || prob > 0.0 || before.valid.is_empty(),
    })
}

/// One zone worth scouting: what learning whether it is in play would tell about the lanes.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoutProbe {
    pub key: String,
    pub name: String,
    pub x: f32,
    pub y: f32,
    /// The zone's chance (0..=1) of being in play now.
    pub prob: f32,
    /// Lanes possible now, and after the zone turns out live or absent.
    pub lanes_before: usize,
    pub lanes_if_live: usize,
    pub lanes_if_absent: usize,
    /// Lanes left on average once the answer is known, and how many that removes.
    pub expected_lanes_after: f32,
    pub expected_lanes_eliminated: f32,
    /// Entropy of the lane odds the answer removes, in bits (the mutual information).
    pub entropy_gain: f32,
    /// Seconds to reach the zone from the start point; 0 without one.
    pub travel_time_s: f32,
    /// Entropy gain per second of travel, or the gain itself without a start point.
    pub score: f32,
}

impl ScoutProbe {
    /// Short badge for the map, like "Scout: 4 -> 1.5 lanes".
    pub fn badge_text(&self) -> String {
        format!("Scout: {} -> {:.1} lanes", self.lanes_before, self.expected_lanes_after)
    }
}

/// Shortest trip time used for the score, so a zone at the start point does not score infinity.
const MIN_PROBE_TIME_S: f32 = 30.0;

fn lane_entropy(w: impl Iterator<Item = f64>) -> f64 {
    let w: Vec<f64> = w.filter(|&x| x > 1e-12).collect();
    let t: f64 = w.iter().sum();
    if t <= 0.0 {
        return 0.0;
    }
    -w.iter().map(|&x| (x / t) * (x / t).log2()).sum::<f64>()
}

/// The unconfirmed zones on possible RAAS lanes, best to scout first. A zone scores by how much
/// seeing whether it is in play shrinks the uncertainty over lanes (mutual information, using each
/// lane's weight with and without the zone, so a lane that survives both answers keeps its weight
/// in both). With `from_xy` the gain is divided by the travel time at `speed_m_s`.
pub fn raas_probe_targets(layer: &Layer, flags: &BTreeMap<String, FlagState>, from_xy: Option<(f32, f32)>, speed_m_s: f32) -> Vec<ScoutProbe> {
    let odds = lane_odds(layer, flags);
    let seqs = lane_seqs(layer, 2);
    if odds.valid.len() < 2 || odds.total <= 0.0 {
        return Vec::new();
    }
    let h_before = lane_entropy(odds.valid.iter().map(|&l| odds.like[l]));
    let mut out = Vec::new();
    for (zi, z) in odds.zones.iter().enumerate() {
        if odds.confirmed[zi] || odds.with[zi].is_empty() {
            continue;
        }
        let live: Vec<f64> = odds.valid.iter().map(|&l| odds.with[zi][l]).collect();
        let absent: Vec<f64> = odds.valid.iter().map(|&l| (odds.like[l] - odds.with[zi][l]).max(0.0)).collect();
        let (wl, wa): (f64, f64) = (live.iter().sum(), absent.iter().sum());
        if wl <= 1e-12 || wa <= 1e-12 {
            continue; // the answer is already known: nothing to learn
        }
        let (pl, pa) = (wl / odds.total, wa / odds.total);
        let (nl, na) = (live.iter().filter(|&&x| x > 1e-12).count(), absent.iter().filter(|&&x| x > 1e-12).count());
        let h_after = pl * lane_entropy(live.iter().copied()) + pa * lane_entropy(absent.iter().copied());
        let gain = (h_before - h_after).max(0.0) as f32;
        let before = odds.valid.len();
        let expected = (pl * nl as f64 + pa * na as f64) as f32;
        let on_valid = |&&(s, _): &&(usize, usize)| odds.valid.iter().any(|&l| seqs[l].contains(&s));
        let &(s, p) = z.iter().find(on_valid).unwrap_or(&z[0]);
        let pt = &layer.slots[s].points[p];
        let travel = match from_xy {
            Some((fx, fy)) => (pt.x - fx).hypot(pt.y - fy) / speed_m_s.max(0.1),
            None => 0.0,
        };
        let score = if from_xy.is_some() { gain / travel.max(MIN_PROBE_TIME_S) } else { gain };
        out.push(ScoutProbe {
            key: point_key(&layer.slots[s].id, &pt.name),
            name: pt.name.clone(),
            x: pt.x,
            y: pt.y,
            prob: (pl as f32).clamp(0.0, 1.0),
            lanes_before: before,
            lanes_if_live: nl,
            lanes_if_absent: na,
            expected_lanes_after: expected,
            expected_lanes_eliminated: before as f32 - expected,
            entropy_gain: gain,
            travel_time_s: travel,
            score,
        });
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Lane, Point};

    fn slot(id: &str, team: Option<u8>, x: f32, pts: &[(&str, f32)]) -> Slot {
        Slot {
            id: id.into(),
            order: 0,
            team,
            name: id.into(),
            x,
            y: 0.0,
            points: pts.iter().map(|(n, px)| Point { name: (*n).into(), x: *px, y: 0.0, r: 50.0, shapes: vec![] }).collect(),
        }
    }

    fn layer() -> Layer {
        Layer {
            raw_name: "L".into(),
            name: "L".into(),
            gamemode: "RAAS".into(),
            version: None,
            variant: "v".into(),
            team1: Default::default(),
            team2: Default::default(),
            slots: vec![
                slot("M1", Some(1), 0.0, &[("Main", 0.0)]),
                slot("A", None, 1000.0, &[("A1", 900.0), ("A2", 1100.0)]),
                slot("B", None, 2000.0, &[("B1", 2000.0)]),
                slot("C", None, 2000.0, &[("C1", 2050.0)]),
                slot("M2", Some(2), 3000.0, &[("Main", 3000.0)]),
            ],
            edges: vec![],
            lanes: vec![
                Lane { name: "north".into(), slots: vec!["M1".into(), "A".into(), "B".into(), "M2".into()] },
                Lane { name: "south".into(), slots: vec!["M1".into(), "A".into(), "C".into(), "M2".into()] },
            ],
            protection_zones: vec![],
            no_deploy_zones: vec![],
            border: vec![], camera: None,
            units: Default::default(),
            default_units: Default::default(),
        }
    }

    #[test]
    fn probe_gain_and_expected_lanes() {
        let l = layer();
        let probes = raas_probe_targets(&l, &BTreeMap::new(), None, 5.0);
        let b = probes.iter().find(|p| p.name == "B1").unwrap();
        // B is live on one lane only: either answer leaves exactly one lane
        assert_eq!((b.lanes_before, b.lanes_if_live, b.lanes_if_absent), (2, 1, 1));
        assert!((b.expected_lanes_after - 1.0).abs() < 1e-6);
        assert!((b.expected_lanes_eliminated - 1.0).abs() < 1e-6);
        assert!((b.entropy_gain - 1.0).abs() < 1e-4, "{}", b.entropy_gain);
        assert_eq!(b.badge_text(), "Scout: 2 -> 1.0 lanes");
        // A sits on both lanes, so either answer keeps both: nothing learned
        for a in probes.iter().filter(|p| p.name.starts_with('A')) {
            assert_eq!(a.lanes_if_live, 2);
            assert_eq!(a.lanes_if_absent, 2);
            assert!(a.entropy_gain < 1e-6);
            assert!((a.expected_lanes_after - 2.0).abs() < 1e-6);
        }
        assert!(probes[0].entropy_gain > 0.9);
    }

    #[test]
    fn probe_ties_break_on_travel_time() {
        let l = layer();
        let none = raas_probe_targets(&l, &BTreeMap::new(), None, 1.0);
        assert_eq!(none[0].name, "B1"); // equal gain: name order
        // standing next to C, at 1 m/s: C is 10 s away, B 60 s
        let near_c = raas_probe_targets(&l, &BTreeMap::new(), Some((2060.0, 0.0)), 1.0);
        assert_eq!(near_c[0].name, "C1");
        assert!(near_c[0].travel_time_s < near_c[1].travel_time_s);
        assert!(near_c[0].score > near_c[1].score);
    }

    #[test]
    fn confirmed_point_rules_out_cluster_and_lanes() {
        let l = layer();
        let mut f = BTreeMap::new();
        f.insert(point_key("A", "A2"), FlagState::ConfirmedNeutral);
        assert!(point_ruled_out(&l.slots[1], 0, &f));
        assert!(!point_ruled_out(&l.slots[1], 1, &f));
        let s = situation(&l, &f, 1, 1.0, 0.4);
        assert_eq!(s.lanes.len(), 2);
        assert_eq!(s.slots[1].x, 1100.0);
        f.insert(point_key("C", "C1"), FlagState::Theirs);
        let s = situation(&l, &f, 1, 1.0, 0.4);
        assert_eq!(s.lanes, vec![(1, 1.0)]);
        // enemy holds C, next attack is A (live point A2), defend C
        let a = s.targets.iter().find(|t| t.x == 1100.0).unwrap();
        assert!((a.w - 0.6).abs() < 1e-6);
        assert!(s.targets.iter().any(|t| t.x == 2050.0 && (t.w - 0.4).abs() < 1e-6));
    }

    #[test]
    fn picks_on_different_lanes_split_the_weight() {
        let l = layer();
        let mut f = BTreeMap::new();
        // B1 is on "north" only, C1 on "south" only: no single lane fits both
        f.insert(point_key("B", "B1"), FlagState::Ours);
        f.insert(point_key("C", "C1"), FlagState::Ours);
        let s = situation(&l, &f, 1, 1.0, 0.4);
        assert!(s.split);
        let total: f32 = s.lanes.iter().map(|(_, w)| w).sum();
        assert!((total - 1.0).abs() < 1e-5);
        // each lane explains one of the two picks, so they share the weight equally
        assert!(s.lanes.iter().all(|(_, w)| (w - 0.5).abs() < 1e-3));
        // a single-lane pick is not split
        let mut one = BTreeMap::new();
        one.insert(point_key("B", "B1"), FlagState::Ours);
        assert!(!situation(&l, &one, 1, 1.0, 0.4).split);
    }

    #[test]
    fn ours_implies_the_flags_behind_and_flipping_moves_them() {
        let l = layer();
        let mut f = BTreeMap::new();
        // north lane: M1 - A - B - M2. B1 is ours: A is behind it on our side and implied ours
        f.insert(point_key("B", "B1"), FlagState::Ours);
        let sn = snap(&l, &f, 1);
        assert_eq!(sn.lane, Some(0));
        assert_eq!(sn.implied.get(&1), Some(&FlagState::Ours));
        // flip B to theirs: now A is not ours, and it's the next flag to pick from our main
        f.insert(point_key("B", "B1"), FlagState::Theirs);
        let sn = snap(&l, &f, 1);
        assert_eq!(sn.implied.get(&1), None);
        assert_eq!(sn.next, Some(1));
    }

    #[test]
    fn active_flag_is_the_target() {
        let l = layer();
        let mut f = BTreeMap::new();
        f.insert(point_key("B", "B1"), FlagState::Active);
        let s = situation(&l, &f, 1, 1.0, 0.4);
        assert_eq!(s.targets.len(), 1);
        assert_eq!(s.targets[0].x, 2000.0);
    }

    /// A RAAS graph layer with no lane list: M1 - A - (B1 | B2) - C - (D1 | D2) - M2.
    fn graph_layer(mode: &str) -> Layer {
        let mut l = layer();
        l.gamemode = mode.into();
        l.lanes = vec![];
        l.slots = vec![
            slot("00-M1", Some(1), 0.0, &[("Main", 0.0)]),
            slot("A", None, 1000.0, &[("A", 1000.0)]),
            slot("B1", None, 2000.0, &[("B1", 2000.0)]),
            slot("B2", None, 2200.0, &[("B2", 2200.0)]),
            slot("C", None, 3000.0, &[("C", 3000.0)]),
            slot("D1", None, 4000.0, &[("D1", 4000.0)]),
            slot("D2", None, 4200.0, &[("D2", 4200.0)]),
            slot("100-M2", Some(2), 5000.0, &[("Main", 5000.0)]),
        ];
        let e = |a: &str, b: &str| (a.to_string(), b.to_string());
        l.edges = vec![
            e("00-M1", "A"), e("A", "B1"), e("A", "B2"), e("B1", "C"), e("B2", "C"),
            e("C", "D1"), e("C", "D2"), e("D1", "100-M2"), e("D2", "100-M2"),
        ];
        l
    }

    #[test]
    fn graph_layers_get_one_lane_per_path_and_numbers_by_step() {
        let l = graph_layer("RAAS");
        assert_eq!(graph_lanes(&l).len(), 4);
        let sn = snap(&l, &BTreeMap::new(), 1);
        assert_eq!(sn.lanes, 4);
        // A=1, B1/B2 share 2, C=3, D1/D2 share 4; mains have none
        assert_eq!(sn.numbers, vec![None, Some(1), Some(2), Some(2), Some(3), Some(4), Some(4), None]);
        assert_eq!(sn.next, Some(1));
        // from Team 2's side the count starts at their first flag
        let sn = snap(&l, &BTreeMap::new(), 2);
        assert_eq!(sn.numbers, vec![None, Some(4), Some(3), Some(3), Some(2), Some(1), Some(1), None]);
    }

    #[test]
    fn theirs_on_a_skipped_flag_snaps_the_lane_and_implies_the_rest() {
        let l = graph_layer("RAAS");
        let mut f = BTreeMap::new();
        // we're Team 1; they hold B1 though nobody set C or D: those sit between B1 and their
        // main on every lane through B1, so they're theirs, and B2 is off the lane
        f.insert(point_key("B1", "B1"), FlagState::Theirs);
        let sn = snap(&l, &f, 1);
        assert_eq!(sn.lanes, 2);
        assert_eq!(sn.implied.get(&4), Some(&FlagState::Theirs));
        assert_eq!(sn.implied.get(&5), Some(&FlagState::Theirs));
        assert_eq!(sn.implied.get(&6), Some(&FlagState::Theirs));
        assert_eq!(sn.implied.get(&1), None);
        assert!(!sn.order.contains(&3));
        assert_eq!(sn.next, Some(1));
        assert!(!situation(&l, &f, 1, 1.0, 0.4).candidates[3]);
        f.insert(point_key("A", "A"), FlagState::Ours);
        assert_eq!(snap(&l, &f, 1).next, None);
        // setting C ours from scratch marks A, which every lane runs through; B1 and B2 are both
        // implied ours but stay unmarked, since only one of them is in play
        let sn = snap(&l, &BTreeMap::from([(point_key("C", "C"), FlagState::Ours)]), 1);
        assert_eq!(sn.implied.get(&2), Some(&FlagState::Ours));
        let only_c = chain_before(&l, &BTreeMap::new(), &point_key("C", "C"), 1);
        assert_eq!(only_c, vec![1]);
    }

    #[test]
    fn invasion_defenders_hold_every_flag_the_attackers_have_not_taken() {
        let l = graph_layer("Invasion");
        // we defend (Team 2): with no picks, every flag is ours
        let sn = snap(&l, &BTreeMap::new(), 2);
        assert!((1..=6).all(|i| sn.implied.get(&i) == Some(&FlagState::Ours)));
        // the attackers took B1: A behind it is theirs, C and D are still ours
        let mut f = BTreeMap::new();
        f.insert(point_key("B1", "B1"), FlagState::Theirs);
        let sn = snap(&l, &f, 2);
        assert_eq!(sn.implied.get(&1), Some(&FlagState::Theirs));
        assert_eq!(sn.implied.get(&4), Some(&FlagState::Ours));
        assert_eq!(sn.implied.get(&5), Some(&FlagState::Ours));
        // we attack (Team 1): flags past our furthest capture are theirs
        let mut f = BTreeMap::new();
        f.insert(point_key("C", "C"), FlagState::Ours);
        let sn = snap(&l, &f, 1);
        assert_eq!(sn.implied.get(&1), Some(&FlagState::Ours));
        assert_eq!(sn.implied.get(&5), Some(&FlagState::Theirs));
    }

    #[test]
    fn invasion_situation_respects_attacker_and_no_retake_rule() {
        // Linear Invasion layer: M1 (team 1 attackers) -> F1 -> F2 -> F3 -> M2 (team 2 defenders).
        let mut l = layer();
        l.gamemode = "Invasion".into();
        l.lanes = vec![];
        l.slots = vec![
            slot("M1", Some(1), 0.0, &[("Main1", 0.0)]),
            slot("F1", None, 1000.0, &[("F1", 1000.0)]),
            slot("F2", None, 2000.0, &[("F2", 2000.0)]),
            slot("F3", None, 3000.0, &[("F3", 3000.0)]),
            slot("M2", Some(2), 4000.0, &[("Main2", 4000.0)]),
        ];
        let e = |a: &str, b: &str| (a.to_string(), b.to_string());
        l.edges = vec![e("M1", "F1"), e("F1", "F2"), e("F2", "F3"), e("F3", "M2")];
        let weight_at = |s: &Situation, x: f32| s.targets.iter().find(|t| (t.x - x).abs() < 1e-3).map_or(0.0, |t| t.w);

        // We attack (my_team = 1, enemy_team = 2): unmarked defender flags hold F1 as frontline, not F3.
        let s = situation(&l, &BTreeMap::new(), 1, 1.0, 0.4);
        assert!((weight_at(&s, 1000.0) - 0.4).abs() < 1e-6, "{:?}", s.targets);
        assert_eq!(weight_at(&s, 3000.0), 0.0);

        // F1 fell (Ours) and F2/F3 marked Theirs: enemy defends F2 and cannot retake fallen F1.
        let mut f = BTreeMap::new();
        f.insert(point_key("F1", "F1"), FlagState::Ours);
        f.insert(point_key("F2", "F2"), FlagState::Theirs);
        f.insert(point_key("F3", "F3"), FlagState::Theirs);
        let s = situation(&l, &f, 1, 1.0, 0.4);
        assert!((weight_at(&s, 2000.0) - 0.4).abs() < 1e-6, "{:?}", s.targets);
        assert_eq!(weight_at(&s, 1000.0), 0.0);

        // We defend (my_team = 2, enemy_team = 1): with no Theirs marks, attackers target F1.
        let s = situation(&l, &BTreeMap::new(), 2, 1.0, 0.4);
        assert!((weight_at(&s, 1000.0) - 0.6).abs() < 1e-6, "{:?}", s.targets);
        assert_eq!(weight_at(&s, 2000.0), 0.0);

        // F1 unmarked (fallen) and F2 marked Theirs: attackers defend F2 and attack F3 (not F1).
        let mut f = BTreeMap::new();
        f.insert(point_key("F2", "F2"), FlagState::Theirs);
        let s = situation(&l, &f, 2, 1.0, 0.4);
        assert!((weight_at(&s, 2000.0) - 0.4).abs() < 1e-6, "{:?}", s.targets);
        assert!((weight_at(&s, 3000.0) - 0.6).abs() < 1e-6, "{:?}", s.targets);
        assert_eq!(weight_at(&s, 1000.0), 0.0);
    }

    /// Jensen's Range (Training) has no flags at all: nothing may index into an empty lane.
    #[test]
    fn a_layer_with_no_flags_does_not_panic() {
        let mut l = layer();
        l.gamemode = "Training".into();
        l.slots = vec![];
        l.lanes = vec![];
        assert!(lane_seqs(&l, 2).is_empty());
        let s = situation(&l, &BTreeMap::new(), 1, 1.0, 0.4);
        assert!(s.lanes.is_empty() && s.targets.is_empty());
        let sn = snap(&l, &BTreeMap::new(), 1);
        assert_eq!(sn.next, None);
        let _ = flag_sets(&l);
    }

    #[test]
    fn graph_lanes_take_cross_links() {
        // M1 - A - (B | C) - M2 with a cross link B -> C, as on Yehorivka RAAS (the quarry links
        // straight to the airfield): a lane can run A - B - C, so after C (first from Team 2's
        // main) the next flag can be B
        let mut l = layer();
        l.lanes = vec![];
        l.slots = vec![
            slot("M1", Some(1), 0.0, &[("Main", 0.0)]),
            slot("A", None, 1000.0, &[("A", 1000.0)]),
            slot("B", None, 2000.0, &[("B", 2000.0)]),
            slot("C", None, 2000.0, &[("C", 2050.0)]),
            slot("M2", Some(2), 3000.0, &[("Main", 3000.0)]),
        ];
        let e = |a: &str, b: &str| (a.to_string(), b.to_string());
        l.edges = vec![e("M1", "A"), e("A", "B"), e("A", "C"), e("B", "C"), e("B", "M2"), e("C", "M2")];
        assert_eq!(graph_lanes(&l).len(), 3);
        let mut f = BTreeMap::new();
        f.insert(point_key("C", "C"), FlagState::Ours);
        let s = situation(&l, &f, 2, 1.0, 0.4);
        assert!(s.candidates[2], "B is still possible after C");
        let sn = snap(&l, &f, 2);
        assert_eq!(sn.lanes, 2);
        assert!(sn.order.contains(&2));
    }

    #[test]
    fn graph_lanes_read_links_both_ways_when_their_direction_gives_no_path() {
        let mut l = graph_layer("RAAS");
        for e in &mut l.edges {
            std::mem::swap(&mut e.0, &mut e.1);
        }
        assert_eq!(graph_lanes(&l).len(), 4);
    }

    /// Manicouagan RAAS in small: every lane lists its own copy of the zones it shares with others.
    fn shared_layer() -> Layer {
        let mut l = layer();
        let main = |id: &str, t, x| slot(id, Some(t), x, &[("Main", x)]);
        l.slots = vec![
            main("M1", 1, 0.0),
            slot("A1", None, 1000.0, &[("Diefenbunker", 1000.0), ("Logging Camp", 1300.0)]),
            slot("A2", None, 2000.0, &[("Lost Reservists", 2000.0), ("Garrison", 2300.0)]),
            slot("B1", None, 1000.0, &[("Gold Mine", 1100.0), ("Diefenbunker", 1000.0)]),
            slot("B2", None, 2000.0, &[("Cannabis Farm", 2100.0), ("Lost Reservists", 2000.0)]),
            slot("C1", None, 1000.0, &[("Gold Mine", 1100.0), ("Diefenbunker", 1000.0)]),
            slot("C2", None, 2000.0, &[("Cannabis Farm", 2100.0), ("Warehouses", 2200.0)]),
            main("M2", 2, 3000.0),
        ];
        let lane = |n: &str| Lane { name: n.into(), slots: vec!["M1".into(), format!("{n}1"), format!("{n}2"), "M2".into()] };
        l.lanes = vec![lane("A"), lane("B"), lane("C")];
        l
    }

    fn pick(l: &Layer, st: &mut EditState, name: &str, state: FlagState, my_team: u8) {
        let z = zones(l, &flags_at(l, st, 1e9), my_team);
        let z = z.iter().find(|z| z.open && l.slots[z.slot].points[z.point].name == name).unwrap_or_else(|| panic!("{name} can't be picked"));
        let t = st.flag_events.len() as f32;
        st.flag_events.push(FlagEvent { t, key: point_key(&l.slots[z.slot].id, name), state });
    }

    fn open_names(l: &Layer, st: &EditState) -> Vec<String> {
        let mut v: Vec<String> = zones(l, &flags_at(l, st, 1e9), 1).iter().filter(|z| z.open).map(|z| l.slots[z.slot].points[z.point].name.clone()).collect();
        v.sort();
        v
    }

    #[test]
    fn a_zone_in_several_lanes_is_one_flag() {
        let l = shared_layer();
        let mut st = EditState::default();
        assert_eq!(open_names(&l, &st), ["Cannabis Farm", "Diefenbunker", "Garrison", "Gold Mine", "Logging Camp", "Lost Reservists", "Warehouses"]);
        // every lane has Diefenbunker: all three stay possible, with all of their second flags
        pick(&l, &mut st, "Diefenbunker", FlagState::Ours, 1);
        let s = situation(&l, &flags_at(&l, &st, 1e9), 1, 1.0, 0.4);
        assert_eq!((s.lanes.len(), s.split), (3, false));
        assert_eq!(open_names(&l, &st), ["Cannabis Farm", "Diefenbunker", "Garrison", "Lost Reservists", "Warehouses"]);
        // lanes B and C are left; a hidden copy in lane A takes no part
        pick(&l, &mut st, "Cannabis Farm", FlagState::Theirs, 1);
        let s = situation(&l, &flags_at(&l, &st, 1e9), 1, 1.0, 0.4);
        assert_eq!(s.lanes.iter().map(|l| l.0).collect::<Vec<_>>(), [1, 2]);
        assert!(!s.split);
        assert_eq!(open_names(&l, &st), ["Cannabis Farm", "Diefenbunker"]);
        // setting it back to unknown clears every copy
        pick(&l, &mut st, "Cannabis Farm", FlagState::Neutral, 1);
        pick(&l, &mut st, "Diefenbunker", FlagState::Neutral, 1);
        assert!(flags_at(&l, &st, 1e9).is_empty());
    }

    /// Walk every pair of zones a lane can have, on either side: whatever was picked first, the
    /// lane's next zone is on the map and can be picked, and the picks never contradict (#155).
    #[test]
    fn every_zone_of_a_possible_lane_can_be_picked() {
        for l in [shared_layer(), layer(), graph_layer("RAAS"), graph_layer("Invasion")] {
            for team in [1, 2] {
                for seq in lane_seqs(&l, 3 - team) {
                    let steps: Vec<usize> = seq.into_iter().filter(|&s| l.slots[s].team.is_none()).collect();
                    for (&a, &b) in steps.iter().zip(&steps[1..]) {
                        for (first, second) in [(a, b), (b, a)] {
                            for p in &l.slots[first].points {
                                for q in &l.slots[second].points {
                                    let mut st = EditState::default();
                                    pick(&l, &mut st, &p.name, FlagState::Ours, team);
                                    pick(&l, &mut st, &q.name, FlagState::Active, team);
                                    assert!(!situation(&l, &flags_at(&l, &st, 1e9), team, 1.0, 0.4).split);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ours_does_not_guess_the_point_of_an_earlier_cluster() {
        // A has two points: B ours implies A ours, but which point is live is still open
        let l = layer();
        assert!(chain_before(&l, &BTreeMap::new(), &point_key("B", "B1"), 1).is_empty());
        let f = BTreeMap::from([(point_key("B", "B1"), FlagState::Ours)]);
        let open: Vec<Zone> = zones(&l, &f, 1).into_iter().filter(|z| z.open && z.slot == 1).collect();
        assert_eq!(open.len(), 2);
        assert!(open.iter().all(|z| z.implied == Some(FlagState::Ours)));
    }

    #[test]
    fn a_zone_in_two_clusters_of_one_lane_leaves_the_other_cluster_open() {
        // C1 and C2 both list X: once X is live in one, the other's Y must still be there to pick
        let mut l = layer();
        l.slots = vec![
            slot("M1", Some(1), 0.0, &[("Main", 0.0)]),
            slot("C1", None, 1000.0, &[("X", 1000.0), ("Y", 1200.0)]),
            slot("C2", None, 1000.0, &[("X", 1000.0), ("Y", 1200.0)]),
            slot("M2", Some(2), 3000.0, &[("Main", 3000.0)]),
        ];
        l.lanes = vec![Lane { name: "L".into(), slots: l.slots.iter().map(|s| s.id.clone()).collect() }];
        let mut st = EditState::default();
        pick(&l, &mut st, "X", FlagState::Ours, 1);
        assert_eq!(open_names(&l, &st), ["X", "Y"]);
    }

    fn prob_of(ps: &[ZoneProb], name: &str) -> f32 {
        ps.iter().find(|z| z.name == name).unwrap_or_else(|| panic!("{name} not listed")).prob
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn point_odds_on_two_lanes() {
        // north M1 - A{A1|A2} - B - M2, south M1 - A{A1|A2} - C - M2. By hand: each lane 1/2, each of
        // A's zones 1/2 on either lane, B and C only on their own lane, so 1/2 each.
        let l = layer();
        let ps = raas_point_probabilities(&l, &BTreeMap::new());
        assert_eq!(ps.len(), 4);
        for n in ["A1", "A2", "B1", "C1"] {
            assert!(close(prob_of(&ps, n), 0.5), "{n}");
        }
        assert!(ps.iter().all(|z| z.total_valid_lanes == 2));
        assert_eq!(ps.iter().find(|z| z.name == "A1").unwrap().matching_lanes, 2);
        // A2 seen: A1 is out, the confirmed zone itself is no longer listed
        let f = BTreeMap::from([(point_key("A", "A2"), FlagState::ConfirmedNeutral)]);
        let ps = raas_point_probabilities(&l, &f);
        assert!(ps.iter().all(|z| z.name != "A2"));
        assert!(close(prob_of(&ps, "A1"), 0.0));
        assert!(close(prob_of(&ps, "B1"), 0.5) && close(prob_of(&ps, "C1"), 0.5));
        // C1 theirs: only the south lane is left
        let f = BTreeMap::from([(point_key("C", "C1"), FlagState::Theirs)]);
        let ps = raas_point_probabilities(&l, &f);
        assert!(close(prob_of(&ps, "B1"), 0.0));
        assert!(close(prob_of(&ps, "A1"), 0.5));
        let b = ps.iter().find(|z| z.name == "B1").unwrap();
        assert_eq!((b.matching_lanes, b.total_valid_lanes), (0, 1));
        assert_eq!(ps[0].name, "A1", "most likely first, ties by name");
    }

    #[test]
    fn point_odds_follow_shared_zones() {
        // Manicouagan in small. Worked by hand with three lanes of 1/3 and a 1/2 roll per cluster:
        // Diefenbunker is in every lane: 1/2. Logging Camp only lane A: 1/3 x 1/2 = 1/6.
        // Gold Mine in B and C: 2/3 x 1/2 = 1/3. Lost Reservists in A and B: 1/3. Cannabis Farm 1/3.
        let l = shared_layer();
        let ps = raas_point_probabilities(&l, &BTreeMap::new());
        assert_eq!(ps.len(), 7);
        for (n, p) in [("Diefenbunker", 0.5), ("Logging Camp", 1.0 / 6.0), ("Gold Mine", 1.0 / 3.0), ("Lost Reservists", 1.0 / 3.0), ("Garrison", 1.0 / 6.0), ("Cannabis Farm", 1.0 / 3.0), ("Warehouses", 1.0 / 6.0)] {
            assert!(close(prob_of(&ps, n), p), "{n}: {}", prob_of(&ps, n));
        }
        assert_eq!(ps[0].name, "Diefenbunker");
        // Diefenbunker seen: every lane rolls it with chance 1/2, so all three stay as likely. Its
        // cluster mates are out; Lost Reservists is in A and B: (1/2 + 1/2) / 3 = 1/3
        let mut st = EditState::default();
        pick(&l, &mut st, "Diefenbunker", FlagState::Ours, 1);
        let ps = raas_point_probabilities(&l, &flags_at(&l, &st, 1e9));
        assert!(close(prob_of(&ps, "Logging Camp"), 0.0) && close(prob_of(&ps, "Gold Mine"), 0.0));
        assert!(close(prob_of(&ps, "Lost Reservists"), 1.0 / 3.0));
        assert!(close(prob_of(&ps, "Warehouses"), 1.0 / 6.0));
        // the zones still open on the map are exactly the ones with a chance
        let mut live: Vec<String> = ps.iter().filter(|z| z.prob > 0.0).map(|z| z.name.clone()).collect();
        live.sort();
        assert_eq!(live, ["Cannabis Farm", "Garrison", "Lost Reservists", "Warehouses"]);
        // Cannabis Farm seen too: it fills the second cluster of B and C, so nothing else is left
        pick(&l, &mut st, "Cannabis Farm", FlagState::Theirs, 1);
        let ps = raas_point_probabilities(&l, &flags_at(&l, &st, 1e9));
        assert!(ps.iter().all(|z| close(z.prob, 0.0) && z.total_valid_lanes == 2));
    }

    #[test]
    fn a_zone_in_two_clusters_of_one_lane_is_counted_exactly() {
        // one lane, C1{X|Y} then C2{X|Y}; X seen. The rolls that hold X: XX, XY, YX, each 1/4, so Y
        // is in play in two of three: 2/3. Slot-by-slot reasoning would wrongly give 0 or 1/2.
        let mut l = layer();
        l.slots = vec![
            slot("M1", Some(1), 0.0, &[("Main", 0.0)]),
            slot("C1", None, 1000.0, &[("X", 1000.0), ("Y", 1200.0)]),
            slot("C2", None, 1000.0, &[("X", 1000.0), ("Y", 1200.0)]),
            slot("M2", Some(2), 3000.0, &[("Main", 3000.0)]),
        ];
        l.lanes = vec![Lane { name: "L".into(), slots: l.slots.iter().map(|s| s.id.clone()).collect() }];
        let ps = raas_point_probabilities(&l, &BTreeMap::new());
        // no picks: X is missed only by YY, 1/4
        assert!(close(prob_of(&ps, "X"), 0.75) && close(prob_of(&ps, "Y"), 0.75));
        let mut f = BTreeMap::new();
        for k in copies_of(&l, &point_key("C1", "X")) {
            f.insert(k, FlagState::Ours);
        }
        let ps = raas_point_probabilities(&l, &f);
        assert_eq!(ps.len(), 1);
        assert!(close(prob_of(&ps, "Y"), 2.0 / 3.0), "{}", prob_of(&ps, "Y"));
    }

    #[test]
    fn a_lane_that_needs_luck_to_hold_a_zone_weighs_less() {
        // lane P: M1 - Q - W - M2 (Q certain); lane R: M1 - {Q|Z} - M2. Before any pick Z = 1/2 x 1/2
        // = 1/4 and W = 1/2. Q seen: P rolls it with chance 1, R with 1/2, so P is twice as likely
        // as R. Z is only on R, and there Q took its cluster, so Z drops to 0.
        let mut l = layer();
        l.slots = vec![
            slot("M1", Some(1), 0.0, &[("Main", 0.0)]),
            slot("P", None, 1000.0, &[("Q", 1000.0)]),
            slot("R", None, 1000.0, &[("Q", 1000.0), ("Z", 1500.0)]),
            slot("S", None, 2000.0, &[("W", 2000.0)]),
            slot("M2", Some(2), 3000.0, &[("Main", 3000.0)]),
        ];
        let lane = |n: &str, s: &[&str]| Lane { name: n.into(), slots: s.iter().map(|x| x.to_string()).collect() };
        l.lanes = vec![lane("P", &["M1", "P", "S", "M2"]), lane("R", &["M1", "R", "M2"])];
        let ps = raas_point_probabilities(&l, &BTreeMap::new());
        assert!(close(prob_of(&ps, "Z"), 0.25) && close(prob_of(&ps, "W"), 0.5));
        let f: BTreeMap<String, FlagState> = copies_of(&l, &point_key("P", "Q")).into_iter().map(|k| (k, FlagState::Ours)).collect();
        let ps = raas_point_probabilities(&l, &f);
        // Bayes: P(lane P | Q) = 1 / (1 + 1/2) = 2/3
        assert!(close(prob_of(&ps, "W"), 2.0 / 3.0), "{}", prob_of(&ps, "W"));
        assert!(close(prob_of(&ps, "Z"), 0.0));
        assert!(ps.iter().all(|z| z.total_valid_lanes == 2));
    }

    #[test]
    fn graph_lane_odds_split_each_step() {
        // four paths through B1|B2 and D1|D2: each branch is in half of them
        let l = graph_layer("RAAS");
        let ps = raas_point_probabilities(&l, &BTreeMap::new());
        for (n, p) in [("A", 1.0), ("B1", 0.5), ("B2", 0.5), ("C", 1.0), ("D1", 0.5), ("D2", 0.5)] {
            assert!(close(prob_of(&ps, n), p), "{n}");
        }
        assert!(ps.iter().all(|z| z.total_valid_lanes == 4));
        let f = BTreeMap::from([(point_key("D2", "D2"), FlagState::Theirs)]);
        let ps = raas_point_probabilities(&l, &f);
        assert!(close(prob_of(&ps, "D1"), 0.0) && close(prob_of(&ps, "B1"), 0.5));
        assert_eq!(ps.iter().find(|z| z.name == "B1").unwrap().matching_lanes, 1);
    }

    #[test]
    fn picks_no_lane_holds_fall_back_to_the_best_lanes() {
        // B1 and C1 are on different lanes: each lane holds one pick, so both stay, A's zones 1/2
        let l = layer();
        let f = BTreeMap::from([(point_key("B", "B1"), FlagState::Ours), (point_key("C", "C1"), FlagState::Ours)]);
        let ps = raas_point_probabilities(&l, &f);
        assert!(ps.iter().all(|z| z.total_valid_lanes == 2));
        assert!(close(prob_of(&ps, "A1"), 0.5));
    }

    #[test]
    fn narrowing_hints_count_lanes() {
        let l = shared_layer();
        let none = BTreeMap::new();
        let h = raas_narrowing_hint(&l, &none, &point_key("B2", "Cannabis Farm")).unwrap();
        assert_eq!((h.lanes_before, h.lanes_after, h.fits), (3, 2, true));
        assert!(close(h.prob, 1.0 / 3.0));
        assert_eq!(h.text(), "Confirming Cannabis Farm narrows 3 lanes to 2");
        let h = raas_narrowing_hint(&l, &none, &point_key("A1", "Logging Camp")).unwrap();
        assert_eq!((h.lanes_before, h.lanes_after), (3, 1));
        assert_eq!(h.text(), "Confirming Logging Camp narrows 3 lanes to 1");
        // Diefenbunker is in every lane: no narrowing; any copy's key gives the same answer
        for k in [point_key("A1", "Diefenbunker"), point_key("C1", "Diefenbunker")] {
            let h = raas_narrowing_hint(&l, &none, &k).unwrap();
            assert_eq!((h.lanes_before, h.lanes_after), (3, 3));
            assert_eq!(h.text(), "Confirming Diefenbunker leaves 3 lanes");
        }
        // after Logging Camp, Gold Mine can't be in play any more
        let f: BTreeMap<String, FlagState> = copies_of(&l, &point_key("A1", "Logging Camp")).into_iter().map(|k| (k, FlagState::Ours)).collect();
        let h = raas_narrowing_hint(&l, &f, &point_key("B1", "Gold Mine")).unwrap();
        assert!(!h.fits);
        assert_eq!(h.text(), "Gold Mine does not fit the confirmed flags");
        assert!(raas_narrowing_hint(&l, &none, "nope").is_none());
    }

    #[test]
    fn point_odds_on_a_layer_with_no_flags() {
        let mut l = layer();
        l.slots = vec![];
        l.lanes = vec![];
        assert!(raas_point_probabilities(&l, &BTreeMap::new()).is_empty());
    }
}
