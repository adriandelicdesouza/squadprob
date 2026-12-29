//! Look and feel close to Squad's in-game map: dark translucent panels, red enemy markers, blue
//! friendlies, the lettered grid with keypads, and a warm heat ramp.
//!
//! Palette follows SquadCalc (sh4rkman/SquadCalc, MIT): base #111, text #fff, accent firebrick
//! (#b22222, its $mainColor), friendly #1960b1 and enemy #e63435 from its map styles, green #0fa10f
//! for cleared. The UI font there is Montserrat and the logo font Oswald (both bundled here, OFL).

use egui::{Align2, Color32, FontId, Pos2, Shape, Stroke, Vec2};
use squadprob_core::session::{DeployableKind, FlagState, FriendlyKind, Mark, MarkKind};

pub const BG: Color32 = Color32::from_rgb(17, 17, 17);
pub const PANEL: Color32 = Color32::from_rgba_premultiplied(20, 20, 20, 235);
pub const PANEL_2: Color32 = Color32::from_rgb(36, 36, 38);
pub const TEXT: Color32 = Color32::from_rgb(255, 255, 255);
pub const TEXT_DIM: Color32 = Color32::from_rgb(197, 197, 197);
/// The wordmark font (Oswald), as SquadCalc's logo uses.
pub fn logo_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("oswald".into()))
}

pub const ACCENT: Color32 = Color32::from_rgb(178, 34, 34);
pub const ENEMY: Color32 = Color32::from_rgb(230, 52, 53);
pub const ENEMY_DARK: Color32 = Color32::from_rgb(110, 18, 16);
/// Removing things (Delete, Remove): a muted red, so it doesn't shout like the enemy colour.
pub const DANGER: Color32 = Color32::from_rgb(168, 72, 72);
pub const FRIEND: Color32 = Color32::from_rgb(25, 96, 177);
/// The two sides' colours for words on the dark panels, where the map colours are too dark to read.
pub const FRIEND_TEXT: Color32 = Color32::from_rgb(96, 172, 255);
pub const ENEMY_TEXT: Color32 = Color32::from_rgb(255, 104, 96);
pub const FRIEND_DARK: Color32 = Color32::from_rgb(17, 68, 126);
pub const CLEARED: Color32 = Color32::from_rgb(15, 161, 15);
pub const ACTIVE: Color32 = Color32::from_rgb(250, 214, 80);
pub const NEUTRAL: Color32 = Color32::from_rgb(235, 235, 235);
pub const FUTURE: Color32 = Color32::from_rgb(70, 54, 110);

pub fn apply(ctx: &egui::Context) {
    // Montserrat (SIL Open Font License, see assets/fonts/OFL-Montserrat.txt), SquadCalc's UI font
    let mut fonts = egui::FontDefinitions::default();
    let mut montserrat = egui::FontData::from_static(include_bytes!("../assets/fonts/Montserrat-Variable.ttf"));
    // the variable font starts at Thin, which is hairlines at our sizes
    montserrat.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", 500.0)]);
    fonts.font_data.insert(
        "montserrat".to_owned(),
        std::sync::Arc::new(montserrat),
    );
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().insert(0, "montserrat".to_owned());
    }
    // Oswald, SquadCalc's logo font (OFL, see assets/fonts/OFL-Oswald.txt), for the wordmark
    fonts.font_data.insert(
        "oswald".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Oswald-Variable.ttf"))),
    );
    fonts.families.insert(egui::FontFamily::Name("oswald".into()), vec!["oswald".to_owned()]);
    ctx.set_fonts(fonts);
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(12, 14, 17);
    v.faint_bg_color = PANEL_2;
    // neutral, so red and blue names stay readable when their row is picked
    v.selection.bg_fill = Color32::from_rgb(66, 70, 78);
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.hyperlink_color = ACCENT;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.bg_fill = PANEL_2;
    v.widgets.inactive.weak_bg_fill = PANEL_2;
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(48, 55, 64);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(70, 60, 40);
    // one tactical chrome: small radii and thin cool-grey outlines on every panel, window and widget (#447)
    let edge = Stroke::new(1.0, Color32::from_white_alpha(28));
    v.window_stroke = edge;
    v.window_corner_radius = 4.0.into();
    v.menu_corner_radius = 4.0.into();
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.corner_radius = 3.0.into();
    }
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(6.0, 5.0);
        s.spacing.button_padding = Vec2::new(8.0, 3.0);
    });
}

