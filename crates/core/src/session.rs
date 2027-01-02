//! A live match session: clock, marks, flag events, the outcome log, and undo/redo.
//!
//! Everything that changes over a match is stamped with match time, so the model can be evaluated
//! at any past or future moment and an edit only invalidates the frames at or after the time it touches.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub type MarkId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkKind {
    Seen,
    Sound,
    Death,
    Rally,
    Hab,
    Fob,
    Vehicle,
    Cleared,
    Friendly,
    /// Where a round landed (#36). Recorded to build the impact history.
    Impact,
    /// Where a mortar, rocket or other emplacement was seen (#36).
    Weapon,
    /// A caller gave a direction to the enemy and no place (#365). The mark is where the caller stands, so
    /// it is not a contact: nothing may take its spot for the enemy's. See `bearing`.
    Bearing,
}

impl MarkKind {
    pub const ALL: [MarkKind; 12] = [
        MarkKind::Seen,
        MarkKind::Sound,
        MarkKind::Death,
        MarkKind::Rally,
        MarkKind::Hab,
        MarkKind::Fob,
        MarkKind::Vehicle,
        MarkKind::Cleared,
        MarkKind::Friendly,
        MarkKind::Impact,
        MarkKind::Weapon,
        MarkKind::Bearing,
    ];
    pub fn label(self) -> &'static str {
        match self {
            MarkKind::Seen => "Seen",
            MarkKind::Sound => "Sound",
            MarkKind::Death => "Teammate death",
            MarkKind::Rally => "Rally",
            MarkKind::Hab => "HAB",
            MarkKind::Fob => "FOB",
            MarkKind::Vehicle => "Vehicle",
            MarkKind::Cleared => "Cleared",
            MarkKind::Friendly => "Friendly",
            MarkKind::Impact => "Impact",
            MarkKind::Weapon => "Weapon",
            MarkKind::Bearing => "Bearing",
        }
    }
    /// Enemy contacts that move and decay (as opposed to spawns, areas and our own units).
    pub fn is_contact(self) -> bool {
        matches!(self, MarkKind::Seen | MarkKind::Sound | MarkKind::Death | MarkKind::Vehicle)
    }
    pub fn is_spawn(self) -> bool {
        matches!(self, MarkKind::Rally | MarkKind::Hab | MarkKind::Fob)
    }
    /// Whether a dragged direction (heading and speed) means anything for an enemy mark of this kind.
    /// Only moving contacts take one; spawns (rally, HAB, FOB), areas and impacts are stationary.
    /// Our own units take one by their `FriendlyKind`, see `heading_kind`.
    pub fn takes_heading(self) -> bool {
        self.is_contact()
    }
}

/// Whether a mark of this kind takes a heading and speed. Our moving units do (squads, fireteams, players,
/// vehicles); our FOBs, HABs, rallies and deployables stay put.
pub fn heading_kind(kind: MarkKind, friendly: Option<FriendlyKind>) -> bool {
    kind.takes_heading() || (kind == MarkKind::Friendly && friendly.unwrap_or_default().moves())
}

/// Whether a mark of this kind is a vehicle, so it moves at vehicle speeds.
pub fn vehicle_kind(kind: MarkKind, friendly: Option<FriendlyKind>) -> bool {
    kind == MarkKind::Vehicle || (kind == MarkKind::Friendly && friendly == Some(FriendlyKind::Vehicle))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FriendlyKind {
    #[default]
    Squad,
    Fireteam,
    Player,
    Vehicle,
    Rally,
    Hab,
    Fob,
    /// One of our FOB deployables (see `Mark::deployable`).
    Deployable,
}

impl FriendlyKind {
    /// Our units that move, so they take a heading and speed.
    pub fn moves(self) -> bool {
        matches!(self, FriendlyKind::Squad | FriendlyKind::Fireteam | FriendlyKind::Player | FriendlyKind::Vehicle)
    }
    pub const ALL: [FriendlyKind; 8] = [
        FriendlyKind::Squad,
        FriendlyKind::Fireteam,
        FriendlyKind::Player,
        FriendlyKind::Vehicle,
        FriendlyKind::Rally,
        FriendlyKind::Hab,
        FriendlyKind::Fob,
        FriendlyKind::Deployable,
    ];
    pub fn label(self) -> &'static str {
        match self {
            FriendlyKind::Squad => "Squad",
            FriendlyKind::Fireteam => "Fireteam",
            FriendlyKind::Player => "Player",
            FriendlyKind::Vehicle => "Vehicle",
            FriendlyKind::Rally => "Rally",
            FriendlyKind::Hab => "HAB",
            FriendlyKind::Fob => "FOB",
            FriendlyKind::Deployable => "Deployable",
        }
    }
    /// Units with eyes on the ground: they see (and clear) around themselves.
    pub fn observes(self) -> bool {
        matches!(self, FriendlyKind::Squad | FriendlyKind::Fireteam | FriendlyKind::Player | FriendlyKind::Vehicle)
    }
}

/// What a FOB can have built on it (#275), ours or the enemy's. The HAB is its own mark kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeployableKind {
    AmmoCrate,
    RepairStation,
    Mortar,
    Hmg,
    Bunker,
    Tow,
    AntiAir,
    Spg,
    RocketPod,
    Sandbags,
    Hesco,
    RazorWire,
    Tower,
    VehicleShelter,
    FireShelter,
}

impl DeployableKind {
    pub const ALL: [DeployableKind; 15] = [
        DeployableKind::AmmoCrate,
        DeployableKind::RepairStation,
        DeployableKind::Mortar,
        DeployableKind::Hmg,
        DeployableKind::Bunker,
        DeployableKind::Tow,
        DeployableKind::AntiAir,
        DeployableKind::Spg,
        DeployableKind::RocketPod,
        DeployableKind::Sandbags,
        DeployableKind::Hesco,
        DeployableKind::RazorWire,
        DeployableKind::Tower,
        DeployableKind::VehicleShelter,
        DeployableKind::FireShelter,
    ];
    pub fn label(self) -> &'static str {
        match self {
            DeployableKind::AmmoCrate => "Ammo crate",
            DeployableKind::RepairStation => "Repair station",
            DeployableKind::Mortar => "Mortar",
            DeployableKind::Hmg => "HMG",
            DeployableKind::Bunker => "Bunker",
            DeployableKind::Tow => "TOW / ATGM",
            DeployableKind::AntiAir => "AA / ZU-23",
            DeployableKind::Spg => "SPG / recoilless",
            DeployableKind::RocketPod => "UB-32 / rockets",
            DeployableKind::Sandbags => "Sandbags",
            DeployableKind::Hesco => "Hesco",
            DeployableKind::RazorWire => "Razor wire",
            DeployableKind::Tower => "Observation tower",
            DeployableKind::VehicleShelter => "Vehicle shelter",
            DeployableKind::FireShelter => "Indirect fire shelter",
        }
    }
    /// Two or three letters drawn on the map icon.
    pub fn short(self) -> &'static str {
        match self {
            DeployableKind::AmmoCrate => "AM",
            DeployableKind::RepairStation => "RP",
            DeployableKind::Mortar => "MO",
            DeployableKind::Hmg => "MG",
            DeployableKind::Bunker => "BK",
            DeployableKind::Tow => "AT",
            DeployableKind::AntiAir => "AA",
            DeployableKind::Spg => "SPG",
            DeployableKind::RocketPod => "RK",
            DeployableKind::Sandbags => "SB",
            DeployableKind::Hesco => "HE",
            DeployableKind::RazorWire => "RW",
            DeployableKind::Tower => "OP",
            DeployableKind::VehicleShelter => "VS",
            DeployableKind::FireShelter => "FS",
        }
    }
    /// The list it is picked from, so that the number keys reach every deployable (#363).
    pub fn group(self) -> DeployableGroup {
        match self {
            DeployableKind::AmmoCrate | DeployableKind::RepairStation | DeployableKind::VehicleShelter | DeployableKind::FireShelter => DeployableGroup::Support,
            DeployableKind::Bunker | DeployableKind::Sandbags | DeployableKind::Hesco | DeployableKind::RazorWire | DeployableKind::Tower => DeployableGroup::Fortifications,
            _ => DeployableGroup::Weapons,
        }
    }
    /// Weapons shoot; the rest only support or protect.
    pub fn is_weapon(self) -> bool {
        matches!(self, DeployableKind::Mortar | DeployableKind::Hmg | DeployableKind::Tow | DeployableKind::AntiAir | DeployableKind::Spg | DeployableKind::RocketPod)
    }
}

