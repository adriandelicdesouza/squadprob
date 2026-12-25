//! Wiring for the v6.1 experimental tactical intelligence & C2 HUD features:
//! - Monte Carlo deep run for Plans (#170 / #171)
//! - Bayesian Search Theory (POC/POD/POS & optimal recon allocator)
//! - Ticket & capture-race estimator + Commander asset cooldown tracker
//! - HAB overrun/proxy risk, optimal friendly FOB advisor & ATAK threat rings
//! - RAAS per-point probability badges & lane-narrowing hints
//! - Mortar CEP dispersion & walking bracketing salvo table
//! - Terrain elevation & LOS cross-section profile (Route & Bearing)
//! - Squad Armor & AT penetration reference + Acoustic gunfire distance estimator
//! - Automated Tactical Sitrep + Quick-Callout placement + After-Action Review (AAR)
//! - ATAK/C2 bottom-right telemetry strip & Zen mode

use super::*;
use crate::store::HeatPalette;
use squadprob_core::acoustics::{self, SoundClass};
use squadprob_core::flags::{raas_narrowing_hint, raas_point_probabilities, ZoneProb};
use squadprob_core::fob_advisor::{self, Advice, AdvisorInputs, HabProxyRisk, ThreatRing};
use squadprob_core::montecarlo::{SimConfig, SimWorld};
use squadprob_core::mortar;
use squadprob_core::profile::{self, Profile, ProfileParams};
use squadprob_core::search::{self, SearchMap};
use squadprob_core::sitrep::{self, ParsedCallout, SitrepInput};
use squadprob_core::tactics::{
    self, bleeds_in, double_neutral, CaptureRace, CommanderAsset, Owner, RaceResult, Squad, TicketEstimate, TicketInputs,
};

pub(super) struct ExpState {
    pub mc_config: SimConfig,
    pub mc_runner: crate::plan_mc::McRunner,
    pub search_map: Option<SearchMap>,
    search_key: Option<(u64, i64, bool, u64)>,
    pub search_uav: bool,
    pub fob_advice: Option<Advice>,
    fob_key: Option<(u64, i64, u64)>,
    pub hab_risks: Vec<HabProxyRisk>,
    pub threat_rings: Vec<ThreatRing>,
    threat_key: Option<(u64, i64, u64)>,
    pub raas_probs: Vec<ZoneProb>,
    raas_key: Option<(u64, i64)>,
    pub armor_card: crate::armor_ui::ArmorCard,
    pub aar_panel: crate::aar_ui::AarPanel,
    pub zen_mode: bool,
    pub strike_asset: CommanderAsset,
    pub strike_enemy: bool,
    /// When set, the next map click places a Commander strike for (team, asset).
    pub pending_strike: Option<(u8, CommanderAsset)>,
    pub sound_class: SoundClass,
    pub sound_use_gap: bool,
    pub sound_gap_s: f32,
    profile_cache: Option<(u64, Profile)>,
    pub sitrep_copied: Option<std::time::Instant>,
}

impl Default for ExpState {
    fn default() -> Self {
        Self {
            mc_config: SimConfig::default(),
            mc_runner: crate::plan_mc::McRunner::default(),
            search_map: None,
            search_key: None,
            search_uav: false,
            fob_advice: None,
            fob_key: None,
            hab_risks: Vec::new(),
            threat_rings: Vec::new(),
            threat_key: None,
            raas_probs: Vec::new(),
            raas_key: None,
            armor_card: crate::armor_ui::ArmorCard::default(),
            aar_panel: crate::aar_ui::AarPanel::default(),
            zen_mode: false,
            strike_asset: CommanderAsset::Artillery,
            strike_enemy: true,
            pending_strike: None,
            sound_class: SoundClass::Rifle,
            sound_use_gap: false,
            sound_gap_s: 0.4,
            profile_cache: None,
            sitrep_copied: None,
        }
    }
}

impl Live {
    /// Handle a map click if waiting to place a Commander strike.
    pub(super) fn exp_strike_click(&mut self, w: (f32, f32)) -> bool {
        let Some((team, asset)) = self.exp.pending_strike.take() else { return false };
        let t = self.stamp_t();
        self.edit(|st, _| {
            st.commander.call(team, asset, t, w.0, w.1, 0.0);
        });
        let who = if team == self.session.my_team { "Friendly" } else { "Enemy" };
        self.notice = Some(format!("Logged {who} {} at {}.", asset.label(), style::grid_ref_sub(w.0, w.1)));
        true
    }