pub fn flag_color(s: FlagState) -> Color32 {
    match s {
        FlagState::Neutral => NEUTRAL,
        FlagState::Active => ACTIVE,
        FlagState::Ours => FRIEND,
        FlagState::Theirs => ENEMY,
        FlagState::ConfirmedNeutral => Color32::from_rgb(200, 200, 200),
    }
}

pub fn mark_color(k: MarkKind) -> Color32 {
    match k {
        MarkKind::Friendly => FRIEND,
        MarkKind::Cleared => CLEARED,
        _ => ENEMY,
    }
}

/// `mark_color` for words on the dark panels.
pub fn mark_text(k: MarkKind) -> Color32 {
    match k {
        MarkKind::Friendly => FRIEND_TEXT,
        MarkKind::Cleared => Color32::from_rgb(80, 200, 80),
        _ => ENEMY_TEXT,
    }
}

/// Heat ramp using the classic palette: transparent -> amber -> orange -> red -> crimson. `v` in 0..1.
pub fn heat(v: f32, opacity: f32) -> [u8; 4] {
    heat_with_palette(v, opacity, crate::store::HeatPalette::Classic)
}

/// Heat ramp with selectable colour palette (Classic, Inferno, Viridis, NVG). `v` in 0..1.
pub fn heat_with_palette(v: f32, opacity: f32, palette: crate::store::HeatPalette) -> [u8; 4] {
    let v = v.clamp(0.0, 1.0);
    if v < 0.2 {
        return [0, 0, 0, 0];
    }
    const CLASSIC: [(f32, [f32; 3]); 5] = [
        (0.0, [255.0, 236.0, 120.0]),
        (0.3, [255.0, 190.0, 50.0]),
        (0.55, [245.0, 110.0, 30.0]),
        (0.8, [215.0, 30.0, 30.0]),
        (1.0, [175.0, 15.0, 45.0]),
    ];
    const INFERNO: [(f32, [f32; 3]); 5] = [
        (0.0, [52.0, 14.0, 96.0]),
        (0.3, [147.0, 38.0, 103.0]),
        (0.55, [221.0, 81.0, 58.0]),
        (0.8, [252.0, 165.0, 10.0]),
        (1.0, [252.0, 255.0, 164.0]),
    ];
    const VIRIDIS: [(f32, [f32; 3]); 5] = [
        (0.0, [68.0, 1.0, 84.0]),
        (0.3, [49.0, 104.0, 142.0]),
        (0.55, [53.0, 183.0, 121.0]),
        (0.8, [180.0, 222.0, 44.0]),
        (1.0, [253.0, 231.0, 37.0]),
    ];
    const NVG: [(f32, [f32; 3]); 5] = [
        (0.0, [8.0, 62.0, 36.0]),
        (0.3, [22.0, 130.0, 62.0]),
        (0.55, [64.0, 200.0, 96.0]),
        (0.8, [145.0, 240.0, 145.0]),
        (1.0, [226.0, 255.0, 215.0]),
    ];
    let stops = match palette {
        crate::store::HeatPalette::Classic => &CLASSIC,
        crate::store::HeatPalette::Inferno => &INFERNO,
        crate::store::HeatPalette::Viridis => &VIRIDIS,
        crate::store::HeatPalette::Nvg => &NVG,
    };
    let mut c = stops[4].1;
    for w in stops.windows(2) {
        if v <= w[1].0 {
            let a = (v - w[0].0) / (w[1].0 - w[0].0);
            c = [0, 1, 2].map(|i| w[0].1[i] + (w[1].1[i] - w[0].1[i]) * a);
            break;
        }
    }
    let alpha = ((v - 0.2) / 0.8).clamp(0.0, 1.0).powf(0.8) * 0.9 * opacity;
    [c[0] as u8, c[1] as u8, c[2] as u8, (alpha * 255.0) as u8]
}

fn outline() -> Stroke {
    Stroke::new(1.5, Color32::from_black_alpha(220))
}

