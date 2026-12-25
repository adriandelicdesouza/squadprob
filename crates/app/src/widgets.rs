//! Text fields with a right-click menu (Paste, Copy, Cut, Clear). Ctrl+V / Ctrl+C work through
//! eframe's clipboard support; the menu reads the OS clipboard directly.
//!
//! Also the View panel's building blocks (#426): `toggle_row`, a full-width row with a pill switch,
//! and `view_group`, a dark collapsible card with an accent bar, in the look of `style.rs`.

use crate::style;
use egui::collapsing_header::CollapsingState;
use egui::text::{CCursor, CCursorRange};
use egui::{Align2, Color32, FontId, Pos2, Rect, Response, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2};

/// The switch at the right of a `toggle_row`.
const PILL: Vec2 = Vec2::new(30.0, 16.0);
/// Height of a `toggle_row` and of a `view_group` header.
const ROW_H: f32 = 24.0;

fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

fn set_clipboard(s: &str) {
    if let Ok(mut c) = arboard::Clipboard::new() {
        let _ = c.set_text(s.to_string());
    }
}

/// Byte offset of a char index in `s`.
fn byte_at(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map(|(b, _)| b).unwrap_or(s.len())
}

/// A single-line text field. `secret` hides Copy and Cut in the menu.
pub fn field(ui: &mut Ui, text: &mut String, secret: bool, build: impl FnOnce(TextEdit<'_>) -> TextEdit<'_>) -> Response {
    let output = build(TextEdit::singleline(text)).show(ui);
    let mut resp = output.response.response;
    let id = resp.id;
    let ctx = ui.ctx().clone();
    // selection as char indices [lo, hi)
    let sel = output.state.cursor.char_range().map(|r| {
        let [a, b] = r.sorted_cursors();
        (a.index.0, b.index.0)
    });
    let mut changed = false;
    resp.context_menu(|ui| {
        let (lo, hi) = sel.unwrap_or((text.chars().count(), text.chars().count()));
        if ui.button("Paste").clicked() {
            if let Some(clip) = clipboard_text() {
                let clip: String = clip.lines().next().unwrap_or("").trim_end_matches(['\r', '\n']).to_string();
                let (a, b) = (byte_at(text, lo), byte_at(text, hi));
                text.replace_range(a..b, &clip);
                let end = lo + clip.chars().count();
                if let Some(mut st) = TextEdit::load_state(&ctx, id) {
                    st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(end))));
                    st.store(&ctx, id);
                }
                changed = true;
            }
            ui.close();
        }
        if !secret {
            let has_sel = hi > lo;
            if ui.add_enabled(has_sel || !text.is_empty(), egui::Button::new("Copy")).clicked() {
                let s = if has_sel { text[byte_at(text, lo)..byte_at(text, hi)].to_string() } else { text.clone() };
                set_clipboard(&s);
                ui.close();
            }
            if ui.add_enabled(has_sel, egui::Button::new("Cut")).clicked() {
                let (a, b) = (byte_at(text, lo), byte_at(text, hi));
                set_clipboard(&text[a..b]);
                text.replace_range(a..b, "");
                changed = true;
                ui.close();
            }
        }
        if ui.add_enabled(!text.is_empty(), egui::Button::new("Clear")).clicked() {
            text.clear();
            changed = true;
            ui.close();
        }
    });
    if changed {
        resp.mark_changed();
    }
    resp
}

