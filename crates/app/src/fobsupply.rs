//! FOB supply starvation (#490): whether the logistics trucks of a FOB or HAB are probably getting through, from
//! `squadprob_core::supply::estimate_fob_supply`. Worked out in the background when the marks or the time
//! change. An estimate: nobody sees the real ammunition of a FOB.

use super::*;
use squadprob_core::supply::{self, FobSupplyEstimate, SupplyState};

/// Everything the estimate depends on.
#[derive(Debug, Clone, PartialEq)]
struct Key {
    revision: u64,
    /// The view time in steps of 10 s, so small clock ticks don't redo it.
    bucket: i64,
}

struct Estimates {
    key: Key,
    list: Vec<FobSupplyEstimate>,
}

#[derive(Default)]
pub(super) struct FobSupply {
    /// Copy of Settings.show_fob_supply.
    on: bool,
    now: Option<Estimates>,
    job: Option<(Key, crate::assets::Job<Estimates>)>,
}

fn color(s: SupplyState) -> Color32 {
    match s {
        SupplyState::Fresh => Color32::from_rgb(90, 200, 120),
        SupplyState::Pressured => Color32::from_rgb(240, 180, 40),
        SupplyState::LikelyDry => Color32::from_rgb(235, 70, 60),
    }
}

fn minutes(s: f32) -> String {
    format!("{}:{:02}", (s / 60.0) as u32, (s % 60.0) as u32)
}

impl Live {
    /// Whether any FOB, or HAB, is active at the view time.
    fn has_supply_sites(&self) -> bool {
        let t = self.view_t;
        self.session.state.marks.iter().any(|m| {
            m.active_at(t) && matches!((m.kind, m.friendly), (MarkKind::Fob | MarkKind::Hab, _) | (MarkKind::Friendly, Some(FriendlyKind::Fob | FriendlyKind::Hab)))
        })
    }