/// Draw a mark icon centred at `p`. `s` is the icon half-size in points. `fade` 0..1 dims old marks.
/// The (base, dark) colours a mark is drawn in. A friendly FOB / HAB / rally shares the enemy-shaped
/// icon but must read as ours (#219), so it takes the friendly palette.
pub fn mark_palette(kind: MarkKind, friendly: Option<FriendlyKind>) -> (Color32, Color32) {
    if kind == MarkKind::Friendly {
        return (mark_color(kind), FRIEND_DARK);
    }
    if kind == MarkKind::Fob || kind == MarkKind::Hab || kind == MarkKind::Rally {
        if friendly.is_some_and(|f| matches!(f, FriendlyKind::Fob | FriendlyKind::Hab | FriendlyKind::Rally)) {
            return (FRIEND, FRIEND_DARK);
        }
    }
    (mark_color(kind), ENEMY_DARK)
}

/// Draw a placed mark, a FOB deployable (#275) in its own icon and any other mark as `draw_mark`.
pub fn draw_mark_of(painter: &egui::Painter, p: Pos2, m: &Mark, s: f32, fade: f32, selected: bool) {
    match m.deployable {
        Some(d) => draw_deployable(painter, p, d, m.kind == MarkKind::Friendly, s, fade, selected),
        None => draw_mark(painter, p, m.kind, m.friendly, s, fade, selected),
    }
}

/// A placed bearing (#365): an arrowhead along the called direction (`dir`, a unit vector on screen).
pub fn draw_bearing(painter: &egui::Painter, p: Pos2, dir: Vec2, s: f32, fade: f32, selected: bool) {
    if selected {
        painter.circle_stroke(p, s * 1.7, Stroke::new(2.0, ACCENT));
    }
    let col = ENEMY.gamma_multiply(0.35 + 0.65 * fade);
    let pts = vec![p + dir * s * 1.2, p - dir * s * 0.8 + dir.rot90() * s * 0.85, p - dir * s * 0.8 - dir.rot90() * s * 0.85];
    painter.add(Shape::convex_polygon(pts, col, outline()));
}

/// A FOB deployable's icon: the shape says what it does (weapons are diamonds-with-barrel, walls and
/// wire are bars, shelters and towers are houses and triangles, supplies are squares), the two or three
/// letters say which, and the colour says whose.
pub fn draw_deployable(painter: &egui::Painter, p: Pos2, d: DeployableKind, ours: bool, s: f32, fade: f32, selected: bool) {
    let (base, dark) = if ours { (FRIEND, FRIEND_DARK) } else { (ENEMY, ENEMY_DARK) };
    let col = base.gamma_multiply(0.35 + 0.65 * fade);
    if selected {
        painter.circle_stroke(p, s * 1.7, Stroke::new(2.0, ACCENT));
    }
    let v = |x: f32, y: f32| p + Vec2::new(x * s, y * s);
    let poly = |pts: Vec<Pos2>| painter.add(Shape::convex_polygon(pts, col, outline()));
    match d {
        DeployableKind::Mortar | DeployableKind::Hmg | DeployableKind::Tow | DeployableKind::AntiAir | DeployableKind::Spg | DeployableKind::RocketPod => {
            poly(vec![v(0.0, -1.0), v(1.0, 0.0), v(0.0, 1.0), v(-1.0, 0.0)]);
            painter.line_segment([p, v(1.3, -1.3)], Stroke::new(3.0, col));
            painter.line_segment([p, v(1.3, -1.3)], Stroke::new(1.0, Color32::from_black_alpha(220)));
        }
        DeployableKind::Sandbags | DeployableKind::Hesco | DeployableKind::RazorWire => {
            let r = egui::Rect::from_center_size(p, Vec2::new(s * 2.6, s * 0.9));
            painter.rect_filled(r, 1.0, col);
            painter.rect_stroke(r, 1.0, outline(), egui::StrokeKind::Outside);
            if d == DeployableKind::RazorWire {
                for i in -2..=2 {
                    painter.line_segment([v(i as f32 * 0.5, -0.7), v(i as f32 * 0.5 + 0.3, 0.7)], Stroke::new(1.0, dark));
                }
            }
        }
        DeployableKind::Bunker | DeployableKind::VehicleShelter | DeployableKind::FireShelter => {
            poly(vec![v(-1.1, 0.8), v(-1.1, -0.2), v(0.0, -1.0), v(1.1, -0.2), v(1.1, 0.8)]);
        }
        DeployableKind::Tower => {
            poly(vec![v(0.0, -1.1), v(0.9, 0.9), v(-0.9, 0.9)]);
        }
        DeployableKind::AmmoCrate | DeployableKind::RepairStation => {
            let r = egui::Rect::from_center_size(p, Vec2::splat(s * 1.8));
            painter.rect_filled(r, 2.0, col);
            painter.rect_stroke(r, 2.0, outline(), egui::StrokeKind::Outside);
        }
    }
    let text = d.short();
    let size = if text.len() > 2 { s * 0.8 } else { s * 1.0 };
    painter.text(p + Vec2::new(0.0, s * 0.1), Align2::CENTER_CENTER, text, FontId::proportional(size), Color32::WHITE);
}

