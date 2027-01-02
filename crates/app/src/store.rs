//! Local storage: settings, the session write-ahead cache, the data cache, and the Cloudflare
//! Access service token (Windows Credential Manager on Windows).

use serde::{Deserialize, Serialize};
use squadprob_core::scenario::Scenario;
use squadprob_core::session::Session;
use squadprob_core::stats::{parse_delimited_stats, StatEntry};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::keys::Keymap;

pub fn wall_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn detect() -> Paths {
        let root = std::env::var_os("SQUADPROB_HOME")
            .map(PathBuf::from)
            .or_else(|| directories::ProjectDirs::from("com", "delicsouza", "squadprob").map(|p| p.data_local_dir().to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("squadprob-data"));
        let p = Paths { root };
        for d in [p.sessions(), p.scenarios(), p.stats(), p.stats_import(), p.cache(), p.exports(), p.crashes()] {
            let _ = std::fs::create_dir_all(d);
        }
        p
    }
    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    pub fn sessions(&self) -> PathBuf {
        self.root.join("sessions")
    }
    pub fn session(&self, id: &str) -> PathBuf {
        self.sessions().join(format!("{id}.json"))
    }
    pub fn scenarios(&self) -> PathBuf {
        self.root.join("scenarios")
    }
    pub fn scenario(&self, id: &str) -> PathBuf {
        self.scenarios().join(format!("{id}.json"))
    }
    pub fn scenario_queue(&self) -> PathBuf {
        self.root.join("scenario-queue.json")
    }
    pub fn stats(&self) -> PathBuf {
        self.root.join("stats")
    }
    pub fn stat(&self, id: &str) -> PathBuf {
        self.stats().join(format!("{id}.json"))
    }
    pub fn stat_queue(&self) -> PathBuf {
        self.root.join("stat-queue.json")
    }
    pub fn stats_import(&self) -> PathBuf {
        self.root.join("stats-import")
    }
    pub fn sync_state(&self) -> PathBuf {
        self.root.join("sync.json")
    }
    pub fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }
    pub fn exports(&self) -> PathBuf {
        self.root.join("exports")
    }
    pub fn crashes(&self) -> PathBuf {
        self.root.join("crashes")
    }
}

static ATOMIC_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Write via a unique temp file and rename, so a crash never leaves a half-written file.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let seq = ATOMIC_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!("{name}.{}.{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recent {
    pub layer: String,
    pub layer_name: String,
    pub variant: String,
    pub map_name: String,
    pub my_team: u8,
    pub units: [Option<String>; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum HeatMode {
    /// Normalised to the hottest cell in view.
    #[default]
    Relative,
    /// Absolute expected enemies within 50 m.
    Headcount,
}

/// A role-based Tactical Lens (#446): a curated bundle of overlays and tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lens {
    SquadLeader,
    Commander,
    Mortar,
    Armor,
    FobHunt,
    Model,
}

impl Lens {
    pub const ALL: [Lens; 6] = [Lens::SquadLeader, Lens::Commander, Lens::Mortar, Lens::Armor, Lens::FobHunt, Lens::Model];

    pub fn label(self) -> &'static str {
        match self {
            Lens::SquadLeader => "SL",
            Lens::Commander => "CMD",
            Lens::Mortar => "Mortar",
            Lens::Armor => "Armor",
            Lens::FobHunt => "FOB Hunt",
            Lens::Model => "Model Lens",
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            Lens::SquadLeader => "Rollout race, routes, flags and callouts",
            Lens::Commander => "Full-map presence, SITREP, assets and cooldowns, FOB advisor",
            Lens::Mortar => "Min and max range rings, flightpath cone, mortar calculator",
            Lens::Armor => "Hull-down defilade, ATGM and WEZ reach, vehicle marks",
            Lens::FobHunt => "Enemy FOB model, search and evidence, HAB proxy, exclusion rings",
            Lens::Model => "Live causal rings, sightline cones, travel waves, evidence vectors and Explain",
        }
    }
}

/// Whose logistics trucks the supply roads show (#364).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SupplyView {
    #[default]
    Off,
    Enemy,
    Ours,
}

/// Colour ramp for the enemy presence heatmap (2D and 3D).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum HeatPalette {
    /// Classic warm ramp: amber -> orange -> red -> crimson.
    #[default]
    Classic,
    /// Perceptually uniform thermal ramp: violet -> magenta -> orange -> bright yellow.
    Inferno,
    /// Colourblind-safe perceptually uniform ramp: indigo -> teal -> green -> yellow.
    Viridis,
    /// Night / NVG high-contrast phosphor ramp: deep emerald -> bright green -> white-green.
    Nvg,
}

