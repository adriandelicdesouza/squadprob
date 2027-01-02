//! Route tool (#121): click waypoints and the way between them follows roads and passable ground.
//! The map shades where the route can be seen from (the exposure tool's viewshed over the 3D scene,
//! taken along the way), and the line is coloured by the chance that an enemy sees each part of it,
//! with the enemy field at the time we would be there.

use super::*;
use crate::assets::Job;
use squadprob_core::field::evaluate;
use squadprob_core::fob_advisor;
use squadprob_core::grid::Grid;
use squadprob_core::route::{self, Plan, Risk, Sample, ThreatComparison};

/// Where the route can be seen from.
const ORIGIN_RGB: [u8; 3] = [186, 104, 255];
/// Risk is worked out again when the start time has moved this far (s).
const TIME_STEP: f32 = 10.0;

/// A route worked out: the way, optional direct baseline comparison, and what sees it.
struct Way {
    plan: Plan,
    baseline: Option<Plan>,
    comparison: Option<ThreatComparison>,
    samples: Vec<Sample>,
    /// Where it can be seen from: RGBA, size and extent on the map.
    img: Option<(Vec<u8>, usize, usize, [f32; 4])>,
}

/// Route, view range, stealth weight, surface and optional threat inputs a way was worked out for.
#[derive(Clone, PartialEq)]
struct WayKey {
    route: Route,
    range_bits: u32,
    stealth_bits: u32,
    surf_rev: Option<u64>,
    threat_key: Option<(u64, u64, i64, u64, bool)>,
}

/// Surface revision, view range and mode a stealth exposure field was computed for.
type ExpKey = (Option<u64>, u32, RouteMode);

pub struct RouteTool {
    /// How the next route is travelled; the drawn one keeps its own.
    pub mode: RouteMode,
    /// Whether the next route avoids threats (synced with `Settings.route_avoid_threats`).
    pub avoid_threats: bool,
    pub show_origins: bool,
    grid: Option<Arc<Grid>>,
    grid_job: Option<Job<Arc<Grid>>>,
    /// Cached per-cell exposure (0..1) for least-visibility pathing (#397).
    exp: Option<(ExpKey, Arc<Vec<f32>>)>,
    exp_job: Option<(ExpKey, Job<Arc<Vec<f32>>>)>,
    way: Option<(Arc<Way>, WayKey)>,
    way_job: Option<(Job<Arc<Way>>, WayKey)>,
    /// Moves when `way` changes.
    way_rev: u64,
    risk: Option<Risk>,
    risk_key: Option<(u64, u64, i64)>,
    risk_job: Option<Job<Risk>>,
    /// The way the running risk job is for.
    risk_for: u64,
    tex: Option<(egui::TextureHandle, u64)>,
}

impl Default for RouteTool {
    fn default() -> Self {
        RouteTool {
            mode: RouteMode::Drive,
            avoid_threats: false,
            show_origins: true,
            grid: None,
            grid_job: None,
            exp: None,
            exp_job: None,
            way: None,
            way_job: None,
            way_rev: 0,
            risk: None,
            risk_key: None,
            risk_job: None,
            risk_for: 0,
            tex: None,
        }
    }
}

impl RouteTool {
    pub(super) fn way_plan(&self) -> Option<&Plan> {
        self.way.as_ref().map(|w| &w.0.plan)
    }

    pub(super) fn comparison(&self) -> Option<&ThreatComparison> {
        self.way.as_ref().and_then(|w| w.0.comparison.as_ref())
    }

    pub(super) fn total_risk(&self) -> Option<f32> {
        self.risk.as_ref().map(|r| r.total)
    }

    pub(super) fn busy(&self) -> bool {
        self.grid_job.is_some() || self.exp_job.is_some() || self.way_job.is_some()
    }

    fn way(&self) -> Option<&Arc<Way>> {
        self.way.as_ref().map(|w| &w.0)
    }

    /// The shading for the 3D ground: pixels, size, a counter that moves on change, and the extent.
    pub fn image(&self) -> Option<(&[u8], usize, usize, u64, [f32; 4])> {
        let (px, w, h, r) = self.way()?.img.as_ref().filter(|_| self.show_origins)?;
        // apart from the exposure tool's counter: both go into the same texture slot
        Some((px, *w, *h, self.way_rev | 1 << 40, *r))
    }

