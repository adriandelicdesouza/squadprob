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
//! - Opening rollout meet-line (#419) and hull-down defilade (#420)
//! - The key to the estimate circles when two or more kinds are on the map (#424)
//!
//! Speed (#423): the search map, the threat and HAB rings and the FOB advisor are worked out on other
//! threads, each only when its inputs change, and the presence field they share is blended only then.
//! The Intel panel's readouts are kept until the model's input, the match or the 5 s bucket moves.

use super::*;
use crate::assets::Job;
use crate::defilade_overlay::{self, DefiladeKey, DefiladeOverlay, Threat};
use crate::rollout_overlay::{self, RolloutKey, RolloutOverlay};
use crate::search_overlay::{self, CircleLegendItem};
use squadprob_core::acoustics::{self, SoundClass};
use squadprob_core::field::Field;
use squadprob_core::flags::{raas_narrowing_hint, raas_point_probabilities, raas_probe_targets, ScoutProbe, ZoneProb};
use squadprob_core::fob_advisor::{self, Advice, AdvisorInputs, HabProxyRisk, RallyBurnRisk, RallyPocket, ThreatRing};
use squadprob_core::montecarlo::{SimConfig, SimWorld};
use squadprob_core::mortar;
use squadprob_core::profile::{self, Profile, ProfileParams};
use squadprob_core::rollout::{FlagRollout, RolloutMode};
use squadprob_core::search::{self, SearchMap};
use squadprob_core::session::Bearing;
use squadprob_core::sitrep::{self, ParsedCallout, Sitrep, SitrepInput};
use squadprob_core::stats::StatEntry;
use squadprob_core::tactics::{
    self, bleeds_in, double_neutral, ActiveFlagInput, CaptureRace, CommanderAsset, EndgameForecast, ForecastInputs, Owner, RaceResult, Squad,
    TicketEstimate, TicketInputs,
};

/// A result worked out on another thread, and the inputs it was worked out for (#423).
pub(super) struct Bg<K, T> {
    key: Option<K>,
    job: Option<(K, Job<T>)>,
}

impl<K, T> Default for Bg<K, T> {
    fn default() -> Self {
        Bg { key: None, job: None }
    }
}

impl<K: Copy + PartialEq, T: Send + 'static> Bg<K, T> {
    /// A result that just landed. Its inputs may have moved on meanwhile: `due` then starts the next.
    pub(super) fn landed(&mut self) -> Option<T> {
        let (k, job) = self.job.as_mut()?;
        let r = job.take()?;
        let k = *k;
        self.job = None;
        self.key = Some(k);
        r.ok()
    }

    /// Whether to start work for `want`: what we have is for other inputs, and nothing is running.
    pub(super) fn due(&self, want: K) -> bool {
        self.key != Some(want) && self.job.is_none()
    }

    pub(super) fn start(&mut self, want: K, name: &str, ctx: &egui::Context, f: impl FnOnce() -> Result<T, String> + Send + 'static) {
        self.job = Some((want, Job::spawn(name, ctx, f)));
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
}

/// Input revision, 5 s bucket, UAV or on foot, sight revision, frame cache version.
type SearchKey = (u64, i64, bool, u64, u64);
/// Input revision, 5 s bucket, sight revision, frame cache version.
type RingKey = (u64, i64, u64, u64);
/// Input revision, match revision (flags/marks), 5 s bucket, sight revision, frame cache version (#433).
type FobKey = (u64, u64, i64, u64, u64);
/// Match revision (flags/marks), 5 s bucket, sight surface revision (#461).
type LzKey = (u64, i64, u64);
/// Input revision, match revision, 5 s bucket, frame cache version.
type IntelKey = (u64, u64, i64, u64);

/// The Intel panel's readouts, worked out once per `IntelKey` (#423).
pub(super) struct IntelReadouts {
    sitrep: Sitrep,
    tickets: TicketEstimate,
    races: Vec<(String, RaceResult)>,
    double: Option<tactics::DoubleNeutral>,
    forecast: EndgameForecast,
}

/// Where the defilade map's threat comes from (#420).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum DefSource {
    /// The enemy vehicle or TOW last selected.
    #[default]
    Selected,
    /// A placed exposure point, with the threat kind picked by hand.
    Exposure,
}

/// The threat a mark can stand for on the defilade map: an enemy vehicle is a tank, an enemy TOW an ATGM.
pub(super) fn defilade_threat_of(m: &Mark) -> Option<Threat> {
    match m.kind {
        MarkKind::Vehicle => Some(Threat::Tank),
        MarkKind::Weapon if m.deployable == Some(DeployableKind::Tow) => Some(Threat::Atgm),
        _ => None,
    }
}

pub(super) struct ExpState {
    pub mc_config: SimConfig,
    pub mc_runner: crate::plan_mc::McRunner,
    pub search_map: Option<SearchMap>,
    search: Bg<SearchKey, Option<SearchMap>>,
    /// Moves whenever `search_map` does, for the textures made from it.
    search_rev: u64,
    search_tex: search_overlay::SearchTexture,
    search_coarse: Option<(u64, search_overlay::Coarse)>,
    pub search_uav: bool,
    pub fob_advice: Option<Advice>,
    fob: Bg<FobKey, Advice>,
    /// Helicopter landing zones (#461), and whether any enemy AA mark was in play when they were worked out.
    pub heli_lz: Vec<squadprob_core::heli_lz::Lz>,
    pub heli_guns: bool,
    heli: Bg<LzKey, (Vec<squadprob_core::heli_lz::Lz>, bool)>,
    pub hab_risks: Vec<HabProxyRisk>,
    pub threat_rings: Vec<ThreatRing>,
    pub rally_risks: Vec<RallyBurnRisk>,
    threats: Bg<RingKey, (Vec<ThreatRing>, Vec<HabProxyRisk>, Vec<RallyBurnRisk>)>,
    pub rally_pockets: Vec<RallyPocket>,
    rally: Bg<FobKey, Vec<RallyPocket>>,
    pub raas_probs: Vec<ZoneProb>,
    /// Best places to scout to narrow the RAAS lanes, best first.
    pub raas_probes: Vec<ScoutProbe>,
    raas_key: Option<(u64, i64)>,
    intel: Option<(IntelKey, IntelReadouts)>,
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
    /// The opening rollout map (#419) and its capture zone list.
    pub rollout: RolloutOverlay,
    /// The scrim playbook (#491): the played matches on this layer and what they add up to.
    pub playbook: crate::playbook_ui::PlaybookState,
    rollout_flags: Option<((u64, u64, i64), Vec<FlagRollout>)>,
    /// The hull-down defilade map (#420), and where its threat comes from.
    pub defilade: DefiladeOverlay,
    pub defilade_src: DefSource,
    /// The enemy vehicle or TOW mark it was last pointed at.
    pub defilade_mark: Option<MarkId>,
    /// The exposure point it uses, and the threat kind there.
    pub defilade_point: usize,
    pub defilade_threat: Threat,
    pub defilade_range: f32,
    /// Why there is no defilade map, while it is switched on.
    pub defilade_why: Option<&'static str>,
    /// The mortar's flightpath spread (#430), kept until the shot or the sight surface changes.
    pub cone: Option<(super::mortar_overlay::ConeKey, Option<mortar::FlightCone>)>,
    /// The counter-battery origin bands of the active Impact marks (#506), kept until a mark or its clues change.
    pub cb: Option<(super::mortar_overlay::CbKey, Vec<super::mortar_overlay::CbEntry>)>,
}

