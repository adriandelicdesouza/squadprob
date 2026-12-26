//! Enemy behaviour rules and their weights, plus the fixed model constants.
//!
//! The weights are what the model learns from the outcome log (milestone 3). They are kept per
//! map+layer and globally, and a match uses a smooth blend of the two (spec §11.3).

use serde::{Deserialize, Serialize};

/// Learnable rule weights. Every field is a multiplier or strength with a hand-set default.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    /// Push toward active and frontier flags.
    pub objective: f32,
    /// Defend own flags next to the front.
    pub defend: f32,
    /// Keep to the live or inferred lane between flags (0 = ignore, 1 = only along it).
    pub lane: f32,
    /// Follow the heading of a tracked group.
    pub heading: f32,
    /// Players leaving the enemy main.
    pub main_spawn: f32,
    pub hab_spawn: f32,
    pub rally_spawn: f32,
    pub fob_spawn: f32,
    /// Mean spread speed of an unobserved group (m/s).
    pub spread_speed: f32,
    /// Share of a contact that stays as diffuse presence once its detail fades.
    pub info_floor: f32,
    /// Extra presence in forest and built-up cells (prefer cover).
    pub prefer_cover: f32,
    /// Less presence in open ground (avoid open ground under observation).
    pub avoid_open: f32,
    /// Pull toward known friendly positions (flank / engage our squads).
    pub engage_friendly: f32,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            objective: 1.0,
            defend: 0.4,
            lane: 0.6,
            heading: 1.5,
            main_spawn: 3.0,
            hab_spawn: 4.0,
            rally_spawn: 2.0,
            fob_spawn: 1.0,
            spread_speed: 1.6,
            info_floor: 0.35,
            prefer_cover: 0.3,
            avoid_open: 0.4,
            engage_friendly: 1.0,
        }
    }
}

macro_rules! rule_fields {
    ($m:ident) => {
        $m!(objective, defend, lane, heading, main_spawn, hab_spawn, rally_spawn, fob_spawn, spread_speed, info_floor, prefer_cover, avoid_open, engage_friendly)
    };
}

impl Rules {
    /// `w = n/(n+k) * layer + k/(n+k) * global`, where n is the number of logged outcomes on the layer.
    pub fn blend(layer: &Rules, global: &Rules, n: f32, k: f32) -> Rules {
        let n = n.max(0.0);
        let k = k.max(1e-3);
        let a = n / (n + k);
        let mut out = *global;
        macro_rules! mix {
            ($($f:ident),*) => { $( out.$f = a * layer.$f + (1.0 - a) * global.$f; )* };
        }
        rule_fields!(mix);
        out
    }

    /// Number of learnable weights.
    pub const LEN: usize = 13;

    /// The weights in `rule_fields` order, for fitting.
    pub fn to_array(&self) -> [f32; Self::LEN] {
        let mut v = [0.0; Self::LEN];
        let mut i = 0;
        macro_rules! get {
            ($($f:ident),*) => { $( v[i] = self.$f; i += 1; )* };
        }
        rule_fields!(get);
        v
    }

    /// Inverse of `to_array`.
    pub fn from_array(v: &[f32; Self::LEN]) -> Rules {
        let mut r = Rules::default();
        let mut i = 0;
        macro_rules! set {
            ($($f:ident),*) => { $( r.$f = v[i]; i += 1; )* };
        }
        rule_fields!(set);
        r
    }

    /// The lowest and highest value each weight may have, however much is learned: half and double its
    /// default, and shares stay below 1 (#360).
    pub fn limits() -> (Rules, Rules) {
        let d = Rules::default().to_array();
        let lo = Rules::from_array(&d.map(|v| v * 0.5));
        let mut hi = Rules::from_array(&d.map(|v| v * 2.0));
        hi.lane = hi.lane.min(1.0);
        hi.info_floor = hi.info_floor.min(1.0);
        hi.avoid_open = hi.avoid_open.min(0.9);
        (lo, hi)
    }

    /// These weights, each brought within its limits.
    pub fn limited(&self) -> Rules {
        let (v, (lo, hi)) = (self.to_array(), Rules::limits());
        let (lo, hi) = (lo.to_array(), hi.to_array());
        Rules::from_array(&std::array::from_fn(|i| v[i].clamp(lo[i], hi[i])))
    }

    pub fn as_pairs(&self) -> Vec<(&'static str, f32)> {
        let mut v = Vec::new();
        macro_rules! push {
            ($($f:ident),*) => { $( v.push((stringify!($f), self.$f)); )* };
        }
        rule_fields!(push);
        v
    }
}