pub fn draw_mark(painter: &egui::Painter, p: Pos2, kind: MarkKind, friendly: Option<FriendlyKind>, s: f32, fade: f32, selected: bool) {
    let (base, dark) = mark_palette(kind, friendly);
    let col = base.gamma_multiply(0.35 + 0.65 * fade);
    if selected {
        painter.circle_stroke(p, s * 1.7, Stroke::new(2.0, ACCENT));
    }
    match kind {
        MarkKind::Seen => {
            let pts = vec![p + Vec2::new(0.0, -s), p + Vec2::new(s, 0.0), p + Vec2::new(0.0, s), p + Vec2::new(-s, 0.0)];
            painter.add(Shape::convex_polygon(pts, col, outline()));
            painter.circle_filled(p, s * 0.28, dark);
        }
        MarkKind::Sound => {
            painter.circle_stroke(p, s * 0.95, Stroke::new(3.0, Color32::from_black_alpha(200)));
            painter.circle_stroke(p, s * 0.95, Stroke::new(2.0, col));
            painter.circle_stroke(p, s * 0.5, Stroke::new(2.0, col));
            painter.circle_filled(p, s * 0.18, col);
        }
        MarkKind::Death => {
            painter.circle_filled(p, s, Color32::from_black_alpha(200));
            let d = s * 0.6;
            let st = Stroke::new(2.5, col);
            painter.line_segment([p + Vec2::new(-d, -d), p + Vec2::new(d, d)], st);
            painter.line_segment([p + Vec2::new(-d, d), p + Vec2::new(d, -d)], st);
        }
        MarkKind::Rally => {
            let pole = Stroke::new(2.0, Color32::from_black_alpha(230));
            painter.line_segment([p + Vec2::new(-s * 0.6, s), p + Vec2::new(-s * 0.6, -s)], pole);
            let pts = vec![p + Vec2::new(-s * 0.6, -s), p + Vec2::new(s, -s * 0.45), p + Vec2::new(-s * 0.6, s * 0.1)];
            painter.add(Shape::convex_polygon(pts, col, outline()));
        }
        MarkKind::Hab => {
            let pts = vec![
                p + Vec2::new(0.0, -s),
                p + Vec2::new(s, -s * 0.1),
                p + Vec2::new(s * 0.75, s * 0.9),
                p + Vec2::new(-s * 0.75, s * 0.9),
                p + Vec2::new(-s, -s * 0.1),
            ];
            painter.add(Shape::convex_polygon(pts, col, outline()));
            painter.rect_filled(egui::Rect::from_center_size(p + Vec2::new(0.0, s * 0.45), Vec2::new(s * 0.45, s * 0.8)), 0.0, dark);
        }
        MarkKind::Fob => {
            let r = egui::Rect::from_center_size(p, Vec2::splat(s * 2.0));
            painter.rect_filled(r, 2.0, col);
            painter.rect_stroke(r, 2.0, outline(), egui::StrokeKind::Outside);
            painter.text(p, Align2::CENTER_CENTER, "F", FontId::proportional(s * 1.3), dark);
        }
        MarkKind::Vehicle => {
            let r = egui::Rect::from_center_size(p, Vec2::new(s * 2.4, s * 1.5));
            painter.rect_filled(r, s * 0.5, col);
            painter.rect_stroke(r, s * 0.5, outline(), egui::StrokeKind::Outside);
            painter.circle_filled(p + Vec2::new(-s * 0.6, s * 0.75), s * 0.3, dark);
            painter.circle_filled(p + Vec2::new(s * 0.6, s * 0.75), s * 0.3, dark);
        }
        MarkKind::Cleared => {
            painter.circle_stroke(p, s, Stroke::new(2.0, col));
            let st = Stroke::new(2.5, col);
            painter.line_segment([p + Vec2::new(-s * 0.5, 0.0), p + Vec2::new(-s * 0.1, s * 0.45)], st);
            painter.line_segment([p + Vec2::new(-s * 0.1, s * 0.45), p + Vec2::new(s * 0.55, -s * 0.4)], st);
        }
        MarkKind::Impact => {
            // where a round landed: a burst (#36)
            painter.circle_stroke(p, s * 0.9, Stroke::new(2.0, col));
            painter.circle_filled(p, s * 0.35, col);
        }
        MarkKind::Weapon => {
            // a fired weapon's emplacement: a square with a barrel (#36)
            painter.rect_filled(egui::Rect::from_center_size(p, Vec2::splat(s * 1.4)), 2.0, col);
            painter.line_segment([p, p + Vec2::new(s * 1.1, -s * 1.1)], Stroke::new(3.0, col));
        }
        MarkKind::Bearing => {
            // the caller, and a line of sight opening to one side (#365)
            let from = p + Vec2::new(-s * 0.7, s * 0.7);
            for w in [4.0, 2.0] {
                let c = if w > 3.0 { Color32::from_black_alpha(200) } else { col };
                painter.line_segment([from, p + Vec2::new(s * 0.2, -s)], Stroke::new(w, c));
                painter.line_segment([from, p + Vec2::new(s, -s * 0.2)], Stroke::new(w, c));
            }
            painter.circle(from, s * 0.4, col, outline());
        }
        MarkKind::Friendly => {
            let fk = friendly.unwrap_or_default();
            match fk {
                FriendlyKind::Squad | FriendlyKind::Fireteam | FriendlyKind::Player => {
                    let r = match fk {
                        FriendlyKind::Squad => s,
                        FriendlyKind::Fireteam => s * 0.8,
                        _ => s * 0.6,
                    };
                    painter.circle_filled(p, r, col);
                    painter.circle_stroke(p, r, outline());
                }
                FriendlyKind::Vehicle => {
                    let r = egui::Rect::from_center_size(p, Vec2::new(s * 2.4, s * 1.5));
                    painter.rect_filled(r, s * 0.5, col);
                    painter.rect_stroke(r, s * 0.5, outline(), egui::StrokeKind::Outside);
                }
                FriendlyKind::Rally => draw_mark(painter, p, MarkKind::Rally, Some(fk), s, fade, false),
                FriendlyKind::Hab => draw_mark(painter, p, MarkKind::Hab, Some(fk), s, fade, false),
                FriendlyKind::Fob => draw_mark(painter, p, MarkKind::Fob, Some(fk), s, fade, false),
                // a deployable with no kind to hand (the picker's own icon): a plain blue crate
                FriendlyKind::Deployable => draw_deployable(painter, p, DeployableKind::AmmoCrate, true, s, fade, false),
            }
            if matches!(fk, FriendlyKind::Rally | FriendlyKind::Hab | FriendlyKind::Fob) {
                // the enemy-shaped icon is drawn in the friendly palette (see mark_palette); keep its blue halo
                painter.circle_stroke(p, s * 1.25, Stroke::new(2.0, FRIEND));
            }
        }
    }
}