    /// Why there is nothing to show, if so.
    fn no_fob_supply_reason(&self) -> Option<&'static str> {
        if self.data.roads.lines.is_empty() {
            Some("no road data for this map")
        } else if !self.has_supply_sites() {
            Some("Mark a FOB or HAB first")
        } else {
            None
        }
    }

    /// The estimate for one mark, when it is a FOB or HAB that has one.
    pub(super) fn fob_supply_of(&self, id: MarkId) -> Option<&FobSupplyEstimate> {
        self.fob_supply.now.as_ref().filter(|_| self.fob_supply.on)?.list.iter().find(|e| e.mark_id == id)
    }

    /// Keep the estimates in step with the marks, in the background.
    pub(super) fn update_fob_supply(&mut self, ctx: &egui::Context, on: bool) {
        if self.fob_supply.on != on {
            self.fob_supply = FobSupply { on, ..Default::default() };
        }
        if let Some(r) = self.fob_supply.job.as_mut().and_then(|j| j.1.take()) {
            self.fob_supply.job = None;
            self.fob_supply.now = r.ok().or(self.fob_supply.now.take());
        }
        if !on || self.no_fob_supply_reason().is_some() {
            self.fob_supply.now = None;
            self.fob_supply.job = None;
            return;
        }
        let key = Key { revision: self.session.revision, bucket: (self.view_t / 10.0).floor() as i64 };
        if self.fob_supply.job.is_some() || self.fob_supply.now.as_ref().is_some_and(|n| n.key == key) {
            return;
        }
        let (grid, layer, marks) = (self.data.grid.clone(), self.data.layer.clone(), self.session.state.marks.clone());
        let (my_team, t) = (self.session.my_team, self.view_t);
        let k = key.clone();
        let job = crate::assets::Job::spawn("fob-supply", ctx, move || Ok(Estimates { list: supply::estimate_fob_supply(&grid, &layer, &marks, my_team, t), key: k }));
        self.fob_supply.job = Some((key, job));
    }

    /// The switch, for the View panel and the Intel panel. Greyed out when no FOB or HAB is marked.
    pub(super) fn fob_supply_toggle(&self, ui: &mut egui::Ui, settings: &mut Settings) {
        let why = self.no_fob_supply_reason();
        let enabled = why.is_none() || settings.show_fob_supply;
        crate::widgets::toggle_row(ui, &mut settings.show_fob_supply, "FOB supply state", enabled, "Whether the trucks of each marked FOB or HAB, ours and the enemy's, are probably getting through, and which emplacements burn ammunition fast. An estimate.", why.unwrap_or(""));
    }

    /// The Intel panel part: the switch and one line per FOB.
    pub(super) fn fob_supply_section(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        self.fob_supply_toggle(ui, settings);
        let dim = |s: String| RichText::new(s).size(11.0).color(style::TEXT_DIM);
        if !settings.show_fob_supply || self.no_fob_supply_reason().is_some() {
            return;
        }
        let Some(n) = &self.fob_supply.now else {
            ui.label(dim("Working out the supply…".into()));
            return;
        };
        let mut go = None;
        for e in &n.list {
            ui.horizontal_wrapped(|ui| {
                let who = if e.ours { "Our" } else { "Enemy" };
                let t = format!("{who} {}  {}", style::grid_ref(e.x, e.y), e.state.label());
                if ui.add(egui::Button::new(RichText::new(t).strong().color(color(e.state))).frame(false)).on_hover_text("Go to this FOB").clicked() {
                    go = Some((e.x, e.y));
                }
            });
            ui.label(dim(Self::fob_supply_detail(e)));
        }
        ui.label(dim("Estimates from simulated trips and the marks, not from seeing trucks or ammunition.".into()));
        if let Some((x, y)) = go {
            self.go_to(x, y);
        }
    }

    /// One line on why a FOB has its state.
    fn fob_supply_detail(e: &FobSupplyEstimate) -> String {
        let mut s = if e.cut_share > 0.0 {
            if e.cut_s > 0.0 {
                format!("~{:.0}% of trips cut for {}.", e.cut_share * 100.0, minutes(e.cut_s))
            } else {
                format!("~{:.0}% of trips cut now.", e.cut_share * 100.0)
            }
        } else {
            "No road cut marked.".to_string()
        };
        if !e.burners.is_empty() {
            let names: Vec<&str> = e.burners.iter().map(|d| d.label()).collect();
            s += &format!(" High ammo use: {}.", names.join(", "));
        }
        s
    }

    /// The lines for the details card of a FOB or HAB mark.
    pub(super) fn fob_supply_card(&self, ui: &mut egui::Ui, id: MarkId) {
        let Some(e) = self.fob_supply_of(id) else { return };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Supply").size(11.0).color(style::TEXT_DIM));
            ui.label(RichText::new(e.state.label()).strong().color(color(e.state))).on_hover_text("An estimate from simulated trips and the marks");
        });
        ui.label(RichText::new(Self::fob_supply_detail(e)).size(11.0).color(style::TEXT_DIM));
    }

    /// Subtle badges beside the FOBs and HABs, in 2D and 3D.
    pub(super) fn draw_fob_supply(&self, painter: &egui::Painter, at: impl Fn(f32, f32) -> Option<Pos2>) {
        let Some(n) = self.fob_supply.now.as_ref().filter(|_| self.fob_supply.on) else { return };
        for e in &n.list {
            if let Some(p) = at(e.x, e.y) {
                let text = if e.burners.is_empty() { e.state.label().to_string() } else { format!("{} · burn", e.state.label()) };
                style::label(painter, p + Vec2::new(0.0, 14.0), Align2::CENTER_TOP, &text, 11.0, color(e.state));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_last_fob_drops_cached_badges_and_job() {
        let (mut l, ctx) = testlive::live();
        Arc::make_mut(&mut l.data.roads).lines.push(vec![(0.0, 0.0), (500.0, 0.0)]);
        l.view_t = 60.0;
        let fob = Mark::new(1, MarkKind::Fob, 400.0, 0.0, 10.0);
        l.session.state.marks.push(fob);

        let key = Key { revision: l.session.revision, bucket: 6 };
        let est = FobSupplyEstimate {
            mark_id: 1,
            x: 400.0,
            y: 0.0,
            ours: false,
            state: SupplyState::Fresh,
            cut_share: 0.0,
            cut_s: 0.0,
            burners: Vec::new(),
        };
        l.fob_supply = FobSupply {
            on: true,
            now: Some(Estimates { key: key.clone(), list: vec![est] }),
            job: Some((key, crate::assets::Job::spawn("test-fob-supply", &ctx, || Ok(Estimates { key: Key { revision: 0, bucket: 0 }, list: Vec::new() })))),
        };

        // Deleting the last FOB or scrubbing before it placed clears cached estimates and drops in-flight job.
        l.session.state.marks.clear();
        l.update_fob_supply(&ctx, true);
        assert!(l.fob_supply.now.is_none());
        assert!(l.fob_supply.job.is_none());
    }

    #[test]
    fn fob_supply_detail_handles_zero_cut_duration() {
        let base = FobSupplyEstimate {
            mark_id: 1,
            x: 0.0,
            y: 0.0,
            ours: true,
            state: SupplyState::Pressured,
            cut_share: 0.5,
            cut_s: 0.0,
            burners: Vec::new(),
        };
        assert_eq!(Live::fob_supply_detail(&base), "~50% of trips cut now.");

        let timed = FobSupplyEstimate { cut_s: 120.0, ..base.clone() };
        assert_eq!(Live::fob_supply_detail(&timed), "~50% of trips cut for 2:00.");

        let uncut = FobSupplyEstimate { cut_share: 0.0, state: SupplyState::Fresh, ..base };
        assert_eq!(Live::fob_supply_detail(&uncut), "No road cut marked.");
    }
}
