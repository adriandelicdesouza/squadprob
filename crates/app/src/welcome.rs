//! The Welcome screen: the first thing on boot, before any map or layer is chosen. It stacks the
//! four entry modes vertically edge-to-edge with wide hero banners (Live Match, Scenario Builder,
//! Planning Tool, Stat Tracker) and gives direct access to Settings and the Tutorial.

use crate::style;
use egui::{Color32, RichText, Sense, TextureHandle, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WelcomeOutcome {
    Live,
    Scenario,
    Planning,
    Stats,
    StatsScreenshot,
    /// The saved matches (#427).
    Matches,
    Tutorial,
    Settings,
}

/// The three match/scenario modes, in the order they are shown. Each is `(outcome, title, blurb)`.
pub const MODES: [(WelcomeOutcome, &str, &str); 3] = [
    (WelcomeOutcome::Live, "Live Match", "Follow a match as it happens: contacts, flags, marks and the enemy forecast."),
    (WelcomeOutcome::Scenario, "Scenario Builder", "Build a setup by hand (positions, spawns, waves and rules), save it, and run it in Plan mode."),
    (WelcomeOutcome::Planning, "Planning Tool", "Open a match and plan straight away: a plan is forked at the start, and Live keeps running."),
];

const BANNER_LIVE: &[u8] = include_bytes!("../assets/banner_live.jpg");
const BANNER_SCENARIO: &[u8] = include_bytes!("../assets/banner_scenario.jpg");
const BANNER_PLANNING: &[u8] = include_bytes!("../assets/banner_planning.jpg");
const BANNER_STATS: &[u8] = include_bytes!("../assets/banner_stats.jpg");

const ALL_OPTIONS: [(WelcomeOutcome, &str, &str, &str, &[u8]); 4] = [
    (
        WelcomeOutcome::Live,
        "Live Match",
        "Follow a match as it happens: contacts, flags, marks and the enemy forecast.",
        "welcome_banner_live",
        BANNER_LIVE,
    ),
    (
        WelcomeOutcome::Scenario,
        "Scenario Builder",
        "Build a setup by hand (positions, spawns, waves and rules), save it, and run it in Plan mode.",
        "welcome_banner_scenario",
        BANNER_SCENARIO,
    ),
    (
        WelcomeOutcome::Planning,
        "Planning Tool",
        "Open a match and plan straight away: a plan is forked at the start, and Live keeps running.",
        "welcome_banner_planning",
        BANNER_PLANNING,
    ),
    (
        WelcomeOutcome::Stats,
        "Stat Tracker",
        "Track kit performance, parse scoreboard screenshots, import spreadsheets, and earn medals & ranks.",
        "welcome_banner_stats",
        BANNER_STATS,
    ),
];

fn banner_texture(ctx: &egui::Context, id: &str, bytes: &[u8]) -> TextureHandle {
    let key = egui::Id::new(id);
    if let Some(tex) = ctx.data(|d| d.get_temp::<TextureHandle>(key)) {
        return tex;
    }
    let img = image::load_from_memory(bytes)
        .expect("embedded welcome banner")
        .to_rgba8();
    let color_img = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img);
    let tex = ctx.load_texture(id, color_img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(key, tex.clone()));
    tex
}

pub fn ui(ui: &mut egui::Ui) -> Option<WelcomeOutcome> {
    let mut out = None;
    let ctx = ui.ctx().clone();

    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Settings").on_hover_text("Homeserver, token, local data and hotkeys").clicked() {
                out = Some(WelcomeOutcome::Settings);
            }
            if ui.button("Saved matches").on_hover_text("Every match kept on this PC: mark test matches or delete them").clicked() {
                out = Some(WelcomeOutcome::Matches);
            }
            if ui.button("Tutorial").on_hover_text("Quick-start guide for running a match in squadprob").clicked() {
                out = Some(WelcomeOutcome::Tutorial);
            }
            if ui
                .button("Drop Screenshot")
                .on_hover_text("Jump directly to Stat Tracker's scoreboard screenshot drop & review")
                .clicked()
            {
                out = Some(WelcomeOutcome::StatsScreenshot);
            }
        });
    });

    ui.vertical_centered(|ui| {
        ui.add_space(10.0);
        ui.label(RichText::new("squadprob").font(style::logo_font(40.0)).color(style::ACCENT));
        ui.label(
            RichText::new(format!("v{}  ·  choose how to start", env!("CARGO_PKG_VERSION")))
                .size(14.0)
                .color(style::TEXT_DIM),
        );
        ui.add_space(16.0);
    });

    let avail_w = ui.available_width().max(320.0);
    let gap = 12.0;
    let avail_h = (ui.available_height() - 16.0).max(260.0);
    let card_h = ((avail_h - gap * 3.0) / 4.0).clamp(84.0, 148.0);

    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for (i, (kind, title, blurb, tex_id, bytes)) in ALL_OPTIONS.iter().enumerate() {
            if i > 0 {
                ui.add_space(gap);
            }
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, card_h), Sense::click());
            let hot = resp.hovered();
            let tex = banner_texture(&ctx, tex_id, bytes);

            let p = ui.painter();
            p.rect_filled(rect, 8.0, style::PANEL);

            // Cover-fit the wide hero banner inside the card.
            let tex_sz = tex.resolution_vec2();
            let card_aspect = rect.width() / rect.height().max(1.0);
            let tex_aspect = tex_sz.x / tex_sz.y.max(1.0);
            let uv = if card_aspect > tex_aspect {
                let h_frac = tex_aspect / card_aspect;
                let pad = (1.0 - h_frac) * 0.5;
                egui::Rect::from_min_max(egui::pos2(0.0, pad), egui::pos2(1.0, 1.0 - pad))
            } else {
                let w_frac = card_aspect / tex_aspect;
                let pad = (1.0 - w_frac) * 0.5;
                egui::Rect::from_min_max(egui::pos2(pad, 0.0), egui::pos2(1.0 - pad, 1.0))
            };
            p.image(tex.id(), rect, uv, Color32::from_white_alpha(if hot { 220 } else { 175 }));

            // Dark readability scrim so title and blurb stay crisp over the artwork.
            p.rect_filled(
                rect,
                8.0,
                Color32::from_rgba_unmultiplied(12, 15, 20, if hot { 130 } else { 165 }),
            );

            p.rect_stroke(
                rect,
                8.0,
                egui::Stroke::new(
                    if hot { 2.0 } else { 1.0 },
                    if hot { style::ACCENT } else { Color32::from_white_alpha(38) },
                ),
                egui::StrokeKind::Inside,
            );

            p.text(
                rect.min + Vec2::new(22.0, 16.0),
                egui::Align2::LEFT_TOP,
                format!("0{}", i + 1),
                style::logo_font(16.0),
                style::ACCENT,
            );
            p.text(
                rect.min + Vec2::new(62.0, 14.0),
                egui::Align2::LEFT_TOP,
                *title,
                style::logo_font(24.0),
                style::TEXT,
            );
            let body = egui::Rect::from_min_max(rect.min + Vec2::new(62.0, 48.0), rect.max - Vec2::new(22.0, 12.0));
            let galley = p.layout(blurb.to_string(), egui::FontId::proportional(13.5), Color32::from_gray(215), body.width());
            p.galley(body.min, galley, Color32::from_gray(215));

            if resp.clicked() {
                out = Some(*kind);
            }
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
