//! Live mode (spec §6): the Squad-style map with marks, flags and the enemy heatmap, the timeline
//! with smooth scrubbing into the past and the forecast, the panels, and the outcome log.

use crate::assets::MatchData;
use crate::keys::{Action, Keymap};
use crate::mapview::{self, MapView};
use crate::marquee;
use crate::picker::unit_label;
use crate::radial::{self, Menu, Node, Outcome as ROut, Ring};
use crate::store::{wall_ms, HeatMode, Lens, Settings};
use crate::style;
use egui::{Align2, Color32, Key, PointerButton, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Vec2};
use squadprob_core::data::{Units, Vehicle};
use squadprob_core::field::{sight_range, ModelInput};
use squadprob_core::flags::slot_view;
use squadprob_core::frames::{blend_into, FrameCache, STEP};
use squadprob_core::rules::{Config, Rules};
use squadprob_core::session::*;
use squadprob_core::sight::Sight;
use std::collections::HashMap;
use std::sync::Arc;

#[path = "live3d.rs"]
mod live3d;
#[path = "exposure.rs"]
mod exposure;
#[path = "plan_ui.rs"]
mod plan_ui;
#[path = "route.rs"]
mod route;
#[path = "bearings.rs"]
mod bearings;
#[path = "cones3d.rs"]
mod cones3d;
#[path = "hunt.rs"]
mod hunt;
#[path = "fobspots.rs"]
mod fobspots;
#[path = "supplyroads.rs"]
mod supplyroads;
#[path = "ambushspots.rs"]
mod ambushspots;
#[path = "fobsupply.rs"]
mod fobsupply;
#[path = "coordtip.rs"]
mod coordtip;
#[path = "flagframe.rs"]
mod flagframe;
#[path = "layout.rs"]
mod layout;
#[path = "lenses.rs"]
mod lenses;
#[path = "topomap.rs"]
pub(crate) mod topomap;
#[path = "vehicleboard.rs"]
mod vehicleboard;
#[path = "exp_ui.rs"]
mod exp_ui;
#[path = "mortar_overlay.rs"]
mod mortar_overlay;
#[path = "view_menu.rs"]
mod view_menu;
#[path = "model_lens.rs"]
mod model_lens;
#[cfg(test)]
#[path = "testlive.rs"]
mod testlive;

/// Generic Squad roles for the optional kit field (faction-specific kit lists aren't in the data yet).
const KITS: [&str; 16] = [
    "Squad Leader",
    "Rifleman",
    "Medic",
    "Automatic Rifleman",
    "Machine Gunner",
    "Grenadier",
    "Light Anti-Tank",
    "Heavy Anti-Tank",
    "Marksman",
    "Sniper",
    "Combat Engineer",
    "Crewman",
    "Pilot",
    "Scout",
    "Raider",
    "Ambusher",
];

/// A button with several options opens one of these lists (#107) instead of cycling.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Picker {
    MapStyle = 0,
    Heat = 1,
    RallyHab = 2,
    Friendly = 3,
    Exposure = 4,
    Fobs = 5,
    Route = 6,
    /// The enemy FOB menu (F): the FOB itself plus the enemy's deployables (#275, #320).
    Fob = 7,
    /// The Tactical Lens switcher in the top bar (#447).
    Lens = 8,
    /// The drawer list in the top bar (#447).
    Panels = 9,
}

/// What a row of the F or Friendly list does. The deployables open in a second list, so that no list is
/// longer than the number keys reach (#363).
#[derive(Debug, Clone, Copy, PartialEq)]
enum PlaceRow {
    Fob,
    Friendly(FriendlyKind),
    /// Opens the list of groups.
    Groups,
    /// Opens the deployables of one group.
    Group(DeployableGroup),
    Deploy(DeployableKind),
}

/// Which page of the F or Friendly list is open.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PlacePage {
    First,
    Groups,
    Group(DeployableGroup),
}

/// The rows of the F list (`ours` false) or the Friendly list.
fn place_rows(ours: bool, page: PlacePage) -> Vec<PlaceRow> {
    let groups = DeployableGroup::ALL.iter().map(|g| PlaceRow::Group(*g));
    match page {
        PlacePage::First if ours => FriendlyKind::ALL
            .iter()
            .filter(|k| **k != FriendlyKind::Deployable)
            .map(|k| PlaceRow::Friendly(*k))
            .chain(std::iter::once(PlaceRow::Groups))
            .collect(),
        PlacePage::First => std::iter::once(PlaceRow::Fob).chain(groups).collect(),
        PlacePage::Groups => groups.collect(),
        PlacePage::Group(g) => g.kinds().map(PlaceRow::Deploy).collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tool {
    Select,
    Place(MarkKind),
    /// Exposure tool (#120): hover previews, click places or removes a reference point.
    Exposure,
    /// Route tool (#121): a click adds a waypoint or removes the one under it.
    Route,
}

#[derive(Debug, Clone)]
enum Drag {
    /// Moving a mark: preview only until release.
    Move { id: MarkId, grab: Vec2, to: (f32, f32) },
    /// Moving one vertex of a cleared polygon.
    Vertex { id: MarkId, idx: usize, to: (f32, f32) },
    /// Moving a unit of the plan on show (#246).
    PlanItem { id: u64, grab: Vec2, to: (f32, f32) },
    /// Moving a waypoint of the route.
    Waypoint { idx: usize, to: (f32, f32) },
    /// Moving a placed exposure point (#199).
    Exposure { idx: usize, to: (f32, f32), elev: f32 },
    /// Dragging the mortar calculator's firing point (`is_from = true`) or target (#396).
    Mortar { is_from: bool },
    /// Placing a mark while dragging out its heading (or a cleared circle's radius). With the select tool,
    /// re-aiming the selected mark.
    Place { kind: MarkKind, from: (f32, f32), to: (f32, f32) },
    /// Moving every mark of the box selection by the same offset (world units).
    MoveSet { anchor: (f32, f32), to: (f32, f32) },
    /// Drawing a marquee box on screen; marks inside it are selected on release (#224).
    Marquee { from: Pos2, to: Pos2 },
    Pan,
    None,
}

/// What a radial menu item does once picked.
#[derive(Debug, Clone)]
enum ROp {
    Flag { slot: usize, point: usize, state: FlagState },
    Place { kind: MarkKind, x: f32, y: f32, count: Option<u32>, heading: Option<f32>, radius: Option<f32>, friendly: Option<FriendlyKind>, veh: Option<(String, String)> },
    Mark { id: MarkId, op: MOp },
    /// Place a FOB deployable of ours or the enemy's (#275).
    Deploy { kind: DeployableKind, ours: bool, x: f32, y: f32 },
    /// Log a lost vehicle (#33), picked from that team's roster.
    Loss(VehicleLoss),
    /// A vehicle mark was destroyed: end it and log the loss from the enemy roster.
    LoseMark(MarkId),
    /// Remove a placed exposure point (#142), or all of them (None).
    Exposure(Option<usize>),
    /// Change the exposure tool's range (#199).
    ExposureRange(f32),
    /// Remove a waypoint of the route (#121), or the whole route (None).
    Route(Option<usize>),
    RouteMode(RouteMode),
    RouteAvoidThreats(bool),
    /// A bearing called from here (#365): the direction comes next.
    BearingFrom(f32, f32),
    /// Open the Explain inspector on a place (#442), with its title if it is a mark or a flag.
    Inspect(f32, f32, Option<String>),
}

/// Rosters this long are split by vehicle class so the ring stays readable.
const LOSS_RING_FLAT_MAX: usize = 9;

/// One vehicle per name, sorted by class then name.
/// A commander asset, in the shape of the game's actions.json: a name, what it is, and its timers.
/// `None` timers mean the figure is not in our data yet; fill them in as they are sourced.
struct CommanderAsset {
    name: &'static str,
    kind: &'static str,
    initial_delay: Option<f32>,
    cooldown: Option<f32>,
}

impl CommanderAsset {
    fn tooltip(&self) -> String {
        let t = |v: Option<f32>| v.map(|s| format!("{s:.0}s")).unwrap_or_else(|| "unknown".into());
        format!("{} · initial delay {} · cooldown {}", self.kind, t(self.initial_delay), t(self.cooldown))
    }
}

/// Add rows here to extend the list; every team shows the same set.
const COMMANDER_ASSETS: &[CommanderAsset] = &[
    CommanderAsset { name: "Recon drone", kind: "Recon", initial_delay: None, cooldown: None },
    CommanderAsset { name: "Supply drop", kind: "Logistics", initial_delay: None, cooldown: None },
    CommanderAsset { name: "Artillery strike", kind: "Fire support", initial_delay: None, cooldown: None },
    CommanderAsset { name: "Air support", kind: "Fire support", initial_delay: None, cooldown: None },
];

fn url_slug(name: &str, sep: char) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with(sep) {
            out.push(sep);
        }
    }
    out.trim_matches(sep).to_string()
}

fn wiki_url(name: &str) -> String {
    format!("https://squad.fandom.com/wiki/{}", url_slug(name, '_'))
}

fn squad_armor_url(name: &str) -> String {
    format!("https://squadarmor.com/?s={}", url_slug(name, '+'))
}

fn roster_list(vehicles: impl IntoIterator<Item = Vehicle>) -> Vec<Vehicle> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<Vehicle> = vehicles.into_iter().filter(|v| seen.insert(v.name.clone())).collect();
    out.sort_by(|a, b| a.veh_type.cmp(&b.veh_type).then_with(|| a.name.cmp(&b.name)));
    out
}

/// All vehicle entries of a unit for the matchup drawer, keeping separate delayed spawns.
fn matchup_roster(vehicles: &[Vehicle]) -> Vec<Vehicle> {
    let mut out = vehicles.to_vec();
    out.sort_by(|a, b| a.veh_type.cmp(&b.veh_type).then_with(|| a.name.cmp(&b.name)).then_with(|| a.delay.total_cmp(&b.delay)));
    out
}

/// One vehicle summary line in the matchup drawer (`respawn` is minutes, 0 = no respawn).
fn matchup_vehicle_line(v: &Vehicle) -> String {
    let tix = v.tickets.map(|t| format!(" · {t:.0} tix")).unwrap_or_default();
    let respawn = if v.respawn > 0.0 { format!("{:.0} min", v.respawn) } else { "no respawn".into() };
    format!("{} {} x{}{} · {respawn}", v.veh_type, v.name, v.count, tix)
}

/// Radial ring of a team's roster; picking a vehicle logs it lost at `t`. Long rosters drill
/// in by class (MBT, IFV, ...) first.
fn loss_ring(title: &str, team: u8, roster: &[Vehicle], t: f32, color: Color32) -> Ring<ROp> {
    let leaf = |v: &Vehicle| {
        let loss = VehicleLoss::from_roster(team, v, t);
        let respawn = if loss.respawn_min > 0.0 { format!("respawn {:.0} min", loss.respawn_min) } else { "no respawn".into() };
        Node::leaf(v.name.clone(), color, ROp::Loss(loss.clone())).titled(format!("{} · −{:.0} tickets · {respawn}", v.name, loss.tickets))
    };
    if roster.len() <= LOSS_RING_FLAT_MAX {
        return Ring::new(title, roster.iter().map(leaf).collect());
    }
    let mut classes: Vec<String> = roster.iter().map(|v| v.veh_type.clone()).collect();
    classes.dedup();
    let items = classes
        .iter()
        .map(|c| {
            let kids: Vec<Node<ROp>> = roster.iter().filter(|v| &v.veh_type == c).map(leaf).collect();
            let label = if c.is_empty() { "Other".to_string() } else { c.clone() };
            if kids.len() == 1 {
                kids.into_iter().next().unwrap()
            } else {
                Node::sub(label.clone(), color, Ring::new(format!("{title}: {label}"), kids))
            }
        })
        .collect();
    Ring::new(title, items)
}

#[derive(Debug, Clone)]
enum MOp {
    Delete,
    /// Destroyed / left now (true) or back (false).
    SetEnd(bool),
    /// A friendly FOB/HAB taken down now: destroyed by the enemy (false) or removed by us (true) (#225).
    EndFriendly { removed: bool },
    Kill(u32),
    UndoKill,
    Count(u32),
    Heading(Option<f32>),
    Hold,
    Solo,
    /// It went somewhere else: the next click says where (#370).
    Moved,
}

/// Marks this close to a logged outcome's place belong to its encounter (m).
const ENCOUNTER_RADIUS: f32 = 300.0;

/// Speed a radial or default-placed contact gets (m/s): infantry on foot, vehicles.
fn default_speed(kind: MarkKind) -> f32 {
    if kind == MarkKind::Vehicle {
        10.0
    } else {
        2.5
    }
}

/// Speed from how far the drag went, in screen points. Feel-based, not map scale:
/// a short drag is a slow walk, a long one a run, levelling off at the top speed.
fn speed_for_drag(vehicle: bool, px: f32) -> f32 {
    let (lo, hi, scale) = if vehicle { (2.0, 25.0, 160.0) } else { (0.5, 6.0, 110.0) };
    lo + (hi - lo) * (1.0 - (-px.max(0.0) / scale).exp())
}

pub enum LiveEvent {
    None,
    BackToPicker,
    Toast(String),
    Export,
    /// Take back the last learned weight update for this layer and globally (#342).
    UndoWeights,
    /// The match is over: leave it and open the Stat Tracker's review with this entry (#421).
    LogToStats(squadprob_core::stats::StatEntry),
}

pub struct Live {
    pub session: Session,
    history: History,
    pub data: MatchData,
    units: Arc<Units>,
    enemy_vehicles: Arc<HashMap<String, Vehicle>>,
    /// Full enemy roster, keeping duplicate rawType slots with different delays.
    enemy_roster: Arc<Vec<Vehicle>>,
    my_vehicles: Vec<Vehicle>,
    pub rules: Rules,
    cfg: Config,
    cache: FrameCache,
    minimap_tex: Option<egui::TextureHandle>,
    /// The (contrast, brightness) the minimap texture is graded with (#276); the original picture stays in the data.
    minimap_grade: (f32, f32),
    /// Mirrors Settings.show_no_deploy for the map draw (#30).
    no_deploy_on: bool,
    /// Mirrors the Settings layer toggles for the map draw (#283): flags, mains, border, lanes.
    layer_on: [bool; 6],
    /// The redrawn map (#174).
    topo: topomap::TopoMap,
    /// Flag state and FOB weights the 2D map reads each frame, kept between frames (#341).
    frame_cache: flagframe::FrameCache,
    heat_tex: Option<egui::TextureHandle>,
    heat_key: (u64, i64, HeatMode, crate::store::HeatPalette, u32, bool),
    heat_peak: f32,
    exp_buf: Vec<f32>,
    veh_buf: Vec<f32>,
    rgba: Vec<u8>,
    /// The heat as one byte per cell and its 256-colour palette, for the 3D shader (#444).
    heat_scalar: Arc<Vec<u8>>,
    heat_lut: Arc<Vec<u8>>,
    /// The ground heights shared with the 2D shader's contour lines, copied once (#444).
    heights_arc: Option<crate::map2d_gpu::Heights>,
    view: MapView,
    tool: Tool,
    friendly_kind: FriendlyKind,
    /// The deployable the next click places, ours or the enemy's (#275).
    deploy_kind: DeployableKind,
    pub selected: Option<MarkId>,
    /// Marks picked by a marquee box (#224). Empty when a single mark (or nothing) is selected.
    selection: Vec<MarkId>,
    drag: Drag,
    poly: Vec<(f32, f32)>,
    radial: Option<Menu<ROp>>,
    view_t: f32,
    follow: bool,
    /// The plan being edited (P forks one; L returns to Live). Live marks are never touched by it.
    plan_view: Option<u64>,
    plan_rev: u64,
    plan_scoring: plan_ui::Scoring,
    plan_scorecards: HashMap<u64, squadprob_core::plan::PlanScorecard>,
    plan_selected_item: Option<u64>,
    plan_placing: Option<squadprob_core::plan::PlanKind>,
    plan_drawing_route: bool,
    playing: bool,
    clock_input: String,
    time_edit: Option<(MarkId, String)>,
    pub dirty_save: Option<std::time::Instant>,
    outcomes_open: bool,
    /// Set by the Outcomes panel's undo button; `ui` turns it into `LiveEvent::UndoWeights`.
    undo_weights: bool,
    /// An outcome waiting for the map click that says where it happened.
    pending_outcome: Option<OutcomeKind>,
    /// The enemy contact waiting for a click that says where it went (#370).
    pending_move: Option<MarkId>,
    bearings: bearings::Bearings,
    mortar_open: bool,
    /// The matchup drawer is open, and the vehicle row picked in it (team, row index).
    matchup_open: bool,
    matchup_sel: Option<(u8, usize)>,
    /// The calculator was open last frame (to arm the first pick on opening, #272).
    mortar_was_open: bool,
    /// The open option list, if any, and where each picker's button was drawn last frame.
    picker: Option<Picker>,
    /// The page of the F or Friendly list on show.
    place_page: PlacePage,
    picker_anchor: [Rect; 10],
    /// The next map click sets the firing point (true) or the target (false).
    mortar_pick: Option<bool>,
    mortar_from: Option<(f32, f32)>,
    /// Ordered fire missions: firing point, target, charge index (0-based), height difference.
    mortar_missions: Vec<((f32, f32), (f32, f32), f32)>,
    mortar_to: Option<(f32, f32)>,
    mortar_dh: f32,
    /// Take the height difference from the heightmap at the two points (SquadCalc's method).
    mortar_auto: bool,
    /// The FOB probability field learned from past matches (#62).
    fobs: fobspots::FobSpots,
    /// The roads logistics trucks use, and where to stop them (#364).
    supply: supplyroads::SupplyRoads,
    ambush: ambushspots::AmbushSpots,
    /// Whether each FOB's trucks are probably getting through (#490).
    fob_supply: fobsupply::FobSupply,
    /// Search areas for the radios of enemy HABs with no FOB mark in range (#157).
    hunts: Vec<squadprob_core::fobhunt::Search>,
    hunt_key: Option<(u64, i64, u64)>,
    show_hunts: bool,
    /// A HAB of ours that can't go down until our FOB is marked.
    own_hab: Option<hunt::OwnHab>,
    /// A message for the next toast.
    notice: Option<String>,
    /// Copy of the mortar overlay toggles: deviation grid, spread, damage outlines (#273).
    mortar_show: (bool, bool, bool),
    /// Copies of Settings.mortar_last3 / mortar_real_range.
    mortar_last3: bool,
    mortar_real_range: bool,
    hover_world: Option<(f32, f32)>,
    hover_elev: f32,
    last_frame: std::time::Instant,
    input_latency: Option<(std::time::Instant, f32)>,
    last_latency_ms: Option<f32>,
    /// Outside data: SquadCalc priors, match history, exposure, linked game server.
    pub intel: crate::feeds::Intel,
    /// The app's wgpu state, for the 3D view (#6). Set by the app each frame.
    pub gpu: Option<eframe::egui_wgpu::RenderState>,
    /// Show the map in 3D.
    show_3d: bool,
    /// The next 3D frame starts top-down and eases to the angled view (#443).
    entering_3d: bool,
    was_3d: bool,
    tilt_snap: bool,
    /// Easing to straight down before the flat 2D map takes over (#443).
    leaving_3d: bool,
    tilt_flat: bool,
    view_applied: bool,
    /// The open drawer's dock side and fold, mirrored from Settings each frame (#447).
    drawer_right: bool,
    drawer_collapsed: bool,
    view3d: Option<crate::view3d::View3d>,
    /// Buildings and trees for the 3D view (#102): loading, or why they are missing.
    /// The scenery and the exposure tool's sight-blocking surface built from it (#120).
    scenery_job: Option<crate::assets::Job<(crate::scenery::Built, squadprob_core::viewshed::Surface)>>,
    scenery_note: Option<String>,
    /// Scenery that arrived before the 3D view was opened.
    scenery_wait: Option<crate::scenery::Built>,
    exposure: exposure::Exposure,
    reach: crate::reach::ReachCache,
    /// The reach overlays and the exposure or route shading as one picture for the 3D ground.
    reach_blend: crate::reach::Blend,
    route: route::RouteTool,
    /// Sightlines over the 3D scene for the enemy model (#95), and the surface they are from.
    sight: Option<Arc<Sight>>,
    sight_rev: u64,
    /// The ground bearing marks point at, kept from one model input to the next (#365).
    shapes: squadprob_core::bearing::ShapeCache,
    /// Moves whenever the enemy model's input does.
    input_rev: u64,
    /// Moves when that input changes in anything but the marks and flags: the rules, the enemy's
    /// numbers, sightlines. Plans have marks of their own, so only this scores them again (#242).
    base_rev: u64,
    cones3d: cones3d::Cones3d,
    /// Vertical exaggeration of the 3D terrain.
    exag3d: f32,
    /// Marker size factor, copied from the settings each frame (#277).
    pub(super) marker_size: f32,
    /// Which view the open radial menu belongs to.
    radial_3d: bool,
    /// Size of the heat image in `rgba` and a counter that moves when it changes.
    heat_dims: (usize, usize),
    heat_rev: u64,
    /// Copy of Settings.mortar_weapon for the 3D damage rings.
    mortar_weapon_name: String,
    /// Where the map was drawn last frame, for the tool column over it.
    map_rect: Rect,
    /// The open panel under the top bar, and the find box (#175).
    tab: Option<layout::Tab>,
    find: Option<layout::Find>,
    /// What the enemy vehicle board has announced (#247).
    veh_watch: vehicleboard::Watch,
    /// State and caches for v6.1 experimental intelligence & C2 HUD features.
    exp: exp_ui::ExpState,
    /// The Technical Explain inspector and the Model Lens (#442).
    lens: model_lens::LensState,
    /// With the Route tool armed, whether a map click adds a waypoint (#422). Esc pauses drawing
    /// while the Route card stays open; a second Esc closes it.
    route_drawing: bool,
    /// Set by a "Log to Stat Tracker" button; `ui` turns it into `LiveEvent::LogToStats` (#421).
    log_to_stats: bool,
}

/// Whether a mark is still on the map at `t` as far as its end goes: an old position of ours goes at
/// once (its track is drawn by the newer one), an ended enemy mark stays, faded, for three minutes.
fn drawn_after_end(m: &Mark, t: f32) -> bool {
    match m.end {
        Some(e) if e <= t => m.kind != MarkKind::Friendly && t - e <= 180.0,
        _ => true,
    }
}

