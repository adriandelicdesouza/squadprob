//! Plan mode: a fork of the live match at one match time, with our own units laid out on it and
//! timed waypoint routes. A plan owns a copy of the snapshot it was forked from, so editing a plan
//! never touches the live marks, and several plans can be kept from one snapshot.

use crate::grid::Grid;
use crate::navmesh::NavMesh;
use crate::session::{EditState, Snapshot};
use serde::{Deserialize, Serialize};

/// Infantry walking speed (m/s) used to turn route cost into time when no speed is given.
pub const WALK_MPS: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanKind {
    Squad,
    Vehicle,
    Rally,
    Fob,
    Hab,
}

impl PlanKind {
    pub const ALL: [PlanKind; 5] = [PlanKind::Squad, PlanKind::Vehicle, PlanKind::Rally, PlanKind::Fob, PlanKind::Hab];
    pub fn label(self) -> &'static str {
        match self {
            PlanKind::Squad => "Squad",
            PlanKind::Vehicle => "Vehicle",
            PlanKind::Rally => "Rally",
            PlanKind::Fob => "FOB",
            PlanKind::Hab => "HAB",
        }
    }
}

/// A way-point on a route, with the match time we expect to reach it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Waypoint {
    pub x: f32,
    pub y: f32,
    pub t: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanItem {
    pub id: u64,
    pub kind: PlanKind,
    pub label: String,
    pub x: f32,
    pub y: f32,
    /// Timed way-points for this unit; empty when no route is drawn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub route: Vec<Waypoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub id: u64,
    pub name: String,
    /// Match time the plan was forked at.
    pub fork_t: f32,
    /// The live state at `fork_t`, copied in. Plans never read or write the live marks.
    pub snapshot: Snapshot,
    #[serde(default)]
    pub items: Vec<PlanItem>,
    #[serde(default = "one")]
    next_item: u64,
}

fn one() -> u64 {
    1
}

impl Plan {
    pub fn item(&self, id: u64) -> Option<&PlanItem> {
        self.items.iter().find(|i| i.id == id)
    }
    pub fn item_mut(&mut self, id: u64) -> Option<&mut PlanItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }
    pub fn add_item(&mut self, kind: PlanKind, label: &str, x: f32, y: f32) -> u64 {
        let id = self.next_item.max(1);
        self.next_item = id + 1;
        self.items.push(PlanItem { id, kind, label: label.into(), x, y, route: Vec::new() });
        id
    }
    /// Move a unit. Its route keeps the way-points it was given.
    pub fn move_item(&mut self, id: u64, x: f32, y: f32) -> bool {
        match self.item_mut(id) {
            Some(i) => {
                i.x = x;
                i.y = y;
                true
            }
            None => false,
        }
    }
    pub fn remove_item(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.id != id);
        self.items.len() != before
    }
    /// Replace a unit's route with timed way-points.
    pub fn set_route(&mut self, id: u64, route: Vec<Waypoint>) -> bool {
        match self.item_mut(id) {
            Some(i) => {
                i.route = route;
                true
            }
            None => false,
        }
    }
}

/// The plans kept on a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plans {
    #[serde(default)]
    pub list: Vec<Plan>,
    #[serde(default = "one")]
    next_id: u64,
}

impl Default for Plans {
    fn default() -> Self {
        Plans { list: Vec::new(), next_id: 1 }
    }
}

impl Plans {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
    fn alloc(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }
    pub fn get(&self, id: u64) -> Option<&Plan> {
        self.list.iter().find(|p| p.id == id)
    }
    pub fn get_mut(&mut self, id: u64) -> Option<&mut Plan> {
        self.list.iter_mut().find(|p| p.id == id)
    }
    /// Fork the live state at match time `t`. The live state is only read.
    pub fn fork(&mut self, live: &EditState, t: f32, name: &str) -> u64 {
        let id = self.alloc();
        let name = if name.trim().is_empty() { format!("Plan {id}") } else { name.trim().to_string() };
        self.list.push(Plan { id, name, fork_t: t, snapshot: live.snapshot_at(t), items: Vec::new(), next_item: 1 });
        id
    }
    pub fn rename(&mut self, id: u64, name: &str) -> bool {
        let name = name.trim();
        match self.get_mut(id) {
            Some(p) if !name.is_empty() => {
                p.name = name.to_string();
                true
            }
            _ => false,
        }
    }
    /// Copy a plan (its snapshot and units) under a new id.
    pub fn duplicate(&mut self, id: u64) -> Option<u64> {
        let mut copy = self.get(id)?.clone();
        copy.id = self.alloc();
        copy.name = format!("{} copy", copy.name);
        let new = copy.id;
        self.list.push(copy);
        Some(new)
    }
    pub fn delete(&mut self, id: u64) -> bool {
        let before = self.list.len();
        self.list.retain(|p| p.id != id);
        self.list.len() != before
    }
}

