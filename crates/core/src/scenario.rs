//! Scenario builder (#169): build and save scenarios outside a live match, duplicate them,
//! and run them in Plan mode.

use crate::plan::PlanKind;
use crate::session::{FlagEvent, FlagState, FriendlyKind, Mark, MarkKind, Origin, Session};
use serde::{Deserialize, Serialize};

/// How the scenario handles enemy contact along a planned route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ContactRule {
    #[default]
    Resolve,
    StopAtContact,
}

impl ContactRule {
    pub const ALL: [ContactRule; 2] = [ContactRule::Resolve, ContactRule::StopAtContact];
    pub fn label(self) -> &'static str {
        match self {
            ContactRule::Resolve => "Resolve",
            ContactRule::StopAtContact => "Stop at contact",
        }
    }
}

/// Kind of spawn placed in a scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpawnKind {
    Main,
    #[default]
    Hab,
    Rally,
    Fob,
}

impl SpawnKind {
    pub const ALL: [SpawnKind; 4] = [SpawnKind::Main, SpawnKind::Hab, SpawnKind::Rally, SpawnKind::Fob];
    pub fn label(self) -> &'static str {
        match self {
            SpawnKind::Main => "Main",
            SpawnKind::Hab => "HAB",
            SpawnKind::Rally => "Rally",
            SpawnKind::Fob => "FOB",
        }
    }
}

/// A unit's starting position in a scenario.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScenarioUnit {
    /// Team 1 or 2.
    pub team: u8,
    pub kind: PlanKind,
    pub label: String,
    pub x: f32,
    pub y: f32,
    #[serde(default = "default_count")]
    pub count: u32,
}

fn default_count() -> u32 {
    1
}

/// A spawn point in a scenario.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScenarioSpawn {
    /// Team 1 or 2.
    pub team: u8,
    pub kind: SpawnKind,
    pub label: String,
    pub x: f32,
    pub y: f32,
    /// Respawn interval in seconds (0 = use scenario default).
    #[serde(default)]
    pub respawn_s: f32,
}

/// Respawn timers for a scenario (seconds, plus vehicle multiplier).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RespawnTimers {
    pub infantry_s: f32,
    pub rally_s: f32,
    pub hab_s: f32,
    pub vehicle_mult: f32,
}

impl Default for RespawnTimers {
    fn default() -> Self {
        RespawnTimers {
            infantry_s: 45.0,
            rally_s: 60.0,
            hab_s: 30.0,
            vehicle_mult: 1.0,
        }
    }
}

/// An optional reinforcement wave arriving at match time `t`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReinforcementWave {
    /// Match time in seconds when this wave arrives.
    pub t: f32,
    /// Team 1 or 2.
    pub team: u8,
    pub kind: PlanKind,
    pub label: String,
    pub x: f32,
    pub y: f32,
    #[serde(default = "default_count")]
    pub count: u32,
}

/// What a click on the builder's map puts down (#246).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Placing {
    Squad,
    Vehicle,
    Fob,
    Hab,
    Rally,
    Wave,
}

impl Placing {
    pub const ALL: [Placing; 6] = [Placing::Squad, Placing::Vehicle, Placing::Fob, Placing::Hab, Placing::Rally, Placing::Wave];
    pub fn label(self) -> &'static str {
        match self {
            Placing::Squad => "Squad",
            Placing::Vehicle => "Vehicle",
            Placing::Fob => "FOB",
            Placing::Hab => "HAB",
            Placing::Rally => "Rally",
            Placing::Wave => "Wave",
        }
    }
}

/// One thing placed in a scenario: its list and its place in that list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScenarioItem {
    Unit(usize),
    Spawn(usize),
    Wave(usize),
}

/// A saved scenario built outside a live match.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scenario {
    pub id: String,
    pub name: String,
    pub map_id: String,
    pub layer: String,
    pub variant: String,
    pub my_team: u8,
    pub team1_unit: Option<String>,
    pub team2_unit: Option<String>,
    pub start_positions: Vec<ScenarioUnit>,
    pub spawns: Vec<ScenarioSpawn>,
    /// Capture point keys that count as success flags.
    pub success_flags: Vec<String>,
    /// Scenario time limit in seconds.
    pub time_limit_s: f32,
    /// Starting tickets for [Team 1, Team 2].
    pub tickets: [f32; 2],
    pub respawn_timers: RespawnTimers,
    pub reinforcements: Vec<ReinforcementWave>,
    pub contact_rule: ContactRule,
    pub created: i64,
    pub updated: i64,
    pub revision: u64,
}

