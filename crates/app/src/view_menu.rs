//! The View panel (#426): every view option in a collapsible group (Heatmap & presence, Map & terrain,
//! Flags & lanes, Tactical overlays, 3D view, HUD & tools), each a full-width row with a pill switch
//! and a tooltip. An option with nothing to show is greyed out and says why.

use super::*;
use crate::store::HeatPalette;
use crate::widgets::{toggle_row, view_group};

/// A dim note under a row.
fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.0).color(style::TEXT_DIM));
}

/// Whether any mark active at `t` gets a ring from `fob_advisor::threat_rings`.
fn marks_have_threats(marks: &[squadprob_core::session::Mark], t: f32) -> bool {
    use squadprob_core::session::{DeployableKind, MarkKind};
    marks.iter().filter(|m| m.active_at(t)).any(|m| match m.kind {
        MarkKind::Weapon => matches!(m.deployable, Some(DeployableKind::Tow | DeployableKind::Mortar | DeployableKind::AntiAir)),
        MarkKind::Vehicle => matches!(m.vclass.as_deref(), Some("MBT" | "IFV" | "SPAA")),
        MarkKind::Hab | MarkKind::Rally | MarkKind::Fob => true,
        _ => false,
    })
}

impl Live {
    /// True when a mark on the map at the viewed time would get a threat ring, so the switch can be used
    /// before the background ring job has landed.
    pub(super) fn has_threat_marks(&self) -> bool {
        marks_have_threats(&self.session.state.marks, self.view_t)
    }

