//! Drawing for `squadprob_core::fob_advisor`: dashed weapon-reach (WEZ) rings round marked enemies
//! (red), hazard-striped HAB overrun rings, and the FOB advisor's spots for our next radio (cyan
//! double rings with a radio-tower badge), plus the advisor's panel.
//!
//! Each kind of circle has its own shape, stroke and labelled prefix, so none reads as another
//! (#424): WEZ rings are long red dashes tagged "WEZ · TOW 1500 m", overrun rings are concentric
//! amber and crimson rings with diagonal ticks and a "Proxy 65%" badge, advisor spots are solid cyan
//! double rings labelled "FOB #1 · 82%".
//!
//! Every helper takes a world-to-screen closure, `at(x, y)` in map metres to a screen point or None
//! where the point can't be shown (behind the 3D camera, say), so the same drawing serves the 2D map
//! and the 3D view.

use crate::style;
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Shape, Stroke, Vec2};
use squadprob_core::emplacement::FOB_RADIUS;
use squadprob_core::fob_advisor::{
    Advice, HabProxyRisk, RallyBurnRisk, RallyPocket, ThreatKind, ThreatRing, MAIN_CLEARANCE_M, OVERRUN_FAR_M, OVERRUN_NEAR_M, OVERRUN_RECOVERY_S, RALLY_BURN_RADIUS_M,
    REACH_BEST,
};

/// Our advisor's spots: cyan, apart from the darker blue of our marks.
pub const ADVISOR: Color32 = Color32::from_rgb(64, 200, 235);
/// The outer (80 m) overrun ring.
pub const HAZARD_AMBER: Color32 = Color32::from_rgb(255, 170, 30);
/// The inner (20 m) overrun ring.
pub const HAZARD_CRIMSON: Color32 = Color32::from_rgb(205, 28, 64);
/// Points round a ring: enough to look round on a big one.
const RING_SEGMENTS: usize = 96;
/// The advisor's inner ring, as a share of the 150 m build ring.
const ADVISOR_INNER: f32 = 0.88;
/// Diagonal ticks round the outer overrun ring.
const HAZARD_TICKS: usize = 12;

/// A circle in map metres as the screen runs `at` can show. Several runs where parts are hidden, one
/// closed run when all of it shows.
pub fn ring_runs(c: (f32, f32), r: f32, at: &impl Fn(f32, f32) -> Option<Pos2>) -> Vec<Vec<Pos2>> {
    let pts: Vec<(f32, f32)> = (0..RING_SEGMENTS)
        .map(|k| {
            let a = k as f32 / RING_SEGMENTS as f32 * std::f32::consts::TAU;
            (c.0 + r * a.cos(), c.1 + r * a.sin())
        })
        .collect();
    outline_runs(&pts, at)
}

/// A closed outline in map metres as screen runs (see `ring_runs`).
pub fn outline_runs(pts: &[(f32, f32)], at: &impl Fn(f32, f32) -> Option<Pos2>) -> Vec<Vec<Pos2>> {
    let screen: Vec<Option<Pos2>> = pts.iter().map(|p| at(p.0, p.1)).collect();
    if screen.is_empty() {
        return Vec::new();
    }
    if screen.iter().all(|p| p.is_some()) {
        let mut run: Vec<Pos2> = screen.iter().flatten().copied().collect();
        run.push(run[0]);
        return vec![run];
    }
    // start just after a hidden point, so a run that wraps round the end stays one run
    let start = screen.iter().position(|p| p.is_none()).unwrap_or(0);
    let mut out: Vec<Vec<Pos2>> = Vec::new();
    let mut run: Vec<Pos2> = Vec::new();
    for k in 1..=screen.len() {
        match screen[(start + k) % screen.len()] {
            Some(p) => run.push(p),
            None => {
                if run.len() > 1 {
                    out.push(std::mem::take(&mut run));
                }
                run.clear();
            }
        }
    }
    if run.len() > 1 {
        out.push(run);
    }
    out
}

fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// The top of a ring: its north edge when that shows, else the highest point on show.
fn top_of(runs: &[Vec<Pos2>], north: Option<Pos2>) -> Option<Pos2> {
    north.or_else(|| runs.iter().flatten().copied().min_by(|a, b| a.y.total_cmp(&b.y)))
}

/// Dashed runs with a dark halo.
fn dashed_runs(painter: &egui::Painter, runs: &[Vec<Pos2>], col: Color32, width: f32, dash: f32, gap: f32) {
    for run in runs {
        painter.extend(Shape::dashed_line(run, Stroke::new(width + 2.0, Color32::from_black_alpha(140)), dash, gap));
        painter.extend(Shape::dashed_line(run, Stroke::new(width, col), dash, gap));
    }
}

/// Solid runs with a dark halo.
fn solid_runs(painter: &egui::Painter, runs: Vec<Vec<Pos2>>, col: Color32, width: f32) {
    for run in runs {
        painter.add(Shape::line(run.clone(), Stroke::new(width + 2.0, Color32::from_black_alpha(160))));
        painter.add(Shape::line(run, Stroke::new(width, col)));
    }
}

/// One ATAK-style dashed ring with a dark halo, and its label on the ring's north edge (or the highest
/// point on show when north is hidden).
fn dashed(painter: &egui::Painter, runs: &[Vec<Pos2>], north: Option<Pos2>, col: Color32, width: f32, label: Option<&str>) {
    dashed_runs(painter, runs, col, width, 9.0, 6.0);
    let Some(text) = label else { return };
    if let Some(p) = top_of(runs, north) {
        style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, text, 11.5, col);
    }
}

/// A rounded text badge anchored at `p`: white text on `fill`, framed in `stroke`. Returns its frame.
pub fn text_badge(painter: &egui::Painter, p: Pos2, anchor: Align2, text: &str, fill: Color32, stroke: Color32) -> Rect {
    let galley = painter.layout_no_wrap(text.to_string(), FontId::proportional(11.0), Color32::WHITE);
    let pad = Vec2::new(5.0, 2.0);
    let rect = anchor.anchor_size(p, galley.size() + pad * 2.0);
    painter.rect_filled(rect, 3.0, fill);
    painter.rect_stroke(rect, 3.0, Stroke::new(1.2, stroke), egui::StrokeKind::Inside);
    painter.galley(rect.min + pad, galley, Color32::WHITE);
    rect
}

/// A square badge with a radio mast in it: our FOB radio. `s` is the half-size in points.
pub fn tower_badge(painter: &egui::Painter, p: Pos2, s: f32, col: Color32) {
    let r = Rect::from_center_size(p, Vec2::splat(s * 2.0));
    painter.rect_filled(r, 2.0, with_alpha(style::FRIEND_DARK, 230));
    painter.rect_stroke(r, 2.0, Stroke::new(1.6, col), egui::StrokeKind::Outside);
    let v = |x: f32, y: f32| p + Vec2::new(x * s, y * s);
    let mast = Stroke::new(1.4, Color32::WHITE);
    painter.line_segment([v(0.0, 0.7), v(0.0, -0.5)], mast);
    painter.line_segment([v(0.0, -0.1), v(-0.45, 0.7)], mast);
    painter.line_segment([v(0.0, -0.1), v(0.45, 0.7)], mast);
    painter.circle_filled(v(0.0, -0.6), s * 0.17, Color32::WHITE);
    // short radio waves either side of the top
    painter.line_segment([v(-0.35, -0.85), v(-0.55, -0.55)], Stroke::new(1.0, col));
    painter.line_segment([v(0.35, -0.85), v(0.55, -0.55)], Stroke::new(1.0, col));
}

/// An upward triangle: an enemy FOB estimate. `s` is the half-size in points.
pub fn triangle_badge(painter: &egui::Painter, p: Pos2, s: f32, col: Color32) {
    let pts = vec![p + Vec2::new(0.0, -s * 1.1), p + Vec2::new(s, s * 0.8), p + Vec2::new(-s, s * 0.8)];
    painter.add(Shape::convex_polygon(pts, col, Stroke::new(1.5, Color32::from_black_alpha(220))));
    painter.circle_filled(p + Vec2::new(0.0, s * 0.2), s * 0.22, Color32::from_black_alpha(200));
}

