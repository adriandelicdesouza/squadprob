//! Supply roads (#364): the roads a side's logistics trucks are likely to use, and the best places to stop
//! them, from `squadprob_core::supply`. Worked out in the background when the flags, the marked FOBs, our
//! units or what was learned from past matches change.

use super::*;
use crate::store::SupplyView;
use squadprob_core::emplacement::FOB_RADIUS;
use squadprob_core::fobmodel::{self, Context, Model};
use squadprob_core::supply::{self, Forecast, Stretch, Unit};

pub(super) const VIEWS: [(&str, SupplyView); 3] = [("Off", SupplyView::Off), ("Enemy trucks", SupplyView::Enemy), ("Our trucks", SupplyView::Ours)];

/// Everything the forecast depends on.
#[derive(Debug, Clone, PartialEq)]
struct Key {
    view: SupplyView,
    ctx: Context,
    /// The FOBs marked for that side. Without any, the likely places count.
    fobs: Vec<(f32, f32)>,
    /// Who could wait at the spots, with their names.
    units: Vec<(String, Unit)>,
    /// What was learned from past matches.
    data_rev: u64,
}

struct Supply {
    key: Key,
    forecast: Forecast,
    roads: Vec<Stretch>,
    /// Per spot: who can be there first (index into the key's units), and in how many seconds.
    first: Vec<Option<(usize, f32)>>,
}

/// When the inputs were last looked at: session revision, 5 s bucket, learned data and view.
type Glance = (u64, i64, u64, SupplyView);

#[derive(Default)]
pub(super) struct SupplyRoads {
    /// Copy of Settings.supply_roads.
    view: SupplyView,
    now: Option<Supply>,
    job: Option<(Key, crate::assets::Job<Supply>)>,
    glance: Option<Glance>,
    /// What the forecast should be for.
    want: Option<Key>,
}

/// Light where few trucks pass, the side's own colour where most do.
fn color(view: SupplyView, share: f32) -> Color32 {
    let (few, most) = match view {
        SupplyView::Ours => ([150.0, 240.0, 255.0], [20.0, 70.0, 235.0]),
        _ => ([255.0, 225.0, 40.0], [225.0, 20.0, 20.0]),
    };
    let f = share.clamp(0.0, 1.0).powf(0.8);
    let c = |i: usize| (few[i] + (most[i] - few[i]) * f) as u8;
    Color32::from_rgb(c(0), c(1), c(2))
}

