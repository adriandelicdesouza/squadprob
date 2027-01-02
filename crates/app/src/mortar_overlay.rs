//! The mortar's range circles (#429) and the spread of its shells along the flightpath (#430), in 2D
//! and 3D.
//!
//! Range circles: the close one (the dead zone a shell can't land inside) and the far one, round the
//! calculator's firing point as soon as it is set, and round a selected mortar or rocket pod mark.
//! Flightpath cone: the 25 sampled rays of `mortar::flightpath_cone` checked against the 3D scene's
//! sight surface (buildings and trees too, `Exposure::surface`), kept until the shot, the weapon or the
//! surface changes. In 3D it is drawn as a see-through cone along the arc, in 2D as the corridor the
//! shells spread over on the ground, with a marker where they first clip cover. All of it is an estimate.

use super::*;
use squadprob_core::mortar::{self, ClipStatus, FlightCone, RangeLimits};

/// What the cone was worked out for: firing point, target, weapon, height difference and the sight
/// surface's revision.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ConeKey {
    from: (u32, u32),
    to: (u32, u32),
    weapon: String,
    dh: u32,
    surface_rev: u64,
}

/// Points round a drawn range circle.
const RING_STEPS: usize = 72;

/// The circle's colour: ours blue, the enemy's red.
fn side_color(ours: bool) -> Color32 {
    if ours { style::FRIEND_TEXT } else { style::ENEMY_TEXT }
}

/// The cone's colour by what it meets on the way: clear amber, part clipped orange, blocked red.
pub(super) fn clip_color(s: ClipStatus) -> Color32 {
    match s {
        ClipStatus::Clear => Color32::from_rgb(255, 196, 30),
        ClipStatus::PartialClip => Color32::from_rgb(255, 130, 30),
        ClipStatus::Blocked => Color32::from_rgb(235, 50, 40),
    }
}

/// The labels on the two circles: "Min 50 m" and "Max 1230 m".
pub(super) fn ring_labels(r: &RangeLimits) -> (String, String) {
    (format!("Min {:.0} m", r.min_m), format!("Max {:.0} m", r.max_m))
}

/// A circle on the ground in map metres, closed.
fn circle(c: (f32, f32), r: f32) -> Vec<(f32, f32)> {
    (0..=RING_STEPS)
        .map(|k| {
            let a = k as f32 / RING_STEPS as f32 * std::f32::consts::TAU;
            (c.0 + r * a.cos(), c.1 + r * a.sin())
        })
        .collect()
}

/// A line of the cone's note in the mortar window: what share of the shells may clip cover, and where.
pub(super) fn cone_note(c: &FlightCone) -> (String, Color32) {
    let pct = (c.clip_fraction * 100.0).round();
    let at = c.worst_clip.map(|(d, _)| format!(" {d:.0} m out")).unwrap_or_default();
    match c.status {
        ClipStatus::Clear => ("Estimate: the whole spread clears the cover on the way".into(), style::TEXT_DIM),
        ClipStatus::PartialClip => (format!("Estimate: about {pct:.0}% of shells may clip cover{at}"), clip_color(c.status)),
        ClipStatus::Blocked => (format!("Estimate: the aimed shot clips cover{at}, and about {pct:.0}% of shells would"), clip_color(c.status)),
    }
}

impl Live {
    /// The close and far circles of `weapon` fired from a point `dh` m below its target. With "Real max
    /// range" off both are for flat ground.
    fn range_limits_for(&self, weapon: &str, dh: f32) -> RangeLimits {
        let w = mortar::weapon(weapon);
        mortar::range_limits(&w, w.velocity, dh, self.mortar_real_range)
    }

