//! Outside data, all fetched through the homeserver (it caches and rate-limits the sources):
//!   * precomputed grids for the map (terrain, exposure, travel from the mains), used at match load
//!   * SquadCalc's crowdsourced weapon and target positions, as map overlays (credited)
//!   * where the enemy spawned and was seen in Adrian's past matches on this layer
//!   * a live game server: current and next layer, teams, players, and the enemy headcount
//!
//! Live mode shows these under the "Intel" tab.

use crate::assets::{load_layer, Job};
use crate::net::Remote;
use crate::store::Settings;
use crate::style;
use egui::{Color32, Painter, Rect, RichText};
use serde::Deserialize;
use squadprob_core::data::{Layer, Units};
use squadprob_core::fobmodel::{samples_of, Model, PastMatch};
use squadprob_core::grid::{Grid, Mobility};
use squadprob_core::precomputed::{decode_terrain, decode_travel, LayerManifest, VariantManifest, FORMAT, MOVEMENT};
use squadprob_core::roads::Roads;
use squadprob_core::rules::Config;
use squadprob_core::terrain::TerrainMap;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- precomputed grids

#[derive(Default)]
pub struct Precomputed {
    pub terrain: Option<TerrainMap>,
    /// Exposure grid (0..255) and its side length.
    pub exposure: Option<(Vec<u8>, usize)>,
    travel: Vec<(f32, f32, Vec<f32>, usize, usize, f32)>,
    /// The map's roads (#95).
    pub roads: Option<Roads>,
    /// The travel grids were built with the roads.
    travel_roads: bool,
}

impl Precomputed {
    /// Only the map's roads, for screens that draw the map without a match on it (#246).
    pub fn roads_of(remote: &Remote, vid: &str) -> Option<Roads> {
        let base = format!("precomputed/variants/{vid}");
        let vm: VariantManifest = serde_json::from_slice(&remote.data(&format!("{base}/manifest.json"), false).ok()?).ok()?;
        let f = vm.roads.filter(|_| vm.format == FORMAT)?;
        Roads::decode(&remote.data(&format!("{base}/{f}"), false).ok()?)
    }

    /// Precomputed files for a variant and layer, when the homeserver has them. Anything missing or
    /// in an unknown format is left out and the app computes it as before.
    pub fn load(remote: &Remote, vid: &str, raw: &str) -> Precomputed {
        let mut p = Precomputed::default();
        let base = format!("precomputed/variants/{vid}");
        let vm: Option<VariantManifest> =
            remote.data(&format!("{base}/manifest.json"), false).ok().and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(vm) = vm.filter(|m| m.format == FORMAT) {
            if let Some(t) = &vm.terrain {
                p.terrain = remote.data(&format!("{base}/{}", t.file), false).ok().and_then(|b| decode_terrain(&b, t.res));
            }
            if let Some(f) = &vm.roads {
                p.roads = remote.data(&format!("{base}/{f}"), false).ok().and_then(|b| Roads::decode(&b));
            }
            if let Some(e) = &vm.exposure {
                p.exposure = remote.data(&format!("{base}/{}", e.file), false).ok().filter(|b| b.len() == e.res * e.res).map(|b| (b, e.res));
            }
        }
        let lm: Option<LayerManifest> =
            remote.data(&format!("precomputed/layers/{raw}.json"), false).ok().and_then(|b| serde_json::from_slice(&b).ok());
        // grids built with other walking rules (cliffs that could be climbed, #211) would put enemies where
        // they can't have got to
        if let Some(lm) = lm.filter(|m| m.format == FORMAT && m.movement == MOVEMENT) {
            p.travel_roads = lm.roads;
            for t in lm.travel.iter().filter(|t| t.mode == "infantry") {
                if let Some(d) = remote.data(&format!("precomputed/layers/{}", t.file), false).ok().and_then(|b| decode_travel(&b, lm.w * lm.h)) {
                    p.travel.push((t.x, t.y, d, lm.w, lm.h, lm.cell));
                }
            }
        }
        p
    }

    /// Hand the travel grids to the world grid, when they were built for the same grid.
    pub fn seed(&mut self, grid: &Grid) -> usize {
        let mut n = 0;
        let same_roads = self.travel_roads != grid.road.is_empty();
        for (x, y, d, w, h, cell) in self.travel.drain(..) {
            if same_roads && w == grid.w && h == grid.h && (cell - grid.cell).abs() < 0.01 && grid.seed_geodesic(x, y, Mobility::Infantry, d) {
                n += 1;
            }
        }
        n
    }
}

// ---------------------------------------------------------------- feeds

