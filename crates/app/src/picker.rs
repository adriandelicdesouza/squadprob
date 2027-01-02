//! The match picker (spec §5): map -> layer -> teams -> Start, all with mouse or arrows/Enter/Esc,
//! plus one-click re-entry for the last five combinations.

use crate::assets::{load_layer, Catalog, Job, Thumbs};
use crate::net::Remote;
use crate::store::Recent;
use crate::style;
use egui::{Color32, Key, RichText, Sense, Vec2};
use parking_lot::RwLock;
use squadprob_core::data::{IndexEntry, IndexLayer, IndexVariant, Layer, Units};
use squadprob_core::factions;
use squadprob_core::session::Session;
use squadprob_core::stats::{self, StatEntry};
use squadprob_core::vehicles::{self as veh, GapWindow};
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
    /// Select-only mode (the Scenario Builder's setup): the picked map, layer, sides and units.
    Select { setup: Recent, map_id: String },
    /// Back to the Welcome screen.
    Welcome,
}

pub struct Picker {
    /// Scenario setup: the picker only chooses a setup and never starts a match.
    select_only: bool,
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
    /// The layer the Teams step was set up for (raw name), so picks reset when the layer changes.
    teams_for: Option<String>,
    /// Faction flag textures from the server (assets/flag/<code>), loaded off the UI thread.
    flag_tex: HashMap<String, egui::TextureHandle>,
    flag_fetch: std::sync::Arc<std::sync::Mutex<HashMap<String, Option<egui::ColorImage>>>>,
    flag_asked: std::collections::HashSet<String>,
    /// Linked game server (ip:query port), kept in step with Settings by the app.
    pub server_addr: String,
    server_job: Option<Job<crate::feeds::ServerInfo>>,
    server_msg: Option<String>,
    server_next: bool,
    /// Personal Stat Tracker entries, kept in step by the app, for the matchup strip (#463).
    pub stats: Vec<StatEntry>,
    /// The setup card each team's list is hovered over this frame (a candidate against the other side).
    hover_unit: [Option<String>; 2],
    /// Whether the kit counter-pick advisor details in the matchup strip are expanded.
    advisor_open: bool,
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
            select_only: false,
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
            teams_for: None,
            flag_tex: HashMap::new(),
            flag_fetch: Default::default(),
            flag_asked: Default::default(),
            server_addr: String::new(),
            server_job: None,
            server_msg: None,
            server_next: false,
            stats: Vec::new(),
            hover_unit: [None, None],
            advisor_open: false,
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
                    self.teams_for = None;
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
            Job::spawn("layer", ctx, move || load_layer(&r, &raw, false))
        });
        if let Some(Ok(l)) = job.take() {
            let l = Arc::new(l);
            self.layer_data.insert(raw.to_string(), l.clone());
            return Some(l);
        }
        None
    }

    /// Set up the Teams step for a layer. Factions are voted per team (#103), so a layer that offers
    /// a choice starts with nothing picked; a legacy layer with one setup per team keeps it.
    /// Units already in `self.units` (filled from the server) survive when the layer allows them.
    fn enter_teams(&mut self, cat: &Catalog, l: &Layer) {
        let prefilled = std::mem::replace(&mut self.units, [None, None]);
        self.faction_pick = [None, None];
        for k in 0..2 {
            let team = (k + 1) as u8;
            let kept = prefilled[k].as_ref().filter(|u| {
                cat.units.contains_key(u.as_str()) && (l.allowed_units(team).contains(u) || l.default_unit(team) == Some(u.as_str()))
            });
            if let Some(u) = kept {
                self.faction_pick[k] = cat.units.get(u.as_str()).and_then(|x| x.faction.clone());
                self.units[k] = Some(u.clone());
                continue;
            }
            let fs = factions::team_factions(l, &cat.units, team);
            if fs.len() == 1 {
                self.faction_pick[k] = Some(fs[0].clone());
                let only: Vec<&String> = l.allowed_units(team).iter().filter(|id| cat.units.contains_key(id.as_str())).collect();
                self.units[k] = if only.len() == 1 { Some(only[0].clone()) } else { l.default_unit(team).map(String::from) };
            }
        }
        self.teams_for = Some(l.raw_name.clone());
        self.step = Step::Teams;
    }

    /// One team's faction tiles, setup cards and the "which one am I?" hint, under the matchup header.
    fn team_setup(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, cat: &Catalog, remote: &Arc<RwLock<Remote>>, ld: &Layer, k: usize) {
        let team = (k + 1) as u8;
        let default = ld.default_unit(team).map(String::from);
        // only the units this layer allows for the team, plus the layer default
        let allowed = ld.allowed_units(team);
        let factions: Vec<(String, String)> = factions::team_factions(ld, &cat.units, team)
            .into_iter()
            .map(|code| {
                let name = allowed
                    .iter()
                    .filter_map(|id| cat.units.get(id))
                    .find(|u| u.faction.as_deref() == Some(code.as_str()))
                    .and_then(|u| u.faction_name.clone())
                    .unwrap_or_default();
                (code, name)
            })
            .collect();
        let other = self.faction_pick[1 - k].clone();
        egui::Frame::new().fill(style::PANEL_2).corner_radius(2.0).inner_margin(10.0).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let head = if factions.len() > 1 { format!("FACTION VOTE  ·  {} options", factions.len()) } else { "FACTION  ·  fixed by this layer".to_string() };
                ui.label(RichText::new(head).size(10.5).color(style::TEXT_DIM));
                if self.faction_pick[k].is_none() {
                    ui.label(RichText::new("pick the faction that won the vote").size(10.5).color(style::ACCENT));
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (code, name) in &factions {
                    let on = self.faction_pick[k].as_deref() == Some(code.as_str());
                    let clash = other.as_deref().and_then(|o| factions::clash_reason(code, o));
                    let flag = self.art_icon(ctx, remote, "flag", code);
                    let sense = if clash.is_some() { Sense::hover() } else { Sense::click() };
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(70.0, 52.0), sense);
                    let p = ui.painter();
                    p.rect_filled(r, 2.0, if on { style::ACCENT } else if resp.hovered() && clash.is_none() { Color32::from_rgb(52, 52, 54) } else { Color32::from_rgb(24, 24, 24) });
                    let fr = egui::Rect::from_center_size(r.center_top() + Vec2::new(0.0, 18.0), Vec2::new(42.0, 25.0));
                    match flag {
                        Some(id) => {
                            p.image(id, fr, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        }
                        None => {
                            p.rect_filled(fr, 1.0, Color32::from_rgb(40, 40, 42));
                        }
                    }
                    p.text(r.center_bottom() - Vec2::new(0.0, 8.0), egui::Align2::CENTER_CENTER, code, egui::FontId::proportional(11.0), style::TEXT);
                    if clash.is_some() {
                        // can't be voted against the other team's faction: dim it
                        p.rect_filled(r, 2.0, Color32::from_black_alpha(170));
                    }
                    let tip = format!("{name}  ·  {}{}", factions::alliance(code).label(), clash.map(|c| format!("\n{c}")).unwrap_or_default());
                    if resp.on_hover_text(tip).clicked() && !on {
                        self.faction_pick[k] = Some(code.clone());
                        // keep the setup only if it belongs to the new faction; pick it outright when there's one
                        let of_faction: Vec<&String> = allowed
                            .iter()
                            .filter(|id| cat.units.get(id.as_str()).and_then(|u| u.faction.as_deref()) == Some(code.as_str()))
                            .collect();
                        self.units[k] = if of_faction.len() == 1 { Some(of_faction[0].clone()) } else { None };
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("SETUP").size(10.5).color(style::TEXT_DIM));
                ui.add(egui::TextEdit::singleline(&mut self.unit_filter[k]).desired_width(120.0).hint_text("filter"));
                ui.add(egui::TextEdit::singleline(&mut self.vehicle_hint[k]).desired_width(120.0).hint_text("vehicle at main"))
                    .on_hover_text("Which one am I? Type a vehicle you see at main to keep only the setups that field it");
            });
            let query = self.unit_filter[k].trim().to_string();
            let hint = self.vehicle_hint[k].trim().to_lowercase();
            let pick_code = self.faction_pick[k].clone().unwrap_or_default();
            let mut ids: Vec<&str> = allowed.iter().map(|s| s.as_str()).collect();
            if let Some(d) = default.as_deref() {
                if !ids.contains(&d) {
                    ids.push(d);
                }
            }
            egui::ScrollArea::vertical().id_salt(("setups", team)).min_scrolled_height(440.0).max_height(440.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                for id in ids {
                    let Some(u) = cat.units.get(id) else { continue };
                    if u.faction.clone().unwrap_or_else(|| "?".into()) != pick_code {
                        continue;
                    }
                    if !query.is_empty() && !fuzzy_match(&query, &search_text(id, u)) {
                        continue;
                    }
                    if !hint.is_empty() && !u.vehicles.iter().any(|v| v.name.to_lowercase().contains(&hint)) {
                        continue;
                    }
                    let on = self.units[k].as_deref() == Some(id);
                    let is_default = default.as_deref() == Some(id);
                    let resp = egui::Frame::new()
                        .corner_radius(2.0)
                        .inner_margin(egui::Margin::symmetric(8, 5))
                        .fill(if on { style::ACCENT } else { Color32::from_rgb(24, 24, 24) })
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            let title = u.name.clone().unwrap_or_else(|| id.to_string());
                            let kind = u.kind.clone().unwrap_or_default();
                            let mark = if is_default { "  (layer default)" } else { "" };
                            ui.label(RichText::new(format!("{title}{mark}")).size(12.0).strong());
                            let n: u32 = u.vehicles.iter().map(|v| v.count).sum();
                            ui.label(RichText::new(format!("{kind}  ·  {n} vehicles  ·  {id}")).size(10.0).color(if on { style::TEXT } else { style::TEXT_DIM }));
                        })
                        .response
                        .interact(Sense::click());
                    if resp.hovered() {
                        self.hover_unit[k] = Some(id.to_string());
                    }
                    if resp.clicked() {
                        self.units[k] = Some(id.to_string());
                    }
                }
            });
        });
    }

    /// The Matchup Comparison strip (#463): shown when both sides are known, taking a hovered
    /// candidate in place of the chosen setup on its side.
    fn matchup_strip(&mut self, ui: &mut egui::Ui, cat: &Catalog, width: f32, map_name: &str, mode: &str) {
        let side = |k: usize| self.hover_unit[k].as_ref().or(self.units[k].as_ref()).and_then(|id| cat.units.get(id));
        let (Some(a), Some(b)) = (side(0), side(1)) else { return };
        let hovering = self.hover_unit.iter().any(|h| h.is_some());
        let (mine, theirs) = if self.my_team <= 1 { (a, b) } else { (b, a) };
        let d = veh::capability_delta(&veh::capability(&mine.vehicles), &veh::capability(&theirs.vehicles));
        let gap = veh::spawn_gap(&mine.vehicles, &theirs.vehicles);
        let record = match (mine.faction.as_deref(), theirs.faction.as_deref()) {
            (Some(f), Some(e)) => matchup_record(&self.stats, f, e, Some(mode)),
            _ => None,
        };
        let advice = stats::advise_kits(
            &self.stats,
            map_name,
            theirs.faction.as_deref().unwrap_or(""),
            Some(&gap),
        );
        egui::Frame::new().fill(style::PANEL_2).corner_radius(2.0).inner_margin(10.0).show(ui, |ui| {
            ui.set_width(width - 20.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(if hovering { "MATCHUP  ·  previewing" } else { "MATCHUP" }).size(10.5).color(style::TEXT_DIM));
                let badge = |ui: &mut egui::Ui, name: &str, n: i32| {
                    let col = if n > 0 { style::FRIEND_TEXT } else if n < 0 { style::ENEMY_TEXT } else { style::TEXT_DIM };
                    ui.label(RichText::new(format!("{name} {n:+}")).size(11.0).color(col));
                };
                badge(ui, "MBT", d.mbt);
                badge(ui, "IFV/MGS", d.ifv_mgs);
                badge(ui, "APC", d.apc);
                badge(ui, "Heli", d.heli);
                badge(ui, "Logi", d.logi);
                badge(ui, "Tickets", d.tickets.round() as i32);
            });
            ui.add_space(4.0);
            let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
            let x_of = |m: f32| r.left() + r.width() * m / veh::GAP_MINUTES as f32;
            ui.painter().rect_filled(r, 2.0, Color32::from_rgb(24, 24, 24));
            for GapWindow { leader, from, to } in &gap.windows {
                let col = if *leader == 0 { style::FRIEND } else { style::ENEMY_DARK };
                ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(x_of(*from), r.top()), egui::pos2(x_of(*to), r.bottom())), 2.0, col);
            }
            let tip = if gap.windows.is_empty() {
                "No armor spawn gap in the first 20 min".to_string()
            } else {
                gap.windows
                    .iter()
                    .map(|w| {
                        let team_no = if self.my_team <= 1 { w.leader + 1 } else { 2 - w.leader };
                        let side_who = if w.leader == 0 { "Your side" } else { "Enemy" };
                        format!("{side_who} (Team {team_no}) has heavy armor alone from {:.0} to {:.0} min", w.from, w.to)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            resp.on_hover_text(format!("Armor spawn gap, 0-20 min (MBT/IFV/MGS)\n{tip}"));
            let line = match &record {
                Some(b) => format!(
                    "Your record, {} vs {}: {} match{}, {} win rate, {} avg ticket diff",
                    mine.faction.as_deref().unwrap_or("?"),
                    theirs.faction.as_deref().unwrap_or("?"),
                    b.matches,
                    if b.matches == 1 { "" } else { "es" },
                    b.win_rate.map_or("no".to_string(), |w| format!("{:.0}%", w * 100.0)),
                    b.avg_ticket_diff.map_or("no".to_string(), |t| format!("{t:+.0}")),
                ),
                None => "No logged matches for this faction matchup".to_string(),
            };
            ui.label(RichText::new(line).size(10.5).color(style::TEXT_DIM));
            if let Some(advice) = advice {
                ui.add_space(2.0);
                let cue_col = if advice.early_enemy_armor.is_some() { style::ACTIVE } else { style::FRIEND_TEXT };
                let has_details = !advice.kits.is_empty();
                ui.horizontal_wrapped(|ui| {
                    if has_details {
                        let arrow = if self.advisor_open { "-" } else { "+" };
                        if ui
                            .add(egui::Button::new(RichText::new(format!("{arrow} Kit cue")).size(10.5).color(cue_col)).frame(false))
                            .on_hover_text("Click to toggle personal kit stats for this matchup")
                            .clicked()
                        {
                            self.advisor_open = !self.advisor_open;
                        }
                    } else {
                        ui.label(RichText::new("Kit cue").size(10.5).color(cue_col));
                    }
                    ui.label(RichText::new(advice.summary_line()).size(10.5).color(style::TEXT));
                });
                if self.advisor_open && has_details {
                    let plural = if advice.scope_matches == 1 { "" } else { "es" };
                    let scope_note = match advice.scope {
                        Some(stats::AdvisorScope::MapAndEnemy) => format!(
                            "Based on {} logged match{} on {} vs {}",
                            advice.scope_matches, plural, advice.map_label, advice.enemy_label
                        ),
                        Some(stats::AdvisorScope::EnemyOnly) => format!(
                            "Small map sample; showing {} match{} vs {} across all maps",
                            advice.scope_matches, plural, advice.enemy_label
                        ),
                        Some(stats::AdvisorScope::MapOnly) => format!(
                            "Small matchup sample; showing {} match{} on {} across all factions",
                            advice.scope_matches, plural, advice.map_label
                        ),
                        None => String::new(),
                    };
                    if !scope_note.is_empty() {
                        ui.label(RichText::new(scope_note).size(10.0).color(style::TEXT_DIM));
                    }
                    for k in advice.kits.iter().take(5) {
                        let wr = k.win_rate.map_or("no W/L".to_string(), |w| format!("{:.0}% W", w * 100.0));
                        let tag = if k.anti_armor_fit { " · anti-armor fit" } else { "" };
                        let row = format!(
                            "  {} · {} match{} · {} · {:.2} K/D · {:+.0} ticket impact{}",
                            k.kit.label(),
                            k.matches,
                            if k.matches == 1 { "" } else { "es" },
                            wr,
                            k.avg_kd,
                            k.avg_ticket_impact,
                            tag,
                        );
                        let col = if k.anti_armor_fit { style::ACTIVE } else { style::TEXT_DIM };
                        ui.label(RichText::new(row).size(10.0).color(col));
                    }
                }
            }
        });
    }

    /// The same picker, used to choose a scenario's setup (map, layer, sides and units).
    pub fn for_setup() -> Picker {
        Picker { select_only: true, ..Picker::new() }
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
            ui.label(RichText::new(if self.select_only { "Scenario setup" } else { "Pick a match" }).size(14.0).color(style::TEXT_DIM));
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
            if !self.select_only {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("‹ Welcome").on_hover_text("Back to the mode choice").clicked() {
                        out = Some(PickerOutcome::Welcome);
                    }
                });
            }
        });
        ui.separator();

        if self.step == Step::Map && !self.select_only && (!recents.is_empty() || !resumable.is_empty()) {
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
                                // factions are voted per team (#103): only legacy one-setup layers have a fixed matchup
                                let teams = if factions::is_vote(&ld, &cat.units) {
                                    format!("Faction vote  ·  {} possible matchups", factions::matchups(&ld, &cat.units).len())
                                } else {
                                    let fs = [factions::team_factions(&ld, &cat.units, 1), factions::team_factions(&ld, &cat.units, 2)];
                                    let t = |i: usize, ti: &squadprob_core::data::TeamInfo| fs[i].first().cloned().or(ti.short.clone()).or(ti.faction.clone()).unwrap_or_default();
                                    format!("{} vs {}", t(0, &ld.team1), t(1, &ld.team2))
                                };
                                painter.text(
                                    rect.min + Vec2::new(92.0, 50.0),
                                    egui::Align2::LEFT_TOP,
                                    format!("{teams}  ·  {} flags", ld.slots.iter().filter(|s| s.team.is_none()).count()),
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
                    self.units = [None, None];
                    if let Some(ld) = self.layer(&ctx, remote, &raw) {
                        self.enter_teams(cat, &ld);
                    } else {
                        // set up once the layer has loaded
                        self.teams_for = None;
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
                if self.teams_for.as_deref() != Some(ld.raw_name.as_str()) {
                    self.enter_teams(cat, &ld);
                }
                let missing: Vec<u8> = (0..2).filter(|&k| self.units[k].is_none()).map(|k| k as u8 + 1).collect();
                // The matchup screen, laid out like SquadCalc's factions view (github.com/sh4rkman/SquadCalc):
                // a TEAM 1 VS TEAM 2 header with flags and a pill under each side, then each team's
                // vehicle roster as mirrored rows (stats outside, name, count and icon towards the middle).
                let mut start_clicked = false;
                egui::ScrollArea::vertical().id_salt("teams-scroll").auto_shrink(false).show(ui, |ui| ui.vertical_centered(|ui| {
                    ui.add_space(6.0);
                    let width = ui.available_width().min(1180.0);
                    let (band, _) = ui.allocate_exact_size(Vec2::new(width, 150.0), Sense::hover());
                    team_band(ui.painter(), band);
                    let halves = [
                        egui::Rect::from_min_max(band.min, egui::pos2(band.center().x - 70.0, band.max.y)),
                        egui::Rect::from_min_max(egui::pos2(band.center().x + 70.0, band.min.y), band.max),
                    ];
                    for k in 0..2 {
                        let team = (k + 1) as u8;
                        let mine = self.my_team == team;
                        let unit = self.units[k].as_ref().and_then(|u| cat.units.get(u)).cloned();
                        let code = self.faction_pick[k].clone().or_else(|| unit.as_ref().and_then(|u| u.faction.clone()));
                        let flag = code.as_deref().and_then(|c| self.art_icon(&ctx, remote, "flag", c));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(halves[k].shrink(10.0)).layout(egui::Layout::top_down(egui::Align::Center)), |ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                            ui.label(RichText::new(format!("TEAM {team}")).font(style::logo_font(30.0)).color(style::TEXT));
                            ui.horizontal(|ui| {
                                // centre the flag and the unit-type box under the title
                                let w = 56.0 + 6.0 + 34.0;
                                ui.add_space(((ui.available_width() - w) * 0.5).max(0.0));
                                match flag {
                                    Some(id) => {
                                        ui.add(egui::Image::new(egui::load::SizedTexture::new(id, Vec2::new(56.0, 34.0))));
                                    }
                                    None => {
                                        let (r, _) = ui.allocate_exact_size(Vec2::new(56.0, 34.0), Sense::hover());
                                        ui.painter().rect_filled(r, 2.0, style::PANEL_2);
                                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, code.clone().unwrap_or_else(|| "?".into()), egui::FontId::proportional(13.0), style::TEXT);
                                    }
                                }
                                let kind = unit.as_ref().and_then(|u| u.kind.clone()).unwrap_or_default();
                                let (r, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                                ui.painter().rect_filled(r, 2.0, Color32::from_rgba_premultiplied(10, 10, 10, 220));
                                ui.painter().rect_stroke(r, 2.0, egui::Stroke::new(1.0, Color32::from_white_alpha(40)), egui::StrokeKind::Inside);
                                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, unit_type_abbrev(&kind), egui::FontId::proportional(11.0), style::TEXT);
                                if !kind.is_empty() {
                                    resp.on_hover_text(kind);
                                }
                            });
                            // the white pill under each side, where SquadCalc has "Pin to map"
                            let (txt, fill, fg) = if mine { ("YOUR TEAM", style::ACCENT, style::TEXT) } else { ("I'm on this team", Color32::WHITE, Color32::from_rgb(17, 17, 17)) };
                            let pill = egui::Button::new(RichText::new(txt).size(11.0).color(fg)).fill(fill).corner_radius(2.0).min_size(Vec2::new(150.0, 20.0));
                            if ui.add(pill).clicked() {
                                self.my_team = team;
                            }
                            let name = unit.as_ref().map(|u| u.name.clone().unwrap_or_else(|| u.id.clone())).unwrap_or_else(|| if code.is_some() { "pick a setup".into() } else { "faction vote".into() });
                            let tickets = ld.team(team).tickets.map(|t| format!("  ·  {t:.0} tickets")).unwrap_or_default();
                            ui.label(RichText::new(format!("{name}{tickets}")).size(11.0).color(style::TEXT_DIM));
                        });
                    }
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_center_size(band.center(), Vec2::new(130.0, band.height() - 16.0)))
                            .layout(egui::Layout::top_down(egui::Align::Center)),
                        |ui| {
                            ui.add_space(30.0);
                            ui.label(RichText::new("VS").font(style::logo_font(46.0)).color(style::TEXT));
                            let (label, go) = if self.select_only { ("USE SETUP", "Use this setup (Enter)") } else { ("START", "Start the match (Enter)") };
                            let b =egui::Button::new(RichText::new(label).font(style::logo_font(16.0)).color(style::TEXT)).fill(style::ACCENT).corner_radius(2.0).min_size(Vec2::new(96.0, 26.0));
                            let tip = if missing.is_empty() {
                                go.to_string()
                            } else {
                                format!("Pick the voted faction and setup for team {} first", missing.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(" and "))
                            };
                            if ui.add_enabled(missing.is_empty(), b).on_hover_text(tip.clone()).on_disabled_hover_text(tip).clicked() {
                                start_clicked = true;
                            }
                        },
                    );
                    ui.add_space(8.0);
                    self.hover_unit = [None, None];
                    // per team: faction tiles, setup cards and the "which one am I?" hint
                                        ui.allocate_ui(Vec2::new(width, 0.0), |ui| {
                        ui.columns(2, |cols| {
                            for (k, ui) in cols.iter_mut().enumerate() {
                                self.team_setup(ui, &ctx, cat, remote, &ld, k);
                            }
                        });
                    });
                    ui.add_space(8.0);
                    let map_label = self.map.as_ref().map(|m| m.map_name.clone()).unwrap_or_else(|| ld.name.clone());
                    self.matchup_strip(ui, cat, width, &map_label, &ld.gamemode);
                    ui.add_space(8.0);
                    // the rosters, mirrored like SquadCalc's
                                        ui.allocate_ui(Vec2::new(width, 0.0), |ui| {
                        ui.columns(2, |cols| {
                            for (k, ui) in cols.iter_mut().enumerate() {
                                let Some(u) = self.units[k].as_ref().and_then(|u| cat.units.get(u)).cloned() else { continue };
                                if u.vehicles.is_empty() {
                                    ui.label(RichText::new("No vehicles in this setup").size(11.0).color(style::TEXT_DIM));
                                }
                                for v in &u.vehicles {
                                    let icon = self.art_icon(&ctx, remote, "vehicle", &v.name);
                                    roster_row(ui, v, icon, k == 1);
                                }
                            }
                        });
                    });
                }));
                if start_clicked || (enter && missing.is_empty()) {
                    let setup = Recent {
                        layer: l.raw_name.clone(),
                        layer_name: l.name.clone(),
                        variant: v.id.clone(),
                        map_name: self.map.as_ref().map(|m| m.map_name.clone()).unwrap_or_default(),
                        my_team: self.my_team,
                        units: self.units.clone(),
                    };
                    out = Some(if self.select_only {
                        PickerOutcome::Select { setup, map_id: self.map.as_ref().map(|m| m.map_id.clone()).unwrap_or_default() }
                    } else {
                        PickerOutcome::Start(setup)
                    });
                }
            }
        }
        if out.is_some() {
            let select_only = self.select_only;
            *self = Picker { select_only, ..Picker::new() };
        }
        out
    }
}