impl Live {
    pub fn new(session: Session, data: MatchData, units: Arc<Units>, rules: Rules, ctx: &egui::Context) -> Live {
        let enemy_unit = session.unit_of(session.enemy_team()).and_then(|u| units.get(u));
        let enemy_vehicles: HashMap<String, Vehicle> =
            enemy_unit.map(|u| u.vehicles.iter().map(|v| (v.raw_type.clone(), v.clone())).collect()).unwrap_or_default();
        let enemy_roster: Vec<Vehicle> = enemy_unit.map(|u| u.vehicles.clone()).unwrap_or_default();
        let my_vehicles = session.unit_of(session.my_team).and_then(|u| units.get(u)).map(|u| u.vehicles.clone()).unwrap_or_default();
        let minimap_tex = data.minimap.clone().map(|img| {
            ctx.load_texture("minimap", img, egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR })
        });
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).saturating_sub(1).clamp(1, 12);
        let now = session.clock.now(wall_ms());
        let mut live = Live {
            history: History::default(),
            enemy_vehicles: Arc::new(enemy_vehicles),
            enemy_roster: Arc::new(enemy_roster),
            my_vehicles,
            units,
            rules,
            cfg: Config::default(),
            cache: FrameCache::new(threads),
            minimap_tex,
            minimap_grade: (1.0, 1.0),
            no_deploy_on: false,
            layer_on: [true; 6],
            topo: Default::default(),
            heat_tex: None,
            heat_key: (u64::MAX, 0, HeatMode::Relative, crate::store::HeatPalette::Classic, 0, false),
            heat_peak: 0.0,
            exp_buf: Vec::new(),
            veh_buf: Vec::new(),
            rgba: Vec::new(),
            heat_scalar: Default::default(),
            heat_lut: Default::default(),
            heights_arc: None,
            view: MapView::new((data.meta.width, data.meta.height)),
            tool: Tool::Select,
            friendly_kind: FriendlyKind::Squad,
            deploy_kind: DeployableKind::Hmg,
            selected: None,
            selection: Vec::new(),
            drag: Drag::None,
            poly: Vec::new(),
            radial: None,
            view_t: now,
            follow: true,
            plan_view: None,
            plan_rev: 0,
            plan_scoring: Default::default(),
            plan_scorecards: HashMap::new(),
            plan_selected_item: None,
            plan_placing: None,
            plan_drawing_route: false,
            playing: false,
            clock_input: String::new(),
            time_edit: None,
            dirty_save: None,
            outcomes_open: false,
            undo_weights: false,
            pending_outcome: None,
            bearings: Default::default(),
            pending_move: None,
            mortar_open: false,
            matchup_open: false,
            matchup_sel: None,
            mortar_was_open: false,
            picker: None,
            place_page: PlacePage::First,
            picker_anchor: [Rect::NOTHING; 10],
            mortar_pick: None,
            mortar_missions: Vec::new(),
            mortar_from: None,
            mortar_to: None,
            mortar_dh: 0.0,
            mortar_auto: true,
            fobs: fobspots::FobSpots::default(),
            supply: Default::default(),
            ambush: Default::default(),
            fob_supply: Default::default(),
            hunts: Vec::new(),
            hunt_key: None,
            show_hunts: true,
            own_hab: None,
            notice: None,
            map_rect: Rect::NOTHING,
            tab: Some(layout::Tab::Contacts),
            find: None,
            veh_watch: Default::default(),
            exp: Default::default(),
            lens: Default::default(),
            route_drawing: false,
            log_to_stats: false,
            mortar_show: (true, true, true),
            mortar_last3: false,
            mortar_real_range: false,
            hover_world: None,
            hover_elev: 0.0,
            last_frame: std::time::Instant::now(),
            input_latency: None,
            last_latency_ms: None,
            intel: crate::feeds::Intel::default(),
            gpu: None,
            show_3d: false,
            entering_3d: false,
            was_3d: false,
            tilt_snap: false,
            leaving_3d: false,
            tilt_flat: false,
            view_applied: false,
            drawer_right: false,
            drawer_collapsed: false,
            view3d: None,
            scenery_job: None,
            scenery_note: None,
            scenery_wait: None,
            exposure: exposure::Exposure::default(),
            reach: crate::reach::ReachCache::default(),
            reach_blend: Default::default(),
            route: route::RouteTool::default(),
            sight: None,
            shapes: Default::default(),
            sight_rev: 0,
            input_rev: 0,
            base_rev: 0,
            cones3d: Default::default(),
            exag3d: 1.0,
            marker_size: 1.0,
            radial_3d: false,
            heat_dims: (0, 0),
            heat_rev: 0,
            frame_cache: Default::default(),
            mortar_weapon_name: "Mortar".into(),
            session,
            data,
        };
        live.push_input(None);
        live
    }

    pub fn now(&self) -> f32 {
        self.session.clock.now(wall_ms())
    }

    /// Switch the map view. Into 3D it opens straight down over what the flat map showed and
    /// tilts up; out of 3D it tilts to straight down first, then hands over to the flat map.
    pub(super) fn set_view_3d(&mut self, on: bool) {
        if self.gpu.is_none() {
            return;
        }
        if on {
            self.leaving_3d = false;
            self.show_3d = true;
        } else if self.show_3d {
            self.leaving_3d = true;
            self.tilt_flat = true;
        }
    }

    pub fn is_3d(&self) -> bool {
        self.show_3d
    }

    pub(super) fn open_plan(&mut self, plan_id: u64) {
        self.plan_view = Some(plan_id);
        self.plan_rev += 1;
        self.tab = Some(layout::Tab::Plan);
        self.follow = false;
        self.tool = Tool::Select;
    }

    /// Fork the live state at the current match time and open the new plan (the P key, and the
    /// Planning Tool's start). Returns the plan's name and the match time it was forked at.
    pub fn fork_plan_now(&mut self) -> (String, f32) {
        let t = self.now();
        let name = format!("Plan {}", self.session.plans.list.len() + 1);
        let id = self.session.fork_plan(t, &name);
        self.open_plan(id);
        self.after_change(None);
        (name, t)
    }

    /// The outcomes so far have gone into the rule weights (#360).
    pub fn note_learned(&mut self) {
        squadprob_core::refine::mark_learned(&mut self.session);
        self.after_change(None);
    }

    pub fn model_input(&self) -> ModelInput {
        ModelInput {
            grid: self.data.grid.clone(),
            layer: self.data.layer.clone(),
            my_team: self.session.my_team,
            state: Arc::new(self.session.state.clone()),
            rules: self.rules,
            cfg: self.cfg,
            enemy_vehicles: self.enemy_vehicles.clone(),
            enemy_roster: self.enemy_roster.clone(),
            sight: self.sight.clone(),
            shapes: self.shapes.clone(),
        }
    }

    fn push_input(&mut self, dirty_from: Option<f32>) {
        self.input_rev += 1;
        if dirty_from.is_none() {
            self.base_rev += 1;
        }
        self.cache.set_input(Arc::new(self.model_input()), dirty_from);
    }

    pub fn set_rules(&mut self, r: Rules) {
        if r != self.rules {
            self.rules = r;
            self.push_input(None);
        }
    }

    /// Apply an undoable edit; invalidates only the frames it touches.
    fn edit(&mut self, f: impl FnOnce(&mut EditState, &mut u64)) {
        let before = self.session.state.clone();
        let mut next = self.session.next_id.max(1);
        f(&mut self.session.state, &mut next);
        squadprob_core::fobhunt::relink(&mut self.session.state.marks);
        self.session.next_id = next;
        if self.session.state == before {
            return;
        }
        let dirty = before.dirty_from(&self.session.state);
        self.history.record(before);
        self.after_change(dirty);
    }

    fn after_change(&mut self, dirty: Option<f32>) {
        self.session.revision += 1;
        self.session.updated = wall_ms();
        if let Some(t) = dirty {
            self.push_input(Some(t));
            self.input_latency = Some((std::time::Instant::now(), t.max(self.view_t)));
        }
        self.dirty_save = Some(std::time::Instant::now());
    }

    /// Refit SquadCalc's logged emplacement spots to the match as it stands at the viewed time (#147).
    fn update_emplacements(&mut self) {
        let t = self.view_t;
        let key = (self.session.revision, (t / 5.0).floor() as i64);
        if !self.intel.emplacements_due(key) {
            return;
        }
        let flags = self.flags_at(t);
        let past_spawns = self.intel.past_spawns_m(self.data.meta.width, self.data.meta.height);
        let fob_spots = self.enemy_fob_spots(t);
        let inp = hunt::emplacement_inputs(&self.data, &self.session, &flags, &self.hunts, &fob_spots, &past_spawns, t);
        self.intel.update_emplacements(key, &inp);
    }

    fn undo(&mut self) {
        if let Some(prev) = self.history.undo(&self.session.state) {
            let dirty = self.session.state.dirty_from(&prev);
            self.session.state = prev;
            self.after_change(dirty);
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.history.redo(&self.session.state) {
            let dirty = self.session.state.dirty_from(&next);
            self.session.state = next;
            self.after_change(dirty);
        }
    }

    /// Match time new marks are stamped with: now, or the scrub cursor when you've scrubbed away.
    fn stamp_t(&self) -> f32 {
        let now = self.now();
        if self.follow || self.view_t > now {
            now
        } else {
            self.view_t
        }
    }

    /// End of the recorded part of the timeline (the forecast follows it).
    fn timeline_end(&self) -> f32 {
        self.now().max(60.0)
    }

    /// Where the timeline ends: the forecast past now, but never past Squad's match limit (#108).
    fn timeline_span(&self, future_span: f32) -> f32 {
        (self.timeline_end() + future_span).min(MATCH_LIMIT_S.max(self.timeline_end()))
    }

    fn place(&mut self, kind: MarkKind, x: f32, y: f32, heading: Option<(f32, f32)>, radius: Option<f32>) -> MarkId {
        self.place_spec(kind, x, y, None, heading.map(|h| h.0), heading.map(|h| h.1), radius, None, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn place_spec(
        &mut self,
        kind: MarkKind,
        x: f32,
        y: f32,
        count: Option<u32>,
        heading: Option<f32>,
        speed: Option<f32>,
        radius: Option<f32>,
        friendly: Option<FriendlyKind>,
        veh: Option<(String, String)>,
    ) -> MarkId {
        self.place_with(kind, x, y, count, heading, speed, radius, friendly, veh, |_| {})
    }

    /// `place_spec`, then `extra` adjusts the new mark inside the same edit, so it is one undo step (#450).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_with(
        &mut self,
        kind: MarkKind,
        x: f32,
        y: f32,
        count: Option<u32>,
        heading: Option<f32>,
        speed: Option<f32>,
        radius: Option<f32>,
        friendly: Option<FriendlyKind>,
        veh: Option<(String, String)>,
        extra: impl FnOnce(&mut Mark),
    ) -> MarkId {
        let t = self.stamp_t();
        let fk = friendly.unwrap_or(self.friendly_kind);
        if kind == MarkKind::Friendly && fk == FriendlyKind::Hab && !self.own_hab_ok(x, y) {
            // our HAB needs our FOB: offer to mark it instead (#157)
            self.own_hab = Some(hunt::OwnHab { x, y, picking: false });
            return 0;
        }
        let n_friendly = self.session.state.marks.iter().filter(|m| m.kind == MarkKind::Friendly).count();
        let deploy = self.deploy_kind;
        let mut new_id = 0;
        self.edit(|st, next| {
            let id = *next;
            *next += 1;
            new_id = id;
            let mut m = Mark::new(id, kind, x, y, t);
            // only moving contacts and our moving units take a heading; a FOB or HAB never does (#227)
            if let Some(hd) = heading.filter(|_| heading_kind(kind, Some(fk))) {
                m.heading = Some(hd);
                m.speed = speed;
            }
            if let Some(r) = radius {
                m.r = Some(r);
            }
            if kind == MarkKind::Weapon || (kind == MarkKind::Friendly && fk == FriendlyKind::Deployable) {
                m.deployable = Some(deploy);
            }
            if kind == MarkKind::Friendly {
                m.friendly = Some(fk);
                m.label = match fk {
                    FriendlyKind::Squad => format!("SQ{}", n_friendly + 1),
                    _ => String::new(),
                };
                if fk == FriendlyKind::Squad {
                    m.count = 6;
                }
            }
            if let Some(c) = count {
                m.count = c;
            }
            if let Some((raw, class)) = veh {
                m.vehicle = Some(raw);
                m.vclass = Some(class);
            }
            extra(&mut m);
            st.marks.push(m);
        });
        self.selected = Some(new_id);
        new_id
    }

    /// The armed tool's icon: a deployable's own when one is armed, else the mark's.
    fn draw_armed(&self, painter: &egui::Painter, p: Pos2, kind: MarkKind, s: f32, fade: f32) {
        if kind == MarkKind::Weapon || (kind == MarkKind::Friendly && self.friendly_kind == FriendlyKind::Deployable) {
            style::draw_deployable(painter, p, self.deploy_kind, kind == MarkKind::Friendly, s, fade, false);
        } else {
            style::draw_mark(painter, p, kind, Some(self.friendly_kind), s, fade, false);
        }
    }

    /// Place a FOB deployable of ours or the enemy's (#275).
    fn place_deployable(&mut self, d: DeployableKind, ours: bool, x: f32, y: f32) -> MarkId {
        self.deploy_kind = d;
        let (kind, friendly) = if ours { (MarkKind::Friendly, Some(FriendlyKind::Deployable)) } else { (MarkKind::Weapon, None) };
        self.place_spec(kind, x, y, None, None, None, None, friendly, None)
    }

    /// Arm the deployable tool: ours is a Friendly mark, the enemy's a Weapon mark.
    fn arm_deployable(&mut self, d: DeployableKind, ours: bool) {
        self.deploy_kind = d;
        if ours {
            self.friendly_kind = FriendlyKind::Deployable;
        }
        self.tool = Tool::Place(if ours { MarkKind::Friendly } else { MarkKind::Weapon });
        self.poly.clear();
    }

    fn finish_poly(&mut self) {
        if self.poly.len() >= 3 {
            let pts = std::mem::take(&mut self.poly);
            let (cx, cy) = pts.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
            let n = pts.len() as f32;
            let id = self.place(MarkKind::Cleared, cx / n, cy / n, None, None);
            self.edit(|st, _| {
                if let Some(m) = st.marks.iter_mut().find(|m| m.id == id) {
                    m.poly = pts;
                }
            });
        }
        self.poly.clear();
    }

    fn arm(&mut self, kind: MarkKind) {
        // pressing Rally/HAB or Friendly again opens its option list instead of cycling (#107)
        let again = match (self.tool, kind) {
            (Tool::Place(MarkKind::Rally | MarkKind::Hab), MarkKind::Rally) => Some(Picker::RallyHab),
            (Tool::Place(MarkKind::Friendly), MarkKind::Friendly) => Some(Picker::Friendly),
            (Tool::Place(MarkKind::Fob | MarkKind::Weapon), MarkKind::Fob) => Some(Picker::Fob),
            _ => None,
        };
        if let Some(p) = again {
            self.toggle_picker(p);
            return;
        }
        self.picker = None;
        if kind == MarkKind::Friendly && self.friendly_kind == FriendlyKind::Deployable {
            self.friendly_kind = FriendlyKind::Squad;
        }
        self.tool = Tool::Place(kind);
        self.poly.clear();
        self.cancel_bearing();
    }

    pub fn handle_actions(&mut self, actions: &[Action], settings: &mut Settings) -> LiveEvent {
        let mut ev = LiveEvent::None;
        for a in actions {
            match a {
                Action::Seen => self.arm(MarkKind::Seen),
                Action::Sound => self.arm(MarkKind::Sound),
                Action::Bearing => self.arm(MarkKind::Bearing),
                Action::Death => self.arm(MarkKind::Death),
                Action::RallyHab => self.arm(MarkKind::Rally),
                Action::Fob => self.arm(MarkKind::Fob),
                Action::Vehicle => self.arm(MarkKind::Vehicle),
                Action::Cleared => self.arm(MarkKind::Cleared),
                Action::Friendly => self.arm(MarkKind::Friendly),
                Action::Select => {
                    if self.exp.pending_strike.is_some() {
                        self.exp.pending_strike = None;
                    } else if self.mortar_pick.is_some() {
                        self.mortar_pick = None;
                    } else if self.picker.is_some() {
                        self.picker = None;
                    } else if self.own_hab.is_some() {
                        self.own_hab = None;
                    } else if self.pending_outcome.is_some() {
                        self.pending_outcome = None;
                    } else if self.pending_move.is_some() {
                        self.pending_move = None;
                    } else if self.cancel_bearing() {
                        // the tool stays armed, for the next call
                    } else if self.radial.is_some() {
                        self.radial = None;
                    } else if !self.poly.is_empty() {
                        self.poly.clear();
                    } else if self.tool == Tool::Route && self.route_drawing {
                        // the first Esc stops the drawing, the Route card stays open (#422)
                        self.route_drawing = false;
                    } else if self.plan_view.is_some() && self.plan_placing.is_some() {
                        self.plan_placing = None;
                    } else if self.plan_view.is_some() && self.plan_drawing_route {
                        self.plan_drawing_route = false;
                    } else if self.tool != Tool::Select {
                        self.tool = Tool::Select;
                    } else if self.lens.open && self.lens.pinned && !self.view3d.as_ref().is_some_and(|v| v.locked) {
                        self.unpin_lens();
                    } else {
                        self.selected = None;
                        self.selection.clear();
                        self.plan_selected_item = None;
                    }
                }
                Action::Plan => {
                    // fork the live state at the current match time; the live marks stay as they are
                    let (name, t) = self.fork_plan_now();
                    ev = LiveEvent::Toast(format!("{name} forked at {}. Live keeps running. L returns to Live.", fmt_clock(t)));
                }
                Action::Live => {
                    self.plan_view = None;
                    self.plan_placing = None;
                    self.plan_drawing_route = false;
                    self.follow = true;
                    self.tool = Tool::Select;
                }
                Action::PlayPause => {
                    if self.follow {
                        self.follow = false;
                        self.playing = false;
                    } else {
                        self.playing = !self.playing;
                    }
                }
                Action::Now => {
                    self.follow = true;
                    self.playing = false;
                }
                Action::Undo => self.undo(),
                Action::Redo => self.redo(),
                Action::Delete => {
                    let mut gone = std::mem::take(&mut self.selection);
                    gone.extend(self.selected.take());
                    if !gone.is_empty() {
                        self.edit(|st, _| st.marks.retain(|m| !gone.contains(&m.id)));
                    }
                }
                Action::HeatMode => {
                    settings.heat_mode = match settings.heat_mode {
                        HeatMode::Relative => HeatMode::Headcount,
                        HeatMode::Headcount => HeatMode::Relative,
                    }
                }
                Action::Grid => settings.show_grid = !settings.show_grid,
                Action::View3d => {
                    if self.gpu.is_some() {
                        self.set_view_3d(!(self.show_3d && !self.leaving_3d));
                    }
                }
                Action::Tilt => {
                    if self.gpu.is_some() {
                        if self.show_3d {
                            self.tilt_snap = true;
                        } else {
                            self.set_view_3d(true);
                        }
                    }
                }
                Action::StepBack => {
                    self.view_t = (self.view_t - STEP).max(0.0);
                    self.follow = false;
                }
                Action::StepForward => {
                    self.view_t += STEP;
                    self.follow = false;
                }
                Action::LogOutcome => self.outcomes_open = true,
                Action::Command => self.toggle_find(),
                Action::Exposure => {
                    self.tool = if self.tool == Tool::Exposure { Tool::Select } else { Tool::Exposure };
                    self.poly.clear();
                }
                Action::Route => {
                    self.tool = if self.tool == Tool::Route { Tool::Select } else { Tool::Route };
                    self.route_drawing = self.tool == Tool::Route;
                    self.poly.clear();
                }
            }
        }
        ev
    }

    /// Count keys 1-9 and +/- act on the selected mark.
    fn count_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.radial.is_some() || self.picker.is_some() {
            return;
        }
        let Some(id) = self.selected else { return };
        let keys = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
        let mut set: Option<u32> = None;
        let mut delta: i32 = 0;
        ctx.input(|i| {
            for (n, k) in keys.iter().enumerate() {
                if i.key_pressed(*k) && !i.modifiers.any() {
                    set = Some(n as u32 + 1);
                }
            }
            if i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) {
                delta += 1;
            }
            if i.key_pressed(Key::Minus) {
                delta -= 1;
            }
        });
        if set.is_some() || delta != 0 {
            self.edit(|st, _| {
                if let Some(m) = st.marks.iter_mut().find(|m| m.id == id) {
                    if let Some(n) = set {
                        m.count = n;
                    }
                    m.count = (m.count as i32 + delta).max(1) as u32;
                }
            });
        }
    }

    // ---------------------------------------------------------------- UI

    pub fn ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings, keymap: &Keymap, sync: &crate::net::SyncStatus, settings_ui: &mut dyn FnMut(&mut egui::Ui)) -> LiveEvent {
        self.no_deploy_on = settings.show_no_deploy;
        self.drawer_right = settings.drawer_right;
        self.drawer_collapsed = settings.drawer_collapsed;
        self.layer_on = [settings.show_flags, settings.show_mains, settings.show_border, settings.show_lanes, settings.show_distances, settings.show_next_chances];
        self.mortar_panel(ui.ctx(), settings);
        self.matchup_drawer(ui.ctx());
        let ctx = ui.ctx().clone();
        let dt = self.last_frame.elapsed().as_secs_f32().min(0.25);
        self.last_frame = std::time::Instant::now();
        // in 3D, plain W/A/S/D/Q/E always move the camera, so hotkeys bound to them wait for 2D
        let mut acts = keymap.pressed(&ctx);
        if self.show_3d {
            acts.retain(|a| !keymap.binds.get(a).is_some_and(|c| !c.ctrl && !c.alt && c.key().is_some_and(|k| crate::view3d::FLY_KEYS.contains(&k))));
        }
        if !self.show_3d {
            if let Some(v) = self.view3d.as_mut() {
                v.set_lock(&ctx, false);
            }
        }
        if !self.view_applied {
            self.view_applied = true;
            if settings.view_3d && self.gpu.is_some() {
                self.show_3d = true;
            }
        }
        if self.show_3d != self.was_3d {
            self.entering_3d = self.show_3d;
            self.was_3d = self.show_3d;
            settings.view_3d = self.show_3d;
        }
        if self.show_3d != self.radial_3d {
            // a ring opened in one view has no place in the other
            self.radial = None;
            self.radial_3d = self.show_3d;
        }
        let mut ev = self.handle_actions(&acts, settings);
        self.count_keys(&ctx);

        let now = self.now();
        if self.follow {
            self.view_t = now;
        } else if self.playing {
            self.view_t += dt;
            if self.view_t >= now && self.view_t - dt < now {
                self.follow = true;
                self.playing = false;
            }
        }
        let end = self.timeline_span(settings.future_span);
        self.view_t = self.view_t.clamp(0.0, end);
        self.cache.set_focus(self.view_t, now, end);
        self.intel.poll_jobs();
        self.update_hunts();
        self.update_bearings();
        self.update_fobs(&ctx);
        self.update_supply(&ctx, settings.supply_roads);
        self.update_ambush(&ctx, settings.show_ambush_spots);
        self.update_fob_supply(&ctx, settings.show_fob_supply);
        self.update_plan_scores(&ctx);
        self.start_scenery(&ctx);
        self.poll_scenery_job();
        self.update_exp_state(&ctx, settings);
        self.update_lens(&ctx, settings);
        self.explain_window(&ctx);
        self.update_topo(&ctx, settings);
        self.watch_vehicles(settings.vehicle_sound);

        egui::Panel::bottom("timeline").exact_size(112.0).show(ui, |ui| {
            self.timeline(ui, settings);
        });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            match self.gpu.clone() {
                Some(rs) if self.show_3d => self.map3d(ui, settings, &rs),
                _ => self.map(ui, settings),
            }
            self.view_switch(ui);
        });
        let e = self.chrome(&ctx, settings, keymap, sync, settings_ui);
        if !matches!(e, LiveEvent::None) {
            ev = e;
        }
        let e = self.map_tools(&ctx, settings, keymap);
        if !matches!(e, LiveEvent::None) {
            ev = e;
        }
        if std::mem::take(&mut self.undo_weights) {
            ev = LiveEvent::UndoWeights;
        }
        if std::mem::take(&mut self.log_to_stats) {
            ev = LiveEvent::LogToStats(self.stat_draft(settings));
        }
        self.picker_ui(&ctx, settings);
        self.own_hab_ui(&ctx);
        self.bearing_box(&ctx);
        if let Some(n) = self.notice.take() {
            if matches!(ev, LiveEvent::None) {
                ev = LiveEvent::Toast(n);
            }
        }

        // keep the clock, playback and incoming frames moving
        if self.session.clock.running() || self.playing {
            ctx.request_repaint();
        } else {
            let (r, w) = self.cache.progress();
            if r < w {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
        }
        ev
    }

    // ---------------------------------------------------------------- panels

    fn marks_section(&mut self, ui: &mut egui::Ui) {
        // recent marks, newest first
        let now = self.view_t;
        let mut list: Vec<(MarkId, MarkKind, Option<FriendlyKind>, f32, u32, String)> = self
            .session
            .state
            .marks
            .iter()
            .map(|m| (m.id, m.kind, m.friendly, m.t, m.count, m.label.clone()))
            .collect();
        list.sort_by(|a, b| b.3.total_cmp(&a.3));
        ui.label(RichText::new(format!("{} mark{}", list.len(), if list.len() == 1 { "" } else { "s" })).size(11.0).color(style::TEXT_DIM));
        if list.is_empty() {
            ui.label(RichText::new("Pick a tool below the map, then click where you saw or heard something. Right-click the map for every action.").size(11.5).color(style::TEXT_DIM));
        }
        for (id, kind, fk, t, count, lbl) in list.into_iter().take(40) {
            let sel = self.selected == Some(id);
            let future = t > now;
            let txt = format!(
                "{}  {}{}{}{}",
                fmt_clock(t),
                if kind == MarkKind::Friendly { fk.unwrap_or_default().label() } else { kind.label() },
                if count > 1 && kind != MarkKind::Cleared { format!(" ×{count}") } else { String::new() },
                if lbl.is_empty() { String::new() } else { format!(" {lbl}") },
                if self.hunt_of(id).is_some() { " · FOB not found" } else { "" }
            );
            let r = ui.selectable_label(sel, RichText::new(txt).size(12.0).color(if future { style::TEXT_DIM } else { style::mark_text(kind) }));
            if r.clicked() {
                self.selected = Some(id);
                if let Some((x, y)) = self.session.mark(id).map(|m| (m.x, m.y)) {
                    self.go_to(x, y);
                }
            }
        }
    }

    fn mark_editor(&mut self, ui: &mut egui::Ui, id: MarkId) {
        let Some(m) = self.session.mark(id).cloned() else { return };
        let mut e = m.clone();
        ui.horizontal(|ui| {
            style::draw_mark_of(ui.painter(), ui.cursor().min + Vec2::new(9.0, 9.0), &m, 7.0, 1.0, false);
            ui.add_space(20.0);
            ui.label(RichText::new(m.kind.label()).strong());
            ui.label(RichText::new(style::grid_ref_sub(m.x, m.y)).monospace().color(style::TEXT_DIM));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Delete").clicked() {
                    e.id = u64::MAX; // sentinel: delete
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label("Time");
            let txt = match &mut self.time_edit {
                Some((tid, s)) if *tid == id => s,
                _ => {
                    self.time_edit = Some((id, fmt_clock(m.t)));
                    &mut self.time_edit.as_mut().unwrap().1
                }
            };
            let r = crate::widgets::field(ui, txt, false, |t| t.desired_width(64.0));
            if r.lost_focus() {
                if let Some(t) = parse_clock(txt) {
                    e.t = t;
                }
                self.time_edit = None;
            }
            if m.kind != MarkKind::Cleared {
                ui.label("Count");
                ui.add(egui::DragValue::new(&mut e.count).range(1..=60));
            }
        });
        // the burn estimate for one of our rallies standing now
        if let Some(r) = (m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Rally)).then(|| self.exp.rally_risks.iter().find(|r| r.rally_id == id)).flatten() {
            let p = r.burn_probability;
            let col = if p >= 0.5 { crate::threat_overlay::HAZARD_CRIMSON } else if p >= 0.15 { crate::threat_overlay::HAZARD_AMBER } else { style::FRIEND_TEXT };
            ui.horizontal(|ui| {
                ui.label(RichText::new(crate::threat_overlay::burn_label(p)).strong().color(col)).on_hover_text("Estimated chance an enemy is within 30 m, which burns a rally");
                ui.label(RichText::new(&r.status_label).size(11.0).color(style::TEXT_DIM));
            });
        }
        match m.kind {
            MarkKind::Friendly => {
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("fk").selected_text(e.friendly.unwrap_or_default().label()).show_ui(ui, |ui| {
                        for k in FriendlyKind::ALL {
                            if k == FriendlyKind::Deployable && e.deployable.is_none() {
                                continue;
                            }
                            ui.selectable_value(&mut e.friendly, Some(k), k.label());
                        }
                    });
                    crate::widgets::field(ui, &mut e.label, false, |t| t.hint_text("Label e.g. SQ2").desired_width(90.0));
                });
                // callsign (#488): a few presets, or type your own
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Callsign").color(style::TEXT_DIM));
                    let mut text = e.callsign.clone().unwrap_or_default();
                    egui::ComboBox::from_id_salt("callsign").selected_text(if text.is_empty() { "None" } else { text.as_str() }).width(70.0).show_ui(ui, |ui| {
                        if ui.selectable_label(text.is_empty(), "None").clicked() {
                            text.clear();
                        }
                        for c in squadprob_core::session::CALLSIGN_PRESETS {
                            if ui.selectable_label(text == c, c).clicked() {
                                text = c.to_string();
                            }
                        }
                    });
                    crate::widgets::field(ui, &mut text, false, |t| t.hint_text("Custom").desired_width(60.0));
                    text = text.chars().take(12).collect();
                    e.callsign = Some(text).filter(|c| !c.trim().is_empty());
                });
                if e.friendly == Some(FriendlyKind::Vehicle) {
                    vehicle_combo(ui, "fveh", &self.my_vehicles, &mut e.vehicle, &mut e.vclass);
                }
            }
            MarkKind::Vehicle => {
                let roster: Vec<Vehicle> = self.enemy_roster.as_ref().clone();
                vehicle_combo(ui, "eveh", &roster, &mut e.vehicle, &mut e.vclass);
            }
            MarkKind::Seen | MarkKind::Sound | MarkKind::Death => {
                egui::ComboBox::from_id_salt("kit").selected_text(e.kit.clone().unwrap_or_else(|| "Kit (optional)".into())).show_ui(ui, |ui| {
                    ui.selectable_value(&mut e.kit, None, "Unknown");
                    for k in KITS {
                        ui.selectable_value(&mut e.kit, Some(k.to_string()), k);
                    }
                });
                if m.kind == MarkKind::Sound {
                    self.exp_sound_acoustics_ui(ui);
                }
            }
            MarkKind::Cleared => {
                if e.poly.len() < 3 {
                    let mut r = e.r.unwrap_or(75.0);
                    if ui.add(egui::Slider::new(&mut r, 20.0..=500.0).text("Radius (m)")).changed() {
                        e.r = Some(r);
                    }
                } else {
                    ui.label(RichText::new(format!("Area with {} points (drag the corners to edit)", e.poly.len())).size(11.0).color(style::TEXT_DIM));
                }
            }
            MarkKind::Hab => self.hunt_ui(ui, &m),
            MarkKind::Impact => self.impact_origin_card(ui, &mut e),
            MarkKind::Bearing => {
                self.bearing_card(ui, &mut e);
                if let Some(b) = e.bearing {
                    let seg = squadprob_core::profile::bearing_segment((e.x, e.y), b.deg, 800.0);
                    let key = bearing_profile_key(e.id, e.x, e.y, b.deg);
                    self.exp_profile_widget(ui, &seg, key);
                }
            }
            _ => {}
        }
        if m.takes_heading() {
            ui.horizontal(|ui| {
                match e.heading {
                    Some(h) => {
                        ui.label(format!("Heading {:.0}°", (h.to_degrees() + 90.0).rem_euclid(360.0)));
                        let mut holding = e.speed == Some(0.0);
                        if ui.checkbox(&mut holding, "Holding").changed() {
                            e.speed = Some(if holding { 0.0 } else { 2.5 });
                        }
                        if ui.small_button("Clear").clicked() {
                            e.heading = None;
                            e.speed = None;
                        }
                    }
                    None => {
                        ui.label(RichText::new("No heading").size(11.5).color(style::TEXT_DIM))
                            .on_hover_text("Drag while placing, or Ctrl+drag the mark, to set its direction and speed.");
                    }
                }
            });
            // only enemy contacts are linked by themselves
            if m.kind.is_contact() {
                ui.checkbox(&mut e.solo, "Separate group (never auto-link)");
            }
        }
        // destroyed / left / kills
        ui.horizontal(|ui| {
            let what = match m.kind {
                MarkKind::Friendly => "Left position",
                MarkKind::Rally => "Burned",
                MarkKind::Vehicle | MarkKind::Hab | MarkKind::Fob => "Destroyed",
                MarkKind::Seen | MarkKind::Sound | MarkKind::Bearing => "Gone",
                _ => "",
            };
            if matches!(m.kind, MarkKind::Friendly) && matches!(m.friendly, Some(FriendlyKind::Fob | FriendlyKind::Hab | FriendlyKind::Deployable)) {
                // standing, destroyed by the enemy, or removed by us (#225)
                let mut state = match (e.end.is_some(), e.removed) {
                    (false, _) => 0,
                    (true, false) => 1,
                    (true, true) => 2,
                };
                let before = state;
                ui.radio_value(&mut state, 0, "Standing");
                ui.radio_value(&mut state, 1, "Destroyed").on_hover_text("The enemy took it down: counts as enemy presence");
                ui.radio_value(&mut state, 2, "Removed").on_hover_text("We dug it down or moved it: not enemy presence");
                if state != before {
                    match state {
                        0 => {
                            e.end = None;
                            e.removed = false;
                        }
                        s => {
                            e.end = Some(e.end.unwrap_or_else(|| self.stamp_t()).max(e.t));
                            e.removed = s == 2;
                        }
                    }
                }
                if let Some(t) = e.end {
                    ui.label(RichText::new(format!("at {}", fmt_clock(t))).color(style::TEXT_DIM));
                }
            } else if !what.is_empty() {
                let mut ended = e.end.is_some();
                if ui.checkbox(&mut ended, what).changed() {
                    e.end = if ended { Some(self.stamp_t().max(e.t)) } else { None };
                }
                if let Some(t) = e.end {
                    ui.label(RichText::new(format!("at {}", fmt_clock(t))).color(style::TEXT_DIM));
                }
            }
            if m.kind == MarkKind::Weapon {
                if let Some(d) = m.deployable {
                    let msg = if squadprob_core::reach::reach_spec(d).is_some() {
                        "Estimate: range not tested in game"
                    } else {
                        "No range data for this type"
                    };
                    ui.label(RichText::new(msg).size(11.0).color(style::TEXT_DIM));
                }
            }
            // only enemy infantry can be killed (#143)
            if matches!(m.kind, MarkKind::Seen | MarkKind::Sound) {
                if ui.small_button("Killed 1").clicked() {
                    e.kills.push(Kill { t: self.stamp_t().max(e.t), n: 1 });
                }
                let k: u32 = e.kills.iter().map(|k| k.n).sum();
                if k > 0 {
                    ui.label(RichText::new(format!("{k} killed")).color(style::TEXT_DIM));
                    if ui.small_button("clear").on_hover_text("Clear kills").clicked() {
                        e.kills.clear();
                    }
                }
            }
        });
        if e.friendly == Some(FriendlyKind::Hab) && m.friendly != e.friendly && !self.own_hab_ok(m.x, m.y) {
            e.friendly = m.friendly;
            self.notice = Some("A HAB needs a FOB of ours within 150 m. Mark the FOB first.".into());
        }
        crate::widgets::field(ui, &mut e.note, false, |t| t.hint_text("Note").desired_width(f32::INFINITY));
        if e.id == u64::MAX {
            self.selected = None;
            self.edit(|st, _| st.marks.retain(|x| x.id != id));
        } else if e != m {
            // text fields commit on every change; coalesce typing into one undo step per field focus
            let typing = e.note != m.note || e.label != m.label || e.callsign != m.callsign;
            if typing {
                if let Some(x) = self.session.mark_mut(id) {
                    *x = e;
                }
                self.after_change(None);
            } else {
                self.edit(|st, _| {
                    if let Some(x) = st.marks.iter_mut().find(|x| x.id == id) {
                        *x = e;
                    }
                });
            }
        }
    }

    /// Flag states at time `t`, the same for every lane's copy of a zone (#155).
    fn flags_at(&self, t: f32) -> std::collections::BTreeMap<String, FlagState> {
        squadprob_core::flags::flags_at(&self.data.layer, &self.session.state, t)
    }

    fn zones(&self, flags: &std::collections::BTreeMap<String, FlagState>) -> Vec<squadprob_core::flags::Zone> {
        squadprob_core::flags::zones(&self.data.layer, flags, self.session.my_team)
    }

    fn flags_section(&mut self, ui: &mut egui::Ui) {
        let layer = self.data.layer.clone();
        let flags = self.flags_at(self.view_t);
        ui.label(RichText::new("Click a flag on the map to pick its state.").size(10.5).color(style::TEXT_DIM));
        // lane weights from the confirmed flags (v1's lane inference)
        let sit = squadprob_core::flags::situation(&layer, &flags, self.session.my_team, 1.0, 0.4);
        if self.layer_on[5] && !sit.lanes.is_empty() {
            ui.label(RichText::new("Lanes this match").size(11.0).strong());
            for (li, w) in &sit.lanes {
                let name = layer.lanes.get(*li).map(|l| l.name.as_str()).unwrap_or("Line");
                ui.label(RichText::new(format!("  {name}  {:.0}%", w * 100.0)).size(11.5));
            }
            if sit.split {
                ui.label(RichText::new("Your picks don't fit one lane. The lane that explains the most picks is used; a tie shares the weight.").size(10.5).color(style::ACCENT));
            }
        }
        // the lane the picks point to: implied flags and the next flag to pick
        let sn = squadprob_core::flags::snap(&layer, &flags, self.session.my_team);
        if !sn.order.is_empty() {
            if let Some(li) = sn.lane {
                let name = layer.lanes.get(li).map(|l| l.name.clone()).unwrap_or_else(|| "Line".into());
                ui.label(RichText::new(format!("Snapped to lane {name}")).size(11.5).color(style::FRIEND_TEXT));
            } else {
                ui.label(RichText::new(format!("{} lanes still possible", sn.lanes)).size(11.5).color(style::TEXT_DIM));
            }
            if let Some(n) = sn.next.filter(|_| self.layer_on[5]) {
                ui.label(RichText::new(format!("Next flag to pick: {}", layer.slots[n].name)).size(11.5));
            }
            // the flags in capture order from our main, numbered as on the map; alternatives for
            // the same step share a number
            ui.label(RichText::new("Capture order from our main").size(11.0).strong());
            for &si in &sn.order {
                let slot = &layer.slots[si];
                let sv = slot_view(slot, &flags);
                let (txt, col) = if let Some(imp) = sn.implied.get(&si).filter(|_| sv.state == FlagState::Neutral) {
                    (format!("implied {}", imp.label()), style::flag_color(*imp))
                } else {
                    (sv.state.label().to_string(), style::flag_color(sv.state))
                };
                let mark = if Some(si) == sn.next { "  <- next" } else { "" };
                let k = sn.numbers[si].unwrap_or(0);
                ui.label(RichText::new(format!("{k:>2}. {}  {}{}", slot.name, txt, mark)).size(11.5).color(col));
            }
        }
        let mut set: Option<(String, FlagState)> = None;
        // each zone once, however many lanes list it, in capture order
        let mut zones = self.zones(&flags);
        zones.sort_by_key(|z| z.number.unwrap_or(usize::MAX));
        for z in &zones {
            let slot = &layer.slots[z.slot];
            let p = &slot.points[z.point];
            let key = point_key(&slot.id, &p.name);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 5.0, if z.open { style::flag_color(z.implied.unwrap_or(z.state)) } else { style::TEXT_DIM });
                let name = RichText::new(&p.name).size(12.0);
                ui.label(if z.open { name } else { name.strikethrough().color(style::TEXT_DIM) });
                if let Some(imp) = z.implied.filter(|_| z.open) {
                    ui.label(RichText::new(format!("implied {}", imp.label())).size(11.0).color(style::flag_color(imp)));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // the id is the zone's first copy, which stays put while its shown copy can change
                    egui::ComboBox::from_id_salt(("flag", z.copies[0])).width(110.0).selected_text(z.state.label()).show_ui(ui, |ui| {
                        for s in FlagState::CYCLE {
                            if ui.selectable_label(z.state == s, s.label()).clicked() {
                                set = Some((key.clone(), s));
                            }
                        }
                    });
                });
            });
        }
        if let Some((k, s)) = set {
            self.set_flag(k, s);
        }
        self.exp_flags_raas_section(ui);
    }

    fn set_flag(&mut self, key: String, state: FlagState) {
        let t = self.stamp_t();
        let copies = squadprob_core::flags::copies_of(&self.data.layer, &key);
        // marking a flag ours also marks the undecided flags before it on its lane as ours (#59)
        let mut extra: Vec<String> = Vec::new();
        if state == FlagState::Ours {
            let slot_id = key.split('/').next().unwrap_or("").to_string();
            let layer = self.data.layer.clone();
            let flags = self.flags_at(self.view_t);
            if layer.slots.iter().any(|s| s.id == slot_id) {
                for q in squadprob_core::flags::chain_before(&layer, &flags, &key, self.session.my_team) {
                    let qs = &layer.slots[q];
                    if squadprob_core::flags::flags_of_slot(&layer, &flags, q).is_some() {
                        continue;
                    }
                    for p in &qs.points {
                        extra.push(point_key(&qs.id, &p.name));
                    }
                }
            }
        }
        self.edit(|st, _| {
            // a second change at the same moment replaces the first, on any lane's copy of the zone
            st.flag_events.retain(|e| !(copies.contains(&e.key) && (e.t - t).abs() < 0.5));
            st.flag_events.push(FlagEvent { t, key, state });
            for k in extra {
                st.flag_events.retain(|e| !(e.key == k && (e.t - t).abs() < 0.5));
                st.flag_events.push(FlagEvent { t, key: k, state: FlagState::Ours });
            }
        });
    }

    fn units_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Your squads, vehicles and spawns. G places one (press G again to switch type).").size(10.5).color(style::TEXT_DIM));
        let t = self.view_t;
        let mine: Vec<Mark> = self.session.state.marks.iter().filter(|m| m.kind == MarkKind::Friendly && m.active_at(t)).cloned().collect();
        if mine.is_empty() {
            ui.label(RichText::new("None placed yet.").color(style::TEXT_DIM));
        }
        for m in mine {
            ui.horizontal(|ui| {
                let sel = self.selected == Some(m.id);
                let name = format!("{} {}", m.friendly.unwrap_or_default().label(), m.label);
                if ui.selectable_label(sel, name).clicked() {
                    self.selected = Some(m.id);
                }
                ui.label(RichText::new(style::grid_ref_sub(m.x, m.y)).monospace().size(11.0).color(style::TEXT_DIM));
                ui.label(RichText::new(format!("since {}", fmt_clock(m.t))).size(11.0).color(style::TEXT_DIM));
            });
        }
    }

    fn outcomes_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Log what happened. Each entry keeps the full map state at that moment for the model to learn from.").size(10.5).color(style::TEXT_DIM));
        let t = self.stamp_t();
        let mut add: Option<OutcomeKind> = None;
        egui::Grid::new("outcome-buttons").num_columns(2).spacing(Vec2::new(4.0, 4.0)).show(ui, |ui| {
            let b = |ui: &mut egui::Ui, txt: &str, c: Color32| ui.add_sized(Vec2::new(138.0, 24.0), egui::Button::new(RichText::new(txt).color(c)));
            if b(ui, "Our squad lost", style::FRIEND_TEXT).clicked() {
                add = Some(OutcomeKind::SquadLost { side: Side::Mine, label: String::new() });
            }
            if b(ui, "Enemy squad lost", style::ENEMY_TEXT).clicked() {
                add = Some(OutcomeKind::SquadLost { side: Side::Enemy, label: String::new() });
            }
            ui.end_row();
            if b(ui, "Our vehicle lost", style::FRIEND_TEXT).clicked() {
                add = Some(OutcomeKind::VehicleLost { side: Side::Mine, vehicle: None, vclass: None });
            }
            if b(ui, "Enemy vehicle lost", style::ENEMY_TEXT).clicked() {
                add = Some(OutcomeKind::VehicleLost { side: Side::Enemy, vehicle: None, vclass: None });
            }
            ui.end_row();
            if b(ui, "Our FOB lost", style::FRIEND_TEXT).clicked() {
                add = Some(OutcomeKind::FobLost { side: Side::Mine });
            }
            if b(ui, "Enemy FOB lost", style::ENEMY_TEXT).clicked() {
                add = Some(OutcomeKind::FobLost { side: Side::Enemy });
            }
            ui.end_row();
            if b(ui, "Match won", style::CLEARED).clicked() {
                add = Some(OutcomeKind::MatchResult { winner: Side::Mine, tickets_left: None });
            }
            if b(ui, "Match lost", style::TEXT).clicked() {
                add = Some(OutcomeKind::MatchResult { winner: Side::Enemy, tickets_left: None });
            }
            ui.end_row();
        });
        if let Some(kind) = add {
            // an encounter has a place: wait for the map click that says where it was
            self.pending_outcome = Some(kind);
        }
        if let Some(kind) = self.pending_outcome.clone() {
            ui.label(RichText::new(format!("{}: click the map where it happened (Esc cancels).", kind.describe())).size(11.0).color(style::ACCENT));
            if ui.button("Log without a place").clicked() {
                self.add_outcome(kind, t, None, Vec::new());
                self.pending_outcome = None;
            }
        }
        ui.label(RichText::new(format!("Logged at {} (the {}).", fmt_clock(t), if self.follow { "match clock" } else { "scrub cursor" })).size(10.5).color(style::TEXT_DIM));
        self.log_to_stats_button(ui);
        ui.separator();
        ui.label(RichText::new(format!("When you leave the match, new outcomes that say where the enemy was adjust the rule weights a little, for this layer and globally, if there are at least {} of them. Match results, enemy vehicles, outcomes without a place, scenario runs and unstarted plans don't count. The new weights are used from the next match.", squadprob_core::refine::MIN_OUTCOMES)).size(10.5).color(style::TEXT_DIM));
        if ui.button("Undo last weight update").on_hover_text("Takes back the weights from the last refit, for this layer and globally.").clicked() {
            self.undo_weights = true;
        }
        let mut del: Option<u64> = None;
        let mut change: Option<(u64, OutcomeKind)> = None;
        let mut outs = self.session.state.outcomes.clone();
        outs.sort_by(|a, b| b.t.total_cmp(&a.t));
        for o in &outs {
            ui.horizontal(|ui| {
                ui.label(RichText::new(fmt_clock(o.t)).monospace().size(12.0));
                let place = o.at.map(|(x, y)| format!("  {}", style::grid_ref_sub(x, y))).unwrap_or_default();
                let who = if o.units.is_empty() { String::new() } else { format!("  ·  {} in encounter", o.units.len()) };
                ui.label(RichText::new(format!("{}{place}{who}", o.kind.describe())).size(12.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("x").clicked() {
                        del = Some(o.id);
                    }
                });
            });
            let mut k = o.kind.clone();
            match &mut k {
                OutcomeKind::SquadLost { label, .. } => {
                    crate::widgets::field(ui, label, false, |t| t.hint_text("Which squad (optional)").desired_width(f32::INFINITY));
                }
                OutcomeKind::VehicleLost { side, vehicle, vclass } => {
                    let roster: Vec<Vehicle> = if *side == Side::Mine { self.my_vehicles.clone() } else { self.enemy_roster.as_ref().clone() };
                    vehicle_combo(ui, ("ov", o.id), &roster, vehicle, vclass);
                }
                _ => {}
            }
            if k != o.kind {
                change = Some((o.id, k));
            }
        }
        if let Some(id) = del {
            self.edit(|st, _| {
                st.outcomes.retain(|o| o.id != id);
                st.losses.retain(|l| l.outcome != Some(id));
            });
        }
        if let Some((id, k)) = change {
            // a vehicle picked from the roster is also logged lost (#105): tickets and timer from setup
            let loss = self.outcome_loss(&k, outs.iter().find(|o| o.id == id).map_or(t, |o| o.t));
            self.edit(|st, _| {
                if let Some(o) = st.outcomes.iter_mut().find(|o| o.id == id) {
                    o.kind = k;
                }
                st.sync_outcome_loss(id, loss);
            });
        }
    }

    /// Mortar calculator: firing point and target from the map, the height difference, and the
    /// ballistic solution for the selected weapon.
    fn mortar_panel(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        self.mortar_weapon_name = settings.mortar_weapon.clone();
        self.mortar_show = (settings.mortar_show_grid, settings.mortar_show_spread, settings.mortar_show_damage);
        self.mortar_last3 = settings.mortar_last3;
        self.mortar_real_range = settings.mortar_real_range;
        if !self.mortar_open {
            self.mortar_was_open = false;
            self.mortar_pick = None;
            return;
        }
        if !self.mortar_was_open {
            self.mortar_was_open = true;
            if self.mortar_from.is_none() {
                self.mortar_pick = Some(true);
            } else if self.mortar_to.is_none() {
                self.mortar_pick = Some(false);
            }
        }
        let mut open = true;
        egui::Window::new("Mortar calculator").open(&mut open).default_width(330.0).show(ctx, |ui| {
            ui.label(RichText::new("Set both points by clicking the map. The solution is the high-angle (mortar) elevation. Ballistics reimplemented from SquadCalc's documented method (Deducing Altitude), credited to sh4rkman/SquadCalc.").size(11.0).color(style::TEXT_DIM));
            match self.mortar_pick {
                Some(true) => {
                    ui.label(RichText::new("Click the map to set the firing point.").size(11.0).color(style::TEXT_DIM));
                }
                Some(false) => {
                    ui.label(RichText::new("Click the map to set the target.").size(11.0).color(style::TEXT_DIM));
                }
                None => {}
            }
            ui.horizontal(|ui| {
                let f = if self.mortar_pick == Some(true) { "Click the firing point…" } else { "Set firing point" };
                if ui.button(f).clicked() {
                    self.mortar_pick = Some(true);
                }
                let t = if self.mortar_pick == Some(false) { "Click the target…" } else { "Set target" };
                if ui.button(t).clicked() {
                    self.mortar_pick = Some(false);
                }
            });
            let grid = |p: Option<(f32, f32)>| p.map(|(x, y)| style::grid_ref_sub(x, y)).unwrap_or_else(|| "not set".into());
            ui.label(format!("Firing point {}   ·   Target {}", grid(self.mortar_from), grid(self.mortar_to)));
            // clear the markers and the work (#124)
            ui.horizontal(|ui| {
                if ui.add_enabled(self.mortar_from.is_some(), egui::Button::new("Clear firing point")).clicked() {
                    self.mortar_from = None;
                    self.mortar_pick = None;
                }
                if ui.add_enabled(self.mortar_to.is_some(), egui::Button::new("Clear target")).clicked() {
                    self.mortar_to = None;
                    self.mortar_pick = None;
                }
                let any = self.mortar_from.is_some() || self.mortar_to.is_some() || !self.mortar_missions.is_empty();
                if ui.add_enabled(any, egui::Button::new("Clear all")).on_hover_text("Remove both markers and every fire mission").clicked() {
                    self.mortar_from = None;
                    self.mortar_to = None;
                    self.mortar_pick = None;
                    self.mortar_missions.clear();
                }
            });
            ui.horizontal(|ui| {
                ui.label("Target height vs firing point (m)");
                let auto_ok = self.data.heights.is_some();
                ui.add_enabled(auto_ok, egui::Checkbox::new(&mut self.mortar_auto, "From heightmap"));
            });
            if self.mortar_auto && self.data.heights.is_some() {
                if let (Some(a), Some(b)) = (self.mortar_from, self.mortar_to) {
                    if let (Some(ha), Some(hb)) = (self.data.height_at(a.0, a.1), self.data.height_at(b.0, b.1)) {
                        self.mortar_dh = hb - ha;
                    }
                }
                ui.label(RichText::new(format!("Height difference {:+.0} m from the heightmap", self.mortar_dh)).size(11.0));
            } else {
                ui.add(egui::DragValue::new(&mut self.mortar_dh).speed(1.0).range(-300.0..=300.0));
            }
            if let (Some(a), Some(b)) = (self.mortar_from, self.mortar_to) {
                let d = (b.0 - a.0).hypot(b.1 - a.1);
                if self.layer_on[4] {
                    ui.label(RichText::new(format!("Distance {d:.0} m")).strong());
                }
                {
                    let bearing = coordtip::bearing_text(b.0 - a.0, b.1 - a.1);
                    let v = self.settings_mortar_speed();
                    let aimed = self.aim(v, d, self.mortar_dh).ok();
                    let wpn = squadprob_core::mortar::weapon(&self.mortar_weapon_name);
                    let tof = aimed.and_then(|m| squadprob_core::mortar::flight_time(&wpn, v, m, d)).map(|t| format!("{t:.1} s")).unwrap_or_else(|| "–".into());
                    let elev = aimed.map(|m| self.arcs_text(v, d, self.mortar_dh, m)).unwrap_or_else(|| "–".into());
                    ui.label(format!("TOF {tof}  ·  Distance {d:.0} m  ·  Height {:+.0} m  ·  Bearing {bearing}  ·  Elevation {elev}", self.mortar_dh));
                }
                egui::Grid::new("mortar-grid").num_columns(3).striped(true).show(ui, |ui| {
                    ui.label(RichText::new("Max range").strong());
                    ui.label(RichText::new("Elevation").strong());
                    ui.label(RichText::new("Spread (deep × wide)").strong());
                    ui.end_row();
                    let wpn = squadprob_core::mortar::weapon(&self.mortar_weapon_name);
                    let v = wpn.velocity;
                    ui.label(format!("{:.0} m", squadprob_core::mortar::max_range(&wpn, v)));
                    match self.aim(v, d, self.mortar_dh) {
                        Ok(m) => {
                            ui.label(RichText::new(self.arcs_text(v, d, self.mortar_dh, m)).color(style::ACCENT));
                            let rad = m / squadprob_core::mortar::MILS_PER_RAD;
                            let deep = squadprob_core::mortar::spread_vertical_moa(&wpn, v, rad, wpn.moa);
                            let wide = squadprob_core::mortar::spread_horizontal_moa(&wpn, v, rad, wpn.moa);
                            ui.label(format!("{deep:.0} × {wide:.0} m"));
                        }
                        Err(e) => {
                            ui.label(RichText::new(e.message()).color(style::TEXT_DIM));
                            ui.label("");
                        }
                    };
                    ui.end_row();
                });
                if let Some((od, clear)) = self.shot_obstruction(a, b, self.settings_mortar_speed(), self.mortar_dh) {
                    ui.label(RichText::new(format!("Shot blocked by terrain {od:.0} m from the firing point ({:.0} m short of the target); the shell is {:.0} m below the ground there.", (d - od).max(0.0), -clear)).color(Color32::from_rgb(255, 90, 70)).strong());
                }
                if settings.mortar_show_cone {
                    match self.mortar_cone() {
                        Some(c) => {
                            let (txt, col) = mortar_overlay::cone_note(c);
                            ui.label(RichText::new(txt).size(11.0).color(col)).on_hover_text("25 rays across the weapon's spread, checked against the ground, buildings and trees of the 3D scene");
                        }
                        None if self.exposure.surface().is_none() => {
                            ui.label(RichText::new("The flightpath cone waits for the 3D scene's ground and buildings.").size(11.0).color(style::TEXT_DIM));
                        }
                        None => {}
                    }
                }
                let v = self.settings_mortar_speed();
                if let Ok(m) = self.aim(v, d, self.mortar_dh) {
                    self.exp_mortar_bracketing_ui(ui, &self.mortar_weapon_name, d, self.mortar_dh, v, m);
                }
            }
            // damage radii of the standard mortar (SquadCalc's values, editable later with the other weapons)
            {
                let wpn = squadprob_core::mortar::weapon(&settings.mortar_weapon);
                let dm = wpn.damage;
                ui.label(RichText::new(format!("{} on the ground: 100 hp to {:.1} m, 25 hp to {:.1} m", wpn.name, dm.distance_for(100.0), dm.distance_for(25.0))).size(11.0));
            }
            // what to draw around the target, in 2D and 3D (#273); saved with the settings
            ui.separator();
            egui::CollapsingHeader::new("Overlays").id_salt("mortar-overlays").default_open(true).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut settings.show_distances, "Distances");
                    ui.checkbox(&mut settings.mortar_show_grid, "Deviation grid").on_hover_text("7×7 lines around the target: azimuth every 2° and elevation every 10 mil (1° for weapons laid in degrees). Numbers show when zoomed in.");
                    ui.checkbox(&mut settings.mortar_show_spread, "Spread");
                    ui.checkbox(&mut settings.mortar_show_damage, "Damage outlines").on_hover_text("100 and 25 damage, as the spread plus the damage radius");
                    ui.checkbox(&mut settings.mortar_last3, "Last 3 digits").on_hover_text("Show 193 for 1193 mil. Weapons laid in degrees always show the full reading.");
                    ui.checkbox(&mut settings.mortar_real_range, "Real max range").on_hover_text("Max range ring that accounts for the height difference to the target");
                    ui.checkbox(&mut settings.mortar_show_ranges, "Range circles").on_hover_text("The close and far circles round the firing point, shown once it is set, and round a selected mortar or rocket mark");
                    ui.checkbox(&mut settings.mortar_show_cone, "Flightpath cone").on_hover_text("The spread of the shells along the flightpath, and where some of it may clip cover. An estimate.");
                });
            });
            // shot sequencing: the current firing point and target, added in order
            ui.separator();
            ui.label(RichText::new("Fire missions (in order)").size(11.0).strong());
            ui.horizontal(|ui| {
                let can = self.mortar_from.is_some() && self.mortar_to.is_some();
                if ui.add_enabled(can, egui::Button::new("Add mission")).clicked() {
                    if let (Some(a), Some(b)) = (self.mortar_from, self.mortar_to) {
                        self.mortar_missions.push((a, b, self.mortar_dh));
                    }
                }
                if ui.add_enabled(!self.mortar_missions.is_empty(), egui::Button::new("Clear missions")).clicked() {
                    self.mortar_missions.clear();
                }
            });
            let mut remove = None;
            let v = self.settings_mortar_speed();
            for (k, (a, b, dh)) in self.mortar_missions.clone().iter().enumerate() {
                let d = (b.0 - a.0).hypot(b.1 - a.1);
                let text = match self.aim(v, d, *dh) {
                    Ok(m) => {
                        let r = self.readout(m);
                        format!("{:>2}. {} → {}  {:.0} mil ({:.1}°)  {:.0} m", k + 1, style::grid_ref_sub(a.0, a.1), style::grid_ref_sub(b.0, b.1), r, squadprob_core::mortar::mils_to_degrees(r), d)
                    }
                    Err(e) => format!("{:>2}. {} → {}  {}", k + 1, style::grid_ref_sub(a.0, a.1), style::grid_ref_sub(b.0, b.1), e.message()),
                };
                ui.horizontal(|ui| {
                    if ui.small_button("X").on_hover_text("Remove this mission").clicked() {
                        remove = Some(k);
                    }
                    ui.label(RichText::new(text).size(11.0));
                });
            }
            if let Some(k) = remove {
                self.mortar_missions.remove(k);
            }
            ui.separator();
            // weapon picker: ballistics come straight from SquadCalc's weapon table
            ui.horizontal(|ui| {
                ui.label("Weapon");
                let cur = settings.mortar_weapon.clone();
                egui::ComboBox::from_id_salt("mortar-weapon").selected_text(cur.clone()).show_ui(ui, |ui| {
                    for w in squadprob_core::mortar::WEAPONS.iter() {
                        if ui.selectable_label(cur == w.name, w.name).clicked() && cur != w.name {
                            self.set_mortar_weapon(settings, w.name);
                            ctx.request_repaint();
                        }
                    }
                });
            });
            ui.label(RichText::new("Speeds, gravity and spread come from SquadCalc's weapon data (credited).").size(10.5).color(style::TEXT_DIM));
        });
        if !open {
            self.mortar_open = false;
            self.mortar_pick = None;
        }
    }

    /// Keep the active mortar weapon in sync between settings and the live calculator (#395).
    fn set_mortar_weapon(&mut self, settings: &mut Settings, name: &str) {
        settings.mortar_weapon = name.to_string();
        self.mortar_weapon_name = name.to_string();
    }

    /// Move the mortar firing point (`is_from = true`) or target and refresh auto height difference (#396).
    pub(super) fn set_mortar_point(&mut self, is_from: bool, w: (f32, f32)) {
        if is_from {
            self.mortar_from = Some(w);
        } else {
            self.mortar_to = Some(w);
        }
        if self.mortar_auto && self.data.heights.is_some() {
            if let (Some(a), Some(b)) = (self.mortar_from, self.mortar_to) {
                if let (Some(ha), Some(hb)) = (self.data.height_at(a.0, a.1), self.data.height_at(b.0, b.1)) {
                    self.mortar_dh = hb - ha;
                }
            }
        }
    }

    /// Hit-test the visible mortar firing point (`Some(true)`) or target (`Some(false)`) (#396).
    pub(super) fn mortar_hit(&self, pos: Pos2, show: bool, to_screen: impl Fn(f32, f32) -> Option<Pos2>) -> Option<bool> {
        if !show {
            return None;
        }
        let hit_r = style::hit_px(14.0, self.marker_size);
        let mut best: Option<(f32, bool)> = None;
        for (is_from, pt) in [(true, self.mortar_from), (false, self.mortar_to)] {
            if let Some((x, y)) = pt {
                if let Some(sp) = to_screen(x, y) {
                    let d = sp.distance(pos);
                    if d <= hit_r && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, is_from));
                    }
                }
            }
        }
        best.map(|(_, is_from)| is_from)
    }

    /// Adds an outcome with the full map state at time t.
    fn add_outcome(&mut self, kind: OutcomeKind, t: f32, at: Option<(f32, f32)>, units: Vec<MarkId>) {
        let snap = self.session.state.snapshot_at(t);
        self.edit(|st, next| {
            let id = *next;
            *next += 1;
            st.outcomes.push(Outcome { id, t, kind, logged_at: wall_ms(), snapshot: snap, at, units });
        });
    }

    /// The marks in an encounter at w (m) at time t: contacts, vehicles and friendlies within ENCOUNTER_RADIUS.
    fn encounter_units(&self, w: (f32, f32), t: f32) -> Vec<MarkId> {
        self.session
            .state
            .marks
            .iter()
            .filter(|m| matches!(m.kind, MarkKind::Seen | MarkKind::Sound | MarkKind::Death | MarkKind::Vehicle | MarkKind::Friendly))
            .filter(|m| m.active_at(t))
            .filter(|m| ((m.x - w.0).powi(2) + (m.y - w.1).powi(2)).sqrt() <= ENCOUNTER_RADIUS)
            .map(|m| m.id)
            .collect()
    }

    // ---------------------------------------------------------------- timeline

    fn timeline(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        let now = self.now();
        let end = self.timeline_span(settings.future_span);
        ui.horizontal(|ui| {
            ui.label(RichText::new(fmt_clock(now)).size(26.0).monospace().strong().color(if self.session.clock.running() { style::TEXT } else { style::TEXT_DIM }));
            let running = self.session.clock.running();
            if !running && ui.button("Start clock").on_hover_text("Press when the in-game match clock starts").clicked() {
                self.session.clock.sync(wall_ms(), self.session.clock.offset);
                self.after_change(None);
            }
            let r = crate::widgets::field(ui, &mut self.clock_input, false, |t| t.hint_text("mm:ss").desired_width(56.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.button("Sync").on_hover_text("Set the match clock to the time you typed").clicked() || enter {
                if let Some(t) = parse_clock(&self.clock_input) {
                    self.session.clock.sync(wall_ms(), t);
                    self.clock_input.clear();
                    self.follow = true;
                    self.after_change(None);
                }
            }
            if running && ui.small_button("Stop").clicked() {
                self.session.clock.stop(wall_ms());
                self.after_change(None);
            }
            ui.separator();
            let play = if self.playing { "Pause" } else { "Play" };
            if ui.button(play).on_hover_text("Play / pause the scrub cursor").clicked() {
                self.playing = !self.playing;
                self.follow = false;
            }
            if ui.add_enabled(!self.follow, egui::Button::new("Now")).clicked() {
                self.follow = true;
                self.playing = false;
            }
            let dt = self.view_t - now;
            let shown = if self.follow {
                RichText::new("LIVE").color(style::ENEMY_TEXT).strong()
            } else if dt > 1.0 {
                RichText::new(format!("Forecast +{}", fmt_clock(dt))).color(Color32::from_rgb(190, 160, 255)).strong()
            } else {
                RichText::new(format!("Past {}  ({} ago)", fmt_clock(self.view_t), fmt_clock(-dt))).color(style::ACCENT)
            };
            ui.label(shown);
            let (r, w) = self.cache.progress();
            if r < w {
                ui.spinner();
                ui.label(RichText::new(format!("{r}/{w}")).size(11.0).color(style::TEXT_DIM));
            }
        });

        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui.available_height() - 2.0), Sense::click_and_drag());
        let p = ui.painter_at(rect);
        let x_of = |t: f32| rect.left() + (t / end).clamp(0.0, 1.0) * rect.width();
        let t_of = |x: f32| ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) * end;
        p.rect_filled(rect, 3.0, Color32::from_rgb(14, 16, 19));
        let fut = Rect::from_min_max(Pos2::new(x_of(now), rect.top()), rect.max);
        p.rect_filled(fut, 0.0, style::FUTURE.gamma_multiply(0.45));
        // hatch the forecast
        let mut x = fut.left();
        while x < fut.right() {
            p.line_segment([Pos2::new(x, fut.bottom()), Pos2::new((x + 10.0).min(fut.right()), fut.top())], Stroke::new(1.0, style::FUTURE.gamma_multiply(0.6)));
            x += 9.0;
        }
        // minute ticks
        let step = if end > 3600.0 { 300.0 } else if end > 1200.0 { 120.0 } else { 60.0 };
        let mut t = 0.0;
        while t <= end {
            let x = x_of(t);
            p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.top() + 6.0)], Stroke::new(1.0, style::TEXT_DIM));
            if t <= now {
                p.text(Pos2::new(x + 2.0, rect.top() + 7.0), Align2::LEFT_TOP, fmt_clock(t), egui::FontId::proportional(10.0), style::TEXT_DIM);
            }
            t += step;
        }
        for f in [30.0, 60.0, 120.0, 300.0, 600.0, 900.0] {
            if now + f <= end {
                let x = x_of(now + f);
                p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.top() + 10.0)], Stroke::new(1.0, Color32::from_rgb(190, 160, 255)));
                let l = if f < 60.0 { format!("+{f:.0}s") } else { format!("+{:.0}m", f / 60.0) };
                p.text(Pos2::new(x + 2.0, rect.top() + 9.0), Align2::LEFT_TOP, l, egui::FontId::proportional(10.0), Color32::from_rgb(190, 160, 255));
            }
        }
        // cached frames strip
        let strip_y = rect.bottom() - 3.0;
        for i in self.cache.ready_indices() {
            let (a, b) = (x_of(i as f32 * STEP), x_of((i + 1) as f32 * STEP));
            p.line_segment([Pos2::new(a, strip_y), Pos2::new(b, strip_y)], Stroke::new(2.0, Color32::from_rgb(60, 110, 70)));
        }
        // mark and outcome ticks
        let mid = rect.center().y + 6.0;
        for m in &self.session.state.marks {
            let x = x_of(m.t);
            p.line_segment([Pos2::new(x, mid - 8.0), Pos2::new(x, mid + 8.0)], Stroke::new(2.0, style::mark_color(m.kind)));
        }
        for o in &self.session.state.outcomes {
            let x = x_of(o.t);
            let c = Pos2::new(x, mid + 16.0);
            p.add(Shape::convex_polygon(vec![c + Vec2::new(0.0, -5.0), c + Vec2::new(5.0, 0.0), c + Vec2::new(0.0, 5.0), c + Vec2::new(-5.0, 0.0)], style::ACCENT, Stroke::NONE));
        }
        for e in &self.session.state.flag_events {
            let x = x_of(e.t);
            p.circle_filled(Pos2::new(x, mid - 14.0), 3.0, style::flag_color(e.state));
        }
        // now and cursor
        let xn = x_of(now);
        p.line_segment([Pos2::new(xn, rect.top()), Pos2::new(xn, rect.bottom())], Stroke::new(2.0, style::ENEMY));
        let xc = x_of(self.view_t);
        p.line_segment([Pos2::new(xc, rect.top()), Pos2::new(xc, rect.bottom())], Stroke::new(2.0, style::ACCENT));
        p.add(Shape::convex_polygon(
            vec![Pos2::new(xc - 6.0, rect.top()), Pos2::new(xc + 6.0, rect.top()), Pos2::new(xc, rect.top() + 8.0)],
            style::ACCENT,
            Stroke::NONE,
        ));
        if let Some(pos) = resp.interact_pointer_pos() {
            if resp.dragged() || resp.clicked() {
                let t = t_of(pos.x);
                if (pos.x - xn).abs() <= 4.0 {
                    self.follow = true;
                } else {
                    self.view_t = t;
                    self.follow = false;
                }
                self.playing = false;
            }
        }
        if let Some(h) = resp.hover_pos() {
            p.text(Pos2::new(h.x, rect.bottom() - 6.0), Align2::CENTER_BOTTOM, fmt_clock(t_of(h.x)), egui::FontId::proportional(10.0), style::TEXT);
        }
    }

    // ---------------------------------------------------------------- map

    /// Mortar solution for the selected weapon's gravity scale.
    /// 2D / 3D switch over the bottom right of the map, left of the tool column (above the 3D minimap inset).
    fn view_switch(&mut self, ui: &mut egui::Ui) {
        if self.gpu.is_none() {
            return;
        }
        let r = ui.max_rect();
        let inset = if self.show_3d { (r.width().min(r.height()) * 0.22).clamp(110.0, 220.0) + 20.0 } else { 0.0 };
        let at = Rect::from_min_size(Pos2::new(r.right() - 150.0, r.bottom() - 40.0 - inset), Vec2::new(92.0, 28.0));
        ui.painter().rect_filled(at.expand(4.0), 4.0, Color32::from_rgba_premultiplied(17, 17, 17, 235));
        ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
            ui.horizontal(|ui| {
                let on = self.show_3d && !self.leaving_3d;
                if ui.selectable_label(!on, RichText::new(" 2D ").strong()).clicked() {
                    self.set_view_3d(false);
                }
                if ui.selectable_label(on, RichText::new(" 3D ").strong()).clicked() {
                    self.set_view_3d(true);
                }
            });
        });
    }

    /// Barrel elevation in mils (not the sight readout: see `mortar::readout_mils`).
    fn mils(&self, v: f32, d: f32, dh: f32) -> Option<f32> {
        self.aim(v, d, dh).ok()
    }

    fn aim(&self, v: f32, d: f32, dh: f32) -> Result<f32, squadprob_core::mortar::AimError> {
        squadprob_core::mortar::aim(&squadprob_core::mortar::weapon(&self.mortar_weapon_name), v, d, dh)
    }

    /// Elevation text for the aimed barrel elevation `m`, honouring "last 3 digits". Shows both arcs
    /// ("low … / high …") when both have a solution.
    pub(super) fn arcs_text(&self, v: f32, d: f32, dh: f32, m: f32) -> String {
        let w = squadprob_core::mortar::weapon(&self.mortar_weapon_name);
        let txt = |b: f32| {
            let r = squadprob_core::mortar::readout_mils(&w, b);
            let s = squadprob_core::mortar::short_elev_text(&w, r, self.mortar_last3);
            if s.ends_with('°') { s } else { format!("{s} mil") }
        };
        match squadprob_core::mortar::both_arcs(&w, v, d, dh) {
            (Some(lo), Some(hi)) => format!("low {} / high {}", txt(lo), txt(hi)),
            _ => txt(m),
        }
    }

    /// Where the shell from `a` to `b` first meets the terrain (heightmap sampled along the bearing):
    /// `(ground distance m, clearance m (<= 0))`. None when clear, or without a heightmap or solution.
    pub(super) fn sync_reach(&mut self, ctx: &egui::Context, show_all: bool) {
        let Some(surf) = self.exposure.surface.clone() else { return };
        let rev = self.exposure.surface_rev;
        let sel = self.selected;
        let t = self.view_t;
        let mut want = Vec::new();
        for m in &self.session.state.marks {
            if m.kind != MarkKind::Weapon || m.t > t || m.end.is_some_and(|e| e <= t) {
                continue;
            }
            let Some(d) = m.deployable else { continue };
            // kinds without range data would take the places of those that have it (#362)
            if (!show_all && Some(m.id) != sel) || squadprob_core::reach::reach_spec(d).is_none() {
                continue;
            }
            want.push((crate::reach::ReachKey::new(m.id, m.x, m.y, d, rev), m.x, m.y));
        }
        // only so many are kept: the selected one always, then the newest
        want.reverse();
        want.sort_by_key(|w| Some(w.0.id) != sel);
        let cell = (surf.cell * 2.0).max(12.0);
        self.reach.sync(ctx, &surf, &want, cell);
    }

    pub(super) fn shot_obstruction(&self, a: (f32, f32), b: (f32, f32), v: f32, dh: f32) -> Option<(f32, f32)> {
        let ha = self.data.height_at(a.0, a.1)?;
        let d = (b.0 - a.0).hypot(b.1 - a.1);
        let mils = self.mils(v, d, dh)?;
        let w = squadprob_core::mortar::weapon(&self.mortar_weapon_name);
        let theta = mils / squadprob_core::mortar::MILS_PER_RAD;
        squadprob_core::mortar::path_obstruction(&w, v, theta, d, 5.0, |s| {
            let f = if d > 0.0 { s / d } else { 0.0 };
            self.data.height_at(a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f).map_or(f32::NEG_INFINITY, |h| h - ha - MUZZLE_UP)
        })
    }

    /// The sight readout in mils for a barrel elevation.
    fn readout(&self, barrel_mils: f32) -> f32 {
        squadprob_core::mortar::readout_mils(&squadprob_core::mortar::weapon(&self.mortar_weapon_name), barrel_mils)
    }

    /// Draw the deviation grid around the target on the 2D map (#273). Lines of the other arc are
    /// fainter; numbers appear once the lines are far enough apart on screen to read.
    fn draw_mortar_grid(&self, painter: &egui::Painter, rect: Rect, a: (f32, f32), b: (f32, f32)) {
        let w = squadprob_core::mortar::weapon(&self.mortar_weapon_name);
        let v = self.settings_mortar_speed();
        let dh = self.mortar_dh;
        let g = crate::mortargrid::grid(&w, v, a, b, dh);
        // pixel spacing of the elevation steps decides whether the numbers are shown
        let numbers = g.step_m * self.view.zoom > 14.0;
        for (lines, alpha) in [(&g.other, 70u8), (&g.lines, 190u8)] {
            for l in lines {
                let pts: Vec<Pos2> = l.pts.iter().map(|p| self.to_screen(rect, p.0, p.1)).collect();
                let col = if l.middle { Color32::from_rgba_unmultiplied(255, 200, 40, alpha) } else { Color32::from_rgba_unmultiplied(235, 235, 235, alpha / 2) };
                painter.add(egui::Shape::line(pts, Stroke::new(if l.middle { 1.5 } else { 1.0 }, col)));
                if numbers && alpha > 100 {
                    let p = self.to_screen(rect, l.label_at.0, l.label_at.1);
                    if rect.contains(p) {
                        style::label(painter, p, egui::Align2::LEFT_CENTER, &l.label, 10.0, style::TEXT);
                    }
                }
            }
        }
    }

    /// Muzzle speed of the charge chosen in the mortar window (0 if none).
    fn settings_mortar_speed(&self) -> f32 {
        squadprob_core::mortar::weapon(&self.mortar_weapon_name).velocity
    }

    fn to_screen(&self, rect: Rect, x: f32, y: f32) -> Pos2 {
        self.view.to_screen(rect, x, y)
    }

    fn to_world(&self, rect: Rect, p: Pos2) -> (f32, f32) {
        self.view.to_world(rect, p)
    }

    fn update_heat(&mut self, ctx: &egui::Context, settings: &Settings) {
        let key = (
            self.cache.version(),
            (self.view_t * 20.0) as i64,
            settings.heat_mode,
            settings.heat_palette,
            (settings.heat_opacity * 100.0) as u32,
            settings.show_vehicles,
        );
        if key == self.heat_key && self.heat_tex.is_some() {
            return;
        }
        let Some((a, b, alpha)) = self.cache.sample(self.view_t) else { return };
        self.heat_key = key;
        blend_into(&a, &b, alpha, &mut self.exp_buf, &mut self.veh_buf);
        let n = a.w * a.h;
        if settings.show_vehicles {
            for c in 0..n {
                self.exp_buf[c] += 3.0 * self.veh_buf[c];
            }
        }
        let cell = self.data.grid.cell;
        // cells per circle of the readout radius: heat_peak is in enemies within NEAR_R (#145)
        let per_near = std::f32::consts::PI * coordtip::NEAR_R * coordtip::NEAR_R / (cell * cell);
        // tone mapping: square root so a tight fresh sighting doesn't wash out everything else
        let reference = match settings.heat_mode {
            HeatMode::Relative => {
                // the 99.5th percentile of a sample, so one hot cell doesn't set the scale
                let mut sample: Vec<f32> = self.exp_buf.iter().step_by(5).copied().filter(|v| *v > 1e-6).collect();
                let r = if sample.is_empty() {
                    1.0
                } else {
                    let k = ((sample.len() - 1) as f32 * 0.995) as usize;
                    *sample.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
                };
                self.heat_peak = r * per_near;
                r.max(1e-6)
            }
            HeatMode::Headcount => {
                // full colour at 3 enemies within NEAR_R (about 3.8 per hectare)
                self.heat_peak = 3.0;
                3.0 / per_near
            }
        };
        let inv = 1.0 / reference;
        self.rgba.resize(n * 4, 0);
        let mut scalar = vec![0u8; n];
        for c in 0..n {
            let v = (self.exp_buf[c] * inv).sqrt();
            let px = style::heat_with_palette(v, settings.heat_opacity, settings.heat_palette);
            self.rgba[c * 4..c * 4 + 4].copy_from_slice(&px);
            scalar[c] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        let mut lut = Vec::with_capacity(256 * 4);
        for i in 0..256 {
            lut.extend_from_slice(&style::heat_with_palette(i as f32 / 255.0, settings.heat_opacity, settings.heat_palette));
        }
        self.heat_scalar = Arc::new(scalar);
        self.heat_lut = Arc::new(lut);
        self.heat_dims = (a.w, a.h);
        self.heat_rev = crate::map2d_gpu::next_rev();
        let img = egui::ColorImage::from_rgba_unmultiplied([a.w, a.h], &self.rgba);
        match &mut self.heat_tex {
            Some(t) => t.set(img, egui::TextureOptions::LINEAR),
            None => self.heat_tex = Some(ctx.load_texture("heat", img, egui::TextureOptions::LINEAR)),
        }
        if let Some((t0, t_target)) = self.input_latency {
            if a.t <= t_target && b.t + STEP >= t_target && alpha >= 0.0 {
                self.last_latency_ms = Some(t0.elapsed().as_secs_f32() * 1000.0);
                self.input_latency = None;
            }
        }
    }

    /// Heat and contour lines of the 2D map as one wgpu pass (#444). False when there is nothing to
    /// draw this way (no GPU), so the caller falls back to the egui drawing.
    fn paint_map2d_gpu(&mut self, painter: &egui::Painter, rect: Rect, settings: &Settings) -> bool {
        let Some(rs) = &self.gpu else { return false };
        let (mw, mh) = (self.data.meta.width, self.data.meta.height);
        let contour_col = self.contour_lines(settings).map(|(_, c)| [c.r(), c.g(), c.b()]);
        let contours = match (contour_col, &self.data.heights) {
            (Some(c), Some((v, w, h))) => {
                let arc = self.heights_arc.get_or_insert_with(|| (Arc::new(v.clone()), *w, *h, crate::map2d_gpu::next_rev())).clone();
                Some((arc, c))
            }
            _ => None,
        };
        let g = &self.data.grid;
        let heat = (self.heat_tex.is_some() && self.heat_dims.0 > 0).then(|| crate::map2d_gpu::HeatGrid {
            scalar: self.heat_scalar.clone(),
            lut: self.heat_lut.clone(),
            w: self.heat_dims.0,
            h: self.heat_dims.1,
            rev: self.heat_rev,
            ext: (g.w as f32 * g.cell, g.h as f32 * g.cell),
        });
        if heat.is_none() && contours.is_none() {
            return true;
        }
        let format = rs.target_format;
        let cb = crate::map2d_gpu::Map2d { heat, contours, map: (mw, mh), center: self.view.center, zoom: self.view.zoom, rect_center: (rect.center().x, rect.center().y), srgb: format.is_srgb(), format };
        painter.add(eframe::egui_wgpu::Callback::new_paint_callback(rect, cb));
        true
    }

    /// Where a mark's icon is drawn on the 2D map.
    fn mark_at(&self, rect: Rect, m: &Mark) -> Pos2 {
        self.to_screen(rect, m.x, m.y) + bearings::icon_offset(m)
    }

    fn mark_hit(&self, rect: Rect, pos: Pos2) -> Option<MarkId> {
        let mut best: Option<(f32, MarkId)> = None;
        for m in &self.session.state.marks {
            // what is hidden must not take clicks: old spots of our units, long-gone enemy marks
            if m.t > self.view_t + 0.5 || !drawn_after_end(m, self.view_t) {
                continue;
            }
            let p = self.mark_at(rect, m);
            let d = p.distance(pos);
            if d <= style::hit_px(14.0, self.marker_size) && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, m.id));
            }
        }
        best.map(|b| b.1)
    }

    fn vertex_hit(&self, rect: Rect, pos: Pos2) -> Option<(MarkId, usize)> {
        let id = self.selected?;
        let m = self.session.mark(id)?;
        m.poly.iter().enumerate().find(|(_, q)| self.to_screen(rect, q.0, q.1).distance(pos) <= 10.0).map(|(i, _)| (id, i))
    }

    /// The capture zone whose icon is nearest the pointer, among the zones the map draws.
    fn flag_hit(&self, rect: Rect, pos: Pos2) -> Option<(usize, usize)> {
        if !self.layer_on[0] {
            return None;
        }
        let mut best: Option<(f32, (usize, usize))> = None;
        for z in self.flag_frame().zones.iter().filter(|z| z.open) {
            let p = &self.data.layer.slots[z.slot].points[z.point];
            // the icon only: a point's hit area must not swallow the ground around it
            let d = self.to_screen(rect, p.x, p.y).distance(pos);
            if d <= 12.0 && best.is_none_or(|(b, _)| d < b) {
                best = Some((d, (z.slot, z.point)));
            }
        }
        best.map(|b| b.1)
    }

    fn map(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        self.marker_size = settings.marker_size;
        let ctx = ui.ctx().clone();
        let rect = ui.available_rect_before_wrap();
        self.map_rect = rect;
        let resp = ui.interact(rect, ui.scope_id().with("map"), Sense::click_and_drag());
        let (mw, mh) = (self.data.meta.width, self.data.meta.height);
        if !self.view.fitted && rect.width() > 10.0 {
            // the whole map between the top bar and the mark bar, so neither covers a main base
            self.view.fit(rect, (mw, mh), 2.0 * (self.chrome_top(rect) - rect.top()));
        }
        // zoom around the cursor
        if let Some(hp) = resp.hover_pos() {
            self.view.wheel(ui, rect, (mw, mh), hp);
            self.hover_world = Some(self.to_world(rect, hp));
            self.hover_elev = 0.0;
        } else {
            self.hover_world = None;
            self.hover_elev = 0.0;
        }
        // pan with right or middle drag (and left drag on empty map in select mode)
        // a left drag only pans in Select mode: with a placing tool it sets the speed and heading vector (#61)
        let left_pan = matches!(self.tool, Tool::Select | Tool::Exposure | Tool::Route) && matches!(self.drag, Drag::Pan) && resp.dragged_by(PointerButton::Primary);
        if resp.dragged_by(PointerButton::Secondary) || resp.dragged_by(PointerButton::Middle) || left_pan {
            self.view.pan(resp.drag_delta());
        }

        self.update_heat(&ctx, settings);
        self.grade_minimap(&ctx, settings);
        self.update_exposure(&ctx);
        self.update_route(&ctx, settings);
        self.update_cones3d(&ctx);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, style::BG);
        let map_rect = Rect::from_min_max(self.to_screen(rect, 0.0, 0.0), self.to_screen(rect, mw, mh));
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        if let Some(t) = self.base_texture(settings) {
            painter.image(t.id(), map_rect, uv, Color32::WHITE);
        } else {
            painter.rect_filled(map_rect, 0.0, Color32::from_rgb(52, 58, 50));
        }
        if self.gpu.is_some() && self.paint_map2d_gpu(&painter, rect, settings) {
            // heat and contour lines drawn by the shader (#444)
        } else {
            if let Some((lines, col)) = self.contour_lines(settings) {
                topomap::paint_contours(&painter, &lines, col, self.view.zoom, rect, |x, y| self.to_screen(rect, x, y));
            }
            if let Some(t) = &self.heat_tex {
                let g = &self.data.grid;
                let hr = Rect::from_min_max(self.to_screen(rect, 0.0, 0.0), self.to_screen(rect, g.w as f32 * g.cell, g.h as f32 * g.cell));
                painter.image(t.id(), hr, uv, Color32::WHITE);
            }
        }
        if let Some((lines, col)) = self.contour_labels(settings) {
            topomap::paint_contour_labels(&painter, &lines, col, self.view.zoom, rect, |x, y| self.to_screen(rect, x, y));
        }
        if let Some((lines, col)) = self.spot_heights(settings) {
            topomap::paint_spot_heights(&painter, &lines, col, rect, |x, y| self.to_screen(rect, x, y));
        }
        self.update_emplacements();
        self.intel.draw(ui.ctx(), &painter, map_rect);
        if settings.show_grid {
            mapview::draw_grid(&painter, &self.view, rect, (mw, mh), Pos2::new(self.chrome_left(rect), self.chrome_top(rect)));
        }
        self.draw_route_origins(&ctx, &painter, rect);
        self.draw_exposure(&ctx, &painter, rect);
        self.sync_reach(&ctx, settings.show_emplacement_reach);
        let view = &self.view;
        for o in self.reach.overlays_mut() {
            let r = egui::Rect::from_two_pos(view.to_screen(rect, o.rect[0], o.rect[1]), view.to_screen(rect, o.rect[2], o.rect[3]));
            let uv = egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            painter.image(o.texture(&ctx).id(), r, uv, Color32::WHITE);
        }
        self.draw_exp_ground_2d(&ctx, &painter, rect, settings);
        self.draw_layer(&painter, rect);
        self.draw2d_cones(rect, &painter);
        let at = |x: f32, y: f32| Some(self.to_screen(rect, x, y));
        let ring = |c: (f32, f32), r: f32| {
            let p = |k: usize| (k as f32 / 64.0 * std::f32::consts::TAU).sin_cos();
            vec![(0..=64).map(|k| self.to_screen(rect, c.0 + r * p(k).1, c.1 + r * p(k).0)).collect()]
        };
        self.draw_supply(&painter, |l| vec![l.iter().map(|p| self.to_screen(rect, p.0, p.1)).collect()], ring);
        self.draw_ambush(&painter, at, |l| vec![l.iter().map(|p| self.to_screen(rect, p.0, p.1)).collect()], ring);
        self.draw_fob_supply(&painter, at);
        self.draw_fobs(&painter, at, ring);
        self.draw_hunts(&painter, at, ring);
        self.draw_route(&painter, at, |l| vec![l.iter().map(|p| self.to_screen(rect, p.0, p.1)).collect()]);
        self.draw_plan_overlay(&painter, at, |l| vec![l.iter().map(|p| self.to_screen(rect, p.0, p.1)).collect()]);
        self.draw_exp_overlays_2d(&painter, rect, settings);
        self.draw_bearings_2d(&painter, rect);
        self.draw_marks(&painter, rect);
        if let Some(cam) = self.data.layer.camera.filter(|_| settings.show_respawn_cam) {
            let (x, y, h) = (cam.x, cam.y, cam.heading());
            // 2D wedge: fixed on screen so it reads at any zoom; screen and world directions agree
            let apex = self.to_screen(rect, x, y);
            let (l, r) = (h - RESPAWN_CAM_HALF_FOV, h + RESPAWN_CAM_HALF_FOV);
            let edge = |a: f32| apex + Vec2::new(a.cos(), a.sin()) * RESPAWN_CAM_SCREEN_LEN;
            draw_respawn_cam(&painter, apex, edge(l), edge(r), apex);
        }
        // the calculator's close and far circles, from the moment the firing point is set (#429)
        self.draw_mortar_ranges(&painter, settings, |x, y| Some(self.to_screen(rect, x, y)), |l| vec![l.iter().map(|p| self.to_screen(rect, p.0, p.1)).collect()]);
        if let (Some(a), None) = (self.mortar_from, self.mortar_to) {
            painter.circle_filled(self.to_screen(rect, a.0, a.1), 5.0, style::FRIEND);
        }
        // mortar calculator: firing point, target and the line between
        if let (Some(a), Some(b)) = (self.mortar_from, self.mortar_to) {
            let (pa, pb) = (self.to_screen(rect, a.0, a.1), self.to_screen(rect, b.0, b.1));
            let dd = (b.0 - a.0).hypot(b.1 - a.1);
            match self.shot_obstruction(a, b, self.settings_mortar_speed(), self.mortar_dh) {
                Some((od, _)) if dd > 0.0 => {
                    let f = od / dd;
                    let pm = self.to_screen(rect, a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f);
                    painter.line_segment([pa, pm], Stroke::new(1.5, style::ACCENT));
                    painter.line_segment([pm, pb], Stroke::new(2.0, Color32::from_rgb(235, 50, 40)));
                    painter.circle_stroke(pm, 5.0, Stroke::new(2.0, Color32::from_rgb(235, 50, 40)));
                }
                _ => { painter.line_segment([pa, pb], Stroke::new(1.5, style::ACCENT)); }
            }
            painter.circle_filled(pa, 5.0, style::FRIEND);
            painter.circle_filled(pb, 5.0, style::ENEMY);
            // the spread of the shells along the way and where it clips cover (#430)
            self.draw_mortar_cone_2d(&painter, |x, y| Some(self.to_screen(rect, x, y)));
            // impact ellipse at the target for the chosen charge: depth along the line of fire, width across it
            let v = self.settings_mortar_speed();
            let d = (b.0 - a.0).hypot(b.1 - a.1);
            if let Some(m) = self.mils(v, d, self.mortar_dh) {
                let rad = m / squadprob_core::mortar::MILS_PER_RAD;
                let wpn = squadprob_core::mortar::weapon(&self.mortar_weapon_name);
                let deep = squadprob_core::mortar::spread_vertical_moa(&wpn, v, rad, wpn.moa) / 2.0;
                let wide = squadprob_core::mortar::spread_horizontal_moa(&wpn, v, rad, wpn.moa) / 2.0;
                if d > 1.0 {
                    let (ux, uy) = ((b.0 - a.0) / d, (b.1 - a.1) / d);
                    let (px, py) = (-uy, ux);
                    // an ellipse of the given half-depth and half-width around the target
                    let ellipse = |deep: f32, wide: f32| -> Vec<Pos2> {
                        (0..48)
                            .map(|k| {
                                let t = k as f32 / 48.0 * std::f32::consts::TAU;
                                let (c, sn) = (t.cos() * deep, t.sin() * wide);
                                self.to_screen(rect, b.0 + ux * c + px * sn, b.1 + uy * c + py * sn)
                            })
                            .collect()
                    };
                    let (show_grid, show_spread, show_damage) = self.mortar_show;
                    if show_grid {
                        self.draw_mortar_grid(&painter, rect, a, b);
                    }
                    if show_spread {
                        let acc = style::ACCENT;
                        painter.add(egui::Shape::convex_polygon(ellipse(deep, wide), Color32::from_rgba_unmultiplied(acc.r(), acc.g(), acc.b(), 36), Stroke::new(1.5, acc)));
                    }
                    if show_damage {
                        // the shell lands anywhere in the spread, so a damage outline is the spread grown by the radius
                        let dm = squadprob_core::mortar::weapon(&self.mortar_weapon_name).damage;
                        for (hp, alpha) in [(100.0, 210u8), (25.0, 120u8)] {
                            let r = dm.distance_for(hp);
                            if r > 0.5 {
                                painter.add(egui::Shape::closed_line(ellipse(deep + r, wide + r), Stroke::new(1.5, Color32::from_rgba_unmultiplied(255, 60, 50, alpha))));
                            }
                        }
                    }
                }
            }
        }

        // ------------------------------------------------ input
        let pointer = resp.interact_pointer_pos().or(resp.hover_pos());
        // Ctrl+drag on a mark sets its direction and speed; a plain drag moves it
        let aim = ui.input(|i| i.modifiers.ctrl || i.modifiers.shift);
        if resp.drag_started_by(PointerButton::Primary) {
            if let Some(start) = ui.input(|i| i.pointer.press_origin()) {
                let w = self.to_world(rect, start);
                self.radial = None;
                self.drag = match self.tool {
                    Tool::Place(MarkKind::Bearing) => {
                        self.cancel_bearing();
                        Drag::Place { kind: MarkKind::Bearing, from: self.caller_at(w, self.mark_hit(rect, start)), to: w }
                    }
                    Tool::Place(kind) if kind != MarkKind::Cleared || self.poly.is_empty() => Drag::Place { kind, from: w, to: w },
                    Tool::Place(_) => Drag::None,
                    Tool::Exposure => match self.exposure_hit(start, |_, x, y| Some(self.to_screen(rect, x, y))) {
                        Some(idx) => Drag::Exposure { idx, to: w, elev: self.session.state.exposure_elev(idx) },
                        None => Drag::Pan,
                    },
                    Tool::Route => match self.route_hit(start, |x, y| Some(self.to_screen(rect, x, y))) {
                        Some(idx) => Drag::Waypoint { idx, to: w },
                        None => Drag::Pan,
                    },
                    Tool::Select => {
                        if let Some(is_from) = self.mortar_hit(start, true, |x, y| Some(self.to_screen(rect, x, y))) {
                            Drag::Mortar { is_from }
                        } else if let Some((id, at)) = self.plan_item_hit(start, |x, y| Some(self.to_screen(rect, x, y))) {
                            self.plan_selected_item = Some(id);
                            Drag::PlanItem { id, grab: Vec2::new(w.0 - at.0, w.1 - at.1), to: at }
                        } else if let Some((id, idx)) = self.vertex_hit(rect, start) {
                            Drag::Vertex { id, idx, to: w }
                        } else if let Some(id) = self.mark_hit(rect, start) {
                            let m = self.session.mark(id).unwrap();
                            if aim && (m.takes_heading() || m.kind == MarkKind::Bearing) {
                                self.selected = Some(id);
                                Drag::Place { kind: m.kind, from: (m.x, m.y), to: w } // re-aim heading and speed
                            } else if self.selection.len() > 1 && self.selection.contains(&id) && !aim {
                                Drag::MoveSet { anchor: w, to: w } // one of the boxed marks: move the whole group
                            } else {
                                self.selection.clear();
                                self.selected = Some(id);
                                Drag::Move { id, grab: Vec2::new(w.0 - m.x, w.1 - m.y), to: (m.x, m.y) }
                            }
                        } else if let Some(idx) = self.exposure_hit(start, |_, x, y| Some(self.to_screen(rect, x, y))) {
                            Drag::Exposure { idx, to: w, elev: self.session.state.exposure_elev(idx) }
                        } else if let Some(idx) = self.route_hit(start, |x, y| Some(self.to_screen(rect, x, y))) {
                            Drag::Waypoint { idx, to: w }
                        } else if ui.input(|i| i.modifiers.shift) {
                            Drag::Marquee { from: start, to: start }
                        } else {
                            Drag::Pan
                        }
                    }
                };
            }
        }
        if resp.dragged_by(PointerButton::Primary) {
            if let Some(pp) = pointer {
                let w = self.to_world(rect, pp);
                match &mut self.drag {
                    Drag::Move { grab, to, .. } | Drag::PlanItem { grab, to, .. } => *to = (w.0 - grab.x, w.1 - grab.y),
                    Drag::Vertex { to, .. } | Drag::Waypoint { to, .. } => *to = w,
                    Drag::Exposure { to, elev, .. } => {
                        *to = w;
                        *elev = 0.0;
                    }
                    Drag::Mortar { is_from } => {
                        let is_from = *is_from;
                        self.set_mortar_point(is_from, w);
                    }
                    Drag::Place { to, .. } => *to = w,
                    Drag::MoveSet { to, .. } => *to = w,
                    Drag::Marquee { to, .. } => *to = pp,
                    _ => {}
                }
            }
        }
        if resp.drag_stopped() {
            let d = std::mem::replace(&mut self.drag, Drag::None);
            match d {
                Drag::Move { id, to, .. } => self.commit_move(id, to),
                Drag::PlanItem { id, to, .. } => self.move_plan_item(id, to),
                Drag::MoveSet { anchor, to } => self.commit_move_set((to.0 - anchor.0, to.1 - anchor.1)),
                Drag::Marquee { from, to } => {
                    let shift = ui.input(|i| i.modifiers.shift);
                    if marquee::is_box(from, to) {
                        let hits = marquee::marks_in_box(marquee::box_from(from, to), self.visible_marks_on_screen(rect));
                        if !shift {
                            self.selection.clear();
                        }
                        marquee::extend_unique(&mut self.selection, &hits);
                    } else if !shift {
                        self.selection.clear();
                    }
                    self.selected = None;
                    if !self.selection.is_empty() {
                        self.notice = Some(format!("{} marks selected · drag to move · Del removes · Esc clears", self.selection.len()));
                    }
                }
                Drag::Waypoint { idx, to } => self.edit(|st, _| {
                    if let Some(p) = st.route.pts.get_mut(idx) {
                        *p = to;
                    }
                }),
                Drag::Exposure { idx, to, elev } => self.edit(|st, _| {
                    st.move_exposure(idx, to.0, to.1, elev);
                }),
                Drag::Vertex { id, idx, to } => self.edit(|st, _| {
                    if let Some(m) = st.marks.iter_mut().find(|m| m.id == id) {
                        if idx < m.poly.len() {
                            m.poly[idx] = to;
                        }
                    }
                }),
                Drag::Place { kind, from, to } => {
                    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                    let len = dx.hypot(dy);
                    let moved = len * self.view.zoom > 8.0;
                    if kind == MarkKind::Bearing {
                        if moved {
                            self.bearing_drag(from, to);
                        } else if self.tool != Tool::Select {
                            self.start_bearing(from);
                        }
                    } else if self.tool == Tool::Select {
                        // Ctrl+drag re-aims the selected contact or vehicle
                        if let (Some(id), true) = (self.selected, moved) {
                            let speed = self.drag_speed(kind, len * self.view.zoom);
                            self.edit(|st, _| {
                                if let Some(m) = st.marks.iter_mut().find(|m| m.id == id) {
                                    m.heading = Some(dy.atan2(dx));
                                    m.speed = speed;
                                }
                            });
                        }
                    } else if kind == MarkKind::Cleared {
                        if moved {
                            self.place(kind, from.0, from.1, None, Some(len.max(15.0)));
                        } else {
                            self.poly.push(from);
                        }
                    } else if let Some(speed) = self.drag_speed(kind, len * self.view.zoom).filter(|_| moved) {
                        self.place(kind, from.0, from.1, Some((dy.atan2(dx), speed)), None);
                    } else {
                        self.place(kind, from.0, from.1, None, None);
                    }
                }
                _ => {}
            }
        }
        if resp.clicked_by(PointerButton::Primary) {
            if let Some(pp) = resp.interact_pointer_pos() {
                if self.exp_strike_click(self.to_world(rect, pp)) {
                    // Commander strike logged on map
                } else if self.own_fob_click(self.to_world(rect, pp)) {
                    // our FOB for a HAB waiting on it (#157)
                } else if let Some(is_from) = self.mortar_pick.take() {
                    // the mortar calculator takes the click as a point
                    let w = self.to_world(rect, pp);
                    if is_from {
                        self.mortar_from = Some(w);
                        if self.mortar_to.is_none() {
                            self.mortar_pick = Some(false);
                        }
                    } else {
                        self.mortar_to = Some(w);
                    }
                } else if let Some(kind) = self.pending_outcome.take() {
                    // the place for a pending outcome: the encounter is the marks near here now
                    let w = self.to_world(rect, pp);
                    let t = self.stamp_t();
                    let units = self.encounter_units(w, t);
                    self.add_outcome(kind, t, Some(w), units);
                } else if let Some(id) = self.pending_move.take() {
                    self.moved_to(id, self.to_world(rect, pp), self.mark_hit(rect, pp));
                } else if let Some(mut menu) = self.radial.take() {
                    match menu.click(pp) {
                        ROut::Stay => self.radial = Some(menu),
                        ROut::Close => {}
                        ROut::Act(op) => self.apply_rop(op, settings),
                    }
                } else if self.bearing_click(self.to_world(rect, pp), self.mark_hit(rect, pp)) {
                    // the caller, or the direction they called (#365)
                } else if self.plan_click(self.to_world(rect, pp)) {
                    // handled by Plan mode unit placement or route drawing
                } else {
                    let w = self.to_world(rect, pp);
                    match self.tool {
                        Tool::Place(MarkKind::Cleared) => {
                            let double = resp.double_clicked();
                            if double && self.poly.len() >= 3 {
                                self.finish_poly();
                            } else if !double {
                                self.poly.push(w);
                            }
                        }
                        Tool::Place(kind) => {
                            self.place(kind, w.0, w.1, None, None);
                        }
                        Tool::Exposure => {
                            let hit = self.exposure_hit(pp, |_, x, y| Some(self.to_screen(rect, x, y)));
                            self.exposure_click(w, 0.0, hit);
                        }
                        Tool::Route => {
                            let hit = self.route_hit(pp, |x, y| Some(self.to_screen(rect, x, y)));
                            self.route_click(w, hit);
                        }
                        Tool::Select => {
                            // left click: in the Model viewer it pins Explain here (#469); otherwise a flag or empty
                            // ground opens its ring (v1), and a mark selects. Alt+click goes straight to the ground.
                            let through = ui.input(|i| i.modifiers.alt);
                            if through {
                                self.selected = None;
                                self.selection.clear();
                                self.radial = Some(Menu::new(pp, self.empty_menu(w)));
                            } else if self.model_viewer_click(w, false) {
                                // pinned the Explain inspector to the clicked spot (#469)
                            } else if let Some((id, _)) = self.plan_item_hit(pp, |x, y| Some(self.to_screen(rect, x, y))) {
                                self.plan_selected_item = Some(id);
                                self.selected = None;
                                self.selection.clear();
                            } else if let Some(id) = self.mark_hit(rect, pp) {
                                if !self.selection.contains(&id) {
                                    self.selection.clear();
                                }
                                self.selected = Some(id);
                            } else if let Some(i) = self.exposure_hit(pp, |_, x, y| Some(self.to_screen(rect, x, y))) {
                                self.radial = Some(Menu::new(pp, self.exposure_menu(i)));
                            } else if let Some(i) = self.route_hit(pp, |x, y| Some(self.to_screen(rect, x, y))) {
                                self.radial = Some(Menu::new(pp, self.route_menu(i)));
                            } else if let Some((si, pi)) = self.flag_hit(rect, pp) {
                                self.radial = Some(Menu::new(pp, self.flag_menu(si, pi)));
                            } else {
                                self.selected = None;
                                self.selection.clear();
                                self.radial = Some(Menu::new(pp, self.empty_menu(w)));
                            }
                        }
                    }
                }
            }
        }
        if resp.secondary_clicked() {
            if let Some(pp) = resp.interact_pointer_pos() {
                let through = ui.input(|i| i.modifiers.alt);
                let ring = if through {
                    Some(self.empty_menu(self.to_world(rect, pp)))
                } else if let Some(id) = self.mark_hit(rect, pp) {
                    self.selected = Some(id);
                    self.mark_menu(id)
                } else if let Some(i) = self.exposure_hit(pp, |_, x, y| Some(self.to_screen(rect, x, y))) {
                    Some(self.exposure_menu(i))
                } else if let Some(i) = self.route_hit(pp, |x, y| Some(self.to_screen(rect, x, y))) {
                    Some(self.route_menu(i))
                } else if let Some((slot, point)) = self.flag_hit(rect, pp) {
                    Some(self.flag_menu(slot, point))
                } else {
                    Some(self.empty_menu(self.to_world(rect, pp)))
                };
                self.radial = ring.map(|r| Menu::new(pp, r));
            }
        }
        if ui.input(|i| i.key_pressed(Key::Enter)) && !self.poly.is_empty() && !ctx.egui_wants_keyboard_input() {
            self.finish_poly();
        }

        // previews
        match &self.drag {
            Drag::Move { id, to, .. } => {
                if let Some(m) = self.session.mark(*id) {
                    let p = self.to_screen(rect, to.0, to.1) + bearings::icon_offset(m);
                    painter.line_segment([self.mark_at(rect, m), p], Stroke::new(1.0, style::ACCENT));
                    style::draw_mark_of(&painter, p, m, style::msize(10.0, self.marker_size), 1.0, true);
                }
            }
            Drag::PlanItem { id, to, .. } => {
                if let Some(i) = self.plan_view.and_then(|p| self.session.plans.get(p)).and_then(|p| p.item(*id)) {
                    let p = self.to_screen(rect, to.0, to.1);
                    painter.line_segment([self.to_screen(rect, i.x, i.y), p], Stroke::new(1.0, style::ACCENT));
                    painter.circle(p, 9.0, style::FRIEND, Stroke::new(2.5, style::ACCENT));
                }
            }
            Drag::MoveSet { anchor, to } => {
                let (dx, dy) = (to.0 - anchor.0, to.1 - anchor.1);
                for m in self.session.state.marks.iter().filter(|m| self.selection.contains(&m.id)) {
                    let from = self.to_screen(rect, m.x, m.y);
                    let p = self.to_screen(rect, m.x + dx, m.y + dy);
                    painter.line_segment([from, p], Stroke::new(1.0, style::ACCENT));
                    style::draw_mark_of(&painter, p, m, style::msize(10.0, self.marker_size), 1.0, true);
                }
            }
            Drag::Marquee { from, to } => {
                let r = marquee::box_from(*from, *to);
                painter.rect_filled(r, 0.0, style::ACCENT.gamma_multiply(0.12));
                painter.rect_stroke(r, 0.0, Stroke::new(1.5, style::ACCENT), StrokeKind::Outside);
            }
            Drag::Vertex { to, .. } => {
                painter.circle_stroke(self.to_screen(rect, to.0, to.1), 6.0, Stroke::new(2.0, style::ACCENT));
            }
            // drawn with the other bearings
            Drag::Place { kind: MarkKind::Bearing, .. } => {}
            Drag::Place { kind, from, to } => {
                let a = self.to_screen(rect, from.0, from.1);
                let b = self.to_screen(rect, to.0, to.1);
                if *kind == MarkKind::Cleared && self.tool != Tool::Select {
                    painter.circle(a, a.distance(b), style::CLEARED.gamma_multiply(0.15), Stroke::new(2.0, style::CLEARED));
                } else {
                    let speed = self.drag_speed(*kind, (to.0 - from.0).hypot(to.1 - from.1) * self.view.zoom);
                    if speed.is_some() {
                        painter.arrow(a, b - a, Stroke::new(2.5, style::ACCENT));
                    }
                    if self.tool != Tool::Select {
                        if *kind == MarkKind::Friendly && self.friendly_kind == FriendlyKind::Fob {
                            self.fob_rings(&painter, a);
                        }
                        self.draw_armed(&painter, a, *kind, style::msize(10.0, self.marker_size), 1.0);
                    }
                    // velocity tooltip: what the drag means, live while held
                    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                    let px = dx.hypot(dy) * self.view.zoom;
                    if let Some(speed) = speed.filter(|_| px > 8.0) {
                        let h = dy.atan2(dx);
                        let bearing = radial::bearing_of_heading(h);
                        let text = format!("{} {:03.0}° · {:.1} m/s", radial::compass_name(bearing), bearing, speed);
                        let p = b + Vec2::new(18.0, -22.0);
                        let w = text.chars().count() as f32 * 7.2 + 14.0;
                        painter.rect_filled(Rect::from_min_size(p - Vec2::new(6.0, 11.0), Vec2::new(w, 22.0)), 6.0, Color32::from_rgba_unmultiplied(20, 23, 28, 240));
                        painter.text(p, Align2::LEFT_CENTER, text, egui::FontId::proportional(13.0), style::TEXT);
                    }
                }
            }
            _ => {}
        }
        if !self.poly.is_empty() {
            let mut pts: Vec<Pos2> = self.poly.iter().map(|q| self.to_screen(rect, q.0, q.1)).collect();
            if let Some(h) = resp.hover_pos() {
                pts.push(h);
            }
            painter.add(Shape::line(pts.clone(), Stroke::new(2.0, style::CLEARED)));
            for p in &pts {
                painter.circle_filled(*p, 3.5, style::CLEARED);
            }
        }
        // cursor hint for the armed tool
        if let (Tool::Place(k), Some(h)) = (self.tool, resp.hover_pos()) {
            if matches!(self.drag, Drag::None) {
                if k == MarkKind::Friendly && self.friendly_kind == FriendlyKind::Fob {
                    self.fob_rings(&painter, h);
                }
                self.draw_armed(&painter, h + Vec2::new(16.0, 16.0), k, style::msize(7.0, self.marker_size), 0.8);
            }
        }
        if let Some(mut menu) = self.radial.take() {
            match ctx.input(|i| menu.keys(i)) {
                ROut::Stay => {
                    menu.draw(&painter, ctx.pointer_hover_pos());
                    self.radial = Some(menu);
                }
                ROut::Close => {}
                ROut::Act(op) => self.apply_rop(op, settings),
            }
        }
        self.hud(&painter, rect, settings);
        // the data for the point under the cursor (#106)
        if let (Some(h), Some((x, y))) = (resp.hover_pos(), self.hover_world) {
            if self.coord_tip_allowed(ui, settings) {
                let rows = self.coord_rows(x, y, self.data.height_at(x, y), settings);
                Self::draw_coord_tip(&painter, h, rect, &rows);
            }
        }
    }

    fn draw_bearings_2d(&mut self, painter: &egui::Painter, rect: Rect) {
        let (center, zoom) = (self.view.center, self.view.zoom);
        let at = move |x: f32, y: f32| rect.center() + Vec2::new((x - center.0) * zoom, (y - center.1) * zoom);
        self.draw_bearings(painter, true, |x, y| Some(at(x, y)), |l| vec![l.iter().map(|p| at(p.0, p.1)).collect()]);
    }

    /// Log a lost vehicle (#33): tickets come off that team's count and the vehicle respawns after
    /// its timer. Starting tickets are the layer's; the match limit is Squad's two hours (#108).
    fn losses_section(&mut self, ui: &mut egui::Ui) {
        let now = self.now();
        let l = &self.data.layer;
        let start = [l.team1.tickets, l.team2.tickets];
        ui.horizontal(|ui| {
            for team in [1u8, 2u8] {
                let name = if team == self.session.my_team { "Ours" } else { "Enemy" };
                let left = start[(team - 1) as usize].map(|t| self.session.state.tickets_left(team, t));
                let txt = match left {
                    Some(t) => format!("{name} team: {t:.0} tickets left"),
                    None => format!("{name} team: tickets unknown"),
                };
                ui.label(RichText::new(txt).size(11.0).color(style::TEXT_DIM));
            }
        });
        // whose vehicle, then pick it from that team's roster: ticket value and respawn timer come
        // from the faction/unit picked in match setup (#105), nothing to type
        let key = ui.scope_id().with("loss-draft");
        let mut draft: (u8, String) = ui.data_mut(|d| d.get_temp(key)).unwrap_or((self.session.enemy_team(), String::new()));
        let (mine, enemy) = (self.session.my_team, self.session.enemy_team());
        ui.horizontal(|ui| {
            ui.selectable_value(&mut draft.0, enemy, "Enemy");
            ui.selectable_value(&mut draft.0, mine, "Ours");
        });
        let roster = self.team_roster(draft.0);
        let mut log: Option<VehicleLoss> = None;
        if !roster.is_empty() {
            egui::ComboBox::from_id_salt("loss-pick").width(ui.available_width().min(260.0)).selected_text("Log a lost vehicle…").show_ui(ui, |ui| {
                for v in &roster {
                    let loss = VehicleLoss::from_roster(draft.0, v, now);
                    let respawn = if loss.respawn_min > 0.0 { format!("{:.0} min", loss.respawn_min) } else { "no respawn".into() };
                    if ui.selectable_label(false, format!("{} ({}) · −{:.0} · {respawn}", v.name, v.veh_type, loss.tickets)).clicked() {
                        log = Some(loss);
                    }
                }
            });
        } else {
            // no unit picked for this team: its vehicles, tickets and timers are unknown
            ui.label(RichText::new("No unit picked for this team in match setup, so its tickets and timers are unknown.").size(10.5).color(style::TEXT_DIM));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut draft.1).hint_text("vehicle, e.g. T-90A").desired_width(150.0));
                if ui.add_enabled(!draft.1.trim().is_empty(), egui::Button::new("Log lost")).on_hover_text(format!("Counts {DEFAULT_LOSS_TICKETS:.0} tickets, no respawn timer")).clicked() {
                    log = Some(VehicleLoss { team: draft.0, vehicle: draft.1.trim().to_string(), t: now, tickets: DEFAULT_LOSS_TICKETS, respawn_min: 0.0, outcome: None });
                    draft.1.clear();
                }
            });
        }
        if let Some(loss) = log {
            self.edit(|st, _| st.losses.push(loss));
        }
        ui.data_mut(|d| d.insert_temp(key, draft.clone()));
        // the timers: when each lost vehicle can spawn again
        let mut rows: Vec<(usize, squadprob_core::session::VehicleLoss)> = self.session.state.losses.iter().cloned().enumerate().collect();
        rows.sort_by(|a, b| a.1.t.total_cmp(&b.1.t));
        let mut del: Option<usize> = None;
        for (i, loss) in rows.iter().rev().take(12) {
            let ready = squadprob_core::session::EditState::respawn_at(loss);
            let timer = if loss.respawn_min <= 0.0 {
                "no respawn".to_string()
            } else if ready <= now {
                "back up".to_string()
            } else {
                format!("back in {:.0}s", ready - now)
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} · {} · −{:.0} tickets · {}", if loss.team == self.session.my_team { "ours" } else { "enemy" }, loss.vehicle, loss.tickets, timer)).size(11.0));
                if ui.small_button("x").on_hover_text("Remove this loss").clicked() {
                    del = Some(*i);
                }
            });
        }
        if let Some(i) = del {
            self.edit(|st, _| {
                if i < st.losses.len() {
                    st.losses.remove(i);
                }
            });
        }
    }

    /// Marks drawn at the viewed time, with their screen positions (for the marquee). Old positions of
    /// our units, and enemy marks that ended long ago, are not on the map, so a box can't pick them.
    fn visible_marks_on_screen(&self, rect: Rect) -> Vec<(MarkId, Pos2)> {
        let t = self.view_t;
        self.session
            .state
            .marks
            .iter()
            .filter(|m| m.t <= t + 0.5 && drawn_after_end(m, t))
            .map(|m| (m.id, self.mark_at(rect, m)))
            .collect()
    }

    /// Move every selected mark by the same offset in one undoable edit (#224).
    fn commit_move_set(&mut self, d: (f32, f32)) {
        let ids = self.selection.clone();
        if let Some(ids) = self.move_marks(&ids, d) {
            self.selection = ids;
        }
    }

    fn commit_move(&mut self, id: MarkId, to: (f32, f32)) {
        let Some((x, y)) = self.session.mark(id).map(|m| (m.x, m.y)) else { return };
        if let Some(ids) = self.move_marks(&[id], (to.0 - x, to.1 - y)) {
            self.selected = ids.first().copied();
        }
    }

    /// An enemy contact turned up elsewhere (#370): `hit` is a mark that was clicked, which it became, else it
    /// is placed again at `w` at the current time. Either way the two are linked as one group on the move.
    fn moved_to(&mut self, id: MarkId, w: (f32, f32), hit: Option<MarkId>) {
        let t = self.stamp_t();
        let Some(m) = self.session.mark(id).cloned() else { return };
        // a click on something it can't have become means the ground there
        let hit = hit.and_then(|h| self.session.mark(h)).filter(|h| h.id != id && h.kind.is_contact() && h.is_vehicle() == m.is_vehicle());
        if hit.map_or(t, |h| h.t) <= m.t {
            self.notice = Some("It can only move to a later sighting.".into());
            return;
        }
        let hit = hit.map(|h| h.id);
        let mut to = 0;
        self.edit(|st, next| {
            to = hit.unwrap_or_else(|| {
                let mut n = Mark::new(*next, m.kind, w.0, w.1, t);
                *next += 1;
                n.count = m.alive(t).max(1);
                n.label = m.label.clone();
                n.kit = m.kit.clone();
                n.vehicle = m.vehicle.clone();
                n.vclass = m.vclass.clone();
                let id = n.id;
                st.marks.push(n);
                id
            });
            st.link_moved(id, to);
        });
        self.selected = Some(to);
    }

    /// The speed a drag of `px` screen points gives: to the selected mark when it is being re-aimed, else to
    /// the mark of `kind` about to be placed. None when it takes no heading.
    fn drag_speed(&self, kind: MarkKind, px: f32) -> Option<f32> {
        let friendly = match self.tool {
            Tool::Select => self.selected.and_then(|id| self.session.mark(id)).and_then(|m| m.friendly),
            _ => Some(self.friendly_kind),
        };
        heading_kind(kind, friendly).then(|| speed_for_drag(vehicle_kind(kind, friendly), px))
    }

    /// Move marks by an offset. One of our units moved during the match starts a new position and keeps
    /// its history; anything else is corrected in place. Returns the ids now standing for `ids`, or
    /// None when nothing moved.
    fn move_marks(&mut self, ids: &[MarkId], d: (f32, f32)) -> Option<Vec<MarkId>> {
        if d.0.hypot(d.1) < 0.5 {
            return None;
        }
        // a HAB may move together with its FOB, and a FOB may not leave its HABs behind
        let t = self.stamp_t();
        if squadprob_core::fobhunt::move_strands_hab(&self.session.state.marks, ids, d, t) {
            self.notice = Some("Our HAB has to stay within 150 m of our FOB.".into());
            return None;
        }
        let (now, follow) = (self.now(), self.follow);
        let mut out = Vec::new();
        self.edit(|st, next| {
            for id in ids {
                let Some(m) = st.marks.iter_mut().find(|m| m.id == *id) else { continue };
                if m.kind == MarkKind::Friendly && follow && now - m.t > 5.0 && m.end.is_none() {
                    let mut n = m.clone();
                    m.end = Some(now);
                    // we moved it: the enemy did not destroy it (#225)
                    m.removed = matches!(m.friendly, Some(FriendlyKind::Fob | FriendlyKind::Hab));
                    n.id = *next;
                    *next += 1;
                    n.t = now;
                    n.displace(d, now);
                    out.push(n.id);
                    let to = n.id;
                    st.marks.push(n);
                    // the new position continues the old one (#354): one track, no removal
                    st.link_mark_chain(*id, to);
                } else {
                    m.displace(d, now);
                    out.push(m.id);
                }
            }
        });
        Some(out)
    }

    fn draw_layer(&self, painter: &egui::Painter, rect: Rect) {
        let layer = &self.data.layer;
        let ff = self.flag_frame();
        let flags = &ff.flags;
        if self.layer_on[2] {
            mapview::draw_border(painter, &self.view, rect, layer, (self.data.grid.w as f32 * self.data.grid.cell, self.data.grid.h as f32 * self.data.grid.cell));
        }
        if self.no_deploy_on {
            for z in &layer.no_deploy_zones {
                for sh in &z.shapes {
                    for ring in sh.outlines() {
                        let pts: Vec<Pos2> = ring.iter().map(|&(x, y)| self.to_screen(rect, x, y)).collect();
                        painter.add(egui::epaint::PathShape::closed_line(pts, Stroke::new(1.5, Color32::from_rgba_unmultiplied(255, 200, 40, 170))));
                    }
                }
            }
        }
        if self.layer_on[1] {
            mapview::draw_protection(painter, &self.view, rect, layer, self.session.my_team);
        }
        if self.layer_on[3] {
            mapview::draw_lanes(painter, &self.view, rect, layer, flags, &ff.sit);
        }
        let set_of = &ff.set_of;
        if self.layer_on[1] {
            mapview::draw_mains(painter, &self.view, rect, layer, self.session.my_team);
        }
        // each zone once, however many lanes list it; the same list takes the clicks (#155)
        for z in ff.zones.iter().filter(|z| z.open && self.layer_on[0]) {
            let pt = &layer.slots[z.slot].points[z.point];
            let st = z.state;
            // the flag's number in the capture sequence from our main (#118)
            let tag = z.number.map(|n| n.to_string()).unwrap_or_default();
            let p = self.to_screen(rect, pt.x, pt.y);
            // a flag the picks decide (one they hold beyond a flag of theirs, say) shows that state
            let col = style::flag_color(z.implied.unwrap_or(st));
            let alpha = if z.implied.is_some() { 0.7 } else { 1.0 };
            let r = mapview::draw_zone(painter, &self.view, rect, pt, col, alpha, st == FlagState::Active);
            if st == FlagState::ConfirmedNeutral {
                painter.circle_stroke(p, r + 3.0, Stroke::new(1.0, col));
            }
            mapview::draw_badge(painter, p, &tag, col.gamma_multiply(alpha), alpha);
            if self.view.zoom > 0.2 {
                let mut sets: Vec<usize> = z.copies.iter().filter(|c| c.1 == 0).filter_map(|c| set_of[c.0]).collect();
                sets.sort_unstable();
                sets.dedup();
                if !sets.is_empty() {
                    let sets: Vec<String> = sets.iter().map(|n| n.to_string()).collect();
                    style::label(painter, p + Vec2::new(0.0, -r - 2.0), Align2::CENTER_BOTTOM, &format!("Set {}", sets.join("/")), 11.0, style::ACCENT);
                }
            }
            let show_name = self.view.zoom > 0.35 || st != FlagState::Neutral;
            if show_name {
                style::label(painter, p + Vec2::new(0.0, r + 2.0), Align2::CENTER_TOP, &pt.name, 11.5, style::TEXT);
            }
        }
    }

    /// A friendly FOB's buildable radius (emplacements and HABs must stand within it of the radio)
    /// and its radio exclusion radius (the minimum spacing to another FOB), drawn as map rings (#219).
    fn fob_rings(&self, painter: &egui::Painter, p: Pos2) {
        let z = self.view.zoom;
        mapview::fob_rings(painter, p, z, self.data.meta.fob_exclusion, style::FRIEND);
    }

    fn draw_marks(&self, painter: &egui::Painter, rect: Rect) {
        let t = self.view_t;
        let z = self.view.zoom;
        let k = self.marker_size;
        let s = style::msize((8.0 + z * 14.0).clamp(7.0, 13.0), k);
        let mut marks: Vec<&Mark> = self.session.state.marks.iter().filter(|m| m.t <= t + 0.5).collect();
        // areas first, then spawns, then contacts, friendlies on top
        marks.sort_by_key(|m| match m.kind {
            MarkKind::Cleared => 0,
            MarkKind::Rally | MarkKind::Hab | MarkKind::Fob => 1,
            MarkKind::Friendly => 3,
            _ => 2,
        });
        for m in marks {
            let age = t - m.t;
            let ended = m.end.is_some_and(|e| e <= t);
            if !drawn_after_end(m, t) {
                continue;
            }
            let fade = match m.kind {
                MarkKind::Seen | MarkKind::Bearing => (-age / 240.0).exp().max(0.25),
                MarkKind::Sound | MarkKind::Death => (-age / 180.0).exp().max(0.25),
                MarkKind::Vehicle => (-age / 240.0).exp().max(0.3),
                MarkKind::Cleared => (-age / 90.0).exp().max(0.15),
                _ => 1.0,
            } * if ended { 0.4 } else { 1.0 };
            let p = self.mark_at(rect, m);
            // a continuation (#354): a faint dashed line back to where it flowed from
            if let Some(from) = m.prev.and_then(|pid| self.session.state.marks.iter().find(|q| q.id == pid)).filter(|q| q.t <= t) {
                let a = self.to_screen(rect, from.x, from.y);
                draw_link(painter, &[a, p]);
            }
            let sel = self.selected == Some(m.id) || self.selection.contains(&m.id);
            if m.kind == MarkKind::Cleared {
                let col = style::CLEARED;
                if m.poly.len() >= 3 {
                    let pts: Vec<Pos2> = m.poly.iter().map(|q| self.to_screen(rect, q.0, q.1)).collect();
                    let mut closed = pts.clone();
                    closed.push(pts[0]);
                    painter.add(Shape::line(closed, Stroke::new(2.0, col.gamma_multiply(fade))));
                    if sel {
                        for q in &pts {
                            painter.circle(*q, 5.0, style::BG, Stroke::new(2.0, style::ACCENT));
                        }
                    }
                } else {
                    let r = m.r.unwrap_or(75.0) * z;
                    painter.circle(p, r, col.gamma_multiply(0.12 * fade), Stroke::new(2.0, col.gamma_multiply(fade)));
                }
            }
            // displacement cue (#473): where a dragged mark came from
            if let Some((from, _)) = m.displacement() {
                let o = self.to_screen(rect, from.0, from.1) + bearings::icon_offset(m);
                if (p - o).length() > 4.0 {
                    painter.arrow(o, p - o, Stroke::new(1.0, style::ACCENT.gamma_multiply(0.6 * fade)));
                }
            }
            // known heading
            if let (Some(h), true) = (m.heading, m.takes_heading()) {
                let len = if m.speed == Some(0.0) { 0.0 } else { style::msize(26.0, k) };
                if len > 0.0 {
                    let col = if m.kind == MarkKind::Friendly { style::FRIEND } else { style::ENEMY };
                    painter.arrow(p, Vec2::new(h.cos(), h.sin()) * len, Stroke::new(2.0, col.gamma_multiply(fade)));
                }
            }
            // friendly sight / clearing radius
            if m.kind == MarkKind::Friendly && m.friendly.unwrap_or_default().observes() {
                let r = sight_range(&self.data.grid, &self.cfg, self.sight.as_deref(), m.x, m.y) * z;
                painter.circle_stroke(p, r, Stroke::new(1.0, style::FRIEND.gamma_multiply(0.5)));
            }
            if m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Fob) {
                self.fob_rings(painter, p);
            }
            match m.bearing {
                Some(_) => style::draw_bearing(painter, p, bearings::icon_offset(m).normalized(), s, fade, sel),
                None => style::draw_mark_of(painter, p, m, s, fade, sel),
            }
            if let Some(c) = m.callsign.as_deref().filter(|c| m.kind == MarkKind::Friendly && !c.is_empty()) {
                style::callsign_pill(painter, p, s, c, fade);
            }
            if ended {
                let d = s * 0.9;
                painter.line_segment([p + Vec2::new(-d, -d), p + Vec2::new(d, d)], Stroke::new(2.0, Color32::BLACK));
                painter.line_segment([p + Vec2::new(-d, d), p + Vec2::new(d, -d)], Stroke::new(2.0, Color32::BLACK));
            }
            // label: count, type, age
            let mut lbl = String::new();
            let alive = m.alive(t);
            if m.kind != MarkKind::Cleared && (alive > 1 || m.count > 1) {
                lbl.push_str(&format!("{alive}"));
                if alive != m.count {
                    lbl.push_str(&format!("/{}", m.count));
                }
            }
            if m.kind == MarkKind::Vehicle {
                if let Some(c) = m.vclass.as_ref() {
                    lbl.push(' ');
                    lbl.push_str(c);
                }
            }
            if m.kind == MarkKind::Friendly && !m.label.is_empty() {
                lbl.push(' ');
                lbl.push_str(&m.label);
            }
            if let Some(b) = m.bearing {
                lbl.push_str(&format!(" {:03.0}°", b.deg));
            }
            if (m.kind.is_contact() || m.kind == MarkKind::Bearing) && age > 5.0 {
                lbl.push_str(&format!(" {}", fmt_clock(age)));
            }
            let lbl = lbl.trim();
            if !lbl.is_empty() {
                let c = if m.kind == MarkKind::Friendly { style::FRIEND } else { style::TEXT };
                // a bearing's line may run off to the side, so its label goes below
                let (at, align) = if m.bearing.is_some() { (Vec2::new(0.0, s + 4.0), Align2::CENTER_TOP) } else { (Vec2::new(s + 3.0, -s * 0.2), Align2::LEFT_CENTER) };
                style::label(painter, p + at, align, lbl, style::label_pt(11.0, k), c.gamma_multiply(0.5 + 0.5 * fade));
            }
        }
    }

    /// The team's vehicles for the loss picker, one per name.
    /// The loss a "vehicle lost" outcome stands for (#105): its roster vehicle, lost at t.
    fn outcome_loss(&self, kind: &OutcomeKind, t: f32) -> Option<VehicleLoss> {
        let OutcomeKind::VehicleLost { side, vehicle: Some(raw), .. } = kind else { return None };
        let (team, v) = match side {
            Side::Mine => (self.session.my_team, self.my_vehicles.iter().find(|v| &v.raw_type == raw)),
            Side::Enemy => (self.session.enemy_team(), self.enemy_vehicles.get(raw)),
        };
        v.map(|v| VehicleLoss::from_roster(team, v, t))
    }

    /// A vehicle mark's roster entry and team: enemy vehicles from the enemy unit, our vehicle
    /// marks from ours.
    fn mark_roster_vehicle(&self, m: &Mark) -> Option<(u8, Vehicle)> {
        let raw = m.vehicle.as_ref()?;
        match m.kind {
            MarkKind::Vehicle => self.enemy_vehicles.get(raw).map(|v| (self.session.enemy_team(), v.clone())),
            MarkKind::Friendly if m.friendly == Some(FriendlyKind::Vehicle) => self.my_vehicles.iter().find(|v| &v.raw_type == raw).map(|v| (self.session.my_team, v.clone())),
            _ => None,
        }
    }

    fn team_roster(&self, team: u8) -> Vec<Vehicle> {
        if team == self.session.my_team {
            roster_list(self.my_vehicles.iter().cloned())
        } else {
            roster_list(self.enemy_roster.iter().cloned())
        }
    }

    fn flag_menu(&self, slot: usize, point: usize) -> Ring<ROp> {
        let items = FlagState::CYCLE.iter().map(|st| Node::leaf(st.label(), style::flag_color(*st), ROp::Flag { slot, point, state: *st })).collect();
        let p = &self.data.layer.slots[slot].points[point];
        let mut items: Vec<Node<ROp>> = items;
        items.push(Node::leaf("Inspect", style::ACCENT, ROp::Inspect(p.x, p.y, Some(format!("Flag {}", p.name)))).titled("Explain what the model says here, factor by factor"));
        Ring::new(p.name.clone(), items)
    }

    /// A placed exposure point's ring (#142, #199): adjust range, remove it, or every placed point.
    fn exposure_menu(&self, i: usize) -> Ring<ROp> {
        let n = self.session.state.exposure_points.len();
        let range_items = exposure::RANGES
            .iter()
            .map(|&r| {
                let lbl = format!("{r:.0} m");
                Node::leaf(lbl, style::ACCENT, ROp::ExposureRange(r)).titled(format!("Set visibility range to {r:.0} m"))
            })
            .collect();
        let mut items = vec![
            Node::sub("Range", style::ACCENT, Ring::new(format!("Range ({:.0} m)", self.exposure.range), range_items))
                .titled("Adjust visibility range"),
            Node::leaf("Remove", style::DANGER, ROp::Exposure(Some(i))).titled("Remove this visibility point"),
        ];
        if n > 1 {
            items.push(Node::leaf(format!("Remove all {n}"), style::DANGER, ROp::Exposure(None)).titled("Remove every placed visibility point"));
        }
        Ring::new("Visibility point", items)
    }

    fn empty_menu(&self, world: (f32, f32)) -> Ring<ROp> {
        let (x, y) = world;
        let place = move |kind, count, heading, radius, friendly| ROp::Place { kind, x, y, count, heading, radius, friendly, veh: None };
        let counts: [u32; 8] = [1, 2, 3, 4, 5, 6, 8, 10];
        // Seen / Heard: how many, then which way they go (or unknown)
        let counted = |kind: MarkKind| {
            let c = style::mark_color(kind);
            let items = counts
                .iter()
                .map(|&n| {
                    let heading = Ring {
                        title: "Heading".into(),
                        ..radial::heading_ring("Heading", place(kind, Some(n), None, None, None), move |h| place(kind, Some(n), Some(h), None, None), c)
                    };
                    Node::sub(n.to_string(), c, heading).titled(format!("{n} {}", kind.label().to_lowercase()))
                })
                .collect();
            Node::sub(kind.label(), c, Ring::new(if kind == MarkKind::Seen { "How many seen" } else { "How many heard" }, items))
                .titled(if kind == MarkKind::Seen { "Enemy infantry seen here" } else { "Enemy heard here" })
        };
        let mut items = vec![
            counted(MarkKind::Seen),
            counted(MarkKind::Sound),
            Node::leaf("Bearing", style::mark_color(MarkKind::Bearing), ROp::BearingFrom(x, y)).titled("Someone here called a direction to the enemy"),
        ];
        // Vehicle: the enemy team's vehicles for this layer (v1's list), each then a heading
        let veh_c = style::mark_color(MarkKind::Vehicle);
        let mut roster: Vec<&Vehicle> = self.enemy_vehicles.values().collect();
        roster.sort_by(|a, b| a.veh_type.cmp(&b.veh_type).then_with(|| a.name.cmp(&b.name)));
        let veh_nodes: Vec<(String, Node<ROp>)> = roster
            .iter()
            .map(|v| {
                let raw = v.raw_type.clone();
                let class = v.veh_type.clone();
                let (r2, c2) = (raw.clone(), class.clone());
                let vp = move |heading: Option<f32>| ROp::Place { kind: MarkKind::Vehicle, x, y, count: None, heading, radius: None, friendly: None, veh: Some((r2.clone(), c2.clone())) };
                let vp2 = vp.clone();
                let heading = radial::heading_ring(&v.name, vp(None), move |h| vp2(Some(h)), veh_c);
                (class.clone(), Node::sub(v.name.clone(), veh_c, heading).titled(format!("{} ({})", v.name, class)))
            })
            .collect();
        // a long list drills in by class first (MBT, IFV, ...), so every item has a number key
        let mut veh_items: Vec<Node<ROp>> = if veh_nodes.len() < 9 {
            veh_nodes.into_iter().map(|(_, n)| n).collect()
        } else {
            let mut classes: Vec<String> = veh_nodes.iter().map(|(c, _)| c.clone()).collect();
            classes.dedup();
            classes
                .iter()
                .map(|c| {
                    let kids: Vec<Node<ROp>> = veh_nodes.iter().filter(|(k, _)| k == c).map(|(_, n)| n.clone()).collect();
                    let label = if c.is_empty() { "Unknown".to_string() } else { c.clone() };
                    if kids.len() == 1 { kids.into_iter().next().unwrap() } else { Node::sub(label.clone(), veh_c, Ring::new(format!("Enemy {label}"), kids)) }
                })
                .collect()
        };
        veh_items.push(Node::sub(
            "Other",
            Color32::from_rgb(125, 135, 150),
            radial::heading_ring("Vehicle heading", place(MarkKind::Vehicle, None, None, None, None), move |h| place(MarkKind::Vehicle, None, Some(h), None, None), veh_c),
        ));
        items.push(Node::sub("Vehicle", veh_c, Ring::new(if roster.is_empty() { "Vehicle" } else { "Vehicle (enemy list)" }, veh_items)).titled("Enemy vehicle here"));
        // FOB deployables, ours and the enemy's (#275): nested in the FOB menus (#320)
        let deploy = |ours: bool, col: Color32| {
            Ring::new(
                if ours { "Our deployable" } else { "Enemy deployable" },
                DeployableGroup::ALL
                    .iter()
                    .map(|g| {
                        let kids = g.kinds().map(|d| Node::leaf(d.short(), col, ROp::Deploy { kind: d, ours, x, y }).titled(d.label())).collect();
                        Node::sub(g.label(), col, Ring::new(g.label(), kids)).titled(g.hint())
                    })
                    .collect(),
            )
        };
        let fob_c = style::mark_color(MarkKind::Fob);
        items.push(Node::sub(
            "FOB",
            fob_c,
            Ring::new(
                "Enemy FOB",
                [MarkKind::Rally, MarkKind::Hab, MarkKind::Fob]
                    .iter()
                    .map(|&k| Node::leaf(k.label(), style::mark_color(k), place(k, None, None, None, None)))
                    .chain(std::iter::once(Node::sub("Deploy", style::ENEMY, deploy(false, style::ENEMY)).titled("A deployable the enemy built: HMG, mortar, wire, ...")))
                    .collect(),
            ),
        ).titled("Enemy spawn: rally, HAB or FOB, and what they deploy"));
        // Vehicle lost (#33): whose, then which one from that team's roster
        let lost_c = style::ENEMY;
        let t = self.stamp_t();
        let (mine, enemy) = (self.session.my_team, self.session.enemy_team());
        let side = |label: &str, team: u8, c: Color32| {
            let roster = self.team_roster(team);
            (!roster.is_empty()).then(|| Node::sub(label, c, loss_ring(&format!("{label} vehicle lost"), team, &roster, t, c)))
        };
        let sides: Vec<Node<ROp>> = [side("Enemy", enemy, lost_c), side("Ours", mine, style::FRIEND)].into_iter().flatten().collect();
        // no roster for either unit: log by hand in the Vehicle losses panel instead
        if !sides.is_empty() {
            items.push(Node::sub("Lost", lost_c, Ring::new("Vehicle lost", sides)).titled("Vehicle lost: tickets and respawn timer"));
        }
        // clockwise from the top: what the enemy has on the right, then what happened and ours
        // on the left (#142)
        items.push(Node::leaf("Cleared", style::mark_color(MarkKind::Cleared), place(MarkKind::Cleared, None, None, None, None)).titled("We checked here: nobody"));
        items.push(Node::leaf("Death", style::mark_color(MarkKind::Death), place(MarkKind::Death, None, None, None, None)).titled("Teammate killed here"));
        let fr = style::FRIEND;
        let mut ours: Vec<Node<ROp>> = vec![{
            let squad_counts: [u32; 8] = [1, 2, 3, 4, 5, 6, 8, 9];
            Node::sub(
                "Squad",
                fr,
                Ring::new(
                    "How many of us",
                    squad_counts
                        .iter()
                        .map(|&n| Node::leaf(n.to_string(), fr, ROp::Place { kind: MarkKind::Friendly, x, y, count: Some(n), heading: None, radius: None, friendly: Some(FriendlyKind::Squad), veh: None }))
                        .collect(),
                ),
            )
        }];
        for k in FriendlyKind::ALL.iter().skip(1).filter(|k| **k != FriendlyKind::Deployable) {
            ours.push(Node::leaf(k.label(), fr, place(MarkKind::Friendly, None, None, None, Some(*k))));
        }
        ours.push(Node::sub("Deploy", fr, deploy(true, fr)).titled("A deployable of ours on a FOB"));
        items.push(Node::sub("Friendly", fr, Ring::new("Ours", ours)).titled("Ours: a squad (clears what it can see), or a FOB / emplacement to watch"));
        // at most 9 to a ring: Inspect is also in Ctrl+K and the View menu when this one is full
        if items.len() < 9 {
            items.push(Node::leaf("Inspect", style::ACCENT, ROp::Inspect(x, y, None)).titled("Explain what the model says here, factor by factor"));
        }
        Ring::new("", items)
    }

    /// A mark's ring (#143): only the actions that make sense for its kind. "Killed" is for
    /// enemy infantry only; a Death mark is one of ours, spawns burn or get destroyed, and a
    /// cleared area can only be deleted. Delete always sits at the bottom.
    fn mark_menu(&self, id: MarkId) -> Option<Ring<ROp>> {
        let m = self.session.mark(id)?;
        let mk = |op: MOp| ROp::Mark { id, op };
        let red = style::ENEMY;
        let grey = Color32::from_rgb(139, 152, 168);
        let t = self.view_t;
        let mut items: Vec<Node<ROp>> = Vec::new();
        let counts = |title: &str| {
            let c = [1u32, 2, 3, 4, 5, 6, 8, 10].iter().map(|&n| Node::leaf(n.to_string(), grey, mk(MOp::Count(n))).titled(format!("{n} in total"))).collect();
            Node::sub("Count", grey, Ring::new(title, c)).titled(format!("Set how many ({} now)", m.count))
        };
        let enemy_infantry = matches!(m.kind, MarkKind::Seen | MarkKind::Sound);
        let open = m.end.is_none_or(|e| e > t);
        if enemy_infantry {
            let alive = m.alive(t);
            if alive > 0 && open {
                let kills = (1..=alive.min(8))
                    .map(|n| Node::leaf(if n == alive { format!("All {n}") } else { n.to_string() }, red, mk(MOp::Kill(n))).titled(format!("We killed {n} of {alive} now")))
                    .collect();
                items.push(Node::sub("Killed", red, Ring::new(format!("Killed of {alive}"), kills)).titled("We killed some of them now"));
            }
            if !m.kills.is_empty() {
                items.push(Node::leaf("Undo kill", grey, mk(MOp::UndoKill)).titled("Take back the last kill"));
            }
        }
        match m.kind {
            MarkKind::Seen | MarkKind::Sound | MarkKind::Vehicle => {
                items.push(counts(if m.kind == MarkKind::Vehicle { "How many vehicles" } else { "How many" }));
                items.push(Node::sub("Heading", grey, radial::heading_ring("Heading", mk(MOp::Heading(None)), move |h| mk(MOp::Heading(Some(h))), grey)).titled("Which way they're going (? clears it)"));
                if m.speed != Some(0.0) {
                    items.push(Node::leaf("Holding", grey, mk(MOp::Hold)).titled("Not moving: holding this spot"));
                }
                items.push(Node::leaf(if m.solo { "Link again" } else { "Separate" }, grey, mk(MOp::Solo)).titled("Never auto-link with nearby marks"));
                if open {
                    items.push(Node::leaf("Moved", grey, mk(MOp::Moved)).titled("Seen again elsewhere: click where it is now, or the mark it became"));
                    if m.kind == MarkKind::Vehicle {
                        items.push(Node::leaf("Destroyed", red, mk(MOp::SetEnd(true))).titled("The vehicle is gone"));
                        if self.mark_roster_vehicle(m).is_some() {
                            items.push(Node::leaf("Lost", red, ROp::LoseMark(id)).titled("Destroyed: log the vehicle lost (tickets, respawn)"));
                        }
                    } else {
                        items.push(Node::leaf("Gone", grey, mk(MOp::SetEnd(true))).titled("They left: end this mark now"));
                    }
                } else {
                    items.push(Node::leaf("Restore", grey, mk(MOp::SetEnd(false))).titled("Bring the mark back"));
                }
            }
            MarkKind::Death => {
                // one of ours died here: no kills, no heading, nothing to destroy
                items.push(counts("How many of us died"));
                items.push(Node::leaf(if m.solo { "Link again" } else { "Separate" }, grey, mk(MOp::Solo)).titled("Never auto-link with nearby marks"));
            }
            MarkKind::Rally | MarkKind::Hab | MarkKind::Fob | MarkKind::Weapon => {
                if open {
                    // a rally is burned (its enemies' spawn is gone), not destroyed
                    let (label, tip) = if m.kind == MarkKind::Rally { ("Burned", "The rally is gone") } else { ("Destroyed", "Taken down") };
                    items.push(Node::leaf(label, red, mk(MOp::SetEnd(true))).titled(tip));
                } else {
                    items.push(Node::leaf("Restore", grey, mk(MOp::SetEnd(false))).titled("It's back"));
                }
            }
            MarkKind::Bearing => {
                items.push(counts("How many"));
                if m.solo {
                    items.push(Node::leaf("Combine", grey, mk(MOp::Solo)).titled("Goes with another call again when their lines cross"));
                } else if !self.called_with(id).is_empty() {
                    items.push(Node::leaf("Split", grey, mk(MOp::Solo)).titled("Not the same enemy as the other call"));
                }
                if open {
                    items.push(Node::leaf("Gone", grey, mk(MOp::SetEnd(true))).titled("They left: end this mark now"));
                } else {
                    items.push(Node::leaf("Restore", grey, mk(MOp::SetEnd(false))).titled("Bring the mark back"));
                }
            }
            MarkKind::Friendly => {
                if m.end.is_none() && m.friendly.unwrap_or_default().observes() {
                    items.push(Node::leaf("Contact", red, ROp::BearingFrom(m.x, m.y)).titled("Contact from here: they called a direction to the enemy"));
                }
                if m.friendly == Some(FriendlyKind::Squad) {
                    let c = [1u32, 2, 3, 4, 5, 6, 8, 9].iter().map(|&n| Node::leaf(n.to_string(), style::FRIEND, mk(MOp::Count(n)))).collect();
                    items.push(Node::sub("Count", style::FRIEND, Ring::new("How many of us", c)).titled(format!("Set how many ({} now)", m.count)));
                }
                if m.end.is_none() && matches!(m.friendly, Some(FriendlyKind::Fob | FriendlyKind::Hab | FriendlyKind::Deployable)) {
                    items.push(Node::leaf("Destroyed", style::ENEMY, mk(MOp::EndFriendly { removed: false })).titled("The enemy took it down: counts as enemy presence here"));
                    items.push(Node::leaf("Removed", style::FRIEND, mk(MOp::EndFriendly { removed: true })).titled("We dug it down or moved it: not enemy presence"));
                } else if m.end.is_none() {
                    items.push(Node::leaf("Left now", style::FRIEND, mk(MOp::SetEnd(true))).titled("We left this spot"));
                    if self.mark_roster_vehicle(m).is_some() {
                        items.push(Node::leaf("Lost", style::ENEMY, ROp::LoseMark(id)).titled("Destroyed: log our vehicle lost (tickets, respawn)"));
                    }
                } else {
                    items.push(Node::leaf("Back here", style::FRIEND, mk(MOp::SetEnd(false))).titled("We're back at this spot"));
                }
            }
            // a cleared area or a recorded impact can only be deleted
            MarkKind::Cleared | MarkKind::Impact => {}
        }
        if items.len() < 8 {
            items.push(Node::leaf("Inspect", style::ACCENT, ROp::Inspect(m.x, m.y, Some(format!("{} mark", m.kind.label())))).titled("Explain what the model says at this mark, factor by factor"));
        }
        items.push(Node::leaf("Delete", style::DANGER, mk(MOp::Delete)).titled("Remove this mark").at_bottom());
        let title = format!("{}{}", m.kind.label(), if m.count > 1 { format!(" ×{}", m.count) } else { String::new() });
        Some(Ring::new(title, items))
    }

    fn apply_rop(&mut self, op: ROp, settings: &mut Settings) {
        match op {
            ROp::Flag { slot, point, state } => {
                let s = &self.data.layer.slots[slot];
                let key = point_key(&s.id, &s.points[point].name);
                self.set_flag(key, state);
            }
            ROp::Place { kind, x, y, count, heading, radius, friendly, veh } => {
                let speed = heading.map(|_| default_speed(kind));
                self.place_spec(kind, x, y, count, heading, speed, radius, friendly, veh);
            }
            ROp::Deploy { kind, ours, x, y } => {
                self.place_deployable(kind, ours, x, y);
            }
            ROp::Mark { id, op } => self.apply_mop(id, op),
            ROp::Inspect(x, y, title) => self.inspect_at(x, y, title),
            ROp::Loss(loss) => self.edit(|st, _| st.losses.push(loss)),
            ROp::Exposure(Some(i)) => self.edit(|st, _| st.remove_exposure(i)),
            ROp::Exposure(None) => self.edit(|st, _| st.clear_exposure()),
            ROp::ExposureRange(r) => self.exposure.range = r,
            ROp::Route(Some(i)) => self.edit(|st, _| {
                if i < st.route.pts.len() {
                    st.route.pts.remove(i);
                }
            }),
            ROp::Route(None) => self.edit(|st, _| st.route.pts.clear()),
            ROp::RouteMode(m) => self.set_route_mode(m),
            ROp::RouteAvoidThreats(on) => self.set_route_avoid_threats(on, settings),
            ROp::BearingFrom(x, y) => self.start_bearing((x, y)),
            ROp::LoseMark(id) => {
                let t = self.stamp_t();
                let Some((team, v)) = self.session.mark(id).and_then(|m| self.mark_roster_vehicle(m)) else { return };
                self.edit(|st, _| {
                    if let Some(m) = st.marks.iter_mut().find(|m| m.id == id) {
                        m.end = Some(t.max(m.t));
                        st.losses.push(VehicleLoss::from_roster(team, &v, t.max(m.t)));
                    }
                });
            }
        }
    }

    fn apply_mop(&mut self, id: MarkId, op: MOp) {
        let t = self.stamp_t();
        if matches!(op, MOp::Delete) {
            self.selected = None;
            self.edit(|st, _| st.marks.retain(|m| m.id != id));
            return;
        }
        if matches!(op, MOp::Moved) {
            self.pending_move = Some(id);
            self.notice = Some("Click where it is now, or the mark it became. Esc cancels.".into());
            return;
        }
        self.edit(|st, _| {
            let Some(m) = st.marks.iter_mut().find(|m| m.id == id) else { return };
            match op {
                MOp::Delete | MOp::Moved => {}
                MOp::SetEnd(true) => m.end = Some(t.max(m.t)),
                MOp::SetEnd(false) => {
                    m.end = None;
                    m.removed = false;
                }
                MOp::EndFriendly { removed } => {
                    m.end = Some(m.end.unwrap_or(t).max(m.t));
                    m.removed = removed;
                }
                MOp::Kill(n) => m.kills.push(Kill { t: t.max(m.t), n }),
                MOp::UndoKill => {
                    m.kills.pop();
                }
                MOp::Count(n) => m.count = n,
                MOp::Heading(h) => {
                    m.heading = h;
                    m.speed = None;
                }
                MOp::Hold => {
                    m.speed = Some(0.0);
                    m.heading.get_or_insert(0.0);
                }
                MOp::Solo => m.solo = !m.solo,
            }
        });
    }

    /// The right-hand column of square map buttons, laid out like SquadCalc's map bar
    /// (github.com/sh4rkman/SquadCalc): map style, grid and heat; tools; view and history; save.
    fn map_tools(&mut self, ctx: &egui::Context, settings: &mut Settings, keymap: &Keymap) -> LiveEvent {
        let mut ev = LiveEvent::None;
        let rect = self.map_rect;
        if !rect.is_positive() {
            return ev;
        }
        let groups_h = 30.0 * 12.0 + 2.0 * 14.0 + 12.0 * 3.0;
        let top = (rect.center().y - groups_h * 0.5).max(self.legend_at(rect, 0.0).y + 54.0).min(rect.bottom() - groups_h - 6.0);
        egui::Area::new(egui::Id::unique("map-tools"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(rect.right() - 30.0 - 12.0, top))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                ui.set_width(30.0);
                let style_name = MAP_STYLES[map_style(settings)];
                let r = style::map_button(ui, style::ToolIcon::Layers, self.picker == Some(Picker::MapStyle), &format!("Map style: {style_name}"));
                self.picker_anchor[Picker::MapStyle as usize] = r.rect;
                if r.clicked() {
                    self.toggle_picker(Picker::MapStyle);
                }
                if style::map_button(ui, style::ToolIcon::Grid, settings.show_grid, "Grid and keypads").clicked() {
                    settings.show_grid = !settings.show_grid;
                }
                let (glyph, tip) = match settings.heat_mode {
                    HeatMode::Relative => ("%", "Heat shows: likelihood"),
                    HeatMode::Headcount => ("#", "Heat shows: expected headcount"),
                };
                let r = style::map_button(ui, style::ToolIcon::Text(glyph), self.picker == Some(Picker::Heat), tip);
                self.picker_anchor[Picker::Heat as usize] = r.rect;
                if r.clicked() {
                    self.toggle_picker(Picker::Heat);
                }
                ui.add_space(12.0);
                if style::map_button(ui, style::ToolIcon::Text("M"), self.matchup_open, "Matchup: both teams' vehicles and commander assets").clicked() {
                    self.matchup_open = !self.matchup_open;
                }
                if style::map_button(ui, style::ToolIcon::Crosshair, self.mortar_open, "Mortar calculator").clicked() {
                    self.mortar_open = !self.mortar_open;
                }
                let r = style::map_button(ui, style::ToolIcon::FobRadius, self.fobs.show.is_some() || self.picker == Some(Picker::Fobs), "Likely FOB spots, learned from past matches");
                self.picker_anchor[Picker::Fobs as usize] = r.rect;
                if r.clicked() {
                    self.toggle_picker(Picker::Fobs);
                }
                let tip = format!("Exposure: where a spot can be seen from ({})", keymap.text(Action::Exposure));
                let r = style::map_button(ui, style::ToolIcon::Eye, self.tool == Tool::Exposure || self.picker == Some(Picker::Exposure), &tip);
                self.picker_anchor[Picker::Exposure as usize] = r.rect;
                if r.clicked() {
                    self.toggle_picker(Picker::Exposure);
                }
                let tip = format!("Route along the roads, where it is seen from and its risk ({})", keymap.text(Action::Route));
                let r = style::map_button(ui, style::ToolIcon::Route, self.tool == Tool::Route || self.picker == Some(Picker::Route), &tip);
                self.picker_anchor[Picker::Route as usize] = r.rect;
                if r.clicked() {
                    self.toggle_picker(Picker::Route);
                }
                if style::map_button(ui, style::ToolIcon::Text("V"), settings.show_vehicles, "Include enemy vehicles in the heat").clicked() {
                    settings.show_vehicles = !settings.show_vehicles;
                }
                ui.add_space(12.0);
                if style::map_button(ui, style::ToolIcon::Fit, false, "Fit the map to the window").clicked() {
                    self.view.fitted = false;
                }
                if style::map_button_enabled(ui, style::ToolIcon::Undo, false, self.history.can_undo(), &format!("Undo ({})", keymap.text(Action::Undo))).clicked() {
                    self.undo();
                }
                if style::map_button_enabled(ui, style::ToolIcon::Redo, false, self.history.can_redo(), &format!("Redo ({})", keymap.text(Action::Redo))).clicked() {
                    self.redo();
                }
                ui.add_space(12.0);
                if style::map_button(ui, style::ToolIcon::Save, false, "Save this match as a .json file").clicked() {
                    ev = LiveEvent::Export;
                }
            });
        ev
    }

    /// Collapsible Team 1 vs Team 2 drawer (#290): vehicles, a detail card with Wiki / Squad Armor
    /// links, and commander assets. Closed, it draws nothing so the map stays clear.
    fn matchup_drawer(&mut self, ctx: &egui::Context) {
        if !self.matchup_open || !self.map_rect.is_positive() {
            return;
        }
        let rect = self.map_rect;
        let mut sel = self.matchup_sel;
        egui::Area::new(egui::Id::new("matchup-drawer"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(rect.left() + 12.0, rect.top() + 12.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_height((rect.height() - 40.0).max(120.0));
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            for team in [1u8, 2] {
                                ui.vertical(|ui| {
                                    ui.set_width(250.0);
                                    let unit = self.session.unit_of(team).and_then(|u| self.units.get(u));
                                    let mine = if team == self.session.my_team { " (ours)" } else { "" };
                                    ui.label(RichText::new(format!("Team {team}{mine}")).strong());
                                    let label = unit.map(|u| u.label()).unwrap_or_else(|| "no unit chosen".into());
                                    ui.label(RichText::new(label).size(11.0).color(style::TEXT_DIM));
                                    ui.label(RichText::new("Commander assets").size(11.0).strong());
                                    for a in COMMANDER_ASSETS {
                                        ui.label(RichText::new(format!("• {}", a.name)).size(11.0)).on_hover_text(a.tooltip());
                                    }
                                    ui.separator();
                                    let roster = unit.map(|u| matchup_roster(&u.vehicles)).unwrap_or_default();
                                    if roster.is_empty() {
                                        ui.label(RichText::new("No vehicles in the data.").size(11.0).color(style::TEXT_DIM));
                                    }
                                    for (i, v) in roster.iter().enumerate() {
                                        let on = sel == Some((team, i));
                                        let text = matchup_vehicle_line(v);
                                        let r = ui.selectable_label(on, RichText::new(text).size(11.0));
                                        if v.delay > 0.0 {
                                            ui.label(RichText::new(format!("   initial delay {:.0} min", v.delay)).size(10.0).color(Color32::from_rgb(230, 70, 70)));
                                        }
                                        if r.clicked() {
                                            sel = if on { None } else { Some((team, i)) };
                                        }
                                        if on {
                                            egui::Frame::group(ui.style()).show(ui, |ui| {
                                                if v.seats > 0 {
                                                    ui.label(RichText::new(format!("Crew: {}", v.seats)).size(11.0));
                                                } else {
                                                    ui.label(RichText::new("Crew: unknown").size(11.0).color(style::TEXT_DIM));
                                                }
                                                ui.horizontal(|ui| {
                                                    ui.hyperlink_to("Wiki", wiki_url(&v.name));
                                                    ui.hyperlink_to("Squad Armor", squad_armor_url(&v.name));
                                                });
                                            });
                                        }
                                    }
                                });
                            }
                        });
                    });
                });
            });
        self.matchup_sel = sel;
    }

    fn toggle_picker(&mut self, p: Picker) {
        self.place_page = PlacePage::First;
        self.picker = if self.picker == Some(p) {
            None
        } else {
            Some(p)
        };
    }

    /// Pick row `i` of the F or Friendly list. True when it opened another page, so the list stays open.
    fn pick_place(&mut self, ours: bool, i: usize) -> bool {
        match place_rows(ours, self.place_page).get(i).copied() {
            Some(PlaceRow::Groups) => {
                self.place_page = PlacePage::Groups;
                return true;
            }
            Some(PlaceRow::Group(g)) => {
                self.place_page = PlacePage::Group(g);
                return true;
            }
            Some(PlaceRow::Fob) => {
                self.tool = Tool::Place(MarkKind::Fob);
                self.poly.clear();
            }
            Some(PlaceRow::Friendly(k)) => {
                self.friendly_kind = k;
                self.tool = Tool::Place(MarkKind::Friendly);
                self.poly.clear();
            }
            Some(PlaceRow::Deploy(d)) => self.arm_deployable(d, ours),
            None => {}
        }
        false
    }

    /// The open option list (#107): beside its button, every option listed with the current one
    /// highlighted. Click or press its number to pick; Esc or a click elsewhere closes it.
    fn picker_ui(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        let Some(p) = self.picker else { return };
        let anchor = self.picker_anchor[p as usize];
        if !anchor.is_positive() {
            self.picker = None;
            return;
        }
        enum Icon {
            None,
            Glyph(&'static str),
            Mark(MarkKind, Option<FriendlyKind>),
            Deploy(DeployableKind, bool),
        }
        // (label, icon, current, enabled)
        let (title, opts): (&str, Vec<(&str, Icon, bool, bool)>) = match p {
            Picker::Exposure => {
                let on = self.tool == Tool::Exposure;
                let mut o: Vec<(&str, Icon, bool, bool)> = vec![("Off", Icon::None, !on, true)];
                for (k, r) in exposure::RANGES.iter().enumerate() {
                    o.push((EXPOSURE_RANGE_LABELS[k], Icon::None, on && self.exposure.range == *r, true));
                }
                o.push(("Clear placed points", Icon::None, false, !self.session.state.exposure_points.is_empty()));
                ("Exposure range (standing eye)", o)
            }
            Picker::Route => {
                let on = self.tool == Tool::Route;
                let is = |m| on && self.route_mode() == m;
                let avoid = self.route_avoid_threats(settings);
                (
                    "Route",
                    vec![
                        ("Off", Icon::None, !on, true),
                        ("Drive, along roads", Icon::None, is(RouteMode::Drive), true),
                        ("On foot", Icon::None, is(RouteMode::Foot), true),
                        (if avoid { "Ignore threats" } else { "Avoid threats (WEZ)" }, Icon::None, avoid, true),
                        (if self.route.show_origins { "Hide seen-from areas" } else { "Show seen-from areas" }, Icon::None, false, true),
                        ("Clear route", Icon::None, false, !self.session.state.route.is_empty()),
                    ],
                )
            }
            Picker::Lens => {
                let mut o: Vec<(&str, Icon, bool, bool)> = Lens::ALL.iter().map(|l| (l.label(), Icon::None, settings.lens == Some(*l), true)).collect();
                o.push(("Reset Lens", Icon::None, false, settings.lens.is_some()));
                o.push(("No Lens", Icon::None, settings.lens.is_none(), true));
                ("Tactical Lens", o)
            }
            Picker::Panels => ("Drawer", layout::Tab::ALL.iter().map(|t| (t.label(), Icon::None, self.tab == Some(*t), true)).collect()),
            Picker::Fobs => (
                "Likely FOB spots",
                fobspots::VIEWS.iter().map(|(n, v)| (*n, Icon::None, self.fobs.show == *v, true)).collect(),
            ),
            Picker::MapStyle => {
                let cur = map_style(settings);
                (
                    "Map style",
                    MAP_STYLES
                        .iter()
                        .enumerate()
                        .map(|(i, n)| (*n, Icon::None, i == cur, true))
                        .collect(),
                )
            }
            Picker::Heat => (
                "Heat shows",
                vec![
                    (
                        "Likelihood",
                        Icon::Glyph("%"),
                        settings.heat_mode == HeatMode::Relative,
                        true,
                    ),
                    (
                        "Expected headcount",
                        Icon::Glyph("#"),
                        settings.heat_mode == HeatMode::Headcount,
                        true,
                    ),
                ],
            ),
            Picker::RallyHab => (
                "Place",
                vec![
                    (
                        "Rally",
                        Icon::Mark(MarkKind::Rally, None),
                        self.tool == Tool::Place(MarkKind::Rally),
                        true,
                    ),
                    (
                        "HAB",
                        Icon::Mark(MarkKind::Hab, None),
                        self.tool == Tool::Place(MarkKind::Hab),
                        true,
                    ),
                ],
            ),
            Picker::Fob | Picker::Friendly => {
                let ours = p == Picker::Friendly;
                let armed = self.tool == Tool::Place(if ours { MarkKind::Friendly } else { MarkKind::Weapon });
                let deploy = armed && (!ours || self.friendly_kind == FriendlyKind::Deployable);
                let rows = place_rows(ours, self.place_page)
                    .into_iter()
                    .map(|r| match r {
                        PlaceRow::Fob => ("FOB", Icon::Mark(MarkKind::Fob, None), self.tool == Tool::Place(MarkKind::Fob), true),
                        PlaceRow::Friendly(k) => (k.label(), Icon::Mark(MarkKind::Friendly, Some(k)), armed && k == self.friendly_kind, true),
                        PlaceRow::Groups => ("Deployables", Icon::Glyph("›"), deploy, true),
                        PlaceRow::Group(g) => (g.label(), Icon::Glyph("›"), deploy && self.deploy_kind.group() == g, true),
                        PlaceRow::Deploy(d) => (d.label(), Icon::Deploy(d, ours), deploy && d == self.deploy_kind, true),
                    })
                    .collect();
                let title = match (self.place_page, ours) {
                    (PlacePage::First, false) => "Place enemy FOB / deployable",
                    (PlacePage::First, true) => "Place friendly",
                    (_, false) => "Place enemy deployable",
                    (_, true) => "Place our deployable",
                };
                (title, rows)
            }
        };
        // map buttons sit on the right edge, so their list opens to the left; the mark bar's open upward
        let (pos, pivot) = match p {
            Picker::MapStyle | Picker::Heat | Picker::Exposure | Picker::Fobs | Picker::Route => {
                (anchor.left_top() - Vec2::new(6.0, 0.0), Align2::RIGHT_TOP)
            }
            Picker::Lens | Picker::Panels => (anchor.left_bottom() + Vec2::new(0.0, 6.0), Align2::LEFT_TOP),
            _ => (anchor.left_top() - Vec2::new(0.0, 10.0), Align2::LEFT_BOTTOM),
        };
        let mut pick: Option<usize> = None;
        let area = egui::Area::new(egui::Id::unique("live-picker"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .pivot(pivot)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_premultiplied(17, 17, 17, 245))
                    .stroke(Stroke::new(1.0, Color32::from_white_alpha(28)))
                    .corner_radius(3.0)
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                        ui.label(RichText::new(title).size(10.5).color(style::TEXT_DIM));
                        for (i, (label, icon, cur, enabled)) in opts.iter().enumerate() {
                            let sense = if *enabled {
                                Sense::click()
                            } else {
                                Sense::hover()
                            };
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(170.0, 26.0), sense);
                            let pt = ui.painter();
                            let fill = if *cur {
                                style::ACCENT
                            } else if *enabled && resp.hovered() {
                                Color32::from_rgb(52, 52, 54)
                            } else {
                                Color32::TRANSPARENT
                            };
                            pt.rect_filled(rect, 3.0, fill);
                            let col = if *enabled {
                                style::TEXT
                            } else {
                                Color32::from_gray(90)
                            };
                            let ic = rect.left_center() + Vec2::new(13.0, 0.0);
                            match icon {
                                Icon::None => {}
                                Icon::Glyph(g) => {
                                    pt.text(
                                        ic,
                                        Align2::CENTER_CENTER,
                                        *g,
                                        egui::FontId::proportional(14.0),
                                        col,
                                    );
                                }
                                Icon::Mark(k, f) => {
                                    style::draw_mark(pt, ic, *k, *f, 7.0, 1.0, false)
                                }
                                Icon::Deploy(d, ours) => style::draw_deployable(pt, ic, *d, *ours, 7.0, 1.0, false),
                            }
                            let tx = if matches!(icon, Icon::None) {
                                8.0
                            } else {
                                26.0
                            };
                            pt.text(
                                rect.left_center() + Vec2::new(tx, 0.0),
                                Align2::LEFT_CENTER,
                                *label,
                                egui::FontId::proportional(12.5),
                                col,
                            );
                            pt.text(
                                rect.right_center() - Vec2::new(6.0, 0.0),
                                Align2::RIGHT_CENTER,
                                (i + 1).to_string(),
                                egui::FontId::monospace(11.0),
                                style::TEXT_DIM,
                            );
                            let resp = if *enabled {
                                resp
                            } else {
                                resp.on_hover_text(match p { Picker::Route => "No route drawn", Picker::Lens => "No Lens is active", _ => "No points placed" })
                            };
                            if resp.clicked() {
                                pick = Some(i);
                            }
                        }
                    });
            })
            .response;
        if !ctx.egui_wants_keyboard_input() {
            let keys = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
                Key::Num9,
            ];
            ctx.input(|i| {
                for (k, key) in keys.iter().enumerate() {
                    if i.key_pressed(*key) && !i.modifiers.any() && opts.get(k).is_some_and(|o| o.3)
                    {
                        pick = Some(k);
                    }
                }
            });
        }
        let outside = ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|q| !area.rect.contains(q) && !anchor.contains(q))
        });
        if let Some(i) = pick {
            match p {
                Picker::MapStyle => {
                    settings.map_look = i as u8;
                }
                Picker::Heat => {
                    settings.heat_mode = if i == 0 {
                        HeatMode::Relative
                    } else {
                        HeatMode::Headcount
                    }
                }
                Picker::Fobs => self.fobs.show = fobspots::VIEWS[i].1,
                Picker::RallyHab => {
                    self.tool = Tool::Place(if i == 0 {
                        MarkKind::Rally
                    } else {
                        MarkKind::Hab
                    });
                    self.poly.clear();
                }
                Picker::Fob | Picker::Friendly => {
                    if self.pick_place(p == Picker::Friendly, i) {
                        return;
                    }
                }
                Picker::Lens => match Lens::ALL.get(i) {
                    Some(l) => self.apply_lens(*l, settings),
                    None if i == Lens::ALL.len() => {
                        if let Some(l) = settings.lens {
                            self.apply_lens(l, settings);
                        }
                    }
                    None => settings.lens = None,
                },
                Picker::Panels => {
                    if let Some(t) = layout::Tab::ALL.get(i) {
                        self.tab = if self.tab == Some(*t) { None } else { Some(*t) };
                    }
                }
                Picker::Route => match i {
                    0 => {
                        if self.tool == Tool::Route {
                            self.tool = Tool::Select;
                        }
                    }
                    1 | 2 => {
                        self.set_route_mode(if i == 1 { RouteMode::Drive } else { RouteMode::Foot });
                        self.tool = Tool::Route;
                        self.route_drawing = true;
                        self.poly.clear();
                    }
                    3 => {
                        let on = !self.route_avoid_threats(settings);
                        self.set_route_avoid_threats(on, settings);
                    }
                    4 => self.route.show_origins = !self.route.show_origins,
                    _ => self.edit(|st, _| st.route.pts.clear()),
                },
                Picker::Exposure => {
                    if i == 0 {
                        if self.tool == Tool::Exposure {
                            self.tool = Tool::Select;
                        }
                    } else if let Some(r) = exposure::RANGES.get(i - 1) {
                        self.exposure.range = *r;
                        self.tool = Tool::Exposure;
                        self.poly.clear();
                    } else {
                        self.edit(|st, _| st.clear_exposure());
                    }
                }
            }
            self.picker = None;
        } else if outside {
            self.picker = None;
        }
    }

    fn hud(&self, painter: &egui::Painter, rect: Rect, settings: &Settings) {
        let readout = self.hover_world.filter(|_| !settings.show_coord_tip).map(|(x, y)| {
            // without the cursor tooltip the rollout and defilade readouts go on this line (#419, #420)
            let mut s = style::grid_ref_sub(x, y);
            for (_, t, _) in self.exp_hover_rows(x, y) {
                s += "  ·  ";
                s += &t;
            }
            s
        });
        self.draw_hint(painter, rect, readout);
        let w = 180.0;
        let lr = Rect::from_min_size(self.legend_at(rect, w), Vec2::new(w, 12.0));
        for k in 0..60 {
            let v = k as f32 / 59.0;
            let [r, g, b, a] = style::heat_with_palette(v, 1.0, settings.heat_palette);
            let x0 = lr.left() + v * (w - 3.0);
            painter.rect_filled(Rect::from_min_size(Pos2::new(x0, lr.top()), Vec2::new(w / 60.0 + 1.0, 12.0)), 0.0, Color32::from_rgba_unmultiplied(r, g, b, a));
        }
        let elev = self.hover_world.and_then(|(x, y)| self.data.height_at(x, y));
        self.draw_c2_telemetry_strip(painter, rect, settings, elev);
        painter.rect_stroke(lr, 0.0, Stroke::new(1.0, Color32::from_black_alpha(200)), StrokeKind::Outside);
        let (title, hi) = match settings.heat_mode {
            HeatMode::Relative => (
                "Enemy likelihood (relative)".to_string(),
                format!("top ≈ {} within {:.0} m", coordtip::near_count(self.heat_peak), coordtip::NEAR_R),
            ),
            HeatMode::Headcount => ("Expected enemies".to_string(), format!("{:.0}+ within {:.0} m", self.heat_peak, coordtip::NEAR_R)),
        };
        style::label(painter, lr.left_bottom() + Vec2::new(0.0, 3.0), Align2::LEFT_TOP, &title, 11.0, style::TEXT);
        style::label(painter, lr.right_bottom() + Vec2::new(0.0, 16.0), Align2::RIGHT_TOP, &hi, 10.5, style::TEXT_DIM);
        if self.view_t > self.now() + 1.0 {
            let txt = format!("FORECAST  +{}", fmt_clock(self.view_t - self.now()));
            style::label(painter, Pos2::new(rect.center().x, self.chrome_top(rect) + 16.0), Align2::CENTER_TOP, &txt, 16.0, Color32::from_rgb(200, 175, 255));
        } else if !self.follow {
            style::label(painter, Pos2::new(rect.center().x, self.chrome_top(rect) + 16.0), Align2::CENTER_TOP, &format!("PAST  {}", fmt_clock(self.view_t)), 16.0, style::ACCENT);
        }
    }
}

