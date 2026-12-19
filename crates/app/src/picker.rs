//! The match picker (spec §5): map -> layer -> teams -> Start, all with mouse or arrows/Enter/Esc,
//! plus one-click re-entry for the last five combinations.

use crate::assets::{load_layer, Catalog, Job, Thumbs};
use crate::net::Remote;
use crate::store::Recent;
use crate::style;
use egui::{Color32, Key, RichText, Sense, Vec2};
use parking_lot::RwLock;
use squadprob_core::data::{IndexEntry, IndexLayer, IndexVariant, Layer, Units};
use squadprob_core::session::Session;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Map,
    Layer,
    Teams,
}

pub enum PickerOutcome {
    Start(Recent),
    Resume(String),
}

pub struct Picker {
    step: Step,
    search: String,
    /// Layer search in step 2 (loose words over map, layer and mode).
    layer_search: String,
    /// Raw name of the layer the linked server is running now, shown first in step 2.
    server_layer_raw: Option<String>,
    focus_search: bool,
    map_sel: usize,
    layer_sel: usize,
    map: Option<IndexEntry>,
    layer_pick: Option<(IndexVariant, IndexLayer)>,
    layers: HashMap<String, Job<Layer>>,
    layer_data: HashMap<String, Arc<Layer>>,
    my_team: u8,
    units: [Option<String>; 2],
    /// Search text for each team's unit list.
    unit_filter: [String; 2],
    /// "Which one am I?": a vehicle seen at main narrows the unit list to units that field it (#unit-picker).
    vehicle_hint: [String; 2],
    /// Faction tile picked for each team in the Teams step (faction code).
    faction_pick: [Option<String>; 2],
    /// Faction flag textures from the server (assets/flag/<code>), loaded off the UI thread.
    flag_tex: HashMap<String, egui::TextureHandle>,
    flag_fetch: std::sync::Arc<std::sync::Mutex<HashMap<String, Option<egui::ColorImage>>>>,
    flag_asked: std::collections::HashSet<String>,
    /// Linked game server (ip:query port), kept in step with Settings by the app.
    pub server_addr: String,
    server_job: Option<Job<crate::feeds::ServerInfo>>,
    server_msg: Option<String>,
    server_next: bool,
}

fn mode_rank(m: &str) -> u8 {
    match m {
        "RAAS" => 0,
        "AAS" => 1,
        "Invasion" => 2,
        "Insurgency" => 3,
        "Destruction" => 4,
        "TC" | "Territory Control" => 5,
        "Seed" => 8,
        "Training" => 9,
        _ => 6,
    }
}

impl Picker {
    pub fn new() -> Picker {
        Picker {
            step: Step::Map,
            search: String::new(),
            layer_search: String::new(),
            server_layer_raw: None,
            focus_search: true,
            map_sel: 0,
            layer_sel: 0,
            map: None,
            layer_pick: None,
            layers: HashMap::new(),
            layer_data: HashMap::new(),
            my_team: 1,
            units: [None, None],
            unit_filter: [String::new(), String::new()],
            vehicle_hint: [String::new(), String::new()],
            faction_pick: [None, None],
            flag_tex: HashMap::new(),
            flag_fetch: Default::default(),
            flag_asked: Default::default(),
            server_addr: String::new(),
            server_job: None,
            server_msg: None,
            server_next: false,
        }
    }

