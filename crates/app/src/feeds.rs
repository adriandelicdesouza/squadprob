//! Outside data, all fetched through the homeserver (it caches and rate-limits the sources):
//!   * precomputed grids for the map (terrain, exposure, travel from the mains), used at match load
//!   * SquadCalc's crowdsourced weapon and target positions, as map overlays (credited)
//!   * where the enemy spawned and was seen in Adrian's past matches on this layer
//!   * a live game server: current and next layer, teams, players, and the enemy headcount
//!
//! Live mode shows these in the "Intel" section of the sidebar.

use crate::assets::Job;
use crate::net::Remote;
use crate::store::Settings;
use crate::style;
use egui::{Color32, Painter, Rect, RichText};
use serde::Deserialize;
use squadprob_core::grid::{Grid, Mobility};
use squadprob_core::precomputed::{decode_terrain, decode_travel, LayerManifest, VariantManifest, FORMAT};
use squadprob_core::rules::Config;
use squadprob_core::terrain::TerrainMap;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- precomputed grids

#[derive(Default)]
pub struct Precomputed {
    pub terrain: Option<TerrainMap>,
    /// Exposure grid (0..255) and its side length.
    pub exposure: Option<(Vec<u8>, usize)>,
    travel: Vec<(f32, f32, Vec<f32>, usize, usize, f32)>,
}

impl Precomputed {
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
            if let Some(e) = &vm.exposure {
                p.exposure = remote.data(&format!("{base}/{}", e.file), false).ok().filter(|b| b.len() == e.res * e.res).map(|b| (b, e.res));
            }
        }
        let lm: Option<LayerManifest> =
            remote.data(&format!("precomputed/layers/{raw}.json"), false).ok().and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(lm) = lm.filter(|m| m.format == FORMAT) {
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
        for (x, y, d, w, h, cell) in self.travel.drain(..) {
            if w == grid.w && h == grid.h && (cell - grid.cell).abs() < 0.01 && grid.seed_geodesic(x, y, Mobility::Infantry, d) {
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

/// One overlay: a res x res grid (0..1) drawn in one colour.
pub struct Overlay {
    pub label: &'static str,
    pub detail: String,
    pub show: bool,
    color: [u8; 3],
    grid: Option<(Vec<f32>, usize)>,
    tex: Option<egui::TextureHandle>,
}

impl Overlay {
    fn new(label: &'static str, color: [u8; 3]) -> Overlay {
        Overlay { label, detail: "loading…".into(), show: false, color, grid: None, tex: None }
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
                let a = (v.clamp(0.0, 1.0).sqrt() * 210.0) as u8;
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
    started: bool,
    priors: Option<Job<PriorsResp>>,
    history: Option<Job<HistoryResp>>,
    /// Where rounds landed in saved matches on this map (#36), from /api/v2/history/impacts.
    impacts: Option<Job<ImpactHistory>>,
    server_job: Option<Job<ServerInfo>>,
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
            overlays: vec![
                Overlay::new("Enemy mortar/emplacement spots (SquadCalc)", [70, 235, 120]),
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
        // where rounds landed in every saved match on this map variant (#36); empty until matches record impacts
        let (r, l) = (remote.clone(), layer.to_string());
        self.impacts = Some(Job::spawn("impacts", ctx, move || {
            let b = r.api_get(&format!("history/impacts?layer={l}&res=64&all_variant=1"))?;
            serde_json::from_slice(&b).map_err(|e| e.to_string())
        }));
        match exposure {
            Some((e, res)) => {
                // stretch to the map's own most exposed spot (real maps top out well below 255)
                let peak = e.iter().copied().max().unwrap_or(0).max(1) as f32;
                let g = e.iter().map(|v| *v as f32 / peak).collect();
                self.overlays[IDX_EXPOSURE].set(Some(g), res, "line of sight from the ground within 800 m, thinned by trees and buildings".into());
            }
            None => self.overlays[IDX_EXPOSURE].set(None, 0, "not precomputed for this map yet".into()),
        }
        self.remote = Some(remote);
        self.started = true;
    }

    fn poll_jobs(&mut self) {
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
                    self.overlays[IDX_WEAPONS].set(p.weapons.grid, p.res, format!("{wc} placements logged by SquadCalc users"));
                    self.overlays[IDX_TARGETS].set(p.targets.grid, p.res, format!("{tc} targets logged by SquadCalc users"));
                }
                Err(e) => {
                    self.overlays[IDX_WEAPONS].set(None, 0, format!("unavailable: {e}"));
                    self.overlays[IDX_TARGETS].set(None, 0, "unavailable".into());
                }
            }
        }
        if let Some(r) = self.history.as_mut().and_then(|j| j.take()) {
            self.history = None;
            match r {
                Ok(h) => {
                    let m = h.matches;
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

    /// The sidebar section. Returns true when the model input changed (enemy headcount).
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
            ui.label(RichText::new(e).size(11.0).color(style::ENEMY));
        }
        if let Some(s) = &self.server {
            ui.label(RichText::new(&s.name).size(12.0));
            let q = s.queue.filter(|q| *q > 0).map(|q| format!(" (+{q} queue)")).unwrap_or_default();
            ui.label(RichText::new(format!("{} / {} players{q}", s.players, s.max_players.unwrap_or(100))).size(11.0).color(style::TEXT_DIM));
            let here = s.layer_match.as_ref().map(|m| m.raw_name == self.layer).unwrap_or(false);
            let layer = s.layer.clone().unwrap_or_else(|| "?".into());
            ui.label(RichText::new(format!("Now: {layer}")).size(11.0).color(if here { style::FRIEND } else { style::ENEMY }));
            if !here {
                ui.label(RichText::new("The server is on a different layer than this match.").size(11.0).color(style::ENEMY));
            }
            if s.map_change.changed {
                ui.label(RichText::new(format!("Map changed from {}", s.map_change.previous.clone().unwrap_or_default())).size(11.0).color(style::ENEMY));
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
        for o in &mut self.overlays {
            ui.add_enabled(o.available(), egui::Checkbox::new(&mut o.show, o.label));
            ui.label(RichText::new(&o.detail).size(10.5).color(style::TEXT_DIM));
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
