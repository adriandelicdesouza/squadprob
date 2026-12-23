//! The 2D map's pan and zoom, and the parts of its picture that need no running match: the grid, the
//! playable border, main bases and capture zones. Live mode and the Scenario Builder (#246) both draw
//! with these.

use crate::style;
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};
use squadprob_core::data::{Layer, Point};
use squadprob_core::flags::slot_view;
use squadprob_core::session::FlagState;
use std::collections::BTreeMap;

pub struct MapView {
    /// World point at the centre of the map rect (m).
    pub center: (f32, f32),
    /// Screen points per metre.
    pub zoom: f32,
    pub fitted: bool,
}

impl MapView {
    pub fn new(size: (f32, f32)) -> MapView {
        MapView { center: (size.0 * 0.5, size.1 * 0.5), zoom: 0.2, fitted: false }
    }

    pub fn to_screen(&self, rect: Rect, x: f32, y: f32) -> Pos2 {
        rect.center() + Vec2::new((x - self.center.0) * self.zoom, (y - self.center.1) * self.zoom)
    }

    pub fn to_world(&self, rect: Rect, p: Pos2) -> (f32, f32) {
        let d = (p - rect.center()) / self.zoom;
        (self.center.0 + d.x, self.center.1 + d.y)
    }

    /// Show the whole map, leaving `clear` points of height free.
    pub fn fit(&mut self, rect: Rect, size: (f32, f32), clear: f32) {
        self.zoom = (rect.width() * 0.95 / size.0).min((rect.height() - clear).max(100.0) / size.1);
        self.center = (size.0 * 0.5, size.1 * 0.5);
        self.fitted = true;
    }

    /// Zoom around the cursor with the wheel or a pinch.
    pub fn wheel(&mut self, ui: &egui::Ui, rect: Rect, size: (f32, f32), cursor: Pos2) {
        let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let f = (scroll * 0.0018).exp() * pinch;
        if (f - 1.0).abs() > 1e-4 {
            self.zoom_at(rect, size, cursor, f);
        }
    }

    fn zoom_at(&mut self, rect: Rect, size: (f32, f32), cursor: Pos2, f: f32) {
        let before = self.to_world(rect, cursor);
        let fit = (rect.width() / size.0).min(rect.height() / size.1);
        self.zoom = (self.zoom * f).clamp(fit * 0.5, 4.0);
        let after = self.to_world(rect, cursor);
        self.center.0 += before.0 - after.0;
        self.center.1 += before.1 - after.1;
    }

    /// Move the map by a drag of `d` screen points.
    pub fn pan(&mut self, d: Vec2) {
        self.center.0 -= d.x / self.zoom;
        self.center.1 -= d.y / self.zoom;
    }
}

/// Squad's lettered 300 m grid, with keypads once they are big enough to read. The letters and numbers
/// stay right of and below `clear`.
pub fn draw_grid(painter: &egui::Painter, view: &MapView, rect: Rect, (mw, mh): (f32, f32), clear: Pos2) {
    let map_rect = Rect::from_min_max(view.to_screen(rect, 0.0, 0.0), view.to_screen(rect, mw, mh));
    let z = view.zoom;
    let major = Stroke::new(1.0, Color32::from_black_alpha(140));
    let minor = Stroke::new(0.5, Color32::from_black_alpha(70));
    let show_keypads = 100.0 * z > 22.0;
    let show_subs = 100.0 / 3.0 * z > 22.0;
    let faint = Stroke::new(0.5, Color32::from_black_alpha(40));
    let mut x = 0.0;
    let mut i = 0usize;
    while x <= mw + 0.1 {
        let sx = view.to_screen(rect, x, 0.0).x;
        painter.line_segment([Pos2::new(sx, map_rect.top()), Pos2::new(sx, map_rect.bottom())], major);
        if x + 300.0 <= mw + 150.0 {
            let lx = view.to_screen(rect, x + 150.0, 0.0).x;
            style::label(painter, Pos2::new(lx, map_rect.top().max(clear.y) + 2.0), Align2::CENTER_TOP, &style::grid_letter(i), 12.0, style::TEXT);
        }
        if show_keypads {
            for k in 1..3 {
                let kx = view.to_screen(rect, x + 100.0 * k as f32, 0.0).x;
                painter.line_segment([Pos2::new(kx, map_rect.top()), Pos2::new(kx, map_rect.bottom())], minor);
            }
            if show_subs {
                for k in (1..9).filter(|k| k % 3 != 0) {
                    let kx = view.to_screen(rect, x + 100.0 / 3.0 * k as f32, 0.0).x;
                    painter.line_segment([Pos2::new(kx, map_rect.top()), Pos2::new(kx, map_rect.bottom())], faint);
                }
            }
        }
        x += 300.0;
        i += 1;
    }
    let mut y = 0.0;
    let mut j = 1usize;
    while y <= mh + 0.1 {
        let sy = view.to_screen(rect, 0.0, y).y;
        painter.line_segment([Pos2::new(map_rect.left(), sy), Pos2::new(map_rect.right(), sy)], major);
        if y + 300.0 <= mh + 150.0 {
            let ly = view.to_screen(rect, 0.0, y + 150.0).y;
            style::label(painter, Pos2::new(map_rect.left().max(clear.x) + 3.0, ly), Align2::LEFT_CENTER, &j.to_string(), 12.0, style::TEXT);
        }
        if show_keypads {
            for k in 1..3 {
                let ky = view.to_screen(rect, 0.0, y + 100.0 * k as f32).y;
                painter.line_segment([Pos2::new(map_rect.left(), ky), Pos2::new(map_rect.right(), ky)], minor);
            }
            if show_subs {
                for k in (1..9).filter(|k| k % 3 != 0) {
                    let ky = view.to_screen(rect, 0.0, y + 100.0 / 3.0 * k as f32).y;
                    painter.line_segment([Pos2::new(map_rect.left(), ky), Pos2::new(map_rect.right(), ky)], faint);
                }
            }
        }
        y += 300.0;
        j += 1;
    }
}

