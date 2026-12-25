//! The after-action review panel: contacts per minute over a ribbon of who held the flags, the turning
//! points on that timeline, how long each FOB and HAB stood, and a button that copies the review as
//! Markdown. The numbers come from `squadprob_core::aar`; this only draws them and passes clicks on.

use crate::style;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use squadprob_core::aar::{build_aar_summary_at, format_aar_markdown, AarSummary, Fate, Moment};
use squadprob_core::data::Layer;
use squadprob_core::session::{fmt_clock, Session, Side};

/// What a click in the panel asks of the screen around it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AarResponse {
    /// Move the match clock to this time (s).
    pub scrub: Option<f32>,
    /// Centre the map here (world metres).
    pub jump: Option<(f32, f32)>,
}

impl AarResponse {
    fn or(self, o: AarResponse) -> AarResponse {
        AarResponse { scrub: self.scrub.or(o.scrub), jump: self.jump.or(o.jump) }
    }
}

/// A live review is worked out again at most this often (s of match time), not on every frame.
const LIVE_STEP_S: f32 = 5.0;

/// Everything the review depends on.
#[derive(Debug, Clone, PartialEq)]
struct Key {
    session: String,
    revision: u64,
    layer: String,
    /// The review time in `LIVE_STEP_S` steps, None for the whole match.
    until: Option<i64>,
}

#[derive(Default)]
pub struct AarPanel {
    cache: Option<(Key, AarSummary)>,
    /// The review last copied, so the button can say so until anything changes.
    copied: Option<Key>,
}

impl AarPanel {
    /// The review of `session` up to `until` (None: all of it). Worked out again only when the session
    /// changes, another layer is open, or the review time moves on a step.
    pub fn summary(&mut self, session: &Session, layer: &Layer, until: Option<f32>) -> &AarSummary {
        let step = until.map(|t| (t.max(0.0) / LIVE_STEP_S).floor() as i64);
        let key = Key { session: session.id.clone(), revision: session.revision, layer: layer.raw_name.clone(), until: step };
        if self.cache.as_ref().is_none_or(|(k, _)| *k != key) {
            let s = build_aar_summary_at(session, layer, step.map(|n| n as f32 * LIVE_STEP_S));
            self.cache = Some((key, s));
        }
        &self.cache.as_ref().unwrap().1
    }