impl Default for ExpState {
    fn default() -> Self {
        Self {
            mc_config: SimConfig::default(),
            mc_runner: crate::plan_mc::McRunner::default(),
            search_map: None,
            search: Bg::default(),
            search_rev: 0,
            search_tex: Default::default(),
            search_coarse: None,
            search_uav: false,
            fob_advice: None,
            fob: Bg::default(),
            heli_lz: Vec::new(),
            heli_guns: false,
            heli: Bg::default(),
            hab_risks: Vec::new(),
            threat_rings: Vec::new(),
            rally_risks: Vec::new(),
            threats: Bg::default(),
            rally_pockets: Vec::new(),
            rally: Bg::default(),
            raas_probs: Vec::new(),
            raas_probes: Vec::new(),
            raas_key: None,
            intel: None,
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
            rollout: RolloutOverlay::default(),
            playbook: Default::default(),
            rollout_flags: None,
            defilade: DefiladeOverlay::default(),
            defilade_src: DefSource::default(),
            defilade_mark: None,
            defilade_point: 0,
            defilade_threat: Threat::default(),
            defilade_range: 1200.0,
            defilade_why: None,
            cone: None,
            cb: None,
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

    /// Build an interpolated `Field` from the cached frames around `t`. It allocates the whole grid
    /// twice, so it is only called when a result that needs it is out of date (#423).
    pub(super) fn sampled_field(&self, t: f32) -> Option<Field> {
        let (a, b, alpha) = self.cache.sample(t)?;
        let n = a.w * a.h;
        let mut expected = vec![0.0; n];
        let mut vehicles = vec![0.0; n];
        blend_into(&a, &b, alpha, &mut expected, &mut vehicles);
        let total = expected.iter().sum();
        Some(Field {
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

    /// Bring the v6.1 layers up to date: collect what the background threads finished, and start work
    /// only for layers on show whose inputs changed. Cheap when nothing did: a few key compares.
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
        let view_open = self.tab == Some(layout::Tab::View);
        if settings.show_raas_probs || settings.show_raas_probes || flags_open || intel_open || view_open {
            let rk = (self.session.revision, bucket);
            if self.exp.raas_key != Some(rk) {
                let flags = self.flags_at(self.view_t);
                self.exp.raas_probs = raas_point_probabilities(&self.data.layer, &flags);
                // scout from our own main; a walking-to-driving pace of 6 m/s
                let my = self.session.my_team;
                let from = self.data.layer.slots.iter().find(|s| s.team == Some(my)).map(|s| (s.x, s.y));
                self.exp.raas_probes = raas_probe_targets(&self.data.layer, &flags, from, 6.0);
                self.exp.raas_key = Some(rk);
            }
        }

        // what the threads finished since the last frame
        if let Some(m) = self.exp.search.landed() {
            self.exp.search_map = m;
            self.exp.search_rev += 1;
        }
        if let Some((rings, habs, rallies)) = self.exp.threats.landed() {
            self.exp.threat_rings = rings;
            self.exp.hab_risks = habs;
            self.exp.rally_risks = rallies;
        }
        if let Some(p) = self.exp.rally.landed() {
            self.exp.rally_pockets = p;
        }
        if let Some(a) = self.exp.fob.landed() {
            self.exp.fob_advice = Some(a);
        }

        let cache_ver = self.cache.version();
        let want_search = (settings.show_recon_gaps || intel_open).then_some((self.input_rev, bucket, self.exp.search_uav, self.sight_rev, cache_ver));
        let rally_armed = self.tool == Tool::Place(MarkKind::Rally) || (self.tool == Tool::Place(MarkKind::Friendly) && self.friendly_kind == FriendlyKind::Rally);
        let rally_open = settings.show_rally_advisor || intel_open || view_open || rally_armed;
        let fob_key = (self.input_rev, self.session.revision, bucket, self.sight_rev, cache_ver);
        let want_rally = rally_open.then_some(fob_key);
        let rally_due = want_rally.filter(|k| self.exp.rally.due(*k));
        let want_rings = (settings.show_hab_proxy || settings.show_threat_rings || rally_open || intel_open).then_some((self.input_rev, bucket, self.sight_rev, cache_ver));
        let want_fob = (settings.show_fob_advisor || intel_open).then_some(fob_key);
        let search_due = want_search.filter(|k| self.exp.search.due(*k));
        let rings_due = want_rings.filter(|k| self.exp.threats.due(*k));
        let fob_due = want_fob.filter(|k| self.exp.fob.due(*k));
        if search_due.is_some() || rings_due.is_some() || fob_due.is_some() || rally_due.is_some() {
            // the one blend of the presence field all three share
            let field = self.sampled_field(self.view_t).map(Arc::new);
            let t = self.view_t;
            let marks = Arc::new(self.session.state.marks.clone());
            let sight = self.sight.clone();
            let spacing = self.data.meta.fob_exclusion;
            if let (Some(k), Some(f)) = (search_due, field.clone()) {
                // the search needs the field: without one it waits for the model's first frames
                let (grid, cfg, hunts, marks, sight, uav) = (self.data.grid.clone(), self.cfg, self.hunts.clone(), marks.clone(), sight.clone(), self.exp.search_uav);
                self.exp.search.start(k, "search-map", ctx, move || {
                    let inp = search::Inputs {
                        grid: &grid,
                        cfg: &cfg,
                        field: &f,
                        fob: &hunts,
                        fob_weight: if hunts.is_empty() { 0.0 } else { 0.35 },
                        sight: sight.as_deref(),
                        marks: &marks,
                        t,
                        uav,
                    };
                    Ok(search::run(&inp))
                });
            }
            if let Some(k) = rings_due {
                let (marks, sight, f) = (marks.clone(), sight.clone(), field.clone());
                self.exp.threats.start(k, "threat-rings", ctx, move || {
                    let rings = fob_advisor::threat_rings(&marks, t, spacing, sight.as_deref());
                    let habs = f.as_ref().map(|f| fob_advisor::hab_proxy_risks(&marks, t, f)).unwrap_or_default();
                    let rallies = f.as_ref().map(|f| fob_advisor::rally_burn_risks(&marks, t, f)).unwrap_or_default();
                    Ok((rings, habs, rallies))
                });
            }
            if let Some(k) = fob_due {
                let flags = self.flags_at(t);
                let objs = fob_advisor::objectives(&self.data.layer, &flags, self.session.my_team);
                let (layer, roads, grid, f) = (self.data.layer.clone(), self.data.roads.clone(), self.data.grid.clone(), field.clone());
                let (width, height, my_team) = (self.data.meta.width, self.data.meta.height, self.session.my_team);
                let (marks, sight) = (marks.clone(), sight.clone());
                self.exp.fob.start(k, "fob-advisor", ctx, move || {
                    let g = &*grid;
                    let inp = AdvisorInputs {
                        layer: &layer,
                        width,
                        height,
                        my_team,
                        t,
                        marks: &marks,
                        fob_spacing: spacing,
                        objectives: &objs,
                        field: f.as_deref(),
                        roads: Some(&*roads),
                        sight: sight.as_deref(),
                        exposure: None,
                        blocked: Some((&g.water, g.w, g.h, g.cell)),
                        walk: Some((&g.speed_inf, g.w, g.h, g.cell)),
                        grid: None,
                    };
                    Ok(fob_advisor::advise(&inp))
                });
            }
            if let Some(k) = rally_due {
                let flags = self.flags_at(t);
                let objs = fob_advisor::objectives(&self.data.layer, &flags, self.session.my_team);
                let (layer, roads, grid, f) = (self.data.layer.clone(), self.data.roads.clone(), self.data.grid.clone(), field.clone());
                let (width, height, my_team) = (self.data.meta.width, self.data.meta.height, self.session.my_team);
                self.exp.rally.start(k, "rally-pockets", ctx, move || {
                    let g = &*grid;
                    let inp = AdvisorInputs {
                        layer: &layer,
                        width,
                        height,
                        my_team,
                        t,
                        marks: &marks,
                        fob_spacing: spacing,
                        objectives: &objs,
                        field: f.as_deref(),
                        roads: Some(&*roads),
                        sight: sight.as_deref(),
                        exposure: None,
                        blocked: Some((&g.water, g.w, g.h, g.cell)),
                        walk: Some((&g.speed_inf, g.w, g.h, g.cell)),
                        grid: Some(g),
                    };
                    Ok(fob_advisor::rally_pockets(&inp))
                });
            }
        }

        self.update_heli_lz(ctx, settings, bucket);
        // the opening rollout map (#419): its own background job, only when the mode or side changes
        let want = settings.show_rollout.then(|| RolloutKey::new(self.session.my_team, rollout_overlay::mode_of(settings.rollout_mode), 0.0, 0.0, 0));
        self.exp.rollout.sync(ctx, &self.data.grid, &self.data.layer, want);
        self.update_defilade(ctx, settings);
        self.update_mortar_cone(settings);
        self.update_counter_battery(settings);
        // the scrim playbook (#491): the matches are read in the background, the sum reworked only on a change
        self.exp.playbook.sync(ctx, &self.session.layer, &self.data.layer, self.session.my_team, settings.show_playbook || intel_open);
    }

    /// Let the playbook read the saved matches.
    pub fn set_paths(&mut self, paths: &crate::store::Paths) {
        self.exp.playbook.paths = Some(paths.clone());
    }

    /// The helicopter landing zones (#461): worked out on a background thread, and again only when the
    /// flags or marks, the 5 s bucket or the sight surface change.
    fn update_heli_lz(&mut self, ctx: &egui::Context, settings: &Settings, bucket: i64) {
        if let Some((lzs, guns)) = self.exp.heli.landed() {
            self.exp.heli_lz = lzs;
            self.exp.heli_guns = guns;
        }
        if !settings.show_heli_lz {
            return;
        }
        let Some((surface, rev)) = self.sight_surface_rev() else { return };
        let key = (self.session.revision, bucket, rev);
        if !self.exp.heli.due(key) {
            return;
        }
        let t = self.view_t;
        let flags = self.flags_at(t);
        let objectives: Vec<(f32, f32)> = fob_advisor::objectives(&self.data.layer, &flags, self.session.my_team).iter().map(|o| (o.x, o.y)).collect();
        let mut friendly: Vec<(f32, f32)> = self.session.state.marks.iter().filter(|m| m.kind == MarkKind::Friendly && m.active_at(t)).map(|m| (m.x, m.y)).collect();
        friendly.extend(self.data.layer.main_of(self.session.my_team).map(|m| (m.x, m.y)));
        let guns: Vec<(f32, f32)> = self.session.state.marks.iter().filter(|m| m.kind == MarkKind::Weapon && m.deployable == Some(DeployableKind::AntiAir) && m.active_at(t)).map(|m| (m.x, m.y)).collect();
        let inp = crate::heli_lz_overlay::Inputs { surface, grid: self.data.grid.clone(), objectives, friendly, guns };
        self.exp.heli.start(key, "heli-lz", ctx, move || Ok((crate::heli_lz_overlay::work(&inp), !inp.guns.is_empty())));
    }

    /// The defilade map (#420): pointed at the selected enemy vehicle or TOW, or at an exposure point,
    /// and worked out over the 3D scene's sight surface in the background.
    fn update_defilade(&mut self, ctx: &egui::Context, settings: &Settings) {
        if let Some(m) = self.selected.and_then(|id| self.session.mark(id)).filter(|m| defilade_threat_of(m).is_some()) {
            self.exp.defilade_mark = Some(m.id);
        }
        if !settings.show_defilade {
            self.exp.defilade.clear();
            self.exp.defilade_why = None;
            return;
        }
        let target = match self.exp.defilade_src {
            DefSource::Selected => self
                .exp
                .defilade_mark
                .and_then(|id| self.session.mark(id))
                .filter(|m| m.active_at(self.view_t))
                .and_then(|m| defilade_threat_of(m).map(|t| ((m.x, m.y), t))),
            DefSource::Exposure => {
                let pts = &self.session.state.exposure_points;
                pts.get(self.exp.defilade_point.min(pts.len().saturating_sub(1))).map(|p| (*p, self.exp.defilade_threat))
            }
        };
        match (target, self.exposure.surface()) {
            (None, _) => {
                self.exp.defilade.clear();
                self.exp.defilade_why = Some(match self.exp.defilade_src {
                    DefSource::Selected => "Select an enemy vehicle or TOW mark, or use an exposure point",
                    DefSource::Exposure => "Place an exposure point first",
                });
            }
            (Some(_), None) => self.exp.defilade_why = Some("Waiting for the 3D scene's ground and buildings"),
            (Some((at, threat)), Some((s, rev))) => {
                self.exp.defilade.threat = threat;
                self.exp.defilade.sync(ctx, &s, Some(DefiladeKey::new(at, threat, self.exp.defilade_range, rev)));
                self.exp.defilade_why = None;
            }
        }
    }

    /// The rollout and defilade readouts for a map point, for the cursor tooltip: label, text, colour.
    pub(super) fn exp_hover_rows(&self, x: f32, y: f32) -> Vec<(&'static str, String, Color32)> {
        let mut out = Vec::new();
        if let Some(s) = self.exp.rollout.sample_at(x, y) {
            // "Rollout estimate · Meet-line · Ours: 2:14 · Enemy: 2:09 (-5 s)"
            out.push(("", rollout_overlay::hover_line(&s), rollout_overlay::lead_color(s.lead)));
        }
        if let Some((k, d)) = self.exp.defilade.sample_at(x, y) {
            out.push(("", defilade_overlay::hover_line(k, d, self.exp.defilade.threat), defilade_overlay::kind_color(k)));
        }
        out
    }

    /// Ground shading drawn under the flags and marks on the 2D map: the rollout and defilade pictures
    /// and the search map's blind spots, each one texture uploaded only when it changed.
    pub(super) fn draw_exp_ground_2d(&mut self, ctx: &egui::Context, painter: &egui::Painter, rect: Rect, settings: &Settings) {
        let view = &self.view;
        let to = |x: f32, y: f32| view.to_screen(rect, x, y);
        self.exp.rollout.draw_2d(ctx, painter, to);
        self.exp.defilade.draw_2d(ctx, painter, to);
        if let (true, Some(m)) = (settings.show_recon_gaps, &self.exp.search_map) {
            self.exp.search_tex.draw_shading(ctx, painter, m, self.exp.search_rev, to);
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

    /// The kinds of estimate circle on the map now, for the key (#424).
    pub(super) fn circle_legend_items(&self, settings: &Settings) -> Vec<CircleLegendItem> {
        let mut v = Vec::new();
        if let (true, Some(m)) = (settings.show_recon_gaps, &self.exp.search_map) {
            if !m.targets.is_empty() {
                v.push(if m.uav { CircleLegendItem::Uav } else { CircleLegendItem::Recon });
            }
        }
        if settings.show_fob_advisor && self.exp.fob_advice.as_ref().is_some_and(|a| !a.spots.is_empty()) {
            v.push(CircleLegendItem::FriendlyFob);
        }
        if self.fobs.show == Some(fobspots::Show::Enemy) {
            v.push(CircleLegendItem::EnemyFob);
        }
        if settings.show_hab_proxy && !self.exp.hab_risks.is_empty() {
            v.push(CircleLegendItem::HabProxy);
        }
        if settings.show_threat_rings && !self.exp.threat_rings.is_empty() {
            v.push(CircleLegendItem::Wez);
        }
        v
    }

    /// Where the key to the circles goes: the bottom-left corner, clear of the open panel, the mark
    /// bar and the 3D view's controls.
    fn legend_rect(&self, rect: Rect) -> Rect {
        Rect::from_min_max(Pos2::new(self.chrome_left(rect), rect.top()), Pos2::new(rect.right(), self.corner_floor(rect)))
    }

    /// Draw all v6.1 experimental overlays on the 2D map.
    pub(super) fn draw_exp_overlays_2d(&self, painter: &egui::Painter, rect: Rect, settings: &Settings) {
        let to_screen = |x: f32, y: f32| self.to_screen(rect, x, y);
        let at = |x: f32, y: f32| Some(to_screen(x, y));
        let line = |pts: &[(f32, f32)]| vec![pts.iter().map(|p| to_screen(p.0, p.1)).collect()];

        if settings.show_recon_gaps {
            // the shading is drawn under the marks as one texture (draw_exp_ground_2d); the reticles here
            if let Some(m) = &self.exp.search_map {
                search_overlay::draw_search_rings_only(painter, m, at);
            }
        }
        if settings.show_threat_rings && !self.exp.threat_rings.is_empty() {
            crate::threat_overlay::draw_threat_rings(painter, &self.exp.threat_rings, at);
        }
        if settings.show_playbook {
            if let Some(p) = self.exp.playbook.summary() {
                crate::playbook_ui::draw(painter, p, at);
            }
        }
        if settings.show_hab_proxy && !self.exp.hab_risks.is_empty() {
            crate::threat_overlay::draw_hab_proxy_rings(painter, &self.exp.hab_risks, at);
        }
        if settings.show_fob_advisor {
            if let Some(adv) = &self.exp.fob_advice {
                crate::threat_overlay::draw_fob_advisor_spots(painter, adv, None, at);
            }
        }
        if settings.show_rally_advisor {
            crate::threat_overlay::draw_rally_advisor(painter, &self.exp.rally_risks, &self.exp.rally_pockets, at);
        }
        if settings.show_heli_lz {
            crate::heli_lz_overlay::draw(painter, &self.exp.heli_lz, self.exp.heli_guns, at);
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
        if settings.show_raas_probes && settings.show_flags {
            self.draw_probe_badges(painter, &at);
        }
        self.draw_selected_weapon_rings(painter, settings, at, line);
        self.draw_counter_battery(painter, at, line);
        self.draw_model_lens(painter, settings, at);
        search_overlay::draw_circle_legend(painter, self.legend_rect(rect), &self.circle_legend_items(settings));
    }

    /// Draw all v6.1 experimental overlays in 3D view (2D/3D parity). The search shading is a coarse
    /// grid whose colours are kept until the search map changes (#423).
    pub(super) fn draw_exp_overlays_3d(&mut self, v3: &crate::view3d::View3d, painter: &egui::Painter, rect: Rect, settings: &Settings) {
        if settings.show_recon_gaps {
            if let Some(m) = &self.exp.search_map {
                if self.exp.search_coarse.as_ref().is_none_or(|c| c.0 != self.exp.search_rev) {
                    self.exp.search_coarse = Some((self.exp.search_rev, search_overlay::coarse_colors(m, search_overlay::COARSE_SIDE)));
                }
            }
        }
        let this = &*self;
        let at = |x: f32, y: f32| v3.project(v3.on_ground(x, y, 1.8));
        let line = |pts: &[(f32, f32)]| Self::draped(v3, pts, false, 1.8);

        if settings.show_recon_gaps {
            if let (Some(m), Some((_, c))) = (&this.exp.search_map, &this.exp.search_coarse) {
                search_overlay::draw_coarse(painter, m, c, at);
                search_overlay::draw_search_rings_only(painter, m, at);
            }
        }
        if settings.show_threat_rings && !this.exp.threat_rings.is_empty() {
            crate::threat_overlay::draw_threat_rings(painter, &this.exp.threat_rings, at);
        }
        if settings.show_playbook {
            if let Some(p) = this.exp.playbook.summary() {
                crate::playbook_ui::draw(painter, p, at);
            }
        }
        if settings.show_hab_proxy && !this.exp.hab_risks.is_empty() {
            crate::threat_overlay::draw_hab_proxy_rings(painter, &this.exp.hab_risks, at);
        }
        if settings.show_fob_advisor {
            if let Some(adv) = &this.exp.fob_advice {
                crate::threat_overlay::draw_fob_advisor_spots(painter, adv, None, at);
            }
        }
        if settings.show_rally_advisor {
            crate::threat_overlay::draw_rally_advisor(painter, &this.exp.rally_risks, &this.exp.rally_pockets, at);
        }
        if settings.show_heli_lz {
            crate::heli_lz_overlay::draw(painter, &this.exp.heli_lz, this.exp.heli_guns, at);
        }
        if settings.show_commander_strikes {
            let zones = this.session.state.commander.danger_zones(this.view_t);
            if !zones.is_empty() {
                crate::tactics_ui::draw_strikes_overlay(painter, &zones, this.session.my_team, this.view_t, at);
            }
        }
        if this.plan_view.is_some() {
            if let Some(prog) = this.exp.mc_runner.progress() {
                crate::plan_mc::draw_mc_confidence_bands(painter, prog, at, line);
            }
        }
        if settings.show_raas_probs && settings.show_flags && !this.exp.raas_probs.is_empty() {
            this.draw_raas_badges(painter, at);
        }
        if settings.show_raas_probes && settings.show_flags {
            this.draw_probe_badges(painter, &at);
        }
        this.draw_selected_weapon_rings(painter, settings, at, line);
        this.draw_counter_battery(painter, at, line);
        this.draw_model_lens(painter, settings, at);
        search_overlay::draw_circle_legend(painter, this.legend_rect(rect), &this.circle_legend_items(settings));
    }

    /// A subtle badge under each of the top two scout points; only zones that would narrow the lanes.
    fn draw_probe_badges(&self, painter: &egui::Painter, at: &impl Fn(f32, f32) -> Option<Pos2>) {
        for (i, pr) in self.exp.raas_probes.iter().filter(|p| p.expected_lanes_eliminated > 0.0).take(2).enumerate() {
            let Some(p) = at(pr.x, pr.y) else { continue };
            let col = if i == 0 { style::ACTIVE } else { style::TEXT_DIM };
            style::label(painter, p + Vec2::new(0.0, 26.0), Align2::CENTER_TOP, &pr.badge_text(), 10.0, col);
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

    /// Compact ATAK/C2 bottom-right cursor telemetry strip. `elev` is the real ground height under the
    /// cursor (None without a heightmap); nothing is drawn with the cursor off the map (#448).
    pub(super) fn draw_c2_telemetry_strip(&self, painter: &egui::Painter, rect: Rect, settings: &Settings, elev: Option<f32>) {
        if !settings.show_telemetry_strip {
            return;
        }
        let Some((x, y)) = self.hover_world else { return };
        if !c2_in_bounds(x, y, self.data.meta.width, self.data.meta.height) {
            return;
        }
        let slope = if self.data.has_heights {
            let g = &self.data.grid;
            let ci = ((x / g.cell).floor() as usize).min(g.w.saturating_sub(1));
            let cj = ((y / g.cell).floor() as usize).min(g.h.saturating_sub(1));
            Some(g.slope.get(cj * g.w + ci).copied().unwrap_or(0.0).atan().to_degrees())
        } else {
            None
        };
        let text = c2_text(&style::grid_ref_sub(x, y), elev, slope, self.exp_buf_at(x, y));
        let galley = painter.layout_no_wrap(text, egui::FontId::monospace(11.5), style::TEXT);
        let pad = Vec2::new(8.0, 4.0);
        let size = galley.size() + pad * 2.0;
        let r = c2_strip_rect(rect, size, self.show_3d, self.gpu.is_some());
        painter.rect(r, 4.0, Color32::from_rgba_unmultiplied(16, 18, 20, 220), Stroke::new(1.0, Color32::from_white_alpha(32)), StrokeKind::Inside);
        painter.galley(r.min + pad, galley, style::TEXT);
    }

    fn exp_buf_at(&self, x: f32, y: f32) -> Option<f32> {
        let (w, h) = self.heat_dims;
        if w == 0 || h == 0 || self.exp_buf.len() != w * h {
            return None;
        }
        if !c2_in_bounds(x, y, self.data.meta.width, self.data.meta.height) {
            return None;
        }
        let cell = self.data.grid.cell;
        let i = ((x / cell).floor() as usize).min(w - 1);
        let j = ((y / cell).floor() as usize).min(h - 1);
        let per_near = std::f32::consts::PI * coordtip::NEAR_R * coordtip::NEAR_R / (cell * cell);
        Some(self.exp_buf[j * w + i] * per_near)
    }

    /// The Intel panel's sitrep, tickets and capture races, worked out only when the model's input,
    /// the match or the 5 s bucket moved (#423), so an open Intel tab costs nothing per frame.
    fn intel_readouts(&mut self) -> &IntelReadouts {
        let key = (self.input_rev, self.session.revision, (self.view_t / 5.0).floor() as i64, self.cache.version());
        if self.exp.intel.as_ref().is_none_or(|(k, _)| *k != key) {
            let flags = self.flags_at(self.view_t);
            let field = self.sampled_field(self.view_t);
            let fob_spots: Vec<squadprob_core::fobhunt::Spot> = self.hunts.iter().flat_map(|h| h.spots.iter().cloned()).collect();
            let enemy_roster: Vec<Vehicle> = self.enemy_roster.as_ref().clone();
            let board_rows = if enemy_roster.is_empty() {
                None
            } else {
                Some(squadprob_core::vehicles::board(&enemy_roster, self.session.enemy_team(), &self.session.state.losses, &self.session.state.marks, self.view_t, &self.cfg))
            };
            let sitrep = sitrep::generate_sitrep(&SitrepInput {
                layer: &self.data.layer,
                flags: &flags,
                my_team: self.session.my_team,
                t: self.view_t,
                field: field.as_ref(),
                fob_spots: &fob_spots,
                armor: board_rows.as_deref(),
            });
            let rosters = if self.session.my_team == 1 { [self.my_vehicles.as_slice(), enemy_roster.as_slice()] } else { [enemy_roster.as_slice(), self.my_vehicles.as_slice()] };
            let start = [self.data.layer.team1.tickets.unwrap_or(300.0), self.data.layer.team2.tickets.unwrap_or(300.0)];
            let (ours_sq, theirs_sq) = self.exp_squad_lists();
            let active_flag = self.exp_active_flag_input(&flags, &ours_sq, &theirs_sq);
            let forecast = EndgameForecast::compute(
                &ForecastInputs {
                    tickets: TicketInputs { session: &self.session, layer: Some(&self.data.layer), rosters, start, bleeds: bleeds_in(&self.data.layer.gamemode) },
                    active_flag,
                    cfg: &self.cfg,
                },
                self.view_t,
            );
            let tickets = forecast.current;
            let (races, double) = self.exp_capture_races_with(&flags, &ours_sq, &theirs_sq);
            self.exp.intel = Some((key, IntelReadouts { sitrep, tickets, races, double, forecast }));
        }
        &self.exp.intel.as_ref().expect("just set").1
    }

    /// Two-line 5-15 minute endgame forecast strip over the map when enabled (CMD and SL lenses).
    pub(super) fn forecast_hud(&mut self, ctx: &egui::Context, settings: &Settings) {
        if !settings.show_ticket_forecast {
            return;
        }
        let rect = self.map_rect;
        let left = self.chrome_left(rect).max(rect.left() + layout::GAP);
        let mut top = self.chrome_top(rect);
        if settings.pin_vehicles {
            top += (rect.height() * 0.45).max(120.0) + 46.0;
        }
        let forecast = self.intel_readouts().forecast.clone();
        crate::tactics_ui::forecast_hud_strip(ctx, Pos2::new(left, top), rect, &forecast);
    }

    /// A Stat Tracker entry from this match (#421): server, layer, mode, both factions and the last
    /// logged result. The scoreboard numbers are left for the player.
    pub(super) fn stat_draft(&self, settings: &Settings) -> StatEntry {
        let faction = |t: u8| self.session.unit_of(t).and_then(|id| self.units.get(id)).and_then(|u| u.faction.clone()).unwrap_or_default();
        let server = self.intel.server.as_ref().map(|s| s.name.clone()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| settings.game_server.clone());
        StatEntry::from_live_match(&server, &self.session.layer, &self.data.layer.gamemode, &faction(self.session.my_team), &faction(self.session.enemy_team()), self.match_won())
    }

    /// Whether we won, from the latest match result logged. None when none was.
    pub(super) fn match_won(&self) -> Option<bool> {
        self.session
            .state
            .outcomes
            .iter()
            .filter_map(|o| match o.kind {
                OutcomeKind::MatchResult { winner, .. } => Some((o.t, winner == Side::Mine)),
                _ => None,
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|w| w.1)
    }

    /// The button that ends the match here and hands it to the Stat Tracker (#421).
    pub(super) fn log_to_stats_button(&mut self, ui: &mut egui::Ui) {
        let result = match self.match_won() {
            Some(true) => "a win",
            Some(false) => "a loss",
            None => "no result yet",
        };
        let tip = format!("Leave the match and open the Stat Tracker with its server, layer, mode, factions and result ({result}) filled in. You add the scoreboard.");
        if ui.button("Log to Stat Tracker").on_hover_text(tip).clicked() {
            self.log_to_stats = true;
        }
    }

    /// The rollout part of the Intel panel (#419): the switch, the mode and the capture zone list.
    fn exp_rollout_section(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        crate::widgets::toggle_row(ui, &mut settings.show_rollout, "Show on map", true, "Green where we get there first, amber on the meet-line, red where the enemy does", "");
        let cur = rollout_overlay::mode_of(settings.rollout_mode);
        ui.horizontal(|ui| {
            for (i, m) in RolloutMode::ALL.into_iter().enumerate() {
                if ui.selectable_label(cur == m, m.label()).on_hover_text(format!("Both sides roll out: {}", m.label().to_lowercase())).clicked() {
                    settings.rollout_mode = i as u8;
                }
            }
        });
        if !settings.show_rollout {
            ui.label(RichText::new("Switch it on to see who reaches each flag first from the mains.").size(11.0).color(style::TEXT_DIM));
            return;
        }
        if let Some(e) = &self.exp.rollout.error {
            ui.label(RichText::new(e).size(11.0).color(style::TEXT_DIM));
            return;
        }
        let Some(g) = self.exp.rollout.grid.clone() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Working out the rollout…").size(11.0).color(style::TEXT_DIM));
            });
            return;
        };
        let key = (self.exp.rollout.img.rev, self.session.revision, (self.view_t / 5.0).floor() as i64);
        if self.exp.rollout_flags.as_ref().is_none_or(|(k, _)| *k != key) {
            let flags = self.flags_at(self.view_t);
            self.exp.rollout_flags = Some((key, g.flag_rollouts(&self.data.layer, &flags)));
        }
        if let Some((_, rows)) = &self.exp.rollout_flags {
            rollout_overlay::intel_section(ui, g.mode, rows);
        }
    }

    /// The defilade part of the Intel panel (#420): the switch, where the threat comes from, its kind
    /// and range, the legend and the share of each kind of ground.
    fn exp_defilade_section(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        crate::widgets::toggle_row(ui, &mut settings.show_defilade, "Show on map", true, "Where a tank can sit hull down, covered approaches and roof shots around one threat", "");
        ui.horizontal(|ui| {
            ui.label(RichText::new("Threat").size(11.5).color(style::TEXT_DIM));
            ui.selectable_value(&mut self.exp.defilade_src, DefSource::Selected, "Selected enemy").on_hover_text("The enemy vehicle or TOW mark selected last");
            ui.selectable_value(&mut self.exp.defilade_src, DefSource::Exposure, "Exposure point").on_hover_text("A point placed with the exposure tool");
        });
        if self.exp.defilade_src == DefSource::Exposure {
            ui.horizontal(|ui| {
                for t in Threat::ALL {
                    ui.selectable_value(&mut self.exp.defilade_threat, t, t.label());
                }
                let n = self.session.state.exposure_points.len();
                if n > 1 {
                    let mut k = self.exp.defilade_point.min(n - 1) + 1;
                    ui.add(egui::DragValue::new(&mut k).range(1..=n).prefix("point "));
                    self.exp.defilade_point = k - 1;
                }
            });
        }
        ui.add(egui::Slider::new(&mut self.exp.defilade_range, 300.0..=3000.0).step_by(100.0).text("Range").suffix(" m"));
        if !settings.show_defilade {
            return;
        }
        if let Some(why) = self.exp.defilade_why {
            ui.label(RichText::new(why).size(11.0).color(style::TEXT_DIM));
            return;
        }
        match self.exp.defilade.grid.clone() {
            Some(g) if !self.exp.defilade.busy() => {
                defilade_overlay::intel_section(ui, &g, self.exp.defilade.threat);
                if ui.small_button("Go to the threat").clicked() {
                    self.go_to(g.at.0, g.at.1);
                }
            }
            _ => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Working out the defilade…").size(11.0).color(style::TEXT_DIM));
                });
                defilade_overlay::legend(ui);
            }
        }
    }

    /// Experimental Intel tab sections: Sitrep, Bayesian Search, FOB Advisor, Commander & Tickets, Armor Ref, AAR,
    /// the opening rollout and hull-down defilade.
    pub(super) fn exp_intel_sections(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        ui.separator();
        self.log_to_stats_button(ui);

        // 1. Tactical Sitrep
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Tactical sitrep").strong()).id_salt("exp-sitrep").default_open(true).show(ui, |ui| {
            let text = {
                let rep = &self.intel_readouts().sitrep;
                for line in &rep.lines {
                    ui.label(RichText::new(line).size(11.5));
                }
                rep.text()
            };
            ui.horizontal(|ui| {
                if ui.button("Copy sitrep").clicked() {
                    ui.ctx().copy_text(text);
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
                if self.exp.search.busy() {
                    ui.spinner();
                }
            });
            if let Some((x, y)) = search_overlay::search_intel_section(ui, self.exp.search_map.as_ref()) {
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
                if self.exp.fob.busy() || self.exp.threats.busy() {
                    ui.spinner();
                }
            });
            if let Some((x, y)) = crate::threat_overlay::fob_advisor_section(ui, self.exp.fob_advice.as_ref(), &self.exp.hab_risks, false) {
                self.go_to(x, y);
            }
        });

        // 3b. Rally burn risk and concealed pockets
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Rally burn risk & pockets").strong()).id_salt("exp-rally-advisor").default_open(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut settings.show_rally_advisor, "Show on map");
                if self.exp.rally.busy() {
                    ui.spinner();
                }
            });
            if let Some((x, y)) = crate::threat_overlay::rally_advisor_section(ui, &self.exp.rally_risks, &self.exp.rally_pockets, self.exp.rally.busy()) {
                self.go_to(x, y);
            }
        });

        // 4. Tickets, Capture Races & Commander Asset Tracker
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Tickets & Commander assets").strong()).id_salt("exp-tactics").default_open(false).show(ui, |ui| {
            {
                let r = self.intel_readouts();
                crate::tactics_ui::tactics_intel_section(ui, &r.tickets, &r.races, r.double.as_ref());
                crate::tactics_ui::forecast_intel_section(ui, &r.forecast);
            }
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

        // 5. Opening rollout meet-line (#419)
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Opening rollout").strong()).id_salt("exp-rollout").default_open(settings.show_rollout).show(ui, |ui| {
            self.exp_rollout_section(ui, settings);
        });

        // 5b. Scrim playbook (#491)
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Scrim playbook").strong()).id_salt("exp-playbook").default_open(settings.show_playbook).show(ui, |ui| {
            crate::playbook_ui::section(ui, &mut self.exp.playbook, &mut settings.show_playbook);
        });

        // 6. Hull-down defilade (#420)
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Hull-down defilade").strong()).id_salt("exp-defilade").default_open(settings.show_defilade).show(ui, |ui| {
            self.exp_defilade_section(ui, settings);
        });

        // 7. Squad Armor & Anti-Tank Penetration Reference
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("Armor & AT penetration").strong()).id_salt("exp-armor").default_open(false).show(ui, |ui| {
            self.exp.armor_card.ui(ui);
        });

        // 8. After-Action Review (AAR) Timeline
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

    fn exp_squad_lists(&self) -> (Vec<Squad>, Vec<Squad>) {
        let t = self.view_t;
        let ours: Vec<Squad> = self.session.state.marks.iter()
            .filter(|m| m.active_at(t) && m.kind == MarkKind::Friendly && m.friendly.is_some_and(|f| f.moves()))
            .map(|m| Squad { x: m.x, y: m.y, speed: if m.friendly == Some(FriendlyKind::Vehicle) { self.cfg.drive_speed } else { self.cfg.foot_speed }, players: m.alive(t) })
            .collect();
        let theirs: Vec<Squad> = self.session.state.marks.iter()
            .filter(|m| m.active_at(t) && matches!(m.kind, MarkKind::Seen | MarkKind::Vehicle | MarkKind::Sound))
            .map(|m| Squad { x: m.x, y: m.y, speed: if m.kind == MarkKind::Vehicle { self.cfg.drive_speed } else { self.cfg.foot_speed }, players: m.alive(t) })
            .collect();
        (ours, theirs)
    }

    fn exp_active_flag_input(&self, flags: &std::collections::BTreeMap<String, FlagState>, ours: &[Squad], theirs: &[Squad]) -> Option<ActiveFlagInput> {
        let zones = self.zones(flags);
        let z = zones
            .iter()
            .find(|z| z.open && z.state == FlagState::Active)
            .or_else(|| zones.iter().find(|z| z.open && z.state == FlagState::ConfirmedNeutral))?;
        let slot = &self.data.layer.slots[z.slot];
        let p = &slot.points[z.point];
        let key = squadprob_core::session::point_key(&slot.id, &p.name);
        let owner = if z.state == FlagState::ConfirmedNeutral {
            Owner::Neutral
        } else {
            tactics::zone_owner_at(Some(&self.data.layer), &self.session.state.flag_events, &key, self.view_t)
        };
        let fe = tactics::side_eta(ours, (p.x, p.y));
        let ee = tactics::side_eta(theirs, (p.x, p.y));
        let race = (fe.is_some() || ee.is_some()).then(|| CaptureRace {
            owner,
            friendly_eta: fe.map(|v| v.0),
            enemy_eta: ee.map(|v| v.0),
            friendly_players: fe.map_or(0, |v| v.1),
            enemy_players: ee.map_or(0, |v| v.1),
        });
        Some(ActiveFlagInput { name: p.name.clone(), owner, race })
    }

    fn exp_capture_races_with(&self, flags: &std::collections::BTreeMap<String, FlagState>, ours: &[Squad], theirs: &[Squad]) -> (Vec<(String, RaceResult)>, Option<tactics::DoubleNeutral>) {
        let mut races = Vec::new();
        let mut best_our_attack: Option<f32> = None;
        let mut best_enemy_attack: Option<f32> = None;
        for z in self.zones(flags).into_iter().filter(|z| z.open && matches!(z.state, FlagState::Active | FlagState::Neutral | FlagState::ConfirmedNeutral)) {
            let p = &self.data.layer.slots[z.slot].points[z.point];
            let fe = tactics::side_eta(ours, (p.x, p.y));
            let ee = tactics::side_eta(theirs, (p.x, p.y));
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
        let best: Vec<&ScoutProbe> = self.exp.raas_probes.iter().filter(|p| p.expected_lanes_eliminated > 0.0).take(2).collect();
        if !best.is_empty() {
            ui.separator();
            ui.label(RichText::new("Best scout points").size(11.0).strong()).on_hover_text("Where seeing whether a zone is in play narrows the possible lanes the most, per second of travel from your main. An estimate.");
            for p in best {
                let eta = if p.travel_time_s > 0.0 { format!(", {:.0} s away", p.travel_time_s) } else { String::new() };
                ui.label(RichText::new(format!("  {}: {} -> {:.1} lanes{eta}", p.name, p.lanes_before, p.expected_lanes_after)).size(11.5).color(style::TEXT_DIM));
            }
        }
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
        let count = c.count.max(1);
        let vclass = c.vclass;
        let deployable = c.deployable;
        let label = c.vehicle_or_weapon_hint;
        // a call from an ally (#488): a bearing anchored at that friendly mark, with its range
        let bearing = c.bearing_deg.map(|deg| Bearing { dist: c.range_m, ..Bearing::new(deg) });
        // one edit, so one undo step (#450)
        let id = self.place_with(c.kind, c.x, c.y, None, heading.map(|h| h.0), heading.map(|h| h.1), radius, None, None, |m| {
            m.count = count;
            if bearing.is_some() {
                m.bearing = bearing;
            }
            if vclass.is_some() {
                m.vclass = vclass;
            }
            if deployable.is_some() {
                m.deployable = deployable;
            }
            if let Some(hint) = label {
                m.label = hint;
            }
        });
        self.selected = Some(id);
        self.go_to(c.x, c.y);
        self.notice = Some(c.summary);
    }
}