impl Default for Scenario {
    fn default() -> Self {
        Scenario {
            id: String::new(),
            name: "New Scenario".into(),
            map_id: String::new(),
            layer: String::new(),
            variant: String::new(),
            my_team: 1,
            team1_unit: None,
            team2_unit: None,
            start_positions: Vec::new(),
            spawns: Vec::new(),
            success_flags: Vec::new(),
            time_limit_s: 1800.0,
            tickets: [250.0, 250.0],
            respawn_timers: RespawnTimers::default(),
            reinforcements: Vec::new(),
            contact_rule: ContactRule::Resolve,
            created: 0,
            updated: 0,
            revision: 0,
        }
    }
}

fn to_friendly_kind(k: PlanKind) -> FriendlyKind {
    match k {
        PlanKind::Squad => FriendlyKind::Squad,
        PlanKind::Vehicle => FriendlyKind::Vehicle,
        PlanKind::Rally => FriendlyKind::Rally,
        PlanKind::Fob => FriendlyKind::Fob,
        PlanKind::Hab => FriendlyKind::Hab,
    }
}

fn to_enemy_mark(k: PlanKind) -> MarkKind {
    match k {
        PlanKind::Squad => MarkKind::Seen,
        PlanKind::Vehicle => MarkKind::Vehicle,
        PlanKind::Rally => MarkKind::Rally,
        PlanKind::Fob => MarkKind::Fob,
        PlanKind::Hab => MarkKind::Hab,
    }
}

fn spawn_to_friendly(k: SpawnKind) -> FriendlyKind {
    match k {
        SpawnKind::Main | SpawnKind::Fob => FriendlyKind::Fob,
        SpawnKind::Hab => FriendlyKind::Hab,
        SpawnKind::Rally => FriendlyKind::Rally,
    }
}

fn spawn_to_enemy_mark(k: SpawnKind) -> MarkKind {
    match k {
        SpawnKind::Main | SpawnKind::Fob => MarkKind::Fob,
        SpawnKind::Hab => MarkKind::Hab,
        SpawnKind::Rally => MarkKind::Rally,
    }
}

impl Scenario {
    pub fn new(id: String, name: impl Into<String>, wall_ms: i64) -> Self {
        Scenario {
            id,
            name: name.into(),
            created: wall_ms,
            updated: wall_ms,
            ..Default::default()
        }
    }

    /// Replace the setup (map, layer, variant, side and both units) with one picked in the visual
    /// picker. Positions, spawns and rules are left alone.
    pub fn set_setup(&mut self, map_id: &str, variant: &str, layer: &str, my_team: u8, units: [Option<String>; 2]) {
        let [team1_unit, team2_unit] = units;
        self.map_id = map_id.to_string();
        self.variant = variant.to_string();
        self.layer = layer.to_string();
        self.my_team = if my_team == 2 { 2 } else { 1 };
        self.team1_unit = team1_unit;
        self.team2_unit = team2_unit;
    }

    /// Everything placed, in list order: units, spawns, waves.
    pub fn items(&self) -> Vec<ScenarioItem> {
        let units = (0..self.start_positions.len()).map(ScenarioItem::Unit);
        let spawns = (0..self.spawns.len()).map(ScenarioItem::Spawn);
        units.chain(spawns).chain((0..self.reinforcements.len()).map(ScenarioItem::Wave)).collect()
    }

    /// Where an item stands, None when there is no such item.
    pub fn item_pos(&self, item: ScenarioItem) -> Option<(f32, f32)> {
        match item {
            ScenarioItem::Unit(i) => self.start_positions.get(i).map(|u| (u.x, u.y)),
            ScenarioItem::Spawn(i) => self.spawns.get(i).map(|s| (s.x, s.y)),
            ScenarioItem::Wave(i) => self.reinforcements.get(i).map(|w| (w.x, w.y)),
        }
    }