    /// "Fill from server": jump to the layer the linked game server is on (or will be on next), with
    /// its factions when the server names units this catalogue knows.
    fn server_row(&mut self, ui: &mut egui::Ui, cat: &Catalog, remote: &Arc<RwLock<Remote>>) {
        let ctx = ui.ctx().clone();
        let mut fetch = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Game server").color(style::TEXT_DIM));
            crate::widgets::field(ui, &mut self.server_addr, false, |t| t.hint_text("ip:query port or BattleMetrics id").desired_width(170.0));
            let busy = self.server_job.is_some();
            if ui.add_enabled(!busy && !self.server_addr.trim().is_empty(), egui::Button::new("Current layer")).clicked() {
                fetch = Some(false);
            }
            if ui.add_enabled(!busy && !self.server_addr.trim().is_empty(), egui::Button::new("Next layer")).clicked() {
                fetch = Some(true);
            }
            if busy {
                ui.spinner();
            }
            if let Some(m) = &self.server_msg {
                ui.label(RichText::new(m).size(12.0).color(style::TEXT_DIM));
            }
        });
        if let Some(next) = fetch {
            let (r, a) = (remote.read().clone(), self.server_addr.trim().to_string());
            self.server_msg = None;
            self.server_next = next;
            self.server_job = Some(Job::spawn("server", &ctx, move || crate::feeds::fetch_server(&r, &a)));
        }
        let Some(res) = self.server_job.as_mut().and_then(|j| j.take()) else { return };
        let next = self.server_next;
        self.server_job = None;
        let s = match res {
            Ok(s) => s,
            Err(e) => {
                self.server_msg = Some(e);
                return;
            }
        };
        let (want, name) = if next { (s.next_layer_match.clone(), s.next_layer.clone()) } else { (s.layer_match.clone(), s.layer.clone()) };
        if !next {
            // the live layer stays at the top of the layer list, whatever the search
            self.server_layer_raw = s.layer_match.as_ref().map(|m| m.raw_name.clone());
        }
        let Some(m) = want else {
            self.server_msg = Some(format!("{}: layer {} isn't in the map data", s.name, name.unwrap_or_else(|| "?".into())));
            return;
        };
        for e in &cat.maps {
            for v in &e.variants {
                if let Some(l) = v.layers.iter().find(|l| l.raw_name == m.raw_name) {
                    self.map = Some(e.clone());
                    self.layer_pick = Some((v.clone(), l.clone()));
                    // the server names teams by unit (e.g. USA_LO_CombinedArms); use them when known
                    let pick = |t: &Option<String>| t.as_ref().filter(|u| cat.units.contains_key(u.as_str())).cloned();
                    self.units = [pick(&s.team1), pick(&s.team2)];
                    if next {
                        self.units = [None, None];
                    }
                    self.step = Step::Teams;
                    self.server_msg = Some(format!("{} · {} players", s.name, s.players));
                    let _ = self.layer(&ctx, remote, &m.raw_name);
                    return;
                }
            }
        }
        self.server_msg = Some(format!("layer {} isn't in the map data", m.raw_name));
    }

    fn filtered<'a>(&self, cat: &'a Catalog) -> Vec<&'a IndexEntry> {
        let q = self.search.to_lowercase();
        cat.maps
            .iter()
            .filter(|m| m.variants.iter().any(|v| !v.layers.is_empty()))
            .filter(|m| q.is_empty() || m.map_name.to_lowercase().contains(&q) || m.map_id.to_lowercase().contains(&q))
            .collect()
    }

    /// The map's layers, filtered by loose word matching on map, layer and mode (SquadCalc style:
    /// "mut raas" finds Mutaha RAAS v2). The linked server's current layer goes to the top.
    fn layer_list(map: &IndexEntry, query: &str, live: Option<&str>) -> Vec<(IndexVariant, IndexLayer)> {
        let mut out: Vec<(IndexVariant, IndexLayer)> =
            map.variants.iter().flat_map(|v| v.layers.iter().map(move |l| (v.clone(), l.clone()))).collect();
        out.retain(|(_, l)| {
            let text = format!("{} {} {} {}", map.map_name, l.name, l.gamemode, l.raw_name);
            fuzzy_match(query, &text)
        });
        out.sort_by(|a, b| {
            (mode_rank(&a.1.gamemode), &a.1.gamemode, natural(&a.1.name)).cmp(&(mode_rank(&b.1.gamemode), &b.1.gamemode, natural(&b.1.name)))
        });
        if let Some(raw) = live {
            if let Some(i) = out.iter().position(|(_, l)| l.raw_name == raw) {
                let row = out.remove(i);
                out.insert(0, row);
            }
        }
        out
    }

    /// Server art (`assets/<kind>/<name>`: flags, vehicle pictures), or None until it has arrived
    /// or when the server has none. Fetched off the UI thread and cached.
    fn art_icon(&mut self, ctx: &egui::Context, remote: &Arc<RwLock<Remote>>, kind: &str, name: &str) -> Option<egui::TextureId> {
        let code = format!("{kind}/{name}");
        if let Some(t) = self.flag_tex.get(&code) {
            return Some(t.id());
        }
        let arrived = self.flag_fetch.lock().ok().and_then(|mut m| m.remove(&code));
        if let Some(img) = arrived {
            if let Some(img) = img {
                let t = ctx.load_texture(format!("art-{code}"), img, egui::TextureOptions::LINEAR);
                let id = t.id();
                self.flag_tex.insert(code, t);
                return Some(id);
            }
            return None;
        }
        if self.flag_asked.insert(code.clone()) {
            let r = remote.read().clone();
            let (fetch, ctx2, code2) = (self.flag_fetch.clone(), ctx.clone(), code.clone());
            // percent-encode the name: vehicle types contain spaces
            let enc: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
            let path = format!("assets/{kind}/{enc}.webp");
            std::thread::spawn(move || {
                let img = r
                    .api_get(&path)
                    .ok()
                    .and_then(|b| image::load_from_memory(&b).ok())
                    .map(|i| {
                        let rgba = i.to_rgba8();
                        let (w, h) = rgba.dimensions();
                        egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw())
                    });
                if let Ok(mut m) = fetch.lock() {
                    m.insert(code2, img);
                }
                ctx2.request_repaint();
            });
        }
        None
    }

    fn layer(&mut self, ctx: &egui::Context, remote: &Arc<RwLock<Remote>>, raw: &str) -> Option<Arc<Layer>> {
        if let Some(l) = self.layer_data.get(raw) {
            return Some(l.clone());
        }
        let job = self.layers.entry(raw.to_string()).or_insert_with(|| {
            let (r, raw) = (remote.read().clone(), raw.to_string());
            Job::spawn("layer", ctx, move || load_layer(&r, &raw))
        });
        if let Some(Ok(l)) = job.take() {
            let l = Arc::new(l);
            self.layer_data.insert(raw.to_string(), l.clone());
            return Some(l);
        }
        None
    }

    fn enter_teams(&mut self, l: &Layer) {
        self.units = [l.default_unit(1).map(String::from), l.default_unit(2).map(String::from)];
        self.step = Step::Teams;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        cat: &Catalog,
        thumbs: &mut Thumbs,
        remote: &Arc<RwLock<Remote>>,
        recents: &[Recent],
        resumable: &[Session],
    ) -> Option<PickerOutcome> {
        let ctx = ui.ctx().clone();
        let mut out = None;
        let (up, down, enter, esc) = ctx.input(|i| {
            (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown), i.key_pressed(Key::Enter), i.key_pressed(Key::Escape))
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("squadprob").font(style::logo_font(26.0)).color(style::ACCENT));
            ui.label(RichText::new("v2 · Live").size(14.0).color(style::TEXT_DIM));
            ui.add_space(16.0);
            let crumbs = match self.step {
                Step::Map => "1  Map".to_string(),
                Step::Layer => format!("1  {}  ›  2  Layer", self.map.as_ref().map(|m| m.map_name.as_str()).unwrap_or("")),
                Step::Teams => format!(
                    "1  {}  ›  2  {}  ›  3  Teams",
                    self.map.as_ref().map(|m| m.map_name.as_str()).unwrap_or(""),
                    self.layer_pick.as_ref().map(|l| l.1.name.as_str()).unwrap_or("")
                ),
            };
            ui.label(RichText::new(crumbs).size(15.0).color(style::TEXT));
        });
        ui.separator();

        if self.step == Step::Map && (!recents.is_empty() || !resumable.is_empty()) {
            ui.horizontal_wrapped(|ui| {
                if !resumable.is_empty() {
                    ui.label(RichText::new("Resume").color(style::TEXT_DIM));
                    for s in resumable.iter().take(3) {
                        let txt = format!(
                            "{} · {} marks · {}",
                            if s.name.is_empty() { s.layer.clone() } else { s.name.clone() },
                            s.state.marks.len(),
                            squadprob_core::session::fmt_clock(s.clock.now(crate::store::wall_ms()))
                        );
                        if ui.button(txt).clicked() {
                            out = Some(PickerOutcome::Resume(s.id.clone()));
                        }
                    }
                    ui.add_space(12.0);
                }
                if !recents.is_empty() {
                    ui.label(RichText::new("Recent").color(style::TEXT_DIM));
                    for r in recents {
                        let units: Vec<String> = r
                            .units
                            .iter()
                            .map(|u| u.as_ref().and_then(|u| cat.units.get(u)).and_then(|u| u.faction.clone()).unwrap_or_else(|| "?".into()))
                            .collect();
                        let txt = format!("{}  ·  {} vs {}  ·  team {}", r.layer_name, units[0], units[1], r.my_team);
                        if ui.button(txt).on_hover_text("Start this again").clicked() {
                            out = Some(PickerOutcome::Start(r.clone()));
                        }
                    }
                }
            });
            ui.separator();
        }

        if self.step == Step::Map {
            self.server_row(ui, cat, remote);
        }
        match self.step {
            Step::Map => {
                let resp = crate::widgets::field(ui, &mut self.search, false, |t| t.hint_text("Search maps…  (type to filter, arrows and Enter)").desired_width(360.0));
                if self.focus_search {
                    resp.request_focus();
                    self.focus_search = false;
                }
                if resp.changed() {
                    self.map_sel = 0;
                }
                let maps = self.filtered(cat);
                if down {
                    self.map_sel = (self.map_sel + 1).min(maps.len().saturating_sub(1));
                }
                if up {
                    self.map_sel = self.map_sel.saturating_sub(1);
                }
                let mut choose = if enter && !maps.is_empty() { Some(self.map_sel.min(maps.len() - 1)) } else { None };
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let tile = Vec2::new(200.0, 236.0);
                    let cols = ((ui.available_width() / (tile.x + 8.0)) as usize).max(1);
                    egui::Grid::new("maps").spacing(Vec2::splat(8.0)).show(ui, |ui| {
                        for (i, m) in maps.iter().enumerate() {
                            let v = m.variants.iter().max_by_key(|v| v.layers.len()).unwrap();
                            let tex = thumbs.get(&ctx, &v.id);
                            let n: usize = m.variants.iter().map(|v| v.layers.len()).sum();
                            let (rect, resp) = ui.allocate_exact_size(tile, Sense::click());
                            let sel = i == self.map_sel;
                            let p = ui.painter();
                            p.rect_filled(rect, 4.0, if sel || resp.hovered() { style::PANEL_2 } else { style::PANEL });
                            if sel {
                                p.rect_stroke(rect, 4.0, egui::Stroke::new(2.0, style::ACCENT), egui::StrokeKind::Inside);
                            }
                            let img = egui::Rect::from_min_size(rect.min + Vec2::new(4.0, 4.0), Vec2::splat(192.0));
                            match tex {
                                Some(t) => {
                                    p.image(t, img, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                                }
                                None => {
                                    p.rect_filled(img, 2.0, Color32::from_rgb(28, 32, 36));
                                }
                            }
                            p.text(
                                rect.left_bottom() + Vec2::new(8.0, -22.0),
                                egui::Align2::LEFT_CENTER,
                                &m.map_name,
                                egui::FontId::proportional(15.0),
                                style::TEXT,
                            );
                            p.text(
                                rect.left_bottom() + Vec2::new(8.0, -8.0),
                                egui::Align2::LEFT_CENTER,
                                format!("{n} layers"),
                                egui::FontId::proportional(11.0),
                                style::TEXT_DIM,
                            );
                            if resp.clicked() {
                                choose = Some(i);
                            }
                            if (i + 1) % cols == 0 {
                                ui.end_row();
                            }
                        }
                    });
                });
                if let Some(i) = choose {
                    self.map = Some(maps[i].clone());
                    self.step = Step::Layer;
                    self.layer_sel = 0;
                }
            }
            Step::Layer => {
                let Some(map) = self.map.clone() else {
                    self.step = Step::Map;
                    return None;
                };
                let list = Self::layer_list(&map, &self.layer_search, self.server_layer_raw.as_deref());
                if down {
                    self.layer_sel = (self.layer_sel + 1).min(list.len().saturating_sub(1));
                }
                if up {
                    self.layer_sel = self.layer_sel.saturating_sub(1);
                }
                if esc {
                    self.step = Step::Map;
                    self.focus_search = true;
                }
                let mut choose = if enter && !list.is_empty() { Some(self.layer_sel.min(list.len() - 1)) } else { None };
                ui.horizontal(|ui| {
                    if ui.button("‹ Back").clicked() {
                        self.step = Step::Map;
                        self.focus_search = true;
                    }
                    ui.label(RichText::new("Pick a layer (arrows and Enter, Esc back)").color(style::TEXT_DIM));
                });
                let lresp = crate::widgets::field(ui, &mut self.layer_search, false, |t| t.hint_text("Search layers, e.g. mut raas").desired_width(360.0));
                if lresp.changed() {
                    self.layer_sel = 0;
                }
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    let mut last_mode = String::new();
                    for (i, (v, l)) in list.iter().enumerate() {
                        if l.gamemode != last_mode {
                            ui.add_space(6.0);
                            ui.label(RichText::new(&l.gamemode).size(16.0).strong().color(style::ACCENT));
                            last_mode = l.gamemode.clone();
                        }
                        let sel = i == self.layer_sel;
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width().min(720.0), 84.0), Sense::click());
                        if sel && (up || down) {
                            ui.scroll_to_rect(rect, None);
                        }
                        let painter = ui.painter().clone();
                        painter.rect_filled(rect, 4.0, if sel || resp.hovered() { style::PANEL_2 } else { style::PANEL });
                        if sel {
                            painter.rect_stroke(rect, 4.0, egui::Stroke::new(2.0, style::ACCENT), egui::StrokeKind::Inside);
                        }
                        let img = egui::Rect::from_min_size(rect.min + Vec2::new(4.0, 4.0), Vec2::splat(76.0));
                        if let Some(t) = thumbs.get(&ctx, &v.id) {
                            painter.image(t, img, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        } else {
                            painter.rect_filled(img, 2.0, Color32::from_rgb(28, 32, 36));
                        }
                        // flag thumbnail: load the layer lazily for rows on screen
                        if ui.is_rect_visible(rect) {
                            if let Some(ld) = self.layer(&ctx, remote, &l.raw_name) {
                                // positions are in metres; the thumbnail covers the variant (approximate with flag extents)
                                let (w, h) = thumbs.extent(&v.id).unwrap_or_else(|| variant_extent(&ld));
                                for s in &ld.slots {
                                    let col = match s.team {
                                        Some(1) => style::FRIEND,
                                        Some(_) => style::ENEMY,
                                        None => style::NEUTRAL,
                                    };
                                    for p in &s.points {
                                        let q = img.min + Vec2::new(p.x / w * img.width(), p.y / h * img.height());
                                        painter.circle_filled(q, 2.5, col);
                                    }
                                }
                                let t1 = ld.team1.short.clone().or(ld.team1.faction.clone()).unwrap_or_default();
                                let t2 = ld.team2.short.clone().or(ld.team2.faction.clone()).unwrap_or_default();
                                painter.text(
                                    rect.min + Vec2::new(92.0, 50.0),
                                    egui::Align2::LEFT_TOP,
                                    format!("{t1} vs {t2}  ·  {} flags", ld.slots.iter().filter(|s| s.team.is_none()).count()),
                                    egui::FontId::proportional(12.0),
                                    style::TEXT_DIM,
                                );
                            }
                        }
                        painter.text(rect.min + Vec2::new(92.0, 18.0), egui::Align2::LEFT_TOP, &l.name, egui::FontId::proportional(16.0), style::TEXT);
                        if resp.clicked() {
                            choose = Some(i);
                        }
                    }
                });
                if let Some(i) = choose {
                    let (v, l) = list[i].clone();
                    let raw = l.raw_name.clone();
                    self.layer_pick = Some((v, l));
                    if let Some(ld) = self.layer(&ctx, remote, &raw) {
                        self.enter_teams(&ld);
                    } else {
                        self.units = [None, None];
                        self.step = Step::Teams;
                    }
                }
            }
            Step::Teams => {
                let Some((v, l)) = self.layer_pick.clone() else {
                    self.step = Step::Layer;
                    return None;
                };
                if esc {
                    self.step = Step::Layer;
                    return None;
                }
                let ld = self.layer(&ctx, remote, &l.raw_name);
                ui.horizontal(|ui| {
                    if ui.button("‹ Back").clicked() {
                        self.step = Step::Layer;
                    }
                    ui.label(RichText::new("Pick your side and each team's faction and unit (Enter starts, Esc back)").color(style::TEXT_DIM));
                });
                let Some(ld) = ld else {
                    ui.spinner();
                    return None;
                };
                if self.units[0].is_none() || self.units[1].is_none() {
                    let d = [ld.default_unit(1).map(String::from), ld.default_unit(2).map(String::from)];
                    for k in 0..2 {
                        if self.units[k].is_none() {
                            self.units[k] = d[k].clone();
                        }
                    }
                }
                if self.units == [None, None] {
                    self.units = [ld.default_unit(1).map(String::from), ld.default_unit(2).map(String::from)];
                }
                ui.add_space(8.0);
                // matchup banner: Team 1 VS Team 2, with each side's faction
                ui.horizontal(|ui| {
                    let f1 = ld.team(1).faction.clone().unwrap_or_else(|| "Team 1".into());
                    let f2 = ld.team(2).faction.clone().unwrap_or_else(|| "Team 2".into());
                    ui.add_sized([ui.available_width() * 0.42, 26.0], egui::Label::new(RichText::new(f1).size(17.0).strong().color(style::FRIEND)));
                    ui.label(RichText::new("VS").size(22.0).strong().color(style::ACCENT));
                    ui.add_sized([ui.available_width(), 26.0], egui::Label::new(RichText::new(f2).size(17.0).strong().color(style::ENEMY)));
                });
                ui.add_space(6.0);
                ui.columns(2, |cols| {
                    for (k, ui) in cols.iter_mut().enumerate() {
                        let team = (k + 1) as u8;
                        let ti = ld.team(team);
                        let mine = self.my_team == team;
                        egui::Frame::new()
                            .fill(if mine { style::FRIEND_DARK } else { style::PANEL_2 })
                            .corner_radius(6.0)
                            .inner_margin(12.0)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(format!("Team {team}")).size(18.0).strong());
                                    if let Some(t) = ti.tickets {
                                        ui.label(RichText::new(format!("{t:.0} tickets")).color(style::TEXT_DIM));
                                    }
                                });
                                if ui.radio(mine, "I'm on this team").clicked() {
                                    self.my_team = team;
                                }
                                ui.label(RichText::new(ti.faction.clone().unwrap_or_default()).color(style::TEXT_DIM));
                                // every unit in the catalogue, the layer's own default marked and listed first
                                let default = ld.default_unit(team).map(String::from);
                                // only the units this layer allows for the team (other layers' defaults are hidden), when the layer lists them
                                let allowed = ld.allowed_units(team);
                                let mut items: Vec<(String, String)> = cat
                                    .units
                                    .iter()
                                    .filter(|(id, _)| allowed.is_empty() || allowed.iter().any(|a| a == *id) || default.as_deref() == Some(id.as_str()))
                                    .map(|(id, u)| (id.clone(), u.label()))
                                    .collect();
                                // "which one am I?": keep units that field the vehicle the user sees at main
                                let hint = self.vehicle_hint[k].trim().to_lowercase();
                                if !hint.is_empty() {
                                    items.retain(|(id, _)| {
                                        cat.units.get(id).map(|u| u.vehicles.iter().any(|v| v.name.to_lowercase().contains(&hint))).unwrap_or(false)
                                    });
                                }
                                // units that share a label get their id and vehicle list appended, so they can be told apart
                                let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
                                for (_, l) in &items {
                                    *counts.entry(l.clone()).or_default() += 1;
                                }
                                for (id, l) in items.iter_mut() {
                                    if counts.get(l.as_str()).copied().unwrap_or(0) > 1 {
                                        let u = &cat.units[id.as_str()];
                                        let mut veh: Vec<String> = u.vehicles.iter().map(|v| v.name.clone()).collect();
                                        veh.sort();
                                        veh.dedup();
                                        let tail = if veh.is_empty() { id.clone() } else { format!("{id} · {}", veh.join(", ")) };
                                        *l = format!("{l}  [{tail}]");
                                    }
                                }
                                items.sort_by(|a, b| a.1.cmp(&b.1));
                                if let Some(d) = &default {
                                    if let Some(pos) = items.iter().position(|(id, _)| id == d) {
                                        let it = items.remove(pos);
                                        items.insert(0, (it.0, format!("{} (layer default)", it.1)));
                                    }
                                }
                                // step 1: pick a faction (a tile per faction the layer allows for this team)
                                let mut factions: Vec<(String, String)> = Vec::new();
                                for id in allowed.iter().map(|s| s.as_str()).chain(default.as_deref()) {
                                    if let Some(u) = cat.units.get(id) {
                                        let code = u.faction.clone().unwrap_or_else(|| "?".into());
                                        if !factions.iter().any(|(c, _)| *c == code) {
                                            factions.push((code, u.faction_name.clone().unwrap_or_default()));
                                        }
                                    }
                                }
                                factions.sort();
                                if self.faction_pick[k].is_none() {
                                    self.faction_pick[k] = self.units[k]
                                        .as_ref()
                                        .and_then(|id| cat.units.get(id))
                                        .and_then(|u| u.faction.clone())
                                        .or_else(|| factions.first().map(|(c, _)| c.clone()));
                                }
                                ui.label(RichText::new("1. Faction").size(11.0).strong());
                                ui.horizontal_wrapped(|ui| {
                                    for (code, name) in &factions {
                                        let on = self.faction_pick[k].as_deref() == Some(code.as_str());
                                        let fill = if on { style::FRIEND_DARK } else { style::PANEL_2 };
                                        let btn = egui::Button::new(RichText::new(format!("{code}\n{name}")).size(11.0)).fill(fill).min_size(Vec2::new(120.0, 38.0));
                                        let flag = self.art_icon(&ctx, remote, "flag", code);
                                        ui.vertical(|ui| {
                                            if let Some(id) = flag {
                                                ui.add(egui::Image::new(egui::load::SizedTexture::new(id, Vec2::new(40.0, 24.0))));
                                            }
                                            if ui.add(btn).clicked() {
                                                self.faction_pick[k] = Some(code.clone());
                                            }
                                        });
                                    }
                                });
                                // step 2: pick that faction's unit setup, as cards (type, name, vehicles)
                                ui.label(RichText::new("2. Setup").size(11.0).strong());
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Filter (optional)").size(10.5).color(style::TEXT_DIM));
                                    ui.add(egui::TextEdit::singleline(&mut self.unit_filter[k]).desired_width(150.0).hint_text("any words"));
                                });
                                let query = self.unit_filter[k].trim().to_string();
                                let pick_code = self.faction_pick[k].clone().unwrap_or_default();
                                egui::ScrollArea::vertical().id_salt(("setups", team)).max_height(260.0).min_scrolled_height(260.0).auto_shrink([false, false]).show(ui, |ui| {
                                    for id in allowed.iter().map(|s| s.as_str()).chain(default.as_deref()) {
                                        let Some(u) = cat.units.get(id) else { continue };
                                        if u.faction.clone().unwrap_or_else(|| "?".into()) != pick_code {
                                            continue;
                                        }
                                        if !query.is_empty() && !fuzzy_match(&query, &search_text(id, u)) {
                                            continue;
                                        }
                                        let on = self.units[k].as_deref() == Some(id);
                                        let is_default = default.as_deref() == Some(id);
                                        let mut frame = egui::Frame::new().corner_radius(4.0).inner_margin(6.0);
                                        frame = frame.fill(if on { style::FRIEND_DARK } else { style::PANEL_2 });
                                        let resp = frame
                                            .show(ui, |ui| {
                                                ui.set_min_width(ui.available_width());
                                                let title = u.name.clone().unwrap_or_else(|| id.to_string());
                                                let kind = u.kind.clone().unwrap_or_default();
                                                let mark = if is_default { "  (layer default)" } else { "" };
                                                ui.label(RichText::new(format!("{title}{mark}")).size(12.5).strong());
                                                ui.label(RichText::new(format!("{kind}  ·  {id}")).size(10.5).color(style::TEXT_DIM));
                                                let vs: Vec<String> = u.vehicles.iter().map(|v| format!("{}×{}", v.count, v.name)).collect();
                                                ui.label(RichText::new(vs.join(", ")).size(10.5));
                                            })
                                            .response
                                            .interact(egui::Sense::click());
                                        if resp.clicked() {
                                            self.units[k] = Some(id.to_string());
                                        }
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Which one am I? Vehicle at main:").size(11.0).color(style::TEXT_DIM));
                                    ui.add(egui::TextEdit::singleline(&mut self.vehicle_hint[k]).desired_width(120.0).hint_text("e.g. LAV"));
                                });
                                if let Some(u) = self.units[k].as_ref().and_then(|u| cat.units.get(u)) {
                                    // roster rows: count, picture, name, tickets, respawn and delay (minutes, from SquadCalc)
                                    if !u.vehicles.is_empty() {
                                        let rows: Vec<(u32, String, String, Option<f32>, f32, f32)> = u
                                            .vehicles
                                            .iter()
                                            .map(|v| (v.count, v.name.clone(), v.raw_type.clone(), v.tickets, v.respawn, v.delay))
                                            .collect();
                                        egui::Grid::new(("roster", team)).num_columns(6).striped(true).show(ui, |ui| {
                                            for (count, name, raw, tickets, respawn, delay) in &rows {
                                                ui.label(RichText::new(format!("{count}×")).size(11.0));
                                                match self.art_icon(&ctx, remote, "vehicle", name) {
                                                    Some(id) => {
                                                        ui.add(egui::Image::new(egui::load::SizedTexture::new(id, Vec2::new(48.0, 28.0))));
                                                    }
                                                    None => {
                                                        ui.allocate_exact_size(Vec2::new(48.0, 28.0), Sense::hover());
                                                    }
                                                }
                                                ui.label(RichText::new(name).size(11.0)).on_hover_text(raw.as_str());
                                                let t = tickets.map(|t| format!("{t:.0} tickets")).unwrap_or_else(|| "–".into());
                                                ui.label(RichText::new(t).size(10.5).color(style::TEXT_DIM));
                                                ui.label(RichText::new(if *respawn > 0.0 { format!("respawn {respawn:.0} min") } else { "–".into() }).size(10.5).color(style::TEXT_DIM));
                                                ui.label(RichText::new(if *delay > 0.0 { format!("in {delay:.0} min") } else { "at start".into() }).size(10.5).color(style::TEXT_DIM));
                                                ui.end_row();
                                            }
                                        });
                                    }
                                }
                            });
                    }
                });
                ui.add_space(12.0);
                let start = ui.add(egui::Button::new(RichText::new("  Start  ").size(20.0).strong()).fill(Color32::from_rgb(150, 105, 25)));
                if start.clicked() || enter {
                    out = Some(PickerOutcome::Start(Recent {
                        layer: l.raw_name.clone(),
                        layer_name: l.name.clone(),
                        variant: v.id.clone(),
                        map_name: self.map.as_ref().map(|m| m.map_name.clone()).unwrap_or_default(),
                        my_team: self.my_team,
                        units: self.units.clone(),
                    }));
                }
            }
        }
        if out.is_some() {
            *self = Picker::new();
        }
        out
    }
}