/// A weapon ring's tag, "WEZ · TOW 1500 m"; the rule rings (HAB radio, rally burn, FOB spacing) keep
/// their own words, as they are not weapon reach.
pub fn wez_label(r: &ThreatRing) -> String {
    if r.kind.is_weapon() { format!("WEZ · {}", r.label) } else { r.label.clone() }
}

/// A HAB's overrun badge, "Proxy 65%".
pub fn proxy_label(p: f32) -> String {
    format!("Proxy {}%", pct(p))
}

/// An advisor spot's label, "FOB #1 · 82%", never a bare number.
pub fn fob_spot_label(n: usize, score: f32) -> String {
    format!("FOB #{} · {}%", n + 1, pct(score))
}

/// Weapon reach (TOW, mortar, tank and IFV fire) as long red dashes tagged "WEZ" with the weapon and
/// range; the reach of a spawn's rule (HAB radio, rally burn, FOB spacing) as fainter red dots. A tank
/// or IFV ring follows what it can see once the 3D surface has loaded.
pub fn draw_threat_rings(painter: &egui::Painter, rings: &[ThreatRing], at: impl Fn(f32, f32) -> Option<Pos2>) {
    for r in rings {
        let runs = match &r.outline {
            Some(o) => outline_runs(o, &at),
            None => ring_runs((r.x, r.y), r.radius, &at),
        };
        if runs.is_empty() {
            continue;
        }
        // a sight-clipped outline has no fixed north edge: label its highest point
        let north = if r.outline.is_some() { None } else { at(r.x, r.y - r.radius) };
        if r.kind.is_weapon() {
            dashed_runs(painter, &runs, style::ENEMY, 2.5, 14.0, 6.0);
            if matches!(r.kind, ThreatKind::DirectFire | ThreatKind::Tow) && r.outline.is_some() {
                // the full reach, faint, so the clipped part still reads as in range on open ground
                dashed_runs(painter, &ring_runs((r.x, r.y), r.radius, &at), with_alpha(style::ENEMY, 60), 1.0, 14.0, 6.0);
            }
            if let Some(p) = top_of(&runs, north) {
                text_badge(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &wez_label(r), with_alpha(style::ENEMY_DARK, 225), style::ENEMY);
            }
        } else {
            let col = with_alpha(style::ENEMY, 170);
            for run in &runs {
                painter.extend(Shape::dotted_line(run, Color32::from_black_alpha(120), 6.0, 2.0));
                painter.extend(Shape::dotted_line(run, col, 6.0, 1.2));
            }
            if let Some(p) = top_of(&runs, north) {
                style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &wez_label(r), 11.0, style::ENEMY_TEXT);
            }
        }
    }
}

/// Short slashes across a ring, 45 degrees off the radius, like hazard tape.
fn hazard_ticks(painter: &egui::Painter, c: (f32, f32), r: f32, col: Color32, at: &impl Fn(f32, f32) -> Option<Pos2>) {
    let half = r * 0.12;
    for k in 0..HAZARD_TICKS {
        let a = k as f32 / HAZARD_TICKS as f32 * std::f32::consts::TAU;
        let (ux, uy) = (a.cos(), a.sin());
        // the radius turned by 45 degrees
        let (dx, dy) = ((ux - uy) * std::f32::consts::FRAC_1_SQRT_2, (uy + ux) * std::f32::consts::FRAC_1_SQRT_2);
        let (px, py) = (c.0 + ux * r, c.1 + uy * r);
        if let (Some(p), Some(q)) = (at(px - dx * half, py - dy * half), at(px + dx * half, py + dy * half)) {
            painter.line_segment([p, q], Stroke::new(3.5, Color32::from_black_alpha(150)));
            painter.line_segment([p, q], Stroke::new(2.0, col));
        }
    }
}