/// Glyphs for the map's right-hand tool column. Drawn as vector shapes (SquadCalc's own icon
/// files are not used or bundled), in the spirit of SquadCalc's map button bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolIcon {
    Layers,
    Grid,
    Crosshair,
    FobRadius,
    Fit,
    Undo,
    Redo,
    Save,
    /// An eye: the exposure tool (#120).
    Eye,
    /// A bent way between two points: the route tool (#121).
    Route,
    Text(&'static str),
}

/// The SquadCalc-style square map button: dark tile, white glyph, firebrick when on.
pub fn map_button(ui: &mut egui::Ui, icon: ToolIcon, on: bool, tip: &str) -> egui::Response {
    map_button_enabled(ui, icon, on, true, tip)
}

pub fn map_button_enabled(ui: &mut egui::Ui, icon: ToolIcon, on: bool, enabled: bool, tip: &str) -> egui::Response {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), sense);
    let fill = if on {
        ACCENT
    } else if enabled && resp.hovered() {
        Color32::from_rgb(52, 52, 54)
    } else {
        Color32::from_rgba_premultiplied(17, 17, 17, 235)
    };
    let p = ui.painter();
    p.rect_filled(rect, 3.0, fill);
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, Color32::from_white_alpha(18)), egui::StrokeKind::Inside);
    let col = if enabled { TEXT } else { Color32::from_gray(90) };
    draw_tool_icon(p, rect.shrink(8.0), icon, col);
    resp.on_hover_text(tip)
}