    /// The panel. `until` is the review time (None for the whole match); `cursor` is the match time on
    /// show, drawn as a line on the timeline. Clicking the timeline or a moment's time scrubs there; a
    /// right-click on a turning point, or a grid reference, shows the place on the map.
    pub fn ui(&mut self, ui: &mut egui::Ui, session: &Session, layer: &Layer, until: Option<f32>, cursor: Option<f32>) -> AarResponse {
        let summary = self.summary(session, layer, until).clone();
        let key = self.cache.as_ref().map(|(k, _)| k.clone());
        let mut out = AarResponse::default();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("After-action review").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let copied = key.is_some() && self.copied == key;
                let btn = ui.add_enabled(!summary.is_empty(), egui::Button::new(if copied { "Copied" } else { "Copy AAR" }));
                let btn = if summary.is_empty() { btn.on_disabled_hover_text("Nothing was logged yet") } else { btn.on_hover_text("Copy the review as Markdown") };
                if btn.clicked() {
                    ui.ctx().copy_text(format_aar_markdown(&summary));
                    self.copied = key.clone();
                }
            });
        });
        if summary.is_empty() {
            ui.label(egui::RichText::new("Nothing was logged yet. Marks, flags and outcomes show here as they are added.").color(style::TEXT_DIM));
            return out;
        }
        ui.label(egui::RichText::new(headline(&summary)).color(style::TEXT_DIM));
        out = out.or(timeline(ui, &summary, cursor));
        ui.add_space(4.0);
        egui::CollapsingHeader::new(format!("Key moments ({})", summary.moments.len())).id_salt("aar_moments").default_open(true).show(ui, |ui| {
            if summary.moments.is_empty() {
                ui.label(egui::RichText::new("No flag flips, FOB losses, armour kills or contact spikes yet.").color(style::TEXT_DIM));
            }
            egui::ScrollArea::vertical().id_salt("aar_moments_scroll").max_height(150.0).show(ui, |ui| {
                for m in &summary.moments {
                    out = out.or(moment_row(ui, m));
                }
            });
        });
        egui::CollapsingHeader::new(format!("FOBs and HABs ({})", summary.spawns.len())).id_salt("aar_spawns").default_open(true).show(ui, |ui| {
            if summary.spawns.is_empty() {
                ui.label(egui::RichText::new("None marked.").color(style::TEXT_DIM));
                return;
            }
            egui::ScrollArea::vertical().id_salt("aar_spawns_scroll").max_height(150.0).show(ui, |ui| {
                egui::Grid::new("aar_spawn_grid").striped(true).num_columns(5).show(ui, |ui| {
                    for h in ["", "Grid", "Marked", "Stood for", "Fate"] {
                        ui.label(egui::RichText::new(h).color(style::TEXT_DIM));
                    }
                    ui.end_row();
                    for p in &summary.spawns {
                        let (who, col) = side_words(p.side);
                        ui.label(egui::RichText::new(format!("{who} {}", p.kind.label())).color(col));
                        if ui.small_button(&p.grid).on_hover_text("Show it on the map").clicked() {
                            out.jump = Some((p.x, p.y));
                        }
                        if ui.small_button(fmt_clock(p.placed)).on_hover_text("Go to when it was marked").clicked() {
                            out.scrub = Some(p.placed);
                        }
                        let stood = if p.fate == Fate::Standing { format!("{} so far", fmt_clock(p.life)) } else { fmt_clock(p.life) };
                        ui.label(stood);
                        ui.label(p.fate.label());
                        ui.end_row();
                    }
                });
            });
            let mut avg = Vec::new();
            for (side, who) in [(Side::Mine, "ours"), (Side::Enemy, "theirs")] {
                if let Some(a) = summary.avg_life(side) {
                    avg.push(format!("{who} {}", fmt_clock(a)));
                }
            }
            if !avg.is_empty() {
                ui.label(egui::RichText::new(format!("Average life of those that went: {}", avg.join(", "))).color(style::TEXT_DIM));
            }
            ui.label(egui::RichText::new("An enemy one counts from when it was marked, so it stood at least that long.").small().color(style::TEXT_DIM));
        });
        egui::CollapsingHeader::new("Intel").id_salt("aar_intel").default_open(false).show(ui, |ui| {
            let i = &summary.intel;
            let kinds: Vec<String> = i.by_kind.iter().map(|(k, n)| format!("{} {n}", k.label())).collect();
            ui.label(format!("{} marks: {}", i.marks, kinds.join(", ")));
            ui.label(format!("{} about the enemy, {:.1} a minute", i.enemy, i.per_min));
            match i.avg_age {
                Some(a) => ui.label(format!("{} still standing, on average {} old", i.standing, fmt_clock(a))),
                None => ui.label("None still standing"),
            };
            ui.label(format!("{} marked in the last {} minutes", i.fresh, (squadprob_core::aar::FRESH_S / 60.0) as u32));
            if let Some((a, b)) = i.longest_gap {
                ui.label(format!("Longest stretch without an enemy mark: {} ({} to {})", fmt_clock(b - a), fmt_clock(a), fmt_clock(b)));
            }
        });
        out
    }
}

/// One line under the title: how long, how busy, who holds the flags.
fn headline(s: &AarSummary) -> String {
    let contacts: u32 = s.buckets.iter().map(|b| b.contacts).sum();
    let mut h = format!("{} reviewed, {contacts} contacts", fmt_clock(s.end));
    if let Some((t, n)) = s.peak() {
        h += &format!(", busiest at {} ({n})", fmt_clock(t));
    }
    if let Some(b) = s.buckets.last().filter(|b| b.ours + b.theirs > 0) {
        h += &format!(". Flags: {} ours, {} theirs", b.ours, b.theirs);
    }
    h
}

