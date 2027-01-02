//! Layer scrim playbook (#491): the opening heat-trails of every played match on this layer, drawn on
//! the map (2D and 3D) and listed in the Intel panel. The matches are read off the UI thread; the
//! summary is worked out again only when the matches, the time slice, the filter or the side change.

use crate::assets::Job;
use crate::store::{self, Paths};
use crate::style;
use egui::{Align2, Color32, Pos2, RichText, Stroke};
use squadprob_core::data::Layer;
use squadprob_core::playbook::{self, OutcomeFilter, PlaybookSummary, TimeWindow};
use squadprob_core::session::Session;

#[derive(Default)]
pub struct PlaybookState {
    /// Set by the app so the matches can be read; without it there is no playbook.
    pub paths: Option<Paths>,
    pub window: TimeWindow,
    pub filter: OutcomeFilter,
    /// The layer the matches below belong to.
    layer: String,
    /// Played matches on `layer`.
    sessions: Vec<Session>,
    loading: Option<Job<Vec<Session>>>,
    /// Moves when `sessions` is replaced.
    rev: u64,
    summary: Option<((u64, TimeWindow, OutcomeFilter, u8), PlaybookSummary)>,
    pub copied: Option<std::time::Instant>,
    error: Option<String>,
}

impl PlaybookState {
    /// Played matches on this layer, once they are read.
    pub fn count(&self) -> usize {
        self.sessions.len()
    }
    /// Whether the layer has enough played matches for a playbook.
    pub fn available(&self) -> bool {
        self.sessions.len() >= playbook::MIN_MATCHES
    }
    pub fn busy(&self) -> bool {
        self.loading.is_some()
    }
    pub fn summary(&self) -> Option<&PlaybookSummary> {
        self.summary.as_ref().map(|s| &s.1)
    }
    /// Read the matches again on the next sync.
    pub fn refresh(&mut self) {
        self.layer.clear();
    }

    /// Collect a finished read, start one when the layer changed, and rework the summary when an input
    /// changed and it is wanted (`want`). A few compares when nothing did.
    pub fn sync(&mut self, ctx: &egui::Context, layer_id: &str, layer: &Layer, my_team: u8, want: bool) {
        if let Some(r) = self.loading.as_mut().and_then(|j| j.take()) {
            self.loading = None;
            match r {
                Ok(v) => {
                    self.sessions = v;
                    self.error = None;
                    self.rev += 1;
                }
                Err(e) => self.error = Some(e),
            }
        }
        let Some(paths) = self.paths.clone() else { return };
        if self.layer != layer_id && self.loading.is_none() {
            self.layer = layer_id.to_string();
            self.sessions.clear();
            self.summary = None;
            let raw = layer_id.to_string();
            self.loading = Some(Job::spawn("playbook", ctx, move || {
                Ok(store::list_sessions_local(&paths).into_iter().filter(|s| s.layer == raw && s.is_real()).collect())
            }));
        }
        let key = (self.rev, self.window, self.filter, my_team);
        if want && self.available() && self.summary.as_ref().is_none_or(|s| s.0 != key) {
            let mains = [1, 2].map(|t| layer.main_of(t).map(|m| (m.x, m.y)));
            let s = playbook::aggregate(&self.sessions, &self.layer, mains, self.window, self.filter, my_team);
            self.summary = Some((key, s));
        }
    }
}

fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// Side colour for a playbook spot: blue for our team, red for the enemy.
fn spot_colour(p: &PlaybookSummary, s: &playbook::Spot) -> Color32 {
    if p.ours(s) { style::FRIEND } else { style::ENEMY }
}

/// Draw the playbook on the map, through `at` (2D or 3D). Blue is our side, red the enemy's.
pub fn draw(painter: &egui::Painter, p: &PlaybookSummary, at: impl Fn(f32, f32) -> Option<Pos2>) {
    // contacts: a faint trail, so busy ground builds up
    for s in &p.contacts {
        if let Some(c) = at(s.x, s.y) {
            let col = spot_colour(p, s);
            painter.circle_filled(c, 4.0, alpha(col, 55));
        }
    }
    for s in &p.habs {
        if let Some(c) = at(s.x, s.y) {
            let col = spot_colour(p, s);
            painter.circle_filled(c, 5.0, alpha(col, 170));
            painter.circle_stroke(c, 5.0, Stroke::new(1.0, Color32::from_black_alpha(160)));
        }
    }
    for s in &p.fobs {
        if let Some(c) = at(s.x, s.y) {
            let col = spot_colour(p, s);
            painter.circle_filled(c, 8.0, alpha(col, 190));
            painter.circle_stroke(c, 8.0, Stroke::new(1.5, Color32::WHITE));
        }
    }
    for s in &p.first_contacts {
        if let Some(c) = at(s.x, s.y) {
            painter.circle_stroke(c, 10.0, Stroke::new(2.0, style::ACTIVE));
            style::label(painter, c + egui::vec2(0.0, -12.0), Align2::CENTER_BOTTOM, "1st", 10.0, style::ACTIVE);
        }
    }
}