/// The exposure range list's labels, matching `exposure::RANGES`.
/// Respawn screen camera indicator (#271): half the view angle, the wedge length on the 2D map (screen
/// points) and on the 3D map (metres).
const RESPAWN_CAM_HALF_FOV: f32 = 0.49;
const RESPAWN_CAM_SCREEN_LEN: f32 = 46.0;
const RESPAWN_CAM_WORLD_LEN: f32 = 150.0;

/// Height of the respawn screen camera above the ground under it (m). `z` is an absolute game height, and
/// `datum` lines those up with our ground (`zones3d::datum`). Without one it is a guess of 60 m, and it is
/// never put below 2 m.
fn respawn_cam_up(z: f32, ground: f32, datum: Option<f32>) -> f32 {
    datum.map_or(60.0, |d| z + d - ground).max(2.0)
}

/// How far a weapon's barrel is above the ground it stands on (m). A guess, on the low side: it keeps a flat
/// shot off the bumps right in front of it.
const MUZZLE_UP: f32 = 1.0;

/// The dashed line from a mark back to where it moved from (#354): light over dark, so it shows on every map style.
fn draw_link(painter: &egui::Painter, pts: &[Pos2]) {
    painter.extend(Shape::dashed_line(pts, Stroke::new(3.0, Color32::from_black_alpha(130)), 6.0, 5.0));
    painter.extend(Shape::dashed_line(pts, Stroke::new(1.5, Color32::from_white_alpha(220)), 6.0, 5.0));
}

