//! Plan mode UI (#167): quick odds, risk-coloured routes, riskiest moment marker, and
//! side-by-side plan scorecard.

use super::*;
use super::route::risk_color;
use squadprob_core::grid::Mobility;
use squadprob_core::plan::{estimate_plan, time_route, PlanKind, PlanScorecard, WALK_MPS};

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
                let grid = self.data.grid.clone();
                let foot_speed = self.cfg.foot_speed.max(WALK_MPS);
                let drive_speed = self.cfg.drive_speed.max(WALK_MPS);
                if let Some(p) = self.session.plans.get_mut(plan_id) {
                    let fork_t = p.fork_t;
                    if let Some(item) = p.item_mut(item_id) {
                        let mut pts: Vec<(f32, f32)> = if item.route.is_empty() {
                            vec![(item.x, item.y), w]
                        } else {
                            let mut v: Vec<(f32, f32)> = item.route.iter().map(|wp| (wp.x, wp.y)).collect();
                            v.push(w);
                            v
                        };
                        let (mob, speed) = if item.kind == PlanKind::Vehicle {
                            (Mobility::Vehicle, drive_speed)
                        } else {
                            (Mobility::Infantry, foot_speed)
                        };
                        if let Some(timed) = time_route(fork_t, speed, &pts, |a, b| {
                            grid.path(a, b, mob)
                                .map(|(_, cost)| cost)
                                .or_else(|| Some(((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()))
                        }) {
                            item.route = timed;
                        } else {
                            let _ = &mut pts;
                        }
                        self.plan_changed();
                        return true;
                    }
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

    pub(super) fn draw_plan_overlay(&self, painter: &egui::Painter, rect: Rect) {
        let Some(plan_id) = self.plan_view else { return };
        let Some(plan) = self.session.plans.get(plan_id) else { return };

        if let Some(sc) = self.plan_scorecards.get(&plan_id) {
            for item_est in &sc.items {
                for seg in &item_est.segments {
                    let a = self.to_screen(rect, seg.from.0, seg.from.1);
                    let b = self.to_screen(rect, seg.to.0, seg.to.1);
                    painter.line_segment([a, b], Stroke::new(6.0, Color32::from_black_alpha(180)));
                    painter.line_segment([a, b], Stroke::new(3.5, risk_color(seg.risk)));
                }
            }
            if let Some(rm) = &sc.riskiest {
                if rm.risk >= 0.02 {
                    let q = self.to_screen(rect, rm.x, rm.y);
                    painter.circle(q, 7.0, risk_color(rm.risk), Stroke::new(2.0, Color32::BLACK));
                    let txt = format!("Riskiest: {:.0}% @ {}", rm.risk * 100.0, fmt_clock(rm.t));
                    style::label(painter, q + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, &txt, 12.0, style::TEXT);
                }
            }
        }

        for item in &plan.items {
            let p = self.to_screen(rect, item.x, item.y);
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
                        if ui.selectable_label(sel, format!("{} ({} pts)", item.label, item.route.len())).clicked() {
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
}
