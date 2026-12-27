//! The enemy vehicle board (#247): which of a unit's vehicles can be on the field at a moment, which
//! haven't reached their first spawn yet, and when lost ones can return.
//!
//! It works from the unit data's timers and from what was logged, never from the game, so it says what
//! *can* be out. A sighting beats a timer: a vehicle marked on the map is out, whatever the data says.

use crate::data::Vehicle;
use crate::field::superseded_at;
use crate::rules::Config;
use crate::session::{Mark, MarkKind, VehicleLoss};

/// A mark ended as destroyed and a loss logged this close together (s) are the same vehicle.
const SAME_LOSS_S: f32 = 60.0;

/// All vehicles of one name in the unit, at one moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    pub name: String,
    pub class: String,
    /// Tanks, infantry fighting vehicles and gun carriers: the ones worth a warning.
    pub heavy: bool,
    pub total: u32,
    /// How many can be on the field.
    pub out: u32,
    /// How many of those are marked on the map, and when the latest of them was seen.
    pub seen: u32,
    pub seen_t: Option<f32>,
    /// Match times of first spawns still to come, soonest first.
    pub first: Vec<f32>,
    /// Match times when lost ones can return, soonest first.
    pub back: Vec<f32>,
    /// Lost for good: these never respawn.
    pub gone: u32,
    /// The latest timer that ran out, and whether it was a return (true) or a first spawn (false).
    pub came: Option<(f32, bool)>,
}

pub fn is_heavy(class: &str) -> bool {
    matches!(class, "MBT" | "IFV" | "MGS")
}

/// Where a class stands on the board: the dangerous ones first, trucks last.
fn rank(class: &str) -> usize {
    const ORDER: [&str; 15] = ["MBT", "IFV", "MGS", "TD", "AH", "RSV", "APC", "SPA", "SPAA", "MSV", "MRAP", "LTV", "UH", "BOAT", "ULTV"];
    match class {
        "TRAN" => ORDER.len() + 1,
        "LOGI" => ORDER.len() + 2,
        c => ORDER.iter().position(|o| *o == c).unwrap_or(ORDER.len()),
    }
}

/// One vehicle of the unit.
#[derive(Clone, Copy, Default)]
struct Slot {
    /// Match time from which it can be out; infinite when it never returns.
    from: f32,
    lost: bool,
    /// Known to be out from a mark, not from its timer.
    marked: bool,
    seen: Option<f32>,
}

enum Event {
    Seen(u32),
    /// Lost, with the minutes until it can return (0 = never).
    Lost(f32),
}

/// The name in the roster that a mark stands for: its exact vehicle, or its class when the unit has
/// only one vehicle of that class.
fn name_of<'a>(roster: &'a [Vehicle], m: &Mark) -> Option<&'a str> {
    if let Some(raw) = &m.vehicle {
        return roster.iter().find(|v| &v.raw_type == raw).map(|v| v.name.as_str());
    }
    let class = m.vclass.as_ref()?;
    let mut of_class = roster.iter().filter(|v| &v.veh_type == class).map(|v| v.name.as_str());
    let first = of_class.next()?;
    of_class.all(|n| n == first).then_some(first)
}

/// The board of `team`'s unit at match time `t`. `marks` are the live marks; the vehicle ones are enemies.
pub fn board(roster: &[Vehicle], team: u8, losses: &[VehicleLoss], marks: &[Mark], t: f32, cfg: &Config) -> Vec<Row> {
    let mut names: Vec<&str> = Vec::new();
    for v in roster {
        if !names.contains(&v.name.as_str()) {
            names.push(&v.name);
        }
    }
    let mut rows: Vec<Row> = names.into_iter().map(|n| row(roster, n, team, losses, marks, t, cfg)).filter(|r| r.total > 0).collect();
    rows.sort_by(|a, b| rank(&a.class).cmp(&rank(&b.class)).then_with(|| a.name.cmp(&b.name)));
    rows
}