impl Live {
    /// Why there is nothing to show on this map, if so.
    pub(super) fn no_supply_reason(&self) -> Option<&'static str> {
        self.data.roads.lines.is_empty().then_some("no road data for this map")
    }

    /// The FOBs marked for the side whose trucks are on show. A HAB with no FOB marked in range counts too, as
    /// its radio is near.
    fn supply_fobs(&self, ours: bool, t: f32) -> Vec<(f32, f32)> {
        let on = |fob: bool| {
            let kind = move |m: &&Mark| match (m.kind, m.friendly) {
                (MarkKind::Fob, _) => !ours && fob,
                (MarkKind::Hab, _) => !ours && !fob,
                (MarkKind::Friendly, Some(FriendlyKind::Fob)) => ours && fob,
                (MarkKind::Friendly, Some(FriendlyKind::Hab)) => ours && !fob,
                _ => false,
            };
            self.session.state.marks.iter().filter(move |m| m.active_at(t)).filter(kind).map(|m| (m.x, m.y))
        };
        let mut out: Vec<(f32, f32)> = on(true).collect();
        for h in on(false) {
            if !out.iter().any(|f| (f.0 - h.0).hypot(f.1 - h.1) <= FOB_RADIUS) {
                out.push(h);
            }
        }
        out
    }

    /// Who could go and wait for the trucks of `team`: the units and spawns marked for the other side, or
    /// someone driving from their main when none is.
    fn supply_units(&self, team: u8, t: f32) -> Vec<(String, Unit)> {
        let us = team != self.session.my_team;
        let mut out: Vec<(String, Unit)> = Vec::new();
        for m in self.session.state.marks.iter().filter(|m| m.active_at(t)) {
            let unit = |drives| Unit { x: m.x, y: m.y, drives, delay: 0.0 };
            match (m.kind, m.friendly) {
                (MarkKind::Friendly, Some(k)) if us && k.moves() => {
                    let name = if m.label.is_empty() { format!("our {}", k.label().to_lowercase()) } else { m.label.clone() };
                    out.push((name, unit(k == FriendlyKind::Vehicle)));
                }
                (MarkKind::Hab, _) if !us => out.push(("from their HAB".into(), unit(false))),
                (MarkKind::Rally, _) if !us => out.push(("from their rally".into(), unit(false))),
                _ => {}
            }
        }
        let other = if team == 1 { 2 } else { 1 };
        if let (true, Some(m)) = (out.is_empty(), self.data.layer.main_of(other)) {
            let whose = if us { "from our main" } else { "from their main" };
            out.push((whose.into(), Unit { x: m.x, y: m.y, drives: true, delay: self.cfg.mount_delay }));
        }
        out
    }

    /// Keep the forecast in step with the match, in the background.
    pub(super) fn update_supply(&mut self, ctx: &egui::Context, view: SupplyView) {
        let s = &mut self.supply;
        if s.view != view {
            *s = SupplyRoads { view, ..Default::default() };
        }
        if let Some(r) = s.job.as_mut().and_then(|j| j.1.take()) {
            s.job = None;
            s.now = r.ok().or(s.now.take());
        }
        if view == SupplyView::Off || self.no_supply_reason().is_some() {
            return;
        }
        let ours = view == SupplyView::Ours;
        let (team, t) = (if ours { self.session.my_team } else { self.session.enemy_team() }, self.view_t);
        let glance = (self.session.revision, (t / 5.0).floor() as i64, self.intel.data_rev, view);
        if self.supply.glance != Some(glance) {
            self.supply.glance = Some(glance);
            let faction = self.session.unit_of(team).and_then(|u| self.units.get(u)).and_then(|u| u.faction.clone());
            let mut key_ctx = supply::context(&self.data.layer, &self.session.state, self.session.my_team, team, faction, t);
            // Bucket time so small clock ticks don't recompute the entire road forecast.
            key_ctx.t = (key_ctx.t / 120.0).floor() * 120.0;
            key_ctx.phase_t = key_ctx.phase_t.map(|p| (p / 120.0).floor() * 120.0);
            self.supply.want = Some(Key {
                view,
                ctx: key_ctx,
                fobs: self.supply_fobs(ours, t),
                units: self.supply_units(team, t),
                data_rev: self.intel.data_rev,
            });
        }
        let Some(key) = self.supply.want.clone().filter(|k| self.supply.job.is_none() && self.supply.now.as_ref().is_none_or(|n| n.key != *k)) else { return };
        let Some(main) = self.data.layer.main_of(team).map(|m| (m.x, m.y)) else { return };
        let (grid, layer, roads, cfg) = (self.data.grid.clone(), self.data.layer.clone(), self.data.roads.clone(), self.cfg);
        let (size, fob_spacing) = ((self.data.meta.width, self.data.meta.height), self.data.meta.fob_exclusion);
        let model = self.intel.fob_model.clone();
        let past_spawns = if ours { Vec::new() } else { self.intel.past_spawns_m(size.0, size.1) };
        let k = key.clone();
        let job = crate::assets::Job::spawn("supply-roads", ctx, move || {
            let g = &*grid;
            let places: Vec<supply::Place> = if k.fobs.is_empty() {
                // until past matches are in, the usual distance from the flags has to do
                let model = model.unwrap_or_else(|| Arc::new(Model::fit(Vec::new(), &layer.variant, size.0, size.1)));
                let blocked = Some((g.water.as_slice(), g.w, g.h, g.cell));
                supply::places(&model, &k.ctx, &fobmodel::Live { layer: &layer, t, marks: &[], fob_spacing, blocked, arrival: None, guns: &[], past_spawns: &past_spawns })
            } else {
                k.fobs.iter().map(|f| (f.0, f.1, 1.0)).collect()
            };
            let forecast = supply::forecast(g, &roads, &layer, main, &places, &k.fobs, &cfg);
            let units: Vec<Unit> = k.units.iter().map(|u| u.1.clone()).collect();
            let first = forecast.spots.iter().map(|s| supply::soonest(g, &cfg, &units, s.x, s.y)).collect();
            Ok(Supply { roads: supply::stretches(g, &roads, &forecast.flow), forecast, first, key: k })
        });
        self.supply.job = Some((key, job));
    }

    /// Colour the roads and ring the spots, in 2D and 3D alike (see `draw_fobs` and `draw_route`).
    pub(super) fn draw_supply(&self, painter: &egui::Painter, line: impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>, ring: impl Fn((f32, f32), f32) -> Vec<Vec<Pos2>>) {
        let Some(s) = &self.supply.now else { return };
        for r in &s.roads {
            for run in line(&r.line) {
                let w = 2.5 + 4.0 * r.share;
                painter.add(Shape::line(run.clone(), Stroke::new(w + 2.0, Color32::from_black_alpha(150))));
                painter.add(Shape::line(run, Stroke::new(w, color(s.key.view, r.share))));
            }
        }
        for (n, spot) in s.forecast.spots.iter().enumerate() {
            let mut top: Option<Pos2> = None;
            for run in ring((spot.x, spot.y), supply::CATCH_R) {
                top = run.iter().copied().chain(top).min_by(|a, b| a.y.total_cmp(&b.y));
                painter.add(Shape::line(run.clone(), Stroke::new(4.5, Color32::BLACK)));
                painter.add(Shape::line(run, Stroke::new(2.5, Color32::WHITE)));
            }
            if let Some(p) = top {
                style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &format!("{} · ~{:.0}%", n + 1, spot.share * 100.0), 12.5, Color32::WHITE);
            }
        }
    }

    /// The three choices, for the View and Intel panels. Greyed out on a map without roads.
    pub(super) fn supply_choice(&self, ui: &mut egui::Ui, settings: &mut Settings) {
        let why = self.no_supply_reason();
        ui.add_enabled_ui(why.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (n, v) in VIEWS {
                    ui.selectable_value(&mut settings.supply_roads, v, n);
                }
            });
        });
        if let Some(why) = why {
            ui.label(RichText::new(format!("Not available: {why}")).size(11.0).color(style::TEXT_DIM));
        }
    }

    /// The supply part of the Intel panel: whose trucks, the spots and how far to trust them.
    pub(super) fn supply_section(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        self.supply_choice(ui, settings);
        let dim = |s: String| RichText::new(s).size(11.0).color(style::TEXT_DIM);
        if self.supply.view == SupplyView::Off || self.no_supply_reason().is_some() {
            return;
        }
        let Some(s) = &self.supply.now else {
            ui.label(dim("Working out the trips…".into()));
            return;
        };
        let ours = s.key.view == SupplyView::Ours;
        let (their, trucks) = if ours { ("our", "Our trucks") } else { ("their", "Their trucks") };
        ui.label(dim(match s.key.fobs.len() {
            0 => format!("Trips from {their} main to where {their} FOBs are likely"),
            1 => format!("Trips from {their} main to the FOB you marked"),
            n => format!("Trips from {their} main to the {n} FOBs you marked"),
        }));
        let f = &s.forecast;
        if f.flow.is_empty() {
            ui.label(format!("{trucks} can't get out of this main by road. Supply has to come by boat or helicopter."));
            return;
        }
        if f.spots.is_empty() {
            ui.label("No good spot: the roads they use are all too close to a main or to the FOB.");
        }
        let mut go = None;
        for (n, spot) in f.spots.iter().enumerate() {
            let t = format!("{}. {}  ~{:.0}% of trips", n + 1, style::grid_ref(spot.x, spot.y), spot.share * 100.0);
            let c = if ours { style::FRIEND_TEXT } else { style::ENEMY_TEXT };
            if ui.add(egui::Button::new(RichText::new(t).strong().color(c)).frame(false)).on_hover_text("Go to this spot").clicked() {
                go = Some((spot.x, spot.y));
            }
            ui.label(dim(format!("A truck passes {} after leaving {their} main, the first at about {}", fmt_clock(spot.drive), fmt_clock(self.cfg.mount_delay + spot.drive))));
            if let Some((who, secs)) = s.first.get(n).copied().flatten() {
                let (name, unit) = &s.key.units[who];
                let how = if unit.drives { "driving" } else { "on foot" };
                let time = fmt_clock(secs);
                ui.label(dim(if ours { format!("The enemy can be there in {time}, {how} {name}") } else if name.starts_with("from") { format!("You can be there in {time}, {how} {name}") } else { format!("{name} can be there in {time}, {how}") }));
            }
        }
        if f.spots.len() > 1 {
            ui.label(format!("All {} together: ~{:.0}% of trips", f.spots.len(), f.together * 100.0));
        }
        ui.label(dim(format!(
            "Estimates from simulated trips by road, not trucks anyone saw. Helicopters are not counted. Spots stay {:.0} m away from protection zones; your server may ask for more.",
            supply::MAIN_MARGIN
        )));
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

    /// The test map with one road between the mains and one round the north.
    fn live() -> (Live, egui::Context) {
        let (mut l, ctx) = testlive::live();
        let roads = Roads { lines: vec![vec![(100.0, 1000.0), (1900.0, 1000.0)], vec![(1900.0, 1000.0), (1900.0, 300.0), (400.0, 300.0)]], ..Default::default() };
        let mut g = squadprob_core::grid::Grid::build(&l.data.meta, None, &l.data.terrain, &[], &l.cfg);
        g.apply_roads(&roads, &l.cfg);
        l.data.grid = Arc::new(g);
        l.data.roads = Arc::new(roads);
        (l, ctx)
    }

    fn settle(l: &mut Live, ctx: &egui::Context, view: SupplyView) {
        testlive::wait("the supply roads", || {
            l.update_supply(ctx, view);
            l.supply.job.is_none()
        });
    }

    #[test]
    fn marking_and_removing_a_fob_changes_the_roads() {
        let (mut l, ctx) = live();
        settle(&mut l, &ctx, SupplyView::Enemy);
        let guess = l.supply.now.as_ref().unwrap().forecast.clone();
        assert!(!guess.spots.is_empty());
        // a FOB in the north west: trucks take the northern road
        let id = l.place_spec(MarkKind::Fob, 450.0, 320.0, None, None, None, None, None, None);
        settle(&mut l, &ctx, SupplyView::Enemy);
        let s = l.supply.now.as_ref().unwrap();
        assert_eq!(s.key.fobs, vec![(450.0, 320.0)]);
        assert!(s.forecast.spots[0].y < 400.0 && s.forecast.spots[0].share > 0.5, "{:?}", s.forecast.spots);
        l.edit(|st, _| st.marks.retain(|m| m.id != id));
        settle(&mut l, &ctx, SupplyView::Enemy);
        assert_eq!(l.supply.now.as_ref().unwrap().forecast, guess);
    }

    #[test]
    fn nothing_is_worked_out_again_while_nothing_changes() {
        let (mut l, ctx) = live();
        settle(&mut l, &ctx, SupplyView::Enemy);
        // time passes and a contact is marked: the same trips
        l.view_t += 30.0;
        l.place_spec(MarkKind::Seen, 900.0, 900.0, None, None, None, None, None, None);
        l.update_supply(&ctx, SupplyView::Enemy);
        assert!(l.supply.job.is_none());
        l.update_supply(&ctx, SupplyView::Off);
        assert!(l.supply.now.is_none());
    }

    #[test]
    fn each_side_has_its_own_fobs_and_ambushers() {
        let (mut l, ctx) = live();
        l.place_spec(MarkKind::Friendly, 1500.0, 1000.0, None, None, None, None, Some(FriendlyKind::Fob), None);
        l.place_spec(MarkKind::Friendly, 1000.0, 900.0, None, None, None, None, Some(FriendlyKind::Squad), None);
        settle(&mut l, &ctx, SupplyView::Enemy);
        let s = l.supply.now.as_ref().unwrap();
        assert!(s.key.fobs.is_empty());
        assert_eq!(s.key.units.iter().map(|u| u.0.as_str()).collect::<Vec<_>>(), ["SQ2"]);
        settle(&mut l, &ctx, SupplyView::Ours);
        let s = l.supply.now.as_ref().unwrap();
        assert_eq!(s.key.fobs, vec![(1500.0, 1000.0)]);
        assert_eq!(s.key.units.iter().map(|u| u.0.as_str()).collect::<Vec<_>>(), ["from their main"]);
        // our trucks come from the west
        assert!(s.forecast.spots[0].x < 1300.0 && s.first[0].is_some());
        // an enemy HAB is where they come from, and with no FOB marked near it, where their trucks go
        l.place_spec(MarkKind::Hab, 1300.0, 700.0, None, None, None, None, None, None);
        settle(&mut l, &ctx, SupplyView::Ours);
        assert_eq!(l.supply.now.as_ref().unwrap().key.units[0].0, "from their HAB");
        settle(&mut l, &ctx, SupplyView::Enemy);
        assert_eq!(l.supply.now.as_ref().unwrap().key.fobs, vec![(1300.0, 700.0)]);
    }

    #[test]
    fn a_map_without_roads_says_so() {
        let (mut l, ctx) = testlive::live();
        l.update_supply(&ctx, SupplyView::Enemy);
        assert!(l.supply.job.is_none() && l.no_supply_reason().is_some());
    }
}