/// The overrun rule's 20 m (crimson) and 80 m (amber, hazard-ticked) rings round each HAB, with a
/// "Proxy 65%" badge on the north edge. The badge is filled in the HAB's side, ours blue and theirs
/// red; the bolder the rings, the likelier the overrun.
pub fn draw_hab_proxy_rings(painter: &egui::Painter, risks: &[HabProxyRisk], at: impl Fn(f32, f32) -> Option<Pos2>) {
    for h in risks {
        let p = h.proxy_probability.clamp(0.0, 1.0);
        let a = (90.0 + 165.0 * p) as u8;
        let (amber, crimson) = (with_alpha(HAZARD_AMBER, a), with_alpha(HAZARD_CRIMSON, a));
        solid_runs(painter, ring_runs((h.x, h.y), OVERRUN_NEAR_M, &at), crimson, 2.0);
        let far = ring_runs((h.x, h.y), OVERRUN_FAR_M, &at);
        let top = top_of(&far, at(h.x, h.y - OVERRUN_FAR_M));
        solid_runs(painter, far, amber, 1.6);
        hazard_ticks(painter, (h.x, h.y), OVERRUN_FAR_M, amber, &at);
        if let Some(t) = top {
            let fill = if h.friendly { style::FRIEND_DARK } else { style::ENEMY_DARK };
            let edge = if p >= 0.5 { HAZARD_CRIMSON } else { HAZARD_AMBER };
            text_badge(painter, t - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &proxy_label(p), with_alpha(fill, 230), edge);
        }
    }
}

/// The advisor's spots for our next radio, numbered best first: a solid cyan double ring at the
/// radio's 150 m build reach, a radio-tower badge in the middle and "FOB #1 · 82%" under it. Our FOBs'
/// exclusion circles are dashed blue. `selected` is drawn bolder.
pub fn draw_fob_advisor_spots(painter: &egui::Painter, advice: &Advice, selected: Option<usize>, at: impl Fn(f32, f32) -> Option<Pos2>) {
    for &(x, y, r) in &advice.exclusions {
        dashed(painter, &ring_runs((x, y), r, &at), at(x, y - r), with_alpha(style::FRIEND_TEXT, 120), 1.0, Some(&format!("No radio {r:.0} m")));
    }
    for (n, s) in advice.spots.iter().enumerate() {
        let on = selected == Some(n);
        let col = if on { ADVISOR } else { with_alpha(ADVISOR, 210) };
        solid_runs(painter, ring_runs((s.x, s.y), FOB_RADIUS, &at), with_alpha(ADVISOR, if on { 230 } else { 160 }), if on { 2.2 } else { 1.6 });
        solid_runs(painter, ring_runs((s.x, s.y), FOB_RADIUS * ADVISOR_INNER, &at), with_alpha(style::FRIEND_TEXT, if on { 190 } else { 120 }), 1.0);
        let Some(p) = at(s.x, s.y) else { continue };
        let half = if on { 9.0 } else { 7.5 };
        tower_badge(painter, p, half, col);
        style::label(painter, p + Vec2::new(0.0, half + 3.0), Align2::CENTER_TOP, &fob_spot_label(n, s.score), 11.5, col);
    }
}

/// Pockets for our next rally: green, apart from the cyan FOB spots.
const POCKET: Color32 = Color32::from_rgb(120, 220, 120);

/// "Burn 35%" for the badge on a rally's ring.
pub fn burn_label(p: f32) -> String {
    format!("Burn {}%", pct(p))
}

/// Our rallies' 30 m burn rings with a risk badge (amber from 15%, crimson from 50%), and the
/// concealed pockets for the next rally, numbered best first. Estimates.
pub fn draw_rally_advisor(painter: &egui::Painter, risks: &[RallyBurnRisk], pockets: &[RallyPocket], at: impl Fn(f32, f32) -> Option<Pos2>) {
    for r in risks {
        let p = r.burn_probability;
        let col = if p >= 0.5 { HAZARD_CRIMSON } else if p >= 0.15 { HAZARD_AMBER } else { with_alpha(style::FRIEND_TEXT, 200) };
        dashed(painter, &ring_runs((r.x, r.y), RALLY_BURN_RADIUS_M, &at), at(r.x, r.y - RALLY_BURN_RADIUS_M), col, 1.6, None);
        if let Some(c) = at(r.x, r.y - RALLY_BURN_RADIUS_M) {
            text_badge(painter, c - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &burn_label(p), with_alpha(style::FRIEND_DARK, 230), col);
        }
    }
    for (n, s) in pockets.iter().enumerate() {
        solid_runs(painter, ring_runs((s.x, s.y), RALLY_BURN_RADIUS_M, &at), with_alpha(POCKET, 170), 1.4);
        let Some(p) = at(s.x, s.y) else { continue };
        painter.circle_filled(p, 4.0, POCKET);
        style::label(painter, p + Vec2::new(0.0, 7.0), Align2::CENTER_TOP, &format!("Pocket #{} · {}%", n + 1, pct(s.score)), 11.5, POCKET);
    }
}