fn row(roster: &[Vehicle], name: &str, team: u8, losses: &[VehicleLoss], marks: &[Mark], t: f32, cfg: &Config) -> Row {
    let entries: Vec<&Vehicle> = roster.iter().filter(|v| v.name == name).collect();
    let mut slots: Vec<Slot> = Vec::new();
    for v in &entries {
        slots.extend((0..v.count).map(|_| Slot { from: v.delay.max(0.0) * 60.0, ..Default::default() }));
    }
    let mut events: Vec<(f32, Event)> = losses.iter().filter(|l| l.team == team && l.vehicle == name && l.t <= t).map(|l| (l.t, Event::Lost(l.respawn_min))).collect();
    let mut logged: Vec<f32> = losses.iter().filter(|l| l.team == team && l.vehicle == name).map(|l| l.t).collect();
    let mine: Vec<&Mark> = marks.iter().filter(|m| m.kind == MarkKind::Vehicle && m.t <= t && name_of(roster, m) == Some(name)).collect();
    // a vehicle marked again further on is one vehicle, not two
    let moved = superseded_at(&mine, cfg);
    for m in &mine {
        let next = moved.get(&m.id).copied();
        match m.end.filter(|e| *e <= t) {
            None if next.is_none() => events.push((m.t, Event::Seen(m.count))),
            Some(e) if next.is_none_or(|n| n > e) => {
                // "Lost" on a mark also logs the loss, and one may have been logged by hand
                let same = logged.iter().enumerate().map(|(i, l)| (i, (l - e).abs())).filter(|x| x.1 <= SAME_LOSS_S).min_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((i, _)) = same {
                    logged.remove(i);
                } else {
                    let v = entries.iter().find(|v| Some(&v.raw_type) == m.vehicle.as_ref()).unwrap_or(&entries[0]);
                    let respawn = VehicleLoss::from_roster(team, v, e).respawn_min;
                    events.extend((0..m.count).map(|_| (e, Event::Lost(respawn))));
                }
            }
            _ => {}
        }
    }
    // a sighting comes before a loss at the same moment
    events.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| matches!(a.1, Event::Lost(_)).cmp(&matches!(b.1, Event::Lost(_)))));
    for (at, e) in events {
        match e {
            Event::Seen(n) => see(&mut slots, n as usize, at),
            Event::Lost(respawn) => {
                // one that can be out, and rather one nobody has marked; else the one due soonest
                let hit = slots.iter_mut().min_by(|a, b| (a.from.max(at), a.seen.is_some()).partial_cmp(&(b.from.max(at), b.seen.is_some())).unwrap());
                if let Some(s) = hit {
                    *s = Slot { from: if respawn > 0.0 { at + respawn * 60.0 } else { f32::INFINITY }, lost: true, ..Default::default() };
                }
            }
        }
    }
    let mut r = Row { name: name.into(), class: entries[0].veh_type.clone(), heavy: is_heavy(&entries[0].veh_type), total: slots.len() as u32, ..Default::default() };
    for s in &slots {
        if s.from <= t {
            r.out += 1;
            if let Some(at) = s.seen {
                r.seen += 1;
                r.seen_t = Some(r.seen_t.map_or(at, |o: f32| o.max(at)));
            }
            if s.from > 0.0 && !s.marked && r.came.is_none_or(|c| c.0 < s.from) {
                r.came = Some((s.from, s.lost));
            }
        } else if s.from.is_infinite() {
            r.gone += 1;
        } else if s.lost {
            r.back.push(s.from);
        } else {
            r.first.push(s.from);
        }
    }
    r.first.sort_by(f32::total_cmp);
    r.back.sort_by(f32::total_cmp);
    r
}

/// `n` vehicles were seen at `at`. When fewer can be out by the timers, those due soonest are out early.
fn see(slots: &mut [Slot], n: usize, at: f32) {
    slots.sort_by(|a, b| (a.from.max(at), a.seen.is_some()).partial_cmp(&(b.from.max(at), b.seen.is_some())).unwrap());
    for s in slots.iter_mut().take(n) {
        if s.from > at {
            s.from = at;
            s.marked = true;
        }
        s.seen = Some(at);
    }
}

