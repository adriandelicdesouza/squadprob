//! The search map (`squadprob_core::search`) on the map and in the Intel panel: amber where the
//! enemy is likely and nobody has looked, teal where our squads have searched, and the numbered rings
//! of the next three checks. One renderer for 2D and 3D: it only needs a world-to-screen function.

use crate::style;
use egui::{Align2, Color32, Pos2, RichText, Shape, Stroke, Vec2};
use squadprob_core::search::{ReconTarget, SearchMap};

/// Likely and unseen.
pub const AMBER: Color32 = Color32::from_rgb(255, 176, 40);
/// Searched.
pub const TEAL: Color32 = Color32::from_rgb(40, 190, 180);
/// Points around a drawn ring.
const RING_STEPS: usize = 48;
/// Blind-spot shading starts at this share of the peak (after a square root, as the FOB layer does).
const SHADE_FROM: f32 = 0.18;

/// A circle on the ground as runs of screen points, split where it leaves the view (in 3D, behind the
/// camera).
pub fn ring_runs(at: &impl Fn(f32, f32) -> Option<Pos2>, c: (f32, f32), r: f32) -> Vec<Vec<Pos2>> {
    let mut runs: Vec<Vec<Pos2>> = Vec::new();
    let mut run: Vec<Pos2> = Vec::new();
    for k in 0..=RING_STEPS {
        let a = k as f32 / RING_STEPS as f32 * std::f32::consts::TAU;
        match at(c.0 + r * a.cos(), c.1 + r * a.sin()) {
            Some(p) => run.push(p),
            None if run.len() >= 2 => runs.push(std::mem::take(&mut run)),
            None => run.clear(),
        }
    }
    if run.len() >= 2 {
        // the first and last runs meet at angle 0: join them so the ring has no gap there
        match runs.first_mut() {
            Some(first) if at(c.0 + r, c.1).is_some() => {
                run.extend(first.iter().skip(1).copied());
                *first = run;
            }
            _ => runs.push(run),
        }
    }
    runs
}

/// The colour of one cell: amber by how much of the posterior is left there unseen, teal by how well
/// it was searched, clear where neither says much.
pub fn cell_color(m: &SearchMap, c: usize) -> Color32 {
    let pod = m.pod[c].clamp(0.0, 1.0);
    let blind = (m.post[c] / m.peak.max(1e-12)).sqrt() * (1.0 - pod);
    if blind > SHADE_FROM && blind >= pod * 0.5 {
        let a = 170.0 * (blind - SHADE_FROM) / (1.0 - SHADE_FROM);
        return Color32::from_rgba_unmultiplied(AMBER.r(), AMBER.g(), AMBER.b(), a as u8);
    }
    if pod > 0.3 {
        return Color32::from_rgba_unmultiplied(TEAL.r(), TEAL.g(), TEAL.b(), (90.0 * pod) as u8);
    }
    Color32::TRANSPARENT
}

/// The ring label: number and the share it would find.
pub fn target_label(n: usize, t: &ReconTarget) -> String {
    format!("{} · {:.0}%", n + 1, t.expected_poc_gain * 100.0)
}

/// Draw the search map with any world-to-screen function: shading, then the numbered rings.
pub fn draw_search(painter: &egui::Painter, m: &SearchMap, at: impl Fn(f32, f32) -> Option<Pos2>) {
    let n = m.w * m.h;
    if m.post.len() != n || m.pod.len() != n {
        return;
    }
    let cols: Vec<Color32> = (0..n).map(|c| cell_color(m, c)).collect();
    let on = |c: usize| cols[c].a() > 0;
    let mut mesh = egui::Mesh::default();
    let mut idx = vec![u32::MAX; n];
    // shaded cells, and one ring of clear ones round them so the shading fades out
    for c in 0..n {
        let (i, j) = (c % m.w, c / m.w);
        let near = (j.saturating_sub(1)..(j + 2).min(m.h)).any(|b| (i.saturating_sub(1)..(i + 2).min(m.w)).any(|a| on(b * m.w + a)));
        if !near {
            continue;
        }
        let (x, y) = m.at(c);
        if let Some(p) = at(x, y) {
            idx[c] = mesh.vertices.len() as u32;
            mesh.colored_vertex(p, cols[c]);
        }
    }
    for j in 1..m.h {
        for i in 1..m.w {
            let q = [idx[(j - 1) * m.w + i - 1], idx[(j - 1) * m.w + i], idx[j * m.w + i - 1], idx[j * m.w + i]];
            if q.iter().all(|k| *k != u32::MAX) {
                mesh.add_triangle(q[0], q[1], q[2]);
                mesh.add_triangle(q[1], q[2], q[3]);
            }
        }
    }
    painter.add(Shape::mesh(mesh));
    for (k, t) in m.targets.iter().enumerate() {
        // the label sits on top of the ring, clear of what is inside
        let mut top: Option<Pos2> = None;
        for run in ring_runs(&at, (t.x, t.y), t.radius_m) {
            top = run.iter().copied().chain(top).min_by(|a, b| a.y.total_cmp(&b.y));
            painter.add(Shape::line(run.clone(), Stroke::new(3.5, Color32::BLACK)));
            painter.add(Shape::line(run, Stroke::new(2.0, AMBER)));
        }
        if let Some(p) = top {
            style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, &target_label(k, t), 12.5, Color32::WHITE);
        }
    }
}

/// The search map on the 2D map: `to_screen` turns map metres into screen points.
pub fn draw_search_2d(painter: &egui::Painter, m: &SearchMap, to_screen: impl Fn(f32, f32) -> Pos2) {
    draw_search(painter, m, |x, y| Some(to_screen(x, y)));
}

