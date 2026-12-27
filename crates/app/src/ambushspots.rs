//! Ambush and mine spots (#462): the road spots where engineers, a mine or an AT team would catch the
//! enemy's trucks and not ours, from `squadprob_core::ambush`. Worked out in the background when the flags,
//! the learned data or the 3D scene's surface change.

use super::*;
use squadprob_core::ambush::{self, Inputs, Site};
use squadprob_core::fobmodel::{self, Model};
use squadprob_core::supply;
use std::cell::Cell;

/// The pointer is on a site when this near (m).
const NEAR_M: f32 = 45.0;
/// Radius (m) of the ring round a site.
const RING_M: f32 = 25.0;

/// Everything the scorer depends on.
#[derive(Debug, Clone, PartialEq)]
struct Key {
    enemy: fobmodel::Context,
    ours: fobmodel::Context,
    surface_rev: u64,
    data_rev: u64,
}

struct Ambush {
    key: Key,
    sites: Vec<Site>,
}

/// When the inputs were last looked at: session revision, 5 s bucket, learned data, surface and switch.
type Glance = (u64, i64, u64, u64, bool);

#[derive(Default)]
pub(super) struct AmbushSpots {
    now: Option<Ambush>,
    job: Option<(Key, crate::assets::Job<Ambush>)>,
    glance: Option<Glance>,
    want: Option<Key>,
    /// The site under the pointer, set by the tooltip.
    hot: Cell<Option<usize>>,
    /// Whether the switch was on last frame.
    on: bool,
}