/// Where an explained factor comes from on the map (#441).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Source {
    /// The model as a whole, with no single place behind it.
    None,
    /// A mark: its id, kind label and position.
    Mark { id: u64, kind: &'static str, x: f32, y: f32 },
    /// A flag by name.
    Flag { name: String, x: f32, y: f32 },
    /// A circle that rules a spot in or out.
    Exclusion { x: f32, y: f32, r: f32 },
    /// Where the enemy travels from to reach the spot (their main), and the earliest arrival (s) if known.
    RoadOrigin { x: f32, y: f32, arrive: Option<f32> },
}

/// One reason behind a value, from `field::explain_cell` or `fobmodel::Model::explain_fob_candidate`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Factor {
    /// The rule (a `Rules` field name) or model term (`past_fobs`, `contact_origin`, `fob_exclusion`, ...).
    pub rule_id: String,
    pub label: String,
    /// The learned weight of the rule; 1 for a fixed term.
    pub learned_weight: f32,
    /// What it did: the change in expected enemies for a cell, the change in log-likelihood for a FOB candidate.
    pub raw_score: f32,
    pub source: Source,
}

/// A value explained: where it started, where it ended and what moved it, largest effect first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Attribution {
    pub prior: f32,
    pub posterior: f32,
    pub factors: Vec<Factor>,
}

impl Attribution {
    pub fn sorted(prior: f32, posterior: f32, mut factors: Vec<Factor>) -> Attribution {
        factors.sort_by(|a, b| b.raw_score.abs().total_cmp(&a.raw_score.abs()));
        Attribution { prior, posterior, factors }
    }
}

impl Rules {
    /// The learned weight called `id`, if there is one.
    pub fn weight_of(&self, id: &str) -> Option<f32> {
        self.as_pairs().into_iter().find(|(n, _)| *n == id).map(|(_, v)| v)
    }
    /// These weights with `id` set to `v`.
    pub fn with(&self, id: &str, v: f32) -> Rules {
        let mut a = self.to_array();
        if let Some(i) = self.as_pairs().iter().position(|(n, _)| *n == id) {
            a[i] = v;
        }
        Rules::from_array(&a)
    }
}

/// How the stored weights were learned. Raise it when weights from before must no longer be used:
/// those without a number were spoiled by the first refit, which pushed them below zero (#360).
const FIT: u32 = 2;

/// Learned weights as they are stored on the homeserver.
#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    fit: u32,
    #[serde(flatten)]
    rules: Rules,
}

impl Stored {
    /// The weights, unless an older way of learning made them.
    fn usable(self) -> Option<Rules> {
        (self.fit == FIT).then(|| self.rules.limited())
    }
}

fn read_global<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Rules, D::Error> {
    Ok(Stored::deserialize(d)?.usable().unwrap_or_default())
}

fn read_layer<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Rules>, D::Error> {
    Ok(Option::<Stored>::deserialize(d)?.and_then(Stored::usable))
}

/// Weights as stored on the homeserver: global, and per layer with the outcome count behind them.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct WeightSet {
    #[serde(default, deserialize_with = "read_global")]
    pub global: Rules,
    #[serde(default, deserialize_with = "read_layer")]
    pub layer: Option<Rules>,
    /// Logged outcomes on this layer.
    #[serde(default)]
    pub layer_outcomes: f32,
    /// Blend constant k (default 20).
    #[serde(default = "default_k")]
    pub k: f32,
}

fn default_k() -> f32 {
    20.0
}

impl Rules {
    /// The form in which learned weights are uploaded.
    pub fn to_stored(self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(&Stored { fit: FIT, rules: self })
    }
}

impl WeightSet {
    pub fn effective(&self) -> Rules {
        match &self.layer {
            Some(l) => Rules::blend(l, &self.global, self.layer_outcomes, self.k),
            None => self.global,
        }
    }
}