fn side_words(s: Side) -> (&'static str, Color32) {
    match s {
        Side::Mine => ("Our", style::FRIEND_TEXT),
        Side::Enemy => ("Enemy", style::ENEMY_TEXT),
    }
}

/// A turning point's colour: blue when it went our way, red when theirs, amber when nobody's.
fn moment_color(m: &Moment) -> Color32 {
    match m.side {
        Some(Side::Mine) => style::FRIEND_TEXT,
        Some(Side::Enemy) => style::ENEMY_TEXT,
        None => style::ACTIVE,
    }
}

fn moment_row(ui: &mut egui::Ui, m: &Moment) -> AarResponse {
    let mut out = AarResponse::default();
    ui.horizontal(|ui| {
        if ui.small_button(fmt_clock(m.t)).on_hover_text("Go to this moment").clicked() {
            out.scrub = Some(m.t);
        }
        match m.at {
            Some(at) if !m.grid.is_empty() => {
                if ui.small_button(&m.grid).on_hover_text("Show it on the map").clicked() {
                    out.jump = Some(at);
                }
            }
            _ => {
                ui.add_enabled(false, egui::Button::new("-").small()).on_disabled_hover_text("Logged without a place");
            }
        }
        ui.label(egui::RichText::new(&m.text).color(moment_color(m)));
    });
    out
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let c = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(c(a.r(), b.r()), c(a.g(), b.g()), c(a.b(), b.b()))
}

/// The flag ribbon's colour for one minute: grey when nobody holds a marked flag, toward blue as we
/// hold more of them and toward red as they do.
fn momentum_color(momentum: f32, decided: bool) -> Color32 {
    let even = Color32::from_gray(90);
    if !decided {
        return Color32::from_gray(45);
    }
    if momentum >= 0.0 {
        lerp(even, style::FRIEND, momentum)
    } else {
        lerp(even, style::ENEMY, -momentum)
    }
}

/// Minutes between time labels, so that they stand at least `min_px` apart on a timeline `px_per_min` wide.
fn tick_minutes(px_per_min: f32, min_px: f32) -> u32 {
    const STEPS: [u32; 8] = [1, 2, 5, 10, 15, 20, 30, 60];
    STEPS.into_iter().find(|&m| m as f32 * px_per_min >= min_px).unwrap_or(120)
}

/// The turning point nearest to screen x `px`, within `reach` points of it. `xs` are their screen x.
fn hit_moment(xs: &[f32], px: f32, reach: f32) -> Option<usize> {
    xs.iter().enumerate().map(|(i, x)| (i, (x - px).abs())).filter(|(_, d)| *d <= reach).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
}

