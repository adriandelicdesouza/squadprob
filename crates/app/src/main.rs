//! squadprob v2: a native Windows app for Squad that keeps an intelligence picture of the match.
//! Milestone 1: Live mode.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod aar_ui;
mod armor_ui;
mod assets;
mod changelog;
mod chime;
mod crash;
mod defilade_overlay;
mod feeds;
// icon key registry (#274); the drawn icons in style.rs don't use it yet
#[allow(dead_code)]
mod heli_lz_overlay;
mod icons;
mod keys;
mod live;
mod mapview;
mod matches_ui;
mod mortargrid;
mod marquee;
mod net;
mod picker;
mod playbook_ui;
mod plan_mc;
mod profile_ui;
mod radial;
mod reach;
mod rollout_overlay;
mod scenario_map;
mod scenario_sync;
mod scenario_ui;
mod scenery;
mod scshapes;
mod search_overlay;
mod stat_sync;
mod stats_parse;
mod stats_ui;
mod store;
mod style;
mod tactics_ui;
mod terrain3d;
mod threat_overlay;
mod tutorial;
mod tone;
#[cfg(test)]
mod topocheck;
mod map2d_gpu;
mod view3d;
mod welcome;
mod widgets;
mod zones3d;

use assets::{load_catalog, load_match, Catalog, Job, MatchData, Thumbs};
use keys::Action;
use live::{Live, LiveEvent};
use net::{Remote, Sync};
use parking_lot::RwLock;
use picker::{Picker, PickerOutcome};
use welcome::WelcomeOutcome;
use squadprob_core::refine;
use squadprob_core::rules::{Config, Rules, WeightSet};
use squadprob_core::session::{Origin, Session};
use std::path::PathBuf;
use std::sync::Arc;
use store::{Paths, Recent, Settings, Token};

struct PendingMatch {
    session: Session,
    open: Open,
    job: Job<MatchData>,
}

/// What a match opens on once its map is ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    Live,
    /// Fork a plan at the start (Planning Tool).
    NewPlan,
    /// The plan that came with it (a scenario run).
    Plan(u64),
}

/// Which pre-match screen is showing (the Scenario Builder and the match picker sit under `Picker`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Welcome,
    Tutorial,
    Settings,
    Picker,
    Stats,
    /// The saved matches (#427).
    Matches,
}

/// What a match started from the picker is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Live,
    Planning,
}

struct App {
    paths: Paths,
    screen: Screen,
    mode: Mode,
    settings: Settings,
    token_edit: Token,
    remote: Arc<RwLock<Remote>>,
    sync: Sync,
    scenarios: scenario_sync::Scenarios,
    stat_sync: stat_sync::StatSync,
    stats_ui: stats_ui::StatsState,
    matches_ui: matches_ui::MatchesState,
    catalog: Option<Job<Catalog>>,
    thumbs: Thumbs,
    picker: Picker,
    scenario_builder: Option<scenario_ui::ScenarioBuilder>,
    live: Option<Live>,
    pending: Option<PendingMatch>,
    weights: Option<(String, Job<WeightSet>)>,
    /// A refit at match end, or an undo of the last one (#342). Its message is toasted when it lands.
    refit: Option<Job<String>>,
    health: Option<Job<()>>,
    health_msg: Option<String>,
    rebinding: Option<Action>,
    toast: Option<(String, std::time::Instant)>,
    settings_dirty: bool,
}

fn make_remote(s: &Settings, paths: &Paths) -> Remote {
    let tok = store::load_token(s);
    Remote::new(&s.server, tok, s.local_data.as_ref().map(PathBuf::from), paths)
}

/// Mouse actions on the 2D map in Select mode, listed under the hotkeys. They can't be rebound.
const MOUSE_HELP: [(&str, &str); 3] = [
    ("Select several marks", "Shift+drag on empty ground"),
    ("Move marks", "drag one of them"),
    ("Mark menu", "right click"),
];