/// The matchup header's backdrop: near-black with a faint team tint at each end (SquadCalc paints
/// soldier art there; that art is OWI's and is not used).
fn team_band(p: &egui::Painter, r: egui::Rect) {
    let mut mesh = egui::Mesh::default();
    let dark = Color32::from_rgb(20, 20, 20);
    let blue = Color32::from_rgb(22, 40, 64);
    let red = Color32::from_rgb(62, 20, 20);
    let xs = [(r.left(), blue), (r.left() + r.width() * 0.35, dark), (r.right() - r.width() * 0.35, dark), (r.right(), red)];
    for (x, c) in xs {
        mesh.colored_vertex(egui::pos2(x, r.top()), c);
        mesh.colored_vertex(egui::pos2(x, r.bottom()), c);
    }
    for i in 0..3u32 {
        let b = i * 2;
        mesh.add_triangle(b, b + 1, b + 2);
        mesh.add_triangle(b + 1, b + 3, b + 2);
    }
    p.add(egui::Shape::mesh(mesh));
    p.line_segment([r.left_bottom(), r.right_bottom()], egui::Stroke::new(2.0, style::ACCENT));
}

/// Two or three letters for a unit type, for the box beside the flag.
fn unit_type_abbrev(kind: &str) -> String {
    let k = kind.to_lowercase();
    let known = [
        ("combined", "CA"),
        ("armored", "ARM"),
        ("armoured", "ARM"),
        ("mechanized", "MEC"),
        ("motorized", "MOT"),
        ("air assault", "AIR"),
        ("light infantry", "INF"),
        ("support", "SUP"),
        ("amphibious", "AMP"),
    ];
    for (w, a) in known {
        if k.contains(w) {
            return a.to_string();
        }
    }
    kind.split_whitespace().filter_map(|w| w.chars().next()).take(3).collect::<String>().to_uppercase()
}