pub fn draw_tool_icon(p: &egui::Painter, r: egui::Rect, icon: ToolIcon, col: Color32) {
    let st = Stroke::new(1.6, col);
    let c = r.center();
    let (w, h) = (r.width(), r.height());
    match icon {
        ToolIcon::Layers => {
            // three stacked sheets
            for (k, dy) in [(0, 0.28f32), (1, 0.0), (2, -0.28)] {
                let cy = c.y + dy * h;
                let pts = vec![Pos2::new(c.x, cy - h * 0.22), Pos2::new(c.x + w * 0.5, cy), Pos2::new(c.x, cy + h * 0.22), Pos2::new(c.x - w * 0.5, cy)];
                let fill = if k == 2 { col } else { Color32::TRANSPARENT };
                p.add(Shape::convex_polygon(pts, fill, st));
            }
        }
        ToolIcon::Grid => {
            p.rect_stroke(r, 1.0, st, egui::StrokeKind::Middle);
            for f in [1.0 / 3.0, 2.0 / 3.0] {
                p.line_segment([Pos2::new(r.left() + w * f, r.top()), Pos2::new(r.left() + w * f, r.bottom())], st);
                p.line_segment([Pos2::new(r.left(), r.top() + h * f), Pos2::new(r.right(), r.top() + h * f)], st);
            }
        }
        ToolIcon::Crosshair => {
            p.circle_stroke(c, w * 0.34, st);
            for d in [Vec2::X, -Vec2::X, Vec2::Y, -Vec2::Y] {
                p.line_segment([c + d * w * 0.18, c + d * w * 0.52], st);
            }
            p.circle_filled(c, 1.4, col);
        }
        ToolIcon::FobRadius => {
            // a radius ring with the FOB triangle inside
            p.circle_stroke(c, w * 0.5, Stroke::new(1.2, col));
            let s = w * 0.24;
            let pts = vec![c + Vec2::new(0.0, -s), c + Vec2::new(s, s * 0.8), c + Vec2::new(-s, s * 0.8)];
            p.add(Shape::convex_polygon(pts, col, Stroke::NONE));
        }
        ToolIcon::Fit => {
            let l = w * 0.32;
            for (corner, dx, dy) in [(r.left_top(), 1.0, 1.0), (r.right_top(), -1.0, 1.0), (r.left_bottom(), 1.0, -1.0), (r.right_bottom(), -1.0, -1.0)] {
                p.line_segment([corner, corner + Vec2::new(dx * l, 0.0)], st);
                p.line_segment([corner, corner + Vec2::new(0.0, dy * l)], st);
            }
        }
        ToolIcon::Undo | ToolIcon::Redo => {
            let flip = if icon == ToolIcon::Redo { -1.0 } else { 1.0 };
            let rad = w * 0.36;
            let cc = c + Vec2::new(0.0, h * 0.08);
            // an open arc from the top round to the bottom, arrowhead at its start
            let pts: Vec<Pos2> = (0..=16)
                .map(|k| {
                    let a = -std::f32::consts::FRAC_PI_2 + k as f32 / 16.0 * std::f32::consts::PI * 1.25;
                    Pos2::new(cc.x + flip * rad * a.cos(), cc.y + rad * a.sin())
                })
                .collect();
            let tip = pts[0];
            p.add(Shape::line(pts, st));
            let a = vec![tip + Vec2::new(-flip * w * 0.26, 0.0), tip + Vec2::new(0.0, -h * 0.2), tip + Vec2::new(0.0, h * 0.2)];
            p.add(Shape::convex_polygon(a, col, Stroke::NONE));
        }
        ToolIcon::Save => {
            p.line_segment([Pos2::new(c.x, r.top()), Pos2::new(c.x, r.bottom() - h * 0.3)], st);
            let a = vec![Pos2::new(c.x - w * 0.26, r.bottom() - h * 0.5), Pos2::new(c.x + w * 0.26, r.bottom() - h * 0.5), Pos2::new(c.x, r.bottom() - h * 0.18)];
            p.add(Shape::convex_polygon(a, col, Stroke::NONE));
            p.line_segment([Pos2::new(r.left(), r.bottom()), Pos2::new(r.right(), r.bottom())], st);
        }
        ToolIcon::Route => {
            let (a, b) = (Pos2::new(r.left() + w * 0.14, r.bottom() - h * 0.14), Pos2::new(r.right() - w * 0.14, r.top() + h * 0.14));
            let way = vec![a, Pos2::new(a.x + w * 0.1, c.y + h * 0.02), Pos2::new(b.x - w * 0.1, c.y - h * 0.02), b];
            p.add(Shape::line(way, st));
            p.circle_filled(a, w * 0.14, col);
            p.circle_filled(b, w * 0.14, col);
        }
        ToolIcon::Eye => {
            // almond outline with the pupil
            let n = 12;
            let mut pts = Vec::with_capacity(2 * n + 2);
            for k in 0..=n {
                let t = k as f32 / n as f32;
                pts.push(Pos2::new(r.left() + w * t, c.y - h * 0.34 * (std::f32::consts::PI * t).sin()));
            }
            for k in (0..=n).rev() {
                let t = k as f32 / n as f32;
                pts.push(Pos2::new(r.left() + w * t, c.y + h * 0.34 * (std::f32::consts::PI * t).sin()));
            }
            p.add(Shape::closed_line(pts, st));
            p.circle_filled(c, w * 0.17, col);
        }
        ToolIcon::Text(t) => {
            p.text(c, Align2::CENTER_CENTER, t, FontId::proportional(12.5), col);
        }
    }
}