/// What a unit can field, counted by role, for the pre-match matchup strip (#463).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Capability {
    pub mbt: u32,
    /// IFVs and gun carriers.
    pub ifv_mgs: u32,
    pub apc: u32,
    pub heli: u32,
    pub logi: u32,
    /// Sum of the ticket cost of every vehicle (count times cost), where the data gives one.
    pub tickets: f32,
}

/// The capability of a unit's vehicles. Counts add up over every entry, so a unit that lists one
/// vehicle twice with different delays counts both.
pub fn capability(roster: &[Vehicle]) -> Capability {
    let mut c = Capability::default();
    for v in roster {
        match v.veh_type.as_str() {
            "MBT" => c.mbt += v.count,
            "IFV" | "MGS" => c.ifv_mgs += v.count,
            "APC" => c.apc += v.count,
            "AH" | "UH" => c.heli += v.count,
            "TRAN" | "LOGI" => c.logi += v.count,
            _ => {}
        }
        c.tickets += v.count as f32 * v.tickets.unwrap_or(0.0);
    }
    c
}

/// Side A minus side B, per role.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CapabilityDelta {
    pub mbt: i32,
    pub ifv_mgs: i32,
    pub apc: i32,
    pub heli: i32,
    pub logi: i32,
    pub tickets: f32,
}

pub fn capability_delta(a: &Capability, b: &Capability) -> CapabilityDelta {
    let d = |x: u32, y: u32| x as i32 - y as i32;
    CapabilityDelta {
        mbt: d(a.mbt, b.mbt),
        ifv_mgs: d(a.ifv_mgs, b.ifv_mgs),
        apc: d(a.apc, b.apc),
        heli: d(a.heli, b.heli),
        logi: d(a.logi, b.logi),
        tickets: a.tickets - b.tickets,
    }
}

/// How far the armor spawn-gap timeline reaches (minutes).
pub const GAP_MINUTES: usize = 20;

/// A stretch where one side has heavy armor out and the other has none yet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GapWindow {
    /// 0 for the first unit, 1 for the second.
    pub leader: usize,
    /// Minutes into the match.
    pub from: f32,
    pub to: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpawnGap {
    /// Heavy vehicles (MBT/IFV/MGS) that have spawned by each minute 0..=20, per side.
    pub heavy: [Vec<u32>; 2],
    pub windows: Vec<GapWindow>,
}

/// Minutes (as in the unit data) of the first heavy spawn, if any.
fn first_heavy(roster: &[Vehicle]) -> Option<f32> {
    roster.iter().filter(|v| is_heavy(&v.veh_type) && v.count > 0).map(|v| v.delay).min_by(|a, b| a.total_cmp(b))
}

/// The 0-20 minute armor spawn-gap between two units. `delay` in the unit data is minutes.
pub fn spawn_gap(a: &[Vehicle], b: &[Vehicle]) -> SpawnGap {
    let by_minute = |r: &[Vehicle]| -> Vec<u32> {
        (0..=GAP_MINUTES).map(|m| r.iter().filter(|v| is_heavy(&v.veh_type) && v.delay <= m as f32).map(|v| v.count).sum()).collect()
    };
    let mut windows = Vec::new();
    let (fa, fb) = (first_heavy(a), first_heavy(b));
    let cap = GAP_MINUTES as f32;
    for (leader, mine, theirs) in [(0, fa, fb), (1, fb, fa)] {
        let Some(from) = mine else { continue };
        if from >= cap {
            continue;
        }
        let to = theirs.map_or(cap, |t| t.min(cap));
        if to > from {
            windows.push(GapWindow { leader, from, to });
        }
    }
    windows.sort_by(|x, y| x.from.total_cmp(&y.from));
    SpawnGap { heavy: [by_minute(a), by_minute(b)], windows }
}

#[cfg(test)]
mod matchup_tests {
    use super::*;

    fn v(class: &str, count: u32, delay: f32, tickets: f32) -> Vehicle {
        serde_json::from_value(serde_json::json!({"type": class, "rawType": format!("BP_{class}"), "vehType": class, "count": count, "delay": delay, "tickets": tickets})).unwrap()
    }