/// The deployables in lists short enough for the number keys (#363).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeployableGroup {
    Weapons,
    Support,
    Fortifications,
}

impl DeployableGroup {
    pub const ALL: [DeployableGroup; 3] = [DeployableGroup::Weapons, DeployableGroup::Support, DeployableGroup::Fortifications];
    pub fn label(self) -> &'static str {
        match self {
            DeployableGroup::Weapons => "Weapons",
            DeployableGroup::Support => "Support",
            DeployableGroup::Fortifications => "Fortifications",
        }
    }
    /// What is in it, for hover text.
    pub fn hint(self) -> &'static str {
        match self {
            DeployableGroup::Weapons => "Mortar, HMG, TOW, AA, SPG and rockets",
            DeployableGroup::Support => "Ammo crate, repair station and shelters",
            DeployableGroup::Fortifications => "Bunker, sandbags, Hesco, razor wire and tower",
        }
    }
    pub fn kinds(self) -> impl Iterator<Item = DeployableKind> {
        DeployableKind::ALL.into_iter().filter(move |d| d.group() == self)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kill {
    pub t: f32,
    pub n: u32,
}

/// What was called on a bearing mark (#365).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bearing {
    /// Compass degrees, 0 = north, clockwise.
    pub deg: f32,
    /// How far off the reading may be (degrees, one sigma).
    #[serde(default = "Bearing::read_error")]
    pub err: f32,
    /// The distance, when the caller gave one (m).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dist: Option<f32>,
}

impl Bearing {
    pub fn new(deg: f32) -> Bearing {
        Bearing { deg: deg.rem_euclid(360.0), err: Bearing::read_error(), dist: None }
    }
    /// A guess: nobody has measured how well players read the compass in a fight.
    fn read_error() -> f32 {
        4.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub id: MarkId,
    pub kind: MarkKind,
    pub x: f32,
    pub y: f32,
    /// Match seconds.
    pub t: f32,
    #[serde(default = "one")]
    pub count: u32,
    /// Faction-specific kit (role) name, optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<String>,
    /// Vehicle rawType from the roster, optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle: Option<String>,
    /// Vehicle class (MBT, IFV, APC, ...), optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vclass: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Manual group: marks sharing a group are one known track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    /// Never auto-chain this mark.
    #[serde(default, skip_serializing_if = "is_false")]
    pub solo: bool,
    /// Continuation link (#354): this mark flowed on from `prev`. One of ours then ends where this one
    /// starts; an enemy contact doesn't (#370, see `EditState::link_moved`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<MarkId>,
    /// Cleared circle radius (m).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r: Option<f32>,
    /// Cleared polygon (m); overrides the circle when it has 3+ points.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub poly: Vec<(f32, f32)>,
    /// Match time a spawn or vehicle was destroyed, or a friendly position was left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<f32>,
    /// Radians, 0 = east, +pi/2 = south. None = unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<f32>,
    /// m/s along the heading; 0 = holding position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kills: Vec<Kill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friendly: Option<FriendlyKind>,
    /// A FOB deployable (#275): set on an enemy `Weapon` mark or on our `Friendly` / `Deployable` mark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployable: Option<DeployableKind>,
    /// Friendly label, e.g. "SQ2".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// For a HAB: the FOB radio it was built at (a FOB mark's id). A faction can have several HABs on one FOB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fob: Option<MarkId>,
    /// A friendly FOB/HAB that `end` marks as taken down by us (dug down or relocated), not by the
    /// enemy. Such an end is not enemy presence. Unset means destroyed (#225).
    #[serde(default, skip_serializing_if = "is_false")]
    pub removed: bool,
    /// The direction called, on a bearing mark (#365).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearing: Option<Bearing>,
    /// Squad callsign of a friendly mark (#488): "Me", "1".."9", "Tank", "Heli", or free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callsign: Option<String>,
    /// Where this mark was before it was last dragged (#473): the origin of its displacement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<(f32, f32)>,
    /// Match time of that drag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_at: Option<f32>,
    /// On an Impact mark (#506): the weapon that fired it, a mortar or a rocket pod. None = a mortar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_weapon: Option<DeployableKind>,
    /// On an Impact mark: compass degrees from the impact towards the heard tube thump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thump_bearing: Option<f32>,
    /// On an Impact mark: seconds between the thump of the shot and the shell landing, as timed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thump_gap: Option<f32>,
}

/// Callsign presets for a friendly mark (#488): the compact selector offers these (nine or fewer).
pub const CALLSIGN_PRESETS: [&str; 9] = ["Me", "1", "2", "3", "4", "5", "6", "Tank", "Heli"];

/// A callsign or label reduced to what it is matched on: "SQ2", "s2", "squad 2" and "2" all give "2";
/// "me", "tank" and "heli" give themselves; anything else is lower-case letters and digits.
/// None when nothing is left.
pub fn normalize_callsign(s: &str) -> Option<String> {
    let k: String = s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let digits = ["squad", "sq", "s"].iter().find_map(|p| k.strip_prefix(p)).unwrap_or(&k);
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        return Some(digits.trim_start_matches('0').to_string()).filter(|d| !d.is_empty());
    }
    match k.as_str() {
        "" => None,
        "helo" | "helicopter" | "chopper" => Some("heli".to_string()),
        _ => Some(k),
    }
}

impl Mark {
    /// Whether the friendly mark answers to this callsign (compared normalized), by its callsign or,
    /// failing that, its label.
    pub fn answers_to(&self, call: &str) -> bool {
        let Some(want) = normalize_callsign(call) else { return false };
        let own = self.callsign.as_deref().filter(|c| !c.is_empty()).unwrap_or(self.label.as_str());
        self.kind == MarkKind::Friendly && normalize_callsign(own).is_some_and(|k| k == want)
    }
}

/// Squad's match time limit (#108): every vanilla round is capped at two hours. Not a setting.
/// (Destruction layers add `roundTimerIncrease` per phase; the app doesn't track phases yet.)
pub const MATCH_LIMIT_S: f32 = 7200.0;

// Rally points have no timed expiry in Squad (#108): one lasts until an enemy comes within 30 m
// (burned) or its SL picks it up or places another, and respawns have been unlimited since V12.
// So a rally mark stays open until it is marked Burned.

fn one() -> u32 {
    1
}
fn is_false(b: &bool) -> bool {
    !*b
}