    /// Build an interpolated `Field` from the cached frames around `t` (zero heavy recompute).
    fn sampled_field(&self, t: f32) -> Option<squadprob_core::field::Field> {
        let (a, b, alpha) = self.cache.sample(t)?;
        let n = a.w * a.h;
        let mut expected = vec![0.0; n];
        let mut vehicles = vec![0.0; n];
        blend_into(&a, &b, alpha, &mut expected, &mut vehicles);
        let total = expected.iter().sum();
        Some(squadprob_core::field::Field {
            w: a.w,
            h: a.h,
            cell: self.data.grid.cell,
            t,
            intel: expected.clone(),
            expected,
            vehicles,
            total,
        })
    }

    /// Recompute cached v6.1 analytical layers only when their inputs change and only when visible.
    pub(super) fn update_exp_state(&mut self, ctx: &egui::Context, settings: &Settings) {
        let bucket = (self.view_t / 5.0).floor() as i64;
        let intel_open = self.tab == Some(layout::Tab::Intel);
        let flags_open = self.tab == Some(layout::Tab::Flags);

        // Poll streaming Monte Carlo results when Plan mode is active.
        if self.plan_view.is_some() || self.tab == Some(layout::Tab::Plan) {
            if self.exp.mc_runner.poll() {
                ctx.request_repaint();
            }
        }

        // RAAS per-point probabilities.
        if settings.show_raas_probs || flags_open || intel_open {
            let rk = (self.session.revision, bucket);
            if self.exp.raas_key != Some(rk) {
                let flags = self.flags_at(self.view_t);
                self.exp.raas_probs = raas_point_probabilities(&self.data.layer, &flags);
                self.exp.raas_key = Some(rk);
            }
        }

        let field = self.sampled_field(self.view_t);

        // Bayesian Search Map (POC/POD/POS & top-3 recon targets).
        if settings.show_recon_gaps || intel_open {
            let sk = (self.input_rev, bucket, self.exp.search_uav, self.sight_rev);
            if self.exp.search_key != Some(sk) {
                if let Some(f) = field.as_ref() {
                    let inp = search::Inputs {
                        grid: &self.data.grid,
                        cfg: &self.cfg,
                        field: f,
                        fob: &self.hunts,
                        fob_weight: if self.hunts.is_empty() { 0.0 } else { 0.35 },
                        sight: self.sight.as_deref(),
                        marks: &self.session.state.marks,
                        t: self.view_t,
                        uav: self.exp.search_uav,
                    };
                    self.exp.search_map = search::run(&inp);
                    self.exp.search_key = Some(sk);
                }
            }
        }

        // HAB proxy risks & ATAK threat rings.
        if settings.show_hab_proxy || settings.show_threat_rings || intel_open {
            let tk = (self.input_rev, bucket, self.sight_rev);
            if self.exp.threat_key != Some(tk) {
                let spacing = self.data.meta.fob_exclusion;
                self.exp.threat_rings = fob_advisor::threat_rings(&self.session.state.marks, self.view_t, spacing, self.sight.as_deref());
                self.exp.hab_risks = match field.as_ref() {
                    Some(f) => fob_advisor::hab_proxy_risks(&self.session.state.marks, self.view_t, f),
                    None => Vec::new(),
                };
                self.exp.threat_key = Some(tk);
            }
        }

        // Optimal Friendly FOB Placement Advisor.
        if settings.show_fob_advisor || intel_open {
            let fk = (self.input_rev, bucket, self.sight_rev);
            if self.exp.fob_key != Some(fk) {
                let flags = self.flags_at(self.view_t);
                let objs = fob_advisor::objectives(&self.data.layer, &flags, self.session.my_team);
                let spacing = self.data.meta.fob_exclusion;
                let g = &self.data.grid;
                let inp = AdvisorInputs {
                    layer: &self.data.layer,
                    width: self.data.meta.width,
                    height: self.data.meta.height,
                    my_team: self.session.my_team,
                    t: self.view_t,
                    marks: &self.session.state.marks,
                    fob_spacing: spacing,
                    objectives: &objs,
                    field: field.as_ref(),
                    roads: Some(&self.data.roads),
                    sight: self.sight.as_deref(),
                    exposure: None,
                    blocked: Some((&g.water, g.w, g.h, g.cell)),
                    walk: Some((&g.speed_inf, g.w, g.h, g.cell)),
                };
                self.exp.fob_advice = Some(fob_advisor::advise(&inp));
                self.exp.fob_key = Some(fk);
            }
        }
    }