    /// Both range circles round `c`, with their labels on top. `at` puts a map point on screen and
    /// `line` a polyline (draped on the ground in 3D).
    fn draw_range_rings(painter: &egui::Painter, c: (f32, f32), r: &RangeLimits, col: Color32, at: &impl Fn(f32, f32) -> Option<Pos2>, line: &impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>) {
        let (min_txt, max_txt) = ring_labels(r);
        let halo = Color32::from_black_alpha(150);
        if r.max_m > 1.0 {
            for run in line(&circle(c, r.max_m)) {
                painter.add(Shape::line(run.clone(), Stroke::new(3.0, halo)));
                painter.add(Shape::line(run, Stroke::new(1.6, col)));
            }
            if let Some(p) = at(c.0, c.1 - r.max_m) {
                style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &max_txt, 12.0, col);
            }
        }
        if r.min_m > 1.0 {
            for run in line(&circle(c, r.min_m)) {
                painter.extend(Shape::dashed_line(&run, Stroke::new(3.0, halo), 6.0, 4.0));
                painter.extend(Shape::dashed_line(&run, Stroke::new(1.6, col), 6.0, 4.0));
            }
            if let Some(p) = at(c.0, c.1 - r.min_m) {
                style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &min_txt, 11.5, col);
            }
        }
    }

    /// The calculator's range circles round its firing point, as soon as one is set (#429).
    pub(super) fn draw_mortar_ranges(&self, painter: &egui::Painter, settings: &Settings, at: impl Fn(f32, f32) -> Option<Pos2>, line: impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>) {
        let Some(a) = self.mortar_from.filter(|_| settings.mortar_show_ranges) else { return };
        let dh = if self.mortar_to.is_some() { self.mortar_dh } else { 0.0 };
        let r = self.range_limits_for(&self.mortar_weapon_name, dh);
        Self::draw_range_rings(painter, a, &r, side_color(true), &at, &line);
    }

    /// The range circles of the selected mortar or rocket pod mark (#429), blue for ours and red for the
    /// enemy's.
    pub(super) fn draw_selected_weapon_rings(&self, painter: &egui::Painter, settings: &Settings, at: impl Fn(f32, f32) -> Option<Pos2>, line: impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>) {
        if !settings.mortar_show_ranges {
            return;
        }
        let Some(m) = self.selected.and_then(|id| self.session.mark(id)) else { return };
        let Some(name) = m.deployable.and_then(mortar::weapon_for_deployable) else { return };
        let w = mortar::weapon(name);
        // flat ground: the mark has no target to take a height difference from
        let r = mortar::range_limits(&w, w.velocity, 0.0, false);
        Self::draw_range_rings(painter, (m.x, m.y), &r, side_color(m.kind == MarkKind::Friendly), &at, &line);
    }

    /// Work out the flightpath cone again when the shot, the weapon or the sight surface changed (#430).
    pub(super) fn update_mortar_cone(&mut self, settings: &Settings) {
        let (Some(a), Some(b), true) = (self.mortar_from, self.mortar_to, settings.mortar_show_cone) else {
            self.exp.cone = None;
            return;
        };
        let Some((s, rev)) = self.exposure.surface() else {
            self.exp.cone = None;
            return;
        };
        let key = ConeKey {
            from: (a.0.to_bits(), a.1.to_bits()),
            to: (b.0.to_bits(), b.1.to_bits()),
            weapon: self.mortar_weapon_name.clone(),
            dh: self.mortar_dh.to_bits(),
            surface_rev: rev,
        };
        if self.exp.cone.as_ref().is_some_and(|c| c.0 == key) {
            return;
        }
        let v = self.settings_mortar_speed();
        let d = (b.0 - a.0).hypot(b.1 - a.1);
        let cone = match self.aim(v, d, self.mortar_dh) {
            Ok(mils) if d > 1.0 => {
                let w = mortar::weapon(&self.mortar_weapon_name);
                let (ux, uy) = ((b.0 - a.0) / d, (b.1 - a.1) / d);
                // to the right of the line of fire, with y south
                let (px, py) = (-uy, ux);
                // heights over the muzzle, as the shot's own obstruction check takes them
                let base = s.ground_at(a.0, a.1) + MUZZLE_UP;
                Some(mortar::flightpath_cone(&w, v, mils / mortar::MILS_PER_RAD, d, self.mortar_dh, |along, lat| {
                    s.top_at(a.0 + ux * along + px * lat, a.1 + uy * along + py * lat) - base
                }))
            }
            _ => None,
        };
        self.exp.cone = Some((key, cone));
    }

    /// The cone, once worked out for the current shot.
    pub(super) fn mortar_cone(&self) -> Option<&FlightCone> {
        self.exp.cone.as_ref().and_then(|c| c.1.as_ref()).filter(|c| !c.samples.is_empty())
    }

    /// Where along the line of fire a distance from the firing point is.
    fn along(a: (f32, f32), b: (f32, f32), d: f32) -> ((f32, f32), (f32, f32)) {
        let len = (b.0 - a.0).hypot(b.1 - a.1).max(1e-3);
        let u = ((b.0 - a.0) / len, (b.1 - a.1) / len);
        ((a.0 + u.0 * d, a.1 + u.1 * d), (-u.1, u.0))
    }

    /// The cone on the 2D map: the corridor the shells spread over, and a marker where they first clip.
    pub(super) fn draw_mortar_cone_2d(&self, painter: &egui::Painter, at: impl Fn(f32, f32) -> Option<Pos2>) {
        let (Some(a), Some(b), Some(c)) = (self.mortar_from, self.mortar_to, self.mortar_cone()) else { return };
        let col = clip_color(c.status);
        let edge = |side: f32| -> Vec<Pos2> {
            c.samples
                .iter()
                .filter_map(|s| {
                    let (p, n) = Self::along(a, b, s.dist_m);
                    at(p.0 + n.0 * s.lateral_half_m * side, p.1 + n.1 * s.lateral_half_m * side)
                })
                .collect()
        };
        let (left, right) = (edge(-1.0), edge(1.0));
        if left.len() >= 2 && right.len() >= 2 {
            let mut poly = left.clone();
            poly.extend(right.iter().rev());
            painter.add(Shape::convex_polygon(poly, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 40), Stroke::NONE));
            for side in [left, right] {
                painter.add(Shape::line(side, Stroke::new(1.2, col.gamma_multiply(0.8))));
            }
        }
        self.draw_clip_marker(painter, a, b, c, &at);
    }

    /// The first clip, as a ringed dot with a short label.
    fn draw_clip_marker(&self, painter: &egui::Painter, a: (f32, f32), b: (f32, f32), c: &FlightCone, at: &impl Fn(f32, f32) -> Option<Pos2>) {
        let Some((d, _)) = c.worst_clip else { return };
        let (p, _) = Self::along(a, b, d);
        if let Some(q) = at(p.0, p.1) {
            let col = clip_color(c.status);
            painter.circle(q, 5.0, col, Stroke::new(2.0, Color32::BLACK));
            let txt = format!("{:.0}% may clip · estimate", (c.clip_fraction * 100.0).round());
            style::label(painter, q + Vec2::new(9.0, 0.0), Align2::LEFT_CENTER, &txt, 11.5, col);
        }
    }

    /// The cone in 3D: a see-through ribbon from the lowest to the highest ray along the arc, and one
    /// across it as wide as the spread, both from the firing point to the target.
    pub(super) fn draw_mortar_cone_3d(&self, v3: &crate::view3d::View3d, painter: &egui::Painter) {
        let (Some(a), Some(b), Some(c)) = (self.mortar_from, self.mortar_to, self.mortar_cone()) else { return };
        let col = clip_color(c.status);
        let fill = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 46);
        // heights in the 3D scene: the muzzle stands on its ground
        let base = v3.ground.at(a.0, a.1) + MUZZLE_UP;
        let put = |x: f32, y: f32, z: f32| v3.project(glam::Vec3::new(x, (base + z) * v3.exag, y));
        let mut mesh = egui::Mesh::default();
        let mut quad = |q: [Option<Pos2>; 4]| {
            if let [Some(p0), Some(p1), Some(p2), Some(p3)] = q {
                let i = mesh.vertices.len() as u32;
                for p in [p0, p1, p2, p3] {
                    mesh.colored_vertex(p, fill);
                }
                mesh.add_triangle(i, i + 1, i + 2);
                mesh.add_triangle(i + 1, i + 2, i + 3);
            }
        };
        let mut high: Vec<Pos2> = Vec::new();
        let mut low: Vec<Pos2> = Vec::new();
        for w in c.samples.windows(2) {
            let (s0, s1) = (&w[0], &w[1]);
            let ((p0, n0), (p1, n1)) = (Self::along(a, b, s0.dist_m), Self::along(a, b, s1.dist_m));
            // up and down
            quad([put(p0.0, p0.1, s0.low_z), put(p0.0, p0.1, s0.high_z), put(p1.0, p1.1, s1.low_z), put(p1.0, p1.1, s1.high_z)]);
            // side to side, at the aimed ray's height
            let (h0, h1) = (s0.lateral_half_m, s1.lateral_half_m);
            quad([
                put(p0.0 - n0.0 * h0, p0.1 - n0.1 * h0, s0.nominal_z),
                put(p0.0 + n0.0 * h0, p0.1 + n0.1 * h0, s0.nominal_z),
                put(p1.0 - n1.0 * h1, p1.1 - n1.1 * h1, s1.nominal_z),
                put(p1.0 + n1.0 * h1, p1.1 + n1.1 * h1, s1.nominal_z),
            ]);
        }
        for s in &c.samples {
            let (p, _) = Self::along(a, b, s.dist_m);
            high.extend(put(p.0, p.1, s.high_z));
            low.extend(put(p.0, p.1, s.low_z));
        }
        painter.add(Shape::mesh(mesh));
        for edge in [high, low] {
            if edge.len() >= 2 {
                painter.add(Shape::line(edge, Stroke::new(1.0, col.gamma_multiply(0.7))));
            }
        }
        // the first clip, at the aimed ray's height there
        if let Some((d, _)) = c.worst_clip {
            let z = c.samples.windows(2).find(|w| w[1].dist_m >= d).map(|w| {
                let f = ((d - w[0].dist_m) / (w[1].dist_m - w[0].dist_m).max(1e-3)).clamp(0.0, 1.0);
                w[0].low_z + (w[1].low_z - w[0].low_z) * f
            });
            let at = |x: f32, y: f32| put(x, y, z.unwrap_or(0.0));
            self.draw_clip_marker(painter, a, b, c, &at);
        }
    }
}