/// The playbook section of the Intel panel.
pub fn section(ui: &mut egui::Ui, st: &mut PlaybookState, show: &mut bool) {
    let why = "Needs two played matches on this layer";
    crate::widgets::toggle_row(ui, show, "Show on map", st.available() || *show, "Opening FOBs, HABs and first contacts of your played matches on this layer. Blue is ours, red the enemy's.", why);
    if st.busy() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Reading the saved matches…").size(11.0).color(style::TEXT_DIM));
        });
        return;
    }
    if let Some(e) = &st.error {
        ui.label(RichText::new(format!("Couldn't read the saved matches: {e}")).size(11.0).color(style::ACTIVE));
    }
    if !st.available() {
        ui.label(RichText::new(format!("{} played match{} on this layer. Play at least two to compare openings.", st.count(), if st.count() == 1 { "" } else { "es" })).size(11.0).color(style::TEXT_DIM));
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for w in TimeWindow::ALL {
            ui.selectable_value(&mut st.window, w, format!("{} ({})", w.label(), w.minutes()));
        }
    });
    ui.horizontal(|ui| {
        for f in OutcomeFilter::ALL {
            ui.selectable_value(&mut st.filter, f, f.label());
        }
        if ui.small_button("Refresh").on_hover_text("Read the saved matches again").clicked() {
            st.refresh();
        }
    });
    let Some(p) = st.summary() else { return };
    let rate = p.win_rate().map_or("no results logged".to_string(), |r| format!("{:.0}% won", r * 100.0));
    ui.label(RichText::new(format!("{} match{} · {rate}", p.matches, if p.matches == 1 { "" } else { "es" })).size(11.5).color(style::TEXT_DIM));
    if p.is_empty() {
        ui.label(RichText::new("No played match fits this filter.").size(11.0).color(style::TEXT_DIM));
        return;
    }
    ui.label(RichText::new("Openings").strong());
    for pat in &p.patterns {
        let first = pat.avg_first_contact.map_or("no contact".to_string(), |t| format!("first contact {}:{:02}", (t / 60.0) as u32, (t % 60.0) as u32));
        let won = pat.win_rate().map_or("no result".to_string(), |r| format!("{:.0}% won", r * 100.0));
        ui.label(RichText::new(format!("{} · {} · {won} · {first}", pat.opening.label(), pat.matches)).size(11.0));
    }
    ui.label(RichText::new("Blue ours, red theirs. Rings are first contacts, faint dots are contacts.").size(10.5).color(style::TEXT_DIM));
    let recent = st.copied.is_some_and(|t| t.elapsed().as_secs_f32() < 2.5);
    let mut copy = false;
    ui.horizontal(|ui| {
        if ui.button("Copy stratbook Markdown").clicked() {
            ui.ctx().copy_text(playbook::format_playbook_markdown(p));
            copy = true;
        }
        if recent {
            ui.label(RichText::new("Copied").size(11.0).color(style::CLEARED));
        }
    });
    if copy {
        st.copied = Some(std::time::Instant::now());
    }
}

/// The Markdown for every played match on `layer` in `sessions`, all windows in one file, for the
/// Saved matches export. None when the layer has fewer than two played matches. The Saved matches screen
/// has no map data, so it passes no mains and the openings read "unknown"; the Intel panel has them.
pub fn export_markdown(sessions: &[Session], layer_id: &str, mains: [Option<(f32, f32)>; 2], my_team: u8) -> Option<String> {
    if !playbook::enough(sessions, layer_id) {
        return None;
    }
    let parts: Vec<String> = TimeWindow::ALL
        .into_iter()
        .map(|w| playbook::format_playbook_markdown(&playbook::aggregate(sessions, layer_id, mains, w, OutcomeFilter::All, my_team)))
        .collect();
    Some(parts.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_playbook_without_two_played_matches() {
        let mut st = PlaybookState::default();
        assert!(!st.available());
        st.sessions.push(Session::new("a".into(), "L", "v", 1, [None, None], 1));
        assert!(!st.available());
        st.sessions.push(Session::new("b".into(), "L", "v", 1, [None, None], 1));
        assert!(st.available());
    }

    #[test]
    fn drawing_an_empty_playbook_is_fine() {
        let ctx = egui::Context::default();
        let painter = egui::Painter::new(ctx, egui::LayerId::background(), egui::Rect::EVERYTHING);
        draw(&painter, &PlaybookSummary::default(), |x, y| Some(Pos2::new(x, y)));
    }

    #[test]
    fn contacts_follow_team_polarity() {
        let p = PlaybookSummary { my_team: 1, ..Default::default() };
        let ours = squadprob_core::playbook::Spot { x: 10.0, y: 20.0, t: 5.0, team: 1 };
        let theirs = squadprob_core::playbook::Spot { x: 30.0, y: 40.0, t: 5.0, team: 2 };
        assert_eq!(spot_colour(&p, &ours), style::FRIEND);
        assert_eq!(spot_colour(&p, &theirs), style::ENEMY);
    }
}