impl HeatPalette {
    pub const ALL: [HeatPalette; 4] = [HeatPalette::Classic, HeatPalette::Inferno, HeatPalette::Viridis, HeatPalette::Nvg];
    pub fn label(self) -> &'static str {
        match self {
            HeatPalette::Classic => "Classic",
            HeatPalette::Inferno => "Inferno",
            HeatPalette::Viridis => "Viridis",
            HeatPalette::Nvg => "NVG",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Homeserver base URL (serves /data and /api/v2).
    pub server: String,
    /// Use this folder of built map data instead of the server (offline / development).
    pub local_data: Option<String>,
    pub recents: Vec<Recent>,
    pub keymap: Keymap,
    pub heat_mode: HeatMode,
    pub heat_opacity: f32,
    pub show_grid: bool,
    pub show_vehicles: bool,
    /// Map style (#174): 0 = the game's picture, 1 = topographic, 2 = topographic in dark colours.
    pub map_look: u8,
    /// Roads and buildings on the height-coloured map (#284): 0 = off, 1 = roads, 2 = roads and buildings.
    #[serde(default = "two")]
    pub map_detail: u8,
    /// Draw elevation contour lines on the topographic map.
    #[serde(default = "yes")]
    pub show_contours: bool,
    /// Label the major summits with their height on the topographic map (#460).
    #[serde(default = "yes")]
    pub show_spot_heights: bool,
    /// Write the height along the index contour lines, and tick the hollows (#507).
    #[serde(default = "yes")]
    pub show_contour_labels: bool,
    /// Draw the no-deploy zones (#30). Off by default: they may only apply until a phase starts.
    #[serde(default)]
    pub show_no_deploy: bool,
    /// 3D view: draw buildings and trees (#102).
    pub show_buildings: bool,
    pub show_trees: bool,
    /// 3D view: terrain shadows, ambient occlusion and silhouettes (#445).
    #[serde(default = "yes")]
    pub show3d_fx: bool,
    /// 3D view display toggles (#282). All on by default except the crosshair and FPS counter.
    #[serde(default = "yes")]
    pub show3d_zones: bool,
    #[serde(default = "yes")]
    pub show3d_minimap: bool,
    #[serde(default = "yes")]
    pub show3d_flag_order: bool,
    #[serde(default = "yes")]
    pub show3d_arcs: bool,
    #[serde(default = "yes")]
    pub show3d_marks: bool,
    #[serde(default)]
    pub show3d_crosshair: bool,
    #[serde(default)]
    pub show3d_fps: bool,
    /// 3D ground picture brightness, on top of the automatic lift (tone.rs). Saved under a new name, so
    /// a value set to rescue a dark map before the lift existed starts again at 1.
    #[serde(rename = "ground_brightness_extra")]
    pub ground_brightness: f32,
    /// Contrast of the map picture, 2D and 3D (#276): 1 = unchanged, pivoting on the middle brightness.
    pub map_contrast: f32,
    /// 3D free cam (#138): keep the camera above the terrain.
    pub cam_collide: bool,
    /// Tooltip at the cursor with the data for the point under it (#106).
    pub show_coord_tip: bool,
    /// Draw the respawn screen camera position and view wedge on the 2D and 3D maps (#271). Off by default.
    #[serde(default)]
    pub show_respawn_cam: bool,
    /// Shade the ground marked enemy emplacements can reach and see (#303). Off by default.
    #[serde(default)]
    pub show_emplacement_reach: bool,
    /// Colour the roads logistics trucks are likely to use (#364). Off by default.
    #[serde(default)]
    pub supply_roads: SupplyView,
    /// Mark the road spots where a mine or an ambush would catch the enemy's trucks (#462). Off by default.
    #[serde(default)]
    pub show_ambush_spots: bool,
    /// Draw the scrim playbook (#491): opening FOBs, HABs and first contacts of the played matches on this layer. Off by default.
    #[serde(default)]
    pub show_playbook: bool,
    /// Heatmap colour ramp (Classic, Inferno, Viridis, NVG).
    #[serde(default)]
    pub heat_palette: HeatPalette,
    /// Bayesian search blind-spot shading and top-3 recon targets (2D and 3D).
    #[serde(default)]
    pub show_recon_gaps: bool,
    /// ATAK-style hostile weapon engagement & rule rings (2D and 3D).
    #[serde(default)]
    pub show_threat_rings: bool,
    /// HAB overrun / proxy risk rings around marked HABs (2D and 3D).
    #[serde(default = "yes")]
    pub show_hab_proxy: bool,
    /// Ranked friendly FOB placement advisor spots around active objectives (2D and 3D).
    #[serde(default)]
    pub show_fob_advisor: bool,
    /// Burn-risk rings on our rallies and concealed rally pockets near the flags (2D and 3D).
    #[serde(default)]
    pub show_rally_advisor: bool,
    /// Active Commander artillery / creeping barrage / CAS danger zones (2D and 3D).
    #[serde(default = "yes")]
    pub show_commander_strikes: bool,
    /// Keep the Commander asset countdown HUD pinned over the map.
    #[serde(default)]
    pub pin_commander_hud: bool,
    /// Two-line 5–15 min ticket-bleed & flag-flip forecast strip over the map (#532).
    #[serde(default)]
    pub show_ticket_forecast: bool,
    /// Show RAAS per-point probability percentages on unconfirmed capture flags.
    #[serde(default = "yes")]
    pub show_raas_probs: bool,
    /// Show the best scout points (recon probes that narrow the RAAS lanes the most).
    #[serde(default = "yes")]
    pub show_raas_probes: bool,
    /// Compact C2 cursor telemetry strip (grid, elevation, slope, estimated presence).
    #[serde(default = "yes")]
    pub show_telemetry_strip: bool,
    /// Layer toggles (#283): all on by default; older config files lack them and get the default.
    pub show_flags: bool,
    pub show_mains: bool,
    pub show_border: bool,
    pub show_lanes: bool,
    pub show_distances: bool,
    pub show_next_chances: bool,
    /// Map marker size factor (#277): 1.0 = as before, 0.5..=2.0.
    #[serde(default = "one")]
    pub marker_size: f32,
    /// Angled 3D camera pitch in radians (#443): where the tilt snap and the 2D to 3D switch settle.
    #[serde(default = "default_tilt")]
    pub tilt_pitch: f32,
    /// Open the Live map in 3D.
    #[serde(default)]
    pub view_3d: bool,
    /// Keep the enemy vehicle board on the map (#247), and play a sound when a heavy one can be out.
    pub pin_vehicles: bool,
    pub vehicle_sound: bool,
    /// The weapon the mortar window solves for (a name from squadprob_core::mortar::WEAPONS).
    pub mortar_weapon: String,
    /// Mortar window toggles (#273): the mil/azimuth deviation grid, the spread ellipse and the
    /// 100 and 25 damage outlines around the target.
    #[serde(default = "yes")]
    pub mortar_show_grid: bool,
    #[serde(default = "yes")]
    pub mortar_show_spread: bool,
    #[serde(default = "yes")]
    pub mortar_show_damage: bool,
    /// Show only the last three digits of a mil elevation (1193 → 193); degree weapons are never cut.
    #[serde(default)]
    pub mortar_last3: bool,
    /// Draw the max range ring for the target's height difference instead of flat ground.
    #[serde(default)]
    pub mortar_real_range: bool,
    /// Draw the close and far range circles round the mortar's firing point and a selected mortar or
    /// rocket mark (#429).
    #[serde(default = "yes")]
    pub mortar_show_ranges: bool,
    /// Draw the spread of the shells along the flightpath and where it clips cover (#430).
    #[serde(default = "yes")]
    pub mortar_show_cone: bool,
    /// Draw where the tube that fired each active Impact mark may be, and the buildable ground there (#506).
    #[serde(default = "yes")]
    pub show_counter_battery: bool,
    /// The opening rollout map: who reaches each spot first from the mains (#419). Off by default.
    #[serde(default)]
    pub show_rollout: bool,
    /// How both sides roll out for that map: 0 wheeled, 1 tracked, 2 on foot.
    #[serde(default)]
    pub rollout_mode: u8,
    /// Hull-down defilade round one threat (#420). Off by default.
    #[serde(default)]
    pub show_defilade: bool,
    /// Helicopter landing zones near the flags and how the enemy's anti-aircraft guns cover them (#461).
    /// Off by default.
    #[serde(default)]
    pub show_heli_lz: bool,
    /// Whether each marked FOB or HAB is probably getting its supplies, ours and the enemy's (#490). Off by default.
    #[serde(default)]
    pub show_fob_supply: bool,
    /// The Model Lens (#442): the causes behind the presence model drawn on the map. Off by default.
    #[serde(default)]
    pub show_model_lens: bool,
    /// Route tool detours around marked enemy WEZs and hot infantry pockets (#533). Off by default.
    #[serde(default)]
    pub route_avoid_threats: bool,
    /// The active Tactical Lens (#446). None = no lens, every toggle is manual.
    #[serde(default)]
    pub lens: Option<Lens>,
    /// The Live drawer docks on the right instead of the left (#447).
    #[serde(default)]
    pub drawer_right: bool,
    /// The Live drawer is folded to its title row (#447).
    #[serde(default)]
    pub drawer_collapsed: bool,
    /// Seconds of future shown past "now" on the timeline.
    pub future_span: f32,
    /// Linked game server (ip:query port) for live layer and player counts. Empty = none.
    pub game_server: String,
    /// Take the enemy headcount from the linked server's player count.
    pub server_headcount: bool,
    /// Upload scrubbed crash logs to the homeserver on the next launch (#435).
    #[serde(default = "yes")]
    pub upload_crashes: bool,
    /// A Cloudflare Access token was saved to the credential store. Credential Manager is only read
    /// when this is set, so a copy without a token never touches it (#135: reading stored
    /// credentials and then going online is a pattern Defender's behaviour model scores as hostile).
    pub cf_token_saved: bool,
    /// Fallback token storage on platforms without a credential store (development only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dev_token: Option<(String, String)>,
}

fn default_tilt() -> f32 {
    crate::view3d::ANGLED_PITCH
}

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

fn two() -> u8 {
    2
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            server: "https://squad.delicsouza.com".into(),
            local_data: None,
            recents: Vec::new(),
            keymap: Keymap::default(),
            heat_mode: HeatMode::Relative,
            heat_opacity: 0.75,
            show_grid: true,
            show_vehicles: true,
            map_look: 1,
            map_detail: 2,
            tilt_pitch: default_tilt(),
            view_3d: false,
            show_contours: true,
            show_spot_heights: true,
            show_contour_labels: true,
            show_no_deploy: false,
            show_buildings: true,
            show_trees: true,
            show3d_fx: true,
            show3d_zones: true,
            show3d_minimap: true,
            show3d_flag_order: true,
            show3d_arcs: true,
            show3d_marks: true,
            show3d_crosshair: false,
            show3d_fps: false,
            ground_brightness: 1.0,
            map_contrast: 1.0,
            cam_collide: true,
            show_coord_tip: true,
            show_respawn_cam: false,
            show_emplacement_reach: false,
            supply_roads: SupplyView::Off,
            show_ambush_spots: false,
            show_playbook: false,
            heat_palette: HeatPalette::Classic,
            show_recon_gaps: false,
            show_threat_rings: false,
            show_hab_proxy: true,
            show_fob_advisor: false,
            show_rally_advisor: false,
            show_commander_strikes: true,
            pin_commander_hud: false,
            show_ticket_forecast: false,
            show_raas_probs: true,
            show_raas_probes: true,
            show_telemetry_strip: true,
            show_flags: true,
            show_mains: true,
            show_border: true,
            show_lanes: true,
            show_distances: true,
            show_next_chances: true,
            marker_size: 1.0,
            pin_vehicles: false,
            vehicle_sound: true,
            mortar_weapon: "Mortar".into(),
            mortar_show_grid: true,
            mortar_show_spread: true,
            mortar_show_damage: true,
            mortar_last3: false,
            mortar_real_range: false,
            mortar_show_ranges: true,
            mortar_show_cone: true,
            show_counter_battery: true,
            show_rollout: false,
            rollout_mode: 0,
            show_defilade: false,
            show_heli_lz: false,
            show_fob_supply: false,
            show_model_lens: false,
            route_avoid_threats: false,
            lens: None,
            drawer_right: false,
            drawer_collapsed: false,
            future_span: 600.0,
            game_server: String::new(),
            server_headcount: true,
            upload_crashes: true,
            cf_token_saved: false,
            dev_token: None,
        }
    }
}