    /// Start or restart the Monte Carlo deep run for the currently viewed plan.
    pub(super) fn trigger_plan_mc(&mut self, ctx: &egui::Context) {
        let Some(plan_id) = self.plan_view else { return };
        let Some(plan) = self.session.plans.get(plan_id).cloned() else { return };
        let key = crate::plan_mc::McKey {
            plan: plan.clone(),
            base_rev: self.base_rev,
            config: self.exp.mc_config,
        };
        let base = self.model_input();
        let roads = self.data.roads.clone();
        self.exp.mc_runner.ensure(ctx, key, move || SimWorld::from_model(&plan, &base, roads));
    }

    /// Monte Carlo deep run controls & streaming confidence bands inside the Plan tab.
    pub(super) fn exp_plan_mc_section(&mut self, ui: &mut egui::Ui) {
        let Some(plan_id) = self.plan_view else { return };
        let has_routed = self.session.plans.get(plan_id).is_some_and(|p| p.items.iter().any(|i| i.route.len() >= 2));
        ui.separator();
        ui.label(RichText::new("Monte Carlo deep run (estimate)").strong());
        if !has_routed {
            ui.label(RichText::new("Draw at least one unit route to run agent-based simulations.").size(11.0).color(style::TEXT_DIM));
            return;
        }
        let changed = crate::plan_mc::draw_mc_controls_and_results(ui, &mut self.exp.mc_config, &self.exp.mc_runner);
        ui.horizontal(|ui| {
            let running = self.exp.mc_runner.is_running();
            if ui.button(if running { "Restart deep run" } else { "Run Monte Carlo" }).clicked() || (changed && (running || self.exp.mc_runner.progress().is_some())) {
                self.trigger_plan_mc(ui.ctx());
            }
            if running && ui.button("Stop").clicked() {
                self.exp.mc_runner.stop();
            }
        });
    }

    /// Draw all v6.1 experimental overlays on the 2D map.
    pub(super) fn draw_exp_overlays_2d(&self, painter: &egui::Painter, rect: Rect, settings: &Settings) {
        let to_screen = |x: f32, y: f32| self.to_screen(rect, x, y);
        let at = |x: f32, y: f32| Some(to_screen(x, y));
        let line = |pts: &[(f32, f32)]| vec![pts.iter().map(|p| to_screen(p.0, p.1)).collect()];

        if settings.show_recon_gaps {
            if let Some(m) = &self.exp.search_map {
                crate::search_overlay::draw_search_2d(painter, m, to_screen);
            }
        }
        if settings.show_threat_rings && !self.exp.threat_rings.is_empty() {
            crate::threat_overlay::draw_threat_rings(painter, &self.exp.threat_rings, at);
        }
        if settings.show_hab_proxy && !self.exp.hab_risks.is_empty() {
            crate::threat_overlay::draw_hab_proxy_rings(painter, &self.exp.hab_risks, at);
        }
        if settings.show_fob_advisor {
            if let Some(adv) = &self.exp.fob_advice {
                crate::threat_overlay::draw_fob_advisor_spots(painter, adv, None, at);
            }
        }
        if settings.show_commander_strikes {
            let zones = self.session.state.commander.danger_zones(self.view_t);
            if !zones.is_empty() {
                crate::tactics_ui::draw_strikes_overlay(painter, &zones, self.session.my_team, self.view_t, at);
            }
        }
        if self.plan_view.is_some() {
            if let Some(prog) = self.exp.mc_runner.progress() {
                crate::plan_mc::draw_mc_confidence_bands(painter, prog, at, line);
            }
        }
        if settings.show_raas_probs && settings.show_flags && !self.exp.raas_probs.is_empty() {
            self.draw_raas_badges(painter, at);
        }
    }