/// The timeline chart: contact bars per minute, the flag ribbon under them, a marker for each turning
/// point above them, and the time on show as a line.
fn timeline(ui: &mut egui::Ui, s: &AarSummary, cursor: Option<f32>) -> AarResponse {
    let mut out = AarResponse::default();
    let w = ui.available_width().max(200.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 112.0), Sense::click());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    let end = s.end.max(1.0);
    let marks_h = 14.0;
    let ribbon_h = 10.0;
    let axis_h = 14.0;
    let bars = Rect::from_min_max(Pos2::new(rect.left() + 4.0, rect.top() + marks_h), Pos2::new(rect.right() - 4.0, rect.bottom() - ribbon_h - axis_h - 2.0));
    let ribbon = Rect::from_min_max(Pos2::new(bars.left(), bars.bottom() + 1.0), Pos2::new(bars.right(), bars.bottom() + 1.0 + ribbon_h));
    let x_of = |t: f32| bars.left() + (t / end).clamp(0.0, 1.0) * bars.width();
    let t_of = |x: f32| ((x - bars.left()) / bars.width()).clamp(0.0, 1.0) * end;
    for b in &s.buckets {
        let (x0, x1) = (x_of(b.t0), x_of((b.t0 + squadprob_core::aar::BUCKET_S).min(end)));
        let col = momentum_color(b.momentum, b.ours + b.theirs > 0);
        p.rect_filled(Rect::from_min_max(Pos2::new(x0, ribbon.top()), Pos2::new(x1, ribbon.bottom())), 0.0, col);
        if b.contacts > 0 {
            let h = (b.intensity * bars.height()).max(2.0);
            let bar = Rect::from_min_max(Pos2::new(x0 + 0.5, bars.bottom() - h), Pos2::new((x1 - 0.5).max(x0 + 1.0), bars.bottom()));
            p.rect_filled(bar, 1.0, style::ENEMY.gamma_multiply(0.45 + 0.55 * b.intensity));
        }
    }
    p.line_segment([Pos2::new(bars.left(), bars.bottom()), Pos2::new(bars.right(), bars.bottom())], Stroke::new(1.0, Color32::from_white_alpha(40)));
    // time labels
    let step = tick_minutes(bars.width() / (end / 60.0), 48.0);
    let font = FontId::proportional(10.0);
    let mut m = 0;
    while (m as f32) * 60.0 <= end {
        let x = x_of(m as f32 * 60.0);
        p.line_segment([Pos2::new(x, ribbon.bottom()), Pos2::new(x, ribbon.bottom() + 3.0)], Stroke::new(1.0, style::TEXT_DIM));
        let anchor = if m == 0 { Align2::LEFT_TOP } else { Align2::CENTER_TOP };
        p.text(Pos2::new(x, ribbon.bottom() + 3.0), anchor, fmt_clock(m as f32 * 60.0), font.clone(), style::TEXT_DIM);
        m += step;
    }
    if let Some(t) = cursor.filter(|t| *t >= 0.0 && *t <= end) {
        let x = x_of(t);
        p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, ribbon.bottom())], Stroke::new(1.5, style::ACTIVE));
    }
    // turning points
    let xs: Vec<f32> = s.moments.iter().map(|m| x_of(m.t)).collect();
    let hovered = resp.hover_pos().and_then(|h| hit_moment(&xs, h.x, 6.0));
    for (i, m) in s.moments.iter().enumerate() {
        let x = xs[i];
        let col = moment_color(m);
        let on = hovered == Some(i);
        p.line_segment([Pos2::new(x, rect.top() + marks_h), Pos2::new(x, bars.bottom())], Stroke::new(if on { 1.5 } else { 1.0 }, col.gamma_multiply(if on { 0.9 } else { 0.35 })));
        let r = if on { 5.5 } else { 4.0 };
        let c = Pos2::new(x, rect.top() + marks_h * 0.5);
        let pts = vec![c + Vec2::new(0.0, -r), c + Vec2::new(r, 0.0), c + Vec2::new(0.0, r), c + Vec2::new(-r, 0.0)];
        p.add(egui::Shape::convex_polygon(pts, col, Stroke::new(1.0, Color32::from_black_alpha(220))));
    }
    let resp = match hovered.map(|i| &s.moments[i]) {
        Some(m) => {
            let place = if m.grid.is_empty() { String::new() } else { format!(" at {}", m.grid) };
            let hint = if m.at.is_some() { "\nClick to go there, right-click to show it on the map" } else { "\nClick to go there" };
            resp.on_hover_text(format!("{} {}{place}{hint}", fmt_clock(m.t), m.text))
        }
        None => resp.on_hover_text("Contacts marked per minute, and who held the marked flags under them. Click to go to that time."),
    };
    if resp.clicked() {
        out.scrub = match hovered {
            Some(i) => Some(s.moments[i].t),
            None => resp.interact_pointer_pos().map(|pp| t_of(pp.x)),
        };
    }
    if resp.secondary_clicked() {
        out.jump = hovered.and_then(|i| s.moments[i].at);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use squadprob_core::session::{FlagEvent, FlagState, FriendlyKind, Mark, MarkKind};

    fn layer() -> Layer {
        serde_json::from_str(r#"{"rawName": "L", "name": "Test layer", "gamemode": "RAAS", "variant": "v", "slots": []}"#).unwrap()
    }

    fn session() -> Session {
        let mut s = Session::new("s".into(), "L", "v", 1, [None, None], 0);
        s.state.marks = vec![
            Mark { count: 4, ..Mark::new(1, MarkKind::Seen, 650.0, 450.0, 100.0) },
            Mark { friendly: Some(FriendlyKind::Fob), end: Some(400.0), ..Mark::new(2, MarkKind::Friendly, 300.0, 300.0, 60.0) },
            Mark::new(3, MarkKind::Sound, 0.0, 0.0, 500.0),
        ];
        s.state.flag_events.push(FlagEvent { t: 200.0, key: "A/Farm".into(), state: FlagState::Ours });
        s
    }

    #[test]
    fn the_ribbon_goes_blue_for_us_and_red_for_them() {
        assert_eq!(momentum_color(1.0, true), style::FRIEND);
        assert_eq!(momentum_color(-1.0, true), style::ENEMY);
        assert_eq!(momentum_color(0.0, true), Color32::from_gray(90));
        // nobody holding a flag is not the same as an even split
        assert_ne!(momentum_color(0.0, false), momentum_color(0.0, true));
    }

    #[test]
    fn time_labels_keep_apart() {
        // 2 points a minute: 48 points need 30 minutes between labels
        assert_eq!(tick_minutes(2.0, 48.0), 30);
        assert_eq!(tick_minutes(60.0, 48.0), 1);
        assert_eq!(tick_minutes(10.0, 48.0), 5);
        assert_eq!(tick_minutes(0.1, 48.0), 120);
    }

    #[test]
    fn a_click_takes_the_nearest_turning_point_in_reach() {
        let xs = [10.0, 20.0, 50.0];
        assert_eq!(hit_moment(&xs, 13.0, 6.0), Some(0));
        assert_eq!(hit_moment(&xs, 17.0, 6.0), Some(1));
        assert_eq!(hit_moment(&xs, 35.0, 6.0), None);
        assert_eq!(hit_moment(&[], 35.0, 6.0), None);
    }

    #[test]
    fn the_review_is_worked_out_again_only_when_something_changes() {
        let mut panel = AarPanel::default();
        let mut s = session();
        let l = layer();
        // the contact spike at 1:40, Farm taken at 3:20, our FOB destroyed at 6:40
        let ts: Vec<f32> = panel.summary(&s, &l, None).moments.iter().map(|m| m.t).collect();
        assert_eq!(ts, [100.0, 200.0, 400.0]);
        // a live review moves on in steps, not every frame
        assert_eq!(panel.summary(&s, &l, Some(301.0)).end, 300.0);
        assert_eq!(panel.summary(&s, &l, Some(304.0)).end, 300.0);
        assert_eq!(panel.summary(&s, &l, Some(305.0)).end, 305.0);
        assert_eq!(panel.summary(&s, &l, None).end, 500.0);
        // an edit bumps the revision, and the review follows
        s.state.marks.push(Mark::new(4, MarkKind::Seen, 0.0, 0.0, 600.0));
        assert_eq!(panel.summary(&s, &l, None).end, 500.0, "same revision, same review");
        s.revision += 1;
        assert_eq!(panel.summary(&s, &l, None).end, 600.0);
    }

    #[test]
    fn the_panel_draws_empty_and_full() {
        let ctx = egui::Context::default();
        style::apply(&ctx);
        let mut panel = AarPanel::default();
        let l = layer();
        for s in [Session::new("e".into(), "L", "v", 1, [None, None], 0), session()] {
            for (until, cursor) in [(None, None), (Some(250.0), Some(250.0))] {
                ctx.run_ui(Default::default(), |ui| {
                    let r = panel.ui(ui, &s, &l, until, cursor);
                    assert_eq!(r, AarResponse::default(), "nothing was clicked");
                }).textures_delta.clear();
            }
        }
    }
}