/// One vehicle row of the roster, as SquadCalc draws it: tickets, respawn and delay on the outer
/// side, then the name, the count box and the icon box towards the middle. `mirror` is Team 2's side.
fn roster_row(ui: &mut egui::Ui, v: &squadprob_core::data::Vehicle, icon: Option<egui::TextureId>, mirror: bool) {
    use egui::{Align2, FontId, Rect, Stroke, StrokeKind};
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 1.0, if resp.hovered() { Color32::from_rgb(40, 40, 42) } else { Color32::from_rgb(30, 30, 30) });
    p.rect_stroke(r, 1.0, Stroke::new(1.0, Color32::from_rgb(52, 52, 52)), StrokeKind::Inside);
    let inner = r.shrink2(Vec2::new(8.0, 4.0));
    // stats, on the outer edge
    let mut lines: Vec<(String, Color32)> = vec![
        (v.tickets.map(|t| format!("Value : {t:.0} Ticket{}", if t == 1.0 { "" } else { "s" })).unwrap_or_else(|| "Value : –".into()), style::TEXT_DIM),
        (if v.respawn > 0.0 { format!("Respawn: {:.0} min", v.respawn) } else { "No respawn".into() }, style::TEXT_DIM),
    ];
    if v.delay > 0.0 {
        lines.push((format!("Delayed : {:.0} min", v.delay), style::ENEMY));
    }
    let (sx, sa) = if mirror { (inner.right(), Align2::RIGHT_CENTER) } else { (inner.left(), Align2::LEFT_CENTER) };
    let top = r.center().y - (lines.len() as f32 - 1.0) * 5.5;
    for (i, (t, c)) in lines.iter().enumerate() {
        p.text(egui::pos2(sx, top + i as f32 * 11.0), sa, t, FontId::proportional(9.5), *c);
    }
    // icon box, count box and name, towards the middle
    let bs = 28.0;
    let (icon_r, count_r, name_x, name_a) = if mirror {
        let icon_r = Rect::from_min_size(egui::pos2(inner.left(), r.center().y - bs / 2.0), Vec2::splat(bs));
        let count_r = Rect::from_min_size(egui::pos2(icon_r.right() + 6.0, icon_r.top()), Vec2::splat(bs));
        (icon_r, count_r, count_r.right() + 10.0, Align2::LEFT_CENTER)
    } else {
        let icon_r = Rect::from_min_size(egui::pos2(inner.right() - bs, r.center().y - bs / 2.0), Vec2::splat(bs));
        let count_r = Rect::from_min_size(egui::pos2(icon_r.left() - 6.0 - bs, icon_r.top()), Vec2::splat(bs));
        (icon_r, count_r, count_r.left() - 10.0, Align2::RIGHT_CENTER)
    };
    for b in [icon_r, count_r] {
        p.rect_filled(b, 2.0, Color32::from_rgb(20, 20, 20));
    }
    match icon {
        Some(id) => {
            p.image(id, icon_r.shrink(2.0), Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            let words: Vec<&str> = v.veh_type.split_whitespace().collect();
            let a = if words.len() == 1 { words[0].chars().take(4).collect::<String>() } else { words.iter().filter_map(|w| w.chars().next()).take(3).collect() }.to_uppercase();
            p.text(icon_r.center(), Align2::CENTER_CENTER, a, FontId::proportional(8.5), style::TEXT_DIM);
        }
    }
    p.text(count_r.center(), Align2::CENTER_CENTER, format!("×{}", v.count), FontId::proportional(12.0), style::TEXT);
    p.text(egui::pos2(name_x, r.center().y), name_a, &v.name, FontId::proportional(12.0), style::TEXT);
    let tip = if v.veh_type.is_empty() { v.raw_type.clone() } else { format!("{} · {}", v.veh_type, v.raw_type) };
    resp.on_hover_text(tip);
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

/// Your results over the logged matches where you played `mine` against `theirs` (faction codes,
/// any case). With a game `mode`, the matches in that mode are used when there are any, else all
/// matches of the faction pair. `None` when there are none.
pub fn matchup_record(entries: &[StatEntry], mine: &str, theirs: &str, mode: Option<&str>) -> Option<stats::Breakdown> {
    let pair: Vec<&StatEntry> = entries
        .iter()
        .filter(|e| stats::friendly_side(e).eq_ignore_ascii_case(mine) && stats::enemy_side(e).eq_ignore_ascii_case(theirs))
        .collect();
    let mode = mode.map(str::trim).filter(|m| !m.is_empty());
    let in_mode: Vec<&StatEntry> = match mode {
        Some(m) => pair.iter().copied().filter(|e| stats::game_mode_name(e).eq_ignore_ascii_case(m)).collect(),
        None => Vec::new(),
    };
    let chosen = if in_mode.is_empty() { pair } else { in_mode };
    let hits: Vec<StatEntry> = chosen.into_iter().cloned().collect();
    stats::breakdown_by_matchup(&hits).into_iter().next()
}

/// Kit counter-pick cue for the pre-match matchup strip (#534), combining Stat Tracker
/// history for `map_name` vs `theirs` with the armor spawn-gap timeline against `mine`.
/// Returns `None` when no Stat Tracker matches are logged or no meaningful cue exists.
pub fn matchup_kit_cue(
    entries: &[StatEntry],
    map_name: &str,
    mine: &squadprob_core::data::Unit,
    theirs: &squadprob_core::data::Unit,
) -> Option<stats::KitAdvice> {
    let gap = veh::spawn_gap(&mine.vehicles, &theirs.vehicles);
    let enemy = theirs.faction.as_deref().unwrap_or("");
    stats::advise_kits(entries, map_name, enemy, Some(&gap))
}

impl Picker {
    /// Whether the Stat Tracker entries are needed this frame (only the Teams step shows them).
    pub fn wants_stats(&self) -> bool {
        self.step == Step::Teams
    }
}

#[cfg(test)]
mod matchup_tests {
    use super::*;

    fn game(f: &str, e: &str, win: bool, diff: i32) -> StatEntry {
        StatEntry { friendly_faction: f.into(), enemy_faction: e.into(), win: Some(win), ticket_diff: Some(diff), ..Default::default() }
    }

    #[test]
    fn record_covers_only_this_faction_matchup() {
        let log = [game("USA", "RGF", true, 100), game("usa", "rgf", false, -50), game("USA", "RGF", true, 30), game("RGF", "USA", false, -80), game("USA", "CAF", true, 10)];
        let b = matchup_record(&log, "USA", "RGF", None).unwrap();
        assert_eq!((b.matches, b.wins, b.losses), (3, 2, 1));
        assert!((b.win_rate.unwrap() - 2.0 / 3.0).abs() < 1e-6);
        assert!((b.avg_ticket_diff.unwrap() - 80.0 / 3.0).abs() < 1e-4);
        assert!(matchup_record(&log, "CAF", "RGF", None).is_none());
    }

    fn unit_with_vehicles(id: &str, faction: &str, vehicles: Vec<serde_json::Value>) -> squadprob_core::data::Unit {
        serde_json::from_value(serde_json::json!({"id": id, "faction": faction, "vehicles": vehicles})).unwrap()
    }

    fn veh(class: &str, delay: f32) -> serde_json::Value {
        serde_json::json!({"type": class, "rawType": format!("BP_{class}"), "vehType": class, "count": 1, "delay": delay})
    }

    #[test]
    fn kit_cue_hides_when_no_stats_logged_even_with_armor_gap() {
        let mine = unit_with_vehicles("USA_INF", "USA", vec![veh("APC", 0.0)]);
        let theirs = unit_with_vehicles("RGF_ARM", "RGF", vec![veh("MBT", 0.0)]);
        assert!(matchup_kit_cue(&[], "Gorodok", &mine, &theirs).is_none());
    }

    #[test]
    fn kit_cue_ranks_kits_and_flags_early_enemy_armor() {
        let log = [
            StatEntry { layer: "Gorodok_RAAS_v1".into(), enemy_faction: "RGF".into(), kit: stats::KitRole::HeavyAntiTank, kills: 6, deaths: 2, mbt: 1, win: Some(true), ..Default::default() },
            StatEntry { layer: "Gorodok_RAAS_v1".into(), enemy_faction: "RGF".into(), kit: stats::KitRole::HeavyAntiTank, kills: 5, deaths: 3, ifv: 1, win: Some(true), ..Default::default() },
            StatEntry { layer: "Gorodok_AAS_v1".into(), enemy_faction: "RGF".into(), kit: stats::KitRole::SquadLeader, kills: 4, deaths: 3, win: Some(false), ..Default::default() },
        ];
        // Enemy gets MBT at 0 min while our first IFV spawns at 8 min.
        let mine = unit_with_vehicles("USA_MEC", "USA", vec![veh("IFV", 8.0)]);
        let theirs = unit_with_vehicles("RGF_ARM", "RGF", vec![veh("MBT", 0.0)]);
        let advice = matchup_kit_cue(&log, "Gorodok", &mine, &theirs).unwrap();
        assert_eq!(advice.kits[0].kit, stats::KitRole::HeavyAntiTank);
        assert!(advice.kits[0].anti_armor_fit);
        assert_eq!(advice.early_enemy_armor, Some((0.0, 8.0)));
        assert!(advice.summary_line().contains("HAT 100% W"));
        assert!(advice.summary_line().contains("Early enemy armor (0-8 min): HAT or Combat Engineer"));

        // When our unit fields heavy armor at the same minute or earlier, no armor warning is flagged.
        let mine_fast = unit_with_vehicles("USA_ARM", "USA", vec![veh("MBT", 0.0)]);
        let balanced = matchup_kit_cue(&log, "Gorodok", &mine_fast, &theirs).unwrap();
        assert_eq!(balanced.early_enemy_armor, None);
        assert!(!balanced.kits[0].anti_armor_fit);
        assert!(!balanced.summary_line().contains("Early enemy armor"));
    }
}

#[cfg(test)]
mod prefill_tests {
    use super::*;

    fn unit(id: &str, f: &str) -> (String, squadprob_core::data::Unit) {
        let u = serde_json::from_value(serde_json::json!({"id": id, "faction": f})).unwrap();
        (id.to_string(), u)
    }

    #[test]
    fn prefilled_units_survive_layer_load() {
        let units: Units = [unit("USA_A", "USA"), unit("USA_B", "USA"), unit("RGF_A", "RGF"), unit("CAF_A", "CAF")].into_iter().collect();
        let cat = Catalog { maps: Vec::new(), units: Arc::new(units) };
        let layer: Layer = serde_json::from_value(serde_json::json!({
            "rawName": "L", "name": "L", "gamemode": "RAAS", "variant": "v", "slots": [],
            "units": {"1": ["USA_A", "USA_B"], "2": ["RGF_A"]},
            "defaultUnits": {"1": "USA_A", "2": "RGF_A"}
        }))
        .unwrap();
        let mut p = Picker::new();
        // team 1: allowed, non-default; team 2: known unit the layer doesn't allow
        p.units = [Some("USA_B".into()), Some("CAF_A".into())];
        p.enter_teams(&cat, &layer);
        assert_eq!(p.units[0].as_deref(), Some("USA_B"));
        assert_eq!(p.faction_pick[0].as_deref(), Some("USA"));
        assert_eq!(p.units[1].as_deref(), Some("RGF_A"));
        assert_eq!(p.teams_for.as_deref(), Some("L"));
        // a unit from another layer's catalogue entry is dropped
        p.units = [Some("RGF_A".into()), None];
        p.enter_teams(&cat, &layer);
        assert_eq!(p.units[0].as_deref(), Some("USA_A"));
        // clean start
        p.units = [None, None];
        p.enter_teams(&cat, &layer);
        assert_eq!(p.units[1].as_deref(), Some("RGF_A"));
    }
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