/// The rally part of the Intel panel: burn risk per rally and the best hidden pockets. Returns where
/// to go when a row is clicked.
pub fn rally_advisor_section(ui: &mut egui::Ui, risks: &[RallyBurnRisk], pockets: &[RallyPocket], busy: bool) -> Option<(f32, f32)> {
    let dim = |s: String| RichText::new(s).size(11.0).color(style::TEXT_DIM);
    let mut go = None;
    if risks.is_empty() && pockets.is_empty() {
        ui.label(dim(if busy { "Working out rally spots…".into() } else { "Place a friendly rally or mark the flags to see rally advice".into() }));
        return None;
    }
    for r in risks {
        let t = format!("Our rally {}  {}", style::grid_ref(r.x, r.y), burn_label(r.burn_probability));
        if ui.add(egui::Button::new(RichText::new(t).strong().color(style::FRIEND_TEXT)).frame(false)).on_hover_text("Go to this rally").clicked() {
            go = Some((r.x, r.y));
        }
        ui.label(dim(format!("{} · about {:.1} enemies within {RALLY_BURN_RADIUS_M:.0} m, {:.0} marked walking in", r.status_label, r.expected_enemies, r.contacts)));
    }
    for (n, s) in pockets.iter().enumerate() {
        let t = format!("Pocket #{}  {}  {}%", n + 1, style::grid_ref(s.x, s.y), pct(s.score));
        if ui.add(egui::Button::new(RichText::new(t).strong().color(POCKET)).frame(false)).on_hover_text("Go to this spot").clicked() {
            go = Some((s.x, s.y));
        }
        ui.label(dim(s.summary.clone())).on_hover_text(format!(
            "Cover {} · few enemies {} · off the roads {} · quick sprint back {} (out of 100)",
            pct(s.concealment),
            pct(s.low_enemy),
            pct(s.road),
            pct(s.sprint)
        ));
    }
    ui.label(dim(format!("Estimates. An enemy within {RALLY_BURN_RADIUS_M:.0} m burns a rally. Pockets are 120 to 300 m from the flags in play.")));
    go
}

fn pct(v: f32) -> String {
    format!("{:.0}", (v * 100.0).clamp(0.0, 100.0))
}

