//! Hidden-FOB search in Live mode (#157): an enemy HAB with no FOB mark in build range means an
//! undiscovered radio nearby, so the map shades where it could be and rings the best places to
//! look. Our own HABs work the other way round: we know our radio, so one has to be marked first.

use super::*;
use squadprob_core::emplacement::FOB_RADIUS;
use squadprob_core::fobhunt::{self, Search, SPOT_R};

pub(super) const COLOR: Color32 = Color32::from_rgb(200, 120, 255);

/// One of our HABs waiting for a FOB mark in range.
pub(super) struct OwnHab {
    pub x: f32,
    pub y: f32,
    /// The next map click is where our FOB is.
    pub picking: bool,
}

/// What the emplacement model needs to know about the match at time `t` (#147).
pub(super) fn emplacement_inputs<'a>(
    data: &'a MatchData,
    session: &Session,
    flags: &'a std::collections::BTreeMap<String, FlagState>,
    hidden: &'a [Search],
    fob_spots: &'a [(f32, f32, f32)],
    past_spawns: &'a [(f32, f32, f32)],
    t: f32,
) -> squadprob_core::emplacement::Inputs<'a> {
    let (mut enemy_fobs, mut seen, mut ours) = (Vec::new(), Vec::new(), Vec::new());
    for m in session.state.marks.iter().filter(|m| m.active_at(t)) {
        match m.kind {
            MarkKind::Fob => enemy_fobs.push((m.x, m.y)),
            MarkKind::Weapon => seen.push((m.x, m.y)),
            MarkKind::Friendly if m.friendly != Some(FriendlyKind::Player) => ours.push((m.x, m.y)),
            _ => {}
        }
    }
    let g = &data.grid;
    squadprob_core::emplacement::Inputs {
        width: data.meta.width,
        height: data.meta.height,
        layer: &data.layer,
        flags,
        my_team: session.my_team,
        enemy_fobs,
        hidden,
        fob_spots,
        past_spawns,
        seen,
        ours,
        exposure: data.exposure.as_ref().map(|(e, r)| (e.as_slice(), *r)),
        blocked: Some((g.water.as_slice(), g.w, g.h, g.cell)),
    }
}

impl Live {
    /// Search again for the radios of HABs with no FOB mark, at the viewed time.
    pub(super) fn update_hunts(&mut self) {
        let t = self.view_t;
        let key = (self.session.revision, (t / 5.0).floor() as i64, self.intel.data_rev);
        if self.hunt_key == Some(key) {
            return;
        }
        self.hunt_key = Some(key);
        let marks = &self.session.state.marks;
        let hunts = if fobhunt::orphans(marks, t).is_empty() {
            Vec::new()
        } else {
            let flags = self.flags_at(t);
            let past_spawns = self.intel.past_spawns_m(self.data.meta.width, self.data.meta.height);
            let guns = self.intel.fitted_guns(&emplacement_inputs(&self.data, &self.session, &flags, &[], &[], &past_spawns, t));
            let mut past = self.enemy_fob_spots(t);
            past.extend(past_spawns);
            let g = &self.data.grid;
            fobhunt::search(&fobhunt::Inputs {
                width: self.data.meta.width,
                height: self.data.meta.height,
                layer: &self.data.layer,
                my_team: self.session.my_team,
                t,
                marks,
                fob_spacing: self.data.meta.fob_exclusion,
                past: &past,
                guns: &guns,
                blocked: Some((g.water.as_slice(), g.w, g.h, g.cell)),
            })
        };
        if hunts != self.hunts {
            self.hunts = hunts;
            self.intel.refit_emplacements();
        }
    }