/// A dropdown with a type-to-search box above the list.
/// Lower-case the text and turn punctuation into spaces, so "USA-LO" and "usa lo" match alike.
fn norm(text: &str) -> String {
    text.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect()
}

/// Fuzzy match: every word of the query must appear somewhere in the item's text, in any order.
fn fuzzy_match(query: &str, text: &str) -> bool {
    let hay = norm(text);
    norm(query).split_whitespace().all(|w| hay.contains(w))
}

/// Text an item can be found by: id, faction, unit name and type, and every vehicle.
fn search_text(id: &str, u: &squadprob_core::data::Unit) -> String {
    let mut parts = vec![id.to_string(), u.faction.clone().unwrap_or_default(), u.faction_name.clone().unwrap_or_default(), u.name.clone().unwrap_or_default(), u.kind.clone().unwrap_or_default()];
    parts.extend(u.vehicles.iter().map(|v| v.name.clone()));
    parts.join(" ")
}

fn searchable_combo(ui: &mut egui::Ui, id: impl std::hash::Hash + std::fmt::Debug, current: &mut Option<String>, items: &[(String, String)], hay: &std::collections::HashMap<String, String>, filter: &mut String, cur_label: &str) {
    egui::ComboBox::from_id_salt(id).width(ui.available_width()).selected_text(cur_label).show_ui(ui, |ui| {
        // keep the popup at full height whatever the filter leaves (it collapsed when the list shrank, e.g. on backspace)
        ui.set_min_height(380.0);
        ui.set_min_width(ui.available_width().max(320.0));
        // the search box has focus as soon as the list opens, so typing filters straight away
        let search = ui.add(egui::TextEdit::singleline(filter).hint_text("Type to search").desired_width(f32::INFINITY));
        search.request_focus();
        let q = filter.trim().to_string();
        // a fixed-height list: without the minimum height the popup shrinks to the first rows (search collapse)
        egui::ScrollArea::vertical().max_height(340.0).min_scrolled_height(340.0).auto_shrink([false, false]).show(ui, |ui| {
            for (uid, lbl) in items.iter().filter(|(id, l)| q.is_empty() || fuzzy_match(&q, hay.get(id).map(String::as_str).unwrap_or(l))) {
                if ui.selectable_label(current.as_deref() == Some(uid.as_str()), lbl).clicked() {
                    *current = Some(uid.clone());
                    ui.close();
                }
            }
        });
    });
}

