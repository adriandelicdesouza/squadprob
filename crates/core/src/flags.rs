//! Flag reasoning: which point of each cluster is live, which lanes are still possible, and where
//! the enemy is likely heading (objectives to attack and defend, and the lane corridor between them).

use crate::data::{Layer, Slot};
use crate::session::{point_key, FlagState};
use std::collections::BTreeMap;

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
        // no lane data: all flags in order
        let mut all: Vec<usize> = (0..layer.slots.len()).collect();
        all.sort_by_key(|&i| (layer.slots[i].team.map(|t| if t == 1 { -1 } else { 1 }).unwrap_or(0), layer.slots[i].order));
        seqs.push(all);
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
    // a lane is ruled out when a slot off it has a confirmed point
    // only flags that sit on a lane are evidence for which lane is live; a pick off every lane says nothing
    let on_lane: Vec<bool> = (0..layer.slots.len()).map(|i| seqs.iter().any(|q| q.contains(&i))).collect();
    let confirmed: Vec<usize> = (0..slots.len())
        .filter(|&i| slots[i].live.is_some() && layer.slots[i].team.is_none() && on_lane[i])
        .collect();
    let mut ok: Vec<usize> = (0..seqs.len()).filter(|&l| confirmed.iter().all(|c| seqs[l].contains(c))).collect();
    let split = ok.is_empty() && !confirmed.is_empty();
    let lanes: Vec<(usize, f32)> = if split {
        // picks that no single lane explains: the lane that explains the most picks wins outright,
        // and only a tie between lanes shares the weight
        ok = (0..seqs.len()).collect();
        let hits: Vec<usize> = ok.iter().map(|&l| confirmed.iter().filter(|c| seqs[l].contains(c)).count()).collect();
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
        for &l in &ok {
            let wl = lanes.iter().find(|(x, _)| *x == l).map_or(0.0, |(_, w)| *w);
            let seq = &seqs[l];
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

/// The lane the picks point to, read from our main outward: flags confirmed on it imply the
/// states of the flags behind (Ours, Active) or beyond (Theirs) them, and the next flag to pick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snap {
    /// The lane index, when one lane carries the picks (not split between lanes).
    pub lane: Option<usize>,
    /// Slot index -> state implied by the picks, for slots the user hasn't set.
    pub implied: BTreeMap<usize, FlagState>,
    /// The first flag on the lane from our main that nothing has decided yet.
    pub next: Option<usize>,
    /// The lane's flags in pick order, from our main outward (slot indices).
    pub order: Vec<usize>,
}

pub fn snap(layer: &Layer, flags: &BTreeMap<String, FlagState>, my_team: u8) -> Snap {
    let enemy_team = if my_team == 1 { 2 } else { 1 };
    let sit = situation(layer, flags, my_team, 1.0, 0.4);
    let mut out = Snap::default();
    if sit.split || sit.lanes.is_empty() {
        return out;
    }
    let best = sit.lanes.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)).map(|(l, _)| l);
    let Some(lane) = best else { return out };
    let seqs = lane_seqs(layer, enemy_team);
    let Some(enemy_first) = seqs.get(lane) else { return out };
    // lane_seqs runs from the enemy main; our order runs from ours
    let ours_first: Vec<usize> = enemy_first.iter().rev().copied().filter(|&i| layer.slots[i].team.is_none()).collect();
    out.lane = Some(lane);
    out.order = ours_first.clone();
    let decided = |i: usize| flags_of(layer, flags, i).is_some();
    for (p, &si) in ours_first.iter().enumerate() {
        match slot_view(&layer.slots[si], flags).state {
            FlagState::Ours | FlagState::Active => {
                // we hold this flag: the ones behind it (toward our main) are ours too
                for &q in &ours_first[..p] {
                    if !decided(q) {
                        out.implied.insert(q, FlagState::Ours);
                    }
                }
            }
            FlagState::Theirs => {
                // they hold this flag: the ones beyond it (toward their main) are theirs
                for &q in &ours_first[p + 1..] {
                    if !decided(q) {
                        out.implied.insert(q, FlagState::Theirs);
                    }
                }
            }
            _ => {}
        }
    }
    out.next = ours_first.iter().copied().find(|&q| !decided(q) && !out.implied.contains_key(&q));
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

/// Flags on the lane that come before slot `slot` when counting from our main (in pick order):
/// the ones that must also be ours if `slot` is ours. Empty when the slot is on no lane.
pub fn chain_before(layer: &Layer, slot: usize, my_team: u8) -> Vec<usize> {
    let enemy_team = if my_team == 1 { 2 } else { 1 };
    let seqs = lane_seqs(layer, enemy_team);
    let Some(enemy_first) = seqs.iter().find(|q| q.contains(&slot)) else { return Vec::new() };
    let ours_first: Vec<usize> = enemy_first.iter().rev().copied().filter(|&i| layer.slots[i].team.is_none()).collect();
    match ours_first.iter().position(|&i| i == slot) {
        Some(p) => ours_first[..p].to_vec(),
        None => Vec::new(),
    }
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
            border: vec![],
            units: Default::default(),
            default_units: Default::default(),
        }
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
}
