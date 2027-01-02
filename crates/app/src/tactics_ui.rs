//! Tactics on screen: the ticket estimate and capture races for a side panel, a card with both
//! Commanders' assets that can be pinned over the map, and the strikes' danger zones on the 2D or 3D map.
//! The numbers come from `squadprob_core::tactics`; every one of them is an estimate.
//!
//! Not wired into the Live screen yet: that needs `live.rs`, `live3d.rs`, `layout.rs` and `store.rs` (a
//! setting to keep the card pinned), which other work owns.

use crate::style;
use egui::{Align2, Color32, Pos2, Rect, RichText, Shape, Stroke};
use squadprob_core::session::fmt_clock;
use squadprob_core::tactics::{
    AssetPhase, AssetStatus, CommanderAsset, CommanderTracker, DangerZone, DoubleNeutral, EndgameForecast, Lock, Owner, RaceResult, RaceVerdict,
    ScenarioForecast, SideStakes, SideTickets, StakeImpact, TicketEstimate,
};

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

fn span_text(s: &ScenarioForecast, friendly: bool) -> String {
    let (v5, v15, zero) = if friendly {
        (s.horizons[0].friendly_left, s.horizons[2].friendly_left, s.friendly_zero_min)
    } else {
        (s.horizons[0].enemy_left, s.horizons[2].enemy_left, s.enemy_zero_min)
    };
    if let Some(z) = zero.filter(|&z| z <= 15.0) {
        return format!("out ~{}", fmt_clock((z * 60.0).ceil()));
    }
    let (a, b) = (v5.round(), v15.round());
    if (a - b).abs() < 0.5 { format!("{a}") } else { format!("{a}->{b}") }
}

/// Line 1 of the compact forecast strip: 5-15 min Hold vs Flip ticket estimate.
pub fn forecast_projection_line(f: &EndgameForecast) -> String {
    let hold_mercy = if f.hold.mercy_bleed { ", mercy bleed" } else { "" };
    let hold = format!("Hold: us {}, enemy {}{hold_mercy}", span_text(&f.hold, true), span_text(&f.hold, false));
    match &f.flip {
        Some(fl) => {
            let eta = fl.flip_at_min.map(|m| format!(" in ~{}", fmt_clock((m * 60.0).ceil()))).unwrap_or_default();
            let mercy = if fl.mercy_bleed { ", mercy bleed" } else { "" };
            format!("5-15m estimate · {hold} · Flip{eta}: us {}, enemy {}{mercy}", span_text(fl, true), span_text(fl, false))
        }
        None => format!("5-15m estimate · {hold}"),
    }
}

fn side_stake_text(s: &SideStakes) -> String {
    let mut parts = Vec::new();
    if s.heavy_vehicles > 0 {
        parts.push(format!("{} heavy", s.heavy_vehicles));
    }
    let r = s.total_radios();
    if r > 0 {
        parts.push(if r == 1 { "1 FOB".to_string() } else { format!("{r} FOBs") });
    }
    if parts.is_empty() {
        "0 tix".to_string()
    } else {
        format!("{} (~{:.0} tix)", parts.join(" + "), s.total_tickets())
    }
}

/// Line 2 of the compact forecast strip: active heavy vehicles + standing radios at stake on the field.
pub fn forecast_stakes_line(f: &EndgameForecast) -> String {
    let enemy_combo = f.enemy_stakes.one_heavy_plus_fob_tickets();
    let friendly_combo = f.friendly_stakes.one_heavy_plus_fob_tickets();
    let note = if enemy_combo > 0.0 && f.stake_impact(true, enemy_combo) == StakeImpact::EndsMatchNow {
        format!(" · 1 heavy+FOB (~{enemy_combo:.0}) ends match")
    } else if f.enemy_stakes.total_tickets() > 0.0 && f.stake_impact(true, f.enemy_stakes.total_tickets()) == StakeImpact::EndsMatchNow {
        " · clearing enemy stakes ends match".to_string()
    } else if enemy_combo > 0.0 && f.stake_impact(true, enemy_combo) == StakeImpact::ShiftsOutcome {
        format!(" · 1 heavy+FOB (~{enemy_combo:.0}) shifts outcome")
    } else if friendly_combo > 0.0 && f.stake_impact(false, friendly_combo) == StakeImpact::EndsMatchNow {
        format!(" · losing 1 heavy+FOB (~{friendly_combo:.0}) ends match")
    } else if friendly_combo > 0.0 && f.stake_impact(false, friendly_combo) == StakeImpact::ShiftsOutcome {
        format!(" · losing 1 heavy+FOB (~{friendly_combo:.0}) shifts outcome")
    } else {
        String::new()
    };
    format!("Field stakes (estimate): enemy {} · ours {}{note}", side_stake_text(&f.enemy_stakes), side_stake_text(&f.friendly_stakes))
}

fn scenario_hover(s: &ScenarioForecast) -> String {
    let hs: Vec<String> = s
        .horizons
        .iter()
        .map(|h| format!("{:.0}m: us {:.0}, enemy {:.0}", h.minutes, h.friendly_left, h.enemy_left))
        .collect();
    let mut extras = Vec::new();
    if let Some(m) = s.flip_at_min {
        let src = if s.eta_from_race { "capture race ETA" } else { "base cap rate" };
        extras.push(format!("flip in ~{} ({src})", fmt_clock((m * 60.0).ceil())));
    }
    if s.mercy_bleed {
        extras.push("mercy bleed active (estimate)".into());
    }
    if extras.is_empty() {
        format!("{}: {}", s.label, hs.join(" · "))
    } else {
        format!("{} ({}): {}", s.label, extras.join(", "), hs.join(" · "))
    }
}