    fn forget(&mut self) {
        self.way = None;
        self.way_job = None;
        self.risk = None;
        self.risk_key = None;
        self.risk_job = None;
        self.tex = None;
    }
}

fn mode_name(m: RouteMode) -> &'static str {
    match m {
        RouteMode::Drive => "driving",
        RouteMode::Foot => "on foot",
    }
}

/// Green while nobody is likely to see it, through yellow, to red from about even odds.
pub(super) fn risk_color(p: f32) -> Color32 {
    let t = (p / 0.6).clamp(0.0, 1.0);
    let stops = [(70.0, 205.0, 95.0), (245.0, 205.0, 60.0), (235.0, 55.0, 45.0)];
    let (a, b, f) = if t < 0.5 { (stops[0], stops[1], t * 2.0) } else { (stops[1], stops[2], t * 2.0 - 1.0) };
    let mix = |x: f32, y: f32| (x + (y - x) * f) as u8;
    Color32::from_rgb(mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

/// The part of the way between two distances from the start.
fn piece(plan: &Plan, from: f32, to: f32) -> Vec<(f32, f32)> {
    let inner = plan.line.iter().zip(&plan.dist).filter(|(_, d)| **d > from && **d < to).map(|(p, _)| *p);
    plan.at(from).map(|p| p.0).into_iter().chain(inner).chain(plan.at(to).map(|p| p.0)).collect()
}

fn origins_image(samples: &[Sample]) -> Option<(Vec<u8>, usize, usize, [f32; 4])> {
    let o = route::origins(samples)?;
    let mut px = vec![0u8; o.w * o.h * 4];
    for (c, s) in o.share.iter().enumerate().filter(|(_, s)| **s > 0.0) {
        // a glimpse is faint, a spot that overlooks half the way is strong
        let a = 45.0 + 150.0 * (s * 2.0).min(1.0).sqrt();
        px[c * 4..c * 4 + 4].copy_from_slice(&[ORIGIN_RGB[0], ORIGIN_RGB[1], ORIGIN_RGB[2], a as u8]);
    }
    Some((px, o.w, o.h, [o.x0, o.y0, o.x0 + o.w as f32 * o.cell, o.y0 + o.h as f32 * o.cell]))
}

impl Live {
    /// Keep the way, its shading and its risk in step with the waypoints, the 3D scene, the enemy
    /// model and the viewed time. The work is done in the background.
    pub(super) fn update_route(&mut self, ctx: &egui::Context, settings: &Settings) {
        self.route.avoid_threats = settings.route_avoid_threats;
        let armed = self.tool == Tool::Route;
        let drawn = self.session.state.route.pts.len() >= 2;
        if !drawn && self.route.way.is_some() {
            self.route.forget();
        }
        if !armed && !drawn {
            return;
        }
        if self.route.grid.is_none() {
            match self.route.grid_job.as_mut().map(|j| j.take()) {
                Some(Some(Ok(g))) => self.route.grid = Some(g),
                Some(_) => return,
                None => {
                    let d = &self.data;
                    let (meta, heights, terrain, layer, roads, cfg) = (d.meta.clone(), d.heights.clone(), d.terrain.clone(), d.layer.clone(), d.roads.clone(), self.cfg);
                    self.route.grid_job = Some(Job::spawn("route-grid", ctx, move || {
                        let hs = heights.as_ref().map(|(v, w, h)| (v.as_slice(), *w, *h));
                        let mut g = Grid::build(&meta, hs, &terrain, &layer.border, &route::grid_config(&cfg));
                        g.apply_roads(&roads, &cfg);
                        Ok(Arc::new(g))
                    }));
                    return;
                }
            }
        }
        if let Some((job, _)) = self.route.way_job.as_mut() {
            if let Some(r) = job.take() {
                let key = self.route.way_job.take().unwrap().1;
                if let Ok(w) = r {
                    self.route.way = Some((w, key));
                    self.route.way_rev += 1;
                    self.route.risk = None;
                }
            }
        }
        if let Some((_, job)) = self.route.exp_job.as_mut() {
            if let Some(r) = job.take() {
                let (ek, _) = self.route.exp_job.take().unwrap();
                if let Ok(field) = r {
                    self.route.exp = Some((ek, field));
                }
            }
        }
        if !drawn {
            return;
        }
        let surface = self.exposure.surface();
        let surf_rev = surface.as_ref().map(|s| s.1);
        let route_mode = self.session.state.route.mode;
        let stealth = self.session.state.route.stealth.clamp(0.0, 1.0);
        // Compute the coarse exposure grid once in the background when stealth routing is active (#397).
        let exp_key: ExpKey = (surf_rev, self.exposure.range.to_bits(), route_mode);
        let exp_field = if stealth > 0.0 {
            match &self.route.exp {
                Some((k, f)) if *k == exp_key => Some(f.clone()),
                _ => {
                    if self.route.exp_job.is_none() {
                        if let (Some(g), Some((s, _))) = (self.route.grid.clone(), surface.clone()) {
                            let range = self.exposure.range;
                            let job = Job::spawn("route-exposure", ctx, move || {
                                Ok(Arc::new(route::exposure_field(&s, &g, route_mode, range)))
                            });
                            self.route.exp_job = Some((exp_key, job));
                        }
                    }
                    None
                }
            }
        } else {
            self.route.exp.as_ref().filter(|(k, _)| *k == exp_key).map(|(_, f)| f.clone())
        };
        let avoid_threats = self.session.state.route.avoid_threats;
        let has_field = avoid_threats && self.cache.sample(self.view_t).is_some();
        let threat_key = avoid_threats.then_some((self.session.revision, self.input_rev, (self.view_t / TIME_STEP) as i64, self.sight_rev, has_field));
        let key = WayKey {
            route: self.session.state.route.clone(),
            range_bits: self.exposure.range.to_bits(),
            stealth_bits: stealth.to_bits(),
            surf_rev,
            threat_key,
        };
        if self.route.way_job.is_none() && self.route.way.as_ref().is_none_or(|w| w.1 != key) {
            // Wait for the exposure field when stealth > 0 and surface is available so we don't compute twice.
            if stealth > 0.0 && surface.is_some() && exp_field.is_none() {
                return;
            }
            let (Some(g), roads, cfg, range) = (self.route.grid.clone(), self.data.roads.clone(), self.cfg, self.exposure.range) else { return };
            let r = key.route.clone();
            let threat_inputs = if r.avoid_threats {
                let marks = self.session.state.marks.clone();
                let t = self.view_t;
                let spacing = self.data.meta.fob_exclusion;
                let sight = self.sight.clone();
                let field = self.sampled_field(t);
                Some((marks, t, spacing, sight, field))
            } else {
                None
            };
            let job = Job::spawn("route", ctx, move || {
                let exp = exp_field.as_deref().map(|v| v.as_slice());
                let (plan, baseline, comparison) = if let Some((marks, t, spacing, sight, field)) = threat_inputs {
                    let rings = fob_advisor::threat_rings(&marks, t, spacing, sight.as_deref());
                    let tf = route::threat_field(&g, &rings, field.as_ref(), false);
                    let plan = route::plan_with_threats(&g, &roads, &r, &cfg, exp, Some(&tf));
                    let direct_route = Route { stealth: 0.0, avoid_threats: false, ..r.clone() };
                    let direct = route::plan_with_exposure(&g, &roads, &direct_route, &cfg, None);
                    let cmp = route::compare_flank(&plan, &direct, &rings, field.as_ref(), false);
                    (plan, Some(direct), Some(cmp))
                } else {
                    (route::plan_with_exposure(&g, &roads, &r, &cfg, exp), None, None)
                };
                let samples = surface.map(|(s, _)| route::look(&s, &plan, r.mode, range)).unwrap_or_default();
                let img = origins_image(&samples);
                Ok(Arc::new(Way { plan, baseline, comparison, samples, img }))
            });
            self.route.way_job = Some((job, key));
        }
        self.update_risk(ctx);
    }

    fn update_risk(&mut self, ctx: &egui::Context) {
        if let Some(r) = self.route.risk_job.as_mut().and_then(|j| j.take()) {
            self.route.risk_job = None;
            if self.route.risk_for == self.route.way_rev {
                self.route.risk = r.ok();
            }
        }
        let key = (self.route.way_rev, self.input_rev, (self.view_t / TIME_STEP) as i64);
        let Some(way) = self.route.way().filter(|w| !w.samples.is_empty()).cloned() else { return };
        if self.route.risk_job.is_some() || self.route.risk_key == Some(key) {
            return;
        }
        self.route.risk_key = Some(key);
        self.route.risk_for = self.route.way_rev;
        let (inp, start) = (self.model_input(), self.view_t);
        self.route.risk_job = Some(Job::spawn("route-risk", ctx, move || {
            // the enemy at about thirty moments along the way
            let step = (way.plan.duration() / 30.0).max(TIME_STEP);
            let mut last: Option<(i64, Arc<squadprob_core::field::Field>)> = None;
            Ok(route::risk(&way.samples, |t| {
                let k = (t / step).round() as i64;
                match &last {
                    Some((i, f)) if *i == k => f.clone(),
                    _ => {
                        let f = Arc::new(evaluate(&inp, start + k as f32 * step));
                        last = Some((k, f.clone()));
                        f
                    }
                }
            }))
        }));
    }

    /// Add a waypoint, or take out the one under the click. Only while drawing: after Esc paused it
    /// (#422) a click does nothing until drawing is resumed.
    pub(super) fn route_click(&mut self, w: (f32, f32), hit: Option<usize>) {
        if !self.route_drawing {
            return;
        }
        let mode = self.route.mode;
        let avoid_threats = self.route.avoid_threats;
        self.edit(|st, _| match hit {
            Some(i) if i < st.route.pts.len() => {
                st.route.pts.remove(i);
            }
            _ => {
                if st.route.is_empty() {
                    st.route.mode = mode;
                    st.route.avoid_threats = avoid_threats;
                }
                st.route.pts.push(w);
            }
        });
    }

    /// The drawn route's mode, or the one picked for the next route.
    pub(super) fn route_mode(&self) -> RouteMode {
        let r = &self.session.state.route;
        if r.is_empty() { self.route.mode } else { r.mode }
    }

    pub(super) fn set_route_mode(&mut self, mode: RouteMode) {
        self.route.mode = mode;
        if !self.session.state.route.is_empty() {
            self.edit(|st, _| st.route.mode = mode);
        }
    }

    /// Whether threat avoidance is active on the drawn route, or set for the next one.
    pub(super) fn route_avoid_threats(&self, settings: &Settings) -> bool {
        let r = &self.session.state.route;
        if r.is_empty() { settings.route_avoid_threats } else { r.avoid_threats }
    }

    pub(super) fn set_route_avoid_threats(&mut self, on: bool, settings: &mut Settings) {
        settings.route_avoid_threats = on;
        self.route.avoid_threats = on;
        if !self.session.state.route.is_empty() {
            self.edit(|st, _| st.route.avoid_threats = on);
        }
    }

    /// The waypoint drawn nearest a screen point, within the exposure tool's click distance.
    pub(super) fn route_hit(&self, pos: Pos2, to_screen: impl Fn(f32, f32) -> Option<Pos2>) -> Option<usize> {
        let pts = self.session.state.route.pts.iter().enumerate();
        pts.filter_map(|(i, p)| to_screen(p.0, p.1).map(|q| (i, q.distance(pos))))
            .filter(|(_, d)| *d <= exposure::HIT_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// A waypoint's ring: how the route is travelled, take the point out, or clear the route.
    pub(super) fn route_menu(&self, i: usize) -> Ring<ROp> {
        let r = &self.session.state.route;
        let other = match r.mode {
            RouteMode::Drive => (RouteMode::Foot, "On foot", "Walk this route instead"),
            RouteMode::Foot => (RouteMode::Drive, "Drive", "Drive this route instead"),
        };
        let mut items = vec![
            Node::leaf(other.1, style::ACCENT, ROp::RouteMode(other.0)).titled(other.2),
            if r.avoid_threats {
                Node::leaf("Ignore threats", style::TEXT_DIM, ROp::RouteAvoidThreats(false)).titled("Take the direct way without detouring around threats")
            } else {
                Node::leaf("Avoid threats", style::ACCENT, ROp::RouteAvoidThreats(true)).titled("Detour around marked Tank, IFV and TOW WEZs and hot infantry pockets")
            },
            Node::leaf("Clear route", style::DANGER, ROp::Route(None)).titled("Remove the whole route"),
        ];
        if r.pts.len() > 1 {
            items.push(Node::leaf("Remove", style::DANGER, ROp::Route(Some(i))).titled("Remove this waypoint").at_bottom());
        }
        Ring::new(format!("Waypoint {} of {}", i + 1, r.pts.len()), items)
    }

    /// The shading under the marks on the 2D map.
    pub(super) fn draw_route_origins(&mut self, ctx: &egui::Context, painter: &egui::Painter, rect: Rect) {
        let rev = self.route.way_rev;
        let Some((px, w, h, _, [x0, y0, x1, y1])) = self.route.image() else { return };
        let r = Rect::from_min_max(self.to_screen(rect, x0, y0), self.to_screen(rect, x1, y1));
        if self.route.tex.as_ref().is_none_or(|t| t.1 != rev) {
            let img = egui::ColorImage::from_rgba_unmultiplied([w, h], px);
            self.route.tex = Some((ctx.load_texture("route-origins", img, egui::TextureOptions::LINEAR), rev));
        }
        if let Some((t, _)) = &self.route.tex {
            painter.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
    }

    /// The route itself, in 2D or 3D: `at` puts a map point on screen and `line` a polyline.
    pub(super) fn draw_route(&self, painter: &egui::Painter, at: impl Fn(f32, f32) -> Option<Pos2>, line: impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>) {
        let stroke = |pts: &[(f32, f32)], w: f32, c: Color32| {
            for run in line(pts) {
                painter.add(Shape::line(run, Stroke::new(w, c)));
            }
        };
        let armed = self.tool == Tool::Route;
        if armed && self.route_mode() == RouteMode::Drive {
            // the roads it can follow, while drawing
            for l in &self.data.roads.lines {
                stroke(l, 1.2, Color32::from_rgba_unmultiplied(255, 255, 255, 110));
            }
        }
        let pts = &self.session.state.route.pts;
        if pts.is_empty() {
            return;
        }
        // moving a waypoint: straight lines to where it goes, until it is dropped
        let moving = match self.drag {
            Drag::Waypoint { idx, to } => Some((idx, to)),
            _ => None,
        };
        let point = |i: usize| moving.filter(|m| m.0 == i).map_or(pts[i], |m| m.1);
        if let Some(way) = self.route.way() {
            let plan = &way.plan;
            if self.session.state.route.avoid_threats {
                if let (Some(base), Some(cmp)) = (&way.baseline, &way.comparison) {
                    let differs = cmp.wezs_cleared > 0 || cmp.wez_m_saved >= 20.0 || (plan.length() - base.length()).abs() > 20.0;
                    if differs {
                        for run in line(&base.line) {
                            painter.extend(Shape::dashed_line(&run, Stroke::new(2.0, Color32::from_rgba_unmultiplied(235, 95, 85, 135)), 8.0, 6.0));
                        }
                    }
                }
            }
            stroke(&plan.line, 7.0, Color32::from_black_alpha(190));
            let risk = self.route.risk.as_ref().filter(|r| r.at.len() == way.samples.len() && r.at.len() > 1);
            match risk {
                Some(r) => {
                    for (k, s) in way.samples.windows(2).enumerate() {
                        stroke(&piece(plan, s[0].dist, s[1].dist), 4.0, risk_color((r.at[k] + r.at[k + 1]) * 0.5));
                    }
                }
                None => stroke(&plan.line, 4.0, Color32::from_gray(225)),
            }
            for &k in plan.blocked.iter().filter(|k| **k + 1 < pts.len()) {
                stroke(&[pts[k], pts[k + 1]], 4.0, style::ENEMY);
                let m = ((pts[k].0 + pts[k + 1].0) * 0.5, (pts[k].1 + pts[k + 1].1) * 0.5);
                if let Some(p) = at(m.0, m.1) {
                    style::label(painter, p, Align2::CENTER_CENTER, "no way through", 12.0, style::ENEMY);
                }
            }
            // the worst spot, when it stands out at all
            let worst = risk.and_then(|r| (0..r.at.len()).max_by(|a, b| r.at[*a].total_cmp(&r.at[*b])).map(|k| (k, r.at[k])));
            if let Some((k, p)) = worst.filter(|w| w.1 >= 0.05) {
                let s = &way.samples[k];
                if let Some(q) = at(s.at.0, s.at.1) {
                    painter.circle(q, 6.0, risk_color(p), Stroke::new(2.0, Color32::BLACK));
                    let txt = format!("{:.0}% seen · {} in", p * 100.0, fmt_clock(s.time));
                    style::label(painter, q + Vec2::new(11.0, 0.0), Align2::LEFT_CENTER, &txt, 12.0, style::TEXT);
                }
            }
        }
        if let Some((i, to)) = moving {
            for j in [i.checked_sub(1), Some(i + 1).filter(|j| *j < pts.len())].into_iter().flatten() {
                stroke(&[pts[j], to], 2.0, style::ACCENT);
            }
        } else if let (true, Some(h), true) = (armed && self.route_drawing, self.hover_world, self.radial.is_none()) {
            stroke(&[pts[pts.len() - 1], h], 1.5, style::ACCENT.gamma_multiply(0.8));
        }
        for i in 0..pts.len() {
            let w = point(i);
            if let Some(p) = at(w.0, w.1) {
                painter.circle(p, 8.0, Color32::from_rgb(24, 27, 32), Stroke::new(2.0, Color32::WHITE));
                painter.text(p, Align2::CENTER_CENTER, (i + 1).to_string(), egui::FontId::proportional(11.0), Color32::WHITE);
            }
        }
    }

    /// Standalone Route tool controls: mode, visibility optimization, threat avoidance, exposure range,
    /// seen-from overlay, and live route summary.
    pub(super) fn route_controls(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        let has_pts = !self.session.state.route.pts.is_empty();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Route").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Done").clicked() {
                    self.tool = Tool::Select;
                    self.route_drawing = false;
                }
                if ui.add_enabled(has_pts, egui::Button::new("Clear").small()).on_hover_text("Remove all route waypoints").clicked() {
                    self.edit(|st, _| st.route.pts.clear());
                }
            });
        });

        // drawing or paused (#422): Esc pauses, a second Esc closes this card
        let (txt, tip) = if self.route_drawing {
            ("Drawing…", "Clicks on the map add waypoints. Press to pause, or Esc.")
        } else {
            ("Resume drawing", "Paused: clicks on the map add nothing. Press to add waypoints again. Esc again closes the route.")
        };
        let b = egui::Button::new(RichText::new(txt).size(12.0).color(style::TEXT)).fill(if self.route_drawing { style::ACCENT } else { Color32::from_rgb(52, 52, 56) });
        if ui.add(b).on_hover_text(tip).clicked() {
            self.route_drawing = !self.route_drawing;
        }

        // Travel mode
        let cur_mode = self.route_mode();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Mode").size(11.5).color(style::TEXT_DIM));
            for (m, name) in [(RouteMode::Drive, "Drive"), (RouteMode::Foot, "Foot")] {
                if ui.selectable_label(cur_mode == m, name).clicked() && cur_mode != m {
                    self.set_route_mode(m);
                }
            }
        });

        // Optimization goal presets
        let cur_stealth = self.session.state.route.stealth.clamp(0.0, 1.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Goal").size(11.5).color(style::TEXT_DIM));
            for g in squadprob_core::session::RouteGoal::ALL {
                let active = (cur_stealth - g.stealth_weight()).abs() < 0.05;
                if ui.selectable_label(active, g.label()).clicked() {
                    let w = g.stealth_weight();
                    self.edit(|st, _| st.route.stealth = w);
                }
            }
        });

        // Fine visibility penalty slider
        let mut pct = (cur_stealth * 100.0).round();
        if ui
            .add(egui::Slider::new(&mut pct, 0.0..=100.0).text("Avoid visibility").suffix("%"))
            .on_hover_text("0% takes the fastest route; higher values detour behind terrain and buildings to stay hidden")
            .changed()
        {
            let w = (pct / 100.0).clamp(0.0, 1.0);
            self.edit(|st, _| st.route.stealth = w);
        }

        // Threat-aware flank avoidance (#533)
        let mut avoid = self.route_avoid_threats(settings);
        if ui
            .checkbox(&mut avoid, "Avoid threats (WEZ & infantry)")
            .on_hover_text("Detour around marked enemy Tank, IFV and TOW WEZs and hot infantry pockets. An estimate.")
            .changed()
        {
            self.set_route_avoid_threats(avoid, settings);
        }

        // Sightline look range for exposure and seen-from shading
        ui.add(egui::Slider::new(&mut self.exposure.range, 200.0..=2000.0).text("Look range").suffix(" m"));
        ui.checkbox(&mut self.route.show_origins, "Show seen-from shading");

        // Route stats summary
        if let Some(p) = self.route.way_plan() {
            let km = if p.length() < 1000.0 { format!("{:.0} m", p.length()) } else { format!("{:.1} km", p.length() / 1000.0) };
            let road = if p.length() > 0.0 { p.on_road / p.length() * 100.0 } else { 0.0 };
            let busy = if self.route.busy() { " · updating…" } else { "" };
            ui.label(RichText::new(format!("{km} · ~{} · {road:.0}% roads{busy}", fmt_clock(p.duration()))).size(11.5));
            if self.session.state.route.avoid_threats {
                if let Some(cmp) = self.route.comparison() {
                    let col = if cmp.wezs_cleared > 0 || cmp.wez_m_saved >= 20.0 {
                        style::CLEARED
                    } else if cmp.flank.wez_exposed_m >= 1.0 {
                        style::ENEMY_TEXT
                    } else {
                        style::TEXT_DIM
                    };
                    ui.label(RichText::new(route::format_flank_comparison(cmp)).size(11.0).color(col));
                }
            }
            if cur_stealth > 0.0 || p.avg_exposure > 0.0 {
                ui.label(
                    RichText::new(format!("Exposure: avg {:.0}% · peak {:.0}%", p.avg_exposure * 100.0, p.peak_exposure * 100.0))
                        .size(11.0)
                        .color(style::TEXT_DIM),
                );
            }
            if let Some(risk) = self.route.total_risk() {
                ui.label(RichText::new(format!("Estimated detection: {:.0}%", risk * 100.0)).size(11.5).color(risk_color(risk)));
            }
        } else if self.session.state.route.pts.len() >= 2 {
            ui.label(RichText::new("Finding route…").size(11.0).color(style::TEXT_DIM));
        } else {
            ui.label(RichText::new("Click waypoints on the 2D or 3D map.").size(11.0).color(style::TEXT_DIM));
        }
    }

    /// One line for the HUD while the tool is armed.
    pub(super) fn route_hud(&self) -> String {
        let r = &self.session.state.route;
        let mode = mode_name(self.route_mode());
        let stealth = if r.stealth > 0.01 { format!(" · {:.0}% stealth", r.stealth * 100.0) } else { String::new() };
        let thr = if r.avoid_threats { " · avoid threats" } else { "" };
        let paused = if self.route_drawing { "" } else { " · paused, Esc again closes" };
        let Some(way) = self.route.way() else {
            let hint = match r.pts.len() {
                _ if !self.route_drawing => "paused, press Resume drawing or Esc again to close",
                0 => "click where it starts",
                1 => "click the next waypoint",
                _ => "finding the way…",
            };
            let roads = if self.data.roads.lines.is_empty() { " · no road data for this map, it follows the ground" } else { "" };
            return format!("Route {mode}{stealth}{thr} · {hint}{roads}");
        };
        let p = &way.plan;
        let km = if p.length() < 1000.0 { format!("{:.0} m", p.length()) } else { format!("{:.1} km", p.length() / 1000.0) };
        let road = if p.length() > 0.0 { p.on_road / p.length() * 100.0 } else { 0.0 };
        let exp = if r.stealth > 0.01 || p.avg_exposure > 0.0 {
            format!(" · avg {:.0}% / peak {:.0}% exposed", p.avg_exposure * 100.0, p.peak_exposure * 100.0)
        } else {
            String::new()
        };
        let flank = if r.avoid_threats {
            way.comparison.as_ref().map(|c| format!(" · {}", route::format_flank_comparison(c))).unwrap_or_default()
        } else {
            String::new()
        };
        let risk = match &self.route.risk {
            Some(k) => format!("{:.0}% chance an enemy sees it", k.total * 100.0),
            None if way.samples.is_empty() => "loading the 3D buildings and trees…".into(),
            None => "working out the risk…".into(),
        };
        format!("Route {mode}{stealth}{thr} · {km}, about {} · {road:.0}% on roads{exp}{flank} · {risk}{paused}", fmt_clock(p.duration()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_join_up_along_the_way() {
        let plan = Plan { line: vec![(0.0, 0.0), (100.0, 0.0), (100.0, 50.0)], dist: vec![0.0, 100.0, 150.0], time: vec![0.0, 10.0, 15.0], ..Plan::default() };
        assert_eq!(piece(&plan, 50.0, 125.0), vec![(50.0, 0.0), (100.0, 0.0), (100.0, 25.0)]);
        assert_eq!(piece(&plan, 125.0, 150.0), vec![(100.0, 25.0), (100.0, 50.0)]);
    }

    #[test]
    fn risk_runs_green_to_red() {
        let (lo, hi) = (risk_color(0.0), risk_color(0.9));
        assert!(lo.g() > lo.r() && hi.r() > hi.g());
    }

    /// Esc in Live with the Route tool (#422): the first stops the drawing and keeps the Route card
    /// open, the second closes it.
    #[test]
    fn esc_stops_route_drawing_before_closing_the_route() {
        let (mut l, _ctx) = testlive::live();
        let mut set = Settings::default();
        l.handle_actions(&[Action::Route], &mut set);
        assert_eq!(l.tool, Tool::Route);
        assert!(l.route_drawing);
        l.route_click((100.0, 100.0), None);
        assert_eq!(l.session.state.route.pts.len(), 1);
        // first Esc: drawing stops, the card stays
        l.handle_actions(&[Action::Select], &mut set);
        assert_eq!(l.tool, Tool::Route);
        assert!(!l.route_drawing);
        // a click while paused adds nothing
        l.route_click((200.0, 200.0), None);
        assert_eq!(l.session.state.route.pts.len(), 1);
        // resumed, it adds again
        l.route_drawing = true;
        l.route_click((300.0, 300.0), None);
        assert_eq!(l.session.state.route.pts.len(), 2);
        l.handle_actions(&[Action::Select], &mut set);
        // second Esc: the Route card closes
        l.handle_actions(&[Action::Select], &mut set);
        assert_eq!(l.tool, Tool::Select);
        assert!(!l.route_drawing);
        // the route itself is kept
        assert_eq!(l.session.state.route.pts.len(), 2);
    }

    /// Esc in Plan mode (#422): it first cancels placing a unit or drawing its route, and only then
    /// clears the selection.
    #[test]
    fn esc_in_plan_mode_cancels_placing_and_drawing_first() {
        let (mut l, _ctx) = testlive::live();
        let mut set = Settings::default();
        l.fork_plan_now();
        assert!(l.plan_view.is_some());
        l.plan_placing = Some(squadprob_core::plan::PlanKind::Squad);
        l.plan_selected_item = Some(7);
        l.handle_actions(&[Action::Select], &mut set);
        assert_eq!(l.plan_placing, None);
        assert_eq!(l.plan_selected_item, Some(7));
        l.plan_drawing_route = true;
        l.handle_actions(&[Action::Select], &mut set);
        assert!(!l.plan_drawing_route);
        assert_eq!(l.plan_selected_item, Some(7));
        assert!(l.plan_view.is_some());
        // nothing left to cancel: now the selection goes
        l.handle_actions(&[Action::Select], &mut set);
        assert_eq!(l.plan_selected_item, None);
        assert!(l.plan_view.is_some());
    }

    #[test]
    fn threat_avoidance_plans_flank_in_background_and_draws_in_2d_and_3d() {
        let (mut l, ctx) = testlive::live();
        let mut set = Settings::default();
        l.apply_lens(crate::store::Lens::Armor, &mut set);
        assert!(set.route_avoid_threats);

        let mut ifv = Mark::new(1, MarkKind::Vehicle, 1000.0, 1500.0, 0.0);
        ifv.vclass = Some("IFV".into());
        l.session.state.marks.push(ifv);
        l.session.revision += 1;

        l.handle_actions(&[Action::Route], &mut set);
        l.route_click((150.0, 900.0), None);
        l.route_click((1850.0, 900.0), None);
        assert!(l.session.state.route.avoid_threats);

        testlive::wait("route grid and flank plan", || {
            l.update_route(&ctx, &set);
            l.route.way_plan().is_some()
        });
        let cmp = l.route.comparison().expect("comparison computed");
        assert_eq!(cmp.wezs_cleared, 1);
        assert!(cmp.direct.wez_exposed_m > 1400.0, "{}", cmp.direct.wez_exposed_m);
        assert_eq!(cmp.flank.wez_hits, 0);
        assert!(l.route_hud().contains("clears 1 Tank/IFV WEZ"), "{}", l.route_hud());

        ctx.run_ui(Default::default(), |ui| {
            let p = ui.painter();
            l.draw_route(p, |x, y| Some(Pos2::new(x * 0.2, y * 0.2)), |pts| vec![pts.iter().map(|q| Pos2::new(q.0 * 0.2, q.1 * 0.2)).collect()]);
            l.draw_route(p, |x, y| (x > 300.0).then(|| Pos2::new(x * 0.2, y * 0.2)), |pts| vec![pts.iter().filter(|q| q.0 > 300.0).map(|q| Pos2::new(q.0 * 0.2, q.1 * 0.2)).collect()]);
        }).textures_delta.clear();
    }
}
