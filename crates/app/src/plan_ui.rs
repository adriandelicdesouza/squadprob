//! Plan mode UI (#167): quick odds, risk-coloured routes, riskiest moment marker, and
//! side-by-side plan scorecard.

use super::*;
use super::route::risk_color;
use squadprob_core::plan::{estimate_plan, PlanKind, PlanScorecard};

impl Live {
    fn plan_objective(&self) -> Option<(f32, f32)> {
        let flags = self.flags_at(self.view_t);
        let sit = squadprob_core::flags::situation(&self.data.layer, &flags, self.session.my_team, 1.0, 0.4);
        sit.targets.first().map(|t| (t.x, t.y))
    }

    pub(super) fn refresh_plan_scorecards(&mut self) {
        if self.session.plans.is_empty() {
            self.plan_scorecards.clear();
            return;
        }
        let key = (self.plan_rev, self.input_rev);
        if self.plan_score_key == Some(key) {
            return;
        }
        self.plan_score_key = Some(key);
        let base = self.model_input();
        let obj = self.plan_objective();
        self.plan_scorecards.clear();
        for plan in &self.session.plans.list {
            let sc = estimate_plan(plan, &base, obj);
            self.plan_scorecards.insert(plan.id, sc);
        }
    }

    /// Handle a map click when Plan mode is placing a unit or drawing a route.
    pub(super) fn plan_click(&mut self, w: (f32, f32)) -> bool {
        let Some(plan_id) = self.plan_view else { return false };
        if let Some(kind) = self.plan_placing.take() {
            if let Some(p) = self.session.plans.get_mut(plan_id) {
                let n = p.items.iter().filter(|i| i.kind == kind).count() + 1;
                let label = format!("{} {n}", kind.label());
                let id = p.add_item(kind, &label, w.0, w.1);
                self.plan_selected_item = Some(id);
                self.plan_changed();
            }
            return true;
        }
        if self.plan_drawing_route {
            if let Some(item_id) = self.plan_selected_item {
                let (grid, roads, cfg) = (self.data.grid.clone(), self.data.roads.clone(), self.cfg);
                if let Some(p) = self.session.plans.get_mut(plan_id) {
                    if p.extend_route(item_id, w, &grid, &roads, &cfg) {
                        self.plan_changed();
                    } else if let Some(i) = p.item(item_id) {
                        let how = if i.kind == PlanKind::Vehicle { "drive" } else { "walk" };
                        self.notice = Some(format!("No way to {how} there: water, a cliff or the map border is in the way. The route stops where it was."));
                    }
                    return true;
                }
            }
        }
        false
    }

    /// A plan was edited: score it again and save the match.
    fn plan_changed(&mut self) {
        self.plan_rev += 1;
        self.after_change(None);
    }

    fn clear_plan_route(&mut self, plan_id: u64, item: u64) {
        if self.session.plans.get_mut(plan_id).is_some_and(|p| p.set_route(item, Vec::new())) {
            self.plan_changed();
        }
    }

    fn remove_plan_item(&mut self, plan_id: u64, item: u64) {
        if self.session.plans.get_mut(plan_id).is_some_and(|p| p.remove_item(item)) {
            if self.plan_selected_item == Some(item) {
                self.plan_selected_item = None;
                self.plan_drawing_route = false;
            }
            self.plan_changed();
        }
    }

    /// Whether the next map click places a plan unit or adds a way-point.
    pub(super) fn plan_armed(&self) -> bool {
        self.plan_view.is_some() && (self.plan_placing.is_some() || (self.plan_drawing_route && self.plan_selected_item.is_some()))
    }