fn stake_hover(label: &str, s: &SideStakes) -> String {
    let veh = match &s.top_vehicle {
        Some((name, tk)) => format!("{} heavy ({} spotted; top {name} ~{tk:.0} tix)", s.heavy_vehicles, s.heavy_seen),
        None => "0 heavy vehicles".to_string(),
    };
    let fob = if s.inferred_radios > 0 {
        format!("{} marked + {} inferred FOBs (~{:.0} tix)", s.radios, s.inferred_radios, s.radio_tickets)
    } else {
        format!("{} FOBs (~{:.0} tix)", s.radios, s.radio_tickets)
    };
    format!("{label}: {veh}, {fob}")
}

/// Hover tooltip detailing the 5, 10 and 15 minute estimates and field stakes.
pub fn forecast_hover_text(f: &EndgameForecast) -> String {
    let mut lines = Vec::new();
    let flag_hdr = match &f.active_flag {
        Some(name) => format!("Active flag: {name} · Flags: ours {} vs enemy {} (estimate)", f.ours_flags, f.enemy_flags),
        None => format!("Flags: ours {} vs enemy {} (estimate)", f.ours_flags, f.enemy_flags),
    };
    lines.push(flag_hdr);
    lines.push(scenario_hover(&f.hold));
    if let Some(fl) = &f.flip {
        lines.push(scenario_hover(fl));
    }
    lines.push(stake_hover("Enemy stakes", &f.enemy_stakes));
    lines.push(stake_hover("Friendly stakes", &f.friendly_stakes));
    lines.push("All figures are estimates from logged flags, vehicles and FOBs; single respawns aren't logged.".into());
    lines.join("\n")
}

/// Compact 2-line endgame forecast strip over the map (shown in CMD and SL Tactical Lenses).
pub fn forecast_hud_strip(ctx: &egui::Context, at: Pos2, bounds: Rect, f: &EndgameForecast) {
    let line1 = forecast_projection_line(f);
    let line2 = forecast_stakes_line(f);
    let tip = forecast_hover_text(f);
    egui::Area::new(egui::Id::unique("forecast-strip")).order(egui::Order::Middle).fixed_pos(at).constrain_to(bounds).show(ctx, |ui| {
        style::card().inner_margin(egui::Margin { left: 8, right: 8, top: 5, bottom: 5 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(egui::Label::new(RichText::new(line1).size(11.5).color(style::TEXT)).selectable(false)).on_hover_text(&tip);
            ui.add(egui::Label::new(RichText::new(line2).size(11.0).color(style::TEXT_DIM)).selectable(false)).on_hover_text(&tip);
        });
    });
}

/// Detailed 5-15 minute endgame forecast and field stakes for the Intel drawer.
pub fn forecast_intel_section(ui: &mut egui::Ui, f: &EndgameForecast) {
    ui.add_space(4.0);
    let tip = forecast_hover_text(f);
    ui.label(RichText::new("Endgame forecast (estimate)").strong()).on_hover_text(&tip);
    ui.add(egui::Label::new(RichText::new(forecast_projection_line(f)).size(11.5)).selectable(false)).on_hover_text(&tip);
    ui.add(egui::Label::new(RichText::new(forecast_stakes_line(f)).size(11.5).color(style::TEXT_DIM)).selectable(false)).on_hover_text(&tip);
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

    #[test]
    fn forecast_strip_lines_label_estimates_plainly() {
        use squadprob_core::rules::Config;
        use squadprob_core::session::{FlagEvent, FlagState, Mark, MarkKind, Session};
        use squadprob_core::tactics::{ActiveFlagInput, CaptureRace, ForecastInputs, TicketInputs};

        let mut s = Session::new("t".into(), "L", "v", 1, [None, None], 0);
        s.state.flag_events = vec![
            FlagEvent { t: 0.0, key: "A/A".into(), state: FlagState::Ours },
            FlagEvent { t: 0.0, key: "B/B".into(), state: FlagState::Ours },
            FlagEvent { t: 0.0, key: "C/C".into(), state: FlagState::Theirs },
        ];
        s.state.marks = vec![
            Mark { vclass: Some("MBT".into()), ..Mark::new(1, MarkKind::Vehicle, 500.0, 500.0, 10.0) },
            Mark::new(2, MarkKind::Fob, 600.0, 600.0, 20.0),
        ];
        let cfg = Config::default();
        // Enemy starts at 40 -> 30 left after 10 min bleed; 1 MBT (15) + 1 FOB (20) = 35 ends match now.
        let fc = EndgameForecast::compute(
            &ForecastInputs {
                tickets: TicketInputs { session: &s, layer: None, rosters: [&[], &[]], start: [200.0, 40.0], bleeds: true },
                active_flag: Some(ActiveFlagInput {
                    name: "C".into(),
                    owner: Owner::Enemy,
                    race: Some(CaptureRace { owner: Owner::Enemy, friendly_eta: Some(60.0), enemy_eta: None, friendly_players: 6, enemy_players: 0 }),
                }),
                cfg: &cfg,
            },
            600.0,
        );
        let l1 = forecast_projection_line(&fc);
        let l2 = forecast_stakes_line(&fc);
        assert!(l1.contains("5-15m estimate") && l1.contains("Hold:") && l1.contains("Flip in ~3:00:") && l1.contains("mercy bleed"), "{l1}");
        assert!(l2.contains("Field stakes (estimate)") && l2.contains("1 heavy + 1 FOB (~35 tix)") && l2.contains("ends match"), "{l2}");
    }
}