/// One impact's counter-battery picture (#506): the band the tube is in, and the buildable ground in it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CbEntry {
    pub id: u64,
    pub impact: (f32, f32),
    pub band: mortar::OriginBand,
    /// Buildable candidate cells with their share of the weight, best first, and the cell size (m).
    pub cells: Vec<(f32, f32, f32)>,
    pub step: f32,
}

/// What the counter-battery picture was worked out for.
pub(super) type CbKey = (Option<(u64, i64, u64)>, u8, Vec<[u32; 7]>);

/// The weapons an Impact mark can be fired from, as the card offers them.
const CB_WEAPONS: [(squadprob_core::session::DeployableKind, &str); 2] =
    [(squadprob_core::session::DeployableKind::Mortar, "Mortar"), (squadprob_core::session::DeployableKind::RocketPod, "UB-32")];

/// Default thump-to-impact gap (s) inside the weapon's valid gap range.
pub(super) fn default_thump_gap(w: squadprob_core::session::DeployableKind) -> f32 {
    if w == squadprob_core::session::DeployableKind::RocketPod { 3.0 } else { 17.0 }
}

/// Keeps `g` when switching weapon if it falls inside the new weapon's valid band; otherwise resets.
pub(super) fn gap_for_weapon(w: squadprob_core::session::DeployableKind, g: f32) -> f32 {
    let mut inp = mortar::ReverseOriginInput::new((0.0, 0.0), w);
    inp.gap_s = Some(g);
    if mortar::reverse_origin(&inp).is_some() { g } else { default_thump_gap(w) }
}

