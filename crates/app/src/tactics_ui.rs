//! Tactics on screen: the ticket estimate and capture races for a side panel, a card with both
//! Commanders' assets that can be pinned over the map, and the strikes' danger zones on the 2D or 3D map.
//! The numbers come from `squadprob_core::tactics`; every one of them is an estimate.
//!
//! Not wired into the Live screen yet: that needs `live.rs`, `live3d.rs`, `layout.rs` and `store.rs` (a
//! setting to keep the card pinned), which other work owns.

use crate::style;
use egui::{Align2, Color32, Pos2, Rect, RichText, Shape, Stroke};
use squadprob_core::session::fmt_clock;
use squadprob_core::tactics::{AssetPhase, AssetStatus, CommanderAsset, CommanderTracker, DangerZone, DoubleNeutral, Lock, Owner, RaceResult, RaceVerdict, SideTickets, TicketEstimate};

const CARD_W: f32 = 260.0;

/// Our side is blue and the enemy red, always.
fn team_color(team: u8, my_team: u8) -> Color32 {
    if team == my_team { style::FRIEND } else { style::ENEMY }
}

fn owner_text(o: Owner) -> &'static str {
    match o {
        Owner::Friendly => "We",
        Owner::Enemy => "The enemy",
        Owner::Neutral => "Nobody",
    }
}

/// "About 230 left (198 to 262)", and the bleed when there is one.
pub fn ticket_line(s: &SideTickets) -> String {
    let left = s.left().round();
    let mut out = if s.spread >= 0.5 {
        let (lo, hi) = s.range();
        format!("About {left} left ({} to {})", lo.round(), hi.round())
    } else {
        format!("About {left} left")
    };
    if let Some(m) = s.minutes_to_zero().filter(|_| s.bleed_per_min > 0.0) {
        out.push_str(&format!(", bleeding {}/min, out in {} at this rate", s.bleed_per_min, fmt_clock(m * 60.0)));
    }
    out
}

/// Where the change came from, for hover text.
fn ticket_parts(s: &SideTickets) -> String {
    let p = &s.parts;
    let n = |v: f32| if v > 0.0 { format!("+{}", v.round()) } else { format!("{}", v.round()) };
    format!("Flags {}, bleed {}, FOBs {}, vehicles {}, squads {}", n(p.flags), n(p.bleed), n(p.fobs), n(p.vehicles), n(p.squads))
}

/// One line for a capture race.
pub fn race_text(r: &RaceResult) -> String {
    let close = if r.close { ", too close to call" } else { "" };
    match r.verdict {
        RaceVerdict::NoContest => "Nobody heading there".into(),
        RaceVerdict::Holds(o) => format!("{} keep it: nobody else heading there", owner_text(o)),
        RaceVerdict::Takes { side, at } => format!("{} take it in {}{close}", owner_text(side), fmt_clock(at)),
        RaceVerdict::Contested { from, lean } => {
            let lean = match lean {
                Owner::Neutral => "even numbers".to_string(),
                o => format!("{} have more", owner_text(o).to_lowercase()),
            };
            format!("Contested from {} ({lean}){close}", fmt_clock(from))
        }
    }
}

/// One line for the double-neutral race.
pub fn double_neutral_text(d: &DoubleNeutral) -> String {
    let first = match (d.winner, d.friendly_capture_at.or(d.enemy_capture_at)) {
        (_, None) => return "Nobody attacking".into(),
        (Owner::Neutral, _) => "too close to call".to_string(),
        (o, _) if d.margin_s.is_finite() => format!("{} capture first by {}", owner_text(o).to_lowercase(), fmt_clock(d.margin_s)),
        (o, _) => format!("{} capture first", owner_text(o).to_lowercase()),
    };
    if d.double { format!("Double neutral: {first}") } else { format!("No double neutral: {first}") }
}