/// The dark frame of everything that floats over the map.
pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_premultiplied(17, 17, 17, 240))
        .stroke(Stroke::new(1.0, Color32::from_white_alpha(28)))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(10, 0))
}

/// Small label with a dark halo, readable at any zoom.
pub fn label(painter: &egui::Painter, p: Pos2, anchor: Align2, text: &str, size: f32, color: Color32) {
    let font = FontId::proportional(size);
    for d in [Vec2::new(1.0, 1.0), Vec2::new(-1.0, 1.0), Vec2::new(1.0, -1.0), Vec2::new(-1.0, -1.0)] {
        painter.text(p + d, anchor, text, font.clone(), Color32::from_black_alpha(200));
    }
    painter.text(p, anchor, text, font, color);
}

/// A compact callsign pill above a friendly mark (#488), the same in 2D and 3D. `p` is the mark's centre,
/// `s` its icon size.
pub fn callsign_pill(painter: &egui::Painter, p: Pos2, s: f32, text: &str, fade: f32) {
    let font = FontId::proportional(10.0);
    let galley = painter.layout_no_wrap(text.to_string(), font, Color32::BLACK.gamma_multiply(fade));
    let size = galley.size() + Vec2::new(8.0, 2.0);
    let r = egui::Rect::from_center_size(p - Vec2::new(0.0, s + size.y / 2.0 + 2.0), size);
    painter.rect_filled(r, size.y / 2.0, FRIEND.gamma_multiply(0.9 * fade));
    painter.galley(r.center() - galley.size() / 2.0, galley, Color32::BLACK);
}

/// Grid column letter like Squad's minimap grid (A, B, ... Z, AA, ...).
pub fn grid_letter(i: usize) -> String {
    let mut i = i;
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (i % 26) as u8) as char);
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    s
}

/// Grid reference like "C4-7" (300 m square, then the 100 m keypad).
pub fn grid_ref(x: f32, y: f32) -> String {
    if x < 0.0 || y < 0.0 {
        return String::new();
    }
    let col = (x / 300.0) as usize;
    let row = (y / 300.0) as usize + 1;
    let kx = ((x % 300.0) / 100.0) as usize;
    let ky = ((y % 300.0) / 100.0) as usize;
    let keypad = 7 - ky * 3 + kx;
    format!("{}{}-{}", grid_letter(col), row, keypad)
}

