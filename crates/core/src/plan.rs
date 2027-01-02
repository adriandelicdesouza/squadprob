//! Plan mode: a fork of the live match at one match time, with our own units laid out on it and
//! timed waypoint routes. A plan owns a copy of the snapshot it was forked from, so editing a plan
//! never touches the live marks, and several plans can be kept from one snapshot.

use crate::field::{evaluate, Field, ModelInput};
use crate::grid::Grid;
use crate::navmesh::NavMesh;
use crate::roads::Roads;
use crate::route::{self, point_threat};
use crate::rules::Config;
use crate::session::{EditState, FlagEvent, Route, RouteMode, Snapshot};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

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
    /// A point of the way between two way-points, not one that was clicked (#240).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub via: bool,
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

impl PlanItem {
    /// How the unit gets about.
    pub fn mode(&self) -> RouteMode {
        if self.kind == PlanKind::Vehicle { RouteMode::Drive } else { RouteMode::Foot }
    }
    /// The way-points that were clicked, the start among them.
    pub fn clicked(&self) -> usize {
        self.route.iter().filter(|w| !w.via).count()
    }
}

impl Plan {
    /// Extend a unit's route to `to` along the quickest way over the ground, starting at the fork when
    /// it has none yet. The points of the way are kept, so it is drawn, timed and scored as one (#240).
    /// Returns false, and changes nothing, when the unit can't get there.
    pub fn extend_route(&mut self, id: u64, to: (f32, f32), grid: &Grid, roads: &Roads, cfg: &Config) -> bool {
        let fork_t = self.fork_t;
        let Some(item) = self.item_mut(id) else { return false };
        let start = item.route.last().copied().unwrap_or(Waypoint { x: item.x, y: item.y, t: fork_t, via: false });
        let mode = item.mode();
        let way = route::plan(grid, roads, &Route { mode, pts: vec![(start.x, start.y), to], stealth: 0.0, avoid_threats: false }, cfg);
        if !way.blocked.is_empty() {
            return false;
        }
        let pace = if mode == RouteMode::Drive { cfg.drive_speed } else { cfg.foot_speed }.max(0.1);
        let mut leg: Vec<Waypoint> = Vec::new();
        let mut push = |x: f32, y: f32, moving: f32| {
            let last = leg.last().copied().unwrap_or(start);
            let d = (x - last.x).hypot(y - last.y);
            if d >= 0.1 {
                // a stretch the way didn't time (up to a road, or within one grid cell) goes at plain pace
                let dt = if moving > 0.0 { moving } else { d / pace };
                leg.push(Waypoint { x, y, t: last.t + dt, via: true });
            }
        };
        let mut before = 0.0;
        for (&(x, y), &t) in way.line.iter().zip(&way.time) {
            push(x, y, t - before);
            before = t;
        }
        // a vehicle stops on the road beside the click; otherwise the way ends at the click itself
        let end = if mode == RouteMode::Drive { way.line.last().copied().filter(|_| way.line.len() > 1) } else { None }.unwrap_or(to);
        push(end.0, end.1, 0.0);
        let Some(last) = leg.last_mut() else { return false };
        last.via = false;
        if item.route.is_empty() {
            item.route.push(start);
        }
        item.route.append(&mut leg);
        true
    }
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
    /// Move a unit and find its route again from there, through the same clicked way-points (#246).
    /// Returns false, and changes nothing, when the unit can't get to them from its new place.
    pub fn move_routed(&mut self, id: u64, to: (f32, f32), grid: &Grid, roads: &Roads, cfg: &Config) -> bool {
        let Some(before) = self.item(id).cloned() else { return false };
        self.set_route(id, Vec::new());
        self.move_item(id, to.0, to.1);
        for w in before.route.iter().skip(1).filter(|w| !w.via) {
            let from = self.item(id).map(|i| i.route.last().map_or((i.x, i.y), |l| (l.x, l.y))).unwrap_or(to);
            // dropped onto its next way-point: nothing to walk
            if (w.x - from.0).hypot(w.y - from.1) < 1.0 {
                continue;
            }
            if !self.extend_route(id, (w.x, w.y), grid, roads, cfg) {
                if let Some(i) = self.item_mut(id) {
                    *i = before;
                }
                return false;
            }
        }
        true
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
    let mut out = vec![Waypoint { x: pts[0].0, y: pts[0].1, t: t0, via: false }];
    let mut t = t0;
    for w in pts.windows(2) {
        let m = leg_m(w[0], w[1])?;
        t += m / speed;
        out.push(Waypoint { x: w[1].0, y: w[1].1, t, via: false });
    }
    Some(out)
}

/// Time a route over the navigation mesh (infantry speed unless given).
pub fn mesh_route(grid: &Grid, nav: &NavMesh, t0: f32, pts: &[(f32, f32)], speed: f32) -> Option<Vec<Waypoint>> {
    let speed = if speed > 0.0 { speed } else { WALK_MPS };
    time_route(t0, speed, pts, |a, b| nav.route(grid, a, b).map(|r| r.cost))
}

/// Radius (m) around a route segment within which enemy density contributes to detection/engagement risk.
const PLAN_THREAT_RANGE_M: f32 = 800.0;
/// Maximum sub-segment length (m) when evaluating route risk so long legs still colour smoothly.
const SEGMENT_STEP_M: f32 = 100.0;
/// Objective arrival radius (m) when checking time to objective.
const OBJECTIVE_RADIUS_M: f32 = 150.0;

#[derive(Debug, Clone, PartialEq)]
pub struct SegmentRisk {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub t_start: f32,
    pub t_end: f32,
    /// Chance (0..=1) of being detected or engaged on this segment.
    pub risk: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RiskiestMoment {
    pub item_id: u64,
    pub item_label: String,
    pub x: f32,
    pub y: f32,
    pub t: f32,
    pub risk: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemEstimate {
    pub item_id: u64,
    pub segments: Vec<SegmentRisk>,
    pub detection_chance: f32,
    pub expected_losses: f32,
    pub time_to_objective: Option<f32>,
    pub riskiest: Option<RiskiestMoment>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlanScorecard {
    pub plan_id: u64,
    pub plan_name: String,
    /// Seconds from `fork_t` to objective (or route end if no objective is reached).
    pub time_to_objective: Option<f32>,
    /// Overall chance (0..=1) that at least one routed unit is detected or engaged.
    pub detection_chance: f32,
    /// Expected losses in headcount-equivalents across the plan's routed units.
    pub expected_losses: f32,
    /// Peak-risk moment across all routed units.
    pub riskiest: Option<RiskiestMoment>,
    pub items: Vec<ItemEstimate>,
    /// Wall-clock milliseconds spent computing this estimate.
    pub elapsed_ms: f32,
}

fn item_loss_weight(kind: PlanKind) -> f32 {
    match kind {
        PlanKind::Squad => 9.0 * 0.45,
        PlanKind::Vehicle => 3.0 * 0.45,
        PlanKind::Hab => 2.0 * 0.45,
        PlanKind::Rally | PlanKind::Fob => 1.0 * 0.45,
    }
}

/// Build a [`ModelInput`] from a plan's own snapshot so evaluating it never reads live marks.
pub fn plan_model_input(plan: &Plan, base: &ModelInput) -> ModelInput {
    let flag_events = plan
        .snapshot
        .flags
        .iter()
        .map(|(k, &state)| FlagEvent { t: 0.0, key: k.clone(), state })
        .collect();
    let state = EditState {
        marks: plan.snapshot.marks.clone(),
        flag_events,
        ..EditState::default()
    };
    ModelInput {
        state: Arc::new(state),
        ..base.clone()
    }
}

/// Quick odds estimate for `plan` against the enemy field over time.
/// Evaluates `field::evaluate` at a small set of time buckets along the route span so a typical
/// plan on a 4 km map finishes well under 1 s.
pub fn estimate_plan(plan: &Plan, base: &ModelInput, objective: Option<(f32, f32)>) -> PlanScorecard {
    let inp = plan_model_input(plan, base);
    let (mut t_min, mut t_max) = (plan.fork_t, plan.fork_t);
    for it in &plan.items {
        for w in &it.route {
            t_min = t_min.min(w.t);
            t_max = t_max.max(w.t);
        }
    }
    let step = ((t_max - t_min) / 6.0).max(20.0);
    // a wave counts from the moment it arrives, so no bucket spans an arrival (#244)
    let mut arrivals: Vec<f32> = plan.snapshot.marks.iter().map(|m| m.t).filter(|t| *t > t_min && *t <= t_max).collect();
    arrivals.sort_by(f32::total_cmp);
    let mut cache: HashMap<(i64, usize), Arc<Field>> = HashMap::new();
    estimate_plan_with_field(plan, objective, |t| {
        let bucket = ((t - t_min) / step).round() as i64;
        let here = arrivals.partition_point(|a| *a <= t);
        cache
            .entry((bucket, here))
            .or_insert_with(|| {
                let mut at = t_min + bucket as f32 * step;
                if let Some(next) = arrivals.get(here).filter(|n| at >= **n) {
                    at = t.min(next - 0.1);
                }
                if here > 0 {
                    at = at.max(arrivals[here - 1]);
                }
                Arc::new(evaluate(&inp, at))
            })
            .clone()
    })
}

/// Evaluate a plan's routes using a caller-supplied `field_at(t)` provider.
pub fn estimate_plan_with_field(
    plan: &Plan,
    objective: Option<(f32, f32)>,
    mut field_at: impl FnMut(f32) -> Arc<Field>,
) -> PlanScorecard {
    let t0 = Instant::now();
    let mut item_estimates = Vec::new();

    for item in &plan.items {
        if item.route.len() < 2 {
            continue;
        }
        let mut segments = Vec::new();
        let mut worst: Vec<f32> = Vec::new();
        let mut riskiest: Option<RiskiestMoment> = None;
        let mut obj_time: Option<f32> = None;

        if let Some((ox, oy)) = objective {
            if (item.route[0].x - ox).hypot(item.route[0].y - oy) <= OBJECTIVE_RADIUS_M {
                obj_time = Some((item.route[0].t - plan.fork_t).max(0.0));
            }
        }

        for leg in item.route.windows(2) {
            let dist = (leg[1].x - leg[0].x).hypot(leg[1].y - leg[0].y);
            let n = ((dist / SEGMENT_STEP_M).ceil() as usize).clamp(1, 32);
            for k in 0..n {
                let f0 = k as f32 / n as f32;
                let f1 = (k + 1) as f32 / n as f32;
                let mix = |a: f32, b: f32, f: f32| a + (b - a) * f;
                let from = (mix(leg[0].x, leg[1].x, f0), mix(leg[0].y, leg[1].y, f0));
                let to = (mix(leg[0].x, leg[1].x, f1), mix(leg[0].y, leg[1].y, f1));
                let t_start = mix(leg[0].t, leg[1].t, f0);
                let t_end = mix(leg[0].t, leg[1].t, f1);

                let mx = (from.0 + to.0) * 0.5;
                let my = (from.1 + to.1) * 0.5;
                let mt = (t_start + t_end) * 0.5;

                let f = field_at(mt);
                let seg_risk = point_threat(&f, mx, my, PLAN_THREAT_RANGE_M, &mut worst, |_, _, _| 1.0);

                if riskiest.as_ref().is_none_or(|r| seg_risk > r.risk) {
                    riskiest = Some(RiskiestMoment {
                        item_id: item.id,
                        item_label: item.label.clone(),
                        x: mx,
                        y: my,
                        t: mt,
                        risk: seg_risk,
                    });
                }

                if obj_time.is_none() {
                    if let Some((ox, oy)) = objective {
                        if (to.0 - ox).hypot(to.1 - oy) <= OBJECTIVE_RADIUS_M {
                            obj_time = Some((t_end - plan.fork_t).max(0.0));
                        }
                    }
                }

                segments.push(SegmentRisk { from, to, t_start, t_end, risk: seg_risk });
            }
        }

        let detection_chance = 1.0 - (-worst.iter().sum::<f32>()).exp();
        let expected_losses = item_loss_weight(item.kind) * detection_chance;
        let time_to_objective = obj_time.or_else(|| {
            item.route.last().map(|w| (w.t - plan.fork_t).max(0.0))
        });

        item_estimates.push(ItemEstimate {
            item_id: item.id,
            segments,
            detection_chance,
            expected_losses,
            time_to_objective,
            riskiest,
        });
    }

    let detection_chance = 1.0
        - item_estimates
            .iter()
            .fold(1.0f32, |acc, it| acc * (1.0 - it.detection_chance));
    let expected_losses = item_estimates.iter().fold(0.0, |acc, it| acc + it.expected_losses); // sum() of nothing is -0.0
    let time_to_objective = item_estimates
        .iter()
        .filter_map(|it| it.time_to_objective)
        .min_by(f32::total_cmp);
    let riskiest = item_estimates
        .iter()
        .filter_map(|it| it.riskiest.as_ref())
        .max_by(|a, b| a.risk.total_cmp(&b.risk))
        .cloned();

    PlanScorecard {
        plan_id: plan.id,
        plan_name: plan.name.clone(),
        time_to_objective,
        detection_chance,
        expected_losses,
        riskiest,
        items: item_estimates,
        elapsed_ms: t0.elapsed().as_secs_f32() * 1000.0,
    }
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
        s.plans.get_mut(id).unwrap().set_route(u, vec![Waypoint { x: 1.0, y: 2.0, t: 60.0, via: false }]);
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

    fn make_4km_input(st: &EditState) -> ModelInput {
        use crate::data::{Layer, VariantMeta};
        use crate::rules::{Config, Rules};
        use crate::terrain::TerrainMap;
        let meta = VariantMeta {
            id: "test4k".into(),
            map_id: "test4k".into(),
            map_name: "Test 4km".into(),
            width: 4000.0,
            height: 4000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        let cfg = Config::default();
        let grid = Grid::build(&meta, None, &TerrainMap::empty(), &[], &cfg);
        let layer: Layer = serde_json::from_str(
            r#"{"rawName":"Test_4km","name":"Test 4km","variant":"test4k","gamemode":"AAS","slots":[]}"#,
        )
        .unwrap();
        ModelInput {
            grid: Arc::new(grid),
            layer: Arc::new(layer),
            my_team: 1,
            state: Arc::new(st.clone()),
            rules: Rules::default(),
            cfg,
            enemy_vehicles: Arc::new(HashMap::new()),
            enemy_roster: Arc::new(Vec::new()),
            sight: None,
            shapes: Default::default(),
        }
    }

    /// The 4 km test map with a wall at x = 2000 m, open only south of y = 3000 m.
    fn walled() -> ModelInput {
        let mut inp = make_4km_input(&EditState::default());
        let g = Arc::get_mut(&mut inp.grid).unwrap();
        for c in 0..g.w * g.h {
            let (x, y) = g.center(c);
            if (x - 2000.0).abs() < 60.0 && y < 3000.0 {
                (g.speed_inf[c], g.speed_veh[c]) = (0.0, 0.0);
            }
        }
        inp
    }

    #[test]
    fn a_route_follows_the_way_that_is_timed() {
        let inp = walled();
        let mut plans = Plans::default();
        let id = plans.fork(&EditState::default(), 100.0, "");
        let p = plans.get_mut(id).unwrap();
        let u = p.add_item(PlanKind::Squad, "SQ1", 1500.0, 2000.0);
        assert!(p.extend_route(u, (2500.0, 2000.0), &inp.grid, &Roads::default(), &inp.cfg));
        let item = p.item(u).unwrap();
        let r = &item.route;
        assert_eq!((item.clicked(), r[0].t), (2, 100.0));
        assert_eq!((r.last().unwrap().x, r.last().unwrap().y), (2500.0, 2000.0));
        // round the wall, with times that fit the distance drawn
        assert!(r.iter().any(|w| w.y > 2950.0), "{r:?}");
        let len: f32 = r.windows(2).map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y)).sum();
        assert!(len > 2100.0);
        assert!((r.last().unwrap().t - 100.0 - len / inp.cfg.foot_speed).abs() < 5.0);
        assert!(r.windows(2).all(|w| w[1].t > w[0].t));
        // the odds are taken along it too: no piece crosses the wall
        let sc = estimate_plan(p, &inp, None);
        assert!(sc.items[0].segments.iter().all(|s| {
            let (x, y) = ((s.from.0 + s.to.0) * 0.5, (s.from.1 + s.to.1) * 0.5);
            (x - 2000.0).abs() > 60.0 || y > 2950.0
        }));
        // a second click carries on from the first, and one a step away still lands on the click
        let (n, t) = (p.item(u).unwrap().route.len(), p.item(u).unwrap().route.last().unwrap().t);
        assert!(p.extend_route(u, (2504.0, 2000.0), &inp.grid, &Roads::default(), &inp.cfg));
        let r = &p.item(u).unwrap().route;
        assert_eq!((r.len(), r.last().unwrap().x), (n + 1, 2504.0));
        assert!((r.last().unwrap().t - t - 1.0).abs() < 0.1);
    }

    #[test]
    fn a_plan_without_routes_loses_nothing() {
        let mut plans = Plans::default();
        let id = plans.fork(&EditState::default(), 0.0, "");
        let sc = estimate_plan(plans.get(id).unwrap(), &make_4km_input(&EditState::default()), None);
        assert_eq!(format!("{:.1}", sc.expected_losses), "0.0");
    }

    #[test]
    fn a_wave_raises_the_risk_from_the_moment_it_arrives() {
        let base = make_4km_input(&EditState::default());
        let score = |wave: Option<f32>| {
            let mut plans = Plans::default();
            let id = plans.fork(&EditState::default(), 0.0, "");
            let p = plans.get_mut(id).unwrap();
            if let Some(t) = wave {
                let mut m = Mark::new(1, MarkKind::Seen, 2200.0, 2000.0, t);
                m.count = 50;
                p.snapshot.marks.push(m);
            }
            let u = p.add_item(PlanKind::Squad, "SQ1", 1800.0, 2000.0);
            assert!(p.extend_route(u, (2600.0, 2000.0), &base.grid, &Roads::default(), &base.cfg));
            estimate_plan(p, &base, None)
        };
        let (none, with) = (score(None), score(Some(90.0)));
        assert!(with.detection_chance > none.detection_chance && with.expected_losses > none.expected_losses);
        let mut after = 0;
        for (a, b) in none.items[0].segments.iter().zip(&with.items[0].segments) {
            let mid = (b.t_start + b.t_end) * 0.5;
            if mid < 90.0 {
                assert!((a.risk - b.risk).abs() < 1e-6, "{mid} s: {} {}", a.risk, b.risk);
            } else {
                after += 1;
                assert!(b.risk > a.risk, "{mid} s: {} {}", a.risk, b.risk);
            }
        }
        assert!(after >= 3);
    }

    #[test]
    fn a_place_out_of_reach_leaves_the_route_alone() {
        let inp = walled();
        let mut plans = Plans::default();
        let id = plans.fork(&EditState::default(), 0.0, "");
        let p = plans.get_mut(id).unwrap();
        let u = p.add_item(PlanKind::Vehicle, "BTR", 1500.0, 2000.0);
        assert!(!p.extend_route(u, (2000.0, 1000.0), &inp.grid, &Roads::default(), &inp.cfg));
        assert!(p.item(u).unwrap().route.is_empty());
    }

    #[test]
    fn a_moved_unit_finds_its_route_again_or_stays() {
        let inp = walled();
        let mut plans = Plans::default();
        let id = plans.fork(&EditState::default(), 0.0, "");
        let p = plans.get_mut(id).unwrap();
        let u = p.add_item(PlanKind::Vehicle, "BTR", 1500.0, 1000.0);
        for to in [(1700.0, 1000.0), (1700.0, 1600.0)] {
            assert!(p.extend_route(u, to, &inp.grid, &Roads::default(), &inp.cfg));
        }
        assert!(p.move_routed(u, (1200.0, 1000.0), &inp.grid, &Roads::default(), &inp.cfg));
        let i = p.item(u).unwrap().clone();
        assert_eq!((i.x, i.route[0].x, i.clicked()), (1200.0, 1200.0, 3));
        assert_eq!(i.route.last().map(|w| (w.x, w.y)), Some((1700.0, 1600.0)));
        // onto its first way-point: that one is reached
        assert!(p.move_routed(u, (1700.0, 1000.0), &inp.grid, &Roads::default(), &inp.cfg));
        assert_eq!(p.item(u).unwrap().clicked(), 2);
        // into the water, where it can't start from
        let before = p.item(u).cloned();
        assert!(!p.move_routed(u, (2000.0, 1000.0), &inp.grid, &Roads::default(), &inp.cfg));
        assert_eq!(p.item(u).cloned(), before);
    }

    #[test]
    fn a_vehicle_takes_the_road_from_where_it_stands() {
        let mut inp = make_4km_input(&EditState::default());
        let roads = Roads { lines: vec![vec![(500.0, 1000.0), (3500.0, 1000.0)]], ..Default::default() };
        Arc::get_mut(&mut inp.grid).unwrap().apply_roads(&roads, &inp.cfg);
        let mut plans = Plans::default();
        let id = plans.fork(&EditState::default(), 0.0, "");
        let p = plans.get_mut(id).unwrap();
        let u = p.add_item(PlanKind::Vehicle, "BTR", 600.0, 1040.0);
        assert!(p.extend_route(u, (3000.0, 1040.0), &inp.grid, &roads, &inp.cfg));
        let r = &p.item(u).unwrap().route;
        assert_eq!((r[0].x, r[0].y), (600.0, 1040.0));
        assert!(r[1..].iter().all(|w| (w.y - 1000.0).abs() < 1.0), "{r:?}");
        assert!(r.windows(2).all(|w| w[1].t > w[0].t));
        // plans saved before the way was kept still open
        let old: Waypoint = serde_json::from_str(r#"{"x":1.0,"y":2.0,"t":3.0}"#).unwrap();
        assert!(!old.via);
    }

    #[test]
    fn route_through_dense_enemy_heat_scores_worse_than_around_it_and_under_1s_on_4km() {
        let mut st = EditState::default();
        let mut m1 = Mark::new(1, MarkKind::Seen, 2000.0, 2000.0, 100.0);
        m1.count = 9;
        let mut m2 = Mark::new(2, MarkKind::Hab, 2050.0, 2000.0, 60.0);
        m2.count = 4;
        st.marks.push(m1);
        st.marks.push(m2);

        let base = make_4km_input(&st);
        let mut plans = Plans::default();

        let direct_id = plans.fork(&st, 120.0, "Direct");
        {
            let p = plans.get_mut(direct_id).unwrap();
            let u = p.add_item(PlanKind::Squad, "SQ1", 1000.0, 2000.0);
            let r = time_route(120.0, WALK_MPS, &[(1000.0, 2000.0), (2000.0, 2000.0), (3000.0, 2000.0)], |a, b| {
                Some(((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt())
            })
            .unwrap();
            p.set_route(u, r);
        }

        let flank_id = plans.fork(&st, 120.0, "Flank");
        {
            let p = plans.get_mut(flank_id).unwrap();
            let u = p.add_item(PlanKind::Squad, "SQ1", 1000.0, 2000.0);
            let r = time_route(120.0, WALK_MPS, &[(1000.0, 2000.0), (2000.0, 400.0), (3000.0, 2000.0)], |a, b| {
                Some(((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt())
            })
            .unwrap();
            p.set_route(u, r);
        }

        let objective = Some((3000.0, 2000.0));
        let sc_direct = estimate_plan(plans.get(direct_id).unwrap(), &base, objective);
        let sc_flank = estimate_plan(plans.get(flank_id).unwrap(), &base, objective);

        assert!(
            sc_direct.elapsed_ms < 1000.0,
            "quick estimate on 4km map took {:.1} ms, expected < 1000 ms",
            sc_direct.elapsed_ms
        );
        assert!(
            sc_flank.elapsed_ms < 1000.0,
            "quick estimate on 4km map took {:.1} ms, expected < 1000 ms",
            sc_flank.elapsed_ms
        );
        assert!(
            sc_direct.detection_chance > sc_flank.detection_chance,
            "direct ({:.3}) should have higher detection chance than flank ({:.3})",
            sc_direct.detection_chance,
            sc_flank.detection_chance
        );
        assert!(
            sc_direct.expected_losses > sc_flank.expected_losses,
            "direct ({:.3}) should have higher expected losses than flank ({:.3})",
            sc_direct.expected_losses,
            sc_flank.expected_losses
        );
        let r_direct = sc_direct.riskiest.as_ref().unwrap();
        let r_flank = sc_flank.riskiest.as_ref().unwrap();
        assert!(r_direct.risk > r_flank.risk);
        // riskiest moment on direct route is near the enemy cluster at (2000, 2000)
        assert!((r_direct.x - 2000.0).hypot(r_direct.y - 2000.0) < 350.0);
        // flank takes longer to reach the objective
        assert!(sc_flank.time_to_objective.unwrap() > sc_direct.time_to_objective.unwrap());
    }
}