/// Whether a candidate origin cell sits inside the map bounds and playable border polygon.
pub(super) fn cb_in_play(width: f32, height: f32, border: &[(f32, f32)], x: f32, y: f32) -> bool {
    (0.0..=width).contains(&x) && (0.0..=height).contains(&y) && (border.len() < 3 || squadprob_core::grid::point_in_poly(x, y, border))
}

/// Anchor point for the counter-battery range label: sector arc midpoint if sectored, else due north.
pub(super) fn cb_label_anchor(impact: (f32, f32), b: &mortar::OriginBand) -> (f32, f32) {
    let north = (impact.0, impact.1 - b.likely_range_m);
    if b.sector.is_some() { b.arc.get(b.arc.len() / 2).copied().unwrap_or(north) } else { north }
}

/// The reverse-origin input an Impact mark stands for.
pub(super) fn cb_input(m: &Mark) -> mortar::ReverseOriginInput {
    let mut inp = mortar::ReverseOriginInput::new((m.x, m.y), m.origin_weapon.unwrap_or(squadprob_core::session::DeployableKind::Mortar));
    inp.bearing_deg = m.thump_bearing;
    inp.gap_s = m.thump_gap;
    inp
}

fn cb_key(m: &Mark) -> [u32; 7] {
    let w = m.origin_weapon.unwrap_or(squadprob_core::session::DeployableKind::Mortar);
    [
        m.id as u32,
        m.x.to_bits(),
        m.y.to_bits(),
        CB_WEAPONS.iter().position(|c| c.0 == w).unwrap_or(0) as u32,
        m.thump_bearing.map_or(u32::MAX, f32::to_bits),
        m.thump_gap.map_or(u32::MAX, f32::to_bits),
        m.t.to_bits(),
    ]
}

