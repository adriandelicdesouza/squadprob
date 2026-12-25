//! Likely FOB spots in Live mode (#62): the probability field `squadprob_core::fobmodel` learns from
//! the FOBs of every saved match, narrowed down by what was seen in this one.

use super::*;
use squadprob_core::fobmodel::{self, Context, Located, Spot, SPOT_R};

/// What the FOB layer shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Show {
    /// Where the enemy FOB we haven't found is, from past matches and this one's sightings.
    Enemy,
    /// Where our side usually builds in this situation.
    Ours,
}

pub(super) const VIEWS: [(&str, Option<Show>); 3] = [("Off", None), ("Enemy FOB now", Some(Show::Enemy)), ("Our usual spots", Some(Show::Ours))];

#[derive(Default)]
pub(super) struct FobSpots {
    pub show: Option<Show>,
    field: Option<Located>,
    /// What the field was worked out for.
    key: Option<Key>,
    /// The field being worked out off the UI thread, and what for.
    job: Option<(Key, crate::assets::Job<Located>)>,
}

/// Session revision, 5 s bucket, intel revision and view.
type Key = (u64, i64, u64, Show);

/// Radius (m) of the tight marker for one past FOB.
const PAST_R: f32 = 12.0;

const ENEMY: Color32 = Color32::from_rgb(255, 140, 30);

