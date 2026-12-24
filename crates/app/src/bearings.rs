//! Bearing marks on the map (#365): a caller's spot and the direction they called. Click the caller, then
//! type the degrees or click towards the enemy, or drag there in one go. The heatmap shows the ground it
//! points at (`squadprob_core::bearing`); here are the line, the entry box and the card.

use super::*;
use squadprob_core::bearing::{calls, in_sight, Call, RANGE_M};
use std::collections::HashSet;

/// Lines of calls older than this are only drawn for the selected mark (s).
const LINE_S: f32 = 300.0;

/// A bearing being entered: the caller is placed, the direction still to come.
struct Draft {
    from: (f32, f32),
    text: String,
    /// Where the caller was drawn last frame, for the entry box.
    at: Option<Pos2>,
}

#[derive(Default)]
pub(super) struct Bearings {
    draft: Option<Draft>,
    calls: Vec<Call>,
    /// Marks whose caller sees none of the ground they point at.
    blind: HashSet<MarkId>,
    /// The session revision and sight surface the two above are from.
    key: Option<(u64, u64)>,
}

/// Compass degrees as typed: 0 to 360, with or without the sign.
fn parse_degrees(s: &str) -> Option<f32> {
    let v: f32 = s.trim().trim_end_matches('°').trim().parse().ok()?;
    (0.0..=360.0).contains(&v).then_some(v % 360.0)
}

/// Compass degrees from one map point to another. None when they are all but the same.
fn degrees_to(a: (f32, f32), b: (f32, f32)) -> Option<f32> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    (dx.hypot(dy) > 1.0).then(|| radial::bearing_of_heading(dy.atan2(dx)))
}

fn along(from: (f32, f32), deg: f32, d: f32) -> (f32, f32) {
    let h = radial::heading_of_bearing(deg);
    (from.0 + h.cos() * d, from.1 + h.sin() * d)
}

/// How far along its line a bearing's icon sits on the 2D map (screen points) and in 3D (m): the caller is
/// mostly one of our units, and right on top of it the mark could be neither seen nor clicked.
const ICON_PX: f32 = 34.0;
const ICON_M: f32 = 25.0;

pub(super) fn icon_offset(m: &Mark) -> Vec2 {
    m.bearing.map_or(Vec2::ZERO, |b| Vec2::angled(radial::heading_of_bearing(b.deg)) * ICON_PX)
}

pub(super) fn icon_spot(m: &Mark) -> (f32, f32) {
    m.bearing.map_or((m.x, m.y), |b| along((m.x, m.y), b.deg, ICON_M))
}

impl Live {
    /// Work out again which calls go together, when a mark or the 3D scene changed.
    pub(super) fn update_bearings(&mut self) {
        let key = (self.session.revision, self.sight_rev);
        if self.bearings.key == Some(key) {
            return;
        }
        self.bearings.key = Some(key);
        let marks = &self.session.state.marks;
        self.bearings.calls = calls(marks, self.sight.as_deref());
        self.bearings.blind = match &self.sight {
            Some(s) => marks.iter().filter(|m| m.bearing.is_some() && !in_sight(m, s)).map(|m| m.id).collect(),
            None => HashSet::new(),
        };
    }

    /// Where the caller stands for a click at `w`: on our unit when one was clicked.
    pub(super) fn caller_at(&self, w: (f32, f32), hit: Option<MarkId>) -> (f32, f32) {
        let unit = hit.and_then(|id| self.session.mark(id)).filter(|m| m.kind == MarkKind::Friendly && m.friendly.unwrap_or_default().observes());
        unit.map_or(w, |m| (m.x, m.y))
    }

    /// The caller is at `from`: ask for the direction.
    pub(super) fn start_bearing(&mut self, from: (f32, f32)) {
        self.radial = None;
        self.picker = None;
        self.bearings.draft = Some(Draft { from, text: String::new(), at: None });
    }