/// Translucent view wedge from `apex` out to `left` and `right`, and the camera's dot at `eye` (#271).
fn draw_respawn_cam(painter: &egui::Painter, apex: Pos2, left: Pos2, right: Pos2, eye: Pos2) {
    let col = style::ACCENT;
    painter.add(Shape::convex_polygon(vec![apex, left, right], col.gamma_multiply(0.14), Stroke::new(1.0, col.gamma_multiply(0.8))));
    painter.circle_filled(eye, 4.0, col);
    painter.circle_stroke(eye, 4.0, Stroke::new(1.0, Color32::from_black_alpha(200)));
}

const EXPOSURE_RANGE_LABELS: [&str; 5] =["300 m", "600 m", "1 km", "1.5 km", "2.5 km"];

/// The map styles, in the order the map style list shows them (`Settings.map_look`).
const MAP_STYLES: [&str; 4] = ["Game picture", "Topographic", "Topographic, dark", "Topographic, height colours"];

fn map_style(settings: &Settings) -> usize {
    (settings.map_look as usize).min(MAP_STYLES.len() - 1)
}

fn vehicle_combo(ui: &mut egui::Ui, id: impl std::hash::Hash + std::fmt::Debug, roster: &[Vehicle], vehicle: &mut Option<String>, vclass: &mut Option<String>) {
    let cur = vehicle
        .as_ref()
        .and_then(|v| roster.iter().find(|r| &r.raw_type == v))
        .map(|r| format!("{} ({})", r.name, r.veh_type))
        .or_else(|| vclass.clone())
        .unwrap_or_else(|| "Vehicle type (optional)".into());
    egui::ComboBox::from_id_salt(id).width(ui.available_width().min(260.0)).selected_text(cur).show_ui(ui, |ui| {
        if ui.selectable_label(vehicle.is_none() && vclass.is_none(), "Unknown").clicked() {
            *vehicle = None;
            *vclass = None;
        }
        let mut seen = std::collections::HashSet::new();
        for r in roster {
            if !seen.insert(r.raw_type.clone()) {
                continue;
            }
            if ui.selectable_label(vehicle.as_deref() == Some(&r.raw_type), format!("{} ({})", r.name, r.veh_type)).clicked() {
                *vehicle = Some(r.raw_type.clone());
                *vclass = Some(r.veh_type.clone());
            }
        }
        ui.separator();
        for c in ["MBT", "IFV", "APC", "MRAP", "LTV", "TRAN", "LOGI", "UH", "AH", "BOAT"] {
            if ui.selectable_label(vehicle.is_none() && vclass.as_deref() == Some(c), c).clicked() {
                *vehicle = None;
                *vclass = Some(c.to_string());
            }
        }
    });
}