    /// Move an item, to whole metres.
    pub fn move_item(&mut self, item: ScenarioItem, x: f32, y: f32) {
        let at = match item {
            ScenarioItem::Unit(i) => self.start_positions.get_mut(i).map(|u| (&mut u.x, &mut u.y)),
            ScenarioItem::Spawn(i) => self.spawns.get_mut(i).map(|s| (&mut s.x, &mut s.y)),
            ScenarioItem::Wave(i) => self.reinforcements.get_mut(i).map(|w| (&mut w.x, &mut w.y)),
        };
        if let Some((ix, iy)) = at {
            *ix = x.round();
            *iy = y.round();
        }
    }

    pub fn remove_item(&mut self, item: ScenarioItem) {
        match item {
            ScenarioItem::Unit(i) if i < self.start_positions.len() => drop(self.start_positions.remove(i)),
            ScenarioItem::Spawn(i) if i < self.spawns.len() => drop(self.spawns.remove(i)),
            ScenarioItem::Wave(i) if i < self.reinforcements.len() => drop(self.reinforcements.remove(i)),
            _ => {}
        }
    }

    /// Put something down for `team`, named after its kind with the first number that is free.
    pub fn place(&mut self, what: Placing, team: u8, x: f32, y: f32) -> ScenarioItem {
        let side = if team == self.my_team { "" } else { "Enemy " };
        let taken = |l: &str| {
            let mut all = self.start_positions.iter().map(|u| &u.label).chain(self.spawns.iter().map(|s| &s.label)).chain(self.reinforcements.iter().map(|w| &w.label));
            all.any(|o| o == l)
        };
        let label = (1..).map(|n| format!("{side}{} {n}", what.label())).find(|l| !taken(l)).unwrap_or_default();
        let (x, y) = (x.round(), y.round());
        let kind = match what {
            Placing::Squad | Placing::Vehicle => {
                let (kind, count) = if what == Placing::Vehicle { (PlanKind::Vehicle, 1) } else { (PlanKind::Squad, 9) };
                self.start_positions.push(ScenarioUnit { team, kind, label, x, y, count });
                return ScenarioItem::Unit(self.start_positions.len() - 1);
            }
            Placing::Wave => {
                self.reinforcements.push(ReinforcementWave { t: 300.0, team, kind: PlanKind::Squad, label, x, y, count: 9 });
                return ScenarioItem::Wave(self.reinforcements.len() - 1);
            }
            Placing::Fob => SpawnKind::Fob,
            Placing::Hab => SpawnKind::Hab,
            Placing::Rally => SpawnKind::Rally,
        };
        self.spawns.push(ScenarioSpawn { team, kind, label, x, y, respawn_s: 0.0 });
        ScenarioItem::Spawn(self.spawns.len() - 1)
    }

    /// Whether the capture zone known by any of `keys` (a zone listed in several lanes has several)
    /// is a success flag.
    pub fn has_success_flag(&self, keys: &[String]) -> bool {
        self.success_flags.iter().any(|f| keys.contains(f))
    }

    /// Tick or untick a capture zone. Unticking drops every key it is stored under.
    pub fn toggle_success_flag(&mut self, keys: &[String]) {
        if self.has_success_flag(keys) {
            self.success_flags.retain(|f| !keys.contains(f));
        } else if let Some(k) = keys.first() {
            self.success_flags.push(k.clone());
        }
    }

    /// Create an independent copy with a new id and `" copy"` suffix.
    pub fn duplicate(&self, new_id: String, wall_ms: i64) -> Self {
        let mut copy = self.clone();
        copy.id = new_id;
        copy.name = format!("{} copy", self.name.trim());
        copy.created = wall_ms;
        copy.updated = wall_ms;
        copy.revision = 0;
        copy
    }

    /// The success flags as a run starts with them.
    pub fn flag_events(&self) -> Vec<FlagEvent> {
        self.success_flags.iter().map(|k| FlagEvent { t: 0.0, key: k.clone(), state: FlagState::Active }).collect()
    }