/// What an asset is doing, in a few words.
pub fn phase_text(st: &AssetStatus) -> String {
    match st.phase {
        AssetPhase::Ready => "Ready".into(),
        AssetPhase::Inbound(s) => format!("Hits in {}", fmt_clock(s.ceil())),
        AssetPhase::Active(s) if st.asset == CommanderAsset::Uav => format!("Up, {} left", fmt_clock(s.ceil())),
        AssetPhase::Active(s) => format!("Firing, {} left", fmt_clock(s.ceil())),
        AssetPhase::Cooling(s) => {
            let why = match st.lock {
                Some(Lock::HeavyPool) => " (shared barrage cooldown)",
                Some(Lock::Rotation) => " (rotation after another strike)",
                Some(Lock::Own) | None => "",
            };
            format!("Ready in {}{why}", fmt_clock(s.ceil()))
        }
    }
}

fn dim(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(11.0).color(style::TEXT_DIM)).selectable(false));
}

/// The ticket estimate and the capture races, for a side panel. `races` pairs a zone name with its race.
pub fn tactics_intel_section(ui: &mut egui::Ui, est: &TicketEstimate, races: &[(String, RaceResult)], double: Option<&DoubleNeutral>) {
    ui.label(RichText::new("Tickets (estimate)").strong()).on_hover_text(
        "From the flags, FOBs, vehicles and squads you logged. Single respawns aren't logged, so the real count is lower.",
    );
    for (name, side, col) in [("Ours", &est.friendly, style::FRIEND_TEXT), ("Enemy", &est.enemy, style::ENEMY_TEXT)] {
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(name).size(12.0).color(col)).selectable(false));
            ui.add(egui::Label::new(RichText::new(ticket_line(side)).size(12.0)).selectable(false)).on_hover_text(ticket_parts(side));
        });
    }
    ui.add_space(4.0);
    ui.label(RichText::new("Capture races (estimate)").strong()).on_hover_text("Straight-line travel times and the base capture rate. More players capture faster in the game.");
    if races.is_empty() && double.is_none() {
        dim(ui, "No squads heading for a contested zone.");
        return;
    }
    for (zone, r) in races {
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Label::new(RichText::new(zone).size(12.0).strong()).selectable(false));
            ui.add(egui::Label::new(RichText::new(race_text(r)).size(12.0)).selectable(false));
        });
    }
    if let Some(d) = double {
        dim(ui, &double_neutral_text(d));
    }
}

/// Both Commanders' assets as a card over the map; drag it anywhere. `x` unpins it.
pub fn commander_hud_card(ctx: &egui::Context, bounds: Rect, tracker: &CommanderTracker, my_team: u8, t: f32, pinned: &mut bool) {
    if !*pinned {
        return;
    }
    let enemy_team = if my_team == 1 { 2 } else { 1 };
    let at = Pos2::new(bounds.right() - CARD_W - 8.0, bounds.top() + 8.0);
    egui::Area::new(egui::Id::unique("commander-card")).order(egui::Order::Middle).default_pos(at).constrain_to(bounds).movable(true).show(ctx, |ui| {
        style::card().inner_margin(8.0).show(ui, |ui| {
            ui.set_width(CARD_W - 16.0);
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new("Commander assets").size(12.0).strong()).selectable(false));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("x").on_hover_text("Unpin").clicked() {
                        *pinned = false;
                    }
                });
            });
            ui.spacing_mut().item_spacing.y = 2.0;
            for (name, team) in [("Ours", my_team), ("Enemy", enemy_team)] {
                ui.add(egui::Label::new(RichText::new(name).size(11.5).color(if team == my_team { style::FRIEND_TEXT } else { style::ENEMY_TEXT })).selectable(false));
                for st in tracker.status(team, t) {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(st.asset.label()).size(11.5)).selectable(false));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let col = match st.phase {
                                AssetPhase::Ready => style::TEXT_DIM,
                                AssetPhase::Inbound(_) | AssetPhase::Active(_) => style::ACTIVE,
                                AssetPhase::Cooling(_) => style::TEXT,
                            };
                            ui.add(egui::Label::new(RichText::new(phase_text(&st)).size(11.0).color(col)).selectable(false));
                        });
                    });
                }
            }
            dim(ui, "Timers start at the logged call: estimates.");
        });
    });
}