    /// Why there is no search area to show, for the note under its checkbox (#236).
    pub(super) fn no_hunts_reason(&self) -> Option<&'static str> {
        if !self.hunts.is_empty() {
            return None;
        }
        let hab = |m: &Mark| m.kind == MarkKind::Hab && m.active_at(self.view_t);
        Some(if self.session.state.marks.iter().any(hab) {
            "Nothing to search for: every enemy HAB has its FOB marked"
        } else {
            "Appears once you mark an enemy HAB whose FOB is unknown"
        })
    }

    /// The search covering a HAB, if its radio is still hidden.
    pub(super) fn hunt_of(&self, id: MarkId) -> Option<&Search> {
        self.hunts.iter().find(|s| s.habs.iter().any(|h| h.0 == id))
    }

    /// Shade the search areas and ring the best spots. `at` puts a ground point on screen and
    /// `ring` turns a ground circle into screen lines, so 2D and 3D draw alike.
    pub(super) fn draw_hunts(&self, painter: &egui::Painter, at: impl Fn(f32, f32) -> Option<Pos2>, ring: impl Fn((f32, f32), f32) -> Vec<Vec<Pos2>>) {
        for s in self.hunts.iter().filter(|_| self.show_hunts) {
            // one vertex per cell centre, shaded by its chance against the best cell
            let mut mesh = egui::Mesh::default();
            let mut idx = vec![u32::MAX; s.p.len()];
            for j in 0..s.h {
                for i in 0..s.w {
                    let v = s.p[j * s.w + i];
                    if v <= 0.0 {
                        continue;
                    }
                    let (x, y) = s.at(i, j);
                    if let Some(p) = at(x, y) {
                        idx[j * s.w + i] = mesh.vertices.len() as u32;
                        let a = 30.0 + 160.0 * (v / s.peak.max(1e-9)).powf(1.3);
                        mesh.colored_vertex(p, Color32::from_rgba_unmultiplied(COLOR.r(), COLOR.g(), COLOR.b(), a as u8));
                    }
                }
            }
            for j in 1..s.h {
                for i in 1..s.w {
                    let q = [idx[(j - 1) * s.w + i - 1], idx[(j - 1) * s.w + i], idx[j * s.w + i - 1], idx[j * s.w + i]];
                    if q.iter().all(|k| *k != u32::MAX) {
                        mesh.add_triangle(q[0], q[1], q[2]);
                        mesh.add_triangle(q[1], q[2], q[3]);
                    }
                }
            }
            painter.add(Shape::mesh(mesh));
            // zoomed out, the circles say enough: words would pile up
            let close = s.habs.iter().any(|h| match (at(h.1, h.2), at(h.1 + FOB_RADIUS, h.2)) {
                (Some(a), Some(b)) => a.distance(b) > 45.0,
                _ => false,
            });
            for h in &s.habs {
                for run in ring((h.1, h.2), FOB_RADIUS) {
                    painter.extend(Shape::dashed_line(&run, Stroke::new(1.5, COLOR), 7.0, 5.0));
                }
                if let Some(p) = at(h.1, h.2).filter(|_| close) {
                    style::label(painter, p + Vec2::new(0.0, 16.0), Align2::CENTER_TOP, "FOB not found", 11.0, COLOR);
                }
            }
            for (n, sp) in s.spots.iter().enumerate() {
                for run in ring((sp.x, sp.y), SPOT_R) {
                    painter.add(Shape::line(run.clone(), Stroke::new(3.5, Color32::BLACK)));
                    painter.add(Shape::line(run, Stroke::new(2.0, Color32::WHITE)));
                }
                if let Some(p) = at(sp.x, sp.y).filter(|_| close) {
                    style::label(painter, p, Align2::CENTER_CENTER, &format!("{} · {:.0}%", n + 1, sp.share * 100.0), 12.0, Color32::WHITE);
                }
            }
        }
        // our HAB waiting for its FOB: where the FOB can go
        if let Some(o) = &self.own_hab {
            for run in ring((o.x, o.y), FOB_RADIUS) {
                painter.add(Shape::line(run, Stroke::new(2.0, style::FRIEND)));
            }
            if let Some(p) = at(o.x, o.y) {
                style::draw_mark(painter, p, MarkKind::Friendly, Some(FriendlyKind::Hab), style::msize(11.0, self.marker_size), 0.5, false);
            }
        }
    }

    /// The mark editor's lines for a HAB: its radio, or where to look for it.
    pub(super) fn hunt_ui(&self, ui: &mut egui::Ui, hab: &Mark) {
        if let Some(s) = self.hunt_of(hab.id) {
            ui.label(RichText::new("FOB not found: its radio is within 150 m").strong().color(COLOR));
            if s.habs.len() > 1 {
                ui.label(RichText::new(format!("Searched together with {} nearby HAB(s): one radio may serve them all", s.habs.len() - 1)).size(11.0).color(style::TEXT_DIM));
            }
            if s.spots.is_empty() {
                ui.label(RichText::new("Nothing points to one spot yet: sweep the shaded area").size(11.0).color(style::TEXT_DIM));
            }
            for (n, sp) in s.spots.iter().enumerate() {
                let d = (sp.x - hab.x).hypot(sp.y - hab.y);
                ui.label(RichText::new(format!("{}. {}  {:.0}%, {d:.0} m from the HAB", n + 1, style::grid_ref(sp.x, sp.y), sp.share * 100.0)).size(11.0));
            }
            ui.label(RichText::new("Mark the FOB when you find it to end the search").size(11.0).color(style::TEXT_DIM));
        } else if let Some(f) = fobhunt::radio_of(hab, &self.session.state.marks) {
            ui.label(RichText::new(format!("FOB at {}", style::grid_ref(f.x, f.y))).size(11.0).color(style::TEXT_DIM));
        }
    }

    /// Whether our HAB can go at (x, y) now.
    pub(super) fn own_hab_ok(&self, x: f32, y: f32) -> bool {
        fobhunt::our_fob_in_range(&self.session.state.marks, x, y, self.stamp_t())
    }

    /// The offer to mark our FOB when a HAB of ours has none in range.
    pub(super) fn own_hab_ui(&mut self, ctx: &egui::Context) {
        let Some(o) = &mut self.own_hab else { return };
        let mut close = false;
        egui::Window::new("No FOB of ours in range")
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(self.map_rect.center_top() + Vec2::new(0.0, 112.0))
            .show(ctx, |ui| {
                if o.picking {
                    ui.label("Click our FOB inside the blue ring. The HAB is placed with it.");
                } else {
                    ui.label("A HAB needs a FOB radio within 150 m. Mark our FOB first?");
                }
                ui.horizontal(|ui| {
                    if !o.picking && ui.button("Mark our FOB").clicked() {
                        o.picking = true;
                    }
                    close = ui.button("Cancel").clicked();
                });
            });
        if o.picking {
            self.tool = Tool::Select;
            self.radial = None;
        }
        if close {
            self.own_hab = None;
        }
    }

    /// A map click while our FOB is being picked. Returns whether the click was used.
    pub(super) fn own_fob_click(&mut self, w: (f32, f32)) -> bool {
        let Some(o) = self.own_hab.as_ref().filter(|o| o.picking) else { return false };
        let (x, y) = (o.x, o.y);
        let d = (w.0 - x).hypot(w.1 - y);
        if d > FOB_RADIUS {
            self.notice = Some(format!("That's {d:.0} m from the HAB. The FOB has to be within 150 m."));
            return true;
        }
        self.own_hab = None;
        for (kind, at) in [(FriendlyKind::Fob, w), (FriendlyKind::Hab, (x, y))] {
            self.place_spec(MarkKind::Friendly, at.0, at.1, None, None, None, None, Some(kind), None);
        }
        true
    }
}