/// Time a list of way-points. The first point is where the unit stands at `t0`; each later point is
/// reached after `leg_m(a, b)` metres of travel at `speed` m/s. None when any leg is impossible.
pub fn time_route(
    t0: f32,
    speed: f32,
    pts: &[(f32, f32)],
    leg_m: impl Fn((f32, f32), (f32, f32)) -> Option<f32>,
) -> Option<Vec<Waypoint>> {
    if pts.is_empty() || speed <= 0.0 {
        return None;
    }
    let mut out = vec![Waypoint { x: pts[0].0, y: pts[0].1, t: t0 }];
    let mut t = t0;
    for w in pts.windows(2) {
        let m = leg_m(w[0], w[1])?;
        t += m / speed;
        out.push(Waypoint { x: w[1].0, y: w[1].1, t });
    }
    Some(out)
}

/// Time a route over the navigation mesh (infantry speed unless given).
pub fn mesh_route(grid: &Grid, nav: &NavMesh, t0: f32, pts: &[(f32, f32)], speed: f32) -> Option<Vec<Waypoint>> {
    let speed = if speed > 0.0 { speed } else { WALK_MPS };
    time_route(t0, speed, pts, |a, b| nav.route(grid, a, b).map(|r| r.cost))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Mark, MarkKind, Session};

    fn live() -> EditState {
        let mut st = EditState::default();
        st.marks.push(Mark::new(1, MarkKind::Friendly, 1.0, 1.0, 10.0));
        st.marks.push(Mark::new(2, MarkKind::Seen, 5.0, 5.0, 50.0));
        st.marks.push(Mark::new(3, MarkKind::Rally, 9.0, 9.0, 200.0));
        st
    }

    #[test]
    fn fork_copies_state_at_time_and_leaves_live_alone() {
        let st = live();
        let before = st.clone();
        let mut plans = Plans::default();
        let id = plans.fork(&st, 100.0, "  Push  ");
        let p = plans.get(id).unwrap();
        assert_eq!((p.name.as_str(), p.fork_t), ("Push", 100.0));
        assert_eq!(p.snapshot.marks.len(), 2, "marks after the fork time are not in the snapshot");
        assert_eq!(st, before);
    }

    #[test]
    fn editing_a_plan_never_changes_live_marks() {
        let mut st = live();
        let before = st.clone();
        let mut plans = Plans::default();
        let id = plans.fork(&st, 300.0, "");
        // a later live mark lands while the plan is open; the plan keeps its own copy
        st.marks.push(Mark::new(4, MarkKind::Seen, 2.0, 2.0, 280.0));
        let p = plans.get_mut(id).unwrap();
        let u = p.add_item(PlanKind::Squad, "SQ1", 1.0, 1.0);
        p.move_item(u, 3.0, 4.0);
        p.snapshot.marks.clear();
        assert_eq!(st.marks.len(), before.marks.len() + 1);
        assert_eq!(st.marks[..3], before.marks[..]);
        assert_eq!(plans.get(id).unwrap().item(u).map(|i| (i.x, i.y)), Some((3.0, 4.0)));
    }

    #[test]
    fn several_plans_rename_duplicate_delete() {
        let st = live();
        let mut plans = Plans::default();
        let a = plans.fork(&st, 10.0, "A");
        let b = plans.fork(&st, 10.0, "B");
        assert_ne!(a, b);
        assert!(plans.rename(a, "Alpha"));
        assert!(!plans.rename(a, "   "));
        assert_eq!(plans.get(a).unwrap().name, "Alpha");
        let c = plans.duplicate(a).unwrap();
        assert_eq!(plans.get(c).unwrap().name, "Alpha copy");
        plans.get_mut(c).unwrap().add_item(PlanKind::Hab, "H", 0.0, 0.0);
        assert!(plans.get(a).unwrap().items.is_empty(), "duplicate is independent");
        assert!(plans.delete(b));
        assert!(!plans.delete(b));
        assert_eq!(plans.list.len(), 2);
    }

    #[test]
    fn routes_time_each_waypoint() {
        let pts = [(0.0, 0.0), (10.0, 0.0), (10.0, 20.0)];
        let r = time_route(100.0, 5.0, &pts, |a, b| Some(((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt())).unwrap();
        let ts: Vec<f32> = r.iter().map(|w| w.t).collect();
        assert_eq!(ts, vec![100.0, 102.0, 106.0]);
        assert!(time_route(0.0, 5.0, &pts, |_, _| None).is_none());
        assert!(time_route(0.0, 0.0, &pts, |_, _| Some(1.0)).is_none());
    }

    #[test]
    fn session_saves_plans_and_old_files_still_load() {
        let mut s = Session::new("x".into(), "L", "V", 1, [None, None], 5);
        let st = live();
        let id = s.plans.fork(&st, 60.0, "P1");
        let u = s.plans.get_mut(id).unwrap().add_item(PlanKind::Vehicle, "BTR", 1.0, 2.0);
        s.plans.get_mut(id).unwrap().set_route(u, vec![Waypoint { x: 1.0, y: 2.0, t: 60.0 }]);
        let j = serde_json::to_string(&s).unwrap();
        let back: Session = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.plans.get(id).unwrap().item(u).unwrap().route.len(), 1);
        // a session saved before plans existed still loads, with none
        let mut v: serde_json::Value = serde_json::to_value(Session::new("y".into(), "L", "V", 1, [None, None], 5)).unwrap();
        v.as_object_mut().unwrap().remove("plans");
        let old: Session = serde_json::from_value(v).unwrap();
        assert!(old.plans.is_empty());
    }
}