    #[test]
    fn capability_counts_roles_and_tickets() {
        let r = [v("MBT", 2, 0.0, 10.0), v("MBT", 1, 10.0, 10.0), v("IFV", 2, 5.0, 8.0), v("MGS", 1, 5.0, 8.0), v("APC", 3, 0.0, 6.0), v("UH", 1, 0.0, 12.0), v("TRAN", 2, 0.0, 2.0), v("LOGI", 1, 0.0, 2.0)];
        let c = capability(&r);
        assert_eq!((c.mbt, c.ifv_mgs, c.apc, c.heli, c.logi), (3, 3, 3, 1, 3));
        assert_eq!(c.tickets, 30.0 + 24.0 + 18.0 + 12.0 + 4.0 + 2.0);
    }

    #[test]
    fn delta_is_first_minus_second() {
        let a = capability(&[v("MBT", 4, 0.0, 10.0)]);
        let b = capability(&[v("MBT", 1, 0.0, 10.0), v("APC", 2, 0.0, 5.0)]);
        let d = capability_delta(&a, &b);
        assert_eq!((d.mbt, d.apc), (3, -2));
        assert_eq!(d.tickets, 40.0 - 20.0);
    }

    #[test]
    fn gap_window_where_one_side_has_armor_first() {
        // A's tanks come at minute 0, B's at minute 7 (delays are minutes, not seconds)
        let a = [v("MBT", 2, 0.0, 10.0)];
        let b = [v("APC", 3, 0.0, 5.0), v("IFV", 1, 7.0, 8.0)];
        let g = spawn_gap(&a, &b);
        assert_eq!(g.windows, vec![GapWindow { leader: 0, from: 0.0, to: 7.0 }]);
        assert_eq!((g.heavy[0][0], g.heavy[1][6], g.heavy[1][7]), (2, 0, 1));
    }

