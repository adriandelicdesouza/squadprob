//! The enemy vehicle board (#247): what the enemy unit can have on the field now, what hasn't reached
//! its first spawn, and when lost vehicles can return. In the Losses panel, and as a card on the map.

use super::*;
use squadprob_core::vehicles::{board, Row};

/// How long a heavy vehicle stays highlighted after it became possible (match seconds).
const FRESH_S: f32 = 60.0;
const CARD_W: f32 = 270.0;

/// Remembers how far the match clock was watched, so each arrival is announced once.
#[derive(Default)]
pub(super) struct Watch {
    /// Wall clock (ms) and match clock (s) at the last look.
    last: Option<(i64, f32)>,
}

impl Watch {
    /// The stretch of match time since the last look. None on the first look, and when the clock was
    /// set by hand: what a jump skips over is no news.
    fn step(&mut self, wall: i64, now: f32) -> Option<(f32, f32)> {
        let (w, t) = self.last.replace((wall, now))?;
        let real = (wall - w) as f32 / 1000.0;
        (now > t && (now - t - real).abs() < 2.0).then_some((t, now))
    }
}

/// "T-72B3 can be out now" for the heavy vehicles whose timer ran out within `span`.
fn arrivals(rows: &[Row], span: (f32, f32)) -> Option<String> {
    let said: Vec<String> = rows
        .iter()
        .filter(|r| r.heavy)
        .filter_map(|r| {
            let (at, back) = r.came.filter(|c| c.0 > span.0 && c.0 <= span.1)?;
            Some(format!("{} can be {} now ({})", r.name, if back { "back" } else { "out" }, fmt_clock(at)))
        })
        .collect();
    (!said.is_empty()).then(|| format!("Enemy {}", said.join(", ")))
}

/// The small lines under a vehicle: what is still to come, and what never returns.
fn notes(r: &Row, t: f32) -> Vec<String> {
    let mut out = Vec::new();
    let mut list = |times: &[f32], what: &str| {
        // vehicles due together share a line
        let mut i = 0;
        while i < times.len() {
            let n = times[i..].iter().take_while(|x| **x == times[i]).count();
            let many = if n > 1 { format!("{n} ") } else { String::new() };
            out.push(format!("{many}{what} {} (in {})", fmt_clock(times[i]), fmt_clock((times[i] - t).ceil())));
            i += n;
        }
    };
    list(&r.first, "earliest");
    list(&r.back, "can be back");
    if r.gone > 0 {
        out.push(if r.gone == r.total { "lost for good".into() } else { format!("{} lost for good", r.gone) });
    }
    out
}

impl Live {
    fn vehicle_rows_at(&self, t: f32) -> Vec<Row> {
        let team = self.session.enemy_team();
        let Some(unit) = self.session.unit_of(team).and_then(|u| self.units.get(u)) else { return Vec::new() };
        let st = &self.session.state;
        board(&unit.vehicles, team, &st.losses, &st.marks, t, &self.cfg)
    }

    /// Say it, with a sound, when the running match reaches the moment a heavy enemy vehicle can be out.
    pub(super) fn watch_vehicles(&mut self, sound: bool) {
        if !self.session.clock.running() || !self.session.is_real() {
            self.veh_watch.last = None;
            return;
        }
        let wall = wall_ms();
        if self.veh_watch.last.is_some_and(|l| (0..500).contains(&(wall - l.0))) {
            return;
        }
        let now = self.session.clock.now(wall);
        let Some(span) = self.veh_watch.step(wall, now) else { return };
        if let Some(text) = arrivals(&self.vehicle_rows_at(now), span) {
            self.notice = Some(text);
            if sound {
                crate::chime::play();
            }
        }
    }

    /// The board with its switches, in the Losses panel.
    pub(super) fn vehicles_section(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        ui.label(RichText::new("Enemy vehicles").strong()).on_hover_text(
            "What the enemy unit's timers and your logged losses allow. \"Out\" means it can be on the field, not that it is. Seen: marked on the map as a vehicle.",
        );
        ui.horizontal(|ui| {
            ui.checkbox(&mut settings.pin_vehicles, "Pin to the map");
            ui.checkbox(&mut settings.vehicle_sound, "Sound").on_hover_text("A short sound when a tank, IFV or gun carrier can be out or back");
        });
        self.vehicle_table(ui);
    }