/// The advisor's part of a side panel: the best spots for our next radio and every HAB's overrun
/// estimate. `busy` while the advice is being worked out. Returns where to go when a row is clicked.
pub fn fob_advisor_section(ui: &mut egui::Ui, advice: Option<&Advice>, risks: &[HabProxyRisk], busy: bool) -> Option<(f32, f32)> {
    let dim = |s: String| RichText::new(s).size(11.0).color(style::TEXT_DIM);
    let mut go = None;
    ui.label(RichText::new("Our next FOB").strong());
    match advice {
        None if busy => {
            ui.label(dim("Working out where our next FOB could go…".into()));
        }
        None => {
            ui.label(dim("Mark the flags to get advice on our next FOB".into()));
        }
        Some(a) if a.spots.is_empty() => {
            ui.label(dim(if a.tried == 0 {
                "No objective to support: mark the flags first".into()
            } else {
                format!("No allowed spot near the objective ({} tried)", a.tried)
            }));
        }
        Some(a) => {
            for (n, s) in a.spots.iter().enumerate() {
                let t = format!("FOB #{} ({})  {}  {}%", n + 1, s.role.label(), style::grid_ref(s.x, s.y), pct(s.score));
                if ui.add(egui::Button::new(RichText::new(t).strong().color(ADVISOR)).frame(false)).on_hover_text("Go to this spot").clicked() {
                    go = Some((s.x, s.y));
                }
                ui.label(dim(s.summary.clone())).on_hover_text(format!(
                    "Cover {} · road {} · reach {} · side {} · few enemies {} (out of 100)",
                    pct(s.concealment),
                    pct(s.road),
                    pct(s.reach),
                    pct(s.flank),
                    pct(s.low_enemy)
                ));
            }
            ui.label(dim(format!(
                "Estimates. Only spots Squad allows: away from our FOBs, {MAIN_CLEARANCE_M:.0} m from a main, not in water or a no-deploy zone. Best {:.0} to {:.0} m from the flag.",
                REACH_BEST.0, REACH_BEST.1
            )));
        }
    }
    if !risks.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new("HAB overrun").strong());
        for h in risks {
            let (whose, col) = if h.friendly { ("Our HAB", style::FRIEND_TEXT) } else { ("Enemy HAB", style::ENEMY_TEXT) };
            let t = format!("{whose} {}  {}", style::grid_ref(h.x, h.y), proxy_label(h.proxy_probability));
            if ui.add(egui::Button::new(RichText::new(t).strong().color(col)).frame(false)).on_hover_text("Go to this HAB").clicked() {
                go = Some((h.x, h.y));
            }
            let who = if h.friendly { "enemies" } else { "of our soldiers" };
            ui.label(dim(format!(
                "{} · about {:.1} {who} within 20 m, {:.1} within 80 m",
                h.status_label, h.expected_enemies_20m, h.expected_enemies_80m
            )));
        }
        ui.label(dim(format!(
            "Estimates. Overrun takes 2 enemies within 20 m, up to 8 within 80 m; it spawns again {OVERRUN_RECOVERY_S:.0} s after they leave."
        )));
    }
    go
}

#[cfg(test)]
mod tests {
    use super::*;
    use squadprob_core::fob_advisor::FriendlyFobCandidate;