impl Mark {
    pub fn new(id: MarkId, kind: MarkKind, x: f32, y: f32, t: f32) -> Self {
        Mark {
            id,
            kind,
            x,
            y,
            t,
            count: 1,
            kit: None,
            vehicle: None,
            vclass: None,
            note: String::new(),
            group: None,
            solo: false,
            prev: None,
            r: if kind == MarkKind::Cleared { Some(75.0) } else { None },
            poly: Vec::new(),
            end: None,
            heading: None,
            speed: None,
            kills: Vec::new(),
            friendly: if kind == MarkKind::Friendly { Some(FriendlyKind::Squad) } else { None },
            deployable: None,
            label: String::new(),
            fob: None,
            removed: false,
            bearing: None,
            callsign: None,
            moved_from: None,
            moved_at: None,
            origin_weapon: None,
            thump_bearing: None,
            thump_gap: None,
        }
    }
    /// Drag the mark by `d` at match time `t`, remembering where it was (#473). Any kind.
    pub fn displace(&mut self, d: (f32, f32), t: f32) {
        self.moved_from = Some((self.x, self.y));
        self.moved_at = Some(t);
        self.shift(d);
    }
    /// The origin -> destination displacement of the last drag: (from, to), if it was dragged.
    pub fn displacement(&self) -> Option<((f32, f32), (f32, f32))> {
        self.moved_from.map(|f| (f, (self.x, self.y)))
    }
    /// The heading from where a dragged mark was to where it is (#473), for a kind that takes a heading.
    /// None when it was not dragged, moved under half a metre, or is a kind that stays put.
    pub fn displacement_heading(&self) -> Option<f32> {
        let ((fx, fy), (tx, ty)) = self.displacement()?;
        let (dx, dy) = (tx - fx, ty - fy);
        (self.takes_heading() && dx.hypot(dy) > 0.5).then(|| dy.atan2(dx))
    }
    /// Whether a drag can give this mark a heading and speed.
    pub fn takes_heading(&self) -> bool {
        heading_kind(self.kind, self.friendly)
    }
    /// Whether this mark moves at vehicle speeds.
    pub fn is_vehicle(&self) -> bool {
        vehicle_kind(self.kind, self.friendly)
    }
    /// Move the mark, and its outline if it has one. Heading and speed are kept: a move is a new place, not a turn.
    pub fn shift(&mut self, d: (f32, f32)) {
        self.x += d.0;
        self.y += d.1;
        for q in &mut self.poly {
            q.0 += d.0;
            q.1 += d.1;
        }
    }
    /// A friendly FOB or HAB the enemy took down at `end` (#225): enemy presence at its spot.
    pub fn friendly_destroyed_at(&self) -> Option<f32> {
        match (self.kind, self.friendly) {
            (MarkKind::Friendly, Some(FriendlyKind::Fob | FriendlyKind::Hab)) if !self.removed => self.end,
            _ => None,
        }
    }
    /// Enemies of this mark still alive at time t, after flagged kills.
    pub fn alive(&self, t: f32) -> u32 {
        let killed: u32 = self.kills.iter().filter(|k| k.t <= t).map(|k| k.n).sum();
        self.count.saturating_sub(killed)
    }
    pub fn active_at(&self, t: f32) -> bool {
        self.t <= t && self.end.is_none_or(|e| e > t)
    }
    /// Earliest match time this mark influences.
    pub fn t_min(&self) -> f32 {
        self.t
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FlagState {
    /// Nothing known (the default).
    #[default]
    Neutral,
    Active,
    Ours,
    Theirs,
    /// Known to be on this layer but not capped by anyone: rules out the rest of its cluster.
    ConfirmedNeutral,
}

impl FlagState {
    pub const CYCLE: [FlagState; 5] = [
        FlagState::Neutral,
        FlagState::Active,
        FlagState::Ours,
        FlagState::Theirs,
        FlagState::ConfirmedNeutral,
    ];
    pub fn next(self) -> FlagState {
        let i = Self::CYCLE.iter().position(|s| *s == self).unwrap_or(0);
        Self::CYCLE[(i + 1) % Self::CYCLE.len()]
    }
    pub fn label(self) -> &'static str {
        match self {
            FlagState::Neutral => "Unknown",
            FlagState::Active => "Active",
            FlagState::Ours => "Ours",
            FlagState::Theirs => "Theirs",
            FlagState::ConfirmedNeutral => "Confirmed neutral",
        }
    }
    /// Any state except unknown confirms this point is the live one in its cluster.
    pub fn confirms(self) -> bool {
        self != FlagState::Neutral
    }
}

/// Identifies one capture point: `<slot id>/<point name>`.
pub fn point_key(slot_id: &str, point_name: &str) -> String {
    format!("{slot_id}/{point_name}")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlagEvent {
    pub t: f32,
    pub key: String,
    pub state: FlagState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Mine,
    Enemy,
}

impl Side {
    pub fn label(self) -> &'static str {
        match self {
            Side::Mine => "Ours",
            Side::Enemy => "Enemy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutcomeKind {
    SquadLost {
        side: Side,
        #[serde(default)]
        label: String,
    },
    VehicleLost {
        side: Side,
        #[serde(default)]
        vehicle: Option<String>,
        #[serde(default)]
        vclass: Option<String>,
    },
    FobLost {
        side: Side,
    },
    MatchResult {
        winner: Side,
        #[serde(default)]
        tickets_left: Option<i32>,
    },
}

impl OutcomeKind {
    pub fn describe(&self) -> String {
        match self {
            OutcomeKind::SquadLost { side, label } => {
                let l = if label.is_empty() { String::new() } else { format!(" ({label})") };
                format!("{} squad lost{l}", side.label())
            }
            OutcomeKind::VehicleLost { side, vehicle, vclass } => {
                let v = vehicle.clone().or_else(|| vclass.clone()).unwrap_or_default();
                let v = if v.is_empty() { String::new() } else { format!(" ({v})") };
                format!("{} vehicle lost{v}", side.label())
            }
            OutcomeKind::FobLost { side } => format!("{} FOB lost", side.label()),
            OutcomeKind::MatchResult { winner, .. } => match winner {
                Side::Mine => "Match won".into(),
                Side::Enemy => "Match lost".into(),
            },
        }
    }
}

/// The state of the match at one moment, stored with each outcome so it can be replayed against the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Snapshot {
    pub marks: Vec<Mark>,
    pub flags: BTreeMap<String, FlagState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub id: u64,
    pub t: f32,
    pub kind: OutcomeKind,
    /// Wall clock (ms since epoch) when it was logged.
    pub logged_at: i64,
    pub snapshot: Snapshot,
    /// Where it happened (world metres). None when logged without a place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(f32, f32)>,
    /// The marks in the encounter: the contacts, vehicles and friendlies near `at` at that time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<MarkId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Clock {
    /// Wall time (ms) when the clock was last synced; None = not started.
    pub start_wall_ms: Option<i64>,
    /// Match seconds at `start_wall_ms` (or the frozen time when not started).
    pub offset: f32,
}

impl Clock {
    pub fn now(&self, wall_ms: i64) -> f32 {
        match self.start_wall_ms {
            Some(s) => ((wall_ms - s) as f64 / 1000.0) as f32 + self.offset,
            None => self.offset,
        }
    }
    pub fn running(&self) -> bool {
        self.start_wall_ms.is_some()
    }
    /// Start (or resync) so that the match clock reads `match_s` at `wall_ms`.
    pub fn sync(&mut self, wall_ms: i64, match_s: f32) {
        self.start_wall_ms = Some(wall_ms);
        self.offset = match_s.max(0.0);
    }
    /// Whether the match got under way: the clock runs, or was stopped with time on it.
    pub fn started(&self) -> bool {
        self.running() || self.offset > 0.0
    }
    pub fn stop(&mut self, wall_ms: i64) {
        self.offset = self.now(wall_ms);
        self.start_wall_ms = None;
    }
}

/// Parse "12:34", "1:02:03" or plain seconds into match seconds.
pub fn parse_clock(s: &str) -> Option<f32> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut total = 0f32;
    for p in &parts {
        let v: f32 = p.trim().parse().ok()?;
        if v < 0.0 {
            return None;
        }
        total = total * 60.0 + v;
    }
    Some(total)
}

pub fn fmt_clock(t: f32) -> String {
    let neg = t < 0.0;
    let s = t.abs().round() as i64;
    let (h, m, sec) = (s / 3600, (s / 60) % 60, s % 60);
    let body = if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") };
    if neg {
        format!("-{body}")
    } else {
        body
    }
}

/// The editable part of a session; undo/redo snapshots this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct EditState {
    pub marks: Vec<Mark>,
    pub flag_events: Vec<FlagEvent>,
    pub outcomes: Vec<Outcome>,
    /// Vehicles lost in this match (#33): each costs tickets and starts a respawn timer.
    #[serde(default)]
    pub losses: Vec<VehicleLoss>,
    /// Reference points placed with the exposure tool (#120), map metres.
    #[serde(default)]
    pub exposure_points: Vec<(f32, f32)>,
    /// Height above bare ground (m) for each exposure point, when placed on an elevated surface (#199).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exposure_elevs: Vec<f32>,
    /// The planned route (#121).
    #[serde(default, skip_serializing_if = "Route::is_empty")]
    pub route: Route,
    /// Logged Commander fire-support and UAV calls.
    #[serde(default, skip_serializing_if = "commander_empty")]
    pub commander: crate::tactics::CommanderTracker,
}