    #[test]
    fn gap_is_capped_at_twenty_minutes_and_ignores_equal_starts() {
        let a = [v("MBT", 1, 3.0, 10.0)];
        let none = [v("APC", 1, 0.0, 5.0)];
        assert_eq!(spawn_gap(&a, &none).windows, vec![GapWindow { leader: 0, from: 3.0, to: 20.0 }]);
        let same = [v("IFV", 1, 3.0, 8.0)];
        assert!(spawn_gap(&a, &same).windows.is_empty());
        assert!(spawn_gap(&none, &none).windows.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn veh(name: &str, class: &str, count: u32, delay: f32, respawn: f32) -> Vehicle {
        serde_json::from_value(serde_json::json!({"type": name, "rawType": format!("BP_{name}"), "vehType": class, "count": count, "delay": delay, "respawn": respawn})).unwrap()
    }
    fn roster() -> Vec<Vehicle> {
        vec![veh("Truck", "TRAN", 2, 0.0, 3.0), veh("Tank", "MBT", 1, 0.0, 20.0), veh("Tank", "MBT", 1, 10.0, 20.0), veh("Drone", "UH", 1, 0.0, 0.0)]
    }
    fn lost(name: &str, t: f32, respawn_min: f32) -> VehicleLoss {
        VehicleLoss { team: 2, vehicle: name.into(), t, tickets: 0.0, respawn_min, outcome: None }
    }
    fn seen(id: u64, name: &str, x: f32, t: f32) -> Mark {
        Mark { vehicle: Some(format!("BP_{name}")), ..Mark::new(id, MarkKind::Vehicle, x, 0.0, t) }
    }
    fn at(name: &str, losses: &[VehicleLoss], marks: &[Mark], t: f32) -> Row {
        board(&roster(), 2, losses, marks, t, &Config::default()).into_iter().find(|r| r.name == name).unwrap()
    }

    #[test]
    fn first_spawns_follow_the_clock_and_tanks_come_first() {
        let b = board(&roster(), 2, &[], &[], 0.0, &Config::default());
        assert_eq!(b.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Tank", "Drone", "Truck"]);
        // the same tank listed twice, one of them delayed, is one line
        assert_eq!((b[0].total, b[0].out, b[0].first.clone(), b[0].heavy), (2, 1, vec![600.0], true));
        assert_eq!(b[0].came, None, "what is there from the start is no news");
        assert_eq!(at("Tank", &[], &[], 599.0).out, 1);
        let r = at("Tank", &[], &[], 600.0);
        assert_eq!((r.out, r.came), (2, Some((600.0, false))));
    }

    #[test]
    fn a_lost_vehicle_returns_after_its_timer() {
        let l = [lost("Tank", 700.0, 20.0)];
        assert_eq!(at("Tank", &l, &[], 650.0).out, 2, "not lost yet at the viewed time");
        let r = at("Tank", &l, &[], 800.0);
        assert_eq!((r.out, r.back.clone()), (1, vec![1900.0]));
        let r = at("Tank", &l, &[], 1900.0);
        assert_eq!((r.out, r.came), (2, Some((1900.0, true))));
        // our own losses are not theirs
        assert_eq!(at("Tank", &[VehicleLoss { team: 1, ..lost("Tank", 700.0, 20.0) }], &[], 800.0).out, 2);
        let r = at("Drone", &[lost("Drone", 100.0, 0.0)], &[], 5000.0);
        assert_eq!((r.out, r.gone), (0, 1));
    }

    #[test]
    fn a_loss_takes_the_tank_that_can_be_out() {
        let r = at("Tank", &[lost("Tank", 100.0, 20.0)], &[], 200.0);
        assert_eq!((r.out, r.first, r.back), (0, vec![600.0], vec![1300.0]));
    }

    #[test]
    fn a_sighting_beats_the_timer() {
        // two tanks at once, before the second is due
        let r = at("Tank", &[], &[Mark { count: 2, ..seen(1, "Tank", 0.0, 300.0) }], 310.0);
        assert_eq!((r.out, r.seen, r.seen_t, r.first.len(), r.came), (2, 2, Some(300.0), 0, None));
        // one tank says nothing about the second
        let r = at("Tank", &[], &[seen(1, "Tank", 0.0, 300.0)], 310.0);
        assert_eq!((r.out, r.seen, r.first.len()), (1, 1, 1));
    }

    #[test]
    fn a_vehicle_marked_again_on_its_way_counts_once() {
        let m = [seen(1, "Truck", 0.0, 100.0), seen(2, "Truck", 100.0, 120.0)];
        assert_eq!(at("Truck", &[], &m, 130.0).seen, 1);
        let apart = [seen(1, "Truck", 0.0, 100.0), seen(2, "Truck", 3000.0, 101.0)];
        assert_eq!(at("Truck", &[], &apart, 130.0).seen, 2);
    }

    #[test]
    fn a_destroyed_mark_is_a_loss_but_never_two() {
        let m = [Mark { end: Some(700.0), ..seen(1, "Tank", 0.0, 650.0) }];
        let r = at("Tank", &[], &m, 800.0);
        assert_eq!((r.out, r.seen, r.back.clone()), (1, 0, vec![1900.0]));
        // logged by hand a little later as well
        let r = at("Tank", &[lost("Tank", 720.0, 20.0)], &m, 800.0);
        assert_eq!((r.out, r.back), (1, vec![1920.0]));
        // before it was destroyed it was simply there
        assert_eq!(at("Tank", &[], &m, 660.0).seen, 1);
    }

    #[test]
    fn a_loss_picked_from_the_list_ends_an_old_sighting() {
        let r = at("Drone", &[lost("Drone", 200.0, 0.0)], &[seen(1, "Drone", 0.0, 100.0)], 300.0);
        assert_eq!((r.out, r.seen, r.gone), (0, 0, 1));
    }

    #[test]
    fn a_mark_with_only_a_class_counts_when_it_can_be_one_vehicle() {
        let m = Mark { vclass: Some("MBT".into()), ..Mark::new(1, MarkKind::Vehicle, 0.0, 0.0, 10.0) };
        assert_eq!(at("Tank", &[], &[m.clone()], 20.0).seen, 1);
        let mut two = roster();
        two.push(veh("Other", "MBT", 1, 0.0, 20.0));
        assert!(board(&two, 2, &[], &[m], 20.0, &Config::default()).iter().all(|r| r.seen == 0));
    }
}