impl Live {
    /// Why there is nothing to show on this map, if so.
    fn no_ambush_reason(&self) -> Option<&'static str> {
        self.no_supply_reason()
    }

    /// Keep the sites in step with the match, in the background.
    pub(super) fn update_ambush(&mut self, ctx: &egui::Context, on: bool) {
        if self.ambush.on != on {
            self.ambush = AmbushSpots { on, ..Default::default() };
        }
        if let Some(r) = self.ambush.job.as_mut().and_then(|j| j.1.take()) {
            self.ambush.job = None;
            self.ambush.now = r.ok().or(self.ambush.now.take());
        }
        let Some((surface, surface_rev)) = self.exposure.surface().filter(|_| on && self.no_ambush_reason().is_none()) else { return };
        let (enemy_team, us, t) = (self.session.enemy_team(), self.session.my_team, self.view_t);
        let glance = (self.session.revision, (t / 5.0).floor() as i64, self.intel.data_rev, surface_rev, on);
        if self.ambush.glance != Some(glance) {
            self.ambush.glance = Some(glance);
            let mut side = |team: u8| {
                let faction = self.session.unit_of(team).and_then(|u| self.units.get(u)).and_then(|u| u.faction.clone());
                let mut c = supply::context(&self.data.layer, &self.session.state, us, team, faction, t);
                // bucket time so small clock ticks don't recompute the traffic
                c.t = (c.t / 120.0).floor() * 120.0;
                c.phase_t = c.phase_t.map(|p| (p / 120.0).floor() * 120.0);
                c
            };
            self.ambush.want = Some(Key { enemy: side(enemy_team), ours: side(us), surface_rev, data_rev: self.intel.data_rev });
        }
        let Some(key) = self.ambush.want.clone().filter(|k| self.ambush.job.is_none() && self.ambush.now.as_ref().is_none_or(|n| n.key != *k)) else { return };
        let (Some(em), Some(om)) = (self.data.layer.main_of(enemy_team).map(|m| (m.x, m.y)), self.data.layer.main_of(us).map(|m| (m.x, m.y))) else { return };
        let (grid, layer, roads, cfg) = (self.data.grid.clone(), self.data.layer.clone(), self.data.roads.clone(), self.cfg);
        let (size, fob_spacing) = ((self.data.meta.width, self.data.meta.height), self.data.meta.fob_exclusion);
        let model = self.intel.fob_model.clone();
        let past_spawns = self.intel.past_spawns_m(size.0, size.1);
        let k = key.clone();
        let job = crate::assets::Job::spawn("ambush-spots", ctx, move || {
            let g = &*grid;
            let model = model.unwrap_or_else(|| Arc::new(Model::fit(Vec::new(), &layer.variant, size.0, size.1)));
            let blocked = Some((g.water.as_slice(), g.w, g.h, g.cell));
            let places = |c: &fobmodel::Context, spawns: &[(f32, f32, f32)]| {
                supply::places(&model, c, &fobmodel::Live { layer: &layer, t, marks: &[], fob_spacing, blocked, arrival: None, guns: &[], past_spawns: spawns })
            };
            let enemy_flow = supply::flow(g, em, &places(&k.enemy, &past_spawns));
            let friendly_flow = supply::flow(g, om, &places(&k.ours, &[]));
            if enemy_flow.is_empty() {
                return Ok(Ambush { key: k, sites: Vec::new() });
            }
            let friendly_flow = if friendly_flow.is_empty() { vec![0.0; enemy_flow.len()] } else { friendly_flow };
            let inp = Inputs { grid: g, roads: &roads, surface: &surface, enemy_flow: &enemy_flow, friendly_flow: &friendly_flow, enemy_main: Some(em), slope_limit: cfg.veh_slope_limit };
            Ok(Ambush { sites: ambush::score(&inp), key: k })
        });
        self.ambush.job = Some((key, job));
    }

    /// The tooltip lines for a point near a site, and note it as the site to highlight.
    pub(super) fn ambush_tip(&self, x: f32, y: f32) -> Vec<String> {
        self.ambush.hot.set(None);
        let Some(a) = self.ambush.now.as_ref().filter(|_| self.ambush.on) else { return Vec::new() };
        let Some(i) = ambush::site_near(&a.sites, x, y, NEAR_M) else { return Vec::new() };
        self.ambush.hot.set(Some(i));
        let s = &a.sites[i];
        let o = &s.overwatch;
        vec![
            format!("Spot {} · estimated score {:.0}%", i + 1, s.score * 100.0),
            format!("Road choke: {}, room to go round ~{:.0} m", s.block.label(), s.bypass_m),
            format!("Slows down at: {}", s.slow.label()),
            format!("Hidden cover {:.0} m away at {}", o.dist, style::grid_ref(o.x, o.y)),
        ]
    }

    /// Ring the sites and mark their cover, in 2D and 3D alike (see `draw_supply`).
    pub(super) fn draw_ambush(&self, painter: &egui::Painter, at: impl Fn(f32, f32) -> Option<Pos2>, line: impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>, ring: impl Fn((f32, f32), f32) -> Vec<Vec<Pos2>>) {
        let Some(a) = self.ambush.now.as_ref().filter(|_| self.ambush.on) else { return };
        let hot = self.ambush.hot.get();
        for (n, s) in a.sites.iter().enumerate() {
            let lit = hot == Some(n);
            let mut top: Option<Pos2> = None;
            for run in ring((s.x, s.y), RING_M) {
                top = run.iter().copied().chain(top).min_by(|p, q| p.y.total_cmp(&q.y));
                painter.add(Shape::line(run.clone(), Stroke::new(if lit { 6.0 } else { 4.5 }, Color32::BLACK)));
                painter.add(Shape::line(run, Stroke::new(if lit { 3.5 } else { 2.5 }, style::FRIEND_TEXT)));
            }
            if let Some(p) = top {
                style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &format!("A{}", n + 1), 12.5, Color32::WHITE);
            }
            if let Some(p) = at(s.overwatch.x, s.overwatch.y) {
                painter.circle(p, if lit { 6.0 } else { 4.0 }, Color32::from_rgb(70, 110, 255), Stroke::new(1.5, Color32::WHITE));
            }
            if lit {
                for run in line(&[(s.overwatch.x, s.overwatch.y), (s.x, s.y)]) {
                    painter.add(Shape::line(run, Stroke::new(1.5, Color32::WHITE)));
                }
                // the way the enemy comes
                for run in line(&[(s.x - s.dir.0 * 60.0, s.y - s.dir.1 * 60.0), (s.x, s.y)]) {
                    painter.add(Shape::line(run, Stroke::new(3.0, Color32::from_rgb(235, 60, 50))));
                }
            }
        }
    }

    /// The switch, for the View panel. Greyed out on a map without roads.
    pub(super) fn ambush_toggle(&self, ui: &mut egui::Ui, settings: &mut Settings) {
        let why = self.no_ambush_reason();
        let enabled = why.is_none() || settings.show_ambush_spots;
        crate::widgets::toggle_row(ui, &mut settings.show_ambush_spots, "Ambush and mine spots", enabled, "Road spots where a mine or an ambush would catch the enemy's trucks and not ours: little room to go round, slow going and a hidden place to shoot from. Hover a spot for the details. An estimate.", why.unwrap_or(""));
    }

    /// The Intel panel part: the switch, the sites and how far to trust them.
    pub(super) fn ambush_section(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        self.ambush_toggle(ui, settings);
        let dim = |s: String| RichText::new(s).size(11.0).color(style::TEXT_DIM);
        if !settings.show_ambush_spots || self.no_ambush_reason().is_some() {
            return;
        }
        let Some(a) = &self.ambush.now else {
            let why = if self.exposure.surface().is_none() { "Waiting for the 3D scene's ground and buildings…" } else { "Working out the spots…" };
            ui.label(dim(why.into()));
            return;
        };
        if a.sites.is_empty() {
            ui.label("No good spot: no road the enemy uses has hidden cover beside it.");
        }
        let mut go = None;
        for (n, s) in a.sites.iter().enumerate() {
            let t = format!("A{}. {}  score {:.0}%", n + 1, style::grid_ref(s.x, s.y), s.score * 100.0);
            if ui.add(egui::Button::new(RichText::new(t).strong().color(style::FRIEND_TEXT)).frame(false)).on_hover_text("Go to this spot").clicked() {
                go = Some((s.x, s.y));
            }
            ui.label(dim(format!(
                "Enemy ~{:.0}% of trips, ours ~{:.0}%. Choke: {}, ~{:.0} m to go round. Slow at: {}. Cover {:.0} m away at {}.",
                s.enemy * 100.0, s.friendly * 100.0, s.block.label(), s.bypass_m, s.slow.label(), s.overwatch.dist, style::grid_ref(s.overwatch.x, s.overwatch.y)
            )));
        }
        ui.label(dim("Estimates from simulated trips and the 3D scene's ground, not from seeing trucks. Check the cover on the ground before you rely on it.".into()));
        if let Some((x, y)) = go {
            self.go_to(x, y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testlive;
    use super::*;
    use squadprob_core::roads::Roads;
    use squadprob_core::viewshed::Surface;

    fn live() -> (Live, egui::Context) {
        let (mut l, ctx) = testlive::live();
        let roads = Roads { lines: vec![vec![(100.0, 1000.0), (1900.0, 1000.0)]], ..Default::default() };
        let mut g = squadprob_core::grid::Grid::build(&l.data.meta, None, &l.data.terrain, &[], &l.cfg);
        g.apply_roads(&roads, &l.cfg);
        l.data.grid = Arc::new(g);
        l.data.roads = Arc::new(roads);
        (l, ctx)
    }

    #[test]
    fn nothing_runs_while_off_and_a_map_without_roads_says_so() {
        let (mut l, ctx) = live();
        l.update_ambush(&ctx, false);
        assert!(l.ambush.job.is_none() && l.ambush.now.is_none());
        let (mut l, ctx) = testlive::live();
        l.update_ambush(&ctx, true);
        assert!(l.ambush.job.is_none() && l.no_ambush_reason().is_some());
    }

    #[test]
    fn sites_come_once_the_surface_is_in_and_the_tip_names_them() {
        let (mut l, ctx) = live();
        l.update_ambush(&ctx, true);
        // no scene yet: waiting, nothing started
        assert!(l.ambush.job.is_none() && l.ambush.now.is_none());
        let (w, h) = (l.data.meta.width, l.data.meta.height);
        // a ridge south of the road hides a pocket from anyone coming along it
        l.exposure.set_surface(Surface::from_fn(w, h, 4.0, 0.0, |x, y| if (1060.0..1100.0).contains(&y) && (700.0..1300.0).contains(&x) { 12.0 } else { 0.0 }));
        testlive::wait("the ambush spots", || {
            l.update_ambush(&ctx, true);
            l.ambush.job.is_none() && l.ambush.now.is_some()
        });
        let a = l.ambush.now.as_ref().unwrap();
        assert!(!a.sites.is_empty());
        let s = a.sites[0];
        assert!(l.ambush_tip(s.x + 5.0, s.y).len() == 4 && l.ambush.hot.get() == Some(0));
        assert!(l.ambush_tip(s.x + 900.0, s.y + 900.0).is_empty() && l.ambush.hot.get().is_none());
        // nothing is worked out again while nothing changes
        l.update_ambush(&ctx, true);
        assert!(l.ambush.job.is_none());
    }
}