impl App {
    fn new(cc: &eframe::CreationContext<'_>, local_data: Option<String>) -> App {
        style::apply(&cc.egui_ctx);
        let paths = Paths::detect();
        let mut settings = Settings::load(&paths);
        if local_data.is_some() {
            settings.local_data = local_data;
        }
        let token_edit = store::load_token(&settings);
        let remote = Arc::new(RwLock::new(make_remote(&settings, &paths)));
        let ctx = cc.egui_ctx.clone();
        let sync = Sync::start(remote.clone(), paths.clone(), move || ctx.request_repaint());
        let ctx = cc.egui_ctx.clone();
        let scenarios = scenario_sync::Scenarios::start(remote.clone(), paths.clone(), move || ctx.request_repaint());
        let ctx = cc.egui_ctx.clone();
        let stat_sync = stat_sync::StatSync::start(remote.clone(), paths.clone(), move || ctx.request_repaint());
        crash::upload_pending(paths.clone(), remote.read().clone(), settings.upload_crashes);
        let mut app = App {
            scenarios,
            stat_sync,
            stats_ui: stats_ui::StatsState::default(),
            matches_ui: matches_ui::MatchesState::default(),
            screen: Screen::Welcome,
            mode: Mode::Live,
            thumbs: Thumbs::new(remote.clone()),
            paths,
            settings,
            token_edit,
            remote,
            sync,
            catalog: None,
            picker: Picker::new(),
            scenario_builder: None,
            live: None,
            pending: None,
            weights: None,
            refit: None,
            health: None,
            health_msg: None,
            rebinding: None,
            toast: None,
            settings_dirty: false,
        };
        app.reload_catalog(&cc.egui_ctx);
        app
    }

    fn reload_catalog(&mut self, ctx: &egui::Context) {
        let r = self.remote.read().clone();
        self.catalog = Some(Job::spawn("catalog", ctx, move || load_catalog(&r)));
        self.thumbs = Thumbs::new(self.remote.clone());
    }

    fn rebuild_remote(&mut self, ctx: &egui::Context) {
        *self.remote.write() = make_remote(&self.settings, &self.paths);
        self.sync.kick();
        self.stat_sync.kick();
        self.reload_catalog(ctx);
    }

    fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), std::time::Instant::now()));
    }

    fn start_match(&mut self, ctx: &egui::Context, session: Session, open: Open) {
        let r = self.remote.read().clone();
        let layer = session.layer.clone();
        let cfg = Config::default();
        self.pending = Some(PendingMatch { session, open, job: Job::spawn("match", ctx, move || load_match(&r, &layer, &cfg)) });
        self.fetch_weights(ctx, &self.pending.as_ref().unwrap().session.layer.clone());
    }

    /// Learned weights for this layer (global blended with layer, spec §11.3), cached for offline use.
    fn fetch_weights(&mut self, ctx: &egui::Context, layer: &str) {
        let r = self.remote.read().clone();
        let l = layer.to_string();
        let cache = self.paths.cache().join("weights").join(format!("{layer}.json"));
        self.weights = Some((
            layer.to_string(),
            Job::spawn("weights", ctx, move || {
                match r.api_get(&format!("weights?layer={l}")) {
                    Ok(b) => {
                        let w: WeightSet = serde_json::from_slice(&b).map_err(|e| e.to_string())?;
                        let _ = store::atomic_write(&cache, &b);
                        Ok(w)
                    }
                    Err(e) => std::fs::read(&cache).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or(e),
                }
            }),
        ));
    }

    /// At match end: refit the layer and global weights to this match's outcomes, in the background (#342).
    /// Nothing is sent when the match has too few new outcomes that place the enemy, or wasn't played.
    /// The outcomes are noted as used, so opening the match again teaches nothing twice (#360).
    fn refit_weights(&mut self, ctx: &egui::Context, live: &mut Live) {
        // without the homeserver there is nowhere to keep what was learned: leave them for another time
        if self.refit.is_some() || self.sync.status.lock().online == Some(false) || refine::new_outcomes(&live.session).is_none() {
            return;
        }
        let r = self.remote.read().clone();
        let session = live.session.clone();
        let input = live.model_input();
        live.note_learned();
        self.refit = Some(Job::spawn("refit", ctx, move || {
            let layer = session.layer.clone();
            let body = r.api_get(&format!("weights?layer={layer}"))?;
            let ws: WeightSet = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            let layer_start = ws.layer.unwrap_or(ws.global);
            let Some(f) = refine::refit_session(&session, &input, &layer_start, &ws.global) else { return Ok(String::new()) };
            r.api_put(&format!("weights/layer/{layer}"), &f.layer.rules.to_stored().map_err(|e| e.to_string())?)?;
            r.api_put("weights/global", &f.global.rules.to_stored().map_err(|e| e.to_string())?)?;
            Ok(format!("Learned from {} outcomes. Used from the next match.", f.outcomes))
        }));
    }

    /// Takes back the last refit, for this layer and globally (#342). Each target keeps its own previous
    /// weights, so a target with nothing to undo is skipped.
    fn undo_weights(&mut self, ctx: &egui::Context, layer: &str) {
        let r = self.remote.read().clone();
        let l = layer.to_string();
        self.refit = Some(Job::spawn("undo", ctx, move || {
            let layer_body = serde_json::json!({ "layer": l }).to_string().into_bytes();
            let layer_ok = r.api_put("weights/undo", &layer_body).is_ok();
            let global_ok = r.api_put("weights/undo", b"{}").is_ok();
            if layer_ok || global_ok {
                Ok("Undid the last weight update.".to_string())
            } else {
                Err("Nothing to undo, or the homeserver is unreachable.".to_string())
            }
        }));
    }

    fn new_session(&mut self, r: &Recent) -> Session {
        let mut s = Session::new(store::new_session_id(), &r.layer, &r.variant, r.my_team, r.units.clone(), store::wall_ms());
        s.name = r.layer_name.clone();
        if self.mode == Mode::Planning {
            s.origin = Origin::Planning;
        }
        s
    }

    fn save_live(&mut self, force: bool) {
        let Some(live) = &mut self.live else { return };
        if let Some(t) = live.dirty_save {
            if force || t.elapsed().as_millis() > 250 {
                live.dirty_save = None;
                if let Err(e) = store::save_session_local(&self.paths, &live.session) {
                    self.toast = Some((format!("Couldn't save locally: {e}"), std::time::Instant::now()));
                }
                self.sync.push(&live.session);
            }
        }
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.settings;
        ui.label("Homeserver URL").on_hover_text("Address of your squadprob server, e.g. https://squad.delicsouza.com");
        if crate::widgets::field(ui, &mut s.server, false, |t| t.desired_width(f32::INFINITY)).lost_focus() {
            self.settings_dirty = true;
        }
        ui.label(egui::RichText::new("Cloudflare Access service token (stored in Windows Credential Manager)").size(11.0).color(style::TEXT_DIM));
        ui.label(egui::RichText::new("Client ID").size(11.0));
        crate::widgets::field(ui, &mut self.token_edit.client_id, false, |t| t.hint_text("xxxxxxxx.access").desired_width(f32::INFINITY));
        ui.label(egui::RichText::new("Client Secret").size(11.0));
        crate::widgets::field(ui, &mut self.token_edit.client_secret, true, |t| t.hint_text("paste the secret (right-click or Ctrl+V)").password(true).desired_width(f32::INFINITY));
        ui.horizontal(|ui| {
            if ui.button("Save token").clicked() {
                match store::store_token(&mut self.settings, &self.token_edit) {
                    Ok(()) => {
                        self.settings_dirty = true;
                        self.health_msg = Some("Token saved.".into());
                    }
                    Err(e) => self.health_msg = Some(format!("Couldn't save token: {e}")),
                }
            }
            if ui.button("Test connection").clicked() {
                let r = make_remote(&self.settings, &self.paths);
                self.health = Some(Job::spawn("health", ui.ctx(), move || r.health()));
                self.health_msg = Some("Testing…".into());
            }
        });
        if let Some(j) = &mut self.health {
            if let Some(r) = j.take() {
                self.health_msg = Some(match r {
                    Ok(()) => "Connected to the homeserver.".into(),
                    Err(e) => format!("Not connected: {e}"),
                });
                self.health = None;
            }
        }
        if let Some(m) = &self.health_msg {
            ui.label(egui::RichText::new(m).size(11.5).color(style::ACCENT));
        }
        token_help(ui);
        ui.separator();
        let s = &mut self.settings;
        let mut local = s.local_data.clone().unwrap_or_default();
        ui.label(egui::RichText::new("Local map data folder (optional, for offline use; leave empty to use the server)").size(11.0).color(style::TEXT_DIM));
        if crate::widgets::field(ui, &mut local, false, |t| t.hint_text("e.g. D:\\squadprob\\data").desired_width(f32::INFINITY)).lost_focus() {
            s.local_data = if local.trim().is_empty() { None } else { Some(local.trim().to_string()) };
            self.settings_dirty = true;
        }
        ui.horizontal(|ui| {
            if ui.button("Open data folder").on_hover_text(self.paths.root.display().to_string()).clicked() {
                let _ = open_folder(&self.paths.root);
            }
            if ui.button("Open crashes folder").on_hover_text(self.paths.crashes().display().to_string()).clicked() {
                let _ = open_folder(&self.paths.crashes());
            }
        });
        if ui
            .checkbox(&mut self.settings.upload_crashes, "Upload crash logs to homeserver")
            .on_hover_text("Sends scrubbed panic reports (version, OS, stack trace, active screen and layer) on next launch. No saved matches or tokens.")
            .changed()
        {
            self.settings_dirty = true;
        }
        let total_crashes = crash::total_count(&self.paths);
        if total_crashes > 0 {
            let pending = crash::pending_count(&self.paths);
            let msg = if pending > 0 {
                format!("{total_crashes} local crash log(s) saved, {pending} pending upload.")
            } else {
                format!("{total_crashes} local crash log(s) saved.")
            };
            ui.label(egui::RichText::new(msg).size(11.0).color(style::TEXT_DIM));
        }
        ui.label(egui::RichText::new("Import: drop a match .json file onto the window.").size(11.0).color(style::TEXT_DIM));
        ui.separator();
        egui::CollapsingHeader::new("Hotkeys").id_salt("hotkeys").show(ui, |ui| {
            egui::Grid::new("binds").num_columns(2).striped(true).show(ui, |ui| {
                for a in Action::ALL {
                    ui.label(egui::RichText::new(a.label()).size(12.0));
                    let txt = if self.rebinding == Some(a) { "press a key…".to_string() } else { self.settings.keymap.text(a) };
                    if ui.button(txt).clicked() {
                        self.rebinding = Some(a);
                    }
                    ui.end_row();
                }
                for (what, how) in MOUSE_HELP {
                    ui.label(egui::RichText::new(what).size(12.0));
                    ui.label(egui::RichText::new(how).size(12.0).color(style::TEXT_DIM));
                    ui.end_row();
                }
            });
            if ui.button("Reset hotkeys").clicked() {
                self.settings.keymap = keys::Keymap::default();
                self.settings_dirty = true;
            }
        });
        changelog::ui(ui);
        tutorial::ui(ui);
    }

    fn capture_rebind(&mut self, ctx: &egui::Context) {
        let Some(a) = self.rebinding else { return };
        let ev = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            })
        });
        if let Some((key, m)) = ev {
            let chord = keys::Chord { key: key.name().to_string(), ctrl: m.command, shift: m.shift, alt: m.alt };
            // a key does one thing: drop it from any other action
            self.settings.keymap.binds.retain(|_, c| *c != chord);
            self.settings.keymap.binds.insert(a, chord);
            self.rebinding = None;
            self.settings_dirty = true;
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let files = ctx.input(|i| i.raw.dropped_files.clone());
        for f in files {
            let bytes = f.bytes().ok().or_else(|| std::fs::read(f.path()).ok());
            match bytes.and_then(|b| serde_json::from_slice::<Session>(&b).ok()) {
                Some(s) => {
                    let _ = store::save_session_local(&self.paths, &s);
                    self.sync.push(&s);
                    self.toast(format!("Imported match {}", s.id));
                    if self.live.is_none() {
                        self.start_match(ctx, s, Open::Live);
                    }
                }
                None => self.toast("That file isn't a squadprob match."),
            }
        }
    }
}