impl Live {
    /// Whether any Impact mark is active at the viewed time, for the View toggle.
    pub(super) fn has_active_impacts(&self) -> bool {
        self.session.state.marks.iter().any(|m| m.kind == MarkKind::Impact && m.active_at(self.view_t))
    }

    /// Work the counter-battery bands out again when an Impact mark, its clues or the HAB search areas
    /// changed. Cheap (a few hundred ballistic solves and a coarse grid), and kept between frames.
    pub(super) fn update_counter_battery(&mut self, settings: &Settings) {
        let marks: Vec<&Mark> = self
            .session
            .state
            .marks
            .iter()
            .filter(|m| m.kind == MarkKind::Impact && m.active_at(self.view_t) && (settings.show_counter_battery || self.selected == Some(m.id)))
            .collect();
        if marks.is_empty() {
            self.exp.cb = None;
            return;
        }
        let key: CbKey = (self.hunt_key, self.session.my_team, marks.iter().map(|m| cb_key(m)).collect());
        if self.exp.cb.as_ref().is_some_and(|c| c.0 == key) {
            return;
        }
        let g = &self.data.grid;
        let blocked = Some((g.water.as_slice(), g.w, g.h, g.cell));
        let (layer, my_team) = (&self.data.layer, self.session.my_team);
        let (width, height) = (self.data.meta.width, self.data.meta.height);
        let entries = marks
            .iter()
            .filter_map(|m| {
                let inp = cb_input(m);
                let band = mortar::reverse_origin(&inp)?;
                let step = (band.max_range_m / 60.0).max(25.0);
                let cells = mortar::origin_cells(&band, inp.impact, step, |x, y| {
                    cb_in_play(width, height, &layer.border, x, y) && squadprob_core::emplacement::buildable(layer, my_team, blocked, x, y)
                });
                let cells = mortar::score_origins(&cells, |x, y| mortar::fobhunt_prior(&self.hunts, x, y));
                Some(CbEntry { id: m.id, impact: inp.impact, band, cells, step })
            })
            .collect();
        self.exp.cb = Some((key, entries));
    }