/// The playable border, with the ground outside it shaded out to `size`.
pub fn draw_border(painter: &egui::Painter, view: &MapView, rect: Rect, layer: &Layer, (mw, mh): (f32, f32)) {
    if layer.border.len() < 3 {
        return;
    }
    let mut pts: Vec<Pos2> = layer.border.iter().map(|(x, y)| view.to_screen(rect, *x, *y)).collect();
    pts.push(pts[0]);
    painter.add(Shape::line(pts, Stroke::new(1.5, Color32::from_rgba_unmultiplied(255, 80, 60, 140))));
    // shade the ground outside a rectangular playable area (#31). Only when every edge is
    // axis-aligned: for any other outline a bounding box would shade the wrong ground.
    let n = layer.border.len();
    let aligned = (0..n).all(|i| {
        let (a, b) = (layer.border[i], layer.border[(i + 1) % n]);
        (a.0 - b.0).abs() < 0.5 || (a.1 - b.1).abs() < 0.5
    });
    if aligned {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in &layer.border {
            x0 = x0.min(*x);
            y0 = y0.min(*y);
            x1 = x1.max(*x);
            y1 = y1.max(*y);
        }
        let shade = Color32::from_black_alpha(150);
        let strips = [(0.0, 0.0, mw, y0), (0.0, y1, mw, mh), (0.0, y0, x0, y1), (x1, y0, mw, y1)];
        for (a, b, c, d) in strips {
            if c > a && d > b {
                let r = Rect::from_min_max(view.to_screen(rect, a, b), view.to_screen(rect, c, d));
                painter.rect_filled(r.intersect(rect), 0.0, shade);
            }
        }
    }
}

/// The main bases' protection zones.
pub fn draw_protection(painter: &egui::Painter, view: &MapView, rect: Rect, layer: &Layer, my_team: u8) {
    for z in &layer.protection_zones {
        let c = if z.team == my_team { style::FRIEND } else { style::ENEMY };
        if z.shapes.is_empty() {
            painter.circle_stroke(view.to_screen(rect, z.x, z.y), z.r * view.zoom, Stroke::new(1.5, c.gamma_multiply(0.7)));
        } else {
            for sh in &z.shapes {
                for ring in sh.outlines() {
                    let pts: Vec<Pos2> = ring.iter().map(|&(x, y)| view.to_screen(rect, x, y)).collect();
                    painter.add(egui::epaint::PathShape::closed_line(pts, Stroke::new(1.5, c.gamma_multiply(0.7))));
                }
            }
        }
        // enemy deployables can't be placed inside the lock distance (#30); a thin ring shows it
        if z.lock_distance > 0.0 && z.shapes.len() <= 1 {
            painter.circle_stroke(view.to_screen(rect, z.x, z.y), (z.r + z.lock_distance) * view.zoom, Stroke::new(0.8, c.gamma_multiply(0.35)));
        }
    }
}

/// Lane lines between flags (thin). Only candidates still possible are drawn: eliminated lanes and
/// resolved clusters are hidden, not greyed (#flag-lanes).
/// `sit` is the lane situation for `flags` (`flags::situation`), passed in so it is worked out once a frame, not per call.
pub fn draw_lanes(painter: &egui::Painter, view: &MapView, rect: Rect, layer: &Layer, flags: &BTreeMap<String, FlagState>, sit: &squadprob_core::flags::Situation) {
    // slot index by id, so each edge finds its ends in one lookup
    let index: BTreeMap<&str, usize> = layer.slots.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
    let is_candidate = |id: &str| index.get(id).map_or(true, |&i| sit.candidates[i]);
    for (a, b) in &layer.edges {
        if !is_candidate(a) || !is_candidate(b) {
            continue;
        }
        let (Some(&ia), Some(&ib)) = (index.get(a.as_str()), index.get(b.as_str())) else { continue };
        let (sa, sb) = (&layer.slots[ia], &layer.slots[ib]);
        let (va, vb) = (slot_view(sa, flags), slot_view(sb, flags));
        let line = [view.to_screen(rect, va.x, va.y), view.to_screen(rect, vb.x, vb.y)];
        painter.line_segment(line, Stroke::new(3.0, Color32::from_black_alpha(60)));
        painter.line_segment(line, Stroke::new(1.0, Color32::from_white_alpha(120)));
    }
}

