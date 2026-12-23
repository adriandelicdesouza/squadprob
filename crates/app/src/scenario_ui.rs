//! Scenario builder UI (#169): build, save, reload, duplicate, and run scenarios in Plan mode
//! outside a live match.

use crate::assets::{Catalog, Thumbs};
use crate::net::Remote;
use crate::picker::{Picker, PickerOutcome};
use crate::scenario_sync::Scenarios;
use crate::store;
use crate::style;
use egui::RichText;
use parking_lot::RwLock;
use squadprob_core::plan::PlanKind;
use squadprob_core::scenario::{
    ContactRule, ReinforcementWave, Scenario, ScenarioSpawn, ScenarioUnit, SpawnKind,
};
use std::sync::Arc;

pub enum ScenarioOutcome {
    Back,
    Run(Scenario),
    Toast(String),
}

pub struct ScenarioBuilder {
    scenarios: Vec<Scenario>,
    selected_idx: Option<usize>,
    editing: Scenario,
    new_flag: String,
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
            new_flag: String::new(),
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
            self.editing = self.scenarios[i].clone();
        }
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
                    self.editing = Scenario::new(store::new_scenario_id(), "New Scenario", store::wall_ms());
                }
            });
        });
        ui.separator();

        ui.columns(2, |cols| {
            // Left column: saved scenarios list
            cols[0].vertical(|ui| {
                ui.horizontal(|ui| {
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
                    .max_height(ui.available_height() - 10.0)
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
                    self.editing = self.scenarios[i].clone();
                }
                if let Some(id) = delete_id {
                    store.delete(&id);
                    if self.editing.id == id {
                        self.selected_idx = None;
                        self.editing = Scenario::new(store::new_scenario_id(), "New Scenario", store::wall_ms());
                    }
                    self.reload(store);
                }
            });

            // Right column: scenario editor
            cols[1].vertical(|ui| {
                egui::ScrollArea::vertical()
                    .id_salt("scenario-editor")
                    .max_height(ui.available_height() - 10.0)
                    .show(ui, |ui| {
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

                        ui.separator();
                        // Rules: time limit, tickets, respawn timers, contact rule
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

                        ui.separator();
                        // Success flags
                        ui.label(RichText::new("Success flags").strong());
                        ui.horizontal(|ui| {
                            ui.text_edit_singleline(&mut self.new_flag);
                            if ui.button("Add flag").clicked() && !self.new_flag.trim().is_empty() {
                                self.editing.success_flags.push(self.new_flag.trim().to_string());
                                self.new_flag.clear();
                            }
                        });
                        let mut rm_flag = None;
                        for (i, f) in self.editing.success_flags.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(f);
                                if ui.small_button("×").clicked() {
                                    rm_flag = Some(i);
                                }
                            });
                        }
                        if let Some(i) = rm_flag {
                            self.editing.success_flags.remove(i);
                        }

                        ui.separator();
                        // Starting positions
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Starting positions").strong());
                            if ui.small_button("+ Add unit").clicked() {
                                let n = self.editing.start_positions.len() + 1;
                                self.editing.start_positions.push(ScenarioUnit {
                                    team: self.editing.my_team,
                                    kind: PlanKind::Squad,
                                    label: format!("Unit {n}"),
                                    x: 1000.0,
                                    y: 1000.0,
                                    count: 9,
                                });
                            }
                        });
                        let mut rm_unit = None;
                        for (i, u) in self.editing.start_positions.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut u.label).desired_width(80.0));
                                egui::ComboBox::from_id_salt(("su-t", i)).width(50.0).selected_text(format!("T{}", u.team)).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut u.team, 1, "T1");
                                    ui.selectable_value(&mut u.team, 2, "T2");
                                });
                                egui::ComboBox::from_id_salt(("su-k", i)).width(70.0).selected_text(u.kind.label()).show_ui(ui, |ui| {
                                    for k in PlanKind::ALL {
                                        ui.selectable_value(&mut u.kind, k, k.label());
                                    }
                                });
                                ui.add(egui::DragValue::new(&mut u.x).prefix("x:"));
                                ui.add(egui::DragValue::new(&mut u.y).prefix("y:"));
                                ui.add(egui::DragValue::new(&mut u.count).range(1..=50).prefix("n:"));
                                if ui.small_button("×").clicked() {
                                    rm_unit = Some(i);
                                }
                            });
                        }
                        if let Some(i) = rm_unit {
                            self.editing.start_positions.remove(i);
                        }

                        ui.separator();
                        // Spawns
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Spawns").strong());
                            if ui.small_button("+ Add spawn").clicked() {
                                let n = self.editing.spawns.len() + 1;
                                self.editing.spawns.push(ScenarioSpawn {
                                    team: self.editing.my_team,
                                    kind: SpawnKind::Hab,
                                    label: format!("Spawn {n}"),
                                    x: 1200.0,
                                    y: 1200.0,
                                    respawn_s: 30.0,
                                });
                            }
                        });
                        let mut rm_spawn = None;
                        for (i, sp) in self.editing.spawns.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut sp.label).desired_width(80.0));
                                egui::ComboBox::from_id_salt(("sp-t", i)).width(50.0).selected_text(format!("T{}", sp.team)).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut sp.team, 1, "T1");
                                    ui.selectable_value(&mut sp.team, 2, "T2");
                                });
                                egui::ComboBox::from_id_salt(("sp-k", i)).width(65.0).selected_text(sp.kind.label()).show_ui(ui, |ui| {
                                    for k in SpawnKind::ALL {
                                        ui.selectable_value(&mut sp.kind, k, k.label());
                                    }
                                });
                                ui.add(egui::DragValue::new(&mut sp.x).prefix("x:"));
                                ui.add(egui::DragValue::new(&mut sp.y).prefix("y:"));
                                ui.add(egui::DragValue::new(&mut sp.respawn_s).range(0.0..=600.0).prefix("s:"));
                                if ui.small_button("×").clicked() {
                                    rm_spawn = Some(i);
                                }
                            });
                        }
                        if let Some(i) = rm_spawn {
                            self.editing.spawns.remove(i);
                        }

                        ui.separator();
                        // Optional reinforcement waves
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Reinforcement waves (optional)").strong());
                            if ui.small_button("+ Add wave").clicked() {
                                let n = self.editing.reinforcements.len() + 1;
                                self.editing.reinforcements.push(ReinforcementWave {
                                    t: 300.0,
                                    team: 2,
                                    kind: PlanKind::Squad,
                                    label: format!("Wave {n}"),
                                    x: 2000.0,
                                    y: 2000.0,
                                    count: 9,
                                });
                            }
                        });
                        let mut rm_wave = None;
                        for (i, w) in self.editing.reinforcements.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut w.label).desired_width(75.0));
                                ui.add(egui::DragValue::new(&mut w.t).range(0.0..=7200.0).prefix("t:"));
                                egui::ComboBox::from_id_salt(("rw-t", i)).width(50.0).selected_text(format!("T{}", w.team)).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut w.team, 1, "T1");
                                    ui.selectable_value(&mut w.team, 2, "T2");
                                });
                                egui::ComboBox::from_id_salt(("rw-k", i)).width(70.0).selected_text(w.kind.label()).show_ui(ui, |ui| {
                                    for k in PlanKind::ALL {
                                        ui.selectable_value(&mut w.kind, k, k.label());
                                    }
                                });
                                ui.add(egui::DragValue::new(&mut w.x).prefix("x:"));
                                ui.add(egui::DragValue::new(&mut w.y).prefix("y:"));
                                ui.add(egui::DragValue::new(&mut w.count).range(1..=50).prefix("n:"));
                                if ui.small_button("×").clicked() {
                                    rm_wave = Some(i);
                                }
                            });
                        }
                        if let Some(i) = rm_wave {
                            self.editing.reinforcements.remove(i);
                        }
                    });
            });
        });

        out
    }
}
