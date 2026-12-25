//! Drawing for `squadprob_core::fob_advisor`: dashed threat rings round marked enemies (red), HAB
//! overrun rings, and the FOB advisor's spots for our next radio (blue), plus the advisor's panel.
//!
//! Every helper takes a world-to-screen closure, `at(x, y)` in map metres to a screen point or None
//! where the point can't be shown (behind the 3D camera, say), so the same drawing serves the 2D map
//! and the 3D view.

use crate::style;
use egui::{Align2, Color32, Pos2, RichText, Shape, Stroke, Vec2};
use squadprob_core::emplacement::FOB_RADIUS;
use squadprob_core::fob_advisor::{
    Advice, HabProxyRisk, ThreatKind, ThreatRing, MAIN_CLEARANCE_M, OVERRUN_FAR_M, OVERRUN_NEAR_M, OVERRUN_RECOVERY_S, REACH_BEST,
};

/// Our advisor's spots: cyan, apart from the darker blue of our marks.
pub const ADVISOR: Color32 = Color32::from_rgb(64, 200, 235);
/// Points round a ring: enough to look round on a big one.
const RING_SEGMENTS: usize = 96;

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

/// One ATAK-style dashed ring with a dark halo, and its label on the ring's north edge (or the highest
/// point on show when north is hidden).
fn dashed(painter: &egui::Painter, runs: &[Vec<Pos2>], north: Option<Pos2>, col: Color32, width: f32, label: Option<&str>) {
    for run in runs {
        painter.extend(Shape::dashed_line(run, Stroke::new(width + 2.0, Color32::from_black_alpha(140)), 9.0, 6.0));
        painter.extend(Shape::dashed_line(run, Stroke::new(width, col), 9.0, 6.0));
    }
    let Some(text) = label else { return };
    let top = north.or_else(|| runs.iter().flatten().copied().min_by(|a, b| a.y.total_cmp(&b.y)));
    if let Some(p) = top {
        style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, text, 11.5, col);
    }
}

/// Red rings round marked enemies: weapon reach (TOW, mortar, tank and IFV fire) solid red, the reach
/// of a spawn's rule (HAB radio, rally burn, FOB spacing) fainter. A tank or IFV ring follows what it
/// can see once the 3D surface has loaded.
pub fn draw_threat_rings(painter: &egui::Painter, rings: &[ThreatRing], at: impl Fn(f32, f32) -> Option<Pos2>) {
    for r in rings {
        let (col, width) = if r.kind.is_weapon() { (style::ENEMY, 2.0) } else { (with_alpha(style::ENEMY, 170), 1.5) };
        let runs = match &r.outline {
            Some(o) => outline_runs(o, &at),
            None => ring_runs((r.x, r.y), r.radius, &at),
        };
        if runs.is_empty() {
            continue;
        }
        // a sight-clipped outline has no fixed north edge: label its highest point
        let north = if r.outline.is_some() { None } else { at(r.x, r.y - r.radius) };
        dashed(painter, &runs, north, col, width, Some(&r.label));
        if r.kind == ThreatKind::DirectFire && r.outline.is_some() {
            // the full reach, faint, so the clipped part still reads as in range on open ground
            dashed(painter, &ring_runs((r.x, r.y), r.radius, &at), None, with_alpha(style::ENEMY, 60), 1.0, None);
        }
    }
}

/// The overrun rule's 20 m and 80 m rings round each HAB, ours blue and theirs red, labelled with the
/// estimated chance it is overrun.
pub fn draw_hab_proxy_rings(painter: &egui::Painter, risks: &[HabProxyRisk], at: impl Fn(f32, f32) -> Option<Pos2>) {
    for h in risks {
        let col = if h.friendly { style::FRIEND_TEXT } else { style::ENEMY_TEXT };
        // the more likely the overrun, the bolder the rings
        let a = (90.0 + 165.0 * h.proxy_probability.clamp(0.0, 1.0)) as u8;
        dashed(painter, &ring_runs((h.x, h.y), OVERRUN_NEAR_M, &at), None, with_alpha(col, a), 1.5, None);
        let far = ring_runs((h.x, h.y), OVERRUN_FAR_M, &at);
        let label = format!("Overrun {:.0}%", h.proxy_probability * 100.0);
        dashed(painter, &far, at(h.x, h.y - OVERRUN_FAR_M), with_alpha(col, a), 1.5, Some(&label));
    }
}

/// The advisor's spots for our next radio, numbered best first, with the radio's 150 m build ring
/// round each and our FOBs' exclusion circles. `selected` is drawn bolder.
pub fn draw_fob_advisor_spots(painter: &egui::Painter, advice: &Advice, selected: Option<usize>, at: impl Fn(f32, f32) -> Option<Pos2>) {
    for &(x, y, r) in &advice.exclusions {
        dashed(painter, &ring_runs((x, y), r, &at), at(x, y - r), with_alpha(style::FRIEND_TEXT, 120), 1.0, Some(&format!("No radio {r:.0} m")));
    }
    for (n, s) in advice.spots.iter().enumerate() {
        let on = selected == Some(n);
        let col = if on { ADVISOR } else { with_alpha(ADVISOR, 200) };
        dashed(painter, &ring_runs((s.x, s.y), FOB_RADIUS, &at), None, with_alpha(col, if on { 200 } else { 110 }), if on { 2.0 } else { 1.0 }, None);
        let Some(p) = at(s.x, s.y) else { continue };
        let rad = if on { 9.0 } else { 7.0 };
        painter.circle(p, rad, with_alpha(style::FRIEND_DARK, 220), Stroke::new(if on { 2.5 } else { 1.5 }, col));
        painter.text(p, Align2::CENTER_CENTER, format!("{}", n + 1), egui::FontId::proportional(if on { 12.0 } else { 10.5 }), Color32::WHITE);
        style::label(painter, p + Vec2::new(0.0, rad + 2.0), Align2::CENTER_TOP, &format!("{:.0}%", s.score * 100.0), 11.0, col);
    }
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
                let t = format!("{}. {}  {}%", n + 1, style::grid_ref(s.x, s.y), pct(s.score));
                if ui.add(egui::Button::new(RichText::new(t).strong().color(ADVISOR)).frame(false)).on_hover_text("Go to this spot").clicked() {
                    go = Some((s.x, s.y));
                }
                ui.label(dim(s.summary.clone())).on_hover_text(format!(
                    "Cover {} · road {} · reach {} · few enemies {} (out of 100)",
                    pct(s.concealment),
                    pct(s.road),
                    pct(s.reach),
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
            let t = format!("{whose} {}  {}%", style::grid_ref(h.x, h.y), pct(h.proxy_probability));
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
}