    pub(super) fn view_section(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        self.test_match_toggle(ui);
        ui.add_space(4.0);
        self.lens_picker(ui, settings);
        ui.add_space(4.0);
        view_group(ui, "heat", "Heatmap & presence", true, |ui| {
            ui.horizontal(|ui| {
                ui.label("Heat");
                ui.selectable_value(&mut settings.heat_mode, HeatMode::Relative, "Likelihood");
                ui.selectable_value(&mut settings.heat_mode, HeatMode::Headcount, "Headcount");
            });
            ui.add(egui::Slider::new(&mut settings.heat_opacity, 0.1..=1.0).text("Opacity"));
            toggle_row(ui, &mut settings.show_vehicles, "Include enemy vehicles in heat", true, "Count the enemy's vehicles in the presence heatmap", "");
            ui.horizontal_wrapped(|ui| {
                ui.label("Palette");
                for p in HeatPalette::ALL {
                    ui.selectable_value(&mut settings.heat_palette, p, p.label());
                }
            });
        });
        view_group(ui, "map", "Map & terrain", true, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Map");
                for (i, n) in MAP_STYLES.iter().enumerate() {
                    ui.selectable_value(&mut settings.map_look, i as u8, *n);
                }
            });
            if map_style(settings) == 3 {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Roads and buildings");
                    for (i, n) in ["Off", "Roads", "Roads + buildings"].iter().enumerate() {
                        ui.selectable_value(&mut settings.map_detail, i as u8, *n);
                    }
                });
            }
            let topo = topomap::look(settings).is_some();
            toggle_row(ui, &mut settings.show_contours, "Contour lines", topo, "Elevation contour lines on the topographic map", "Only the topographic map styles have contour lines");
            let has_lines = topo && settings.show_contours;
            toggle_row(ui, &mut settings.show_contour_labels, "Contour labels", has_lines, "Writes the height along the heavier contour lines and ticks the hollows", if topo { "Turn on contour lines to label them" } else { "Only the topographic map styles have contour labels" });
            toggle_row(ui, &mut settings.show_spot_heights,"Summit heights", topo, "Labels the major summits with their height in metres", "Only the topographic map styles have summit heights");
            toggle_row(ui, &mut settings.show_grid, "Grid and keypads", true, "The 300 m grid with its keypads", "");
            toggle_row(ui, &mut settings.show_border, "Map border", true, "The edge of the playable area", "");
            // only Destruction layers have no-deploy zones; elsewhere the switch would draw nothing (#123)
            let has_nd = !self.data.layer.no_deploy_zones.is_empty();
            toggle_row(ui, &mut settings.show_no_deploy, "No-deploy zones (until a phase)", has_nd, "Where nothing can be built until a phase starts", "Only Destruction layers have no-deploy zones");
            ui.horizontal(|ui| {
                ui.add(egui::Slider::new(&mut settings.map_contrast, 0.5..=2.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)).text("Contrast"))
                    .on_hover_text("Contrast of the map picture, in 2D and 3D. Heat, grid, zones and marks are not touched.");
                if ui.small_button("Reset").on_hover_text("Back to 100%").clicked() {
                    settings.map_contrast = 1.0;
                }
            });
            ui.add(egui::Slider::new(&mut settings.ground_brightness, 0.5..=3.0).text("Brightness"))
                .on_hover_text("Extra brightness for the map picture, in 2D and 3D. Dark map pictures are brightened by themselves.");
            ui.horizontal(|ui| {
                let mut pct = settings.marker_size * 100.0;
                if ui.add(egui::Slider::new(&mut pct, 50.0..=200.0).suffix("%").text("Marker size")).changed() {
                    settings.marker_size = (pct / 100.0).clamp(0.5, 2.0);
                }
                if ui.small_button("100%").on_hover_text("Reset marker size to 100%").clicked() {
                    settings.marker_size = 1.0;
                }
            });
        });
        view_group(ui, "flags", "Flags & lanes", false, |ui| {
            toggle_row(ui, &mut settings.show_flags, "Flags", true, "Capture zones and their states", "");
            toggle_row(ui, &mut settings.show_mains, "Main zones and assets", true, "Both mains, their protection zones and assets", "");
            toggle_row(ui, &mut settings.show_lanes, "Lane lines", true, "The lanes between the flags", "");
            toggle_row(ui, &mut settings.show_next_chances, "Next-flag chances", true, "Lane percentages for the next flag", "");
            toggle_row(ui, &mut settings.show_distances, "Distances", true, "Distances along lanes and for the mortar", "");
            let has_raas = !self.exp.raas_probs.is_empty() || settings.show_raas_probs;
            toggle_row(ui, &mut settings.show_raas_probs, "RAAS next-flag odds", has_raas, "Lane-based odds on capture zones not yet confirmed. An estimate.", "No unconfirmed multi-lane RAAS points left on this layer");
            let has_probes = !self.exp.raas_probes.is_empty() || settings.show_raas_probes;
            toggle_row(ui, &mut settings.show_raas_probes, "Best scout points", has_probes, "Where a look would narrow the possible RAAS lanes the most. An estimate.", "No scouting would narrow the lanes on this layer");
            let on3d = self.show_3d;
            toggle_row(ui, &mut settings.show3d_flag_order, "Flag order (3D)", on3d, "Number the flags in capture order in 3D", "Switch to 3D first");
        });
        view_group(ui, "overlays", "Tactical overlays", true, |ui| {
            toggle_row(ui, &mut self.show_hunts, "Search areas for hidden FOBs", true, "An enemy HAB with no FOB mark within 150 m means a radio nearby that nobody found: shade where it could be", "");
            if let Some(why) = self.no_hunts_reason().filter(|_| self.show_hunts) {
                note(ui, why);
            }
            ui.label("Supply roads").on_hover_text("The roads logistics trucks are likely to use between their main and their FOBs, and the best places to stop them. The Intel panel lists the places.");
            self.supply_choice(ui, settings);
            self.ambush_toggle(ui, settings);
            self.fob_supply_toggle(ui, settings);
            toggle_row(ui, &mut settings.show_emplacement_reach, "Enemy emplacement reach", true, "Shade the ground every active typed enemy emplacement can reach and see (the selected one always shows)", "");
            let has_field = self.cache.sample(self.view_t).is_some();
            toggle_row(ui, &mut settings.show_recon_gaps, "Recon gaps & where to look", has_field, "Where the enemy is likely and nobody has looked, and the best 3 checks. An estimate.", "Waiting for the enemy presence model to finish");
            // a switch that is on stays usable, so it can always be turned off
            let has_threats = self.has_threat_marks() || settings.show_threat_rings;
            toggle_row(ui, &mut settings.show_threat_rings, "Enemy threat rings (WEZ)", has_threats, "Weapon reach and rule radii round marked enemy armour, TOWs, mortars, AA, HABs and rallies", "Mark an enemy vehicle, emplacement, HAB, FOB or rally first");
            let mut avoid = self.route_avoid_threats(settings);
            if toggle_row(ui, &mut avoid, "Avoid threats on route", true, "Route tool detours around marked enemy Tank, IFV and TOW WEZs and hot infantry pockets. An estimate.", "").changed() {
                self.set_route_avoid_threats(avoid, settings);
            }
            let has_habs = self.session.state.marks.iter().any(|m| m.active_at(self.view_t) && (m.kind == MarkKind::Hab || (m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Hab))));
            let has_habs = has_habs || settings.show_hab_proxy;
            toggle_row(ui, &mut settings.show_hab_proxy, "HAB overrun rings", has_habs, "HAB proxy risk with 20, 50 and 80 m overrun rings. An estimate.", "Mark a HAB of ours or the enemy's first");
            toggle_row(ui, &mut settings.show_fob_advisor, "Our FOB spots (advisor)", true, "The best 5 places for our next FOB near the flags in play, 400 m apart and clear of the mains. An estimate.", "");
            // a switch that is on stays usable, so it can always be turned off
            let has_rallies = self.session.state.marks.iter().any(|m| m.active_at(self.view_t) && m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Rally));
            let can_rally = has_rallies || !self.exp.rally_pockets.is_empty() || settings.show_rally_advisor;
            toggle_row(ui, &mut settings.show_rally_advisor, "Rally burn risk and pockets", can_rally, "A 30 m burn ring and risk on our rallies, and the best 3 hidden spots for the next one near the flags in play. An estimate.", "Place a friendly rally, or wait for the flags and map to load");
            toggle_row(ui, &mut settings.show_commander_strikes, "Commander strike zones", true, "Active and inbound artillery, creeping barrage and air strike footprints", "");
            toggle_row(ui, &mut settings.show_heli_lz, "Helicopter landing zones", true, "Flat, clear 25 m spots 150 to 400 m from the flags in play, hidden from our positions, and whether enemy AA marks cover them. An estimate.", "");
            toggle_row(ui, &mut settings.show_rollout, "Opening rollout (meet-line)", true, "Who reaches each spot first from the mains: green us, amber the meet-line, red the enemy. An estimate.", "");
            if settings.show_rollout {
                let cur = crate::rollout_overlay::mode_of(settings.rollout_mode);
                ui.horizontal(|ui| {
                    for (i, m) in squadprob_core::rollout::RolloutMode::ALL.into_iter().enumerate() {
                        if ui.selectable_label(cur == m, m.label()).clicked() {
                            settings.rollout_mode = i as u8;
                        }
                    }
                    if self.exp.rollout.busy() {
                        ui.spinner();
                    }
                });
                if let Some(e) = &self.exp.rollout.error {
                    note(ui, e);
                }
            }
            // a switch that is on stays usable, so it can always be turned off
            let can_playbook = self.exp.playbook.available() || settings.show_playbook;
            toggle_row(ui, &mut settings.show_playbook, "Scrim playbook", can_playbook, "Opening FOBs, HABs and first contacts of every match you played on this layer, by time slice and result. Blue is ours, red the enemy's. The Intel panel has the openings and the stratbook export.", "Needs two played matches on this layer");
            toggle_row(ui, &mut settings.show_model_lens, "Model Lens", true, "Draw why the model says what it does: exclusion rings (FOB spacing, 150 m round mains), what the marks saw, travel-time waves from the mains and flags, and vectors from each factor to the inspected place. An estimate.", "");
            let mut lens_open = self.lens.open;
            let lens_resp = toggle_row(ui, &mut lens_open, "Explain inspector", true, "A small window with prior and posterior and every factor behind them (rule, learned weight, raw score, source) for the inspected place. Click the map to pin a spot (Esc to unpin), or follow the cursor.", "");
            if lens_resp.changed() {
                if lens_open {
                    self.lens.open = true;
                } else {
                    self.close_lens();
                }
            }
            toggle_row(ui, &mut settings.show_defilade, "Hull-down defilade", true, "Round the selected enemy vehicle or TOW, or an exposure point: covered approaches, hull-down spots and roof shots. An estimate.", "");
            if let Some(why) = self.exp.defilade_why.filter(|_| settings.show_defilade) {
                note(ui, why);
            }
            let has_cam = self.data.layer.camera.is_some();
            toggle_row(ui, &mut settings.show_respawn_cam, "Respawn screen camera", has_cam, "Where the camera of Squad's respawn screen sits on this layer, and the way it faces", "The map data has no camera position for this layer");
        });
        view_group(ui, "3d", "3D view", false, |ui| {
            let gpu = self.gpu.is_some();
            let mut want = self.show_3d && !self.leaving_3d;
            if toggle_row(ui, &mut want, "3D view", gpu, "The map in 3D", "No GPU renderer for the 3D view").changed() {
                self.set_view_3d(want);
            }
            let on = self.show_3d;
            if ui.add_enabled(on, egui::Button::new("Snap top-down / angled")).on_hover_text("Tilt the camera between straight down and angled (Y by default)").clicked() {
                self.tilt_snap = true;
            }
            ui.add_enabled(on, egui::Slider::new(&mut self.exag3d, 1.0..=3.0).text("Height ×"));
            let off = "Switch to 3D first";
            toggle_row(ui, &mut settings.show_buildings, "Buildings", on, "Buildings in 3D", off);
            toggle_row(ui, &mut settings.show3d_fx, "Sharper lighting", on, "Terrain shadows, ambient occlusion and building and tree outlines. Turn off for faster frames.", off);
            toggle_row(ui, &mut settings.show_trees, "Trees", on, "Trees in 3D", off);
            toggle_row(ui, &mut settings.cam_collide, "Ground collision", on, "Keep the free camera above the terrain. Off lets it fly through hills.", off);
            toggle_row(ui, &mut settings.show3d_zones, "Capture zones", on, "Capture zones as volumes", off);
            toggle_row(ui, &mut settings.show3d_minimap, "Corner map", on, "A small 2D map in the corner", off);
            toggle_row(ui, &mut settings.show3d_arcs, "Arcs", on, "Mortar arcs and their rings", off);
            toggle_row(ui, &mut settings.show3d_marks, "Markers", on, "Marks over the ground", off);
            toggle_row(ui, &mut settings.show3d_crosshair, "Crosshair", on, "A crosshair in the middle", off);
            toggle_row(ui, &mut settings.show3d_fps, "FPS", on, "Frames per second", off);
            if let Some(n) = &self.scenery_note {
                note(ui, n);
            }
        });
        view_group(ui, "hud", "HUD & tools", false, |ui| {
            toggle_row(ui, &mut self.mortar_open, "Mortar calculator", true, "The mortar window: firing point, target and the solution", "");
            toggle_row(ui, &mut settings.mortar_show_ranges, "Mortar range circles", true, "The close and far circles round the firing point and a selected mortar or rocket mark", "");
            toggle_row(ui, &mut settings.mortar_show_cone, "Mortar flightpath cone", true, "The spread of the shells along the flightpath and where it clips cover. An estimate.", "");
            // a switch that is on stays usable, so it can always be turned off
            let has_impacts = self.has_active_impacts() || settings.show_counter_battery;
            toggle_row(ui, &mut settings.show_counter_battery, "Counter-battery origins", has_impacts, "Where the tube that fired each impact may be, from its range, the thump you heard and its timing, on ground the enemy can build. An estimate.", "Mark an impact first");
            toggle_row(ui, &mut settings.show_coord_tip, "Cursor tooltip", true, "Grid, height, heat, zone and mortar data at the cursor", "");
            toggle_row(ui, &mut settings.show_telemetry_strip, "C2 telemetry strip", true, "Grid, height, slope and estimated presence in the bottom-right corner", "");
            toggle_row(ui, &mut settings.pin_commander_hud, "Pin Commander asset timers", true, "Keep the friendly and enemy Commander cooldowns over the map", "");
            toggle_row(ui, &mut settings.show_ticket_forecast, "Endgame ticket forecast strip", true, "Two-line estimate of 5–15 min ticket projections and active field stakes (shown in SL and CMD lenses)", "");
            toggle_row(ui, &mut self.exp.zen_mode, "Zen mode", true, "Hide the side panels and the mark bar to see more of the map", "");
            ui.add(egui::Slider::new(&mut settings.future_span, 120.0..=1200.0).step_by(60.0).text("Forecast (s)"));
            note(ui, &format!("Grid {}×{} cells of {:.0} m{}", self.data.grid.w, self.data.grid.h, self.data.grid.cell, if self.data.has_heights { "" } else { " · no heightmap for this map" }));
            note(ui, &format!("Map prepared in {} ms{}", self.data.prep_ms, if self.data.precomputed { " (precomputed on the homeserver)" } else { "" }));
            if let Some(ms) = self.last_latency_ms {
                note(ui, &format!("Last update shown {ms:.0} ms after the edit"));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::marks_have_threats;
    use squadprob_core::session::{DeployableKind, Mark, MarkKind};

    #[test]
    fn has_threat_marks_matches_threat_ring_eligibility() {
        assert!(!marks_have_threats(&[], 0.0));
        let mut tow = Mark::new(1, MarkKind::Weapon, 1.0, 1.0, 0.0);
        tow.deployable = Some(DeployableKind::Tow);
        let mut ammo = Mark::new(2, MarkKind::Weapon, 1.0, 1.0, 0.0);
        ammo.deployable = Some(DeployableKind::AmmoCrate);
        let mut truck = Mark::new(3, MarkKind::Vehicle, 1.0, 1.0, 0.0);
        truck.vclass = Some("LOGI".into());
        let mut mbt = Mark::new(4, MarkKind::Vehicle, 1.0, 1.0, 0.0);
        mbt.vclass = Some("MBT".into());
        let mut gone = Mark::new(5, MarkKind::Rally, 1.0, 1.0, 0.0);
        gone.end = Some(1.0);
        assert!(marks_have_threats(&[tow], 0.0));
        assert!(!marks_have_threats(&[ammo, truck], 0.0));
        assert!(marks_have_threats(&[mbt], 0.0));
        assert!(marks_have_threats(&[Mark::new(6, MarkKind::Hab, 1.0, 1.0, 0.0)], 0.0));
        assert!(marks_have_threats(&[Mark::new(7, MarkKind::Fob, 1.0, 1.0, 0.0)], 0.0));
        assert!(!marks_have_threats(&[gone], 10.0));
    }
}