/// Cache key for a Bearing mark's elevation profile: changes when the mark moves or turns.
fn bearing_profile_key(id: MarkId, x: f32, y: f32, deg: f32) -> u64 {
    let mut h = (id as u64).wrapping_mul(1009).wrapping_add((deg * 10.0) as u64);
    h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(x.to_bits() as u64);
    h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(y.to_bits() as u64);
    h ^ (h >> 29)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearing_profile_key_changes_when_moved() {
        let a = bearing_profile_key(7, 100.0, 200.0, 45.0);
        assert_ne!(a, bearing_profile_key(7, 150.0, 200.0, 45.0));
        assert_ne!(a, bearing_profile_key(7, 100.0, 250.0, 45.0));
        assert_ne!(a, bearing_profile_key(7, 100.0, 200.0, 90.0));
        assert_ne!(a, bearing_profile_key(8, 100.0, 200.0, 45.0));
        assert_eq!(a, bearing_profile_key(7, 100.0, 200.0, 45.0));
    }

    fn veh(name: &str, class: &str, tickets: f32, respawn: f32) -> Vehicle {
        serde_json::from_value(serde_json::json!({"type": name, "rawType": format!("BP_{name}"), "vehType": class, "tickets": tickets, "respawn": respawn})).unwrap()
    }

    /// Closing the mortar window drops a half-finished pick (#449).
    #[test]
    fn closing_mortar_window_clears_pick() {
        let (mut l, ctx) = testlive::live();
        let mut settings = Settings::default();
        l.mortar_open = false;
        l.mortar_pick = Some(true);
        l.mortar_panel(&ctx, &mut settings);
        assert_eq!(l.mortar_pick, None);
    }

    /// Esc cancels one active pick at a time and leaves the selection alone (#449).
    #[test]
    fn select_cancels_pending_picks_without_clearing_selection() {
        let (mut l, _ctx) = testlive::live();
        let mut settings = Settings::default();
        l.selected = Some(1);
        l.mortar_pick = Some(false);
        l.exp.pending_strike = Some((1, l.exp.strike_asset));
        l.handle_actions(&[Action::Select], &mut settings);
        assert!(l.exp.pending_strike.is_none());
        assert_eq!(l.mortar_pick, Some(false));
        assert_eq!(l.selected, Some(1));
        l.handle_actions(&[Action::Select], &mut settings);
        assert_eq!(l.mortar_pick, None);
        assert_eq!(l.selected, Some(1));
    }

    #[test]
    fn short_roster_is_one_ring_of_losses() {
        let roster = roster_list([veh("M1A2", "MBT", 15.0, 15.0), veh("M2A3", "IFV", 10.0, 10.0), veh("M1A2", "MBT", 15.0, 15.0)]);
        assert_eq!(roster.len(), 2);
        let ring = loss_ring("Enemy vehicle lost", 2, &roster, 60.0, Color32::RED);
        assert_eq!(ring.items.len(), 2);
        let Some(ROp::Loss(l)) = ring.items.iter().find(|n| n.label == "M1A2").and_then(|n| n.act.clone()) else { panic!("leaf") };
        assert_eq!((l.team, l.tickets, l.respawn_min, l.t), (2, 15.0, 15.0, 60.0));
    }

    #[test]
    fn long_roster_drills_in_by_class() {
        let mut v: Vec<Vehicle> = (0..8).map(|i| veh(&format!("Truck {i}"), "TRAN", 3.0, 3.0)).collect();
        v.push(veh("T-90A", "MBT", 15.0, 15.0));
        v.push(veh("BMP-2", "IFV", 10.0, 10.0));
        let roster = roster_list(v);
        let ring = loss_ring("Enemy vehicle lost", 2, &roster, 0.0, Color32::RED);
        let labels: Vec<&str> = ring.items.iter().map(|n| n.label.as_str()).collect();
        assert_eq!(labels, ["BMP-2", "T-90A", "TRAN"]);
        assert_eq!(ring.items[2].kids.as_ref().map(|k| k.items.len()), Some(8));
    }

    #[test]
    fn matchup_roster_keeps_delayed_entries_and_formats_minutes() {
        let mut delayed = veh("M1A2", "MBT", 15.0, 20.0);
        delayed.delay = 10.0;
        let drone = veh("Drone", "UH", 0.0, 0.0);
        let r = matchup_roster(&[delayed.clone(), drone.clone(), veh("M1A2", "MBT", 15.0, 20.0)]);
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].name.as_str(), r[0].delay), ("M1A2", 0.0));
        assert_eq!((r[1].name.as_str(), r[1].delay), ("M1A2", 10.0));
        assert_eq!(matchup_vehicle_line(&r[0]), "MBT M1A2 x1 · 15 tix · 20 min");
        assert_eq!(matchup_vehicle_line(&drone), "UH Drone x1 · 0 tix · no respawn");
    }
}