fn color(s: Show) -> Color32 {
    match s {
        Show::Enemy => ENEMY,
        Show::Ours => style::FRIEND,
    }
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// A spot's label on the map, with whose FOB it is: "Enemy FOB #1 · 40%" or "Our usual #1 · 40%".
fn spot_label(show: Show, n: usize, share: f32) -> String {
    let whose = match show {
        Show::Enemy => "Enemy FOB",
        Show::Ours => "Our usual",
    };
    format!("{whose} #{} · {:.0}%", n + 1, share * 100.0)
}

/// Why a spot is likely, in a few words.
fn reasons(s: &Spot, show: Show) -> String {
    let mut out = Vec::new();
    if s.past_ours + s.past_enemy > 0 {
        let whose = match (s.past_ours, s.past_enemy) {
            (a, 0) => format!("{a} ours"),
            (0, b) => format!("{b} enemy"),
            (a, b) => format!("{a} ours, {b} enemy"),
        };
        out.push(format!("{} here from this side ({whose})", plural(s.past_ours + s.past_enemy, "past FOB")));
    }
    if s.past_other > 0 {
        out.push(format!("{} here from the other side", plural(s.past_other, "past FOB")));
    }
    if s.contacts > 0 {
        out.push(format!("{} back here", if s.contacts == 1 { "1 contact points".into() } else { format!("{} contacts point", s.contacts) }));
    }
    if s.built > 0 {
        out.push(format!("{} in build range", plural(s.built, "emplacement or HAB")));
    }
    if out.is_empty() {
        out.push("usual distance from the objective".into());
    }
    if show == Show::Enemy && (s.share - s.before).abs() >= 0.03 {
        out.push(format!("{:.0}% before this match's sightings", s.before * 100.0));
    }
    out.join(" · ")
}

impl Live {
    /// Learn from past matches in the background, apart from this one and the ones in `skip`.
    pub fn learn_fobs(&mut self, ctx: &egui::Context, remote: crate::net::Remote, past: Vec<fobmodel::PastMatch>, mut skip: std::collections::HashSet<String>) {
        skip.insert(self.session.id.clone());
        let size = (self.data.meta.width, self.data.meta.height);
        self.intel.learn_fobs(ctx, remote, past, skip, self.data.layer.clone(), size, self.units.clone());
    }

    /// What `team` is doing at time `t`, for matching past FOBs.
    pub(super) fn fob_context(&self, team: u8, t: f32) -> Context {
        let faction = self.session.unit_of(team).and_then(|u| self.units.get(u)).and_then(|u| u.faction.clone());
        Context::at(&self.data.layer, &self.session.state, self.session.my_team, team, faction, t)
    }

    /// Where past matches say the enemy builds at time `t`, for the emplacement estimate. Taken from the
    /// model, never from the field on show: what is looked at must not change the forecast (#239).
    pub(super) fn enemy_fob_spots(&self, t: f32) -> Vec<(f32, f32, f32)> {
        self.intel.fob_model.as_ref().map(|m| m.weighted(&self.fob_context(self.session.enemy_team(), t))).unwrap_or_default()
    }

    /// Work the field out again, in the background, when the match, the viewed time or the model changed.
    pub(super) fn update_fobs(&mut self, ctx: &egui::Context) {
        if let Some((key, job)) = &mut self.fobs.job {
            let Some(r) = job.take() else { return };
            if self.fobs.show == Some(key.3) {
                self.fobs.key = Some(*key);
                self.fobs.field = r.ok();
            }
            self.fobs.job = None;
        }
        let (Some(show), Some(model)) = (self.fobs.show, self.intel.fob_model.clone()) else { return };
        let t = self.view_t;
        let key = (self.session.revision, (t / 5.0).floor() as i64, self.intel.data_rev, show);
        if self.fobs.key == Some(key) {
            return;
        }
        if self.fobs.key.is_some_and(|k| k.3 != show) {
            self.fobs.field = None;
        }
        let team = if show == Show::Enemy { self.session.enemy_team() } else { self.session.my_team };
        let side = self.fob_context(team, t);
        let past_spawns = if show == Show::Enemy {
            self.intel.past_spawns_m(self.data.meta.width, self.data.meta.height)
        } else {
            Vec::new()
        };
        let guns = if show == Show::Enemy {
            let flags = self.flags_at(t);
            self.intel.fitted_guns(&hunt::emplacement_inputs(&self.data, &self.session, &flags, &self.hunts, &[], &past_spawns, t))
        } else {
            Vec::new()
        };
        let (input, fob_spacing) = (self.model_input(), self.data.meta.fob_exclusion);
        let job = crate::assets::Job::spawn("fob-field", ctx, move || {
            let g = &input.grid;
            let marks = &input.state.marks;
            // a radio can only be where they have had time to get to (#144)
            let on: Vec<&Mark> = marks.iter().filter(|m| m.t <= t).collect();
            let arrival = if show == Show::Enemy { squadprob_core::field::arrival_times(&input, &on, t) } else { None };
            let live = fobmodel::Live {
                layer: &input.layer,
                t,
                marks,
                fob_spacing,
                blocked: Some((g.water.as_slice(), g.w, g.h, g.cell)),
                arrival: arrival.as_deref(),
                guns: &guns,
                past_spawns: &past_spawns,
            };
            Ok(if show == Show::Enemy { model.locate(&side, &live) } else { model.prior(&side, &live) })
        });
        self.fobs.job = Some((key, job));
    }

    /// Shade the field and ring the best spots, in 2D and 3D alike (see `draw_hunts`).
    pub(super) fn draw_fobs(&self, painter: &egui::Painter, at: impl Fn(f32, f32) -> Option<Pos2>, ring: impl Fn((f32, f32), f32) -> Vec<Vec<Pos2>>) {
        let (Some(show), Some(f)) = (self.fobs.show, &self.fobs.field) else { return };
        let col = color(show);
        let mut mesh = egui::Mesh::default();
        let mut idx = vec![u32::MAX; f.p.len()];
        // faint cells are left clear; one ring of them stays, fully clear, so the shading fades out
        let shade = |c: usize| (f.p[c] / f.peak.max(1e-12)).sqrt();
        let on = |c: usize| shade(c) > 0.18;
        for c in 0..f.p.len() {
            let (i, j) = (c % f.w, c / f.w);
            let near = (j.saturating_sub(1)..(j + 2).min(f.h)).any(|b| (i.saturating_sub(1)..(i + 2).min(f.w)).any(|a| on(b * f.w + a)));
            if !near {
                continue;
            }
            let (x, y) = f.at(c);
            if let Some(p) = at(x, y) {
                idx[c] = mesh.vertices.len() as u32;
                let a = if on(c) { 190.0 * (shade(c) - 0.18) / 0.82 } else { 0.0 };
                mesh.colored_vertex(p, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a as u8));
            }
        }
        for j in 1..f.h {
            for i in 1..f.w {
                let q = [idx[(j - 1) * f.w + i - 1], idx[(j - 1) * f.w + i], idx[j * f.w + i - 1], idx[j * f.w + i]];
                if q.iter().all(|k| *k != u32::MAX) {
                    mesh.add_triangle(q[0], q[1], q[2]);
                    mesh.add_triangle(q[1], q[2], q[3]);
                }
            }
        }
        painter.add(Shape::mesh(mesh));
        // past FOBs as tight spots (~12 m), apart from the wider objective-distance habit shaded above
        if self.intel.fob_model.is_some() {
            let team = if show == Show::Enemy { self.session.enemy_team() } else { self.session.my_team };
            let past = self.past_fob_weights(team);
            let wmax = past.iter().map(|p| p.2).fold(0.0f32, f32::max).max(1e-9);
            for &(x, y, w) in past.iter() {
                let a = (60.0 + 150.0 * (w / wmax)).min(210.0) as u8;
                for run in ring((x, y), PAST_R) {
                    painter.add(Shape::line(run, Stroke::new(1.5, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a))));
                }
            }
        }
        let enemy = show == Show::Enemy;
        for (n, s) in f.spots.iter().enumerate() {
            // the label sits on top of the ring, clear of the marks inside
            let mut top: Option<Pos2> = None;
            for run in ring((s.x, s.y), SPOT_R) {
                top = run.iter().copied().chain(top).min_by(|a, b| a.y.total_cmp(&b.y));
                if enemy {
                    // dashed red, apart from the advisor's solid cyan rings and the gold recon reticles (#424)
                    painter.extend(Shape::dashed_line(&run, Stroke::new(4.0, Color32::from_black_alpha(170)), 11.0, 6.0));
                    painter.extend(Shape::dashed_line(&run, Stroke::new(2.2, style::ENEMY), 11.0, 6.0));
                } else {
                    painter.add(Shape::line(run.clone(), Stroke::new(3.5, Color32::BLACK)));
                    painter.add(Shape::line(run, Stroke::new(2.0, col)));
                }
            }
            if enemy {
                if let Some(p) = at(s.x, s.y) {
                    crate::threat_overlay::triangle_badge(painter, p, 7.0, style::ENEMY);
                }
            }
            if let Some(p) = top {
                let text = if enemy { style::ENEMY_TEXT } else { Color32::WHITE };
                style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &spot_label(show, n, s.share), 12.5, text);
            }
        }
    }

    /// The pointer tooltip's line: the chance of the FOB near (x, y), while the layer is on.
    pub(super) fn fob_tip(&self, x: f32, y: f32) -> Option<String> {
        let (Some(show), Some(f)) = (self.fobs.show, &self.fobs.field) else { return None };
        let p = f.within(x, y, SPOT_R) * 100.0;
        let pct = if p < 1.0 { "<1%".to_string() } else { format!("{p:.0}%") };
        let whose = if show == Show::Enemy { "enemy FOB" } else { "usual FOB spot of ours" };
        Some(format!("{pct} chance of the {whose} within {SPOT_R:.0} m"))
    }

    /// The FOB part of the Intel panel: what is shown, the ranked spots and how far to trust them.
    pub(super) fn fobs_section(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (n, v) in VIEWS {
                ui.selectable_value(&mut self.fobs.show, v, n);
            }
        });
        let dim = |s: String| RichText::new(s).size(11.0).color(style::TEXT_DIM);
        let Some(m) = &self.intel.fob_model else {
            ui.label(dim("Learning from your saved matches…".into()));
            return;
        };
        let matches: std::collections::HashSet<&str> = m.here.iter().map(|s| s.match_id.as_str()).collect();
        let ours = m.here.iter().filter(|s| s.ours).count();
        ui.label(dim(format!(
            "Learned from {} on this map in {} ({ours} ours, {} enemy), {} on all maps",
            plural(m.here.len(), "FOB"),
            if matches.len() == 1 { "1 match".into() } else { format!("{} matches", matches.len()) },
            m.here.len() - ours,
            m.total
        )));
        if let Some(e) = &self.intel.fob_err {
            ui.label(dim(format!("Only matches on this PC: {e}")));
        }
        match &m.accuracy {
            Some(a) => {
                ui.label(RichText::new(format!("Top 3 spots were right for {:.0}% of {} past FOBs", a.top3 * 100.0, a.n)).size(11.0))
                    .on_hover_text(format!(
                        "Each past FOB predicted from the other matches, before any sightings: within {:.0} m of the top spot {:.0}% of the time, of one of the top three {:.0}%. By distance to the objective alone: {:.0}%.",
                        fobmodel::HIT_R,
                        a.top1 * 100.0,
                        a.top3 * 100.0,
                        a.habit3 * 100.0
                    ));
                let f = m.params.faction;
                let factions: std::collections::HashSet<&String> = m.here.iter().filter_map(|s| s.ctx.faction.as_ref()).collect();
                if factions.len() > 1 {
                    ui.label(dim(if f >= 1.0 { "Faction makes no difference so far" } else if f > 0.5 { "Same-faction FOBs count somewhat more" } else { "Factions build in clearly different places" }.into()));
                }
            }
            None => {
                ui.label(dim(format!("Accuracy shows once {} FOBs from 3 matches are logged on this map", fobmodel::MIN_FIT)));
            }
        }
        let (Some(show), Some(f)) = (self.fobs.show, &self.fobs.field) else { return };
        if f.evidence < 1.0 {
            ui.label(RichText::new("No past FOB from this side fits yet: this is mostly the usual distance from the objective").size(11.0).color(style::ACTIVE));
        }
        ui.add_space(4.0);
        let (mut go, mut mark) = (None, None);
        for (n, s) in f.spots.iter().enumerate() {
            ui.horizontal(|ui| {
                let t = format!("{}. {}  {:.0}%", n + 1, style::grid_ref(s.x, s.y), s.share * 100.0);
                if ui.add(egui::Button::new(RichText::new(t).strong().color(color(show))).frame(false)).on_hover_text("Go to this spot").clicked() {
                    go = Some((s.x, s.y));
                }
                if show == Show::Enemy && ui.small_button("Found it").on_hover_text("Mark an enemy FOB here").clicked() {
                    mark = Some((s.x, s.y));
                }
            });
            ui.label(dim(reasons(s, show)));
        }
        if f.spots.is_empty() {
            ui.label(dim("Nothing sets one place apart yet".into()));
        }
        if show == Show::Enemy {
            ui.label(dim("Mark enemies with a heading (Ctrl+drag), emplacements and HABs to narrow it down".into()));
        }
        if let Some((x, y)) = go {
            self.view.center = (x, y);
            if let Some(v3) = self.view3d.as_mut() {
                v3.look_at(x, y, 500.0);
            }
        }
        if let Some((x, y)) = mark {
            self.place_spec(MarkKind::Fob, x, y, None, None, None, None, None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testlive;
    use super::*;

    #[test]
    fn spot_labels_say_whose_fob_it_is() {
        // never a bare number, so an enemy FOB guess can't be read as a recon check or our advisor's spot
        assert_eq!(spot_label(Show::Enemy, 0, 0.4), "Enemy FOB #1 · 40%");
        assert_eq!(spot_label(Show::Ours, 2, 0.16), "Our usual #3 · 16%");
    }

    #[test]
    fn looking_at_a_side_does_not_change_the_enemy_estimates() {
        let (mut l, ctx) = testlive::live();
        // we built at one end of the flag, the enemy at the other
        let past: Vec<fobmodel::PastMatch> = (0..3)
            .map(|i| fobmodel::PastMatch {
                id: format!("m{i}"),
                layer: "T".into(),
                my_team: 1,
                team1: Default::default(),
                team2: Default::default(),
                marks: vec![Mark::new(1, MarkKind::Fob, 1300.0, 1040.0, 60.0), {
                    let mut m = Mark::new(2, MarkKind::Friendly, 700.0, 1000.0, 60.0);
                    m.friendly = Some(FriendlyKind::Fob);
                    m
                }],
                flag_events: Vec::new(),
            })
            .collect();
        let samples = past.iter().flat_map(|m| fobmodel::samples_of(m, &l.data.layer, |_| None)).collect();
        l.intel.fob_model = Some(Arc::new(fobmodel::Model::fit(samples, "t", 2000.0, 2000.0)));
        // a HAB whose radio is not marked, so there is something to search for
        l.session.state.marks.push(Mark::new(1, MarkKind::Hab, 1300.0, 950.0, 0.0));
        l.after_change(Some(0.0));
        let t = l.view_t;
        let mut seen = Vec::new();
        for show in [None, Some(Show::Ours), Some(Show::Enemy)] {
            l.fobs.show = show;
            if show.is_some() {
                testlive::wait("the FOB field", || {
                    l.update_fobs(&ctx);
                    l.fobs.job.is_none() && l.fobs.key.map(|k| k.3) == show
                });
            }
            l.hunt_key = None;
            l.update_hunts();
            assert_eq!(l.hunts.len(), 1);
            seen.push((l.enemy_fob_spots(t), l.hunts.clone()));
        }
        assert!(seen[0].0.iter().any(|s| s.0 == 1300.0 && s.2 > 0.0), "{:?}", seen[0].0);
        assert!(seen[1] == seen[0] && seen[2] == seen[0]);
    }
}