    #[test]
    fn a_ring_in_full_view_is_one_closed_run() {
        let at = |x: f32, y: f32| Some(Pos2::new(x, y));
        let runs = ring_runs((100.0, 100.0), 50.0, &at);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len(), RING_SEGMENTS + 1);
        assert_eq!(runs[0].first(), runs[0].last());
        for p in &runs[0] {
            assert!(((p.x - 100.0).hypot(p.y - 100.0) - 50.0).abs() < 1e-3);
        }
    }

    #[test]
    fn hidden_parts_split_the_ring() {
        // the west half is behind the camera
        let at = |x: f32, y: f32| (x >= 100.0).then(|| Pos2::new(x, y));
        let runs = ring_runs((100.0, 100.0), 50.0, &at);
        assert_eq!(runs.len(), 1);
        assert!(runs[0].iter().all(|p| p.x >= 100.0));
        // a band through the middle leaves the north and south arcs apart
        let at = |x: f32, y: f32| (!(90.0..110.0).contains(&y)).then(|| Pos2::new(x, y));
        let runs = ring_runs((100.0, 100.0), 50.0, &at);
        assert_eq!(runs.len(), 2);
        assert!(ring_runs((100.0, 100.0), 50.0, &|_, _| None).is_empty());
    }

    fn ring(kind: ThreatKind, label: &str) -> ThreatRing {
        ThreatRing { mark_id: 1, kind, x: 500.0, y: 500.0, radius: 300.0, label: label.into(), outline: None }
    }

    fn hab(friendly: bool, p: f32) -> HabProxyRisk {
        HabProxyRisk {
            hab_id: 2,
            friendly,
            x: 300.0,
            y: 300.0,
            expected_enemies_20m: 1.0,
            expected_enemies_50m: 2.0,
            expected_enemies_80m: 3.0,
            proxy_probability: p,
            status_label: "At risk".into(),
        }
    }

    fn advice() -> Advice {
        let spot = FriendlyFobCandidate {
            x: 800.0,
            y: 700.0,
            score: 0.82,
            concealment: 0.5,
            road: 0.5,
            reach: 0.5,
            low_enemy: 0.5,
            flank: 0.8,
            role: squadprob_core::fob_advisor::ObjectiveRole::Attack,
            objective: "B".into(),
            objective_m: 450.0,
            road_m: None,
            enemies: None,
            summary: "Attack FOB, 450 m from B, good cover".into(),
        };
        Advice { spots: vec![spot.clone(), FriendlyFobCandidate { score: 0.6, ..spot }], exclusions: vec![(200.0, 200.0, 400.0)], tried: 10, allowed: 4 }
    }

    #[test]
    fn every_circle_says_what_it_is() {
        // weapon reach carries the WEZ tag and the core's weapon and range
        assert_eq!(wez_label(&ring(ThreatKind::Tow, "TOW 1500 m")), "WEZ · TOW 1500 m");
        assert_eq!(wez_label(&ring(ThreatKind::DirectFire, "MBT 1200 m")), "WEZ · MBT 1200 m");
        // a spawn's rule is not weapon reach
        assert_eq!(wez_label(&ring(ThreatKind::RallyBurn, "Burn 30 m")), "Burn 30 m");
        assert_eq!(proxy_label(0.654), "Proxy 65%");
        assert_eq!(proxy_label(1.7), "Proxy 100%");
        assert_eq!(fob_spot_label(0, 0.82), "FOB #1 · 82%");
        assert_eq!(fob_spot_label(2, 0.4), "FOB #3 · 40%");
    }

    #[test]
    fn the_hazard_and_advisor_colours_stay_apart_from_the_sides() {
        // advisor cyan is not our marks' blue, the hazard rings are neither side's colour
        for c in [ADVISOR, HAZARD_AMBER, HAZARD_CRIMSON] {
            assert!(c != style::FRIEND && c != style::ENEMY && c != style::FRIEND_TEXT, "{c:?}");
        }
        assert!(HAZARD_AMBER.g() > HAZARD_CRIMSON.g() + 100);
    }

    #[test]
    fn drawing_every_kind_in_2d_and_3d_does_not_panic() {
        let ctx = egui::Context::default();
        let mut clipped = ring(ThreatKind::DirectFire, "IFV 800 m");
        clipped.outline = Some(vec![(500.0, 300.0), (700.0, 500.0), (500.0, 700.0), (300.0, 500.0)]);
        let rings = vec![ring(ThreatKind::Tow, "TOW 1500 m"), ring(ThreatKind::HabRadio, "Radio within 150 m"), clipped];
        let risks = vec![hab(true, 0.2), hab(false, 0.8)];
        let adv = advice();
        ctx.run_ui(Default::default(), |ui| {
            let p = ui.painter();
            let flat = |x: f32, y: f32| Some(Pos2::new(x * 0.5, y * 0.5));
            let half = |x: f32, y: f32| (x > 400.0).then(|| Pos2::new(x * 0.5, y * 0.5));
            let views: [&dyn Fn(f32, f32) -> Option<Pos2>; 2] = [&flat, &half];
            for at in views {
                draw_threat_rings(p, &rings, at);
                draw_hab_proxy_rings(p, &risks, at);
                draw_fob_advisor_spots(p, &adv, Some(0), at);
            }
            let r = text_badge(p, Pos2::new(100.0, 100.0), Align2::CENTER_BOTTOM, "Proxy 65%", style::ENEMY_DARK, HAZARD_CRIMSON);
            assert!(r.width() > 20.0 && (r.bottom() - 100.0).abs() < 1e-3 && (r.center().x - 100.0).abs() < 1e-3, "{r:?}");
        }).textures_delta.clear();
    }

    #[test]
    fn the_panel_goes_to_a_spot_only_when_clicked() {
        let ctx = egui::Context::default();
        let adv = advice();
        let risks = vec![hab(true, 0.4)];
        let mut got = Some((0.0, 0.0));
        ctx.run_ui(Default::default(), |ui| {
            got = fob_advisor_section(ui, Some(&adv), &risks, false);
        }).textures_delta.clear();
        assert_eq!(got, None);
    }
}