    /// The viewed plan's routes, riskiest point and units, in 2D or 3D: `at` puts a map point on
    /// screen and `line` a polyline (see `draw_route`).
    pub(super) fn draw_plan_overlay(&self, painter: &egui::Painter, at: impl Fn(f32, f32) -> Option<Pos2>, line: impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>) {
        let Some(plan_id) = self.plan_view else { return };
        let Some(plan) = self.session.plans.get(plan_id) else { return };
        let stroke = |pts: &[(f32, f32)], w: f32, c: Color32| {
            for run in line(pts) {
                painter.add(Shape::line(run, Stroke::new(w, c)));
            }
        };
        for item in &plan.items {
            let pts: Vec<(f32, f32)> = item.route.iter().map(|w| (w.x, w.y)).collect();
            if pts.len() >= 2 {
                stroke(&pts, 6.0, Color32::from_black_alpha(180));
                stroke(&pts, 3.5, Color32::from_gray(225));
            }
        }
        if let Some(sc) = self.plan_scorecards.get(&plan_id) {
            for seg in sc.items.iter().flat_map(|i| &i.segments) {
                stroke(&[seg.from, seg.to], 3.5, risk_color(seg.risk));
            }
        }
        for item in &plan.items {
            for w in item.route.iter().skip(1).filter(|w| !w.via) {
                if let Some(p) = at(w.x, w.y) {
                    painter.circle(p, 3.5, Color32::WHITE, Stroke::new(1.5, Color32::BLACK));
                }
            }
        }
        if let Some(rm) = self.plan_scorecards.get(&plan_id).and_then(|sc| sc.riskiest.as_ref()).filter(|rm| rm.risk >= 0.02) {
            if let Some(q) = at(rm.x, rm.y) {
                painter.circle(q, 7.0, risk_color(rm.risk), Stroke::new(2.0, Color32::BLACK));
                let txt = format!("Riskiest: {:.0}% @ {}", rm.risk * 100.0, fmt_clock(rm.t));
                style::label(painter, q + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, &txt, 12.0, style::TEXT);
            }
        }
        for item in &plan.items {
            let Some(p) = at(item.x, item.y) else { continue };
            let sel = self.plan_selected_item == Some(item.id);
            let r = if sel { 9.0 } else { 7.0 };
            painter.circle(
                p,
                r,
                style::FRIEND,
                Stroke::new(if sel { 2.5 } else { 1.5 }, if sel { style::ACCENT } else { Color32::BLACK }),
            );
            style::label(painter, p + Vec2::new(0.0, r + 3.0), Align2::CENTER_TOP, &item.label, 11.5, style::FRIEND_TEXT);
        }
    }