#[cfg(test)]
mod move_tests {
    use super::*;

    /// Our squad, FOB and its HAB, all placed at 0:00, in a match ten minutes in.
    fn live() -> Live {
        let (mut l, _) = testlive::live();
        l.session.clock.start_wall_ms = Some(wall_ms() - 600_000);
        l.view_t = l.now();
        l.follow = true;
        for (id, kind, x) in [(1, FriendlyKind::Squad, 300.0), (2, FriendlyKind::Fob, 400.0), (3, FriendlyKind::Hab, 450.0)] {
            let mut m = Mark::new(id, MarkKind::Friendly, x, 1000.0, 0.0);
            m.friendly = Some(kind);
            l.session.state.marks.push(m);
        }
        l.session.next_id = 4;
        l
    }

    /// Dragging any kind records where it came from (#473), and undo takes it back.
    #[test]
    fn every_kind_records_its_displacement() {
        for kind in MarkKind::ALL {
            let mut l = live();
            l.follow = false;
            l.session.state.marks = vec![Mark::new(9, kind, 100.0, 200.0, 0.0)];
            l.commit_move(9, (160.0, 280.0));
            let m = l.session.mark(9).unwrap();
            assert_eq!(m.displacement(), Some(((100.0, 200.0), (160.0, 280.0))), "{kind:?}");
            assert!(m.moved_at.is_some());
            l.undo();
            assert_eq!(l.session.mark(9).unwrap().displacement(), None, "{kind:?} undone");
        }
    }

