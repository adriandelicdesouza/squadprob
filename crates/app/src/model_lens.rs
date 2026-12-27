//! The Technical Explain inspector and the Model Lens (#442).
//!
//! The inspector shows why the model says what it does at one place: for a map cell the expected enemies
//! (`field::explain_cell`), for the same spot the chance of a hidden enemy radio (`Model::explain_fob_candidate`)
//! and, inside a search area, the search's own chance (`fobhunt::explain_search_spot`). Each is prior against
//! posterior with every contributing factor: rule, learned weight, raw score and where it comes from.
//!
//! The lens draws the causes on the map, in 2D and 3D alike through the `at` projection the other overlays use:
//! exclusion rings (the map's FOB spacing round FOBs, 150 m round mains), sight cones and ranges of the marks that
//! are evidence, travel-time waves from the mains and the flags in play, and vectors from each factor's source to
//! the place under inspection. Everything is painted, nothing is clickable, and nothing is drawn while it is off.
//!
//! Speed: the attribution re-evaluates the model once per factor, so it runs on a background thread, only when
//! the inspected place, the match, the model or the 5 s time bucket changes. The waves likewise run once per
//! set of sources. Nothing here asks for a repaint while idle: a finished job does it.

use super::exp_ui::Bg;
use super::*;
use crate::threat_overlay::{outline_runs, ring_runs, text_badge};
use squadprob_core::contour::{self, Seg};
use squadprob_core::fob_advisor::MAIN_CLEARANCE_M;
use squadprob_core::fobhunt;
use squadprob_core::fobmodel::{self, Model};
use squadprob_core::grid::Mobility;
use squadprob_core::rules::{Attribution, Factor, Source};
use std::hash::{Hash, Hasher};

/// Travel times (s) the waves are drawn at.
const WAVE_SECS: [u32; 4] = [60, 120, 180, 240];
/// Most sources the waves run from, so a busy layer stays cheap.
const MAX_WAVE_SOURCES: usize = 8;
/// Most evidence marks drawn with a cone or range.
const MAX_CONES: usize = 40;
/// Half the opening of a cone along a mark's heading (rad): a guess, drawn as an estimate.
const CONE_HALF: f32 = 0.35;
/// Most factors listed before "show all".
const SHOWN: usize = 6;
/// The inspected spot snaps to this grid (m), the FOB model's cell.
const SNAP: f32 = 15.0;

const RAISES: Color32 = Color32::from_rgb(255, 176, 40);
const LOWERS: Color32 = Color32::from_rgb(190, 140, 255);

/// Where the inspector looks.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Target {
    pub x: f32,
    pub y: f32,
    pub title: String,
}

/// What the three attribution queries said about one place.
pub(super) struct Explained {
    pub x: f32,
    pub y: f32,
    /// Enemies expected in the cell.
    pub cell: Option<Attribution>,
    /// A hidden enemy radio here.
    pub fob: Option<Attribution>,
    /// A radio here, by the search round an orphan HAB.
    pub spot: Option<Attribution>,
}

impl Explained {
    fn all(&self) -> [(&'static str, Option<&Attribution>); 3] {
        [("Enemies in this cell", self.cell.as_ref()), ("Enemy FOB here", self.fob.as_ref()), ("Search area spot", self.spot.as_ref())]
    }
}

/// Whose source a travel-time wave starts at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Side {
    Ours,
    Enemy,
    Flag,
}

pub(super) struct WaveLine {
    pub side: Side,
    pub secs: u32,
    pub segs: Vec<Seg>,
}

#[derive(Default)]
pub(super) struct Waves {
    pub lines: Vec<WaveLine>,
}

/// (input revision, match revision, 5 s bucket, x bits, y bits, model revision, search areas)
type ExplainKey = (u64, u64, i64, u32, u32, u64, usize);