/// The danger zones of strikes on their way or firing. `to_screen` maps map metres (x east, y south) to
/// the screen: the 2D map's transform, or the 3D camera's projection onto the ground, which returns None
/// for points behind the camera. A zone with any point off the projection is left out.
pub fn draw_strikes_overlay(painter: &egui::Painter, zones: &[DangerZone], my_team: u8, t: f32, to_screen: impl Fn(f32, f32) -> Option<Pos2>) {
    for z in zones {
        let Some(pts) = z.poly.iter().map(|p| to_screen(p.0, p.1)).collect::<Option<Vec<Pos2>>>() else { continue };
        let col = team_color(z.team, my_team);
        // about to be hit: a lighter fill and a thin edge; being hit: stronger
        let (fill, edge) = if z.inbound { (col.gamma_multiply(0.12), Stroke::new(1.5, col)) } else { (col.gamma_multiply(0.3), Stroke::new(2.5, col)) };
        // circles and strips are convex, and a ground projection keeps them so
        painter.add(Shape::convex_polygon(pts, fill, edge));
        let (cx, cy) = z.centre();
        if let Some(c) = to_screen(cx, cy) {
            let text = if z.inbound { format!("{} in {}", z.asset.label(), fmt_clock((z.hits_at - t).ceil())) } else { format!("{}, {} left", z.asset.label(), fmt_clock((z.ends_at - t).ceil())) };
            style::label(painter, c, Align2::CENTER_CENTER, &text, 11.0, style::TEXT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use squadprob_core::tactics::{double_neutral, CaptureRace};

    #[test]
    fn asset_lines_say_what_holds_them() {
        let mut c = CommanderTracker::default();
        c.call(2, CommanderAsset::Artillery, 100.0, 0.0, 0.0, 0.0);
        let st = |a: CommanderAsset, t: f32| c.status(2, t).into_iter().find(|s| s.asset == a).unwrap();
        assert_eq!(phase_text(&st(CommanderAsset::Artillery, 130.0)), "Hits in 0:30");
        assert_eq!(phase_text(&st(CommanderAsset::Artillery, 200.0)), "Firing, 0:20 left");
        assert_eq!(phase_text(&st(CommanderAsset::CreepingBarrage, 200.0)), "Ready in 28:20 (shared barrage cooldown)");
        assert_eq!(phase_text(&st(CommanderAsset::Cas, 200.0)), "Ready in 13:20 (rotation after another strike)");
        assert_eq!(phase_text(&st(CommanderAsset::Uav, 200.0)), "Ready");
    }

    #[test]
    fn races_and_tickets_read_plainly() {
        let race = CaptureRace { owner: Owner::Neutral, friendly_eta: Some(60.0), enemy_eta: Some(150.0), friendly_players: 6, enemy_players: 9 };
        assert_eq!(race_text(&race.evaluate()), "We take it in 2:00");
        assert_eq!(race_text(&CaptureRace { owner: Owner::Enemy, ..race }.evaluate()), "Contested from 2:30 (the enemy have more)");
        assert_eq!(double_neutral_text(&double_neutral(Some(120.0), Some(150.0))), "Double neutral: we capture first by 0:30");
        let s = SideTickets { start: 240.0, spread: 7.5, bleed_per_min: 1.0, ..Default::default() };
        assert_eq!(ticket_line(&s), "About 240 left (233 to 248), bleeding 1/min, out in 4:00:00 at this rate");
        assert_eq!(ticket_line(&SideTickets { start: 200.0, ..Default::default() }), "About 200 left");
    }
}