    #[test]
    fn a_group_keeps_its_history_and_a_hab_may_move_with_its_fob() {
        let mut l = live();
        l.selection = vec![1, 2, 3];
        l.commit_move_set((500.0, 0.0));
        let marks = &l.session.state.marks;
        assert_eq!(marks.len(), 6, "three old positions and three new ones");
        assert!(marks[..3].iter().all(|m| m.end.is_some()) && marks[3..].iter().all(|m| m.end.is_none()));
        assert_eq!((marks[0].x, marks[3].x, marks[5].x), (300.0, 800.0, 950.0));
        assert_eq!(l.selection, vec![4, 5, 6], "the group stays selected at its new place");
        // moved, not destroyed: no enemy presence where the FOB and HAB stood
        assert!(marks.iter().all(|m| m.friendly_destroyed_at().is_none() || m.friendly == Some(FriendlyKind::Squad)));

        l.selection = vec![6];
        l.commit_move_set((400.0, 0.0));
        assert_eq!(l.session.state.marks.len(), 6, "a HAB alone can't leave its FOB");
        assert!(l.notice.is_some());
    }

    #[test]
    fn a_fob_moved_by_itself_was_not_destroyed() {
        let mut l = live();
        l.commit_move(2, (420.0, 1000.0));
        let old = l.session.mark(2).unwrap();
        assert!(old.end.is_some() && old.removed);
        assert!(!l.session.mark(4).unwrap().removed);
        assert_eq!(l.selected, Some(4));
    }