#[derive(Default)]
pub(super) struct LensState {
    /// The inspector window is open.
    pub open: bool,
    /// The inspected place follows the cursor when not pinned.
    pub follow: bool,
    /// The inspected place is pinned to a specific spot (click to pin, Esc to unpin, #469).
    pub pinned: bool,
    /// Whether `follow` was active before pinning, so Esc resumes it.
    resume_follow: bool,
    pub target: Option<Target>,
    explain: Bg<ExplainKey, Explained>,
    pub result: Option<Explained>,
    waves: Bg<u64, Waves>,
    pub wave_lines: Option<Waves>,
    /// The row the pointer is on, (attribution, factor), drawn bolder on the map.
    hot: Option<(usize, usize)>,
    show_all: bool,
}

fn snap(v: f32) -> f32 {
    ((v / SNAP).floor() + 0.5) * SNAP
}

fn num(v: f32) -> String {
    if v == 0.0 {
        "0".into()
    } else if v.abs() < 0.001 {
        format!("{v:.2e}")
    } else {
        format!("{v:.4}")
    }
}

fn score_text(v: f32) -> String {
    if v == f32::NEG_INFINITY {
        "rules out".into()
    } else if v.is_finite() {
        format!("{v:+.4}")
    } else {
        "n/a".into()
    }
}

/// Where a factor comes from, in words and a grid reference.
fn source_text(s: &Source) -> String {
    match s {
        Source::None => "the model as a whole".into(),
        Source::Mark { id, kind, x, y } => format!("{kind} mark #{id} at {}", style::grid_ref_sub(*x, *y)),
        Source::Flag { name, x, y } => format!("flag {name} at {}", style::grid_ref_sub(*x, *y)),
        Source::Exclusion { x, y, r } => format!("{r:.0} m circle at {}", style::grid_ref_sub(*x, *y)),
        Source::RoadOrigin { x, y, arrive } => match arrive {
            Some(a) => format!("their main at {}, arrive {a:.0} s", style::grid_ref_sub(*x, *y)),
            None => format!("their main at {}", style::grid_ref_sub(*x, *y)),
        },
    }
}

/// Where a factor sits on the map, if it has a place.
pub(super) fn source_pos(s: &Source) -> Option<(f32, f32)> {
    match s {
        Source::None => None,
        Source::Mark { x, y, .. } | Source::Flag { x, y, .. } | Source::Exclusion { x, y, .. } | Source::RoadOrigin { x, y, .. } => Some((*x, *y)),
    }
}

fn dashed(painter: &egui::Painter, runs: &[Vec<Pos2>], col: Color32, width: f32) {
    for run in runs {
        painter.extend(Shape::dashed_line(run, Stroke::new(width + 2.0, Color32::from_black_alpha(120)), 7.0, 5.0));
        painter.extend(Shape::dashed_line(run, Stroke::new(width, col), 7.0, 5.0));
    }
}