impl Settings {
    pub fn load(p: &Paths) -> Settings {
        let mut s: Settings = std::fs::read(p.settings()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        s.keymap.fill_defaults();
        s
    }
    pub fn save(&self, p: &Paths) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = atomic_write(&p.settings(), &b);
        }
    }
    /// Take over every option that differs between `before` and `after`, two states of a copy of these
    /// settings. Options the copy left alone keep their value here. Returns whether anything changed.
    ///
    /// It goes through the saved form, so an option added to the struct is covered without a list of names.
    pub fn merge_changes(&mut self, before: &Settings, after: &Settings) -> bool {
        use serde_json::Value;
        if before == after {
            return false;
        }
        let (Ok(Value::Object(mut mine)), Ok(Value::Object(old)), Ok(Value::Object(new))) = (serde_json::to_value(&*self), serde_json::to_value(before), serde_json::to_value(after)) else { return false };
        for (k, v) in &new {
            if old.get(k) != Some(v) {
                mine.insert(k.clone(), v.clone());
            }
        }
        match serde_json::from_value(Value::Object(mine)) {
            Ok(s) => {
                *self = s;
                true
            }
            Err(_) => false,
        }
    }
    pub fn push_recent(&mut self, r: Recent) {
        self.recents.retain(|x| !(x.layer == r.layer && x.my_team == r.my_team && x.units == r.units));
        self.recents.insert(0, r);
        self.recents.truncate(5);
    }
}

