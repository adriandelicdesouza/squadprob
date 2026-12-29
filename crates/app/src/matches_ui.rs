//! Saved matches (#427): every match kept on this PC, whether each one counts as played, and a way to
//! mark one as a test match (kept, but never learned from) or to delete it here and on the homeserver.
//!
//! The list is read off the UI thread, and a delete on the homeserver runs in the background too.

use crate::assets::Job;
use crate::net::{Remote, Sync};
use crate::store::{self, Paths};
use crate::style;
use egui::{Color32, RichText};
use parking_lot::RwLock;
use squadprob_core::session::{Origin, Session};
use std::sync::Arc;

/// Which matches the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    /// Played matches the models learn from (`Session::is_real`).
    Counted,
    /// Matches marked as a test.
    Excluded,
}

impl Filter {
    pub const ALL: [Filter; 3] = [Filter::All, Filter::Counted, Filter::Excluded];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Counted => "Counted",
            Filter::Excluded => "Excluded (test)",
        }
    }

    pub fn keeps(self, s: &Session) -> bool {
        match self {
            Filter::All => true,
            Filter::Counted => s.is_real(),
            Filter::Excluded => s.excluded,
        }
    }
}

/// Whether a match counts, in a few words, and the colour to show it in.
pub fn status(s: &Session) -> (&'static str, Color32) {
    if s.excluded {
        ("Test match, not counted", style::ACTIVE)
    } else if s.is_real() {
        ("Counted", style::CLEARED)
    } else if s.origin == Origin::Planning {
        ("Plan with the clock never started, not counted", style::TEXT_DIM)
    } else {
        ("Scenario run, not counted", style::TEXT_DIM)
    }
}

/// Mark a match as a test (or count it again) and write it back. Bumps the revision, so the
/// homeserver's copy is replaced when it syncs.
pub fn set_excluded(paths: &Paths, s: &mut Session, on: bool) -> std::io::Result<()> {
    s.excluded = on;
    s.revision += 1;
    s.updated = store::wall_ms();
    let b = serde_json::to_vec(s).map_err(std::io::Error::other)?;
    store::atomic_write(&paths.session(&s.id), &b)
}