fn fade(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

impl Live {
    /// Open and pin the inspector on a place (#442, #469).
    pub(super) fn inspect_at(&mut self, x: f32, y: f32, title: Option<String>) {
        let (x, y) = (snap(x.clamp(0.0, self.data.meta.width)), snap(y.clamp(0.0, self.data.meta.height)));
        let title = title.unwrap_or_else(|| format!("Cell {}", style::grid_ref_sub(x, y)));
        if !self.lens.pinned {
            self.lens.resume_follow = self.lens.follow;
        }
        let moved = self.lens.target.as_ref().is_none_or(|t| (t.x, t.y) != (x, y));
        self.lens.target = Some(Target { x, y, title });
        self.lens.open = true;
        self.lens.pinned = true;
        self.lens.follow = false;
        if moved {
            self.lens.result = None;
        }
        self.lens.hot = None;
    }

    /// Remove the active pin (#469), resuming cursor follow if it was active before pinning.
    pub(super) fn unpin_lens(&mut self) -> bool {
        if !self.lens.pinned {
            return false;
        }
        self.lens.pinned = false;
        self.lens.follow = std::mem::take(&mut self.lens.resume_follow);
        self.lens.target = None;
        self.lens.result = None;
        self.lens.hot = None;
        true
    }

    /// Enter the Model Lens with live cursor preview ready to pin on click (#469).
    pub(super) fn enter_model_lens(&mut self) {
        self.lens.open = true;
        self.lens.pinned = false;
        self.lens.resume_follow = false;
        self.lens.follow = true;
    }

    /// Close the Explain inspector and drop any active pin.
    pub(super) fn close_lens(&mut self) {
        self.lens.open = false;
        self.lens.pinned = false;
        self.lens.resume_follow = false;
        self.lens.target = None;
        self.lens.result = None;
        self.lens.hot = None;
    }

    /// Handle a plain left-click on the map while the Model viewer / Explain inspector is open:
    /// pin the viewer to the clicked spot (#469). `Alt+click` still passes through to the map menu.
    pub(super) fn model_viewer_click(&mut self, w: (f32, f32), alt: bool) -> bool {
        if !self.lens.open || alt {
            return false;
        }
        self.inspect_at(w.0, w.1, None);
        true
    }

    /// Where the lens waves start: both mains and the flags in play.
    fn wave_sources(&self) -> Vec<(f32, f32, Side)> {
        let l = &self.data.layer;
        let mut out: Vec<(f32, f32, Side)> = l
            .slots
            .iter()
            .filter_map(|s| s.team.map(|t| (s.x, s.y, if t == self.session.my_team { Side::Ours } else { Side::Enemy })))
            .collect();
        let flags = self.flags_at(self.view_t);
        for z in self.zones(&flags).into_iter().filter(|z| z.open && z.state == FlagState::Active) {
            if let Some(p) = l.slots.get(z.slot).and_then(|s| s.points.get(z.point)) {
                out.push((p.x, p.y, Side::Flag));
            }
        }
        out.truncate(MAX_WAVE_SOURCES);
        out
    }

    /// Land finished work and start what is due: the attribution for the inspected place, the waves for the
    /// lens. Called once a frame; it starts nothing when its inputs have not moved.
    pub(super) fn update_lens(&mut self, ctx: &egui::Context, settings: &Settings) {
        if let Some(e) = self.lens.explain.landed() {
            self.lens.result = Some(e);
        }
        if let Some(w) = self.lens.waves.landed() {
            self.lens.wave_lines = Some(w);
        }
        if settings.show_model_lens {
            let src = self.wave_sources();
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for (x, y, s) in &src {
                (x.to_bits(), y.to_bits(), *s as u8).hash(&mut h);
            }
            let key = h.finish();
            if self.lens.waves.due(key) {
                let (grid, speed) = (self.data.grid.clone(), self.cfg.drive_speed.max(1.0));
                self.lens.waves.start(key, "lens-waves", ctx, move || {
                    let stride = (20.0 / grid.cell).ceil().max(1.0) as usize;
                    let mut lines = Vec::new();
                    for (x, y, side) in src {
                        let d = grid.geodesic(x, y, Mobility::Vehicle);
                        for secs in WAVE_SECS {
                            let segs = contour::level_segments(&d, grid.w, grid.h, grid.cell, stride, secs as f32 * speed);
                            if !segs.is_empty() {
                                lines.push(WaveLine { side, secs, segs });
                            }
                        }
                    }
                    Ok(Waves { lines })
                });
            }
        }
        if !self.lens.open {
            if self.lens.pinned || self.lens.target.is_some() {
                self.close_lens();
            }
            return;
        }
        if self.lens.follow && !self.lens.pinned {
            if let Some((x, y)) = self.hover_world {
                let (x, y) = (snap(x.clamp(0.0, self.data.meta.width)), snap(y.clamp(0.0, self.data.meta.height)));
                if self.lens.target.as_ref().is_none_or(|t| (t.x, t.y) != (x, y)) {
                    self.lens.target = Some(Target { x, y, title: format!("Cursor, cell {}", style::grid_ref_sub(x, y)) });
                }
            }
        }
        let Some(tg) = self.lens.target.clone() else { return };
        let t = self.view_t;
        let key: ExplainKey = (self.input_rev, self.session.revision, (t / 5.0).floor() as i64, tg.x.to_bits(), tg.y.to_bits(), self.intel.data_rev, self.hunts.len());
        if !self.lens.explain.due(key) {
            return;
        }
        let input = self.model_input();
        let (x, y, spacing) = (tg.x, tg.y, self.data.meta.fob_exclusion);
        let enemy = self.session.enemy_team();
        // the hidden-radio model needs the match as the FOB map sees it
        let fob = self.intel.fob_model.clone().map(|model| {
            let past_spawns = self.intel.past_spawns_m(self.data.meta.width, self.data.meta.height);
            let flags = self.flags_at(t);
            let guns = self.intel.fitted_guns(&hunt::emplacement_inputs(&self.data, &self.session, &flags, &self.hunts, &[], &past_spawns, t));
            (model, self.fob_context(enemy, t), past_spawns, guns)
        });
        let search = (!self.hunts.is_empty()).then(|| {
            let past_spawns = self.intel.past_spawns_m(self.data.meta.width, self.data.meta.height);
            let flags = self.flags_at(t);
            let guns = self.intel.fitted_guns(&hunt::emplacement_inputs(&self.data, &self.session, &flags, &[], &[], &past_spawns, t));
            let mut past = self.enemy_fob_spots(t);
            past.extend(past_spawns);
            (past, guns)
        });
        self.lens.explain.start(key, "explain", ctx, move || {
            let g = &input.grid;
            let marks = &input.state.marks;
            let mut out = Explained { x, y, cell: squadprob_core::field::explain_cell(&input, t, x, y), fob: None, spot: None };
            if let Some((model, side, past_spawns, guns)) = fob {
                let on: Vec<&Mark> = marks.iter().filter(|m| m.t <= t).collect();
                let arrival = squadprob_core::field::arrival_times(&input, &on, t);
                let live = fobmodel::Live {
                    layer: &input.layer,
                    t,
                    marks,
                    fob_spacing: spacing,
                    blocked: Some((g.water.as_slice(), g.w, g.h, g.cell)),
                    arrival: arrival.as_deref(),
                    guns: &guns,
                    past_spawns: &past_spawns,
                };
                out.fob = Model::explain_fob_candidate(&model, &side, &live, x, y);
            }
            if let Some((past, guns)) = search {
                out.spot = fobhunt::explain_search_spot(
                    &fobhunt::Inputs {
                        width: g.w as f32 * g.cell,
                        height: g.h as f32 * g.cell,
                        layer: &input.layer,
                        my_team: input.my_team,
                        t,
                        marks,
                        fob_spacing: spacing,
                        past: &past,
                        guns: &guns,
                        blocked: Some((g.water.as_slice(), g.w, g.h, g.cell)),
                    },
                    x,
                    y,
                );
            }
            Ok(out)
        });
    }

    /// The inspector window.
    pub(super) fn explain_window(&mut self, ctx: &egui::Context) {
        if !self.lens.open {
            return;
        }
        let mut open = true;
        let mut follow = self.lens.follow;
        let mut show_all = self.lens.show_all;
        let pinned = self.lens.pinned;
        let mut unpin = false;
        let mut unpin_to_follow = false;
        let mut hot = None;
        let busy = self.lens.explain.busy();
        let target = self.lens.target.clone();
        let pos = self.map_rect.right_top() + Vec2::new(-390.0, 70.0);
        egui::Window::new("Explain").open(&mut open).default_width(370.0).default_pos(pos).show(ctx, |ui| {
            let Some(tg) = &target else {
                ui.label(RichText::new("Click the map to pin a spot (Esc to unpin), or tick Follow the cursor.").size(11.0).color(style::TEXT_DIM));
                ui.checkbox(&mut follow, "Follow the cursor");
                return;
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(&tg.title).strong());
                if pinned {
                    ui.label(RichText::new("Pinned").size(10.5).color(style::ACCENT).strong());
                    if ui.small_button("Unpin (Esc)").on_hover_text("Remove the pin (or press Esc)").clicked() {
                        unpin = true;
                    }
                }
                if busy {
                    ui.spinner();
                }
            });
            ui.horizontal(|ui| {
                if ui.checkbox(&mut follow, "Follow the cursor").on_hover_text("Inspect the cell under the pointer as it moves").changed() && follow && pinned {
                    unpin_to_follow = true;
                }
                ui.checkbox(&mut show_all, "All factors");
            });
            let Some(res) = &self.lens.result else {
                ui.label(RichText::new("Working it out…").size(11.0).color(style::TEXT_DIM));
                return;
            };
            let mut any = false;
            for (ai, (name, a)) in res.all().into_iter().enumerate() {
                let Some(a) = a else { continue };
                any = true;
                ui.separator();
                ui.label(RichText::new(name).strong());
                let ratio = if a.prior > 0.0 { format!("  ×{:.2}", a.posterior / a.prior) } else { String::new() };
                ui.label(format!("Prior {}  →  posterior {}{ratio}", num(a.prior), num(a.posterior)));
                if a.factors.is_empty() {
                    ui.label(RichText::new("Nothing moves it: the prior stands.").size(11.0).color(style::TEXT_DIM));
                    continue;
                }
                egui::Grid::new(("explain-grid", ai)).num_columns(4).spacing([10.0, 3.0]).striped(true).show(ui, |ui| {
                    for h in ["Rule", "Weight", "Score", "Source"] {
                        ui.label(RichText::new(h).size(10.5).color(style::TEXT_DIM));
                    }
                    ui.end_row();
                    let n = if show_all { a.factors.len() } else { SHOWN };
                    for (fi, f) in a.factors.iter().take(n).enumerate() {
                        let r = ui.label(RichText::new(&f.rule_id).monospace().size(11.0)).on_hover_text(&f.label);
                        let weight = ui.label(RichText::new(num(f.learned_weight)).size(11.0));
                        let col = if f.raw_score < 0.0 { LOWERS } else { RAISES };
                        let score = ui.label(RichText::new(score_text(f.raw_score)).size(11.0).color(col));
                        let src = ui.label(RichText::new(source_text(&f.source)).size(11.0).color(style::TEXT_DIM));
                        if r.hovered() || weight.hovered() || score.hovered() || src.hovered() {
                            hot = Some((ai, fi));
                        }
                        ui.end_row();
                    }
                });
                if !show_all && a.factors.len() > SHOWN {
                    ui.label(RichText::new(format!("{} more: tick All factors", a.factors.len() - SHOWN)).size(10.5).color(style::TEXT_DIM));
                }
            }
            if !any {
                ui.label(RichText::new("Nothing to explain here: off the map, or the model has no value for it yet.").size(11.0).color(style::TEXT_DIM));
            }
            ui.label(RichText::new("Scores are estimates: for a cell, the change in expected enemies; for a radio, the change in log-likelihood.").size(10.0).color(style::TEXT_DIM));
        });
        if !open {
            self.close_lens();
        } else if unpin {
            self.unpin_lens();
        } else if unpin_to_follow {
            self.lens.pinned = false;
            self.lens.resume_follow = false;
            self.lens.follow = true;
        } else {
            self.lens.follow = follow;
        }
        self.lens.show_all = show_all;
        self.lens.hot = hot;
    }

    /// The lens on the map, in 2D or 3D: `at` takes map metres to a screen point, or nothing when it is hidden.
    pub(super) fn draw_model_lens(&self, painter: &egui::Painter, settings: &Settings, at: impl Fn(f32, f32) -> Option<Pos2>) {
        let lens = &self.lens;
        let show_pin = lens.open && lens.pinned;
        if !settings.show_model_lens && !show_pin {
            return;
        }
        let t = self.view_t;
        if settings.show_model_lens {
            // travel-time waves, under everything else
            if let Some(w) = &lens.wave_lines {
                for line in &w.lines {
                    let base = match line.side {
                        Side::Ours => style::FRIEND,
                        Side::Enemy => style::ENEMY,
                        Side::Flag => RAISES,
                    };
                    let a = 150 - (line.secs / 60).min(4) as u8 * 22;
                    let stroke = Stroke::new(1.2, fade(base, a));
                    for (p, q) in &line.segs {
                        if let (Some(p), Some(q)) = (at(p.0, p.1), at(q.0, q.1)) {
                            painter.line_segment([p, q], stroke);
                        }
                    }
                    if let Some((p, _)) = line.segs.first() {
                        if let Some(s) = at(p.0, p.1) {
                            text_badge(painter, s, Align2::CENTER_CENTER, &format!("{} s", line.secs), Color32::from_black_alpha(150), fade(base, 120));
                        }
                    }
                }
            }
            // exclusion rings: the map's FOB spacing round FOBs, 150 m round mains
            let spacing = self.data.meta.fob_exclusion;
            for m in self.session.state.marks.iter().filter(|m| m.active_at(t)) {
                let col = match (m.kind, m.friendly) {
                    (MarkKind::Fob, _) => style::ENEMY,
                    (MarkKind::Friendly, Some(FriendlyKind::Fob)) => style::FRIEND,
                    _ => continue,
                };
                let runs = ring_runs((m.x, m.y), spacing, &at);
                dashed(painter, &runs, col, 1.6);
                if let Some(top) = at(m.x, m.y - spacing) {
                    text_badge(painter, top, Align2::CENTER_BOTTOM, &format!("{spacing:.0} m"), Color32::from_black_alpha(150), fade(col, 140));
                }
            }
            for s in self.data.layer.slots.iter().filter(|s| s.team.is_some()) {
                let col = if s.team == Some(self.session.my_team) { style::FRIEND } else { style::ENEMY };
                dashed(painter, &ring_runs((s.x, s.y), MAIN_CLEARANCE_M, &at), col, 1.2);
            }
            // what the marks saw: a cone along a heading, else the whole range round the mark
            let grid = &self.data.grid;
            let sight = self.sight.as_deref();
            for m in self.session.state.marks.iter().rev().filter(|m| m.active_at(t)).filter(|m| matches!(m.kind, MarkKind::Seen | MarkKind::Sound | MarkKind::Vehicle | MarkKind::Weapon | MarkKind::Bearing)).take(MAX_CONES) {
                let r = squadprob_core::field::sight_range(grid, &self.cfg, sight, m.x, m.y);
                let col = if m.kind == MarkKind::Bearing { style::FRIEND } else { style::ENEMY };
                let (pts, closed_fill) = match m.heading {
                    Some(h) => (contour::wedge((m.x, m.y), h, CONE_HALF, r, 10), true),
                    None if m.kind == MarkKind::Bearing => continue,
                    None => (contour::circle((m.x, m.y), r, 40), false),
                };
                let runs = outline_runs(&pts, &at);
                if closed_fill && runs.len() == 1 {
                    painter.add(Shape::convex_polygon(runs[0].clone(), fade(col, 38), Stroke::new(1.0, fade(col, 160))));
                } else {
                    for run in runs {
                        painter.add(Shape::line(run, Stroke::new(1.0, fade(col, 110))));
                    }
                }
            }
        }
        // vectors from each factor's source to the place under inspection, plus the target / pin marker
        let Some(tg) = &lens.target else { return };
        let Some(to) = at(tg.x, tg.y) else { return };
        if settings.show_model_lens {
            if let Some(res) = &lens.result {
                if let Some(res_to) = at(res.x, res.y) {
                    for (ai, (_, a)) in res.all().into_iter().enumerate() {
                        let Some(a) = a else { continue };
                        let top = a.factors.iter().filter(|f| f.raw_score.is_finite()).map(|f| f.raw_score.abs()).fold(1e-12, f32::max);
                        for (fi, f) in a.factors.iter().enumerate().take(SHOWN + 2) {
                            self.draw_vector(painter, &at, res_to, f, top, lens.hot == Some((ai, fi)), fi < 3);
                        }
                    }
                }
            }
        }
        if lens.pinned {
            painter.circle_stroke(to, 11.0, Stroke::new(2.0, Color32::from_black_alpha(190)));
            painter.circle_stroke(to, 9.0, Stroke::new(2.2, style::ACCENT));
            painter.circle_filled(to, 2.5, style::ACCENT);
            for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                painter.line_segment([to + Vec2::new(dx * 5.0, dy * 5.0), to + Vec2::new(dx * 13.0, dy * 13.0)], Stroke::new(1.6, style::ACCENT));
            }
            text_badge(painter, to + Vec2::new(0.0, -16.0), Align2::CENTER_BOTTOM, &format!("Pinned · {}", tg.title), Color32::from_black_alpha(190), style::ACCENT);
        } else {
            painter.circle_stroke(to, 9.0, Stroke::new(2.0, Color32::WHITE));
            painter.circle_stroke(to, 11.0, Stroke::new(1.0, Color32::from_black_alpha(180)));
            text_badge(painter, to + Vec2::new(0.0, -14.0), Align2::CENTER_BOTTOM, &tg.title, Color32::from_black_alpha(170), Color32::from_white_alpha(90));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_vector(&self, painter: &egui::Painter, at: &impl Fn(f32, f32) -> Option<Pos2>, to: Pos2, f: &Factor, top: f32, hot: bool, label: bool) {
        let Some(from) = source_pos(&f.source).and_then(|p| at(p.0, p.1)) else { return };
        if from.distance(to) < 12.0 {
            return;
        }
        let out = f.raw_score == f32::NEG_INFINITY;
        let col = if out { style::DANGER } else if f.raw_score < 0.0 { LOWERS } else { RAISES };
        let w = if out { 3.0 } else { 1.0 + 3.0 * (f.raw_score.abs() / top).min(1.0) } + if hot { 2.0 } else { 0.0 };
        painter.line_segment([from, to], Stroke::new(w + 2.0, Color32::from_black_alpha(130)));
        painter.line_segment([from, to], Stroke::new(w, fade(col, if hot { 255 } else { 200 })));
        // an arrow head into the place, a dot at the source
        let d = (to - from).normalized();
        let tip = to - d * 12.0;
        let n = Vec2::new(-d.y, d.x) * (3.0 + w);
        painter.add(Shape::convex_polygon(vec![tip + d * 8.0, tip + n, tip - n], col, Stroke::NONE));
        painter.circle_filled(from, 3.5, col);
        if label || hot {
            text_badge(painter, from.lerp(to, 0.5), Align2::CENTER_CENTER, &f.rule_id, Color32::from_black_alpha(170), fade(col, 140));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping_lands_on_cell_centres() {
        assert_eq!(snap(0.0), 7.5);
        assert_eq!(snap(14.9), 7.5);
        assert_eq!(snap(15.0), 22.5);
        assert_eq!(snap(1010.0), 1012.5);
    }

    #[test]
    fn scores_read_plainly() {
        assert_eq!(score_text(f32::NEG_INFINITY), "rules out");
        assert_eq!(score_text(0.5), "+0.5000");
        assert_eq!(score_text(-0.25), "-0.2500");
        assert_eq!(num(0.0), "0");
        assert_eq!(num(0.00012), "1.20e-4");
        assert_eq!(num(1.5), "1.5000");
    }

    #[test]
    fn every_source_with_a_place_has_one() {
        assert_eq!(source_pos(&Source::None), None);
        assert_eq!(source_pos(&Source::Exclusion { x: 1.0, y: 2.0, r: 400.0 }), Some((1.0, 2.0)));
        assert_eq!(source_pos(&Source::RoadOrigin { x: 3.0, y: 4.0, arrive: None }), Some((3.0, 4.0)));
        assert!(source_text(&Source::Exclusion { x: 100.0, y: 100.0, r: 400.0 }).starts_with("400 m circle"));
    }

    /// The inspector's job runs off the UI thread and lands on the test screen: a mark's cell gets a factor.
    #[test]
    fn inspecting_a_cell_explains_it_in_the_background() {
        let (mut l, ctx) = testlive::live();
        let settings = Settings { show_model_lens: true, ..Settings::default() };
        l.place_spec(MarkKind::Seen, 1000.0, 1000.0, Some(3), None, None, None, None, None);
        l.inspect_at(1010.0, 1010.0, None);
        assert!(l.lens.open && l.lens.result.is_none());
        testlive::wait("explain lands", || {
            l.update_lens(&ctx, &settings);
            l.lens.result.is_some() && l.lens.wave_lines.is_some()
        });
        let r = l.lens.result.as_ref().unwrap();
        let a = r.cell.as_ref().expect("a cell on the map is explained");
        assert!(a.posterior >= a.prior, "a sighting here cannot lower the cell");
        assert!(a.factors.iter().any(|f| matches!(f.source, Source::Mark { .. })));
        // waves start at the two mains: both sides have lines
        let w = l.lens.wave_lines.as_ref().unwrap();
        assert!(w.lines.iter().any(|x| x.side == Side::Ours) && w.lines.iter().any(|x| x.side == Side::Enemy));
        // nothing new starts while the inputs hold still
        l.update_lens(&ctx, &settings);
        assert!(!l.lens.explain.busy() && !l.lens.waves.busy());
    }

    /// In the Model viewer, clicking pins the spot (pausing cursor follow) and Esc removes the pin (#469).
    #[test]
    fn model_viewer_click_pins_and_esc_unpins() {
        let (mut l, ctx) = testlive::live();
        let mut settings = Settings::default();

        // While the Explain inspector is closed, map clicks are not intercepted.
        assert!(!l.model_viewer_click((400.0, 500.0), false));
        assert!(!l.lens.pinned && l.lens.target.is_none());

        // Switching to Model Lens opens Explain with live cursor follow.
        l.apply_lens(crate::store::Lens::Model, &mut settings);
        assert!(l.lens.open && l.lens.follow && !l.lens.pinned);
        l.hover_world = Some((200.0, 200.0));
        l.update_lens(&ctx, &settings);
        assert_eq!(l.lens.target.as_ref().map(|t| (t.x, t.y)), Some((snap(200.0), snap(200.0))));

        // Alt+click passes through to the map menu rather than pinning.
        assert!(!l.model_viewer_click((400.0, 500.0), true));
        assert!(!l.lens.pinned);

        // Plain left-click pins the viewer to that spot and stops cursor hover from moving it.
        assert!(l.model_viewer_click((400.0, 500.0), false));
        assert!(l.lens.pinned && !l.lens.follow);
        assert_eq!(l.lens.target.as_ref().map(|t| (t.x, t.y)), Some((snap(400.0), snap(500.0))));
        l.hover_world = Some((900.0, 900.0));
        l.update_lens(&ctx, &settings);
        assert_eq!(l.lens.target.as_ref().map(|t| (t.x, t.y)), Some((snap(400.0), snap(500.0))));

        // Clicking another spot moves the pin there.
        assert!(l.model_viewer_click((650.0, 750.0), false));
        assert!(l.lens.pinned);
        assert_eq!(l.lens.target.as_ref().map(|t| (t.x, t.y)), Some((snap(650.0), snap(750.0))));

        // Esc (Action::Select) removes the pin and resumes cursor follow.
        l.handle_actions(&[crate::keys::Action::Select], &mut settings);
        assert!(l.lens.open && !l.lens.pinned && l.lens.follow && l.lens.target.is_none());
        l.update_lens(&ctx, &settings);
        assert_eq!(l.lens.target.as_ref().map(|t| (t.x, t.y)), Some((snap(900.0), snap(900.0))));

        // When cursor follow was off before pinning, Esc clears the pin without enabling follow.
        l.lens.follow = false;
        assert!(l.model_viewer_click((300.0, 300.0), false));
        assert!(l.lens.pinned);
        l.handle_actions(&[crate::keys::Action::Select], &mut settings);
        assert!(!l.lens.pinned && !l.lens.follow && l.lens.target.is_none());

        // Switching to a non-Explain lens closes the inspector and drops any pin.
        assert!(l.model_viewer_click((300.0, 300.0), false));
        l.apply_lens(crate::store::Lens::SquadLeader, &mut settings);
        assert!(!l.lens.open && !l.lens.pinned && l.lens.target.is_none());
    }

    /// Turning the inspector off (view drawer) leaves no stale target, result, hot spot or pin (#476).
    #[test]
    fn closing_the_inspector_clears_stale_state() {
        let (mut l, ctx) = testlive::live();
        let settings = Settings { show_model_lens: true, ..Settings::default() };
        l.inspect_at(400.0, 500.0, None);
        assert!(l.lens.open && l.lens.pinned && l.lens.target.is_some());
        l.close_lens();
        assert!(!l.lens.open && !l.lens.pinned);
        assert!(l.lens.target.is_none() && l.lens.result.is_none() && l.lens.hot.is_none());

        // Flipping `open` alone leaves state behind; update_lens cleans it up.
        l.inspect_at(400.0, 500.0, None);
        l.lens.open = false;
        l.update_lens(&ctx, &settings);
        assert!(!l.lens.pinned && l.lens.target.is_none() && l.lens.result.is_none() && l.lens.hot.is_none());
    }
}