/// A full-width row: `label` on the left, a pill switch on the right that slides to the accent colour
/// when on. A click anywhere on the row flips `value` and marks the response changed. When not
/// `enabled` the row is dimmed, takes no clicks and shows `disabled_tip` on hover (say why there is
/// nothing to show); otherwise `tip`. An empty tip shows none.
pub fn toggle_row(ui: &mut Ui, value: &mut bool, label: &str, enabled: bool, tip: &str, disabled_tip: &str) -> Response {
    let enabled = enabled && ui.is_enabled();
    let w = ui.available_width();
    let w = if w.is_finite() { w.max(PILL.x + 60.0) } else { 240.0 };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, ROW_H), sense);
    if enabled && resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(resp.id, *value);
        let hovered = enabled && resp.hovered();
        let p = ui.painter();
        if hovered {
            p.rect_filled(rect, 4.0, Color32::from_white_alpha(10));
        }
        let pill = Rect::from_center_size(Pos2::new(rect.right() - 4.0 - PILL.x * 0.5, rect.center().y), PILL);
        let text = if enabled { style::TEXT } else { Color32::from_gray(115) };
        // the label stops short of the switch
        let text_clip = Rect::from_min_max(rect.min, Pos2::new(pill.left() - 6.0, rect.max.y));
        p.with_clip_rect(text_clip).text(Pos2::new(rect.left() + 6.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(13.0), text);
        let mut fill = Color32::from_rgb(52, 52, 56).lerp_to_gamma(style::ACCENT, t);
        let mut knob = Color32::from_gray(238);
        if !enabled {
            fill = fill.gamma_multiply(0.45);
            knob = Color32::from_gray(120);
        }
        let r = PILL.y * 0.5;
        p.rect_filled(pill, r, fill);
        p.rect_stroke(pill, r, Stroke::new(1.0, Color32::from_white_alpha(if hovered { 60 } else { 24 })), StrokeKind::Inside);
        let x = pill.left() + r + (pill.width() - 2.0 * r) * t;
        p.circle_filled(Pos2::new(x, pill.center().y + 0.6), r - 2.5, Color32::from_black_alpha(90));
        p.circle_filled(Pos2::new(x, pill.center().y), r - 3.0, knob);
    }
    let hint = if enabled { tip } else { disabled_tip };
    if hint.is_empty() {
        resp
    } else {
        resp.on_hover_text(hint).on_disabled_hover_text(hint)
    }
}