pub fn unit_label(units: &Units, id: &str) -> String {
    units.get(id).map(|u| u.label()).unwrap_or_else(|| id.to_string())
}

/// Rough extent of a layer's variant in metres, from mains, flags and the border.
fn variant_extent(l: &Layer) -> (f32, f32) {
    let mut w = 1.0f32;
    let mut h = 1.0f32;
    for (x, y) in &l.border {
        w = w.max(*x);
        h = h.max(*y);
    }
    for s in &l.slots {
        for p in &s.points {
            w = w.max(p.x * 1.05);
            h = h.max(p.y * 1.05);
        }
    }
    let m = w.max(h);
    (m, m)
}

/// Sort key that orders "v2" before "v10".
fn natural(s: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            if !num.is_empty() {
                out.push((std::mem::take(&mut text), num.parse().unwrap_or(0)));
                num.clear();
            }
            text.push(c);
        }
    }
    out.push((text, num.parse().unwrap_or(0)));
    out
}

#[cfg(test)]
mod layer_search_tests {
    use super::fuzzy_match;

    #[test]
    fn loose_words_find_a_layer() {
        let text = "Mutaha RAAS v2 Raas mutahamutahaminimap";
        assert!(fuzzy_match("mut raas", text));
        assert!(fuzzy_match("RAAS mutaha", text));
        assert!(!fuzzy_match("mut aas", "Mutaha Insurgency"));
        assert!(fuzzy_match("", text));
    }
}