/// Fixed model constants (not learned).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub max_speed: f32,
    pub sigma_seen: f32,
    pub sigma_sound: f32,
    pub ring_min: f32,
    pub ring_max: f32,
    pub info_seen: f32,
    pub info_sound: f32,
    pub info_death: f32,
    pub spread_sat: f32,
    pub spawn_horizon: f32,
    pub cleared_refill: f32,
    pub enemy_count: f32,
    pub slope_limit: f32,
    pub water_factor: f32,
    pub forest_factor: f32,
    pub chain_time: f32,
    pub chain_speed: f32,
    pub moving_speed: f32,
    pub veh_info: f32,
    pub veh_slope_limit: f32,
    pub route_sigma: f32,
    pub sight_open: f32,
    pub sight_forest: f32,
    pub sight_urban: f32,
    /// Sustained on-foot pace over a long run (m/s, flat open ground; terrain slows it per cell).
    /// Short runs are quicker: see `stamina`.
    pub foot_speed: f32,
    /// Average ground vehicle pace cross-country (m/s; a logi truck tops out at 86 km/h on road).
    pub drive_speed: f32,
    /// How much faster ground vehicles go on a road than on open ground beside it (#95).
    pub road_factor: f32,
    /// Probability density multiplier for cells on a road (relative to non-road terrain).
    pub road_bias: f32,
    /// Spawn, walk to a vehicle and fill it before it rolls (s).
    pub mount_delay: f32,
    /// Soft edge of the reachable area (s): cells this far past the earliest arrival fade in.
    pub reach_edge: f32,
    /// Largest grid side in cells (cells are at least `min_cell` metres).
    pub max_cells: usize,
    pub min_cell: f32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            max_speed: 5.0,
            sigma_seen: 25.0,
            sigma_sound: 100.0,
            ring_min: 50.0,
            ring_max: 300.0,
            info_seen: 240.0,
            info_sound: 180.0,
            info_death: 200.0,
            spread_sat: 240.0,
            spawn_horizon: 300.0,
            cleared_refill: 90.0,
            enemy_count: 50.0,
            slope_limit: 0.85,
            water_factor: 0.35,
            forest_factor: 0.85,
            chain_time: 180.0,
            chain_speed: 4.0,
            moving_speed: 2.5,
            veh_info: 240.0,
            veh_slope_limit: 0.6,
            route_sigma: 140.0,
            sight_open: 150.0,
            sight_forest: 50.0,
            sight_urban: 40.0,
            foot_speed: 4.0,
            drive_speed: 12.0,
            road_factor: 1.5,
            road_bias: 2.2,
            mount_delay: 45.0,
            reach_edge: 20.0,
            max_cells: 256,
            min_cell: 10.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_is_smooth() {
        let g = Rules::default();
        let mut l = g;
        l.objective = 3.0;
        assert_eq!(Rules::blend(&l, &g, 0.0, 20.0).objective, 1.0);
        assert!((Rules::blend(&l, &g, 20.0, 20.0).objective - 2.0).abs() < 1e-6);
        let many = Rules::blend(&l, &g, 2000.0, 20.0).objective;
        assert!(many > 2.95 && many < 3.0);
    }

    #[test]
    fn weightset_parses_partial_json() {
        let w: WeightSet = serde_json::from_str(r#"{"global":{"fit":2,"objective":2.0},"layer_outcomes":4}"#).unwrap();
        assert_eq!(w.global.objective, 2.0);
        assert_eq!(w.global.lane, Rules::default().lane);
        assert_eq!(w.k, 20.0);
        assert_eq!(w.effective().objective, 2.0);
    }

    #[test]
    fn spoiled_weights_are_not_used() {
        // as v4.3.2 to v5.0.0 uploaded them: no number, some below zero
        let w: WeightSet = serde_json::from_str(r#"{"global":{"hab_spawn":-1.0,"rally_spawn":0.1},"layer":{"hab_spawn":2.0},"layer_outcomes":40}"#).unwrap();
        assert_eq!(w.effective(), Rules::default());
        // and nothing gets past the limits, whoever wrote it
        let w: WeightSet = serde_json::from_str(r#"{"global":{"fit":2,"hab_spawn":-1.0,"engage_friendly":22.3},"layer":null}"#).unwrap();
        assert_eq!((w.global.hab_spawn, w.global.engage_friendly), (2.0, 2.0));
        assert_eq!(serde_json::from_str::<WeightSet>(r#"{"global":{},"layer":null,"layer_outcomes":0,"k":20}"#).unwrap().effective(), Rules::default());
    }

    #[test]
    fn learned_weights_come_back_as_they_were_stored() {
        let r = Rules { hab_spawn: 5.0, lane: 0.7, ..Rules::default() };
        let body = format!(r#"{{"global":{0},"layer":{0},"layer_outcomes":10}}"#, String::from_utf8(r.to_stored().unwrap()).unwrap());
        let w: WeightSet = serde_json::from_str(&body).unwrap();
        assert_eq!((w.global, w.layer), (r, Some(r)));
    }

    #[test]
    fn array_round_trips() {
        let mut r = Rules::default();
        r.objective = 2.5;
        r.engage_friendly = -0.5;
        assert_eq!(Rules::from_array(&r.to_array()), r);
        assert_eq!(Rules::default().to_array().len(), Rules::LEN);
    }
}