/// Remove a match's local file. A file that is already gone is fine.
pub fn delete_local(paths: &Paths, id: &str) -> std::io::Result<()> {
    match std::fs::remove_file(paths.session(id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Milliseconds since 1970 as a UTC date and time: "2026-12-25 16:39".
pub fn fmt_date(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // days to a civil date (H. Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", rest / 3600, rest % 3600 / 60)
}

/// What the screen asks of the app.
pub enum MatchesAction {
    Back,
    /// Open this match in Live mode.
    Open(String),
}

#[derive(Default)]
pub struct MatchesState {
    pub filter: Filter,
    sessions: Vec<Session>,
    loading: Option<Job<Vec<Session>>>,
    /// The match whose Delete was pressed once and waits for the second press.
    confirm: Option<String>,
    /// Deletes on the homeserver still running.
    deleting: Vec<(String, Job<()>)>,
    /// The last thing that happened, shown under the filters.
    note: Option<String>,
}

impl MatchesState {
    /// Read the saved matches again, in the background.
    pub fn reload(&mut self, ctx: &egui::Context, paths: &Paths) {
        let p = paths.clone();
        self.loading = Some(Job::spawn("matches", ctx, move || Ok(store::list_sessions_local(&p))));
        self.confirm = None;
    }

    fn poll(&mut self) {
        if let Some(r) = self.loading.as_mut().and_then(|j| j.take()) {
            self.loading = None;
            match r {
                Ok(list) => self.sessions = list,
                Err(e) => self.note = Some(format!("Couldn't read the saved matches: {e}")),
            }
        }
        let mut done = Vec::new();
        self.deleting.retain_mut(|(id, job)| match job.take() {
            Some(r) => {
                done.push((id.clone(), r));
                false
            }
            None => true,
        });
        for (id, r) in done {
            self.note = Some(match r {
                Ok(()) => format!("Deleted {id} here and on the homeserver."),
                Err(e) => format!("Deleted {id} here. The homeserver copy wasn't removed: {e}"),
            });
        }
    }

    /// How many matches each filter would show.
    pub fn counts(&self) -> [usize; 3] {
        Filter::ALL.map(|f| self.sessions.iter().filter(|s| f.keeps(s)).count())
    }

    /// Flip a match's test mark, here and (through the sync queue) on the homeserver.
    fn toggle(&mut self, i: usize, on: bool, paths: &Paths, sync: &Sync) {
        let Some(s) = self.sessions.get_mut(i) else { return };
        match set_excluded(paths, s, on) {
            Ok(()) => {
                sync.push(s);
                self.note = Some(if on { format!("{} is a test match now: it won't be learned from.", title(s)) } else { format!("{} counts again.", title(s)) });
            }
            Err(e) => self.note = Some(format!("Couldn't save the change: {e}")),
        }
    }

    /// Delete a match here, drop it from the upload queue, and delete it on the homeserver off the UI thread.
    fn delete(&mut self, ctx: &egui::Context, id: &str, paths: &Paths, sync: &Sync, remote: &Arc<RwLock<Remote>>) {
        if let Err(e) = delete_local(paths, id) {
            self.note = Some(format!("Couldn't delete the match: {e}"));
            return;
        }
        sync.forget(id);
        self.sessions.retain(|s| s.id != id);
        let r = remote.read().clone();
        let path = format!("matches/{id}");
        self.deleting.push((id.to_string(), Job::spawn("delete-match", ctx, move || r.api_delete(&path))));
        self.note = Some(format!("Deleted {id} here, removing it from the homeserver…"));
    }
}

/// The layers with enough played matches for a playbook, with how many each has, in the list's order.
pub fn playbook_layers(sessions: &[Session]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for s in sessions.iter().filter(|s| s.is_real()) {
        if !out.iter().any(|(l, _)| *l == s.layer) {
            out.push((s.layer.clone(), squadprob_core::playbook::real_count(sessions, &s.layer)));
        }
    }
    out.retain(|(_, n)| *n >= squadprob_core::playbook::MIN_MATCHES);
    out
}

/// A match's name for the list: its own name, else the layer.
fn title(s: &Session) -> String {
    if s.name.trim().is_empty() { s.layer.clone() } else { s.name.clone() }
}

pub fn ui(ui: &mut egui::Ui, state: &mut MatchesState, paths: &Paths, sync: &Sync, remote: &Arc<RwLock<Remote>>) -> Option<MatchesAction> {
    let ctx = ui.ctx().clone();
    state.poll();
    let mut out = None;
    ui.horizontal(|ui| {
        if ui.button("‹ Welcome").clicked() {
            out = Some(MatchesAction::Back);
        }
        ui.label(style::header("Saved matches").size(15.0).color(style::TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add_enabled(state.loading.is_none(), egui::Button::new("Refresh")).clicked() {
                state.reload(&ctx, paths);
            }
        });
    });
    ui.label(
        RichText::new("Matches played on this PC. A test match is kept but never counts: the FOB model, the rule weights and the homeserver's history leave it out.")
            .size(11.5)
            .color(style::TEXT_DIM),
    );
    let counts = state.counts();
    ui.horizontal(|ui| {
        for (f, n) in Filter::ALL.into_iter().zip(counts) {
            ui.selectable_value(&mut state.filter, f, format!("{} ({n})", f.label()));
        }
    });
    if let Some(n) = &state.note {
        ui.label(RichText::new(n).size(11.5).color(style::ACTIVE));
    }
    // a scrim playbook (#491) for each layer with two or more played matches
    let layers = playbook_layers(&state.sessions);
    let mut export: Option<String> = None;
    if !layers.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Stratbook").size(11.5).color(style::TEXT_DIM));
            for (layer, n) in &layers {
                if ui.small_button(format!("Copy {layer} ({n})")).on_hover_text("Copy the openings, FOBs, HABs and first contacts of these matches as Markdown").clicked() {
                    export = Some(layer.clone());
                }
            }
        });
    }
    if let Some(layer) = export {
        // the newest match on the layer says which side is "ours"; the map data isn't loaded here, so openings read as unknown
        let team = state.sessions.iter().find(|s| s.layer == layer && s.is_real()).map_or(1, |s| s.my_team);
        match crate::playbook_ui::export_markdown(&state.sessions, &layer, [None, None], team) {
            Some(md) => {
                ctx.copy_text(md);
                state.note = Some(format!("Copied the {layer} playbook."));
            }
            None => state.note = Some(format!("{layer} needs two played matches.")),
        }
    }
    ui.separator();
    if state.loading.is_some() && state.sessions.is_empty() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Reading the saved matches…");
        });
        return out;
    }
    let shown: Vec<usize> = (0..state.sessions.len()).filter(|&i| state.filter.keeps(&state.sessions[i])).collect();
    if shown.is_empty() {
        ui.label(RichText::new(if state.sessions.is_empty() { "No saved matches yet." } else { "No match fits this filter." }).color(style::TEXT_DIM));
        return out;
    }
    let mut toggle: Option<(usize, bool)> = None;
    let mut delete: Option<String> = None;
    egui::ScrollArea::vertical().id_salt("saved-matches").auto_shrink([false, false]).show(ui, |ui| {
        for i in shown {
            let s = &state.sessions[i];
            let busy = state.deleting.iter().any(|(id, _)| id == &s.id);
            style::card().inner_margin(10.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title(s)).size(14.0).strong());
                    ui.label(RichText::new(fmt_date(s.updated)).size(11.5).color(style::TEXT_DIM));
                });
                let (what, col) = status(s);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(what).size(11.5).color(col));
                    let marks = s.state.marks.len();
                    let outs = s.state.outcomes.len();
                    ui.label(RichText::new(format!("· {} · {marks} marks · {outs} outcomes · {}", s.layer, s.id)).size(11.0).color(style::TEXT_DIM));
                });
                let mut test = s.excluded;
                if crate::widgets::toggle_row(ui, &mut test, "Test match (exclude from learning)", !busy, "Keep it, but leave it out of the FOB model, the rule weights and the history", "Being deleted").changed() {
                    toggle = Some((i, test));
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Open")).on_hover_text("Open this match in Live mode").clicked() {
                        out = Some(MatchesAction::Open(s.id.clone()));
                    }
                    if state.confirm.as_deref() == Some(s.id.as_str()) {
                        let sure = egui::Button::new(RichText::new("Delete for good").color(style::TEXT)).fill(style::DANGER);
                        if ui.add(sure).on_hover_text("Removes it from this PC and from the homeserver. This can't be undone.").clicked() {
                            delete = Some(s.id.clone());
                        }
                        if ui.button("Keep it").clicked() {
                            state.confirm = None;
                        }
                    } else if ui.add_enabled(!busy, egui::Button::new("Delete…")).on_hover_text("Asks once more before it deletes").clicked() {
                        state.confirm = Some(s.id.clone());
                    }
                    if busy {
                        ui.spinner();
                    }
                });
            });
            ui.add_space(6.0);
        }
    });
    if let Some((i, on)) = toggle {
        state.toggle(i, on, paths, sync);
    }
    if let Some(id) = delete {
        state.confirm = None;
        state.delete(&ctx, &id, paths, sync, remote);
    }
    if state.loading.is_some() || !state.deleting.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, origin: Origin, excluded: bool) -> Session {
        let mut s = Session::new(id.into(), "Gorodok_RAAS_v1", "v", 1, [None, None], 1_000);
        s.origin = origin;
        s.excluded = excluded;
        s
    }

    #[test]
    fn filters_split_counted_and_test_matches() {
        let all = [session("a", Origin::Match, false), session("b", Origin::Match, true), session("c", Origin::Scenario, false)];
        let ids = |f: Filter| all.iter().filter(|s| f.keeps(s)).map(|s| s.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids(Filter::All), ["a", "b", "c"]);
        assert_eq!(ids(Filter::Counted), ["a"]);
        assert_eq!(ids(Filter::Excluded), ["b"]);
        assert_eq!(status(&all[0]).0, "Counted");
        assert_eq!(status(&all[1]).0, "Test match, not counted");
        assert_eq!(status(&all[2]).0, "Scenario run, not counted");
    }

    #[test]
    fn a_playbook_needs_two_played_matches_on_a_layer() {
        let mut other = session("d", Origin::Match, false);
        other.layer = "Other_RAAS_v1".into();
        let all = [session("a", Origin::Match, false), session("b", Origin::Match, true), session("c", Origin::Match, false), other, session("e", Origin::Scenario, false)];
        // b is a test match and e a scenario, so Gorodok has two and Other has one
        assert_eq!(playbook_layers(&all), vec![("Gorodok_RAAS_v1".to_string(), 2)]);
        assert!(playbook_layers(&all[..1]).is_empty());
    }

    #[test]
    fn a_test_mark_is_saved_and_a_delete_removes_the_file() {
        let dir = std::env::temp_dir().join(format!("squadprob_matches_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths { root: dir.clone() };
        let mut s = session("m1", Origin::Match, false);
        store::save_session_local(&paths, &s).unwrap();
        let rev = s.revision;
        set_excluded(&paths, &mut s, true).unwrap();
        let back = store::load_session_local(&paths, "m1").unwrap();
        assert!(back.excluded && !back.is_real());
        assert_eq!(back.revision, rev + 1);
        set_excluded(&paths, &mut s, false).unwrap();
        assert!(store::load_session_local(&paths, "m1").unwrap().is_real());
        delete_local(&paths, "m1").unwrap();
        assert!(store::load_session_local(&paths, "m1").is_none());
        // deleting twice is not an error
        delete_local(&paths, "m1").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dates_read_in_utc() {
        // values from Python's datetime for these UTC times
        assert_eq!(fmt_date(1_798_216_740_000), "2026-12-25 16:39");
        assert_eq!(fmt_date(951_782_700_000), "2000-02-29 00:05");
        assert_eq!(fmt_date(0), "1970-01-01 00:00");
    }
}
