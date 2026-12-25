//! The Welcome screen: the first thing on boot, before any map or layer is chosen. It picks the
//! mode (Live Match, Scenario Builder, Planning Tool) and gives direct access to Settings and the Tutorial.

use crate::style;
use egui::{Color32, RichText, Sense, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WelcomeOutcome {
    Live,
    Scenario,
    Planning,
    Stats,
    Tutorial,
    Settings,
}

/// The three modes, in the order they are shown. Each is `(outcome, title, blurb)`.
pub const MODES: [(WelcomeOutcome, &str, &str); 3] = [
    (WelcomeOutcome::Live, "Live Match", "Follow a match as it happens: contacts, flags, marks and the enemy forecast."),
    (WelcomeOutcome::Scenario, "Scenario Builder", "Build a setup by hand (positions, spawns, waves and rules), save it, and run it in Plan mode."),
    (WelcomeOutcome::Planning, "Planning Tool", "Open a match and plan straight away: a plan is forked at the start, and Live keeps running."),
];

pub fn ui(ui: &mut egui::Ui) -> Option<WelcomeOutcome> {
    let mut out = None;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Settings").on_hover_text("Homeserver, token, local data and hotkeys").clicked() {
                out = Some(WelcomeOutcome::Settings);
            }
            if ui.button("Tutorial").on_hover_text("Quick-start guide for running a match in squadprob").clicked() {
                out = Some(WelcomeOutcome::Tutorial);
            }
            if ui.button("Stat Tracker").on_hover_text("Standalone kit stats, scoreboard screenshot parser, medals, and ranks").clicked() {
                out = Some(WelcomeOutcome::Stats);
            }
        });
    });
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.12);
        ui.label(RichText::new("squadprob").font(style::logo_font(44.0)).color(style::ACCENT));
        ui.label(RichText::new(format!("v{}  ·  choose how to start", env!("CARGO_PKG_VERSION"))).size(14.0).color(style::TEXT_DIM));
        ui.add_space(28.0);

        let card = Vec2::new(300.0, 210.0);
        let gap = 18.0;
        let total = card.x * 3.0 + gap * 2.0;
        let left = ((ui.available_width() - total) * 0.5).max(0.0);
        ui.horizontal_top(|ui| {
            ui.add_space(left);
            for (i, (kind, title, blurb)) in MODES.iter().enumerate() {
                if i > 0 {
                    ui.add_space(gap);
                }
                let (rect, resp) = ui.allocate_exact_size(card, Sense::click());
                let hot = resp.hovered();
                let p = ui.painter();
                p.rect_filled(rect, 6.0, if hot { style::PANEL_2 } else { style::PANEL });
                p.rect_stroke(rect, 6.0, egui::Stroke::new(if hot { 2.0 } else { 1.0 }, if hot { style::ACCENT } else { Color32::from_white_alpha(30) }), egui::StrokeKind::Inside);
                p.text(rect.min + Vec2::new(18.0, 18.0), egui::Align2::LEFT_TOP, format!("{}", i + 1), style::logo_font(20.0), style::ACCENT);
                p.text(rect.min + Vec2::new(18.0, 56.0), egui::Align2::LEFT_TOP, *title, style::logo_font(24.0), style::TEXT);
                let body = egui::Rect::from_min_max(rect.min + Vec2::new(18.0, 100.0), rect.max - Vec2::new(18.0, 14.0));
                let galley = p.layout(blurb.to_string(), egui::FontId::proportional(13.0), style::TEXT_DIM, body.width());
                p.galley(body.min, galley, style::TEXT_DIM);
                if resp.clicked() {
                    out = Some(*kind);
                }
            }
        });
        ui.add_space(18.0);
        if ui
            .button(RichText::new("Open Stat Tracker (v6.0) — Kits, Scoreboard Parser & Medals").size(14.0).color(style::ACCENT))
            .clicked()
        {
            out = Some(WelcomeOutcome::Stats);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_modes_in_order_with_live_first() {
        let kinds: Vec<WelcomeOutcome> = MODES.iter().map(|m| m.0).collect();
        assert_eq!(kinds, vec![WelcomeOutcome::Live, WelcomeOutcome::Scenario, WelcomeOutcome::Planning]);
        let titles: Vec<&str> = MODES.iter().map(|m| m.1).collect();
        assert_eq!(titles, vec!["Live Match", "Scenario Builder", "Planning Tool"]);
    }
}