    /// Points on a circle of radius `r` round `c`, over the band's sector or all the way round.
    fn cb_ring(e: &CbEntry, r: f32) -> Vec<(f32, f32)> {
        const N: usize = 48;
        let (a0, width) = match e.band.sector {
            Some((a0, a1)) => (a0, (a1 - a0).rem_euclid(std::f32::consts::TAU)),
            None => (0.0, std::f32::consts::TAU),
        };
        (0..=N)
            .map(|k| {
                let a = a0 + width * k as f32 / N as f32;
                (e.impact.0 + r * a.cos(), e.impact.1 + r * a.sin())
            })
            .collect()
    }

    /// The counter-battery origin band of each active Impact mark, in 2D and 3D (#506): the likely
    /// range as a solid arc, the nearest and furthest as dashed ones, and the buildable ground inside as
    /// dots. Shown for all of them with "Counter-battery origins" on, and for the selected one always.
    pub(super) fn draw_counter_battery(&self, painter: &egui::Painter, at: impl Fn(f32, f32) -> Option<Pos2>, line: impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>) {
        let Some((_, entries)) = &self.exp.cb else { return };
        let col = Color32::from_rgb(255, 150, 40);
        let halo = Color32::from_black_alpha(150);
        for e in entries {
            let b = &e.band;
            for (r, dashed) in [(b.min_range_m, true), (b.max_range_m, true), (b.likely_range_m, false)] {
                if r < 1.0 {
                    continue;
                }
                for run in line(&Self::cb_ring(e, r)) {
                    if dashed {
                        painter.extend(Shape::dashed_line(&run, Stroke::new(3.0, halo), 6.0, 4.0));
                        painter.extend(Shape::dashed_line(&run, Stroke::new(1.5, col), 6.0, 4.0));
                    } else {
                        painter.add(Shape::line(run.clone(), Stroke::new(3.5, halo)));
                        painter.add(Shape::line(run, Stroke::new(2.0, col)));
                    }
                }
            }
            // the sector's two sides
            if b.sector.is_some() {
                let (inner, outer) = (Self::cb_ring(e, b.min_range_m), Self::cb_ring(e, b.max_range_m));
                for (a, z) in [(inner.first(), outer.first()), (inner.last(), outer.last())] {
                    if let (Some(a), Some(z)) = (a, z) {
                        for run in line(&[*a, *z]) {
                            painter.add(Shape::line(run, Stroke::new(1.2, col.gamma_multiply(0.8))));
                        }
                    }
                }
            }
            // where a tube could stand: heavier dots for the likelier cells
            let top = e.cells.first().map_or(0.0, |c| c.2).max(1e-6);
            for c in &e.cells {
                if let Some(p) = at(c.0, c.1) {
                    let a = (40.0 + 140.0 * (c.2 / top)).clamp(0.0, 255.0) as u8;
                    painter.circle_filled(p, 2.2, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a));
                }
            }
            let anchor = cb_label_anchor(e.impact, b);
            if let Some(p) = at(anchor.0, anchor.1) {
                let txt = format!("Origin estimate {:.0} to {:.0} m · {}", b.min_range_m, b.max_range_m, b.weapon);
                style::label(painter, p - Vec2::new(0.0, 4.0), Align2::CENTER_BOTTOM, &txt, 11.5, col);
            }
        }
    }

    /// The Impact mark card (#506): the weapon, the heard bearing of the thump and the thump-to-impact gap.
    pub(super) fn impact_origin_card(&self, ui: &mut egui::Ui, e: &mut Mark) {
        let dim = |s: String| RichText::new(s).size(11.5).color(style::TEXT_DIM);
        let cur = e.origin_weapon.unwrap_or(squadprob_core::session::DeployableKind::Mortar);
        ui.horizontal(|ui| {
            ui.label("Fired from");
            for (k, name) in CB_WEAPONS {
                if ui.selectable_label(cur == k, name).clicked() {
                    e.origin_weapon = Some(k);
                    if let Some(g) = &mut e.thump_gap {
                        *g = gap_for_weapon(k, *g);
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            let mut heard = e.thump_bearing.is_some();
            if ui.checkbox(&mut heard, "Heard the thump").on_hover_text("Tick it when you heard which way the tube fired from").changed() {
                e.thump_bearing = heard.then_some(0.0);
            }
            if let Some(d) = &mut e.thump_bearing {
                if ui.add(egui::DragValue::new(d).speed(0.5).range(-360.0..=720.0).max_decimals(0).suffix("°")).changed() {
                    *d = d.rem_euclid(360.0);
                }
            }
        });
        ui.horizontal(|ui| {
            let mut timed = e.thump_gap.is_some();
            if ui.checkbox(&mut timed, "Thump to impact").on_hover_text("Seconds from hearing the shot to the shell landing").changed() {
                e.thump_gap = timed.then_some(default_thump_gap(cur));
            }
            if let Some(g) = &mut e.thump_gap {
                ui.add(egui::DragValue::new(g).speed(0.1).range(0.5..=60.0).max_decimals(1).suffix(" s"));
            }
        });
        match mortar::reverse_origin(&cb_input(e)) {
            Some(b) => {
                ui.label(dim(format!("Estimate: the tube is {:.0} to {:.0} m away, most likely {:.0} m ({})", b.min_range_m, b.max_range_m, b.likely_range_m, b.weapon)));
            }
            None => {
                ui.label(dim("This weapon can't reach here".into()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use squadprob_core::session::DeployableKind;

    #[test]
    fn ring_labels_read_as_the_issue_shows() {
        let r = RangeLimits { min_m: 50.0, max_m: 1230.4 };
        assert_eq!(ring_labels(&r), ("Min 50 m".to_string(), "Max 1230 m".to_string()));
    }

    #[test]
    fn the_calculator_has_both_circles_before_a_target_is_set() {
        let (mut l, ctx) = testlive::live();
        l.mortar_weapon_name = "Mortar".into();
        l.mortar_from = Some((500.0, 500.0));
        l.mortar_to = None;
        let r = l.range_limits_for("Mortar", 0.0);
        // the same circles straight from the weapon data, worked out apart
        let w = mortar::weapon("Mortar");
        assert_eq!(r, mortar::range_limits(&w, w.velocity, 0.0, false));
        assert!(r.reachable() && r.min_m > 0.0, "{r:?}");
        // drawing them, in a frame, doesn't panic and needs no target
        let mut s = Settings::default();
        s.mortar_show_ranges = true;
        ctx.run_ui(Default::default(), |ui| {
            l.draw_mortar_ranges(ui.painter(), &s, |x, y| Some(Pos2::new(x, y)), |pts| vec![pts.iter().map(|p| Pos2::new(p.0, p.1)).collect()]);
        })
        .textures_delta
        .clear();
    }

    #[test]
    fn a_selected_mortar_mark_has_rings_and_a_hmg_none() {
        assert_eq!(mortar::weapon_for_deployable(DeployableKind::Mortar), Some("Mortar"));
        assert_eq!(mortar::weapon_for_deployable(DeployableKind::Hmg), None);
    }

    #[test]
    fn the_cone_is_kept_until_the_shot_changes() {
        let (mut l, _ctx) = testlive::live();
        l.exposure.surface = Some(Arc::new(squadprob_core::viewshed::Surface::new(2000.0, 2000.0, None, 4.0)));
        l.exposure.surface_rev = 1;
        l.mortar_weapon_name = "Mortar".into();
        l.mortar_from = Some((500.0, 1000.0));
        l.mortar_to = Some((900.0, 1000.0));
        l.mortar_dh = 0.0;
        let s = Settings::default();
        l.update_mortar_cone(&s);
        let c = l.mortar_cone().expect("a cone over flat ground").clone();
        // flat open ground: nothing in the way
        assert_eq!(c.status, ClipStatus::Clear);
        assert_eq!(cone_note(&c).0, "Estimate: the whole spread clears the cover on the way");
        // the same shot again is not worked out again
        let key = l.exp.cone.as_ref().unwrap().0.clone();
        l.update_mortar_cone(&s);
        assert_eq!(l.exp.cone.as_ref().unwrap().0, key);
        // a new target is
        l.mortar_to = Some((950.0, 1000.0));
        l.update_mortar_cone(&s);
        assert_ne!(l.exp.cone.as_ref().unwrap().0, key);
        // switched off, there is none
        let off = Settings { mortar_show_cone: false, ..Settings::default() };
        l.update_mortar_cone(&off);
        assert!(l.mortar_cone().is_none());
    }

    #[test]
    fn counter_battery_defaults_bounds_polarity_anchor_and_cache_key() {
        use squadprob_core::data::ProtectionZone;
        for w in [DeployableKind::Mortar, DeployableKind::RocketPod] {
            let mut inp = mortar::ReverseOriginInput::new((1000.0, 1000.0), w);
            inp.gap_s = Some(default_thump_gap(w));
            assert!(mortar::reverse_origin(&inp).is_some(), "default gap failed for {w:?}");
        }
        assert_eq!(gap_for_weapon(DeployableKind::RocketPod, 17.0), 3.0);
        assert_eq!(gap_for_weapon(DeployableKind::Mortar, 3.0), 17.0);

        let mut sectored_inp = mortar::ReverseOriginInput::new((1000.0, 1000.0), DeployableKind::Mortar);
        sectored_inp.bearing_deg = Some(180.0);
        let sectored = mortar::reverse_origin(&sectored_inp).unwrap();
        let anchor = cb_label_anchor((1000.0, 1000.0), &sectored);
        assert!(anchor.1 > 1000.0, "expected south anchor near arc midpoint, got {anchor:?}");

        let (mut l, _ctx) = testlive::live();
        l.data.meta.width = 2000.0;
        l.data.meta.height = 2000.0;
        let layer = Arc::make_mut(&mut l.data.layer);
        layer.border = vec![(100.0, 100.0), (1900.0, 100.0), (1900.0, 1900.0), (100.0, 1900.0)];
        // Friendly protection zone (team 1) gets lock_distance padding against enemy mortars; enemy zone (team 2) does not.
        layer.protection_zones = vec![
            ProtectionZone { team: 1, x: 500.0, y: 1000.0, r: 200.0, shapes: Vec::new(), lock_distance: 200.0 },
            ProtectionZone { team: 2, x: 1500.0, y: 1000.0, r: 200.0, shapes: Vec::new(), lock_distance: 200.0 },
        ];
        l.session.my_team = 1;
        l.view_t = 10.0;
        let m = Mark::new(1, MarkKind::Impact, 1000.0, 1000.0, 10.0);
        l.session.state.marks.push(m);
        l.hunt_key = Some((1, 0, 1));
        let mut s = Settings::default();
        s.show_counter_battery = true;
        l.update_counter_battery(&s);
        let (k1, entries) = l.exp.cb.as_ref().unwrap();
        let cells = &entries[0].cells;
        assert!(!cells.is_empty());
        assert!(cells.iter().all(|&(x, y, _)| cb_in_play(2000.0, 2000.0, &l.data.layer.border, x, y)));
        assert!(cells.iter().all(|&(x, y, _)| (x - 500.0).hypot(y - 1000.0) > 400.0));
        assert!(cells.iter().any(|&(x, y, _)| (x - 1500.0).hypot(y - 1000.0) < 400.0));
        let k1 = k1.clone();

        // Updating hunt_key must invalidate CbKey even if hunts.len() stays 0.
        l.hunt_key = Some((1, 0, 2));
        l.update_counter_battery(&s);
        assert_ne!(l.exp.cb.as_ref().unwrap().0, k1);
    }
}