/// The search map in 3D: `at` puts a ground point on screen, None behind the camera.
pub fn draw_search_3d(painter: &egui::Painter, m: &SearchMap, at: impl Fn(f32, f32) -> Option<Pos2>) {
    draw_search(painter, m, at);
}

/// The search part of the Intel panel: how well the ground has been searched and where to look
/// next. Returns the spot to go to when one was clicked.
pub fn search_intel_section(ui: &mut egui::Ui, m: Option<&SearchMap>) -> Option<(f32, f32)> {
    let dim = |s: &str| RichText::new(s).size(11.0).color(style::TEXT_DIM);
    let Some(m) = m else {
        ui.label(dim("Mark our squads or cleared areas to see where nobody has looked"));
        return None;
    };
    let c = &m.coverage;
    ui.label(RichText::new(format!("Searching so far: {:.0}% chance it would have found them", c.overall_pos * 100.0)).size(11.0)).on_hover_text(
        "Estimate. How likely the looking done so far would have spotted the enemy, if they are where the presence model puts them.",
    );
    ui.label(RichText::new(format!("Likely ground never searched: {:.0}%", c.unsearched_hot_share * 100.0)).size(11.0))
        .on_hover_text("Estimate. Of the ground holding half the expected enemy, the share no squad has seen or cleared.");
    ui.label(dim(&format!("Uncertainty left: {:.1} bits", c.residual_entropy_bits))).on_hover_text(format!(
        "About as uncertain as {:.0} equally likely cells. Lower is better.",
        2f32.powf(c.residual_entropy_bits)
    ));
    ui.horizontal(|ui| {
        ui.label(RichText::new("Amber").size(11.0).color(AMBER));
        ui.label(dim("likely and unseen,"));
        ui.label(RichText::new("teal").size(11.0).color(TEAL));
        ui.label(dim("searched"));
    });
    ui.add_space(4.0);
    ui.label(RichText::new(if m.uav { "Best UAV loiter circles" } else { "Where to look next" }).strong());
    let mut go = None;
    for (n, t) in m.targets.iter().enumerate() {
        let mut text = format!("{}. {}  {:.0}%", n + 1, style::grid_ref(t.x, t.y), t.expected_poc_gain * 100.0);
        if !m.uav {
            text.push_str(&format!(" · {:.0} m away", t.travel_distance_m));
        }
        if ui.add(egui::Button::new(RichText::new(text).strong().color(AMBER)).frame(false)).on_hover_text("Go to this spot").clicked() {
            go = Some((t.x, t.y));
        }
        ui.label(dim(&format!("{} m circle. {}", t.radius_m.round(), t.reason)));
    }
    if m.targets.is_empty() {
        ui.label(dim("Nothing left worth checking"));
    } else {
        let all: f32 = m.targets.iter().map(|t| t.expected_poc_gain).sum();
        ui.label(dim(&format!("Estimate: {:.0}% chance one of these finds them", all * 100.0)));
    }
    go
}

#[cfg(test)]
mod tests {
    use super::*;
    use squadprob_core::search::Coverage;

    fn map() -> SearchMap {
        // 2 x 1 cells of 10 m: one searched and empty, one unseen and holding everything
        SearchMap {
            w: 2,
            h: 1,
            cell: 10.0,
            t: 0.0,
            poc: vec![0.5, 0.5],
            pod: vec![1.0, 0.0],
            post: vec![0.0, 1.0],
            peak: 1.0,
            coverage: Coverage { overall_pos: 0.5, unsearched_hot_share: 1.0, unsearched_share: 1.0, residual_entropy_bits: 0.0 },
            targets: vec![ReconTarget { x: 15.0, y: 5.0, radius_m: 50.0, expected_poc_gain: 0.25, travel_distance_m: 120.0, reason: "Never searched".into() }],
            uav: false,
        }
    }

    #[test]
    fn blind_spots_are_amber_and_searched_ground_teal() {
        let m = map();
        let (seen, blind) = (cell_color(&m, 0), cell_color(&m, 1));
        assert!(blind.a() > 100 && blind.r() > blind.b(), "{blind:?}");
        assert!(seen.a() > 0 && seen.g() > seen.r(), "{seen:?}");
        assert_eq!(target_label(0, &m.targets[0]), "1 · 25%");
    }

    #[test]
    fn a_ring_splits_where_it_leaves_the_view() {
        let flat = |x: f32, y: f32| Some(Pos2::new(x, y));
        let runs = ring_runs(&flat, (0.0, 0.0), 10.0);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len(), RING_STEPS + 1);
        // nothing west of x = -5 is on screen: one arc, joined across angle 0
        let half = |x: f32, y: f32| (x > -5.0).then(|| Pos2::new(x, y));
        let runs = ring_runs(&half, (0.0, 0.0), 10.0);
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert!(runs[0].iter().all(|p| p.x > -5.0));
        // nothing on screen: no runs
        assert!(ring_runs(&|_, _| None, (0.0, 0.0), 10.0).is_empty());
    }

    #[test]
    fn the_panel_goes_to_a_target_only_when_clicked() {
        let ctx = egui::Context::default();
        let m = map();
        let mut got = Some((0.0, 0.0));
        ctx.run_ui(Default::default(), |ui| {
            got = search_intel_section(ui, Some(&m));
        }).textures_delta.clear();
        assert_eq!(got, None);
        ctx.run_ui(Default::default(), |ui| {
            got = search_intel_section(ui, None);
        }).textures_delta.clear();
        assert_eq!(got, None);
    }
}