    /// The board as a small card that floats over the map; drag it anywhere.
    pub(super) fn vehicles_card(&mut self, ctx: &egui::Context, settings: &mut Settings) {
        if !settings.pin_vehicles {
            return;
        }
        let rect = self.map_rect;
        let at = Pos2::new(self.chrome_left(rect).max(rect.left() + layout::GAP), self.chrome_top(rect));
        egui::Area::new(egui::Id::unique("vehicle-board")).order(egui::Order::Middle).default_pos(at).constrain_to(rect).movable(true).show(ctx, |ui| {
            layout::card().inner_margin(8.0).show(ui, |ui| {
                ui.set_width(CARD_W - 16.0);
                // before anything is drawn: an area offers its content last frame's size
                let max_h = (rect.height() * 0.45).max(120.0);
                ui.set_max_height(max_h + 30.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new("Enemy vehicles").size(12.0).strong()).selectable(false));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("x").on_hover_text("Unpin. The board stays in the Losses panel.").clicked() {
                            settings.pin_vehicles = false;
                        }
                    });
                });
                egui::ScrollArea::vertical().id_salt("vehicle-board").max_height(max_h).auto_shrink([false, true]).show(ui, |ui| self.vehicle_table(ui));
            });
        });
    }

    fn vehicle_table(&self, ui: &mut egui::Ui) {
        let t = self.view_t;
        let rows = self.vehicle_rows_at(t);
        if rows.is_empty() {
            let why = if self.session.unit_of(self.session.enemy_team()).is_none() { "No enemy unit picked in match setup, so its vehicles are unknown." } else { "The data lists no vehicles for this unit." };
            ui.add(egui::Label::new(RichText::new(why).size(11.0).color(style::TEXT_DIM)).selectable(false));
            return;
        }
        if !self.follow {
            ui.add(egui::Label::new(RichText::new(format!("At {}, where the timeline is", fmt_clock(t))).size(11.0).color(style::ACTIVE)).selectable(false));
        }
        ui.spacing_mut().item_spacing.y = 2.0;
        for r in &rows {
            self.vehicle_row(ui, r, t);
        }
    }

    fn vehicle_row(&self, ui: &mut egui::Ui, r: &Row, t: f32) {
        let notes = notes(r, t);
        let seen = r.seen_t.map(|s| if r.seen > 1 { format!("{} seen {}", r.seen, fmt_clock(s)) } else { format!("seen {}", fmt_clock(s)) });
        let h = 20.0 + notes.len() as f32 * 13.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let fresh = r.heavy && r.came.is_some_and(|c| t - c.0 < FRESH_S);
        p.rect_filled(rect, 3.0, if fresh { style::ACTIVE.gamma_multiply(0.28) } else { Color32::from_white_alpha(8) });
        if fresh {
            p.rect_stroke(rect, 3.0, Stroke::new(1.0, style::ACTIVE), StrokeKind::Inside);
        }
        let y = rect.top() + 10.0;
        let can = r.out > 0;
        p.text(Pos2::new(rect.left() + 6.0, y), Align2::LEFT_CENTER, format!("{}/{}", r.out, r.total), egui::FontId::monospace(12.0), if can { style::ENEMY_TEXT } else { style::TEXT_DIM });
        let right = p.text(Pos2::new(rect.right() - 6.0, y), Align2::RIGHT_CENTER, seen.as_deref().unwrap_or(&r.class), egui::FontId::proportional(11.0), if seen.is_some() { style::ACTIVE } else { style::TEXT_DIM });
        let name = p.with_clip_rect(Rect::from_min_max(rect.min, Pos2::new(right.left() - 6.0, rect.bottom())).intersect(p.clip_rect()));
        let full = name.text(Pos2::new(rect.left() + 42.0, y), Align2::LEFT_CENTER, &r.name, egui::FontId::proportional(12.5), if can { style::TEXT } else { style::TEXT_DIM });
        for (i, n) in notes.iter().enumerate() {
            p.text(Pos2::new(rect.left() + 42.0, rect.top() + 25.0 + i as f32 * 13.0), Align2::LEFT_CENTER, n, egui::FontId::proportional(11.0), style::TEXT_DIM);
        }
        // the whole name, when the line is too narrow for it
        if full.right() > name.clip_rect().right() {
            resp.on_hover_text(&r.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> Live {
        let (mut l, _) = testlive::live();
        let unit = serde_json::json!({"E": {"id": "E", "vehicles": [
            {"type": "T-72", "rawType": "T72", "vehType": "MBT", "count": 1, "delay": 10, "respawn": 20},
            {"type": "Truck", "rawType": "TR", "vehType": "TRAN", "count": 2, "delay": 10, "respawn": 3}
        ]}});
        l.units = Arc::new(serde_json::from_value(unit).unwrap());
        l.session.team2.unit = Some("E".into());
        l
    }

    #[test]
    fn a_tank_is_announced_once_and_a_truck_never() {
        let l = live();
        let rows = l.vehicle_rows_at(600.2);
        assert_eq!(arrivals(&rows, (599.7, 600.2)).as_deref(), Some("Enemy T-72 can be out now (10:00)"));
        assert_eq!(arrivals(&rows, (600.2, 600.7)), None);
        assert_eq!(arrivals(&l.vehicle_rows_at(599.0), (598.0, 599.0)), None);
    }

    #[test]
    fn a_logged_loss_brings_the_tank_back_with_a_warning() {
        let mut l = live();
        l.session.state.losses.push(VehicleLoss { team: 2, vehicle: "T-72".into(), t: 700.0, tickets: 15.0, respawn_min: 20.0, outcome: None });
        let r = &l.vehicle_rows_at(1000.0)[0];
        assert_eq!(notes(r, 1000.0), ["can be back 31:40 (in 15:00)"]);
        assert!(arrivals(&l.vehicle_rows_at(1900.0), (1899.5, 1900.0)).unwrap().contains("can be back now"));
    }

    #[test]
    fn setting_the_clock_by_hand_announces_nothing() {
        let mut w = Watch::default();
        assert_eq!(w.step(0, 100.0), None);
        assert_eq!(w.step(500, 100.5), Some((100.0, 100.5)));
        assert_eq!(w.step(1000, 900.0), None, "set forward");
        assert_eq!(w.step(1500, 50.0), None, "set back");
        // a window left alone for ten minutes still says what it missed
        assert_eq!(w.step(601_500, 650.0), Some((50.0, 650.0)));
    }

    #[test]
    fn a_running_match_gives_notice_and_a_stopped_one_does_not() {
        let mut l = live();
        l.session.clock.start_wall_ms = Some(wall_ms() - 600_500);
        l.veh_watch.last = Some((wall_ms() - 1000, l.now() - 1.0));
        l.watch_vehicles(false);
        assert_eq!(l.notice.take().as_deref(), Some("Enemy T-72 can be out now (10:00)"));
        l.veh_watch.last = Some((wall_ms() - 1000, l.now() - 1.0));
        l.session.clock.stop(wall_ms());
        l.watch_vehicles(false);
        assert!(l.notice.is_none() && l.veh_watch.last.is_none());
    }
}