    /// Draw all v6.1 experimental overlays in 3D view (2D/3D parity).
    pub(super) fn draw_exp_overlays_3d(&self, v3: &crate::view3d::View3d, painter: &egui::Painter, settings: &Settings) {
        let at = |x: f32, y: f32| v3.project(v3.on_ground(x, y, 1.8));
        let line = |pts: &[(f32, f32)]| Self::draped(v3, pts, false, 1.8);

        if settings.show_recon_gaps {
            if let Some(m) = &self.exp.search_map {
                crate::search_overlay::draw_search_3d(painter, m, at);
            }
        }
        if settings.show_threat_rings && !self.exp.threat_rings.is_empty() {
            crate::threat_overlay::draw_threat_rings(painter, &self.exp.threat_rings, at);
        }
        if settings.show_hab_proxy && !self.exp.hab_risks.is_empty() {
            crate::threat_overlay::draw_hab_proxy_rings(painter, &self.exp.hab_risks, at);
        }
        if settings.show_fob_advisor {
            if let Some(adv) = &self.exp.fob_advice {
                crate::threat_overlay::draw_fob_advisor_spots(painter, adv, None, at);
            }
        }
        if settings.show_commander_strikes {
            let zones = self.session.state.commander.danger_zones(self.view_t);
            if !zones.is_empty() {
                crate::tactics_ui::draw_strikes_overlay(painter, &zones, self.session.my_team, self.view_t, at);
            }
        }
        if self.plan_view.is_some() {
            if let Some(prog) = self.exp.mc_runner.progress() {
                crate::plan_mc::draw_mc_confidence_bands(painter, prog, at, line);
            }
        }
        if settings.show_raas_probs && settings.show_flags && !self.exp.raas_probs.is_empty() {
            self.draw_raas_badges(painter, at);
        }
    }

    fn draw_raas_badges(&self, painter: &egui::Painter, at: impl Fn(f32, f32) -> Option<Pos2>) {
        for zp in &self.exp.raas_probs {
            if zp.prob <= 0.01 || zp.prob >= 0.995 {
                continue;
            }
            let Some(p) = at(zp.x, zp.y) else { continue };
            let txt = format!("{:.0}%", zp.prob * 100.0);
            let col = if zp.prob >= 0.5 { style::ACTIVE } else { style::TEXT_DIM };
            style::label(painter, p + Vec2::new(0.0, 14.0), Align2::CENTER_TOP, &txt, 10.5, col);
        }
    }

    /// Compact ATAK/C2 bottom-right cursor telemetry strip.
    pub(super) fn draw_c2_telemetry_strip(&self, painter: &egui::Painter, rect: Rect, settings: &Settings) {
        if !settings.show_telemetry_strip {
            return;
        }
        let Some((x, y)) = self.hover_world else { return };
        let grid = style::grid_ref_sub(x, y);
        let elev = if self.data.has_heights {
            format!(" · {:.0} m", self.hover_elev)
        } else {
            String::new()
        };
        let slope = if self.data.has_heights {
            let g = &self.data.grid;
            let ci = ((x / g.cell).floor() as usize).min(g.w.saturating_sub(1));
            let cj = ((y / g.cell).floor() as usize).min(g.h.saturating_sub(1));
            let deg = g.slope.get(cj * g.w + ci).copied().unwrap_or(0.0).atan().to_degrees();
            format!(" · {deg:.0}°")
        } else {
            String::new()
        };
        let heat = self.exp_buf_at(x, y).map(|v| format!(" · est {v:.1}")).unwrap_or_default();
        let text = format!("{grid}{elev}{slope}{heat}");
        let font = egui::FontId::monospace(11.5);
        let galley = painter.layout_no_wrap(text, font, style::TEXT);
        let pad = Vec2::new(8.0, 4.0);
        let size = galley.size() + pad * 2.0;
        let bottom_offset = if self.show_3d { 24.0 } else { 12.0 };
        let pos = Pos2::new(rect.right() - size.x - 12.0, rect.bottom() - size.y - bottom_offset);
        let r = Rect::from_min_size(pos, size);
        painter.rect(r, 4.0, Color32::from_rgba_unmultiplied(16, 18, 20, 220), Stroke::new(1.0, Color32::from_white_alpha(32)), StrokeKind::Inside);
        painter.galley(pos + pad, galley, style::TEXT);
    }

    fn exp_buf_at(&self, x: f32, y: f32) -> Option<f32> {
        let (w, h) = self.heat_dims;
        if w == 0 || h == 0 || self.exp_buf.len() != w * h {
            return None;
        }
        let cell = self.data.grid.cell;
        let i = ((x / cell).floor() as usize).min(w - 1);
        let j = ((y / cell).floor() as usize).min(h - 1);
        let per_near = std::f32::consts::PI * coordtip::NEAR_R * coordtip::NEAR_R / (cell * cell);
        Some(self.exp_buf[j * w + i] * per_near)
    }