fn commander_empty(c: &crate::tactics::CommanderTracker) -> bool {
    c.strikes.is_empty()
}

impl EditState {
    pub fn exposure_elev(&self, i: usize) -> f32 {
        self.exposure_elevs.get(i).copied().unwrap_or(0.0).max(0.0)
    }

    pub fn push_exposure(&mut self, x: f32, y: f32, elev: f32) {
        while self.exposure_elevs.len() < self.exposure_points.len() {
            self.exposure_elevs.push(0.0);
        }
        self.exposure_points.push((x, y));
        self.exposure_elevs.push(elev.max(0.0));
    }

    pub fn move_exposure(&mut self, i: usize, x: f32, y: f32, elev: f32) {
        if i < self.exposure_points.len() {
            while self.exposure_elevs.len() < self.exposure_points.len() {
                self.exposure_elevs.push(0.0);
            }
            self.exposure_points[i] = (x, y);
            self.exposure_elevs[i] = elev.max(0.0);
        }
    }

    pub fn remove_exposure(&mut self, i: usize) {
        if i < self.exposure_points.len() {
            self.exposure_points.remove(i);
            if i < self.exposure_elevs.len() {
                self.exposure_elevs.remove(i);
            }
        }
    }

    pub fn clear_exposure(&mut self) {
        self.exposure_points.clear();
        self.exposure_elevs.clear();
    }

    /// Continue `prev_id` at `next_id` (#354): `next` records `prev` as its predecessor, `prev` ends at
    /// `next`'s time unless it already ended, and both join one group so the track code reads them as
    /// one track. Neither mark is removed. Self-links and unknown ids do nothing; returns whether linked.
    pub fn link_mark_chain(&mut self, prev_id: MarkId, next_id: MarkId) -> bool {
        if prev_id == next_id {
            return false;
        }
        let find = |id: MarkId| self.marks.iter().position(|m| m.id == id);
        let (Some(pi), Some(ni)) = (find(prev_id), find(next_id)) else { return false };
        let next_t = self.marks[ni].t;
        let group = self.marks[pi].group.or(self.marks[ni].group).unwrap_or_else(|| self.free_group());
        self.marks[ni].prev = Some(prev_id);
        self.marks[ni].group.get_or_insert(group);
        let prev = &mut self.marks[pi];
        if prev.end.is_none() {
            prev.end = Some(next_t);
        }
        prev.group.get_or_insert(group);
        true
    }

    /// An enemy contact or vehicle seen again further on (#370): `next` is where `prev` went. The model then
    /// takes them for one group on the move, so `prev` needs no end: that would read as gone or destroyed.
    /// Both must be contacts, vehicles or both not, and `next` the later one. Returns whether linked.
    pub fn link_moved(&mut self, prev_id: MarkId, next_id: MarkId) -> bool {
        let find = |id: MarkId| self.marks.iter().find(|m| m.id == id);
        let (Some(a), Some(b)) = (find(prev_id), find(next_id)) else { return false };
        let fits = a.kind.is_contact() && b.kind.is_contact() && a.is_vehicle() == b.is_vehicle() && b.t > a.t;
        if fits {
            for m in &mut self.marks {
                if m.id == next_id {
                    m.prev = Some(prev_id);
                } else if m.prev == Some(prev_id) && m.kind.is_contact() {
                    m.prev = None; // it can only have gone to one place
                }
            }
        }
        fits
    }

    /// A group id no mark uses yet.
    pub fn free_group(&self) -> u32 {
        self.marks.iter().filter_map(|m| m.group).max().map_or(1, |g| g + 1)
    }
}

/// A route as drawn (#121): its waypoints in map metres. The way between them follows the roads and
/// the ground (`route::plan`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Route {
    #[serde(default)]
    pub mode: RouteMode,
    #[serde(default)]
    pub pts: Vec<(f32, f32)>,
    /// 0.0 = fastest route, 1.0 = strongly prefer covered / least-visible ground (#397).
    #[serde(default)]
    pub stealth: f32,
    /// Avoid active enemy WEZ threat rings and high-density infantry pockets (#533).
    #[serde(default)]
    pub avoid_threats: bool,
}

impl Route {
    pub fn is_empty(&self) -> bool {
        self.pts.is_empty()
    }
}

/// Preset weighting between travel time and avoiding exposed ground (#397).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RouteGoal {
    #[default]
    Fastest,
    Balanced,
    Stealth,
}

impl RouteGoal {
    pub const ALL: [RouteGoal; 3] = [RouteGoal::Fastest, RouteGoal::Balanced, RouteGoal::Stealth];