    pub(super) fn plan_section(&mut self, ui: &mut egui::Ui) {
        self.refresh_plan_scorecards();

        ui.horizontal(|ui| {
            if ui.button("+ Fork plan (P)").clicked() {
                let t = self.now();
                let name = format!("Plan {}", self.session.plans.list.len() + 1);
                let id = self.session.plans.fork(&self.session.state, t, &name);
                self.plan_view = Some(id);
                self.follow = false;
                self.plan_changed();
            }
            if self.plan_view.is_some() && ui.button("Return to Live (L)").clicked() {
                self.plan_view = None;
                self.plan_placing = None;
                self.plan_drawing_route = false;
                self.follow = true;
            }
        });

        if self.session.plans.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new("No plans forked yet. Press P or click '+ Fork plan' to compare routes.").size(11.5).color(style::TEXT_DIM));
            return;
        }

        ui.separator();
        ui.label(RichText::new("Plans").strong());

        let mut switch_to: Option<u64> = None;
        let mut dup_id: Option<u64> = None;
        let mut del_id: Option<u64> = None;

        for plan in &self.session.plans.list {
            let active = self.plan_view == Some(plan.id);
            ui.horizontal(|ui| {
                if ui.selectable_label(active, format!("{} (t={})", plan.name, fmt_clock(plan.fork_t))).clicked() {
                    switch_to = Some(plan.id);
                }
                if ui.small_button("Dup").clicked() {
                    dup_id = Some(plan.id);
                }
                if ui.small_button("Del").clicked() {
                    del_id = Some(plan.id);
                }
            });
        }

        if let Some(id) = switch_to {
            self.plan_view = Some(id);
            self.plan_selected_item = None;
            self.plan_drawing_route = false;
            self.plan_placing = None;
        }
        if let Some(id) = dup_id {
            if let Some(new_id) = self.session.plans.duplicate(id) {
                self.plan_view = Some(new_id);
                self.plan_changed();
            }
        }
        if let Some(id) = del_id {
            self.session.plans.delete(id);
            if self.plan_view == Some(id) {
                self.plan_view = None;
            }
            self.plan_changed();
        }

        if let Some(plan_id) = self.plan_view {
            ui.separator();
            ui.label(RichText::new("Place unit in plan").strong());
            ui.horizontal_wrapped(|ui| {
                for kind in PlanKind::ALL {
                    let on = self.plan_placing == Some(kind);
                    if ui.selectable_label(on, kind.label()).clicked() {
                        self.plan_placing = if on { None } else { Some(kind) };
                        self.plan_drawing_route = false;
                    }
                }
            });

            let mut remove_item = None;
            let mut clear_route = None;
            if let Some(plan) = self.session.plans.get(plan_id) {
                for item in &plan.items {
                    let sel = self.plan_selected_item == Some(item.id);
                    ui.horizontal(|ui| {
                        if ui.selectable_label(sel, format!("{} ({} pts)", item.label, item.clicked())).clicked() {
                            self.plan_selected_item = Some(item.id);
                        }
                        if ui.small_button("Clear").clicked() {
                            clear_route = Some(item.id);
                        }
                        if ui.small_button("×").clicked() {
                            remove_item = Some(item.id);
                        }
                    });
                }
            }
            if let Some(id) = clear_route {
                self.clear_plan_route(plan_id, id);
            }
            if let Some(id) = remove_item {
                self.remove_plan_item(plan_id, id);
            }

            if self.plan_selected_item.is_some() {
                let draw_on = self.plan_drawing_route;
                if ui.selectable_label(draw_on, if draw_on { "Drawing route (click map)..." } else { "Draw route for selected unit" }).clicked() {
                    self.plan_drawing_route = !draw_on;
                    self.plan_placing = None;
                }
            }
        }

        // Side-by-side scorecard
        ui.separator();
        ui.label(RichText::new("Plan Scorecard (side by side)").strong());
        let cards: Vec<&PlanScorecard> = self
            .session
            .plans
            .list
            .iter()
            .filter_map(|p| self.plan_scorecards.get(&p.id))
            .collect();

        if !cards.is_empty() {
            egui::Grid::new("plan-scorecard-grid").striped(true).spacing(Vec2::new(8.0, 4.0)).show(ui, |ui| {
                ui.label(RichText::new("Plan").size(11.0).color(style::TEXT_DIM));
                ui.label(RichText::new("To Obj").size(11.0).color(style::TEXT_DIM));
                ui.label(RichText::new("Detect").size(11.0).color(style::TEXT_DIM));
                ui.label(RichText::new("Losses").size(11.0).color(style::TEXT_DIM));
                ui.label(RichText::new("Riskiest").size(11.0).color(style::TEXT_DIM));
                ui.end_row();

                for sc in &cards {
                    let active = self.plan_view == Some(sc.plan_id);
                    if ui.selectable_label(active, &sc.plan_name).clicked() {
                        self.plan_view = Some(sc.plan_id);
                    }
                    let obj = sc.time_to_objective.map(fmt_clock).unwrap_or_else(|| "–".into());
                    ui.label(obj);
                    ui.label(RichText::new(format!("{:.0}%", sc.detection_chance * 100.0)).color(risk_color(sc.detection_chance)));
                    ui.label(format!("{:.1}", sc.expected_losses));
                    let peak = sc
                        .riskiest
                        .as_ref()
                        .map(|r| format!("{:.0}% @ {}", r.risk * 100.0, fmt_clock(r.t)))
                        .unwrap_or_else(|| "–".into());
                    ui.label(peak);
                    ui.end_row();
                }
            });
            if let Some(last) = cards.last() {
                ui.label(RichText::new(format!("Quick estimate: {:.1} ms", last.elapsed_ms)).size(10.5).color(style::TEXT_DIM));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testlive;
    use super::*;

    /// The saved state after an edit: a new revision, waiting to be written.
    fn saved(l: &mut Live, what: &str, f: impl FnOnce(&mut Live)) {
        l.dirty_save = None;
        let rev = l.session.revision;
        f(l);
        assert!(l.session.revision > rev && l.dirty_save.is_some(), "{what} is not saved");
    }

    #[test]
    fn every_plan_edit_is_saved() {
        let (mut l, _) = testlive::live();
        saved(&mut l, "forking", |l| {
            l.fork_plan_now();
        });
        let plan = l.plan_view.unwrap();
        l.plan_placing = Some(PlanKind::Squad);
        saved(&mut l, "placing", |l| assert!(l.plan_click((500.0, 500.0))));
        let item = l.plan_selected_item.unwrap();
        l.plan_drawing_route = true;
        saved(&mut l, "a waypoint", |l| assert!(l.plan_click((800.0, 500.0))));
        assert!(l.session.plans.get(plan).unwrap().item(item).unwrap().route.len() >= 2);
        saved(&mut l, "clearing the route", |l| l.clear_plan_route(plan, item));
        assert!(l.session.plans.get(plan).unwrap().item(item).unwrap().route.is_empty());
        saved(&mut l, "removing the unit", |l| l.remove_plan_item(plan, item));
        assert!(l.session.plans.get(plan).unwrap().items.is_empty() && !l.plan_drawing_route);
    }

    #[test]
    fn clicks_belong_to_the_plan_only_while_it_is_placing_or_drawing() {
        let (mut l, _) = testlive::live();
        l.plan_placing = Some(PlanKind::Squad);
        assert!(!l.plan_armed(), "no plan is open");
        l.fork_plan_now();
        assert!(l.plan_armed() && l.plan_click((500.0, 500.0)));
        assert!(!l.plan_armed() && !l.plan_click((600.0, 500.0)));
        l.plan_drawing_route = true;
        assert!(l.plan_armed() && l.plan_click((600.0, 500.0)));
        assert!(l.session.state.marks.is_empty(), "nothing goes to the live marks");
    }

    #[test]
    fn the_3d_view_has_the_units_of_the_viewed_plan_only() {
        let (mut l, _) = testlive::live();
        for x in [400.0, 1600.0] {
            l.fork_plan_now();
            l.plan_placing = Some(PlanKind::Hab);
            assert!(l.plan_click((x, 500.0)));
        }
        assert_eq!(l.units3d().iter().map(|u| u.x).collect::<Vec<_>>(), [1600.0]);
        l.plan_view = None;
        assert!(l.units3d().is_empty());
    }
}