/// A collapsible group for the View panel: a dark rounded card whose header (a turning chevron and
/// `title`) opens and closes it, with an accent bar down its left edge, bright while open. `id` keeps
/// it open or shut across frames and restarts; it must be unique among its siblings.
pub fn view_group(ui: &mut Ui, id: &str, title: &str, default_open: bool, add_contents: impl FnOnce(&mut Ui)) {
    let sid = ui.make_persistent_id(("view_group", id));
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), sid, default_open);
    let frame = egui::Frame::new()
        .fill(Color32::from_rgb(24, 24, 26))
        .stroke(Stroke::new(1.0, Color32::from_white_alpha(20)))
        .corner_radius(6.0)
        .inner_margin(egui::Margin { left: 12, right: 8, top: 3, bottom: 5 });
    let shown = frame.show(ui, |ui| {
        let w = ui.available_width();
        let w = if w.is_finite() { w } else { 240.0 };
        ui.set_min_width(w);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::click());
        if resp.clicked() {
            state.toggle(ui);
        }
        let open = state.openness(ui.ctx());
        if ui.is_rect_visible(rect) {
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(rect.expand2(Vec2::new(4.0, 0.0)), 4.0, Color32::from_white_alpha(8));
            }
            // a chevron that turns from pointing right (shut) to down (open)
            let c = Pos2::new(rect.left() + 6.0, rect.center().y);
            let a = open * std::f32::consts::FRAC_PI_2;
            let rot = |x: f32, y: f32| c + Vec2::new(x * a.cos() - y * a.sin(), x * a.sin() + y * a.cos());
            let col = if resp.hovered() { style::TEXT } else { style::TEXT_DIM };
            p.add(egui::Shape::convex_polygon(vec![rot(4.0, 0.0), rot(-2.5, -4.0), rot(-2.5, 4.0)], col, Stroke::NONE));
            p.text(Pos2::new(rect.left() + 18.0, rect.center().y), Align2::LEFT_CENTER, title, FontId::proportional(13.5), style::TEXT);
        }
        state.show_body_unindented(ui, |ui| {
            ui.add_space(2.0);
            add_contents(ui);
        });
        open
    });
    // the accent bar, inside the card's rounded corners
    let r = shown.response.rect;
    let bar = Rect::from_min_max(Pos2::new(r.left() + 3.0, r.top() + 6.0), Pos2::new(r.left() + 6.0, (r.bottom() - 6.0).max(r.top() + 7.0)));
    let col = style::ACCENT.lerp_to_gamma(Color32::from_rgb(90, 40, 40), 1.0 - shown.inner);
    ui.painter().rect_filled(bar, 1.5, col);
    ui.add_space(2.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn byte_offsets_respect_multibyte_chars() {
        assert_eq!(byte_at("abc", 1), 1);
        assert_eq!(byte_at("aéc", 2), 3);
        assert_eq!(byte_at("abc", 9), 3);
    }

    /// One frame on a 400 x 300 screen with these input events.
    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, f: &mut impl FnMut(&mut Ui)) {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))), events, ..Default::default() };
        ctx.run_ui(input, |ui| f(ui)).textures_delta.clear();
    }

    /// Move the pointer to `at`, press and release, a frame each.
    fn click(ctx: &egui::Context, at: Pos2, f: &mut impl FnMut(&mut Ui)) {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(ctx, vec![egui::Event::PointerMoved(at)], f);
        frame(ctx, vec![button(true)], f);
        frame(ctx, vec![button(false)], f);
    }

    #[test]
    fn a_toggle_row_flips_on_click_and_spans_the_row() {
        let ctx = egui::Context::default();
        let on = Cell::new(false);
        let (rect, changed) = (Cell::new(Rect::NOTHING), Cell::new(false));
        let mut ui_fn = |ui: &mut Ui| {
            let mut v = on.get();
            let r = toggle_row(ui, &mut v, "Threat rings", true, "Show enemy weapon reach", "Nothing marked");
            on.set(v);
            rect.set(r.rect);
            changed.set(changed.get() || r.changed());
        };
        frame(&ctx, Vec::new(), &mut ui_fn);
        let r = rect.get();
        assert!(r.width() > 300.0 && (r.height() - ROW_H).abs() < 0.5, "{r:?}");
        // a click on the label, not just the switch, flips it
        let at = r.left_center() + Vec2::new(20.0, 0.0);
        click(&ctx, at, &mut ui_fn);
        assert!(on.get() && changed.get());
    }

    #[test]
    fn a_disabled_toggle_row_ignores_clicks() {
        let ctx = egui::Context::default();
        let on = Cell::new(true);
        let (rect, changed) = (Cell::new(Rect::NOTHING), Cell::new(false));
        let mut ui_fn = |ui: &mut Ui| {
            let mut v = on.get();
            let r = toggle_row(ui, &mut v, "Recon gaps", false, "Show where nobody looked", "Mark our squads first");
            on.set(v);
            rect.set(r.rect);
            changed.set(changed.get() || r.changed());
        };
        frame(&ctx, Vec::new(), &mut ui_fn);
        let at = rect.get().right_center() - Vec2::new(15.0, 0.0);
        click(&ctx, at, &mut ui_fn);
        assert!(on.get() && !changed.get());
    }

    #[test]
    fn a_view_group_starts_as_asked_and_opens_on_a_header_click() {
        let ctx = egui::Context::default();
        let (shut_ran, open_ran) = (Cell::new(0), Cell::new(0));
        let (start, id) = (Cell::new(Pos2::ZERO), Cell::new(egui::Id::NULL));
        let mut ui_fn = |ui: &mut Ui| {
            start.set(ui.cursor().min);
            id.set(ui.make_persistent_id(("view_group", "overlays")));
            view_group(ui, "overlays", "Overlays", false, |ui| {
                shut_ran.set(shut_ran.get() + 1);
                ui.label("inside");
            });
            view_group(ui, "map", "Map", true, |ui| {
                open_ran.set(open_ran.get() + 1);
                ui.label("inside");
            });
        };
        frame(&ctx, Vec::new(), &mut ui_fn);
        assert_eq!(shut_ran.get(), 0);
        assert!(open_ran.get() > 0);
        // the shut group's header sits at the top: top margin, then the header row
        let at = start.get() + Vec2::new(60.0, 3.0 + ROW_H * 0.5);
        click(&ctx, at, &mut ui_fn);
        for _ in 0..30 {
            frame(&ctx, Vec::new(), &mut ui_fn);
        }
        assert_eq!(CollapsingState::load(&ctx, id.get()).map(|s| s.is_open()), Some(true));
        assert!(shut_ran.get() > 0);
    }
}