    /// Drop the bearing being entered. Returns whether there was one.
    pub(super) fn cancel_bearing(&mut self) -> bool {
        self.bearings.draft.take().is_some()
    }

    /// Whether the next map click is a caller or a direction.
    pub(super) fn bearing_armed(&self) -> bool {
        self.bearings.draft.is_some() || self.tool == Tool::Place(MarkKind::Bearing)
    }

    /// A map click: the direction of the bearing being entered, else a new caller while the tool is armed.
    /// Returns whether the click was used.
    pub(super) fn bearing_click(&mut self, w: (f32, f32), hit: Option<MarkId>) -> bool {
        if let Some(from) = self.bearings.draft.as_ref().map(|d| d.from) {
            if let Some(deg) = degrees_to(from, w) {
                self.place_bearing(from, deg);
            }
            return true;
        }
        let armed = self.tool == Tool::Place(MarkKind::Bearing);
        if armed {
            self.start_bearing(self.caller_at(w, hit));
        }
        armed
    }

    /// A drag from the caller towards the enemy: a new bearing, or the selected one turned.
    pub(super) fn bearing_drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        let Some(deg) = degrees_to(from, to) else { return };
        if self.tool != Tool::Select {
            self.place_bearing(from, deg);
        } else if let Some(id) = self.selected {
            self.edit(|st, _| {
                if let Some(b) = st.marks.iter_mut().find(|m| m.id == id).and_then(|m| m.bearing.as_mut()) {
                    b.deg = deg;
                }
            });
        }
    }

    pub(super) fn place_bearing(&mut self, from: (f32, f32), deg: f32) {
        self.bearings.draft = None;
        let t = self.stamp_t();
        let mut id = 0;
        self.edit(|st, next| {
            id = *next;
            *next += 1;
            st.marks.push(Mark { bearing: Some(Bearing::new(deg)), ..Mark::new(id, MarkKind::Bearing, from.0, from.1, t) });
        });
        self.selected = Some(id);
        self.update_bearings();
        if self.call(id).is_some_and(|c| !c.with.is_empty()) {
            self.notice = Some("Combined with the call before it: one enemy where the lines cross. Split them on the card.".into());
        }
    }

    fn call(&self, id: MarkId) -> Option<&Call> {
        self.bearings.calls.iter().find(|c| c.id == id)
    }

    /// The other calls about the same enemy as this one, over the whole match.
    pub(super) fn called_with(&self, id: MarkId) -> Vec<MarkId> {
        let Some(mut c) = self.call(id) else { return Vec::new() };
        while let Some(next) = c.joined.and_then(|j| self.call(j.0)) {
            c = next;
        }
        c.with.iter().copied().chain([c.id]).filter(|o| *o != id).collect()
    }

    /// The crossing this call's line runs to at time `t`, if it has one by then.
    fn cross_at(&self, id: MarkId, t: f32) -> Option<(f32, f32)> {
        let mut c = self.call(id)?;
        while let Some(next) = c.joined.filter(|j| j.1 <= t).and_then(|j| self.call(j.0)) {
            c = next;
        }
        c.cross
    }

    /// The called lines, where they cross, and the bearing being entered. `at` puts a map point on screen and
    /// `line` draws a line over the ground, so 2D and 3D share this.
    pub(super) fn draw_bearings(&mut self, painter: &egui::Painter, show: bool, at: impl Fn(f32, f32) -> Option<Pos2>, line: impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>) {
        let stroke = |pts: &[(f32, f32)], w: f32, c: Color32| {
            for run in line(pts) {
                painter.add(Shape::line(run.clone(), Stroke::new(w + 2.0, Color32::from_black_alpha((c.a() as f32 * 0.6) as u8))));
                painter.add(Shape::line(run, Stroke::new(w, c)));
            }
        };
        let t = self.view_t;
        let mut crossed: Vec<(f32, f32)> = Vec::new();
        for m in self.session.state.marks.iter().filter(|m| show && m.t <= t + 0.5 && drawn_after_end(m, t)) {
            let Some(b) = m.bearing else { continue };
            let sel = self.selected == Some(m.id);
            let ended = m.end.is_some_and(|e| e <= t);
            if !sel && (ended || t - m.t > LINE_S) {
                continue;
            }
            let fade = if sel { 1.0 } else { (-(t - m.t) / 240.0).exp().max(0.35) };
            let col = style::ENEMY.gamma_multiply(fade);
            let from = (m.x, m.y);
            let cross = self.cross_at(m.id, t);
            let far = cross.map(|c| (c.0 - m.x).hypot(c.1 - m.y)).or(b.dist).unwrap_or(RANGE_M);
            stroke(&[from, along(from, b.deg, far)], 2.0, col);
            if let Some(p) = at(m.x, m.y) {
                painter.circle(p, 3.5, col, Stroke::new(1.5, Color32::from_black_alpha(180)));
            }
            // how far off the reading may be
            for side in [-b.err, b.err] {
                for run in line(&[from, along(from, b.deg + side, far)]) {
                    painter.add(Shape::line(run, Stroke::new(1.0, col.gamma_multiply(0.6))));
                }
            }
            if let Some(c) = cross.filter(|c| !crossed.contains(c)) {
                crossed.push(c);
                if let Some(p) = at(c.0, c.1) {
                    painter.circle_stroke(p, 9.0, Stroke::new(4.0, Color32::from_black_alpha(150)));
                    painter.circle_stroke(p, 9.0, Stroke::new(2.0, col));
                }
            }
        }
        // the one being entered: along the typed degrees, else to the cursor
        let hover = self.hover_world;
        let drag = match self.drag {
            Drag::Place { kind: MarkKind::Bearing, from, to } => Some((from, to)),
            _ => None,
        };
        let entry = match (&mut self.bearings.draft, drag) {
            (_, Some((from, to))) => Some((from, degrees_to(from, to))),
            (Some(d), None) => {
                d.at = at(d.from.0, d.from.1);
                Some((d.from, parse_degrees(&d.text).or_else(|| hover.filter(|_| d.text.is_empty()).and_then(|h| degrees_to(d.from, h)))))
            }
            _ => None,
        };
        let Some((from, deg)) = entry else { return };
        if let Some(deg) = deg {
            stroke(&[from, along(from, deg, RANGE_M)], 2.5, style::ACCENT);
        }
        if let Some(p) = at(from.0, from.1) {
            style::draw_mark(painter, p, MarkKind::Bearing, None, style::msize(10.0, self.marker_size), 1.0, true);
            if let Some(deg) = deg.filter(|_| drag.is_some()) {
                let text = format!("{} {deg:03.0}°", radial::compass_name(deg));
                style::label(painter, p + Vec2::new(0.0, -24.0), Align2::CENTER_BOTTOM, &text, 14.0, style::TEXT);
            }
        }
    }

    /// The box beside the caller that takes the degrees.
    pub(super) fn bearing_box(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.bearings.draft else { return };
        let area = self.map_rect;
        let at = d.at.unwrap_or(area.center()) + Vec2::new(18.0, 14.0);
        let at = Pos2::new(at.x.clamp(area.left(), (area.right() - 230.0).max(area.left())), at.y.clamp(area.top(), (area.bottom() - 90.0).max(area.top())));
        let (mut place, mut cancel) = (None, ctx.input(|i| i.key_pressed(Key::Escape)));
        egui::Area::new(egui::Id::unique("bearing-entry")).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(200.0);
                ui.horizontal(|ui| {
                    ui.label("Bearing");
                    let r = crate::widgets::field(ui, &mut d.text, false, |t| t.hint_text("245").desired_width(48.0));
                    ui.label("°");
                    let deg = parse_degrees(&d.text);
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if (ui.add_enabled(deg.is_some(), egui::Button::new("Place")).clicked() || enter) && deg.is_some() {
                        place = deg.map(|deg| (d.from, deg));
                    }
                    // typing works straight away, also after a turn of the 3D camera took the focus
                    if ui.memory(|m| m.focused().is_none()) {
                        r.request_focus();
                    }
                });
                let wrong = !d.text.trim().is_empty() && parse_degrees(&d.text).is_none();
                let hint = if wrong { "Compass degrees go from 0 to 360." } else { "Type it and press Enter, or click towards the enemy." };
                ui.label(RichText::new(hint).size(11.0).color(style::TEXT_DIM));
                cancel |= ui.small_button("Cancel").clicked();
            });
        });
        if let Some((from, deg)) = place {
            self.place_bearing(from, deg);
        } else if cancel {
            self.bearings.draft = None;
        }
    }

    /// The bearing's part of the mark card.
    pub(super) fn bearing_card(&self, ui: &mut egui::Ui, e: &mut Mark) {
        let Some(b) = &mut e.bearing else { return };
        ui.horizontal(|ui| {
            ui.label("Bearing");
            if ui.add(egui::DragValue::new(&mut b.deg).speed(0.5).range(-360.0..=720.0).max_decimals(0).suffix("°")).changed() {
                b.deg = b.deg.rem_euclid(360.0);
            }
            ui.label("give or take");
            ui.add(egui::DragValue::new(&mut b.err).speed(0.1).range(1.0..=30.0).max_decimals(0).suffix("°"))
                .on_hover_text("How far off the reading may be. 4° is a guess.");
        });
        ui.horizontal(|ui| {
            let mut known = b.dist.is_some();
            if ui.checkbox(&mut known, "Distance").on_hover_text("Tick it when the caller gave one").changed() {
                b.dist = known.then_some(200.0);
            }
            if let Some(d) = &mut b.dist {
                ui.add(egui::DragValue::new(d).speed(2.0).range(20.0..=2000.0).max_decimals(0).suffix(" m"));
            }
        });
        let dim = |s: String| RichText::new(s).size(11.5).color(style::TEXT_DIM);
        let with = self.called_with(e.id);
        if !with.is_empty() {
            let mut times: Vec<f32> = with.iter().filter_map(|id| self.session.mark(*id)).map(|m| m.t).collect();
            times.sort_by(f32::total_cmp);
            let times: Vec<String> = times.into_iter().map(fmt_clock).collect();
            ui.horizontal(|ui| {
                ui.label(dim(format!("Same enemy as the call at {}", times.join(" and "))));
                if ui.small_button("Split").on_hover_text("They mean different enemies").clicked() {
                    e.solo = true;
                }
            });
        } else if e.solo {
            ui.horizontal(|ui| {
                ui.label(dim("Kept apart from other calls".into()));
                if ui.small_button("Combine again").on_hover_text("Goes with another call when their lines cross").clicked() {
                    e.solo = false;
                }
            });
        }
        if self.bearings.blind.contains(&e.id) {
            ui.label(RichText::new("The caller can't see any ground on this line, so nothing is shaded. Check where they stand.").size(11.5).color(style::ACTIVE));
        } else if self.sight.is_none() {
            ui.label(dim("Hills, buildings and trees count once the 3D scene has loaded.".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testlive;
    use super::*;

    #[test]
    fn degrees_are_read_as_typed() {
        assert_eq!(parse_degrees("245"), Some(245.0));
        assert_eq!(parse_degrees(" 7° "), Some(7.0));
        assert_eq!(parse_degrees("360"), Some(0.0));
        for s in ["", "abc", "361", "-5", "NaN"] {
            assert_eq!(parse_degrees(s), None, "{s}");
        }
    }

    fn bearing(l: &Live) -> Bearing {
        l.session.state.marks.last().unwrap().bearing.unwrap()
    }

    #[test]
    fn a_call_is_two_clicks_or_a_drag() {
        let (mut l, _) = testlive::live();
        assert!(!l.bearing_click((500.0, 500.0), None), "the tool isn't armed");
        l.arm(MarkKind::Bearing);
        assert!(l.bearing_click((500.0, 500.0), None));
        assert!(l.session.state.marks.is_empty(), "the direction is still to come");
        assert!(l.bearing_click((500.0, 800.0), None));
        assert!((bearing(&l).deg - 180.0).abs() < 0.1, "south");
        l.bearing_drag((900.0, 500.0), (600.0, 500.0));
        assert!((bearing(&l).deg - 270.0).abs() < 0.1, "west");
        // turned afterwards with Ctrl+drag
        l.tool = Tool::Select;
        l.bearing_drag((900.0, 500.0), (900.0, 200.0));
        assert!(bearing(&l).deg.abs() < 0.1, "north");
        assert_eq!(l.session.state.marks.len(), 2);
    }

    #[test]
    fn a_bearing_from_our_unit_can_be_clicked_apart_from_it() {
        let (mut l, _) = testlive::live();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(800.0));
        l.friendly_kind = FriendlyKind::Squad;
        let squad = l.place(MarkKind::Friendly, 500.0, 500.0, None, None);
        l.place_bearing((500.0, 500.0), 90.0);
        let call = l.selected.unwrap();
        l.view_t = l.now() + 1.0;
        let p = l.to_screen(rect, 500.0, 500.0);
        assert_eq!(l.mark_hit(rect, p), Some(squad));
        assert_eq!(l.mark_hit(rect, p + Vec2::new(ICON_PX, 0.0)), Some(call));
    }

    #[test]
    fn a_click_on_our_unit_makes_it_the_caller() {
        let (mut l, _) = testlive::live();
        l.friendly_kind = FriendlyKind::Squad;
        let squad = l.place(MarkKind::Friendly, 510.0, 495.0, None, None);
        l.friendly_kind = FriendlyKind::Fob;
        let fob = l.place(MarkKind::Friendly, 700.0, 700.0, None, None);
        assert_eq!(l.caller_at((500.0, 500.0), Some(squad)), (510.0, 495.0));
        assert_eq!(l.caller_at((702.0, 700.0), Some(fob)), (702.0, 700.0), "a FOB calls nothing");
        assert_eq!(l.caller_at((500.0, 500.0), None), (500.0, 500.0));
    }

    #[test]
    fn crossing_calls_are_shown_as_one_until_split() {
        let (mut l, _) = testlive::live();
        l.place_bearing((600.0, 600.0), 90.0);
        let a = l.selected.unwrap();
        l.place_bearing((900.0, 900.0), 0.0);
        let b = l.selected.unwrap();
        assert!(l.notice.is_some());
        assert_eq!((l.called_with(a), l.called_with(b)), (vec![b], vec![a]));
        l.apply_mop(a, MOp::Solo);
        l.update_bearings();
        assert!(l.called_with(a).is_empty() && l.called_with(b).is_empty());
        l.undo();
        l.update_bearings();
        assert_eq!(l.called_with(a), vec![b]);
    }

    #[test]
    fn only_units_with_eyes_offer_a_contact_from_here() {
        let (mut l, _) = testlive::live();
        let offers = |l: &Live, id| l.mark_menu(id).unwrap().items.iter().any(|n| n.label == "Contact");
        l.friendly_kind = FriendlyKind::Squad;
        let squad = l.place(MarkKind::Friendly, 500.0, 500.0, None, None);
        l.friendly_kind = FriendlyKind::Fob;
        let fob = l.place(MarkKind::Friendly, 700.0, 700.0, None, None);
        assert!(offers(&l, squad) && !offers(&l, fob));
        assert!(l.empty_menu((500.0, 500.0)).items.len() <= 9, "every item has a number key");
    }
}