    /// Convert this scenario into a [`Session`] with a forked [`crate::plan::Plan`] ready to
    /// open in Plan mode. Returns `(session, plan_id)`.
    pub fn to_session(&self, session_id: String, wall_ms: i64) -> (Session, u64) {
        let mut s = Session::new(
            session_id,
            &self.layer,
            &self.variant,
            self.my_team,
            [self.team1_unit.clone(), self.team2_unit.clone()],
            wall_ms,
        );
        s.origin = Origin::Scenario;
        s.name = if self.name.trim().is_empty() {
            "Scenario".into()
        } else {
            format!("Scenario: {}", self.name.trim())
        };

        s.state.flag_events = self.flag_events();

        // Add starting positions and spawns as marks so the enemy model and friendly picture
        // reflect the scenario setup.
        for u in &self.start_positions {
            let id = s.alloc_id();
            let is_mine = u.team == self.my_team;
            let mut m = if is_mine {
                let mut mk = Mark::new(id, MarkKind::Friendly, u.x, u.y, 0.0);
                mk.friendly = Some(to_friendly_kind(u.kind));
                mk
            } else {
                Mark::new(id, to_enemy_mark(u.kind), u.x, u.y, 0.0)
            };
            m.count = u.count.max(1);
            m.note = u.label.clone();
            s.state.marks.push(m);
        }

        for sp in &self.spawns {
            let id = s.alloc_id();
            let is_mine = sp.team == self.my_team;
            let mut m = if is_mine {
                let mut mk = Mark::new(id, MarkKind::Friendly, sp.x, sp.y, 0.0);
                mk.friendly = Some(spawn_to_friendly(sp.kind));
                mk
            } else {
                Mark::new(id, spawn_to_enemy_mark(sp.kind), sp.x, sp.y, 0.0)
            };
            m.note = sp.label.clone();
            s.state.marks.push(m);
        }

        for w in &self.reinforcements {
            let id = s.alloc_id();
            let is_mine = w.team == self.my_team;
            let mut m = if is_mine {
                let mut mk = Mark::new(id, MarkKind::Friendly, w.x, w.y, w.t.max(0.0));
                mk.friendly = Some(to_friendly_kind(w.kind));
                mk
            } else {
                Mark::new(id, to_enemy_mark(w.kind), w.x, w.y, w.t.max(0.0))
            };
            m.count = w.count.max(1);
            m.note = format!("{} (wave)", w.label);
            s.state.marks.push(m);
        }

        let plan_name = if self.name.trim().is_empty() { "Scenario Plan" } else { self.name.trim() };
        let plan_id = s.fork_plan(0.0, plan_name);
        if let Some(plan) = s.plans.get_mut(plan_id) {
            for u in &self.start_positions {
                if u.team == self.my_team {
                    plan.add_item(u.kind, &u.label, u.x, u.y);
                }
            }
            for sp in &self.spawns {
                if sp.team == self.my_team && sp.kind != SpawnKind::Main {
                    let kind = match sp.kind {
                        SpawnKind::Hab => PlanKind::Hab,
                        SpawnKind::Rally => PlanKind::Rally,
                        SpawnKind::Fob | SpawnKind::Main => PlanKind::Fob,
                    };
                    plan.add_item(kind, &sp.label, sp.x, sp.y);
                }
            }
        }

        (s, plan_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_setup_replaces_map_layer_side_and_units_only() {
        let mut sc = Scenario::new("s1".into(), "Setup", 1000);
        sc.start_positions.push(ScenarioUnit { team: 1, kind: PlanKind::Squad, label: "SQ1".into(), x: 1.0, y: 2.0, count: 9 });
        sc.tickets = [300.0, 200.0];
        sc.set_setup("Harju", "harjumain", "Harju_RAAS_v1", 2, [Some("USA_A".into()), None]);
        assert_eq!(sc.map_id, "Harju");
        assert_eq!(sc.variant, "harjumain");
        assert_eq!(sc.layer, "Harju_RAAS_v1");
        assert_eq!(sc.my_team, 2);
        assert_eq!(sc.team1_unit.as_deref(), Some("USA_A"));
        assert_eq!(sc.team2_unit, None);
        // untouched by a setup change
        assert_eq!(sc.start_positions.len(), 1);
        assert_eq!(sc.tickets, [300.0, 200.0]);
        // an out-of-range side falls back to team 1
        sc.set_setup("Harju", "harjumain", "Harju_RAAS_v1", 9, [None, None]);
        assert_eq!(sc.my_team, 1);
    }

    #[test]
    fn items_are_placed_moved_and_removed() {
        let mut sc = Scenario::new("s1".into(), "Clicks", 1000);
        let made: Vec<ScenarioItem> = Placing::ALL.iter().map(|&p| sc.place(p, if p == Placing::Wave { 2 } else { 1 }, 100.4, 200.6)).collect();
        assert_eq!(made, sc.items());
        assert_eq!(sc.start_positions.iter().map(|u| (u.label.as_str(), u.kind, u.count)).collect::<Vec<_>>(), [("Squad 1", PlanKind::Squad, 9), ("Vehicle 1", PlanKind::Vehicle, 1)]);
        assert_eq!(sc.spawns.iter().map(|s| (s.label.as_str(), s.kind)).collect::<Vec<_>>(), [("FOB 1", SpawnKind::Fob), ("HAB 1", SpawnKind::Hab), ("Rally 1", SpawnKind::Rally)]);
        assert_eq!((sc.reinforcements[0].label.as_str(), sc.reinforcements[0].team), ("Enemy Wave 1", 2));
        for &i in &made {
            assert_eq!(sc.item_pos(i), Some((100.0, 201.0)));
            sc.move_item(i, 5.0, 6.0);
            assert_eq!(sc.item_pos(i), Some((5.0, 6.0)));
        }
        // a freed number is used again, a taken one never
        sc.place(Placing::Squad, 1, 0.0, 0.0);
        assert_eq!(sc.start_positions[2].label, "Squad 2");
        sc.remove_item(ScenarioItem::Unit(0));
        sc.place(Placing::Squad, 1, 0.0, 0.0);
        assert_eq!(sc.start_positions.last().unwrap().label, "Squad 1");
        // items that are gone are ignored
        sc.remove_item(ScenarioItem::Wave(7));
        sc.move_item(ScenarioItem::Spawn(7), 1.0, 1.0);
        assert_eq!(sc.item_pos(ScenarioItem::Unit(9)), None);
        assert_eq!(sc.items().len(), 7);
    }

    #[test]
    fn a_success_flag_is_one_zone_whichever_lane_names_it() {
        let mut sc = Scenario::new("s1".into(), "Flags", 1000);
        let keys = ["1/Mid".to_string(), "4/Mid".to_string()];
        sc.success_flags = vec!["4/Mid".into(), "typed by hand".into()];
        assert!(sc.has_success_flag(&keys));
        sc.toggle_success_flag(&keys);
        assert_eq!(sc.success_flags, ["typed by hand"]);
        sc.toggle_success_flag(&keys);
        assert_eq!(sc.success_flags, ["typed by hand", "1/Mid"]);
    }

    #[test]
    fn an_enemy_hab_listed_as_a_unit_is_a_hab_in_the_run() {
        let mut sc = Scenario::new("s1".into(), "Kinds", 1000);
        for kind in PlanKind::ALL {
            sc.start_positions.push(ScenarioUnit { team: 2, kind, label: String::new(), x: 1.0, y: 1.0, count: 1 });
        }
        let (s, _) = sc.to_session("m".into(), 0);
        let kinds: Vec<MarkKind> = s.state.marks.iter().map(|m| m.kind).collect();
        assert_eq!(kinds, [MarkKind::Seen, MarkKind::Vehicle, MarkKind::Rally, MarkKind::Fob, MarkKind::Hab]);
    }

    #[test]
    fn a_scenario_run_is_never_a_real_match() {
        let sc = Scenario::new("s1".into(), "What if", 1000);
        let (mut s, _) = sc.to_session("m1".into(), 2000);
        s.clock.sync(3000, 60.0);
        s.name = "renamed".into();
        // also after saving and resuming it
        let mut back: Session = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(!back.is_real());
        // one saved before the origin was kept is told by its name
        back.origin = Origin::Match;
        assert!(back.is_real());
        back.name = "Scenario: What if".into();
        assert!(!back.is_real());
    }

    #[test]
    fn a_plan_expects_the_waves_that_are_set_to_arrive() {
        let mut sc = Scenario::new("s1".into(), "Waves", 1000);
        sc.reinforcements.push(ReinforcementWave { t: 300.0, team: 2, kind: PlanKind::Squad, label: "W".into(), x: 5.0, y: 5.0, count: 9 });
        let (mut s, id) = sc.to_session("m1".into(), 2000);
        assert_eq!(s.plans.get(id).unwrap().snapshot.marks.iter().map(|m| (m.t, m.count)).collect::<Vec<_>>(), [(300.0, 9)]);
        // also a plan forked later in the same run, but not in a real match
        let again = s.fork_plan(60.0, "B");
        assert_eq!(s.plans.get(again).unwrap().snapshot.marks.len(), 1);
        s.origin = Origin::Match;
        let real = s.fork_plan(60.0, "C");
        assert!(s.plans.get(real).unwrap().snapshot.marks.is_empty());
    }

    #[test]
    fn a_planning_match_is_real_once_its_clock_ran() {
        let mut s = Session::new("m1".into(), "L", "v", 1, [None, None], 0);
        assert!(s.is_real());
        assert!(!serde_json::to_string(&s).unwrap().contains("origin"));
        s.origin = Origin::Planning;
        assert!(!s.is_real());
        s.clock.sync(1000, 0.0);
        assert!(s.is_real());
        s.clock.stop(61_000);
        assert!(s.is_real());
    }

    #[test]
    fn scenario_saves_reloads_duplicates_and_opens_as_plan() {
        let mut sc = Scenario::new("s1".into(), "Harju Push", 1000);
        sc.map_id = "Harju".into();
        sc.layer = "Harju_RAAS_v1".into();
        sc.variant = "harjumain".into();
        sc.my_team = 1;
        sc.team1_unit = Some("USA_LO_CombinedArms".into());
        sc.team2_unit = Some("RGF_LO_CombinedArms".into());
        sc.tickets = [300.0, 250.0];
        sc.time_limit_s = 2400.0;
        sc.respawn_timers = RespawnTimers { infantry_s: 40.0, rally_s: 55.0, hab_s: 25.0, vehicle_mult: 1.5 };
        sc.success_flags = vec!["1/Mid".into()];
        sc.contact_rule = ContactRule::StopAtContact;
        sc.start_positions.push(ScenarioUnit {
            team: 1,
            kind: PlanKind::Squad,
            label: "SQ1".into(),
            x: 500.0,
            y: 500.0,
            count: 9,
        });
        sc.start_positions.push(ScenarioUnit {
            team: 2,
            kind: PlanKind::Squad,
            label: "Enemy SQ".into(),
            x: 2000.0,
            y: 2000.0,
            count: 9,
        });
        sc.spawns.push(ScenarioSpawn {
            team: 2,
            kind: SpawnKind::Hab,
            label: "Enemy HAB".into(),
            x: 2100.0,
            y: 2100.0,
            respawn_s: 30.0,
        });
        sc.reinforcements.push(ReinforcementWave {
            t: 300.0,
            team: 2,
            kind: PlanKind::Vehicle,
            label: "BTR Wave".into(),
            x: 2500.0,
            y: 2500.0,
            count: 1,
        });

        // Save / reload round-trip
        let json = serde_json::to_string(&sc).unwrap();
        let reloaded: Scenario = serde_json::from_str(&json).unwrap();
        assert_eq!(reloaded, sc);

        // Duplicate
        let dup = reloaded.duplicate("s2".into(), 2000);
        assert_eq!(dup.id, "s2");
        assert_eq!(dup.name, "Harju Push copy");
        assert_eq!(dup.layer, sc.layer);
        assert_eq!(dup.contact_rule, ContactRule::StopAtContact);
        assert_eq!(dup.reinforcements.len(), 1);

        // Open as plan
        let (session, plan_id) = reloaded.to_session("m_sc1".into(), 3000);
        assert_eq!(session.layer, "Harju_RAAS_v1");
        assert_eq!(session.my_team, 1);
        assert_eq!(session.state.flag_events.len(), 1);
        assert_eq!(session.state.marks.len(), 4);
        let plan = session.plans.get(plan_id).expect("plan forked");
        assert_eq!(plan.name, "Harju Push");
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].label, "SQ1");
        // the plan starts from the 3 initial marks and expects the t=300 reinforcement wave
        assert_eq!(plan.snapshot.marks.iter().map(|m| m.t).collect::<Vec<_>>(), [0.0, 0.0, 0.0, 300.0]);
    }
}
