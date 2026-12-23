//! Scenario builder UI (#169): build, save, reload, duplicate, and run scenarios in Plan mode
//! outside a live match. The setup is on the left, the map it is laid out on (#246) on the right.

use crate::assets::{Catalog, Thumbs};
use crate::net::Remote;
use crate::picker::{Picker, PickerOutcome};
use crate::scenario_map::{zone_keys, ScenarioMap};
use crate::scenario_sync::{Scenarios, Status};
use crate::store::{self, Settings};
use crate::style;
use egui::RichText;
use parking_lot::RwLock;
use squadprob_core::plan::PlanKind;
use squadprob_core::scenario::{ContactRule, Scenario, ScenarioItem, SpawnKind};
use squadprob_core::session::fmt_clock;
use std::sync::Arc;

/// Width of the setup column beside the map.
const SIDE_W: f32 = 430.0;

pub enum ScenarioOutcome {
    Back,
    Run(Scenario),
    Toast(String),
}

pub struct ScenarioBuilder {
    scenarios: Vec<Scenario>,
    selected_idx: Option<usize>,
    editing: Scenario,
    map: ScenarioMap,
    /// `Status::rev` the list was read at.
    rev: u64,
    /// The visual map / layer / side / unit picker, open while the setup is being chosen.
    picker: Option<Picker>,
}

impl ScenarioBuilder {
    /// Opens with the scenarios on this PC; the homeserver's join them when they arrive.
    pub fn new(store: &Scenarios) -> Self {
        let rev = store.status().rev;
        store.refresh();
        let scenarios = store.list();
        let editing = scenarios
            .first()
            .cloned()
            .unwrap_or_else(|| Scenario::new(store::new_scenario_id(), "New Scenario", store::wall_ms()));
        let selected_idx = if scenarios.is_empty() { None } else { Some(0) };
        ScenarioBuilder {
            scenarios,
            selected_idx,
            editing,
            map: ScenarioMap::default(),
            rev,
            picker: None,
        }
    }

    /// Read the list again. The open scenario is updated too, unless it has unsaved changes.
    fn reload(&mut self, store: &Scenarios) {
        let untouched = self.scenarios.iter().any(|s| *s == self.editing);
        self.scenarios = store.list();
        self.selected_idx = self.scenarios.iter().position(|s| s.id == self.editing.id);
        if let Some(i) = self.selected_idx.filter(|_| untouched) {
            if self.editing != self.scenarios[i] {
                self.open(self.scenarios[i].clone());
            }
        }
    }

    /// Put a scenario in the editor.
    fn open(&mut self, sc: Scenario) {
        self.editing = sc;
        self.map.reset();
    }