    /// Additional View panel controls for v6.1 overlays and heatmap palettes.
    pub(super) fn exp_view_section(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Heat palette");
            for p in HeatPalette::ALL {
                ui.selectable_value(&mut settings.heat_palette, p, p.label());
            }
        });
        ui.separator();
        ui.label(RichText::new("Tactical overlays (experimental)").strong());
        let has_field = self.cache.sample(self.view_t).is_some();
        ui.add_enabled(has_field, egui::Checkbox::new(&mut settings.show_recon_gaps, "Recon gaps & optimal search"))
            .on_hover_text("Bayesian search blind spots (POC/POD) and top 3 recon sectors")
            .on_disabled_hover_text("Waiting for the enemy presence model to finish.");
        let has_threats = !self.exp.threat_rings.is_empty();
        ui.add_enabled(has_threats, egui::Checkbox::new(&mut settings.show_threat_rings, "Hostile threat rings (WEZ)"))
            .on_hover_text("Weapon engagement and rule radii around marked enemy armour, TOWs, mortars, HABs and rallies")
            .on_disabled_hover_text("Mark an enemy vehicle, emplacement, HAB, FOB or rally to show threat rings.");
        let has_habs = self.session.state.marks.iter().any(|m| m.active_at(self.view_t) && (m.kind == MarkKind::Hab || (m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Hab))));
        ui.add_enabled(has_habs, egui::Checkbox::new(&mut settings.show_hab_proxy, "HAB overrun / proxy rings"))
            .on_hover_text("Estimated HAB proxy risk and 20 m / 50 m / 80 m overrun rings")
            .on_disabled_hover_text("Mark a friendly or enemy HAB to show overrun risk.");
        ui.checkbox(&mut settings.show_fob_advisor, "Friendly FOB advisor spots")
            .on_hover_text("Top 5 ranked friendly FOB positions near active objectives respecting 400 m spacing and main exclusions");
        ui.checkbox(&mut settings.show_commander_strikes, "Commander strike danger zones")
            .on_hover_text("Active and inbound artillery, creeping barrage and airstrike footprints");
        ui.checkbox(&mut settings.pin_commander_hud, "Pin Commander asset timers")
            .on_hover_text("Floating draggable HUD showing friendly and enemy Commander cooldowns");
        let has_raas = !self.exp.raas_probs.is_empty();
        ui.add_enabled(has_raas, egui::Checkbox::new(&mut settings.show_raas_probs, "RAAS next-flag probabilities"))
            .on_hover_text("Show exact lane-based percentage odds on unconfirmed capture zones")
            .on_disabled_hover_text("No unconfirmed multi-lane RAAS points left on this layer.");
        ui.checkbox(&mut settings.show_telemetry_strip, "C2 cursor telemetry strip")
            .on_hover_text("Compact bottom-right strip showing grid, elevation, slope and estimated enemy density");
        ui.checkbox(&mut self.exp.zen_mode, "Zen mode (hide floating panels)")
            .on_hover_text("Collapse side panels and mark bar to maximize map visibility");
    }

    /// Experimental Intel tab sections: Sitrep, Bayesian Search, FOB Advisor, Commander & Tickets, Armor Ref, AAR.
    pub(super) fn exp_intel_sections(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        // 1. Tactical Sitrep
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Tactical sitrep").strong()).id_salt("exp-sitrep").default_open(true).show(ui, |ui| {
            let flags = self.flags_at(self.view_t);
            let field = self.sampled_field(self.view_t);
            let fob_spots: Vec<squadprob_core::fobhunt::Spot> = self.hunts.iter().flat_map(|h| h.spots.iter().cloned()).collect();
            let enemy_roster: Vec<Vehicle> = self.enemy_vehicles.values().cloned().collect();
            let board_rows = if enemy_roster.is_empty() {
                None
            } else {
                Some(squadprob_core::vehicles::board(&enemy_roster, self.session.enemy_team(), &self.session.state.losses, &self.session.state.marks, self.view_t, &self.cfg))
            };
            let rep = sitrep::generate_sitrep(&SitrepInput {
                layer: &self.data.layer,
                flags: &flags,
                my_team: self.session.my_team,
                t: self.view_t,
                field: field.as_ref(),
                fob_spots: &fob_spots,
                armor: board_rows.as_deref(),
            });
            for line in &rep.lines {
                ui.label(RichText::new(line).size(11.5));
            }
            ui.horizontal(|ui| {
                if ui.button("Copy sitrep").clicked() {
                    ui.ctx().copy_text(rep.text());
                    self.exp.sitrep_copied = Some(std::time::Instant::now());
                }
                if self.exp.sitrep_copied.is_some_and(|t| t.elapsed().as_secs_f32() < 2.5) {
                    ui.label(RichText::new("Copied").size(11.0).color(style::CLEARED));
                }
            });
        });

        // 2. Bayesian Search Coverage (POC/POD)
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Bayesian search coverage").strong()).id_salt("exp-search").default_open(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut settings.show_recon_gaps, "Show on map");
                ui.selectable_value(&mut self.exp.search_uav, false, "On foot");
                ui.selectable_value(&mut self.exp.search_uav, true, "UAV");
            });
            if let Some((x, y)) = crate::search_overlay::search_intel_section(ui, self.exp.search_map.as_ref()) {
                self.go_to(x, y);
            }
        });

        // 3. Friendly FOB Placement Advisor & HAB Overrun
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Friendly FOB advisor & HAB risk").strong()).id_salt("exp-fob-advisor").default_open(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut settings.show_fob_advisor, "Show spots");
                ui.checkbox(&mut settings.show_hab_proxy, "HAB proxy");
                ui.checkbox(&mut settings.show_threat_rings, "Threat rings");
            });
            if let Some((x, y)) = crate::threat_overlay::fob_advisor_section(ui, self.exp.fob_advice.as_ref(), &self.exp.hab_risks, false) {
                self.go_to(x, y);
            }
        });

        // 4. Tickets, Capture Races & Commander Asset Tracker
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Tickets & Commander assets").strong()).id_salt("exp-tactics").default_open(false).show(ui, |ui| {
            let enemy_roster: Vec<Vehicle> = self.enemy_vehicles.values().cloned().collect();
            let rosters = if self.session.my_team == 1 {
                [self.my_vehicles.as_slice(), enemy_roster.as_slice()]
            } else {
                [enemy_roster.as_slice(), self.my_vehicles.as_slice()]
            };
            let est = TicketEstimate::compute(
                &TicketInputs {
                    session: &self.session,
                    layer: Some(&self.data.layer),
                    rosters,
                    start: [300.0, 300.0],
                    bleeds: bleeds_in(&self.data.layer.gamemode),
                },
                self.view_t,
            );
            let (races, dbl) = self.exp_capture_races();
            crate::tactics_ui::tactics_intel_section(ui, &est, &races, dbl.as_ref());
            ui.separator();
            ui.horizontal(|ui| {
                ui.checkbox(&mut settings.pin_commander_hud, "Pin HUD");
                ui.checkbox(&mut settings.show_commander_strikes, "Danger zones");
            });
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.exp.strike_enemy, true, "Enemy");
                ui.selectable_value(&mut self.exp.strike_enemy, false, "Friendly");
                egui::ComboBox::from_id_salt("cmd-asset").width(120.0).selected_text(self.exp.strike_asset.label()).show_ui(ui, |ui| {
                    for a in CommanderAsset::ALL {
                        ui.selectable_value(&mut self.exp.strike_asset, a, a.label());
                    }
                });
            });
            let team = if self.exp.strike_enemy { self.session.enemy_team() } else { self.session.my_team };
            ui.horizontal(|ui| {
                let armed = self.exp.pending_strike.is_some();
                if ui.selectable_label(armed, if armed { "Click map to place strike..." } else { "Log strike on map" }).clicked() {
                    self.exp.pending_strike = if armed { None } else { Some((team, self.exp.strike_asset)) };
                }
                if ui.small_button("Log timer only").clicked() {
                    let t = self.stamp_t();
                    let asset = self.exp.strike_asset;
                    self.edit(|st, _| {
                        st.commander.call(team, asset, t, 0.0, 0.0, 0.0);
                    });
                }
            });
        });

        // 5. Squad Armor & Anti-Tank Penetration Reference
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Armor & AT penetration").strong()).id_salt("exp-armor").default_open(false).show(ui, |ui| {
            self.exp.armor_card.ui(ui);
        });

        // 6. After-Action Review (AAR) Timeline
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("After-action review (AAR)").strong()).id_salt("exp-aar").default_open(false).show(ui, |ui| {
            let resp = self.exp.aar_panel.ui(ui, &self.session, &self.data.layer, Some(self.view_t), Some(self.view_t));
            if let Some(t) = resp.scrub {
                self.view_t = t;
                self.follow = false;
                self.playing = false;
            }
            if let Some((x, y)) = resp.jump {
                self.go_to(x, y);
            }
        });
    }

    fn exp_capture_races(&self) -> (Vec<(String, RaceResult)>, Option<tactics::DoubleNeutral>) {
        let flags = self.flags_at(self.view_t);
        let t = self.view_t;
        let ours: Vec<Squad> = self.session.state.marks.iter()
            .filter(|m| m.active_at(t) && m.kind == MarkKind::Friendly && m.friendly.is_some_and(|f| f.moves()))
            .map(|m| Squad { x: m.x, y: m.y, speed: if m.friendly == Some(FriendlyKind::Vehicle) { self.cfg.drive_speed } else { self.cfg.foot_speed }, players: m.alive(t) })
            .collect();
        let theirs: Vec<Squad> = self.session.state.marks.iter()
            .filter(|m| m.active_at(t) && matches!(m.kind, MarkKind::Seen | MarkKind::Vehicle | MarkKind::Sound))
            .map(|m| Squad { x: m.x, y: m.y, speed: if m.kind == MarkKind::Vehicle { self.cfg.drive_speed } else { self.cfg.foot_speed }, players: m.alive(t) })
            .collect();
        let mut races = Vec::new();
        let mut best_our_attack: Option<f32> = None;
        let mut best_enemy_attack: Option<f32> = None;
        for z in self.zones(&flags).into_iter().filter(|z| z.open && matches!(z.state, FlagState::Active | FlagState::Neutral | FlagState::ConfirmedNeutral)) {
            let p = &self.data.layer.slots[z.slot].points[z.point];
            let fe = tactics::side_eta(&ours, (p.x, p.y));
            let ee = tactics::side_eta(&theirs, (p.x, p.y));
            if fe.is_none() && ee.is_none() {
                continue;
            }
            let race = CaptureRace {
                owner: Owner::Neutral,
                friendly_eta: fe.map(|v| v.0),
                enemy_eta: ee.map(|v| v.0),
                friendly_players: fe.map_or(0, |v| v.1),
                enemy_players: ee.map_or(0, |v| v.1),
            };
            if let Some((e, _)) = fe {
                best_our_attack = Some(best_our_attack.map_or(e, |b| b.min(e)));
            }
            if let Some((e, _)) = ee {
                best_enemy_attack = Some(best_enemy_attack.map_or(e, |b| b.min(e)));
            }
            races.push((p.name.clone(), race.evaluate()));
            if races.len() >= 3 {
                break;
            }
        }
        let dbl = if best_our_attack.is_some() && best_enemy_attack.is_some() {
            Some(double_neutral(best_our_attack, best_enemy_attack))
        } else {
            None
        };
        (races, dbl)
    }

    /// RAAS per-point probabilities and narrowing hints in the Flags panel.
    pub(super) fn exp_flags_raas_section(&self, ui: &mut egui::Ui) {
        if self.exp.raas_probs.is_empty() {
            return;
        }
        let flags = self.flags_at(self.view_t);
        ui.separator();
        ui.label(RichText::new("RAAS zone odds (estimate)").size(11.0).strong());
        for zp in self.exp.raas_probs.iter().take(8) {
            let hint = raas_narrowing_hint(&self.data.layer, &flags, &zp.key)
                .map(|h| format!(" ({} -> {} lanes)", h.lanes_before, h.lanes_after))
                .unwrap_or_default();
            ui.label(RichText::new(format!("  {}  {:.0}%{hint}", zp.name, zp.prob * 100.0)).size(11.5).color(if zp.prob >= 0.5 { style::ACTIVE } else { style::TEXT_DIM }));
        }
    }

    /// Terrain elevation & LOS cross-section profile chart for a polyline (Route or Bearing).
    pub(super) fn exp_profile_widget(&mut self, ui: &mut egui::Ui, pts: &[(f32, f32)], cache_key: u64) {
        if pts.len() < 2 {
            return;
        }
        let Some((surf, srev)) = self.exposure.surface() else { return };
        let key = cache_key.wrapping_mul(31).wrapping_add(srev);
        if self.exp.profile_cache.as_ref().is_none_or(|(k, _)| *k != key) {
            let prof = profile::sample_elevation_profile(&surf, pts, &ProfileParams::default());
            self.exp.profile_cache = Some((key, prof));
        }
        if let Some((_, prof)) = &self.exp.profile_cache {
            ui.separator();
            ui.label(RichText::new("Elevation & line of sight").size(11.5).strong());
            crate::profile_ui::profile_chart(ui, prof, Vec2::new(ui.available_width().max(180.0), 110.0));
        }
    }

    /// Acoustic gunfire distance estimator inside Sound mark details card.
    pub(super) fn exp_sound_acoustics_ui(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label(RichText::new("Sound distance (estimate)").size(11.5).strong());
        egui::ComboBox::from_id_salt("sound-class").selected_text(self.exp.sound_class.label()).show_ui(ui, |ui| {
            for c in SoundClass::ALL {
                ui.selectable_value(&mut self.exp.sound_class, c, c.label());
            }
        });
        if self.exp.sound_class.speeds().is_some() {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.exp.sound_use_gap, "Crack-thump gap (s)");
                if self.exp.sound_use_gap {
                    ui.add(egui::DragValue::new(&mut self.exp.sound_gap_s).speed(0.05).range(0.05..=5.0).suffix(" s"));
                }
            });
        }
        let gap = (self.exp.sound_use_gap && self.exp.sound_class.speeds().is_some()).then_some(self.exp.sound_gap_s);
        let est = acoustics::estimate(self.exp.sound_class, gap);
        ui.label(RichText::new(format!("Likely ~{:.0} m ({:.0}–{:.0} m)", est.likely, est.min, est.max)).size(11.5).color(style::ACTIVE));
    }

    /// Mortar CEP dispersion, radii and 3-shot walking bracketing salvo table inside mortar panel.
    pub(super) fn exp_mortar_bracketing_ui(&self, ui: &mut egui::Ui, weapon_name: &str, range: f32, dh: f32, v: f32, mils: f32) {
        let wpn = mortar::weapon(weapon_name);
        let theta = mils / mortar::MILS_PER_RAD;
        if let Some(disp) = mortar::dispersion_ellipse(&wpn, v, theta, range, dh) {
            let rad = mortar::radii(&wpn);
            ui.label(RichText::new(format!(
                "CEP50 {:.0} m · R95 {:.0} m · lethal {:.0} m / suppress {:.0} m",
                disp.cep_50_m, disp.r95_m, rad.lethal_m, rad.suppression_m
            )).size(11.0).color(style::TEXT_DIM));
        }
        let salvo = mortar::bracketing_salvo(&wpn, range, dh, 25.0);
        if !salvo.three.is_empty() {
            egui::CollapsingHeader::new(RichText::new("Bracketing salvo (±25 m)").size(11.5)).id_salt("mortar-salvo").default_open(false).show(ui, |ui| {
                egui::Grid::new("mortar-salvo-grid").striped(true).spacing(Vec2::new(8.0, 2.0)).show(ui, |ui| {
                    ui.label(RichText::new("Offset").size(10.5).color(style::TEXT_DIM));
                    ui.label(RichText::new("Elev").size(10.5).color(style::TEXT_DIM));
                    ui.label(RichText::new("ToF").size(10.5).color(style::TEXT_DIM));
                    ui.end_row();
                    let deg = wpn.unit == mortar::AimUnit::Degrees;
                    for s in &salvo.three {
                        ui.label(RichText::new(format!("{:+.0} m", s.offset_m)).size(11.0));
                        let elev = if deg {
                            s.degrees.map(|d| format!("{d:.1}°"))
                        } else {
                            s.mils.map(|m| format!("{m:.0} mil"))
                        }.unwrap_or_else(|| "–".into());
                        ui.label(RichText::new(elev).size(11.0).monospace());
                        let tof = s.flight_s.map(|t| format!("{t:.1}s")).unwrap_or_else(|| "–".into());
                        ui.label(RichText::new(tof).size(11.0));
                        ui.end_row();
                    }
                });
            });
        }
    }

    /// Place a mark immediately from a natural-language Ctrl+K callout (e.g. "btr C4-5 nw").
    pub(super) fn apply_callout(&mut self, c: ParsedCallout) {
        let radius = (c.kind == MarkKind::Cleared).then_some(c.radius_m);
        let heading = c.heading_rad.map(|h| (h, 2.5));
        let id = self.place(c.kind, c.x, c.y, heading, radius);
        let count = c.count.max(1);
        let vclass = c.vclass;
        let deployable = c.deployable;
        let label = c.vehicle_or_weapon_hint;
        self.edit(|st, _| {
            if let Some(m) = st.marks.iter_mut().find(|m| m.id == id) {
                m.count = count;
                if vclass.is_some() {
                    m.vclass = vclass;
                }
                if deployable.is_some() {
                    m.deployable = deployable;
                }
                if let Some(hint) = label {
                    m.label = hint;
                }
            }
        });
        self.selected = Some(id);
        self.go_to(c.x, c.y);
        self.notice = Some(c.summary);
    }
}