    pub fn stealth_weight(self) -> f32 {
        match self {
            RouteGoal::Fastest => 0.0,
            RouteGoal::Balanced => 0.5,
            RouteGoal::Stealth => 1.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RouteGoal::Fastest => "Fastest",
            RouteGoal::Balanced => "Balanced",
            RouteGoal::Stealth => "Stealth",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RouteMode {
    #[default]
    Drive,
    Foot,
}

/// One vehicle lost. `tickets` is its ticket cost; `respawn_min` is minutes until it can respawn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VehicleLoss {
    /// Team that lost it (1 or 2).
    pub team: u8,
    pub vehicle: String,
    pub t: f32,
    #[serde(default)]
    pub tickets: f32,
    #[serde(default)]
    pub respawn_min: f32,
    /// The outcome entry that logged this loss (#105), so changing or deleting it updates the loss.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<u64>,
}

/// Ticket cost used when the roster has no value for a vehicle.
pub const DEFAULT_LOSS_TICKETS: f32 = 5.0;

impl VehicleLoss {
    /// A loss picked from the team's roster (#33): ticket cost and respawn come from the unit
    /// data (minutes, as SquadCalc shows them). A single-use vehicle never respawns.
    pub fn from_roster(team: u8, v: &crate::data::Vehicle, t: f32) -> VehicleLoss {
        VehicleLoss {
            team,
            vehicle: v.name.clone(),
            t,
            tickets: v.tickets.unwrap_or(DEFAULT_LOSS_TICKETS),
            respawn_min: if v.single_use { 0.0 } else { v.respawn.max(0.0) },
            outcome: None,
        }
    }
}

impl EditState {
    /// Tickets a team has left: its starting count minus the cost of every vehicle it lost.
    pub fn tickets_left(&self, team: u8, start: f32) -> f32 {
        start - self.losses.iter().filter(|l| l.team == team).map(|l| l.tickets).sum::<f32>()
    }
    /// Keep the loss tied to outcome `id` in step with it (#105): the roster vehicle it names is
    /// lost at time t (tickets off, timer started); no vehicle (or one off the roster) removes it.
    pub fn sync_outcome_loss(&mut self, id: u64, loss: Option<VehicleLoss>) {
        self.losses.retain(|l| l.outcome != Some(id));
        if let Some(mut l) = loss {
            l.outcome = Some(id);
            self.losses.push(l);
        }
    }
    /// Match second when a lost vehicle can spawn again.
    pub fn respawn_at(l: &VehicleLoss) -> f32 {
        l.t + l.respawn_min * 60.0
    }
}

impl EditState {
    /// Flag states in force at time t: the latest event per point at or before t.
    pub fn flags_at(&self, t: f32) -> BTreeMap<String, FlagState> {
        let mut out = BTreeMap::new();
        let mut evs: Vec<&FlagEvent> = self.flag_events.iter().filter(|e| e.t <= t).collect();
        evs.sort_by(|a, b| a.t.total_cmp(&b.t));
        for e in evs {
            out.insert(e.key.clone(), e.state);
        }
        out.retain(|_, s| *s != FlagState::Neutral);
        out
    }

    pub fn snapshot_at(&self, t: f32) -> Snapshot {
        Snapshot {
            marks: self.marks.iter().filter(|m| m.t <= t).cloned().collect(),
            flags: self.flags_at(t),
        }
    }

    /// Earliest match time where `self` and `other` differ in anything the model reads
    /// (marks and flags; outcomes don't feed the live field). None = no difference.
    pub fn dirty_from(&self, other: &EditState) -> Option<f32> {
        let mut t = f32::INFINITY;
        let a: HashMap<MarkId, &Mark> = self.marks.iter().map(|m| (m.id, m)).collect();
        let b: HashMap<MarkId, &Mark> = other.marks.iter().map(|m| (m.id, m)).collect();
        for (id, m) in &a {
            match b.get(id) {
                Some(n) if n == m => {}
                // a HAB's link to its radio doesn't move anyone (#157)
                Some(n) if n.fob != m.fob && Mark { fob: m.fob, ..(*n).clone() } == **m => {}
                Some(n) => t = t.min(m.t_min()).min(n.t_min()),
                None => t = t.min(m.t_min()),
            }
        }
        for (id, n) in &b {
            if !a.contains_key(id) {
                t = t.min(n.t_min());
            }
        }
        if self.flag_events != other.flag_events {
            let n = self.flag_events.len().min(other.flag_events.len());
            let mut i = 0;
            while i < n && self.flag_events[i] == other.flag_events[i] {
                i += 1;
            }
            for e in self.flag_events[i..].iter().chain(other.flag_events[i..].iter()) {
                t = t.min(e.t);
            }
        }
        if t.is_finite() {
            Some(t.max(0.0))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamPick {
    /// Unit id from units.json (faction + unit type for that layer).
    pub unit: Option<String>,
}

/// Where a session came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    #[default]
    Match,
    /// Opened from the Planning Tool.
    Planning,
    /// Run from the Scenario Builder: every mark in it is made up.
    Scenario,
}

impl Origin {
    fn is_match(&self) -> bool {
        *self == Origin::Match
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub layer: String,
    pub variant: String,
    pub my_team: u8,
    pub team1: TeamPick,
    pub team2: TeamPick,
    #[serde(default, skip_serializing_if = "Origin::is_match")]
    pub origin: Origin,
    #[serde(default)]
    pub clock: Clock,
    #[serde(flatten)]
    pub state: EditState,
    #[serde(default)]
    pub next_id: u64,
    /// Plan-mode forks of the match. Kept apart from the live marks.
    #[serde(default, skip_serializing_if = "crate::plan::Plans::is_empty")]
    pub plans: crate::plan::Plans,
    /// Outcomes the rule weights have already learned from, by id (#360).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub learned: Vec<u64>,
    pub created: i64,
    pub updated: i64,
    /// Bumped on every change; the sync queue uses it to drop stale uploads.
    #[serde(default)]
    pub revision: u64,
    /// Marked by the user as a test match (#427): kept, but never counted as played.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub excluded: bool,
}

impl Session {
    pub fn new(id: String, layer: &str, variant: &str, my_team: u8, units: [Option<String>; 2], wall_ms: i64) -> Self {
        let [u1, u2] = units;
        Session {
            id,
            name: String::new(),
            layer: layer.into(),
            variant: variant.into(),
            my_team,
            team1: TeamPick { unit: u1 },
            team2: TeamPick { unit: u2 },
            origin: Origin::default(),
            clock: Clock::default(),
            state: EditState::default(),
            next_id: 1,
            plans: Default::default(),
            learned: Vec::new(),
            created: wall_ms,
            updated: wall_ms,
            revision: 0,
            excluded: false,
        }
    }
    /// Fork a plan from the marks at match time `t`. In a scenario the marks after that are waves set to
    /// arrive, so the plan expects them too (#244); in a match nobody knows them yet.
    pub fn fork_plan(&mut self, t: f32, name: &str) -> u64 {
        let id = self.plans.fork(&self.state, t, name);
        if self.origin == Origin::Scenario {
            if let Some(p) = self.plans.get_mut(id) {
                p.snapshot.marks.extend(self.state.marks.iter().filter(|m| m.t > t).cloned());
            }
        }
        id
    }

    /// Whether this was played, so its marks say something about real enemies. A match marked as a test
    /// never counts (#427), nor does a scenario run, and a Planning Tool match only once its clock was
    /// started (#237). server.py's `is_real` follows the same rules.
    pub fn is_real(&self) -> bool {
        if self.excluded {
            return false;
        }
        match self.origin {
            Origin::Scenario => false,
            Origin::Planning => self.clock.started(),
            // scenario runs saved before the origin was kept are known by their name
            Origin::Match => !(self.name == "Scenario" || self.name.starts_with("Scenario: ")),
        }
    }
    pub fn enemy_team(&self) -> u8 {
        if self.my_team == 1 {
            2
        } else {
            1
        }
    }
    pub fn unit_of(&self, team: u8) -> Option<&str> {
        if team == 1 {
            self.team1.unit.as_deref()
        } else {
            self.team2.unit.as_deref()
        }
    }
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }
    pub fn mark(&self, id: MarkId) -> Option<&Mark> {
        self.state.marks.iter().find(|m| m.id == id)
    }
    pub fn mark_mut(&mut self, id: MarkId) -> Option<&mut Mark> {
        self.state.marks.iter_mut().find(|m| m.id == id)
    }
}

/// Undo/redo over `EditState` snapshots. Sessions stay small (hundreds of marks), so whole-state
/// snapshots are cheap and can't drift out of sync the way inverse commands can.
#[derive(Debug, Default)]
pub struct History {
    past: Vec<EditState>,
    future: Vec<EditState>,
}

const HISTORY_CAP: usize = 300;

impl History {
    /// Call before applying an edit, with the state as it was.
    pub fn record(&mut self, before: EditState) {
        self.past.push(before);
        if self.past.len() > HISTORY_CAP {
            self.past.remove(0);
        }
        self.future.clear();
    }
    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }
    pub fn undo(&mut self, current: &EditState) -> Option<EditState> {
        let prev = self.past.pop()?;
        self.future.push(current.clone());
        Some(prev)
    }
    pub fn redo(&mut self, current: &EditState) -> Option<EditState> {
        let next = self.future.pop()?;
        self.past.push(current.clone());
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bearing_is_saved_and_older_marks_still_open() {
        // a mark as saved before bearings
        let old: Mark = serde_json::from_str(r#"{"id":4,"kind":"seen","x":10.0,"y":20.0,"t":30.0}"#).unwrap();
        assert_eq!(old, Mark::new(4, MarkKind::Seen, 10.0, 20.0, 30.0));
        assert!(!serde_json::to_string(&old).unwrap().contains("bearing"));
        let m = Mark { bearing: Some(Bearing { dist: Some(200.0), ..Bearing::new(245.0) }), ..Mark::new(5, MarkKind::Bearing, 1.0, 2.0, 3.0) };
        assert_eq!(serde_json::from_str::<Mark>(&serde_json::to_string(&m).unwrap()).unwrap(), m);
        // the reading error and the distance may be left out
        let b: Bearing = serde_json::from_str(r#"{"deg":245.0}"#).unwrap();
        assert_eq!(b, Bearing::new(245.0));
    }

    #[test]
    fn callsigns_normalize_and_old_saves_open() {
        for (a, b) in [("SQ2", "2"), ("s2", "2"), ("Squad 2", "2"), ("2", "2"), ("Me", "me"), ("TANK", "tank"), ("Helo", "heli"), ("Heli", "heli")] {
            assert_eq!(normalize_callsign(a).as_deref(), Some(b), "{a}");
        }
        assert_eq!(normalize_callsign(" - "), None);
        assert!(CALLSIGN_PRESETS.len() <= 9);
        let old: Mark = serde_json::from_str(r#"{"id":4,"kind":"friendly","x":1.0,"y":2.0,"t":3.0}"#).unwrap();
        assert_eq!(old.callsign, None);
        assert!(!serde_json::to_string(&old).unwrap().contains("callsign"));
        let mut m = Mark::new(5, MarkKind::Friendly, 1.0, 2.0, 3.0);
        m.callsign = Some("Tank".into());
        assert_eq!(serde_json::from_str::<Mark>(&serde_json::to_string(&m).unwrap()).unwrap(), m);
        assert!(m.answers_to("tank") && !m.answers_to("heli"));
        let mut l = Mark::new(6, MarkKind::Friendly, 0.0, 0.0, 0.0);
        l.label = "SQ3".into();
        assert!(l.answers_to("s3") && l.answers_to("3"));
    }

    #[test]
    fn impact_thump_fields_round_trip_and_old_marks_open() {
        let old: Mark = serde_json::from_str(r#"{"id":4,"kind":"impact","x":10.0,"y":20.0,"t":30.0}"#).unwrap();
        assert_eq!((old.origin_weapon, old.thump_bearing, old.thump_gap), (None, None, None));
        let json = serde_json::to_string(&old).unwrap();
        assert!(!json.contains("thump") && !json.contains("origin_weapon"));
        let m = Mark { origin_weapon: Some(DeployableKind::RocketPod), thump_bearing: Some(212.0), thump_gap: Some(3.5), ..old };
        assert_eq!(serde_json::from_str::<Mark>(&serde_json::to_string(&m).unwrap()).unwrap(), m);
    }

    #[test]
    fn fob_and_hab_marks_take_no_heading() {
        for kind in [MarkKind::Fob, MarkKind::Hab, MarkKind::Rally, MarkKind::Friendly, MarkKind::Cleared] {
            assert!(!kind.takes_heading(), "{kind:?} must not take a heading");
        }
        for kind in [MarkKind::Seen, MarkKind::Sound, MarkKind::Vehicle] {
            assert!(kind.takes_heading(), "{kind:?} should take a heading");
        }
    }

    #[test]
    fn our_moving_units_take_heading_and_stationary_ones_do_not() {
        let friendly = |fk: FriendlyKind| Mark { friendly: Some(fk), ..Mark::new(1, MarkKind::Friendly, 0.0, 0.0, 0.0) };
        for fk in [FriendlyKind::Squad, FriendlyKind::Fireteam, FriendlyKind::Player, FriendlyKind::Vehicle] {
            assert!(friendly(fk).takes_heading(), "our {fk:?} moves, so it takes a heading");
        }
        for fk in [FriendlyKind::Fob, FriendlyKind::Hab, FriendlyKind::Rally, FriendlyKind::Deployable] {
            assert!(!friendly(fk).takes_heading(), "our {fk:?} stays put");
        }
        // a new friendly mark defaults to a squad, which moves
        assert!(Mark::new(1, MarkKind::Friendly, 0.0, 0.0, 0.0).takes_heading());
        // enemy moving units take one; enemy spawns, areas and impacts do not
        for kind in [MarkKind::Seen, MarkKind::Sound, MarkKind::Death, MarkKind::Vehicle] {
            assert!(Mark::new(1, kind, 0.0, 0.0, 0.0).takes_heading(), "{kind:?} should take a heading");
        }
        for kind in [MarkKind::Rally, MarkKind::Hab, MarkKind::Fob, MarkKind::Cleared, MarkKind::Impact, MarkKind::Weapon] {
            assert!(!Mark::new(1, kind, 0.0, 0.0, 0.0).takes_heading(), "{kind:?} must not take a heading");
        }
        // only vehicles, ours or theirs, move at vehicle speed
        assert!(friendly(FriendlyKind::Vehicle).is_vehicle());
        assert!(Mark::new(1, MarkKind::Vehicle, 0.0, 0.0, 0.0).is_vehicle());
        assert!(!friendly(FriendlyKind::Squad).is_vehicle());
        assert!(!Mark::new(1, MarkKind::Seen, 0.0, 0.0, 0.0).is_vehicle());
    }

    #[test]
    fn shift_moves_outline_and_keeps_heading_and_speed() {
        let mut squad = Mark { friendly: Some(FriendlyKind::Squad), heading: Some(1.0), speed: Some(3.5), ..Mark::new(1, MarkKind::Friendly, 10.0, 20.0, 0.0) };
        squad.shift((5.0, -2.0));
        assert_eq!((squad.x, squad.y), (15.0, 18.0));
        assert_eq!((squad.heading, squad.speed), (Some(1.0), Some(3.5)));

        let mut area = Mark { poly: vec![(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)], heading: Some(0.5), speed: Some(0.0), ..Mark::new(2, MarkKind::Seen, 1.0, 1.0, 0.0) };
        area.shift((-1.0, 2.0));
        assert_eq!((area.x, area.y), (0.0, 3.0));
        assert_eq!(area.poly, vec![(-1.0, 2.0), (9.0, 2.0), (-1.0, 12.0)]);
        assert_eq!((area.heading, area.speed), (Some(0.5), Some(0.0)));
    }

    #[test]
    fn tickets_and_respawn_follow_losses() {
        let mut st = EditState::default();
        st.losses.push(VehicleLoss { team: 1, vehicle: "M1A2".into(), t: 100.0, tickets: 5.0, respawn_min: 10.0, outcome: None });
        st.losses.push(VehicleLoss { team: 2, vehicle: "T-90A".into(), t: 200.0, tickets: 15.0, respawn_min: 20.0, outcome: None });
        assert_eq!(st.tickets_left(1, 250.0), 245.0);
        assert_eq!(st.tickets_left(2, 250.0), 235.0);
        assert_eq!(EditState::respawn_at(&st.losses[0]), 700.0);
    }

    #[test]
    fn loss_from_roster_takes_tickets_and_respawn() {
        let v: crate::data::Vehicle = serde_json::from_str(
            r#"{"type": "M1A2", "rawType": "BP_M1A2_C", "count": 1, "respawn": 15, "vehType": "MBT", "tickets": 15}"#,
        )
        .unwrap();
        let l = VehicleLoss::from_roster(2, &v, 300.0);
        assert_eq!((l.team, l.vehicle.as_str(), l.tickets, l.respawn_min), (2, "M1A2", 15.0, 15.0));
        let once: crate::data::Vehicle = serde_json::from_str(r#"{"type": "Drone", "rawType": "BP_D", "respawn": 5, "singleUse": true}"#).unwrap();
        let l = VehicleLoss::from_roster(1, &once, 0.0);
        assert_eq!((l.tickets, l.respawn_min), (DEFAULT_LOSS_TICKETS, 0.0));
    }

    #[test]
    fn outcome_loss_follows_its_outcome() {
        let mut st = EditState::default();
        let l = |v: &str, tk: f32| VehicleLoss { team: 2, vehicle: v.into(), t: 60.0, tickets: tk, respawn_min: 10.0, outcome: None };
        st.losses.push(l("BTR-82A", 5.0));
        st.sync_outcome_loss(7, Some(l("T-90A", 15.0)));
        assert_eq!(st.tickets_left(2, 100.0), 80.0);
        // picking another vehicle on the same outcome replaces its loss, never adds a second
        st.sync_outcome_loss(7, Some(l("T-72B3", 10.0)));
        assert_eq!((st.losses.len(), st.tickets_left(2, 100.0)), (2, 85.0));
        assert_eq!(st.losses[1].outcome, Some(7));
        // clearing it leaves losses logged elsewhere alone
        st.sync_outcome_loss(7, None);
        assert_eq!((st.losses.len(), st.losses[0].vehicle.as_str()), (1, "BTR-82A"));
    }

    #[test]
    fn clock_parse_and_format() {
        assert_eq!(parse_clock("12:34"), Some(754.0));
        assert_eq!(parse_clock("1:02:03"), Some(3723.0));
        assert_eq!(parse_clock("90"), Some(90.0));
        assert_eq!(parse_clock("a:b"), None);
        assert_eq!(fmt_clock(754.0), "12:34");
        assert_eq!(fmt_clock(3723.0), "1:02:03");
        let mut c = Clock::default();
        c.sync(1_000, 60.0);
        assert!((c.now(31_000) - 90.0).abs() < 1e-3);
        c.stop(31_000);
        assert!((c.now(99_000) - 90.0).abs() < 1e-3);
    }

    #[test]
    fn flags_at_uses_latest_event() {
        let mut s = EditState::default();
        s.flag_events.push(FlagEvent { t: 10.0, key: "a/x".into(), state: FlagState::Active });
        s.flag_events.push(FlagEvent { t: 50.0, key: "a/x".into(), state: FlagState::Theirs });
        assert_eq!(s.flags_at(5.0).get("a/x"), None);
        assert_eq!(s.flags_at(20.0).get("a/x"), Some(&FlagState::Active));
        assert_eq!(s.flags_at(60.0).get("a/x"), Some(&FlagState::Theirs));
    }

    #[test]
    fn dirty_from_finds_earliest_change() {
        let mut a = EditState::default();
        a.marks.push(Mark::new(1, MarkKind::Seen, 0.0, 0.0, 100.0));
        a.marks.push(Mark::new(2, MarkKind::Seen, 0.0, 0.0, 200.0));
        let mut b = a.clone();
        assert_eq!(a.dirty_from(&b), None);
        b.marks[1].x = 5.0;
        assert_eq!(a.dirty_from(&b), Some(200.0));
        b.marks.push(Mark::new(3, MarkKind::Sound, 0.0, 0.0, 150.0));
        assert_eq!(a.dirty_from(&b), Some(150.0));
        b.flag_events.push(FlagEvent { t: 30.0, key: "k".into(), state: FlagState::Ours });
        assert_eq!(a.dirty_from(&b), Some(30.0));
    }

    #[test]
    fn undo_redo_round_trip() {
        let mut h = History::default();
        let s0 = EditState::default();
        let mut s1 = s0.clone();
        s1.marks.push(Mark::new(1, MarkKind::Seen, 1.0, 2.0, 3.0));
        h.record(s0.clone());
        let back = h.undo(&s1).unwrap();
        assert_eq!(back, s0);
        let fwd = h.redo(&back).unwrap();
        assert_eq!(fwd, s1);
    }

    #[test]
    fn displace_all_kinds_serde_undo() {
        for kind in MarkKind::ALL {
            let mut m = Mark::new(1, kind, 10.0, 20.0, 5.0);
            assert_eq!(m.displacement(), None);
            m.displace((3.0, -4.0), 60.0);
            assert_eq!(m.displacement(), Some(((10.0, 20.0), (13.0, 16.0))), "{kind:?}");
            assert_eq!(m.moved_at, Some(60.0));
            let back: Mark = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
            assert_eq!(back, m);
        }
        let old: Mark = serde_json::from_str(r#"{"id":1,"kind":"seen","x":1.0,"y":2.0,"t":3.0}"#).unwrap();
        assert_eq!((old.moved_from, old.moved_at), (None, None));
        assert!(!serde_json::to_string(&old).unwrap().contains("moved"));
        let mut h = History::default();
        let mut s0 = EditState::default();
        s0.marks.push(Mark::new(1, MarkKind::Seen, 0.0, 0.0, 0.0));
        let mut s1 = s0.clone();
        s1.marks[0].displace((5.0, 0.0), 1.0);
        h.record(s0.clone());
        let back = h.undo(&s1).unwrap();
        assert_eq!(back.marks[0].displacement(), None);
        assert_eq!(h.redo(&back).unwrap().marks[0].displacement(), Some(((0.0, 0.0), (5.0, 0.0))));
    }

    #[test]
    fn session_json_round_trip() {
        let mut s = Session::new("x".into(), "L", "V", 1, [Some("u1".into()), None], 5);
        let id = s.alloc_id();
        s.state.marks.push(Mark::new(id, MarkKind::Friendly, 1.0, 2.0, 3.0));
        s.state.outcomes.push(Outcome {
            id: 9,
            t: 3.0,
            kind: OutcomeKind::SquadLost { side: Side::Mine, label: "SQ1".into() },
            logged_at: 7,
            snapshot: s.state.snapshot_at(3.0),
            at: Some((1.0, 2.0)),
            units: vec![id],
        });
        let j = serde_json::to_string(&s).unwrap();
        let back: Session = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn an_excluded_match_is_never_real() {
        let played = |origin: Origin, started: bool| {
            let mut s = Session::new("x".into(), "L", "V", 1, [None, None], 5);
            s.origin = origin;
            if started {
                s.clock.sync(10, 0.0);
            }
            s
        };
        // every kind of session that would otherwise count
        for mut s in [played(Origin::Match, false), played(Origin::Planning, true)] {
            assert!(s.is_real());
            s.excluded = true;
            assert!(!s.is_real());
        }
        let mut s = played(Origin::Scenario, true);
        s.excluded = true;
        assert!(!s.is_real());
    }

    #[test]
    fn excluded_round_trips_and_old_sessions_are_not_excluded() {
        let mut s = Session::new("x".into(), "L", "V", 1, [None, None], 5);
        let j = serde_json::to_string(&s).unwrap();
        assert!(!j.contains("excluded"), "an unset flag is not written: {j}");
        assert!(!serde_json::from_str::<Session>(&j).unwrap().excluded);
        s.excluded = true;
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"excluded\":true"), "{j}");
        let back: Session = serde_json::from_str(&j).unwrap();
        assert!(back.excluded && !back.is_real());
        assert_eq!(back, s);
        // a save from before the flag existed
        let old = r#"{"id":"old","layer":"L","variant":"V","my_team":2,"team1":{"unit":null},"team2":{"unit":null},
            "marks":[],"flag_events":[],"outcomes":[],"created":1,"updated":2}"#;
        let back: Session = serde_json::from_str(old).unwrap();
        assert!(!back.excluded && back.is_real());
    }
}

#[cfg(test)]
mod removed_tests {
    use super::*;

    fn friendly(kind: FriendlyKind, end: Option<f32>, removed: bool) -> Mark {
        let mut m = Mark::new(1, MarkKind::Friendly, 0.0, 0.0, 0.0);
        m.friendly = Some(kind);
        m.end = end;
        m.removed = removed;
        m
    }

    #[test]
    fn destroyed_vs_removed_friendly_fob_hab() {
        assert_eq!(friendly(FriendlyKind::Fob, Some(50.0), false).friendly_destroyed_at(), Some(50.0));
        assert_eq!(friendly(FriendlyKind::Hab, Some(50.0), false).friendly_destroyed_at(), Some(50.0));
        assert_eq!(friendly(FriendlyKind::Fob, Some(50.0), true).friendly_destroyed_at(), None);
        assert_eq!(friendly(FriendlyKind::Hab, None, false).friendly_destroyed_at(), None);
        // other friendly marks ending is not an enemy presence
        assert_eq!(friendly(FriendlyKind::Squad, Some(50.0), false).friendly_destroyed_at(), None);
    }

    #[test]
    fn removed_defaults_false_and_round_trips() {
        let m = Mark::new(1, MarkKind::Friendly, 0.0, 0.0, 0.0);
        assert!(!m.removed);
        let json = serde_json::to_string(&m).unwrap();
        assert!(!json.contains("removed"), "unset flag is not written: {json}");
        let back: Mark = serde_json::from_str(&json).unwrap();
        assert!(!back.removed);
        let r = Mark { removed: true, end: Some(9.0), ..m };
        let back: Mark = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert!(back.removed);
    }

    #[test]
    fn deployables_round_trip_and_old_sessions_load() {
        for d in DeployableKind::ALL {
            let ours = Mark { friendly: Some(FriendlyKind::Deployable), deployable: Some(d), ..Mark::new(1, MarkKind::Friendly, 1.0, 2.0, 3.0) };
            let theirs = Mark { deployable: Some(d), ..Mark::new(2, MarkKind::Weapon, 4.0, 5.0, 6.0) };
            for m in [ours, theirs] {
                let back: Mark = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
                assert_eq!(back, m);
                assert_eq!(back.deployable, Some(d));
            }
        }
        // a mark saved before deployables existed has none
        let old = r#"{"id": 7, "kind": "weapon", "x": 1.0, "y": 2.0, "t": 3.0}"#;
        let m: Mark = serde_json::from_str(old).unwrap();
        assert_eq!(m.deployable, None);
        // an unset deployable is not written
        assert!(!serde_json::to_string(&m).unwrap().contains("deployable"));
        // labels and short codes are distinct
        let labels: std::collections::HashSet<_> = DeployableKind::ALL.iter().map(|d| d.label()).collect();
        let shorts: std::collections::HashSet<_> = DeployableKind::ALL.iter().map(|d| d.short()).collect();
        assert_eq!(labels.len(), DeployableKind::ALL.len());
        assert_eq!(shorts.len(), DeployableKind::ALL.len());
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    fn at(id: MarkId, t: f32) -> Mark {
        Mark::new(id, MarkKind::Friendly, id as f32, 0.0, t)
    }

    #[test]
    fn prev_defaults_none_round_trips_and_old_json_loads() {
        let m = at(1, 10.0);
        assert_eq!(m.prev, None);
        let json = serde_json::to_string(&m).unwrap();
        assert!(!json.contains("prev"), "unset link is not written: {json}");
        let back: Mark = serde_json::from_str(&json).unwrap();
        assert_eq!(back.prev, None);
        let linked = Mark { prev: Some(7), ..m };
        let back: Mark = serde_json::from_str(&serde_json::to_string(&linked).unwrap()).unwrap();
        assert_eq!(back.prev, Some(7));
        // JSON saved before the field existed still loads
        let old = r#"{"id": 3, "kind": "friendly", "x": 1.0, "y": 2.0, "t": 3.0}"#;
        let m: Mark = serde_json::from_str(old).unwrap();
        assert_eq!(m.prev, None);
    }

    #[test]
    fn linking_sets_prev_ends_older_shares_group() {
        let mut st = EditState { marks: vec![at(1, 10.0), at(2, 50.0)], ..Default::default() };
        assert!(st.link_mark_chain(1, 2));
        let (a, b) = (&st.marks[0], &st.marks[1]);
        assert_eq!(b.prev, Some(1));
        assert_eq!(a.prev, None);
        assert_eq!(a.end, Some(50.0));
        assert!(a.group.is_some());
        assert_eq!(a.group, b.group);
        assert!(!a.removed);
    }

    #[test]
    fn linking_keeps_an_existing_end_and_group() {
        let mut older = at(1, 10.0);
        older.end = Some(30.0);
        older.group = Some(4);
        let mut st = EditState { marks: vec![older, at(2, 50.0)], ..Default::default() };
        assert!(st.link_mark_chain(1, 2));
        assert_eq!(st.marks[0].end, Some(30.0));
        assert_eq!(st.marks[0].group, Some(4));
        assert_eq!(st.marks[1].group, Some(4));
    }

    #[test]
    fn a_contact_links_to_a_later_one_of_its_sort() {
        let of = |id, kind, t| Mark { kind, ..at(id, t) };
        let mut st = EditState {
            marks: vec![of(1, MarkKind::Seen, 10.0), of(2, MarkKind::Sound, 50.0), of(3, MarkKind::Vehicle, 60.0), of(4, MarkKind::Hab, 60.0), of(5, MarkKind::Seen, 70.0)],
            ..Default::default()
        };
        let before = st.clone();
        for (a, b, why) in [(2, 1, "back in time"), (1, 1, "itself"), (1, 3, "men into a vehicle"), (1, 4, "a HAB"), (1, 9, "unknown")] {
            assert!(!st.link_moved(a, b), "{why}");
        }
        assert_eq!(st, before);
        assert!(st.link_moved(1, 2));
        assert_eq!((st.marks[1].prev, st.marks[0].end), (Some(1), None));
        // linked again elsewhere: the first link goes
        assert!(st.link_moved(1, 5));
        assert_eq!((st.marks[1].prev, st.marks[4].prev), (None, Some(1)));
    }

    #[test]
    fn self_and_unknown_links_are_ignored() {
        let mut st = EditState { marks: vec![at(1, 10.0), at(2, 50.0)], ..Default::default() };
        let before = st.clone();
        assert!(!st.link_mark_chain(1, 1));
        assert!(!st.link_mark_chain(1, 99));
        assert!(!st.link_mark_chain(99, 2));
        assert_eq!(st, before);
    }
}