    /// Human-readable setup line: "Map · Layer · T1 unit vs T2 unit · you: team 1".
    fn setup_summary(&self, cat: &Catalog) -> String {
        let map = cat.maps.iter().find(|m| m.map_id == self.editing.map_id).map(|m| m.map_name.clone());
        let layer = cat
            .maps
            .iter()
            .flat_map(|m| m.variants.iter())
            .flat_map(|v| v.layers.iter())
            .find(|l| l.raw_name == self.editing.layer)
            .map(|l| l.name.clone());
        let unit = |id: &Option<String>| match id {
            None => "none".to_string(),
            Some(id) => cat.units.get(id).and_then(|u| u.name.clone()).unwrap_or_else(|| id.clone()),
        };
        if self.editing.layer.is_empty() {
            return "No setup yet: pick a map, layer, sides and units.".into();
        }
        format!(
            "{} · {}  ·  T1: {}  vs  T2: {}  ·  you are team {}",
            map.unwrap_or_else(|| self.editing.map_id.clone()),
            layer.unwrap_or_else(|| self.editing.layer.clone()),
            unit(&self.editing.team1_unit),
            unit(&self.editing.team2_unit),
            self.editing.my_team
        )
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        cat: &Catalog,
        thumbs: &mut Thumbs,
        remote: &Arc<RwLock<Remote>>,
        store: &Scenarios,
        settings: &Settings,
    ) -> Option<ScenarioOutcome> {
        let mut out = None;
        let status = store.status();
        if status.rev != self.rev {
            self.rev = status.rev;
            self.reload(store);
        }

        // The setup picker takes over the whole panel until a setup is chosen or cancelled.
        if let Some(picker) = &mut self.picker {
            let mut cancel = false;
            ui.horizontal(|ui| {
                if ui.button("‹ Cancel").clicked() {
                    cancel = true;
                }
                ui.heading("Scenario setup");
                ui.label(RichText::new("Pick the map and layer, your side, and each team's faction and unit").color(style::TEXT_DIM));
            });
            ui.separator();
            let picked = picker.ui(ui, cat, thumbs, remote, &[], &[]);
            if let Some(PickerOutcome::Select { setup, map_id }) = picked {
                self.editing.set_setup(&map_id, &setup.variant, &setup.layer, setup.my_team, setup.units);
                self.picker = None;
            } else if cancel {
                self.picker = None;
            }
            return None;
        }

        ui.horizontal(|ui| {
            if ui.button("‹ Welcome").clicked() {
                out = Some(ScenarioOutcome::Back);
            }
            ui.separator();
            ui.heading("Scenario Builder");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_run = !self.editing.layer.is_empty();
                if ui
                    .add_enabled(can_run, egui::Button::new(RichText::new("▶ Run in Plan mode").strong()))
                    .on_hover_text("Open this scenario in Plan mode")
                    .clicked()
                {
                    out = Some(ScenarioOutcome::Run(self.editing.clone()));
                }
                if ui.button("Duplicate").clicked() {
                    let dup = self.editing.duplicate(store::new_scenario_id(), store::wall_ms());
                    match store.save(&dup) {
                        Ok(()) => {
                            self.editing = dup;
                            self.reload(store);
                            out = Some(ScenarioOutcome::Toast("Scenario duplicated".into()));
                        }
                        Err(e) => out = Some(ScenarioOutcome::Toast(format!("Duplicate failed: {e}"))),
                    }
                }
                if ui.button("Save").clicked() {
                    if self.editing.id.is_empty() {
                        self.editing.id = store::new_scenario_id();
                    }
                    let now = store::wall_ms();
                    if self.editing.created == 0 {
                        self.editing.created = now;
                    }
                    self.editing.updated = now;
                    self.editing.revision += 1;
                    match store.save(&self.editing) {
                        Ok(()) => {
                            self.reload(store);
                            out = Some(ScenarioOutcome::Toast("Scenario saved".into()));
                        }
                        Err(e) => out = Some(ScenarioOutcome::Toast(format!("Save failed: {e}"))),
                    }
                }
                if ui.button("+ New").clicked() {
                    self.selected_idx = None;
                    self.open(Scenario::new(store::new_scenario_id(), "New Scenario", store::wall_ms()));
                }
            });
        });
        ui.separator();

        self.map.update(ui.ctx(), settings, remote, &self.editing);
        egui::Panel::left("scenario-side").exact_size(SIDE_W).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("scenario-editor").auto_shrink(false).show(ui, |ui| {
                self.saved_list(ui, store, &status);
                ui.separator();
                self.setup_section(ui, cat);
                ui.separator();
                self.items_section(ui);
                ui.separator();
                self.flags_section(ui);
                self.rules_section(ui);
            });
        });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if self.editing.layer.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.4);
                    ui.label(RichText::new("Pick a map first, then click on it to place units, spawns and waves.").color(style::TEXT_DIM));
                    if ui.button(RichText::new("Choose map, layer and sides…").strong()).clicked() {
                        self.picker = Some(Picker::for_setup());
                    }
                });
            } else {
                self.map.ui(ui, settings, &mut self.editing);
            }
        });

        out
    }

    fn saved_list(&mut self, ui: &mut egui::Ui, store: &Scenarios, status: &Status) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Saved Scenarios").strong());
            if ui.small_button("Refresh").clicked() {
                store.refresh();
                self.reload(store);
            }
            let note = match (&status.error, status.busy) {
                (_, true) => "checking the homeserver…".to_string(),
                (Some(_), _) if status.waiting > 0 => format!("homeserver offline, {} change(s) will be sent later", status.waiting),
                (Some(_), _) => "homeserver offline, showing the ones on this PC".into(),
                _ => String::new(),
            };
            let r = ui.label(RichText::new(note).size(11.0).color(style::TEXT_DIM));
            if let Some(e) = &status.error {
                r.on_hover_text(e);
            }
        });
        ui.add_space(4.0);
        let mut delete_id: Option<String> = None;
        let mut select_idx: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("scenario-list")
            .max_height(130.0)
            .show(ui, |ui| {
                if self.scenarios.is_empty() {
                    ui.label(RichText::new("No saved scenarios yet.").color(style::TEXT_DIM));
                }
                for (i, s) in self.scenarios.iter().enumerate() {
                    let sel = self.selected_idx == Some(i);
                    ui.horizontal(|ui| {
                        let label = if s.name.is_empty() { &s.id } else { &s.name };
                        if ui.selectable_label(sel, format!("{label}  ({})", s.layer)).clicked() {
                            select_idx = Some(i);
                        }
                        if ui.small_button("×").clicked() {
                            delete_id = Some(s.id.clone());
                        }
                    });
                }
            });
        if let Some(i) = select_idx {
            self.selected_idx = Some(i);
            self.open(self.scenarios[i].clone());
        }
        if let Some(id) = delete_id {
            store.delete(&id);
            if self.editing.id == id {
                self.selected_idx = None;
                self.open(Scenario::new(store::new_scenario_id(), "New Scenario", store::wall_ms()));
            }
            self.reload(store);
        }
    }

    fn setup_section(&mut self, ui: &mut egui::Ui, cat: &Catalog) {
        ui.horizontal(|ui| {
            ui.label("Name:");
            ui.text_edit_singleline(&mut self.editing.name);
        });
        // Setup: map, layer, sides and units come from the visual picker, the same one Live uses
        ui.label(RichText::new("Setup").strong());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(self.setup_summary(cat)).color(style::TEXT));
            if ui.button("Change setup…").on_hover_text("Map, layer, your side, factions and units").clicked() {
                self.picker = Some(Picker::for_setup());
            }
        });
    }

    fn rules_section(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        // Rules: time limit, tickets, respawn timers, contact rule
        ui.label(RichText::new("Rules").strong());
        ui.horizontal(|ui| {
            ui.label("Time limit (min):");
            let mut mins = self.editing.time_limit_s / 60.0;
            if ui.add(egui::DragValue::new(&mut mins).range(1.0..=180.0).speed(1.0)).changed() {
                self.editing.time_limit_s = mins * 60.0;
            }
            ui.label("Tickets T1 / T2:");
            ui.add(egui::DragValue::new(&mut self.editing.tickets[0]).range(0.0..=2000.0));
            ui.add(egui::DragValue::new(&mut self.editing.tickets[1]).range(0.0..=2000.0));
        });
        ui.horizontal(|ui| {
            ui.label("Respawn (s) Inf:");
            ui.add(egui::DragValue::new(&mut self.editing.respawn_timers.infantry_s).range(5.0..=300.0));
            ui.label("Rally:");
            ui.add(egui::DragValue::new(&mut self.editing.respawn_timers.rally_s).range(5.0..=300.0));
            ui.label("HAB:");
            ui.add(egui::DragValue::new(&mut self.editing.respawn_timers.hab_s).range(5.0..=300.0));
            ui.label("Veh ×:");
            ui.add(egui::DragValue::new(&mut self.editing.respawn_timers.vehicle_mult).range(0.1..=5.0).speed(0.1));
        });
        ui.horizontal(|ui| {
            ui.label("On contact:");
            for r in ContactRule::ALL {
                ui.radio_value(&mut self.editing.contact_rule, r, r.label());
            }
        });
        ui.label(RichText::new("Saved with the scenario, but the time limit, tickets, respawn timers and contact rule don't change a plan's odds yet.").size(11.0).color(style::TEXT_DIM));
    }

    /// The layer's own capture zones, to tick (#246).
    fn flags_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Success flags").strong()).on_hover_text("Tick them here or click them on the map");
        // flags typed before there was a list, or picked on another layer
        if let Some((layer, zones)) = self.map.zones() {
            let known: Vec<String> = zones.iter().flat_map(|z| zone_keys(layer, z)).collect();
            let mut drop_flag = None;
            for (i, f) in self.editing.success_flags.iter().enumerate().filter(|(_, f)| !known.contains(f)) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{f}: not a flag on this layer")).color(style::ACTIVE));
                    if ui.small_button("×").on_hover_text("Remove").clicked() {
                        drop_flag = Some(i);
                    }
                });
            }
            if let Some(i) = drop_flag {
                self.editing.success_flags.remove(i);
            }
        }
        let mut toggle: Option<Vec<String>> = None;
        match self.map.zones() {
            None if self.editing.layer.is_empty() => drop(ui.label(RichText::new("Pick a map to see its flags.").size(11.5).color(style::TEXT_DIM))),
            None => drop(ui.label(RichText::new("Waiting for the map…").size(11.5).color(style::TEXT_DIM))),
            Some((layer, zones)) => {
                // in capture order from our main
                let mut zones: Vec<_> = zones.iter().collect();
                zones.sort_by_key(|z| z.number.unwrap_or(usize::MAX));
                // two columns, read down: a RAAS layer has dozens
                let half = zones.len().div_ceil(2);
                ui.columns(2, |cols| for (i, z) in zones.into_iter().enumerate() {
                    let ui = &mut cols[usize::from(i >= half)];
                    let keys = zone_keys(layer, z);
                    let name = &layer.slots[z.slot].points[z.point].name;
                    let mut on = self.editing.has_success_flag(&keys);
                    let label = z.number.map_or_else(|| name.clone(), |n| format!("{n}. {name}"));
                    let r = ui.add_enabled(on || z.open, egui::Checkbox::new(&mut on, label));
                    if r.on_disabled_hover_text("The flags you ticked rule this one out: they can't be in the same match.").changed() {
                        toggle = Some(keys);
                    }
                });
            }
        }
        if let Some(keys) = toggle {
            self.editing.toggle_success_flag(&keys);
        }
    }

    /// Everything placed: a line each, and the fields of the selected one.
    fn items_section(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("On the map").strong());
        let items = self.editing.items();
        if items.is_empty() {
            ui.label(RichText::new("Nothing yet. Pick Squad, Vehicle, FOB, HAB, Rally or Wave under the map and click where it goes.").size(11.5).color(style::TEXT_DIM));
        }
        let reveal = std::mem::take(&mut self.map.reveal);
        let (mut select, mut remove) = (None, None);
        for item in items {
            let Some(pos) = self.editing.item_pos(item) else { continue };
            let on = self.map.selected == Some(item);
            let line = ui.horizontal(|ui| {
                let (team, text) = self.item_line(item);
                let col = if team == self.editing.my_team { style::FRIEND_TEXT } else { style::ENEMY_TEXT };
                if ui.selectable_label(on, RichText::new(text).color(if on { style::TEXT } else { col })).clicked() {
                    select = Some((item, on));
                }
                if self.map.outside(pos) {
                    ui.label(RichText::new("off this map").size(11.0).color(style::ACTIVE));
                }
                if ui.small_button("×").on_hover_text("Remove").clicked() {
                    remove = Some(item);
                }
            });
            if on {
                if reveal {
                    line.response.scroll_to_me(None);
                }
                ui.indent(("scenario-item", item), |ui| self.item_fields(ui, item));
            }
        }
        if let Some(item) = remove {
            self.map.remove(&mut self.editing, item);
        } else if let Some((item, on)) = select {
            if on {
                self.map.selected = None;
            } else {
                self.map.select(&self.editing, item);
            }
        }
    }

    /// An item's team, and its line in the list.
    fn item_line(&self, item: ScenarioItem) -> (u8, String) {
        let sc = &self.editing;
        match item {
            ScenarioItem::Unit(i) => {
                let u = &sc.start_positions[i];
                (u.team, format!("{} · {} ×{} · {}", u.label, u.kind.label(), u.count, style::grid_ref_sub(u.x, u.y)))
            }
            ScenarioItem::Spawn(i) => {
                let s = &sc.spawns[i];
                (s.team, format!("{} · {} · {}", s.label, s.kind.label(), style::grid_ref_sub(s.x, s.y)))
            }
            ScenarioItem::Wave(i) => {
                let w = &sc.reinforcements[i];
                (w.team, format!("{} · {} ×{} at {} · {}", w.label, w.kind.label(), w.count, fmt_clock(w.t), style::grid_ref_sub(w.x, w.y)))
            }
        }
    }

    fn item_fields(&mut self, ui: &mut egui::Ui, item: ScenarioItem) {
        let my_team = self.editing.my_team;
        let name = |ui: &mut egui::Ui, label: &mut String| drop(ui.add(egui::TextEdit::singleline(label).desired_width(130.0)));
        let side = |ui: &mut egui::Ui, team: &mut u8| {
            let says = |t: u8| if t == my_team { "Ours" } else { "Enemy" };
            egui::ComboBox::from_id_salt("item-side").width(70.0).selected_text(says(*team)).show_ui(ui, |ui| {
                for t in [my_team, 3 - my_team] {
                    ui.selectable_value(team, t, says(t));
                }
            });
        };
        let unit = |ui: &mut egui::Ui, kind: &mut PlanKind| {
            egui::ComboBox::from_id_salt("item-kind").width(80.0).selected_text(kind.label()).show_ui(ui, |ui| {
                for k in PlanKind::ALL {
                    ui.selectable_value(kind, k, k.label());
                }
            });
        };
        let place = |ui: &mut egui::Ui, x: &mut f32, y: &mut f32| {
            ui.add(egui::DragValue::new(x).prefix("x ").suffix(" m"));
            ui.add(egui::DragValue::new(y).prefix("y ").suffix(" m"));
        };
        let people = |ui: &mut egui::Ui, n: &mut u32| drop(ui.add(egui::DragValue::new(n).range(1..=50).prefix("× ")).on_hover_text("How many"));
        match item {
            ScenarioItem::Unit(i) => {
                let u = &mut self.editing.start_positions[i];
                ui.horizontal(|ui| {
                    name(ui, &mut u.label);
                    side(ui, &mut u.team);
                    unit(ui, &mut u.kind);
                });
                ui.horizontal(|ui| {
                    people(ui, &mut u.count);
                    place(ui, &mut u.x, &mut u.y);
                });
            }
            ScenarioItem::Spawn(i) => {
                let s = &mut self.editing.spawns[i];
                ui.horizontal(|ui| {
                    name(ui, &mut s.label);
                    side(ui, &mut s.team);
                    egui::ComboBox::from_id_salt("item-kind").width(80.0).selected_text(s.kind.label()).show_ui(ui, |ui| {
                        for k in SpawnKind::ALL {
                            ui.selectable_value(&mut s.kind, k, k.label());
                        }
                    });
                });
                ui.horizontal(|ui| {
                    place(ui, &mut s.x, &mut s.y);
                    let every = egui::DragValue::new(&mut s.respawn_s).range(0.0..=600.0).custom_formatter(|v, _| if v <= 0.0 { "respawn: as in the rules".into() } else { format!("respawn: {v:.0} s") });
                    ui.add(every).on_hover_text("Seconds between respawns here; 0 takes the timer from the rules below");
                });
            }
            ScenarioItem::Wave(i) => {
                let w = &mut self.editing.reinforcements[i];
                ui.horizontal(|ui| {
                    name(ui, &mut w.label);
                    side(ui, &mut w.team);
                    unit(ui, &mut w.kind);
                });
                ui.horizontal(|ui| {
                    ui.label("Arrives at");
                    let mut min = w.t / 60.0;
                    if ui.add(egui::DragValue::new(&mut min).range(0.0..=120.0).speed(0.1).max_decimals(1).suffix(" min")).changed() {
                        w.t = (min * 60.0).round();
                    }
                    people(ui, &mut w.count);
                    place(ui, &mut w.x, &mut w.y);
                });
            }
        }
    }
}