/// Whether a world point lies on the map.
fn c2_in_bounds(x: f32, y: f32, w: f32, h: f32) -> bool {
    (0.0..=w).contains(&x) && (0.0..=h).contains(&y)
}

/// The telemetry strip's text: grid reference, then elevation, slope and the exposure estimate when known.
fn c2_text(grid: &str, elev: Option<f32>, slope_deg: Option<f32>, heat: Option<f32>) -> String {
    let elev = elev.map(|e| format!(" · {e:.0} m")).unwrap_or_default();
    let slope = slope_deg.map(|d| format!(" · {d:.0}°")).unwrap_or_default();
    let heat = heat.map(|v| format!(" · est {v:.1}")).unwrap_or_default();
    format!("{grid}{elev}{slope}{heat}")
}

/// Where the strip sits. In 2D: bottom right. In 3D it keeps left of the map tools column and above the
/// 2D/3D switch, which itself sits above the corner minimap.
fn c2_strip_rect(rect: Rect, size: Vec2, show_3d: bool, has_switch: bool) -> Rect {
    if !show_3d {
        if has_switch {
            // clear of the 2D/3D switch (bottom right) and the map tools column
            return Rect::from_min_size(Pos2::new(rect.right() - 54.0 - size.x - 12.0, rect.bottom() - 48.0 - size.y), size);
        }
        return Rect::from_min_size(Pos2::new(rect.right() - size.x - 12.0, rect.bottom() - size.y - 12.0), size);
    }
    let inset = (rect.width().min(rect.height()) * 0.22).clamp(110.0, 220.0) + 20.0;
    // the switch's top edge is `bottom - 40 - inset`
    let bottom = rect.bottom() - 40.0 - inset - 8.0;
    Rect::from_min_size(Pos2::new(rect.right() - 54.0 - size.x - 12.0, bottom - size.y), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_text_uses_real_elevation_and_omits_unknowns() {
        assert_eq!(c2_text("A1", Some(123.6), Some(5.2), Some(1.25)), "A1 · 124 m · 5° · est 1.2");
        assert_eq!(c2_text("A1", None, None, None), "A1");
    }

    #[test]
    fn intel_keeps_duplicate_raw_type_slots_with_different_delays() {
        let (mut l, _ctx) = testlive::live();
        let mk = |delay: u32| -> Vehicle {
            serde_json::from_value(serde_json::json!({"type": "Dup", "rawType": "BP_Dup", "vehType": "MBT", "count": 1, "delay": delay})).unwrap()
        };
        l.enemy_roster = Arc::new(vec![mk(0), mk(10)]);
        l.enemy_vehicles = Arc::new(l.enemy_roster.iter().map(|v| (v.raw_type.clone(), v.clone())).collect());
        let _ = l.intel_readouts();
        assert_eq!(l.enemy_roster.len(), 2);
        let rows = squadprob_core::vehicles::board(&l.enemy_roster, l.session.enemy_team(), &[], &[], 0.0, &l.cfg);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].total, 2, "both delayed slots count");
        assert_eq!(rows[0].first.len(), 1, "the later slot is still to come");
    }

    #[test]
    fn a_callout_is_one_undo_step() {
        let (mut l, _ctx) = testlive::live();
        let c = ParsedCallout {
            kind: MarkKind::Vehicle,
            x: 500.0,
            y: 600.0,
            radius_m: 150.0,
            count: 3,
            heading_rad: Some(1.0),
            vehicle_or_weapon_hint: Some("BTR".into()),
            vclass: Some("APC".into()),
            deployable: None,
            grid_label: "C4-5".into(),
            summary: "Enemy BTR at C4-5".into(),
            bearing_deg: None,
            range_m: None,
            anchor_callsign: None,
        };
        l.apply_callout(c);
        let m = l.session.state.marks.last().unwrap();
        assert_eq!((m.count, m.vclass.as_deref(), m.label.as_str()), (3, Some("APC"), "BTR"));
        assert_eq!(l.selected, Some(m.id));
        l.undo();
        assert!(l.session.state.marks.is_empty());
        assert!(!l.history.can_undo());
    }

    #[test]
    fn an_ally_bearing_call_is_one_undo_step() {
        let (mut l, _ctx) = testlive::live();
        let mut ally = Mark::new(1, MarkKind::Friendly, 400.0, 500.0, 0.0);
        ally.callsign = Some("2".into());
        l.session.state.marks.push(ally);
        let c = sitrep::parse_callout_with_marks("s2 110 400m btr", 3000.0, 3000.0, &l.session.state.marks, 10.0).unwrap();
        let before = l.session.state.marks.len();
        l.apply_callout(c);
        assert_eq!(l.session.state.marks.len(), before + 1);
        let m = l.session.state.marks.last().unwrap();
        assert_eq!((m.kind, m.x, m.y, m.label.as_str()), (MarkKind::Bearing, 400.0, 500.0, "BTR"));
        let b = m.bearing.unwrap();
        assert_eq!((b.deg, b.dist, b.err), (110.0, Some(400.0), Bearing::new(110.0).err));
        l.undo();
        assert_eq!(l.session.state.marks.len(), before);
    }

    #[test]
    fn telemetry_is_bounded_to_the_map() {
        assert!(c2_in_bounds(0.0, 0.0, 100.0, 50.0) && c2_in_bounds(100.0, 50.0, 100.0, 50.0));
        assert!(!c2_in_bounds(-1.0, 10.0, 100.0, 50.0) && !c2_in_bounds(10.0, 51.0, 100.0, 50.0));
        let (l, _ctx) = testlive::live();
        assert_eq!(l.exp_buf_at(-5.0, -5.0), None);
        assert_eq!(l.exp_buf_at(l.data.meta.width + 1.0, 0.0), None);
    }

    #[test]
    fn telemetry_in_3d_clears_the_minimap_switch_and_tools() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
        let size = Vec2::new(200.0, 22.0);
        let r = c2_strip_rect(rect, size, true, true);
        let side = (800.0_f32 * 0.22).clamp(110.0, 220.0);
        let switch_top = rect.bottom() - 40.0 - (side + 20.0);
        assert!(r.bottom() <= switch_top);
        assert!(r.right() <= rect.right() - 42.0 - 12.0);
        let flat = c2_strip_rect(rect, size, false, false);
        assert!(flat.bottom() > r.bottom() && flat.right() > r.right());
        // 2D with the switch: above it (top at bottom - 40) and left of the tools column
        let sw = c2_strip_rect(rect, size, false, true);
        assert!(sw.bottom() <= rect.bottom() - 40.0);
        assert!(sw.right() <= rect.right() - 42.0 - 12.0);
    }

    /// The Stat Tracker entry carries what the match knows (#421): the layer, the mode and the latest
    /// result logged.
    #[test]
    fn a_stat_draft_has_the_layer_mode_and_latest_result() {
        let (mut l, _ctx) = testlive::live();
        let set = Settings { game_server: "1.2.3.4:27165".into(), ..Settings::default() };
        let d = l.stat_draft(&set);
        assert_eq!((d.layer.as_str(), d.gamemode.as_str(), d.server.as_str()), ("T", "AAS", "1.2.3.4:27165"));
        assert_eq!(d.win, None);
        l.add_outcome(OutcomeKind::MatchResult { winner: Side::Enemy, tickets_left: None }, 100.0, None, Vec::new());
        l.add_outcome(OutcomeKind::MatchResult { winner: Side::Mine, tickets_left: Some(40) }, 200.0, None, Vec::new());
        assert_eq!(l.match_won(), Some(true));
        assert_eq!(l.stat_draft(&set).win, Some(true));
    }

    /// Marking a match as a test in Live keeps it from counting and saves it (#427).
    #[test]
    fn the_test_match_switch_excludes_the_match_and_marks_it_for_saving() {
        let (mut l, _ctx) = testlive::live();
        assert!(l.session.is_real());
        let rev = l.session.revision;
        l.dirty_save = None;
        l.set_test_match(true);
        assert!(l.session.excluded && !l.session.is_real());
        assert!(l.session.revision > rev && l.dirty_save.is_some());
        l.set_test_match(false);
        assert!(l.session.is_real());
    }

    /// A finished background job is collected once, and a new one only starts when the inputs move (#423).
    #[test]
    fn background_results_start_only_when_inputs_change() {
        let ctx = egui::Context::default();
        let mut bg: Bg<u32, u32> = Bg::default();
        assert!(bg.due(1));
        bg.start(1, "t", &ctx, || Ok(41));
        assert!(!bg.due(1) && !bg.due(2) && bg.busy());
        let mut got = None;
        testlive::wait("the job", || {
            got = bg.landed();
            got.is_some()
        });
        assert_eq!(got, Some(41));
        assert!(!bg.due(1));
        assert!(bg.due(2));
    }

    /// The legend lists only the circle layers that are on and have something to show (#424).
    #[test]
    fn the_circle_key_lists_only_layers_on_show() {
        let (mut l, _ctx) = testlive::live();
        let mut set = Settings { show_hab_proxy: false, show_threat_rings: true, show_fob_advisor: true, ..Settings::default() };
        assert!(l.circle_legend_items(&set).is_empty());
        l.exp.threat_rings = vec![ThreatRing { mark_id: 1, kind: fob_advisor::ThreatKind::Tow, x: 0.0, y: 0.0, radius: 100.0, label: String::new(), outline: None }];
        l.exp.fob_advice = Some(Advice { spots: vec![], ..Advice::default() });
        assert_eq!(l.circle_legend_items(&set), vec![CircleLegendItem::Wez]);
        set.show_threat_rings = false;
        assert!(l.circle_legend_items(&set).is_empty());
    }

    #[test]
    fn presence_overlay_keys_invalidate_when_frame_cache_advances() {
        let (mut l, ctx) = testlive::live();
        let mut set = Settings::default();
        set.show_recon_gaps = true;
        set.show_hab_proxy = true;
        set.show_fob_advisor = true;
        set.show_rally_advisor = true;

        // Let initial FrameCache work settle so background frame completions don't race v0.
        l.cache.set_focus(0.0, 0.0, 0.0);
        testlive::wait("initial frame cache", || {
            let (ready, wanted) = l.cache.progress();
            wanted > 0 && ready == wanted
        });

        l.update_exp_state(&ctx, &set);
        let v0 = l.cache.version();
        testlive::wait("initial overlay jobs", || {
            let _ = l.exp.search.landed();
            let _ = l.exp.threats.landed();
            let _ = l.exp.fob.landed();
            let _ = l.exp.rally.landed();
            !l.exp.search.busy() && !l.exp.threats.busy() && !l.exp.fob.busy() && !l.exp.rally.busy()
        });
        let _ = l.intel_readouts();
        let intel0 = l.exp.intel.as_ref().unwrap().0;
        assert_eq!(intel0.3, v0);
        let bucket = (l.view_t / 5.0).floor() as i64;
        assert!(!l.exp.threats.due((l.input_rev, bucket, l.sight_rev, v0)));
        assert!(!l.exp.fob.due((l.input_rev, l.session.revision, bucket, l.sight_rev, v0)));
        assert!(!l.exp.rally.due((l.input_rev, l.session.revision, bucket, l.sight_rev, v0)));

        // Trigger FrameCache recomputation and settle, bumping cache.version() without input_rev changing.
        l.cache.set_input(Arc::new(l.model_input()), None);
        testlive::wait("updated frame cache", || {
            let (ready, wanted) = l.cache.progress();
            wanted > 0 && ready == wanted
        });
        let v1 = l.cache.version();
        assert!(v1 > v0);

        assert!(l.exp.search.due((l.input_rev, bucket, l.exp.search_uav, l.sight_rev, v1)));
        assert!(l.exp.threats.due((l.input_rev, bucket, l.sight_rev, v1)));
        assert!(l.exp.fob.due((l.input_rev, l.session.revision, bucket, l.sight_rev, v1)));
        assert!(l.exp.rally.due((l.input_rev, l.session.revision, bucket, l.sight_rev, v1)));
        let _ = l.intel_readouts();
        assert_ne!(l.exp.intel.as_ref().unwrap().0, intel0);
        assert_eq!(l.exp.intel.as_ref().unwrap().0 .3, v1);
    }

    #[test]
    fn endgame_forecast_strip_runs_for_cmd_and_sl_lenses() {
        use squadprob_core::session::FlagEvent;
        let (mut l, ctx) = testlive::live();
        l.map_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
        l.session.state.flag_events.push(FlagEvent { t: 0.0, key: "A/A".into(), state: FlagState::Theirs });
        l.session.state.flag_events.push(FlagEvent { t: 10.0, key: "A/A".into(), state: FlagState::Active });
        l.session.state.marks.push(Mark { vclass: Some("MBT".into()), ..Mark::new(1, MarkKind::Vehicle, 800.0, 800.0, 20.0) });
        l.session.state.marks.push(Mark::new(2, MarkKind::Fob, 900.0, 900.0, 20.0));
        let mut friendly = Mark::new(3, MarkKind::Friendly, 400.0, 1000.0, 20.0);
        friendly.friendly = Some(FriendlyKind::Squad);
        l.session.state.marks.push(friendly);
        l.view_t = 30.0;

        let mut set = Settings::default();
        l.apply_lens(crate::store::Lens::SquadLeader, &mut set);
        assert!(set.show_ticket_forecast);
        l.apply_lens(crate::store::Lens::Commander, &mut set);
        assert!(set.show_ticket_forecast);

        let r = l.intel_readouts();
        assert_eq!(r.forecast.active_flag.as_deref(), Some("A"));
        assert!(r.forecast.flip.as_ref().is_some_and(|fl| fl.eta_from_race));
        assert_eq!(r.forecast.enemy_stakes.heavy_vehicles, 1);
        assert_eq!(r.forecast.enemy_stakes.radios, 1);

        let input = egui::RawInput { screen_rect: Some(l.map_rect), ..Default::default() };
        ctx.run_ui(input, |ui| {
            l.forecast_hud(ui.ctx(), &set);
        }).textures_delta.clear();

        l.apply_lens(crate::store::Lens::Armor, &mut set);
        assert!(!set.show_ticket_forecast);
    }
}