/// Show a folder in the file manager. On Windows this asks the shell to open it (ShellExecuteW)
/// rather than spawning explorer.exe as a child process, which Defender's behaviour model counts
/// against an unsigned app (#135).
fn open_folder(p: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let verb = wide("open".as_ref());
        let path = wide(p.as_os_str());
        // SAFETY: both strings are NUL-terminated UTF-16 that outlive the call; the other pointers are null.
        let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), path.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
        // ShellExecuteW returns a value above 32 on success
        if r as isize > 32 {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("couldn't open {} (shell error {})", p.display(), r as isize)))
        }
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open").arg(p).spawn().map(|_| ())
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.set_theme(egui::Theme::Dark);
        self.capture_rebind(&ctx);
        self.handle_drops(&ctx);

        // a match finished loading
        if let Some(p) = &mut self.pending {
            if let Some(r) = p.job.take() {
                let p = self.pending.take().unwrap();
                match r {
                    Ok(data) => {
                        let units = self.catalog.as_mut().and_then(|c| c.poll()).and_then(|r| r.as_ref().ok()).map(|c| c.units.clone()).unwrap_or_default();
                        let mut live = Live::new(p.session, data, units, Rules::default(), &ctx);
                        live.set_paths(&self.paths);
                        let enemy = live.session.enemy_team();
                        let layer = live.session.layer.clone();
                        let exposure = live.data.exposure.clone();
                        // every match played on this PC teaches the FOB model (#62); made-up ones don't,
                        // and the homeserver's copies of those are left out too (#237)
                        let (played, made_up): (Vec<Session>, Vec<Session>) = store::list_sessions_local(&self.paths).into_iter().partition(|s| s.is_real());
                        let skip = made_up.into_iter().map(|s| s.id).collect();
                        let past = played
                            .into_iter()
                            .rev()
                            .map(|s| squadprob_core::fobmodel::PastMatch {
                                id: s.id,
                                layer: s.layer,
                                my_team: s.my_team,
                                team1: squadprob_core::fobmodel::Pick { unit: s.team1.unit },
                                team2: squadprob_core::fobmodel::Pick { unit: s.team2.unit },
                                marks: s.state.marks,
                                flag_events: s.state.flag_events,
                            })
                            .collect();
                        live.learn_fobs(&ctx, self.remote.read().clone(), past, skip);
                        live.intel.start(&ctx, self.remote.read().clone(), &layer, enemy, exposure, &self.settings);
                        match p.open {
                            Open::Live => {}
                            Open::NewPlan => drop(live.fork_plan_now()),
                            Open::Plan(id) => live.open_plan(id),
                        }
                        let _ = store::save_session_local(&self.paths, &live.session);
                        self.sync.push(&live.session);
                        self.live = Some(live);
                    }
                    Err(e) => self.toast(format!("Couldn't open the match: {e}")),
                }
            }
        }
        if let Some(j) = &mut self.refit {
            if let Some(r) = j.take() {
                self.refit = None;
                match r {
                    Ok(msg) if !msg.is_empty() => {
                        self.toast(msg);
                        // the next match's weights come from the server, so reload them for an open match too
                        if let Some(layer) = self.live.as_ref().map(|l| l.session.layer.clone()) {
                            self.fetch_weights(&ctx, &layer);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => self.toast(format!("Weights: {e}")),
                }
            }
        }
        if let Some((layer, j)) = &mut self.weights {
            if let Some(r) = j.take() {
                if let (Ok(w), Some(l)) = (r, &mut self.live) {
                    if &l.session.layer == layer {
                        l.set_rules(w.effective());
                    }
                }
                self.weights = None;
            }
        }

        if let Some(mut live) = self.live.take() {
            crash::set_context("Live", Some(&live.session.layer), live.is_3d());
            live.gpu = frame.wgpu_render_state().cloned();
            let keymap = self.settings.keymap.clone();
            let status = self.sync.status.lock().clone();
            let before = self.settings.clone();
            let mut view = before.clone();
            let ev = {
                let this = &mut *self;
                let mut sui = |ui: &mut egui::Ui| this.settings_ui(ui);
                live.ui(ui, &mut view, &keymap, &status, &mut sui)
            };
            // the live UI edits a copy, while the settings panel inside it edits the real ones: bring over
            // whatever the live UI changed, so no option can be left behind (#235, #238)
            if self.settings.merge_changes(&before, &view) {
                if view.game_server != before.game_server {
                    self.picker.server_addr = view.game_server.clone();
                }
                self.settings_dirty = true;
            }
            match ev {
                LiveEvent::BackToPicker => {
                    // leaving the match is its end: learn from its outcomes in the background (#342)
                    self.refit_weights(&ctx, &mut live);
                    self.live = Some(live);
                    self.save_live(true);
                    self.live = None;
                }
                LiveEvent::LogToStats(draft) => {
                    // the match is over: leave it as Back does (learning from it if it was played),
                    // then open the Stat Tracker's review with what the match already knows (#421)
                    self.refit_weights(&ctx, &mut live);
                    self.live = Some(live);
                    self.save_live(true);
                    self.live = None;
                    self.screen = Screen::Stats;
                    let existing = self.stat_sync.snapshot();
                    self.stats_ui.open_prefilled(draft, &existing);
                }
                LiveEvent::UndoWeights => {
                    let layer = live.session.layer.clone();
                    self.undo_weights(&ctx, &layer);
                    self.live = Some(live);
                }
                LiveEvent::Toast(t) => {
                    self.live = Some(live);
                    self.toast(t);
                }
                LiveEvent::Export => {
                    let p = self.paths.exports().join(format!("{}.json", live.session.id));
                    let r = serde_json::to_vec_pretty(&live.session).map_err(|e| e.to_string()).and_then(|b| store::atomic_write(&p, &b).map_err(|e| e.to_string()));
                    self.live = Some(live);
                    match r {
                        Ok(()) => {
                            self.toast(format!("Exported to {}", p.display()));
                            let dir = self.paths.exports();
                            std::thread::spawn(move || {
                                let _ = open_folder(&dir);
                            });
                        }
                        Err(e) => self.toast(format!("Export failed: {e}")),
                    }
                }
                LiveEvent::None => self.live = Some(live),
            }
            self.save_live(false);
        } else {
            let scr = if self.pending.is_some() {
                "LoadingMatch"
            } else if self.scenario_builder.is_some() {
                "ScenarioBuilder"
            } else {
                match self.screen {
                    Screen::Welcome => "Welcome",
                    Screen::Tutorial => "Tutorial",
                    Screen::Settings => "Settings",
                    Screen::Picker => "Picker",
                    Screen::Stats => "Stats",
                    Screen::Matches => "Matches",
                }
            };
            crash::set_context(scr, None, false);
            egui::CentralPanel::default().show(ui, |ui| {
                if self.pending.is_some() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(ui.available_height() * 0.4);
                        ui.spinner();
                        ui.label("Preparing the map: minimap, heightmap, water and cover, world grid…");
                    });
                    return;
                }
                match self.screen {
                    Screen::Welcome => {
                        match welcome::ui(ui) {
                            Some(WelcomeOutcome::Live) => {
                                self.mode = Mode::Live;
                                self.screen = Screen::Picker;
                            }
                            Some(WelcomeOutcome::Planning) => {
                                self.mode = Mode::Planning;
                                self.screen = Screen::Picker;
                            }
                            Some(WelcomeOutcome::Scenario) => {
                                self.scenario_builder = Some(scenario_ui::ScenarioBuilder::new(&self.scenarios));
                                self.screen = Screen::Picker;
                            }
                            Some(WelcomeOutcome::Stats) => self.screen = Screen::Stats,
                            Some(WelcomeOutcome::StatsScreenshot) => {
                                self.stats_ui.open_screenshot_prompt();
                                self.screen = Screen::Stats;
                            }
                            Some(WelcomeOutcome::Matches) => {
                                self.matches_ui.reload(&ctx, &self.paths);
                                self.screen = Screen::Matches;
                            }
                            Some(WelcomeOutcome::Tutorial) => self.screen = Screen::Tutorial,
                            Some(WelcomeOutcome::Settings) => self.screen = Screen::Settings,
                            None => {}
                        }
                        return;
                    }
                    Screen::Tutorial => {
                        if ui.button("‹ Welcome").clicked() {
                            self.screen = Screen::Welcome;
                        }
                        ui.separator();
                        egui::ScrollArea::vertical().id_salt("tutorial-screen").auto_shrink(false).show(ui, tutorial::screen);
                        return;
                    }
                    Screen::Settings => {
                        if ui.button("‹ Welcome").clicked() {
                            self.screen = Screen::Welcome;
                        }
                        ui.separator();
                        egui::ScrollArea::vertical().id_salt("settings-screen").auto_shrink(false).show(ui, |ui| self.settings_ui(ui));
                        return;
                    }
                    Screen::Stats => {
                        if let Some(stats_ui::StatsAction::BackToWelcome) =
                            stats_ui::ui(ui, &ctx, &mut self.stats_ui, &self.stat_sync, &self.paths)
                        {
                            self.screen = Screen::Welcome;
                        }
                        return;
                    }
                    Screen::Matches => {
                        match matches_ui::ui(ui, &mut self.matches_ui, &self.paths, &self.sync, &self.remote) {
                            Some(matches_ui::MatchesAction::Back) => self.screen = Screen::Welcome,
                            Some(matches_ui::MatchesAction::Open(id)) => match store::load_session_local(&self.paths, &id) {
                                Some(s) => {
                                    self.mode = Mode::Live;
                                    self.screen = Screen::Picker;
                                    self.start_match(&ctx, s, Open::Live);
                                }
                                None => self.toast("That match is gone from this PC."),
                            },
                            None => {}
                        }
                        return;
                    }
                    Screen::Picker => {}
                }
                let cat = self.catalog.as_mut().and_then(|c| c.poll());
                match cat {
                    None => {
                        ui.spinner();
                        ui.label("Loading maps from the homeserver…");
                    }
                    Some(Err(e)) => {
                        ui.heading("Couldn't load the map list");
                        ui.label(egui::RichText::new(e.clone()).color(style::ENEMY));
                        ui.label("Set the homeserver and service token below, or point to a local data folder.");
                        ui.separator();
                        self.settings_ui(ui);
                        if ui.button("Retry").clicked() {
                            self.rebuild_remote(&ctx);
                        }
                    }
                    Some(Ok(_)) => {
                        let resumable: Vec<Session> = store::list_sessions_local(&self.paths)
                            .into_iter()
                            .filter(|s| store::wall_ms() - s.updated < 3 * 3600 * 1000 && (!s.state.marks.is_empty() || s.clock.running()))
                            .take(3)
                            .collect();
                        let recents = self.settings.recents.clone();
                        let mut job = self.catalog.take();
                        let mut sb_out = None;
                        let out = match job.as_mut().and_then(|j| j.poll()) {
                            Some(Ok(cat)) => {
                                if let Some(sb) = &mut self.scenario_builder {
                                    sb_out = sb.ui(ui, cat, &mut self.thumbs, &self.remote, &self.scenarios, &self.settings);
                                    None
                                } else {
                                    if self.picker.server_addr.is_empty() && !self.settings.game_server.is_empty() {
                                        self.picker.server_addr = self.settings.game_server.clone();
                                    }
                                    if self.picker.wants_stats() {
                                        self.picker.stats = self.stat_sync.snapshot();
                                    }
                                    let r = self.picker.ui(ui, cat, &mut self.thumbs, &self.remote, &recents, &resumable);
                                    let a = self.picker.server_addr.trim();
                                    if crate::feeds::valid_addr(a) && a != self.settings.game_server {
                                        self.settings.game_server = a.to_string();
                                        self.settings_dirty = true;
                                    }
                                    r
                                }
                            }
                            _ => None,
                        };
                        self.catalog = job;
                        match sb_out {
                            Some(scenario_ui::ScenarioOutcome::Back) => {
                                self.scenario_builder = None;
                                self.screen = Screen::Welcome;
                            }
                            Some(scenario_ui::ScenarioOutcome::Toast(msg)) => {
                                self.toast(msg);
                            }
                            Some(scenario_ui::ScenarioOutcome::Run(sc)) => {
                                let (session, plan_id) = sc.to_session(store::new_session_id(), store::wall_ms());
                                self.scenario_builder = None;
                                self.screen = Screen::Picker;
                                self.start_match(&ctx, session, Open::Plan(plan_id));
                            }
                            None => {}
                        }
                        match out {
                            Some(PickerOutcome::Start(r)) => {
                                self.settings.push_recent(r.clone());
                                self.settings_dirty = true;
                                let s = self.new_session(&r);
                                let open = if self.mode == Mode::Planning { Open::NewPlan } else { Open::Live };
                                self.start_match(&ctx, s, open);
                            }
                            Some(PickerOutcome::Resume(id)) => {
                                if let Some(s) = store::load_session_local(&self.paths, &id) {
                                    self.start_match(&ctx, s, Open::Live);
                                }
                            }
                            Some(PickerOutcome::Welcome) => {
                                self.screen = Screen::Welcome;
                            }
                            // only the scenario setup picker returns these; the match picker never does
                            Some(PickerOutcome::Select { .. }) | None => {}
                        }
                    }
                }
            });
        }

        if let Some((t, at)) = &self.toast {
            if at.elapsed().as_secs_f32() < 4.0 {
                egui::Area::new(egui::Id::unique("toast")).anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -210.0)).show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(t));
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            } else {
                self.toast = None;
            }
        }
        if self.settings_dirty {
            self.settings_dirty = false;
            let remote_changed = {
                let r = self.remote.read();
                r.base != self.settings.server.trim_end_matches('/')
                    || r.local_data != self.settings.local_data.as_ref().map(PathBuf::from)
                    || r.token.client_id != store::load_token(&self.settings).client_id
            };
            self.settings.save(&self.paths);
            if remote_changed {
                self.rebuild_remote(&ctx);
            }
        }
    }

    fn on_exit(&mut self) {
        self.save_live(true);
        self.settings.save(&self.paths);
    }
}

