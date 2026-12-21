//! The pointer tooltip (#106): what the app knows about the map point under the cursor, the same
//! in 2D and 3D. Grid ref, ground height and cover, the heat at the viewed time, which zone the
//! point is in, the mortar solution from the firing point and the distance from the selected mark.

use super::*;
use squadprob_core::terrain::{COVER_FOREST, COVER_URBAN, COVER_WATER};

/// One line of the tooltip: a dim label, then the value.
pub(super) struct TipRow {
    pub label: &'static str,
    pub text: String,
    pub color: Color32,
}

fn row(label: &'static str, text: String) -> TipRow {
    TipRow { label, text, color: style::TEXT }
}

/// Radius the heat readouts count enemies in (m): about a squad's spread, and a distance players
/// think in, unlike a hectare (#145).
pub(super) const NEAR_R: f32 = 50.0;

/// A small expected count, readable: "≈0" below 0.05, one decimal below 10, whole numbers above.
pub(super) fn near_count(v: f32) -> String {
    if v < 0.05 {
        "≈0".into()
    } else if v < 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

/// "NE 047°" from a world offset (x east, y south).
fn bearing_text(dx: f32, dy: f32) -> String {
    let b = radial::bearing_of_heading(dy.atan2(dx));
    format!("{} {:03.0}°", radial::compass_name(b), b.rem_euclid(360.0))
}

impl Live {
    /// Whether the tooltip should show this frame: not while dragging, panning or orbiting, and not
    /// over an open radial menu.
    pub(super) fn coord_tip_allowed(&self, ui: &egui::Ui, settings: &Settings) -> bool {
        settings.show_coord_tip
            && self.radial.is_none()
            && matches!(self.drag, Drag::None)
            && !ui.input(|i| i.pointer.any_down())
    }

    /// The rows for map point (x, y). `height` is the ground height there, if known.
    pub(super) fn coord_rows(&self, x: f32, y: f32, height: Option<f32>, settings: &Settings) -> Vec<TipRow> {
        let mut rows = Vec::new();
        let (mw, mh) = (self.data.meta.width, self.data.meta.height);
        let on_map = x >= 0.0 && y >= 0.0 && x <= mw && y <= mh;
        rows.push(TipRow { label: "Grid", text: format!("{}   ({x:.0}, {y:.0}) m", style::grid_ref(x.max(0.0), y.max(0.0))), color: style::ACTIVE });
        if !on_map {
            rows.push(TipRow { label: "Zone", text: "off the map".into(), color: style::TEXT_DIM });
            return rows;
        }

        // ground: height, then cover from the terrain grid
        let g = &self.data.grid;
        let cell = g.cell_of(x, y);
        let cover = match g.cover.get(cell).copied() {
            Some(COVER_FOREST) => "forest",
            Some(COVER_URBAN) => "urban",
            Some(COVER_WATER) => "water",
            Some(_) => "open",
            None => "",
        };
        let ground = match (height, cover.is_empty()) {
            (Some(h), false) => format!("{h:.0} m  ·  {cover}"),
            (Some(h), true) => format!("{h:.0} m"),
            (None, false) => cover.to_string(),
            (None, true) => String::new(),
        };
        if !ground.is_empty() {
            rows.push(row("Ground", ground));
        }

        // heat at the viewed time: expected enemies within NEAR_R of the point and the chance of at
        // least one (#145); the buffers hold the blended frame for view_t
        if self.exp_buf.len() == g.w * g.h && cell < self.exp_buf.len() {
            let (mut inf, mut veh) = (0f32, 0f32);
            let span = (NEAR_R / g.cell).ceil() as isize;
            let (ci, cj) = ((cell % g.w) as isize, (cell / g.w) as isize);
            for dj in -span..=span {
                for di in -span..=span {
                    let (i, j) = (ci + di, cj + dj);
                    if i < 0 || j < 0 || i >= g.w as isize || j >= g.h as isize {
                        continue;
                    }
                    let c = j as usize * g.w + i as usize;
                    let (cx, cy) = g.center(c);
                    if (cx - x).hypot(cy - y) > NEAR_R {
                        continue;
                    }
                    let v = self.veh_buf.get(c).copied().unwrap_or(0.0);
                    // the heat buffer counts a vehicle as 3 infantry when vehicles are shown; take that back out
                    inf += (self.exp_buf[c] - if settings.show_vehicles { 3.0 * v } else { 0.0 }).max(0.0);
                    veh += v;
                }
            }
            let chance = (1.0 - (-inf).exp()) * 100.0;
            let pct = if chance < 1.0 { "<1%".to_string() } else { format!("{chance:.0}%") };
            let mut text = format!("{} enemies within {NEAR_R:.0} m  ·  {pct} chance of any", near_count(inf));
            if veh >= 0.05 {
                text += &format!("  ·  {} veh", near_count(veh));
            }
            if settings.heat_mode == HeatMode::Relative && self.heat_peak > 0.0 {
                let per_near = std::f32::consts::PI * NEAR_R * NEAR_R / (g.cell * g.cell);
                let shown = self.exp_buf[cell] * per_near;
                text += &format!("  ·  {:.0}% of top", (shown / self.heat_peak * 100.0).min(999.0));
            }
            rows.push(row("Heat", text));
        }

        // zones: capture zone (with its flag state), main protection, no-deploy, playable border
        let layer = &self.data.layer;
        let mut zones: Vec<(String, Color32)> = Vec::new();
        let flags = self.session.state.flags_at(self.view_t);
        let sn = squadprob_core::flags::snap(layer, &flags, self.session.my_team);
        for (si, s) in layer.slots.iter().enumerate() {
            if s.team.is_some() {
                continue;
            }
            // its number in the capture sequence from our main, as on the map (#118)
            let num = sn.numbers[si].map(|n| format!("{n}. ")).unwrap_or_default();
            let implied = sn.implied.get(&si).copied();
            for p in &s.points {
                let inside = if p.shapes.is_empty() { (x - p.x).hypot(y - p.y) <= p.r } else { p.shapes.iter().any(|sh| sh.contains(x, y)) };
                if inside {
                    let st = flags.get(&point_key(&s.id, &p.name)).copied().unwrap_or_default();
                    let c = match st {
                        FlagState::Ours => style::FRIEND,
                        FlagState::Theirs => style::ENEMY,
                        FlagState::Active => style::ACTIVE,
                        _ => style::TEXT,
                    };
                    let text = match (st, implied) {
                        (FlagState::Neutral, Some(imp)) => format!("{num}{} capzone  ·  implied {}", p.name, imp.label().to_lowercase()),
                        (FlagState::Neutral, None) => format!("{num}{} capzone", p.name),
                        _ => format!("{num}{} capzone  ·  {}", p.name, st.label().to_lowercase()),
                    };
                    // the same point can sit in several lanes' slots: list it once
                    if !zones.iter().any(|z| z.0 == text) {
                        zones.push((text, c));
                    }
                }
            }
        }
        for z in &layer.protection_zones {
            let mine = z.team == self.session.my_team;
            let who = if mine { "our" } else { "enemy" };
            let c = if mine { style::FRIEND } else { style::ENEMY };
            let inside = if z.shapes.is_empty() { (x - z.x).hypot(y - z.y) <= z.r } else { z.shapes.iter().any(|sh| sh.contains(x, y)) };
            if inside {
                zones.push((format!("{who} main protection zone"), c));
            } else if z.lock_distance > 0.0 && (x - z.x).hypot(y - z.y) <= z.r + z.lock_distance {
                zones.push((format!("near {who} main: no enemy deployables"), c));
            }
        }
        for z in &layer.no_deploy_zones {
            if z.shapes.iter().any(|sh| sh.contains(x, y)) {
                let name = if z.name.is_empty() { "no-deploy zone".to_string() } else { format!("no-deploy: {}", z.name) };
                zones.push((name, Color32::from_rgb(255, 200, 40)));
            }
        }
        if layer.border.len() >= 3 && !squadprob_core::grid::point_in_poly(x, y, &layer.border) {
            zones.push(("outside the playable area".into(), style::ENEMY));
        }
        for (i, (text, color)) in zones.into_iter().enumerate() {
            rows.push(TipRow { label: if i == 0 { "Zone" } else { "" }, text, color });
        }

        // mortar from the firing point: range, bearing, height difference, mils per charge
        if let Some(a) = self.mortar_from {
            let (dx, dy) = (x - a.0, y - a.1);
            let d = dx.hypot(dy);
            let dh = if self.mortar_auto && self.data.heights.is_some() {
                match (height, self.data.height_at(a.0, a.1)) {
                    (Some(hb), Some(ha)) => hb - ha,
                    _ => self.mortar_dh,
                }
            } else {
                self.mortar_dh
            };
            rows.push(row("Mortar", format!("{d:.0} m  ·  {}  ·  {dh:+.0} m", bearing_text(dx, dy))));
            let charges = &self.mortar_speed_cache;
            let mut any = false;
            for (i, v) in charges.iter().enumerate() {
                if let Some(m) = self.mils(*v, d, dh) {
                    any = true;
                    let label = if charges.len() > 1 { format!("charge {}: ", i + 1) } else { String::new() };
                    let c = if i == self.mortar_charge { style::ACTIVE } else { style::TEXT };
                    rows.push(TipRow { label: "", text: format!("{label}{m:.0} mil  ({:.1}°)", squadprob_core::mortar::mils_to_degrees(m)), color: c });
                }
            }
            if !any {
                rows.push(TipRow { label: "", text: "out of range".into(), color: style::TEXT_DIM });
            }
        }

        // from the selected mark
        if let Some(m) = self.selected.and_then(|id| self.session.mark(id)) {
            let (dx, dy) = (x - m.x, y - m.y);
            rows.push(row("From mark", format!("{}  ·  {:.0} m  ·  {}", m.kind.label(), dx.hypot(dy), bearing_text(dx, dy))));
        }
        rows
    }

    /// Draw the rows in a small box beside the cursor, flipped to stay inside `bounds`.
    pub(super) fn draw_coord_tip(painter: &egui::Painter, pointer: Pos2, bounds: Rect, rows: &[TipRow]) {
        if rows.is_empty() {
            return;
        }
        let font = egui::FontId::proportional(12.5);
        let line = 17.0;
        let pad = Vec2::new(9.0, 6.0);
        // label column as wide as the widest label, plus a gap
        let label_w = rows
            .iter()
            .filter(|r| !r.label.is_empty())
            .map(|r| painter.layout_no_wrap(r.label.to_string(), font.clone(), style::TEXT_DIM).size().x)
            .fold(0.0, f32::max)
            + 12.0;
        let galleys: Vec<_> = rows.iter().map(|r| painter.layout_no_wrap(r.text.clone(), font.clone(), r.color)).collect();
        let text_w = galleys.iter().map(|g| g.size().x).fold(0.0, f32::max);
        let size = Vec2::new(pad.x * 2.0 + label_w + text_w, pad.y * 2.0 + line * rows.len() as f32);
        // below-right of the cursor, clear of the arrow; flip left or up at the edges
        let mut at = pointer + Vec2::new(18.0, 20.0);
        if at.x + size.x > bounds.right() - 4.0 {
            at.x = pointer.x - 14.0 - size.x;
        }
        if at.y + size.y > bounds.bottom() - 4.0 {
            at.y = pointer.y - 12.0 - size.y;
        }
        at.x = at.x.max(bounds.left() + 4.0);
        at.y = at.y.max(bounds.top() + 4.0);
        let r = Rect::from_min_size(at, size);
        painter.rect(r, 4.0, Color32::from_rgba_unmultiplied(20, 20, 20, 235), Stroke::new(1.0, Color32::from_white_alpha(40)), StrokeKind::Inside);
        for (i, (rw, g)) in rows.iter().zip(galleys).enumerate() {
            let y = r.top() + pad.y + line * i as f32 + line * 0.5;
            if !rw.label.is_empty() {
                painter.text(Pos2::new(r.left() + pad.x, y), Align2::LEFT_CENTER, rw.label, font.clone(), style::TEXT_DIM);
            }
            let gp = Pos2::new(r.left() + pad.x + label_w, y - g.size().y * 0.5);
            painter.galley(gp, g, rw.color);
        }
    }
}