    #[test]
    fn number_keys_reach_every_deployable() {
        for ours in [false, true] {
            let mut l = live();
            let mut reached = Vec::new();
            // walk every page, picking each row in turn
            let mut pages = vec![PlacePage::First];
            while let Some(page) = pages.pop() {
                let n = place_rows(ours, page).len();
                assert!(n <= 9, "{page:?} has {n} rows");
                for i in 0..n {
                    l.place_page = page;
                    l.deploy_kind = DeployableKind::Hmg;
                    l.tool = Tool::Select;
                    if l.pick_place(ours, i) {
                        pages.push(l.place_page);
                    } else if l.tool == Tool::Place(MarkKind::Weapon) || (ours && l.friendly_kind == FriendlyKind::Deployable) {
                        reached.push(l.deploy_kind);
                    }
                }
            }
            assert_eq!(reached.len(), DeployableKind::ALL.len());
            assert!(DeployableKind::ALL.iter().all(|d| reached.contains(d)), "{reached:?}");
        }
    }

    #[test]
    fn a_friendly_deployable_can_be_removed_or_deleted() {
        let mut l = live();
        let id = l.place_deployable(DeployableKind::Hmg, true, 500.0, 1000.0);
        let ring = l.mark_menu(id).expect("menu for a friendly deployable");
        let labels: Vec<String> = ring.items.iter().map(|n| n.label.to_string()).collect();
        assert!(labels.iter().any(|s| s == "Removed") && labels.iter().any(|s| s == "Delete"), "{labels:?}");
        l.apply_mop(id, MOp::EndFriendly { removed: true });
        let m = l.session.mark(id).unwrap();
        assert!(m.end.is_some() && m.removed);
        l.selected = Some(id);
        l.apply_mop(id, MOp::Delete);
        assert!(l.session.mark(id).is_none());
        assert_eq!(l.selected, None);
    }

    #[test]
    fn a_box_picks_only_marks_that_are_drawn() {
        let mut l = live();
        l.commit_move(1, (320.0, 1000.0));
        l.session.state.marks.push(Mark { end: Some(10.0), ..Mark::new(9, MarkKind::Rally, 310.0, 1000.0, 0.0) });
        l.view_t = l.now();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(800.0));
        let ids: Vec<MarkId> = l.visible_marks_on_screen(rect).iter().map(|m| m.0).collect();
        assert_eq!(ids, vec![2, 3, 4], "not the squad's old position, nor a rally gone long ago");
    }
}

#[cfg(test)]
mod hunt_note_tests {
    use super::*;

    /// The search areas say why there are none, and stop saying it once there is one (#236).
    #[test]
    fn missing_search_areas_are_explained() {
        let (mut l, _) = testlive::live();
        l.view_t = 10.0;
        l.update_hunts();
        assert!(l.no_hunts_reason().unwrap().starts_with("Appears once"));
        l.session.state.marks.push(Mark::new(1, MarkKind::Hab, 1200.0, 1000.0, 0.0));
        l.session.revision += 1;
        l.update_hunts();
        assert!(!l.hunts.is_empty() && l.no_hunts_reason().is_none());
        l.session.state.marks.push(Mark::new(2, MarkKind::Fob, 1210.0, 1000.0, 0.0));
        l.session.revision += 1;
        l.update_hunts();
        assert!(l.no_hunts_reason().unwrap().starts_with("Nothing to search"));
    }
}

#[cfg(test)]
mod respawn_cam_tests {
    use super::*;

    /// The camera stands at its game height once the capture zones say how that lines up with our ground
    /// (#361): 40 m above ground that is 100 m up, when game heights read 130 m lower than ours.
    #[test]
    fn the_camera_height_follows_the_zones() {
        assert_eq!(respawn_cam_up(10.0, 100.0, Some(130.0)), 40.0);
        assert_eq!(respawn_cam_up(-90.0, 100.0, Some(130.0)), 2.0, "never in the ground");
        assert_eq!(respawn_cam_up(10.0, 100.0, None), 60.0);
    }
}

#[cfg(test)]
mod reach_tests {
    use super::*;

    fn weapon(id: MarkId, kind: DeployableKind) -> Mark {
        let mut m = Mark::new(id, MarkKind::Weapon, 200.0 + 100.0 * id as f32, 900.0, 0.0);
        m.deployable = Some(kind);
        m
    }

    fn shaded(l: &mut Live, ctx: &egui::Context, n: usize) -> Vec<MarkId> {
        testlive::wait("the reach overlays", || {
            l.sync_reach(ctx, true);
            l.reach.overlays().count() >= n
        });
        let mut ids: Vec<MarkId> = l.reach.overlays().map(|o| o.key.id).collect();
        ids.sort();
        ids
    }

    /// Kinds without range data don't push the others out, and the selected one is always shaded (#362).
    #[test]
    fn every_emplacement_with_a_range_gets_its_turn() {
        let (mut l, ctx) = testlive::live();
        l.view_t = 10.0;
        l.exposure.surface = Some(Arc::new(squadprob_core::viewshed::Surface::new(2000.0, 2000.0, None, 40.0)));
        l.session.state.marks = (1..=8).map(|i| weapon(i, DeployableKind::Sandbags)).collect();
        l.session.state.marks.push(weapon(9, DeployableKind::Mortar));
        assert_eq!(shaded(&mut l, &ctx, 1), vec![9]);
        // more than are kept: the one marked first is out until it is selected
        l.session.state.marks = (1..=10).map(|i| weapon(i, DeployableKind::Mortar)).collect();
        assert!(!shaded(&mut l, &ctx, 8).contains(&1));
        l.selected = Some(1);
        testlive::wait("the selected one", || {
            l.sync_reach(&ctx, true);
            l.reach.overlays().any(|o| o.key.id == 1)
        });
    }
}

#[cfg(test)]
mod drag_speed_tests {
    use super::*;

    /// Re-aiming follows the unit that is dragged, not the type armed for placing (#369).
    #[test]
    fn re_aiming_uses_the_selected_unit() {
        let (mut l, _) = testlive::live();
        let ours = |id, fk| Mark { friendly: Some(fk), ..Mark::new(id, MarkKind::Friendly, 100.0, 100.0, 0.0) };
        l.session.state.marks = vec![ours(1, FriendlyKind::Squad), ours(2, FriendlyKind::Vehicle)];
        let (on_foot, driving) = (Some(speed_for_drag(false, 200.0)), Some(speed_for_drag(true, 200.0)));
        l.tool = Tool::Select;
        for armed in [FriendlyKind::Fob, FriendlyKind::Squad, FriendlyKind::Vehicle] {
            l.friendly_kind = armed;
            l.selected = Some(1);
            assert_eq!(l.drag_speed(MarkKind::Friendly, 200.0), on_foot, "{armed:?} armed");
            l.selected = Some(2);
            assert_eq!(l.drag_speed(MarkKind::Friendly, 200.0), driving, "{armed:?} armed");
        }
        // placing goes by what is armed, whatever is selected
        l.tool = Tool::Place(MarkKind::Friendly);
        assert_eq!(l.drag_speed(MarkKind::Friendly, 200.0), driving);
        l.friendly_kind = FriendlyKind::Fob;
        assert_eq!(l.drag_speed(MarkKind::Friendly, 200.0), None);
        assert_eq!(l.drag_speed(MarkKind::Vehicle, 200.0), driving);
    }
}

#[cfg(test)]
mod moved_tests {
    use super::*;

    /// "Moved" on a contact's ring, then a click: on the ground it is placed there now, on a later mark it
    /// becomes that one (#370).
    #[test]
    fn a_contact_is_linked_to_where_it_went() {
        let (mut l, _) = testlive::live();
        l.session.clock.offset = 600.0;
        l.follow = false;
        l.view_t = 500.0;
        let mut tank = Mark::new(1, MarkKind::Vehicle, 300.0, 300.0, 100.0);
        tank.vclass = Some("MBT".into());
        l.session.state.marks = vec![tank, Mark::new(2, MarkKind::Seen, 700.0, 300.0, 200.0), Mark::new(3, MarkKind::Seen, 900.0, 300.0, 300.0)];
        l.session.next_id = 10;
        assert!(l.mark_menu(1).unwrap().items.len() <= 9);
        l.apply_mop(1, MOp::Moved);
        assert_eq!(l.pending_move.take(), Some(1));
        // a click on infantry isn't what a tank became
        l.moved_to(1, (800.0, 300.0), Some(2));
        let n = l.session.mark(10).unwrap();
        assert_eq!((n.kind, n.x, n.t, n.prev, n.vclass.as_deref()), (MarkKind::Vehicle, 800.0, 500.0, Some(1), Some("MBT")));
        assert!(l.session.mark(1).unwrap().end.is_none(), "it moved, it wasn't destroyed");
        assert_eq!(l.selected, Some(10));
        l.moved_to(2, (900.0, 300.0), Some(3));
        assert_eq!((l.session.mark(3).unwrap().prev, l.session.state.marks.len()), (Some(2), 4));
        // not back in time
        l.moved_to(3, (700.0, 300.0), Some(2));
        assert_eq!(l.session.mark(2).unwrap().prev, None);
    }
}

#[cfg(test)]
mod obstruction_tests {
    use super::*;

    /// The 2 km test map with ground heights from a function, one value per 20 m.
    fn on(ground: impl Fn(f32, f32) -> f32) -> Live {
        let (mut l, _) = testlive::live();
        let at = |k: usize| (k as f32 + 0.5) * 20.0;
        l.data.heights = Some(((0..100 * 100).map(|k| ground(at(k % 100), at(k / 100))).collect(), 100, 100));
        l
    }

    #[test]
    fn heights_are_read_between_the_values() {
        let l = on(|x, y| 0.1 * x + 0.02 * y);
        for (x, y) in [(500.0, 500.0), (503.0, 511.0), (517.5, 498.2), (1234.5, 77.7)] {
            let h = l.data.height_at(x, y).unwrap();
            assert!((h - (0.1 * x + 0.02 * y)).abs() < 1e-2, "({x}, {y}): {h}");
        }
        // past the last value the edge goes on
        assert!((l.data.height_at(2000.0, 10.0).unwrap() - 199.2).abs() < 1e-2);
    }

    /// A flat shot up an even slope is clear, and a ridge in between blocks it (#372).
    #[test]
    fn a_slope_does_not_block_a_flat_shot_but_a_ridge_does() {
        let shot = |mut l: Live| {
            l.mortar_weapon_name = "UB-32".into();
            let v = squadprob_core::mortar::weapon("UB-32").velocity;
            let (a, b) = ((503.0, 1000.0), (1103.0, 1000.0));
            let dh = l.data.height_at(b.0, b.1).unwrap() - l.data.height_at(a.0, a.1).unwrap();
            assert!(l.mils(v, 600.0, dh).is_some());
            l.shot_obstruction(a, b, v, dh)
        };
        assert_eq!(shot(on(|x, _| 0.05 * x)), None);
        let (d, _) = shot(on(|x, _| if (x - 800.0).abs() < 30.0 { 60.0 } else { 0.0 })).expect("the ridge is in the way");
        assert!((240.0..300.0).contains(&d), "blocked {d} m out");
    }

    /// Switching the weapon with firing point and target already placed updates every calculation (#395).
    #[test]
    fn switching_weapon_updates_calculations_with_existing_marks() {
        let mut l = on(|x, _| if (x - 800.0).abs() < 30.0 { 60.0 } else { 0.0 });
        let mut settings = Settings::default();
        let (a, b) = ((503.0, 1000.0), (1103.0, 1000.0));
        l.mortar_from = Some(a);
        l.mortar_to = Some(b);
        l.mortar_dh = 0.0;
        let d = (b.0 - a.0).hypot(b.1 - a.1);

        l.set_mortar_weapon(&mut settings, "Mortar");
        let v_mortar = l.settings_mortar_speed();
        let aim_mortar = l.aim(v_mortar, d, l.mortar_dh).expect("mortar hits 600 m");
        let read_mortar = l.readout(aim_mortar);
        let range_mortar = squadprob_core::mortar::max_range(&squadprob_core::mortar::weapon(&l.mortar_weapon_name), v_mortar);
        let blocked_mortar = l.shot_obstruction(a, b, v_mortar, l.mortar_dh);

        l.set_mortar_weapon(&mut settings, "UB-32");
        assert_eq!(settings.mortar_weapon, "UB-32");
        assert_eq!(l.mortar_weapon_name, "UB-32");
        assert_eq!(l.mortar_from, Some(a));
        assert_eq!(l.mortar_to, Some(b));
        let v_ub = l.settings_mortar_speed();
        let aim_ub = l.aim(v_ub, d, l.mortar_dh).expect("UB-32 hits 600 m");
        let read_ub = l.readout(aim_ub);
        let range_ub = squadprob_core::mortar::max_range(&squadprob_core::mortar::weapon(&l.mortar_weapon_name), v_ub);
        let blocked_ub = l.shot_obstruction(a, b, v_ub, l.mortar_dh);

        assert_ne!(v_mortar, v_ub);
        assert_ne!(range_mortar, range_ub);
        assert_ne!(aim_mortar, aim_ub);
        assert_ne!(read_mortar, read_ub);
        // Mortar lobs over the 60 m ridge; UB-32's flatter arc hits it.
        assert_eq!(blocked_mortar, None);
        assert!(blocked_ub.is_some());
    }
}

#[cfg(test)]
mod mortar_drag_tests {
    use super::*;

    #[test]
    fn mortar_hit_picks_closer_visible_handle_and_ignores_hidden() {
        let (mut l, _) = testlive::live();
        l.mortar_from = Some((100.0, 100.0));
        l.mortar_to = Some((108.0, 100.0));
        let id = |x: f32, y: f32| Some(Pos2::new(x, y));

        assert_eq!(l.mortar_hit(Pos2::new(98.0, 100.0), true, id), Some(true));
        assert_eq!(l.mortar_hit(Pos2::new(110.0, 100.0), true, id), Some(false));
        assert_eq!(l.mortar_hit(Pos2::new(200.0, 200.0), true, id), None);
        // Hidden markers must not take clicks.
        assert_eq!(l.mortar_hit(Pos2::new(100.0, 100.0), false, id), None);

        l.mortar_from = None;
        assert_eq!(l.mortar_hit(Pos2::new(100.0, 100.0), true, id), Some(false));
    }

    #[test]
    fn set_mortar_point_updates_auto_height_difference() {
        let (mut l, _) = testlive::live();
        let at = |k: usize| (k as f32 + 0.5) * 20.0;
        l.data.heights = Some(((0..100 * 100).map(|k| 0.1 * at(k % 100)).collect(), 100, 100));
        l.mortar_auto = true;

        l.set_mortar_point(true, (200.0, 200.0));
        l.set_mortar_point(false, (700.0, 200.0));
        assert!((l.mortar_dh - 50.0).abs() < 0.2, "dh={}", l.mortar_dh);

        l.set_mortar_point(false, (400.0, 200.0));
        assert!((l.mortar_dh - 20.0).abs() < 0.2, "dh={}", l.mortar_dh);
    }
}