/// Grid reference one level deeper, like "C4-7-1": the 100 m keypad split again into nine 33.3 m
/// sub-keypads, numbered like the keypad (7 8 9 on top, 1 2 3 at the bottom).
pub fn grid_ref_sub(x: f32, y: f32) -> String {
    if x < 0.0 || y < 0.0 {
        return String::new();
    }
    let third = 100.0 / 3.0;
    let sx = (((x % 100.0) / third) as usize).min(2);
    let sy = (((y % 100.0) / third) as usize).min(2);
    format!("{}-{}", grid_ref(x, y), 7 - sy * 3 + sx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_keypads() {
        assert_eq!(grid_ref_sub(1.0, 1.0), "A1-7-7");
        assert_eq!(grid_ref_sub(1.0, 99.0), "A1-7-1");
        assert_eq!(grid_ref_sub(99.0, 99.0), "A1-7-3");
        assert_eq!(grid_ref_sub(50.0, 50.0), "A1-7-5");
        assert_eq!(grid_ref_sub(99.0, 1.0), "A1-7-9");
        assert_eq!(grid_ref_sub(-1.0, 5.0), "");
    }

    #[test]
    fn grid_refs() {
        assert_eq!(grid_letter(0), "A");
        assert_eq!(grid_letter(25), "Z");
        assert_eq!(grid_letter(26), "AA");
        assert_eq!(grid_ref(10.0, 10.0), "A1-7");
        assert_eq!(grid_ref(250.0, 250.0), "A1-3");
        assert_eq!(grid_ref(650.0, 450.0), "C2-4");
        assert_eq!(grid_ref(860.0, 450.0), "C2-6");
    }

    #[test]
    fn heat_ramp_is_transparent_at_zero() {
        assert_eq!(heat(0.0, 1.0)[3], 0);
        assert!(heat(1.0, 1.0)[3] > 200);
    }

    #[test]
    fn friendly_fob_is_drawn_in_friendly_colour() {
        // #219: a friendly FOB used the enemy-shaped icon in red; it must take the friendly palette
        assert_eq!(mark_palette(MarkKind::Fob, Some(FriendlyKind::Fob)).0, FRIEND);
        assert_eq!(mark_palette(MarkKind::Friendly, Some(FriendlyKind::Fob)).0, FRIEND);
        assert_eq!(mark_palette(MarkKind::Fob, Some(FriendlyKind::Hab)).0, FRIEND);
        // an enemy-side FOB (no friendly kind) keeps the enemy colour
        assert_eq!(mark_palette(MarkKind::Fob, None).0, ENEMY);
        assert_eq!(mark_palette(MarkKind::Seen, None).0, ENEMY);
    }
}

/// Marker size factor limits (#277).
pub const MARKER_SIZE: std::ops::RangeInclusive<f32> = 0.5..=2.0;

/// A size in points scaled by the user's marker size (#277). Callers scale; `draw_mark` does not.
pub fn msize(base: f32, k: f32) -> f32 {
    base * k.clamp(*MARKER_SIZE.start(), *MARKER_SIZE.end())
}

/// A click distance: grows with larger markers, never below today's baseline.
pub fn hit_px(base: f32, k: f32) -> f32 {
    base * k.clamp(1.0, *MARKER_SIZE.end())
}

/// A label font size scaled with the markers, at least 10 pt.
pub fn label_pt(base: f32, k: f32) -> f32 {
    msize(base, k).max(10.0)
}

#[cfg(test)]
mod marker_size_tests {
    use super::*;

    #[test]
    fn hit_distance_never_shrinks() {
        assert_eq!(hit_px(14.0, 0.5), 14.0);
        assert_eq!(hit_px(14.0, 1.0), 14.0);
        assert_eq!(hit_px(14.0, 2.0), 28.0);
        assert_eq!(hit_px(14.0, 9.0), 28.0);
    }

    #[test]
    fn scaling_is_clamped() {
        assert_eq!(msize(10.0, 0.1), 5.0);
        assert_eq!(msize(10.0, 5.0), 20.0);
        assert_eq!(label_pt(11.0, 0.5), 10.0);
        assert_eq!(label_pt(11.0, 2.0), 22.0);
    }
}

#[cfg(test)]
mod glyph_tests {
    use super::*;

    /// A symbol missing from every font is drawn as an empty box (#363).
    #[test]
    fn symbols_in_the_interface_are_in_our_fonts() {
        let ctx = egui::Context::default();
        apply(&ctx);
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        let font = egui::FontId::proportional(13.0);
        // every symbol in the source, comments left out
        for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let path = file.unwrap().path();
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            for line in text.lines().map(|l| l.split("//").next().unwrap()) {
                for c in line.chars().filter(|c| !c.is_ascii()) {
                    assert!(ctx.fonts_mut(|f| f.has_glyph(&font, c)), "{c} in {} is not in our fonts", path.display());
                }
            }
        }
    }
}

/// A panel or screen title in the tactical chrome (#447): small, upper case, dim. The Live drawers, Plan,
/// Saved matches and the Stat Tracker all head their sections with it.
pub fn header(text: &str) -> egui::RichText {
    egui::RichText::new(text.to_uppercase()).size(12.0).strong().color(TEXT_DIM)
}