fn main() -> eframe::Result {
    crash::install(Paths::detect());
    let mut local_data = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--data" {
            local_data = args.next();
        }
    }
    let mut opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title(concat!("squadprob ", env!("CARGO_PKG_VERSION"))).with_inner_size([1600.0, 950.0]).with_min_inner_size([900.0, 600.0]).with_drag_and_drop(true),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    #[cfg(windows)]
    {
        // DirectX 12 works on Windows on ARM; fall back to whatever wgpu finds
        use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
        if let WgpuSetup::CreateNew(ref mut c) = opts.wgpu_options.wgpu_setup {
            c.instance_descriptor.backends = eframe::wgpu::Backends::DX12 | eframe::wgpu::Backends::VULKAN;
            let _: &WgpuSetupCreateNew = c;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = &mut opts;
    }
    eframe::run_native("squadprob", opts, Box::new(move |cc| Ok(Box::new(App::new(cc, local_data)))))
}

/// Expandable help under the token fields: how to make a Cloudflare Access
/// service token and what each Settings field means.
fn token_help(ui: &mut egui::Ui) {
    egui::CollapsingHeader::new("How do I get a service token?")
        .id_salt("token_help")
        .default_open(false)
        .show(ui, |ui| {
            let small = |t: &str| egui::RichText::new(t).size(11.5);
            ui.label(small("The homeserver sits behind Cloudflare Access. A service token lets this app pass Access without a browser login."));
            ui.add_space(4.0);
            ui.label(small("1. Open the Cloudflare Zero Trust dashboard (one.dash.cloudflare.com)."));
            ui.label(small("2. Go to Access controls > Service credentials > Service Tokens, then Create Service Token."));
            ui.label(small("3. Give it a name (e.g. squadprob-desktop) and a duration (Non-expiring is fine for personal use)."));
            ui.label(small("4. Copy the Client ID and Client Secret right away. The secret is shown only once."));
            ui.label(small("5. Open the Access application for your squadprob host and add a policy with Action \"Service Auth\" that includes this token. Save."));
            ui.label(small("6. Paste both values above, press Save token, then Test connection."));
            ui.add_space(4.0);
            ui.label(egui::RichText::new("What the fields are").size(11.5).strong());
            ui.label(small("Homeserver URL: where the server lives, e.g. https://squad.delicsouza.com."));
            ui.label(small("Client ID: the public half of the token, ends in .access. Sent as the CF-Access-Client-Id header."));
            ui.label(small("Client Secret: the private half. Sent as CF-Access-Client-Secret and stored in Windows Credential Manager, never in a file."));
            ui.add_space(2.0);
            ui.label(small("If Test connection says 403 or redirects to a login page, the Service Auth policy is missing or doesn't include this token."));
            ui.hyperlink_to(
                small("Cloudflare docs: service tokens"),
                "https://developers.cloudflare.com/cloudflare-one/access-controls/service-credentials/service-tokens/",
            );
        });
}