/// Both teams' main bases.
pub fn draw_mains(painter: &egui::Painter, view: &MapView, rect: Rect, layer: &Layer, my_team: u8) {
    for slot in &layer.slots {
        if let Some(t) = slot.team {
            let p = view.to_screen(rect, slot.x, slot.y);
            let c = if t == my_team { style::FRIEND } else { style::ENEMY };
            painter.rect_filled(Rect::from_center_size(p, Vec2::splat(16.0)), 3.0, c);
            painter.rect_stroke(Rect::from_center_size(p, Vec2::splat(16.0)), 3.0, Stroke::new(1.5, Color32::BLACK), StrokeKind::Outside);
            style::label(painter, p + Vec2::new(0.0, 12.0), Align2::CENTER_TOP, "MAIN", 11.0, c);
        }
    }
}

/// A capture zone's outline in `col`, heavier when it is the `active` one. Returns the radius (screen
/// points) that labels should stay clear of.
pub fn draw_zone(painter: &egui::Painter, view: &MapView, rect: Rect, pt: &Point, col: Color32, alpha: f32, active: bool) -> f32 {
    let p = view.to_screen(rect, pt.x, pt.y);
    let r = (pt.r * view.zoom).clamp(9.0, 60.0);
    let fill = if active { 0.35 } else { 0.18 };
    // a dark edge under the outline, so white zones stay visible on the light topographic map
    let edge = Stroke::new(if active { 6.5 } else { 4.5 }, Color32::from_black_alpha(140));
    let stroke = Stroke::new(if active { 4.0 } else { 2.0 }, col.gamma_multiply(alpha));
    if pt.shapes.is_empty() {
        painter.circle_filled(p, r, col.gamma_multiply(fill * alpha));
        painter.circle_stroke(p, r, edge);
        painter.circle_stroke(p, r, stroke);
    } else {
        // real capture-zone outline from SquadCalc's layer data (#29)
        for sh in &pt.shapes {
            for ring in sh.outlines() {
                let pts: Vec<Pos2> = ring.iter().map(|&(x, y)| view.to_screen(rect, x, y)).collect();
                painter.add(Shape::closed_line(pts.clone(), edge));
                painter.add(egui::epaint::PathShape::convex_polygon(pts, col.gamma_multiply(fill * alpha), stroke));
            }
        }
    }
    r
}

/// The number on a capture zone; nothing when `tag` is empty.
pub fn draw_badge(painter: &egui::Painter, p: Pos2, tag: &str, col: Color32, alpha: f32) {
    if !tag.is_empty() {
        painter.rect_filled(Rect::from_center_size(p, Vec2::splat(18.0)), CornerRadius::same(3), Color32::from_black_alpha((200.0 * alpha) as u8));
        painter.text(p, Align2::CENTER_CENTER, tag, egui::FontId::proportional(12.0), col);
    }
}

/// A FOB's build radius and, outside it, the distance to the next radio (`exclusion`, in metres).
pub fn fob_rings(painter: &egui::Painter, p: Pos2, zoom: f32, exclusion: f32, col: Color32) {
    let build = squadprob_core::emplacement::FOB_RADIUS * zoom;
    painter.circle_stroke(p, exclusion * zoom, Stroke::new(1.5, col.gamma_multiply(0.55)));
    painter.circle_filled(p, build, col.gamma_multiply(0.08));
    painter.circle_stroke(p, build, Stroke::new(1.5, col.gamma_multiply(0.8)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zooming_keeps_the_ground_under_the_cursor() {
        let rect = Rect::from_min_size(Pos2::new(400.0, 60.0), Vec2::new(1000.0, 800.0));
        let mut v = MapView::new((4000.0, 4000.0));
        v.fit(rect, (4000.0, 4000.0), 0.0);
        assert!(rect.contains(v.to_screen(rect, 0.0, 0.0)) && rect.contains(v.to_screen(rect, 4000.0, 4000.0)));
        let cursor = Pos2::new(600.0, 300.0);
        let w = v.to_world(rect, cursor);
        v.zoom_at(rect, (4000.0, 4000.0), cursor, 3.0);
        assert!(v.to_screen(rect, w.0, w.1).distance(cursor) < 0.01);
        // dragging moves the ground with the hand
        v.pan(Vec2::new(30.0, -20.0));
        assert!(v.to_screen(rect, w.0, w.1).distance(cursor + Vec2::new(30.0, -20.0)) < 0.01);
    }
}