/// Revisions already uploaded, per session id.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncState {
    pub synced: HashMap<String, u64>,
}

impl SyncState {
    pub fn load(p: &Paths) -> SyncState {
        std::fs::read(p.sync_state()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, p: &Paths) {
        if let Ok(b) = serde_json::to_vec(self) {
            let _ = atomic_write(&p.sync_state(), &b);
        }
    }
}

pub fn save_session_local(p: &Paths, s: &Session) -> std::io::Result<()> {
    let b = serde_json::to_vec(s).map_err(std::io::Error::other)?;
    atomic_write(&p.session(&s.id), &b)
}

pub fn load_session_local(p: &Paths, id: &str) -> Option<Session> {
    std::fs::read(p.session(id)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// Local sessions, newest first.
pub fn list_sessions_local(p: &Paths) -> Vec<Session> {
    let mut out: Vec<Session> = std::fs::read_dir(p.sessions())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|b| serde_json::from_slice(&b).ok())
        .collect();
    out.sort_by_key(|s: &Session| -s.updated);
    out
}

pub fn new_session_id() -> String {
    // time-ordered, unique enough for one person's matches
    let ms = wall_ms();
    let r: u32 = (std::process::id() ^ (ms as u32).rotate_left(13)).wrapping_mul(2654435761);
    format!("m{ms:x}{:06x}", r & 0xff_ffff)
}

pub fn new_scenario_id() -> String {
    let ms = wall_ms();
    let r: u32 = (std::process::id() ^ (ms as u32).rotate_left(7)).wrapping_mul(2654435761);
    format!("s{ms:x}{:06x}", r & 0xff_ffff)
}

pub fn save_scenario_local(p: &Paths, s: &Scenario) -> std::io::Result<()> {
    let b = serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?;
    atomic_write(&p.scenario(&s.id), &b)
}

pub fn load_scenario_local(p: &Paths, id: &str) -> Option<Scenario> {
    std::fs::read(p.scenario(id)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

pub fn delete_scenario_local(p: &Paths, id: &str) {
    let _ = std::fs::remove_file(p.scenario(id));
}

/// Local scenarios, newest first.
pub fn list_scenarios_local(p: &Paths) -> Vec<Scenario> {
    let mut out: Vec<Scenario> = std::fs::read_dir(p.scenarios())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|b| serde_json::from_slice(&b).ok())
        .collect();
    out.sort_by_key(|s: &Scenario| -s.updated);
    out
}

// ---- Standalone Stat Tracker local store & drop-in directory loader ----

pub fn save_stat_local(p: &Paths, s: &StatEntry) -> std::io::Result<()> {
    let b = serde_json::to_vec_pretty(s).map_err(std::io::Error::other)?;
    atomic_write(&p.stat(&s.id), &b)
}

pub fn load_stat_local(p: &Paths, id: &str) -> Option<StatEntry> {
    std::fs::read(p.stat(id)).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

pub fn delete_stat_local(p: &Paths, id: &str) {
    let _ = std::fs::remove_file(p.stat(id));
}

pub fn sort_stats(out: &mut [StatEntry]) {
    out.sort_by(|a, b| b.played_at.cmp(&a.played_at).then_with(|| b.updated_ms.cmp(&a.updated_ms)).then_with(|| b.id.cmp(&a.id)));
}

/// Local stat entries, newest played_at / updated_ms first.
pub fn list_stats_local(p: &Paths) -> Vec<StatEntry> {
    let mut out: Vec<StatEntry> = std::fs::read_dir(p.stats())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|b| serde_json::from_slice(&b).ok())
        .collect();
    sort_stats(&mut out);
    out
}

#[derive(Debug, Clone, Default)]
pub struct ImportReport {
    pub files_scanned: usize,
    pub added: Vec<StatEntry>,
    pub skipped_duplicates: usize,
    pub errors: Vec<String>,
}

/// Scan `p.stats_import()` for `.csv` / `.tsv` spreadsheets, deduplicate by content-hashed ID,
/// and persist any new entries locally.
pub fn ingest_import_dir(p: &Paths) -> ImportReport {
    let mut report = ImportReport::default();
    let _ = std::fs::create_dir_all(p.stats_import());
    let mut existing: HashSet<String> = list_stats_local(p).into_iter().map(|s| s.id).collect();
    let now = wall_ms();

    let Ok(rd) = std::fs::read_dir(p.stats_import()) else {
        return report;
    };
    for ent in rd.flatten() {
        let path = ent.path();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "csv" && ext != "tsv" {
            continue;
        }
        report.files_scanned += 1;
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                report.errors.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        match parse_delimited_stats(&text, now) {
            Ok(rows) => {
                for row in rows {
                    if existing.contains(&row.id) {
                        report.skipped_duplicates += 1;
                        continue;
                    }
                    if let Err(e) = save_stat_local(p, &row) {
                        report.errors.push(format!("{}: {e}", row.id));
                        continue;
                    }
                    existing.insert(row.id.clone());
                    report.added.push(row);
                }
            }
            Err(e) => report.errors.push(format!("{}: {e}", path.display())),
        }
    }
    report
}

// ---- Cloudflare Access service token ----

const KEYRING_SERVICE: &str = "squadprob-cf-access";

#[derive(Debug, Clone, Default)]
pub struct Token {
    pub client_id: String,
    pub client_secret: String,
}

impl Token {
    pub fn is_set(&self) -> bool {
        !self.client_id.is_empty() && !self.client_secret.is_empty()
    }
}

#[cfg(windows)]
pub fn load_token(s: &Settings) -> Token {
    if !s.cf_token_saved {
        return Token::default();
    }
    let get = |user: &str| keyring::Entry::new(KEYRING_SERVICE, user).and_then(|e| e.get_password()).unwrap_or_default();
    Token { client_id: get("client_id"), client_secret: get("client_secret") }
}

#[cfg(windows)]
pub fn store_token(s: &mut Settings, t: &Token) -> Result<(), String> {
    if !t.is_set() && !s.cf_token_saved {
        return Ok(());
    }
    for (user, v) in [("client_id", &t.client_id), ("client_secret", &t.client_secret)] {
        let e = keyring::Entry::new(KEYRING_SERVICE, user).map_err(|e| e.to_string())?;
        if v.is_empty() {
            let _ = e.delete_credential();
        } else {
            e.set_password(v).map_err(|e| e.to_string())?;
        }
    }
    s.cf_token_saved = t.is_set();
    Ok(())
}

#[cfg(not(windows))]
pub fn load_token(s: &Settings) -> Token {
    let _ = KEYRING_SERVICE;
    s.dev_token.clone().map(|(a, b)| Token { client_id: a, client_secret: b }).unwrap_or_default()
}

#[cfg(not(windows))]
pub fn store_token(s: &mut Settings, t: &Token) -> Result<(), String> {
    s.dev_token = if t.is_set() { Some((t.client_id.clone(), t.client_secret.clone())) } else { None };
    Ok(())
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn old_settings_without_camera_fields_load_with_defaults() {
        let s: Settings = serde_json::from_str(r#"{"heat_opacity":0.5}"#).unwrap();
        assert_eq!(s.tilt_pitch, crate::view3d::ANGLED_PITCH);
        assert!(!s.view_3d);
        let mut s2 = Settings::default();
        s2.tilt_pitch = 0.4;
        s2.view_3d = true;
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s2).unwrap()).unwrap();
        assert_eq!((back.tilt_pitch, back.view_3d), (0.4, true));
    }

    #[test]
    fn old_settings_without_a_lens_load_with_none() {
        let s: Settings = serde_json::from_str(r#"{"heat_opacity":0.5}"#).unwrap();
        assert_eq!(s.lens, None);
        let s2 = Settings { lens: Some(Lens::Armor), ..Settings::default() };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s2).unwrap()).unwrap();
        assert_eq!(back.lens, Some(Lens::Armor));
    }

    #[test]
    fn old_settings_without_fx_default_on() {
        let s: Settings = serde_json::from_str(r#"{"heat_opacity":0.5}"#).unwrap();
        assert!(s.show3d_fx);
        let s: Settings = serde_json::from_str(r#"{"show3d_fx":false}"#).unwrap();
        assert!(!s.show3d_fx);
        // old settings files have no spot-height switch: it defaults on
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert!(s.show_spot_heights);
        let s: Settings = serde_json::from_str(r#"{"show_spot_heights":false}"#).unwrap();
        assert!(!s.show_spot_heights);
    }

    #[test]
    fn old_settings_without_contour_labels_default_on() {
        // files from before the contour labels (#507) have no such switch
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert!(s.show_contour_labels);
        let s: Settings = serde_json::from_str(r#"{"show_contour_labels":false}"#).unwrap();
        assert!(!s.show_contour_labels);
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(!back.show_contour_labels);
    }

    #[test]
    fn view_options_changed_in_a_match_are_kept() {
        let mut s = Settings::default();
        let before = s.clone();
        let mut view = before.clone();
        view.show_contours = !view.show_contours;
        view.show_spot_heights = !view.show_spot_heights;
        view.show_contour_labels = !view.show_contour_labels;
        view.show_no_deploy = !view.show_no_deploy;
        view.show_coord_tip = !view.show_coord_tip;
        assert!(s.merge_changes(&before, &view));
        assert_eq!(s, view);
        // and they are still there after a restart
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back, view);
        assert!(!s.merge_changes(&view, &view.clone()));
    }

    /// Settings files from before `mortar_charges` was removed (#394) still load.
    #[test]
    fn older_settings_load_with_removed_mortar_charges() {
        let mut old = serde_json::to_value(Settings { mortar_weapon: "UB-32".into(), ..Settings::default() }).unwrap();
        old.as_object_mut().unwrap().insert("mortar_charges".into(), serde_json::json!([70.0, 110.0, 150.0]));
        let s: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(s.mortar_weapon, "UB-32");
    }

    /// Settings files from before the supply roads (#364) still load, with the layer off.
    #[test]
    fn older_settings_load_without_supply_roads() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        assert!(old.as_object_mut().unwrap().remove("supply_roads").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert_eq!((s.supply_roads, s.show_grid), (SupplyView::Off, false));
        let on = Settings { supply_roads: SupplyView::Ours, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert_eq!(back.supply_roads, SupplyView::Ours);
    }

    /// Settings files from before the ambush spots (#462) still load, with the layer off.
    #[test]
    fn older_settings_load_without_ambush_spots() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        assert!(old.as_object_mut().unwrap().remove("show_ambush_spots").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert_eq!((s.show_ambush_spots, s.show_grid), (false, false));
        let on = Settings { show_ambush_spots: true, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert!(back.show_ambush_spots);
    }

    /// Settings files from before the scrim playbook (#491) still load, with it off.
    #[test]
    fn older_settings_load_without_playbook() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        assert!(old.as_object_mut().unwrap().remove("show_playbook").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(!s.show_playbook && !s.show_grid);
        let on = Settings { show_playbook: true, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert!(back.show_playbook);
    }

    /// Settings files from before the v6.1 experimental toggles still load with their defaults.
    #[test]
    fn older_settings_load_without_v61_options() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        let obj = old.as_object_mut().unwrap();
        for key in [
            "heat_palette",
            "show_recon_gaps",
            "show_threat_rings",
            "show_hab_proxy",
            "show_fob_advisor",
            "show_rally_advisor",
            "show_commander_strikes",
            "pin_commander_hud",
            "show_raas_probs",
            "show_raas_probes",
            "show_telemetry_strip",
        ] {
            assert!(obj.remove(key).is_some(), "missing {key}");
        }
        let s: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(s.heat_palette, HeatPalette::Classic);
        assert!(!s.show_recon_gaps && !s.show_threat_rings && !s.show_fob_advisor && !s.show_rally_advisor && !s.pin_commander_hud);
        assert!(s.show_hab_proxy && s.show_commander_strikes && s.show_raas_probs && s.show_raas_probes && s.show_telemetry_strip);
        assert!(!s.show_grid);
    }

    /// Settings files from before the endgame ticket forecast strip (#532) still load with it off.
    #[test]
    fn older_settings_load_without_ticket_forecast() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        assert!(old.as_object_mut().unwrap().remove("show_ticket_forecast").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(!s.show_ticket_forecast && !s.show_grid);
        let on = Settings { show_ticket_forecast: true, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert!(back.show_ticket_forecast);
    }

    /// Settings files from before the FOB supply state (#490) still load, with it off.
    #[test]
    fn older_settings_load_without_fob_supply() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        assert!(old.as_object_mut().unwrap().remove("show_fob_supply").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(!s.show_fob_supply && !s.show_grid);
        let on = Settings { show_fob_supply: true, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert!(back.show_fob_supply);
    }

    /// Settings files from before the helicopter landing zones (#461) still load, with them off.
    #[test]
    fn older_settings_load_without_heli_lz() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        assert!(old.as_object_mut().unwrap().remove("show_heli_lz").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(!s.show_heli_lz && !s.show_grid);
        let on = Settings { show_heli_lz: true, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert!(back.show_heli_lz);
    }

    /// Settings files from before the rollout, defilade and mortar circle options (#419, #420, #429,
    /// #430) still load, with the maps off and the mortar circles and cone on.
    #[test]
    fn older_settings_load_without_rollout_defilade_or_mortar_circles() {
        let mut old = serde_json::to_value(Settings { show_grid: false, mortar_weapon: "UB-32".into(), ..Settings::default() }).unwrap();
        let obj = old.as_object_mut().unwrap();
        for key in ["show_rollout", "rollout_mode", "show_defilade", "mortar_show_ranges", "mortar_show_cone"] {
            assert!(obj.remove(key).is_some(), "missing {key}");
        }
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(!s.show_rollout && !s.show_defilade);
        assert_eq!(s.rollout_mode, 0);
        assert!(s.mortar_show_ranges && s.mortar_show_cone);
        assert_eq!((s.show_grid, s.mortar_weapon.as_str()), (false, "UB-32"));
        // and the new options survive a restart once changed
        let on = Settings { show_rollout: true, rollout_mode: 2, show_defilade: true, mortar_show_ranges: false, mortar_show_cone: false, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert_eq!(back, on);
    }

    /// Settings files from before the counter-battery overlay (#506) still load, with it on, and the switch survives.
    #[test]
    fn older_settings_load_without_counter_battery() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        assert!(old.as_object_mut().unwrap().remove("show_counter_battery").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(s.show_counter_battery && !s.show_grid);
        let off = Settings { show_counter_battery: false, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&off).unwrap()).unwrap();
        assert!(!back.show_counter_battery);
    }

    /// Settings files from before the Model Lens (#442) still load, with it off, and the switch survives a restart.
    #[test]
    fn older_settings_load_without_model_lens() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        assert!(old.as_object_mut().unwrap().remove("show_model_lens").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(!s.show_model_lens);
        assert!(!s.show_grid);
        let on = Settings { show_model_lens: true, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert!(back.show_model_lens);
        assert_eq!(back, on);
    }

    /// Settings files from before the dockable drawer (#447) load with it left and open, and the choice survives.
    #[test]
    fn older_settings_load_without_drawer_dock() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        let o = old.as_object_mut().unwrap();
        assert!(o.remove("drawer_right").is_some());
        assert!(o.remove("drawer_collapsed").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(!s.drawer_right && !s.drawer_collapsed && !s.show_grid);
        let on = Settings { drawer_right: true, drawer_collapsed: true, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert_eq!(back, on);
    }

    #[test]
    fn older_settings_load_without_upload_crashes() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        let obj = old.as_object_mut().unwrap();
        assert!(obj.remove("upload_crashes").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(s.upload_crashes);
        assert!(!s.show_grid);
        let off = Settings { upload_crashes: false, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&off).unwrap()).unwrap();
        assert_eq!(back, off);
    }

    #[test]
    fn older_settings_load_without_route_avoid_threats() {
        let mut old = serde_json::to_value(Settings { show_grid: false, ..Settings::default() }).unwrap();
        assert!(old.as_object_mut().unwrap().remove("route_avoid_threats").is_some());
        let s: Settings = serde_json::from_value(old).unwrap();
        assert!(!s.route_avoid_threats && !s.show_grid);
        let on = Settings { route_avoid_threats: true, ..s };
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&on).unwrap()).unwrap();
        assert!(back.route_avoid_threats);
        assert_eq!(back, on);
    }

    /// Flips each switch and moves each number in turn, so an option added later is covered too.
    #[test]
    fn no_option_is_left_behind() {
        let base = Settings::default();
        let all = serde_json::to_value(&base).unwrap();
        let mut tried = 0;
        for (k, v) in all.as_object().unwrap() {
            let mut changed = all.clone();
            changed[k] = match v {
                Value::Bool(b) => Value::Bool(!b),
                Value::Number(n) if n.is_f64() => Value::from(n.as_f64().unwrap() + 1.0),
                Value::Number(n) => Value::from(n.as_u64().unwrap() + 1),
                Value::String(x) if !["heat_mode", "supply_roads", "heat_palette"].contains(&k.as_str()) => Value::from(format!("{x}!")),
                _ => continue,
            };
            let view: Settings = serde_json::from_value(changed).unwrap();
            let mut s = base.clone();
            assert!(s.merge_changes(&base, &view), "{k}");
            assert_eq!(s, view, "{k}");
            tried += 1;
        }
        assert!(tried >= 15, "{tried}");
    }

    #[test]
    fn the_settings_panel_keeps_its_own_edits() {
        let before = Settings::default();
        let mut s = before.clone();
        s.server = "http://localhost:1".into();
        let mut view = before.clone();
        view.show_grid = false;
        assert!(s.merge_changes(&before, &view));
        assert_eq!((s.server.as_str(), s.show_grid), ("http://localhost:1", false));
    }
}

#[cfg(test)]
mod scenario_store_tests {
    use super::*;

    #[test]
    fn scenario_local_cache_saves_lists_reloads_and_deletes() {
        let dir = std::env::temp_dir().join(format!("squadprob_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths { root: dir.clone() };
        std::fs::create_dir_all(paths.scenarios()).unwrap();

        let mut s1 = Scenario::new("sc_a".into(), "Alpha", 100);
        s1.layer = "Harju_RAAS_v1".into();
        let mut s2 = Scenario::new("sc_b".into(), "Beta", 200);
        s2.layer = "Narva_RAAS_v1".into();

        save_scenario_local(&paths, &s1).unwrap();
        save_scenario_local(&paths, &s2).unwrap();

        assert_eq!(load_scenario_local(&paths, "sc_a").unwrap().name, "Alpha");
        let list = list_scenarios_local(&paths);
        assert_eq!(list.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["sc_b", "sc_a"]);

        delete_scenario_local(&paths, "sc_a");
        assert!(load_scenario_local(&paths, "sc_a").is_none());
        assert_eq!(list_scenarios_local(&paths).len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