#[derive(Debug, Clone, Deserialize)]
pub struct LayerMatch {
    pub raw_name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MapChange {
    #[serde(default)]
    pub changed: bool,
    #[serde(default)]
    pub previous: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    #[serde(default)]
    pub players: u32,
    #[serde(default)]
    pub max_players: Option<u32>,
    #[serde(default)]
    pub queue: Option<u32>,
    #[serde(default)]
    pub layer: Option<String>,
    #[serde(default)]
    pub next_layer: Option<String>,
    #[serde(default)]
    pub team1: Option<String>,
    #[serde(default)]
    pub team2: Option<String>,
    #[serde(default)]
    pub enemy_headcount: u32,
    #[serde(default)]
    pub layer_match: Option<LayerMatch>,
    #[serde(default)]
    pub next_layer_match: Option<LayerMatch>,
    #[serde(default)]
    pub map_change: MapChange,
}

#[derive(Deserialize)]
struct ServerResp {
    server: ServerInfo,
}

/// Accept "1.2.3.4:27165" or "host.name:port"; the homeserver does the rest.
pub fn valid_addr(a: &str) -> bool {
    !a.is_empty() && a.len() <= 100 && a.chars().all(|c| c.is_ascii_alphanumeric() || ".:-".contains(c))
}

pub fn fetch_server(remote: &Remote, addr: &str) -> Result<ServerInfo, String> {
    if !valid_addr(addr) {
        return Err("enter the server as ip:query-port or its BattleMetrics id".into());
    }
    let b = remote.api_get(&format!("feeds/servers/{addr}"))?;
    serde_json::from_slice::<ServerResp>(&b).map(|r| r.server).map_err(|e| format!("server info: {e}"))
}

#[derive(Debug, Clone, Deserialize)]
struct GridPart {
    #[serde(default)]
    count: u32,
    #[serde(default)]
    grid: Option<Vec<f32>>,
    /// The logged spots themselves: [u, v, weight], u east and v south as fractions of the minimap.
    #[serde(default)]
    points: Vec<[f32; 3]>,
}

#[derive(Debug, Clone, Deserialize)]
struct PriorsResp {
    res: usize,
    weapons: GridPart,
    targets: GridPart,
}
/// Reply of /api/v2/history/impacts: a peak-normalised grid of impact marks (#36). `grid` is null
/// when there are no records.
#[derive(Deserialize)]
struct ImpactHistory {
    #[serde(default)]
    count: u32,
    #[serde(default)]
    res: usize,
    #[serde(default)]
    grid: Option<Vec<f32>>,
}


#[derive(Debug, Clone, Deserialize)]
struct HistoryResp {
    res: usize,
    matches: u32,
    spawns: GridPart,
    contacts: GridPart,
}

/// Reply of /api/v2/history/fobs (#62).
#[derive(Deserialize)]
struct FobHistory {
    matches: Vec<PastMatch>,
}

/// Learn where FOBs go from every saved match (#62): the ones on this PC joined by the homeserver's.
/// `skip` is the match being played and the ones that were made up. Returns the model and, when the homeserver didn't answer, why.
fn learn_fobs(remote: &Remote, local: Vec<PastMatch>, skip: &HashSet<String>, layer: &Layer, size: (f32, f32), units: &Units) -> (Model, Option<String>) {
    let (theirs, err) = match remote.api_get("history/fobs").and_then(|b| serde_json::from_slice::<FobHistory>(&b).map_err(|e| e.to_string())) {
        Ok(h) => (h.matches, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    let have: HashSet<String> = local.iter().map(|m| m.id.clone()).collect();
    let mut all: Vec<PastMatch> = theirs.into_iter().filter(|m| !have.contains(&m.id)).collect();
    all.extend(local);
    all.retain(|m| !skip.contains(&m.id));
    // a match on another layer needs that layer's flags to know what its FOBs were for
    let mut layers: HashMap<String, Option<Layer>> = HashMap::new();
    let mut samples = Vec::new();
    for m in &all {
        let other = if m.layer == layer.raw_name {
            Some(layer)
        } else {
            layers.entry(m.layer.clone()).or_insert_with(|| load_layer(remote, &m.layer, true).ok()).as_ref()
        };
        if let Some(l) = other {
            samples.extend(samples_of(m, l, |u| units.get(u).and_then(|u| u.faction.clone())));
        }
    }
    (Model::fit(samples, &layer.variant, size.0, size.1), err)
}

/// One overlay: a res x res grid (0..1) drawn in one colour.
pub struct Overlay {
    pub label: &'static str,
    pub detail: String,
    pub show: bool,
    color: [u8; 3],
    /// Alpha = v^curve: 0.5 lifts faint cells (a broad picture), near 1 keeps only the strong ones.
    curve: f32,
    grid: Option<(Vec<f32>, usize)>,
    tex: Option<egui::TextureHandle>,
}

impl Overlay {
    fn new(label: &'static str, color: [u8; 3]) -> Overlay {
        Overlay { label, detail: "loading…".into(), show: false, color, curve: 0.5, grid: None, tex: None }
    }

    fn sharp(mut self) -> Overlay {
        self.curve = 0.9;
        self
    }

    fn set(&mut self, grid: Option<Vec<f32>>, res: usize, detail: String) {
        self.grid = grid.filter(|g| g.len() == res * res).map(|g| (g, res));
        self.detail = detail;
        self.tex = None;
    }

    pub fn available(&self) -> bool {
        self.grid.is_some()
    }

    fn texture(&mut self, ctx: &egui::Context) -> Option<&egui::TextureHandle> {
        if self.tex.is_none() {
            let (g, res) = self.grid.as_ref()?;
            let mut px = Vec::with_capacity(res * res * 4);
            for v in g {
                let v = v.clamp(0.0, 1.0);
                // below 3% of the peak is noise once sharpened: leave it clear
                let a = if self.curve > 0.5 && v < 0.03 { 0 } else { (v.powf(self.curve) * 220.0) as u8 };
                px.extend_from_slice(&[self.color[0], self.color[1], self.color[2], a]);
            }
            let img = egui::ColorImage::from_rgba_unmultiplied([*res, *res], &px);
            self.tex = Some(ctx.load_texture(self.label, img, egui::TextureOptions::LINEAR));
        }
        self.tex.as_ref()
    }
}

/// Intel overlays and the live server link for one match.
pub struct Intel {
    remote: Option<Remote>,
    /// The Exposure overlay comes from the app's 3D sightlines (#159), not the precomputed grid.
    exposure_3d: bool,
    started: bool,
    priors: Option<Job<PriorsResp>>,
    history: Option<Job<HistoryResp>>,
    /// Where rounds landed in saved matches on this map (#36), from /api/v2/history/impacts.
    impacts: Option<Job<ImpactHistory>>,
    server_job: Option<Job<ServerInfo>>,
    /// SquadCalc's logged spots per emplacement weapon (#147), [u, v, w] per spot.
    guns: Option<Job<Vec<(usize, Vec<[f32; 3]>)>>>,
    /// The logged emplacement spots, minimap fractions, and how many each weapon had.
    logged: Vec<(f32, f32, f32, usize)>,
    /// Past enemy HAB/FOB/rally spots from match history, minimap fractions [u, v, w].
    past_spawns: Vec<(f32, f32, f32)>,
    gun_counts: [usize; 3],
    /// The all-weapons, all-layers picture as SquadCalc logs it, for the raw view.
    raw_weapons: Option<(Vec<f32>, usize, String)>,
    /// Show SquadCalc's raw spots instead of the ones fitted to this match.
    pub show_raw: bool,
    /// What the fitted picture was built from (session revision, time bucket, raw view).
    sharp_key: Option<(u64, i64)>,
    /// The likely emplacement spots right now, layer metres.
    pub spots: Vec<squadprob_core::emplacement::Spot>,
    map_size: (f32, f32),
    /// Where FOBs go, learned from every saved match (#62). None until it is worked out.
    fobs: Option<Job<(Model, Option<String>)>>,
    pub fob_model: Option<Arc<Model>>,
    /// Why the homeserver's matches are missing from the model.
    pub fob_err: Option<String>,
    /// Moves when the logged spots or the FOB model change.
    pub data_rev: u64,
    pub overlays: Vec<Overlay>,
    pub opacity: f32,
    pub server: Option<ServerInfo>,
    server_err: Option<String>,
    last_poll: Option<Instant>,
    layer: String,
    addr_edit: String,
}

const IDX_WEAPONS: usize = 0;
const IDX_TARGETS: usize = 1;
const IDX_SPAWNS: usize = 2;
const IDX_CONTACTS: usize = 3;
const IDX_EXPOSURE: usize = 4;
const IDX_IMPACTS: usize = 5;
const POLL: Duration = Duration::from_secs(30);

impl Default for Intel {
    fn default() -> Self {
        Intel {
            remote: None,
            started: false,
            priors: None,
            history: None,
            impacts: None,
            server_job: None,
            guns: None,
            logged: Vec::new(),
            past_spawns: Vec::new(),
            gun_counts: [0; 3],
            raw_weapons: None,
            show_raw: false,
            sharp_key: None,
            spots: Vec::new(),
            map_size: (1.0, 1.0),
            fobs: None,
            fob_model: None,
            fob_err: None,
            data_rev: 0,
            overlays: vec![
                Overlay::new("Enemy mortar/emplacement spots (SquadCalc)", [70, 235, 120]).sharp(),
                Overlay::new("Common artillery targets (SquadCalc)", [255, 90, 210]),
                Overlay::new("Past enemy HAB/FOB/rally spots (your matches)", [190, 90, 255]),
                Overlay::new("Past enemy contacts (your matches)", [255, 220, 60]),
                Overlay::new("Exposure: how visible a spot is", [80, 210, 255]),
                Overlay::new("Where rounds landed (your matches)", [255, 120, 40]),
            ],
            opacity: 0.6,
            server: None,
            server_err: None,
            last_poll: None,
            layer: String::new(),
            addr_edit: String::new(),
            exposure_3d: false,
        }
    }
}

impl Intel {
    /// Start the background fetches for this match.
    /// The server connection the feeds were started with.
    pub fn remote(&self) -> Option<&Remote> {
        self.remote.as_ref()
    }

    pub fn start(&mut self, ctx: &egui::Context, remote: Remote, layer: &str, enemy_team: u8, exposure: Option<(Vec<u8>, usize)>, settings: &Settings) {
        self.layer = layer.to_string();
        self.addr_edit = settings.game_server.clone();
        let (r, l) = (remote.clone(), layer.to_string());
        self.priors = Some(Job::spawn("priors", ctx, move || {
            let b = r.api_get(&format!("feeds/priors?layer={l}&res=64"))?;
            serde_json::from_slice(&b).map_err(|e| e.to_string())
        }));
        let (r, l) = (remote.clone(), layer.to_string());
        self.history = Some(Job::spawn("history", ctx, move || {
            let b = r.api_get(&format!("history?layer={l}&enemy_team={enemy_team}&res=64"))?;
            serde_json::from_slice(&b).map_err(|e| e.to_string())
        }));
        // each emplacement weapon's logged spots on its own (#147): the all-weapons list mixes in
        // vehicles and artillery with other ranges
        let (r, l) = (remote.clone(), layer.to_string());
        self.guns = Some(Job::spawn("guns", ctx, move || {
            let mut out = Vec::new();
            let mut err = None;
            for (i, (sc, _)) in squadprob_core::emplacement::GUNS.iter().enumerate() {
                match r.api_get(&format!("feeds/priors?layer={l}&weapon={sc}&res=16")).and_then(|b| serde_json::from_slice::<PriorsResp>(&b).map_err(|e| e.to_string())) {
                    Ok(p) => out.push((i, p.weapons.points)),
                    Err(e) => err = Some(e),
                }
            }
            match (out.is_empty(), err) {
                (true, Some(e)) => Err(e),
                _ => Ok(out),
            }
        }));
        // where rounds landed in every saved match on this map variant (#36); empty until matches record impacts
        let (r, l) = (remote.clone(), layer.to_string());
        self.impacts = Some(Job::spawn("impacts", ctx, move || {
            let b = r.api_get(&format!("history/impacts?layer={l}&res=64&all_variant=1"))?;
            serde_json::from_slice(&b).map_err(|e| e.to_string())
        }));
        if !self.exposure_3d {
            self.set_exposure(exposure, false, false);
        }
        self.remote = Some(remote);
        self.started = true;
    }

    /// Learn the FOB model in the background (#62) from the matches on this PC and the homeserver.
    pub fn learn_fobs(&mut self, ctx: &egui::Context, remote: Remote, local: Vec<PastMatch>, skip: HashSet<String>, layer: Arc<Layer>, size: (f32, f32), units: Arc<Units>) {
        self.fobs = Some(Job::spawn("fob-model", ctx, move || Ok(learn_fobs(&remote, local, &skip, &layer, size, &units))));
    }

    /// SquadCalc's logged emplacement spots that fit this match, with their weight (#157).
    pub fn fitted_guns(&self, inp: &squadprob_core::emplacement::Inputs) -> Vec<(f32, f32, f32)> {
        squadprob_core::emplacement::fitted(&self.logged_m(inp.width, inp.height), inp).0
    }

    fn logged_m(&self, w: f32, h: f32) -> Vec<squadprob_core::emplacement::Logged> {
        self.logged.iter().map(|&(u, v, wt, gun)| squadprob_core::emplacement::Logged { x: u * w, y: v * h, w: wt, gun }).collect()
    }

    /// Past enemy HAB/FOB/rally spots in layer metres.
    pub fn past_spawns_m(&self, w: f32, h: f32) -> Vec<(f32, f32, f32)> {
        self.past_spawns.iter().map(|&(u, v, wt)| (u * w, v * h, wt)).collect()
    }

    /// Take in finished downloads. Called every frame, so they arrive with the Intel section closed.
    pub fn poll_jobs(&mut self) {
        if let Some(r) = self.fobs.as_mut().and_then(|j| j.take()) {
            self.fobs = None;
            if let Ok((m, err)) = r {
                self.fob_model = Some(Arc::new(m));
                self.fob_err = err;
                self.sharp_key = None;
                self.data_rev += 1;
            }
        }
        if let Some(r) = self.impacts.as_mut().and_then(|j| j.take()) {
            self.impacts = None;
            match r {
                Ok(h) => {
                    let n = h.count;
                    self.overlays[IDX_IMPACTS].set(h.grid, h.res, format!("{n} impact marks from your saved matches"));
                }
                Err(e) => self.overlays[IDX_IMPACTS].set(None, 0, format!("unavailable: {e}")),
            }
        }
        if let Some(r) = self.priors.as_mut().and_then(|j| j.take()) {
            self.priors = None;
            match r {
                Ok(p) => {
                    let (wc, tc) = (p.weapons.count, p.targets.count);
                    let detail = format!("{wc} placements logged by SquadCalc users, every layer and both teams");
                    self.raw_weapons = p.weapons.grid.clone().map(|g| (g, p.res, detail.clone()));
                    if self.sharp_key.is_none() || self.show_raw {
                        self.overlays[IDX_WEAPONS].set(p.weapons.grid, p.res, detail);
                    }
                    self.overlays[IDX_TARGETS].set(p.targets.grid, p.res, format!("{tc} targets logged by SquadCalc users"));
                }
                Err(e) => {
                    self.overlays[IDX_WEAPONS].set(None, 0, format!("unavailable: {e}"));
                    self.overlays[IDX_TARGETS].set(None, 0, "unavailable".into());
                }
            }
        }
        if let Some(r) = self.guns.as_mut().and_then(|j| j.take()) {
            self.guns = None;
            if let Ok(per) = r {
                self.logged.clear();
                for (gun, pts) in per {
                    self.gun_counts[gun] = pts.len();
                    self.logged.extend(pts.iter().map(|p| (p[0], p[1], p[2], gun)));
                }
                self.sharp_key = None;
                self.data_rev += 1;
                if !self.logged.is_empty() && !self.overlays[IDX_WEAPONS].available() {
                    // the fitted picture is built once the overlay is on: make it switchable
                    self.overlays[IDX_WEAPONS].set(Some(vec![0.0; 16 * 16]), 16, "fitted to this match when switched on".into());
                }
            }
        }
        if let Some(r) = self.history.as_mut().and_then(|j| j.take()) {
            self.history = None;
            match r {
                Ok(h) => {
                    let m = h.matches;
                    self.past_spawns = h.spawns.points.iter().map(|p| (p[0], p[1], p[2])).collect();
                    self.sharp_key = None;
                    self.data_rev += 1;
                    self.overlays[IDX_SPAWNS].set(h.spawns.grid, h.res, format!("{} marks from {m} match(es) with the enemy on this side", h.spawns.count));
                    self.overlays[IDX_CONTACTS].set(h.contacts.grid, h.res, format!("{} marks from {m} match(es)", h.contacts.count));
                }
                Err(e) => {
                    self.overlays[IDX_SPAWNS].set(None, 0, format!("unavailable: {e}"));
                    self.overlays[IDX_CONTACTS].set(None, 0, "unavailable".into());
                }
            }
        }
    }

    /// Poll the live server. Returns true when the enemy headcount in `cfg` changed.
    fn poll_server(&mut self, ctx: &egui::Context, settings: &Settings, cfg: &mut Config) -> bool {
        let mut changed = false;
        if let Some(r) = self.server_job.as_mut().and_then(|j| j.take()) {
            self.server_job = None;
            match r {
                Ok(s) => {
                    if settings.server_headcount && s.enemy_headcount > 0 && (cfg.enemy_count - s.enemy_headcount as f32).abs() > 0.5 {
                        cfg.enemy_count = s.enemy_headcount as f32;
                        changed = true;
                    }
                    self.server = Some(s);
                    self.server_err = None;
                }
                Err(e) => self.server_err = Some(e),
            }
        }
        let addr = settings.game_server.trim().to_string();
        let due = self.last_poll.is_none_or(|t| t.elapsed() >= POLL);
        if !addr.is_empty() && due && self.server_job.is_none() {
            if let Some(r) = self.remote.clone() {
                self.last_poll = Some(Instant::now());
                let a = addr.clone();
                self.server_job = Some(Job::spawn("server", ctx, move || fetch_server(&r, &a)));
            }
        }
        if !addr.is_empty() {
            ctx.request_repaint_after(POLL);
        }
        changed
    }

    /// The Intel panel. Returns true when the model input changed (enemy headcount).
    pub fn ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings, cfg: &mut Config) -> bool {
        if !self.started {
            ui.label(RichText::new("Connect to the homeserver for intel overlays.").color(style::TEXT_DIM));
            return false;
        }
        self.poll_jobs();
        let changed = self.poll_server(ui.ctx(), settings, cfg);

        ui.label(RichText::new("Game server").strong());
        ui.horizontal(|ui| {
            let r = crate::widgets::field(ui, &mut self.addr_edit, false, |t| t.hint_text("ip:query port or BattleMetrics id").desired_width(170.0));
            let go = ui.button(if settings.game_server.is_empty() { "Link" } else { "Update" }).clicked()
                || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            if go {
                settings.game_server = self.addr_edit.trim().to_string();
                self.last_poll = None;
                self.server = None;
                self.server_err = None;
            }
            if !settings.game_server.is_empty() && ui.small_button("Unlink").clicked() {
                settings.game_server.clear();
                self.addr_edit.clear();
                self.server = None;
            }
        });
        if let Some(e) = &self.server_err {
            ui.label(RichText::new(e).size(11.0).color(style::ENEMY_TEXT));
        }
        if let Some(s) = &self.server {
            ui.label(RichText::new(&s.name).size(12.0));
            let q = s.queue.filter(|q| *q > 0).map(|q| format!(" (+{q} queue)")).unwrap_or_default();
            ui.label(RichText::new(format!("{} / {} players{q}", s.players, s.max_players.unwrap_or(100))).size(11.0).color(style::TEXT_DIM));
            let here = s.layer_match.as_ref().map(|m| m.raw_name == self.layer).unwrap_or(false);
            let layer = s.layer.clone().unwrap_or_else(|| "?".into());
            ui.label(RichText::new(format!("Now: {layer}")).size(11.0).color(if here { style::FRIEND_TEXT } else { style::ENEMY_TEXT }));
            if !here {
                ui.label(RichText::new("The server is on a different layer than this match.").size(11.0).color(style::ENEMY_TEXT));
            }
            if s.map_change.changed {
                ui.label(RichText::new(format!("Map changed from {}", s.map_change.previous.clone().unwrap_or_default())).size(11.0).color(style::ENEMY_TEXT));
            }
            if let Some(n) = &s.next_layer {
                ui.label(RichText::new(format!("Next: {n}")).size(11.0).color(style::TEXT_DIM));
            }
            if let (Some(a), Some(b)) = (&s.team1, &s.team2) {
                ui.label(RichText::new(format!("{a} vs {b}")).size(11.0).color(style::TEXT_DIM));
            }
        }
        ui.checkbox(&mut settings.server_headcount, "Use the server's player count for enemy headcount")
            .on_hover_text("Half the players on the server, capped at 50, instead of assuming a full 50");
        ui.label(RichText::new(format!("Enemy headcount in the model: {:.0}", cfg.enemy_count)).size(11.0).color(style::TEXT_DIM));

        ui.add_space(6.0);
        ui.label(RichText::new("Overlays").strong());
        let mut raw_toggled = false;
        for (i, o) in self.overlays.iter_mut().enumerate() {
            ui.add_enabled(o.available(), egui::Checkbox::new(&mut o.show, o.label));
            ui.label(RichText::new(&o.detail).size(10.5).color(style::TEXT_DIM));
            if i == IDX_WEAPONS && o.show && !self.logged.is_empty() {
                ui.indent("emp-raw", |ui| {
                    raw_toggled = ui
                        .checkbox(&mut self.show_raw, RichText::new("Raw SquadCalc spots (every layer, both teams)").size(11.0))
                        .on_hover_text("Off: only spots that fit this match: buildable, on the enemy's side, in range of what they shell, near their FOBs, in cover")
                        .changed();
                    if !self.show_raw {
                        for (n, s) in self.spots.iter().enumerate() {
                            ui.label(RichText::new(format!("{}. {:.0}% of the likelihood", n + 1, s.share * 100.0)).size(11.0).color(Color32::from_rgb(70, 235, 120)));
                        }
                    }
                });
            }
        }
        if raw_toggled {
            self.sharp_key = None;
            if self.show_raw {
                if let Some((g, res, d)) = self.raw_weapons.clone() {
                    self.overlays[IDX_WEAPONS].set(Some(g), res, d);
                }
            }
        }
        ui.add(egui::Slider::new(&mut self.opacity, 0.1..=1.0).text("Overlay opacity"));
        ui.label(
            RichText::new("Weapon and target spots: SquadCalc (squadcalc.app) by sharkman, crowdsourced, non-commercial use. Map data © Offworld Industries.")
                .size(10.0)
                .color(style::TEXT_DIM),
        );
        changed
    }

    /// Draw the overlays that are on, over the minimap rect.
    pub fn draw(&mut self, ctx: &egui::Context, painter: &Painter, map_rect: Rect) {
        let tint = Color32::from_white_alpha((self.opacity.clamp(0.0, 1.0) * 255.0) as u8);
        let uv = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
        for o in &mut self.overlays {
            if o.show {
                if let Some(t) = o.texture(ctx) {
                    painter.image(t.id(), map_rect, uv, tint);
                }
            }
        }
        if self.overlays[IDX_WEAPONS].show && !self.show_raw {
            let (w, h) = self.map_size;
            let px_per_m = map_rect.width() / w.max(1.0);
            let col = Color32::from_rgb(70, 235, 120);
            for (n, s) in self.spots.iter().enumerate() {
                let c = map_rect.min + egui::vec2(s.x / w * map_rect.width(), s.y / h * map_rect.height());
                let r = (squadprob_core::emplacement::FOB_RADIUS * px_per_m).max(8.0);
                painter.circle_stroke(c, r, egui::Stroke::new(2.0, Color32::BLACK));
                painter.circle_stroke(c, r, egui::Stroke::new(1.2, col));
                let txt = format!("{} · {:.0}%", n + 1, s.share * 100.0);
                let at = c + egui::vec2(r * 0.72 + 2.0, -r * 0.72 - 2.0);
                painter.text(at + egui::vec2(1.0, 1.0), egui::Align2::LEFT_BOTTOM, &txt, egui::FontId::proportional(13.0), Color32::BLACK);
                painter.text(at, egui::Align2::LEFT_BOTTOM, txt, egui::FontId::proportional(13.0), col);
            }
        }
    }

    /// Whether the fitted emplacement picture needs a rebuild for this key (#147).
    /// The exposure grid (0..255 per cell) behind the Exposure overlay: the homeserver's
    /// precomputed one, or (`from_3d`) the app's own over the 3D scene (#159), which then sticks.
    pub fn set_exposure(&mut self, exposure: Option<(Vec<u8>, usize)>, from_3d: bool, scenery: bool) {
        self.exposure_3d |= from_3d;
        match exposure {
            Some((e, res)) => {
                // stretch to the map's own most exposed spot (real maps top out well below 255)
                let peak = e.iter().copied().max().unwrap_or(0).max(1) as f32;
                let g = e.iter().map(|v| *v as f32 / peak).collect();
                let detail = match (from_3d, scenery) {
                    (true, true) => "line of sight within 800 m over the 3D scene: terrain, buildings and trees",
                    (true, false) => "line of sight within 800 m over the 3D terrain (no buildings or trees for this map)",
                    _ => "line of sight from the ground within 800 m, thinned by trees and buildings (until the 3D scene loads)",
                };
                self.overlays[IDX_EXPOSURE].set(Some(g), res, detail.into());
            }
            None => self.overlays[IDX_EXPOSURE].set(None, 0, "waiting for the 3D scene".into()),
        }
    }

    /// Fit the emplacement spots again on the next frame (an input changed).
    pub fn refit_emplacements(&mut self) {
        self.sharp_key = None;
    }

    pub fn emplacements_due(&self, key: (u64, i64)) -> bool {
        self.overlays[IDX_WEAPONS].show && !self.show_raw && !self.logged.is_empty() && self.sharp_key != Some(key)
    }

    /// Rebuild the fitted emplacement picture from SquadCalc's logged spots and the match (#147).
    pub fn update_emplacements(&mut self, key: (u64, i64), inp: &squadprob_core::emplacement::Inputs) {
        use squadprob_core::emplacement::sharpen;
        self.sharp_key = Some(key);
        self.map_size = (inp.width, inp.height);
        let logged = self.logged_m(inp.width, inp.height);
        let s = sharpen(&logged, inp, 128);
        let names: Vec<String> = squadprob_core::emplacement::GUNS
            .iter()
            .zip(self.gun_counts)
            .filter(|(_, n)| *n > 0)
            .map(|((_, name), n)| format!("{n} {name}"))
            .collect();
        let detail = if s.kept == 0 && inp.seen.is_empty() {
            format!("none of SquadCalc's {} logged spots ({}) fit this match yet", s.total, names.join(", "))
        } else {
            format!("{} of {} logged spots ({}) fit now: buildable, enemy side, in range, 400 m FOB, cover", s.kept, s.total, names.join(", "))
        };
        let any = s.grid.iter().any(|v| *v > 0.0);
        self.overlays[IDX_WEAPONS].set(any.then_some(s.grid), s.res, detail);
        // keep the checkbox usable when nothing fits, so the raw view stays reachable
        if !any {
            self.overlays[IDX_WEAPONS].grid = Some((vec![0.0; 16 * 16], 16));
        }
        self.spots = s.spots;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addr_validation() {
        assert!(valid_addr("1.2.3.4:27165"));
        assert!(valid_addr("squad.example.com:27165"));
        assert!(!valid_addr(""));
        assert!(!valid_addr("1.2.3.4/../x"));
        assert!(!valid_addr("a b"));
    }

    #[test]
    fn fob_model_learns_from_matches_on_this_pc_without_a_server() {
        let dir = std::env::temp_dir().join(format!("squadprob-fobs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("layers")).unwrap();
        let layer = |raw: &str, variant: &str| {
            serde_json::json!({"rawName": raw, "name": raw, "gamemode": "AAS", "variant": variant, "slots": [
                {"id": "1", "name": "1", "team": 1, "x": 0, "y": 0}, {"id": "A", "name": "A", "x": 500, "y": 0, "points": [{"name": "A", "x": 500, "y": 0}]},
                {"id": "2", "name": "2", "team": 2, "x": 1000, "y": 0}]})
        };
        for (raw, v) in [("L2", "v"), ("Far", "w")] {
            std::fs::write(dir.join(format!("layers/{raw}.json")), layer(raw, v).to_string()).unwrap();
        }
        let r = Remote::new("", Default::default(), Some(dir.clone()), &crate::store::Paths { root: dir.clone() });
        let m = |id: &str, raw: &str| -> PastMatch {
            serde_json::from_value(serde_json::json!({"id": id, "layer": raw, "my_team": 1, "marks": [{"id": 1, "kind": "fob", "x": 700, "y": 50, "t": 5}]})).unwrap()
        };
        let l: Layer = serde_json::from_value(layer("L1", "v")).unwrap();
        let games = vec![m("now", "L1"), m("a", "L1"), m("b", "L2"), m("c", "Far"), m("d", "Gone")];
        let (model, err) = learn_fobs(&r, games, &HashSet::from(["now".to_string()]), &l, (1000.0, 1000.0), &Units::new());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(err.is_some());
        // not the match being played, nor one whose layer is unknown; "Far" is another map
        assert_eq!((model.here.len(), model.total), (2, 3));
    }

    /// Travel grids from before a change to the walking rules are left out.
    #[test]
    fn old_travel_grids_are_not_used() {
        let dir = std::env::temp_dir().join(format!("squadprob-travel-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("precomputed/layers/L")).unwrap();
        std::fs::write(dir.join("precomputed/layers/L/main_t1_inf.u16"), [0u8; 8]).unwrap();
        let r = Remote::new("", Default::default(), Some(dir.clone()), &crate::store::Paths { root: dir.clone() });
        let mut j = serde_json::json!({"format": FORMAT, "layer": "L", "variant": "v", "built": 0, "w": 2, "h": 2, "cell": 10.0, "scale": 2.0,
            "travel": [{"team": 1, "mode": "infantry", "x": 5.0, "y": 5.0, "file": "L/main_t1_inf.u16"}]});
        let loaded = |j: &serde_json::Value| {
            std::fs::write(dir.join("precomputed/layers/L.json"), j.to_string()).unwrap();
            Precomputed::load(&r, "v", "L").travel.len()
        };
        assert_eq!(loaded(&j), 0);
        j["movement"] = MOVEMENT.into();
        assert_eq!(loaded(&j), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_json_parses() {
        let j = r#"{"server": {"id": "1.2.3.4:27165", "name": "x", "players": 87, "max_players": 100, "queue": 3,
            "layer": "Narva_RAAS_v1", "next_layer": null, "team1": "RGF", "team2": "USA", "enemy_headcount": 44,
            "layer_match": {"raw_name": "Narva_RAAS_v1", "name": "Narva RAAS v1", "variant": "v", "map_id": "Narva"},
            "next_layer_match": null, "map_change": {"changed": false, "since": 1, "previous": null}, "rules": {}},
            "fetched": 1, "cached": false, "stale": false}"#;
        let s: ServerResp = serde_json::from_str(j).unwrap();
        assert_eq!(s.server.enemy_headcount, 44);
        assert_eq!(s.server.layer_match.unwrap().raw_name, "Narva_RAAS_v1");
    }
}
