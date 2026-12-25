//! The search map (`squadprob_core::search`) on the map and in the Intel panel: amber where the
//! enemy is likely and nobody has looked, teal where our squads have searched, and the gold crosshair
//! reticles of the next three checks ("UAV #1" or "Recon #1"). One renderer for 2D and 3D: it only
//! needs a world-to-screen function.
//!
//! Speed (#423): the 2D map draws the shading as one cached texture (`search_image`), and the 3D view
//! shades a coarse grid of at most `COARSE_SIDE` cells a side, so neither projects every cell each
//! frame. The reticles are drawn apart (`draw_search_rings_only`) and stay crisp in both.

use crate::style;
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Shape, Stroke, Vec2};
use squadprob_core::search::{ReconTarget, SearchMap};

/// Likely and unseen.
pub const AMBER: Color32 = Color32::from_rgb(255, 176, 40);
/// Searched.
pub const TEAL: Color32 = Color32::from_rgb(40, 190, 180);
/// The recon and UAV check reticles: gold, brighter than the amber shading under them.
pub const RETICLE: Color32 = Color32::from_rgb(255, 208, 64);
/// Points around a drawn ring.
const RING_STEPS: usize = 48;
/// Blind-spot shading starts at this share of the peak (after a square root, as the FOB layer does).
const SHADE_FROM: f32 = 0.18;
/// The dotted outer ring of a reticle, as a share of the check's radius.
const OUTER_RING: f32 = 1.22;
/// The 3D view shades at most this many cells along a side (#423).
pub const COARSE_SIDE: usize = 48;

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

/// Who does the checks: "UAV" for loiter circles, "Recon" for squads on foot.
fn who(uav: bool) -> &'static str {
    if uav { "UAV" } else { "Recon" }
}

/// The ring label: who would look, the number and the share it would find, e.g. "UAV #1 · 24%".
pub fn target_label(n: usize, t: &ReconTarget, uav: bool) -> String {
    format!("{} #{} · {:.0}%", who(uav), n + 1, t.expected_poc_gain * 100.0)
}

/// The map has a value for every cell it claims.
fn valid(m: &SearchMap) -> bool {
    let n = m.w * m.h;
    n > 0 && m.post.len() == n && m.pod.len() == n
}

/// Shade a grid of `w` x `h` colours, cell (i, j) centred at `centre(i, j)` in map metres, as one mesh.
fn shade(painter: &egui::Painter, w: usize, h: usize, cols: &[Color32], centre: impl Fn(usize, usize) -> (f32, f32), at: &impl Fn(f32, f32) -> Option<Pos2>) {
    let n = w * h;
    if n == 0 || cols.len() != n {
        return;
    }
    let on = |c: usize| cols[c].a() > 0;
    let mut mesh = egui::Mesh::default();
    let mut idx = vec![u32::MAX; n];
    // shaded cells, and one ring of clear ones round them so the shading fades out
    for c in 0..n {
        let (i, j) = (c % w, c / w);
        let near = (j.saturating_sub(1)..(j + 2).min(h)).any(|b| (i.saturating_sub(1)..(i + 2).min(w)).any(|a| on(b * w + a)));
        if !near {
            continue;
        }
        let (x, y) = centre(i, j);
        if let Some(p) = at(x, y) {
            idx[c] = mesh.vertices.len() as u32;
            mesh.colored_vertex(p, cols[c]);
        }
    }
    for j in 1..h {
        for i in 1..w {
            let q = [idx[(j - 1) * w + i - 1], idx[(j - 1) * w + i], idx[j * w + i - 1], idx[j * w + i]];
            if q.iter().all(|k| *k != u32::MAX) {
                mesh.add_triangle(q[0], q[1], q[2]);
                mesh.add_triangle(q[1], q[2], q[3]);
            }
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// Every cell's shading as one mesh, full detail.
pub fn draw_search_cells(painter: &egui::Painter, m: &SearchMap, at: impl Fn(f32, f32) -> Option<Pos2>) {
    if !valid(m) {
        return;
    }
    let cols: Vec<Color32> = (0..m.w * m.h).map(|c| cell_color(m, c)).collect();
    shade(painter, m.w, m.h, &cols, |i, j| m.at(j * m.w + i), &at);
}

/// The shading on a grid of at most `side` cells a side: each coarse cell takes the boldest colour of
/// the cells it covers, so a small blind spot doesn't vanish. Returns (width, height, cells per coarse
/// cell along a side, colours).
pub fn coarse_colors(m: &SearchMap, side: usize) -> (usize, usize, usize, Vec<Color32>) {
    if !valid(m) {
        return (0, 0, 1, Vec::new());
    }
    let k = m.w.max(m.h).div_ceil(side.max(1)).max(1);
    let (cw, ch) = (m.w.div_ceil(k), m.h.div_ceil(k));
    let mut cols = vec![Color32::TRANSPARENT; cw * ch];
    for c in 0..m.w * m.h {
        let (i, j) = (c % m.w, c / m.w);
        let col = cell_color(m, c);
        let slot = &mut cols[(j / k) * cw + i / k];
        if col.a() > slot.a() {
            *slot = col;
        }
    }
    (cw, ch, k, cols)
}

/// The shading on a coarse grid (see `coarse_colors`), for the 3D view, where every point is projected
/// on the CPU each frame.
pub fn draw_search_coarse(painter: &egui::Painter, m: &SearchMap, side: usize, at: impl Fn(f32, f32) -> Option<Pos2>) {
    let (cw, ch, k, cols) = coarse_colors(m, side);
    if cols.is_empty() {
        return;
    }
    let (wm, hm) = (m.w as f32 * m.cell, m.h as f32 * m.cell);
    let span = k as f32 * m.cell;
    let centre = |i: usize, j: usize| (((i as f32 + 0.5) * span).min(wm - m.cell * 0.5), ((j as f32 + 0.5) * span).min(hm - m.cell * 0.5));
    shade(painter, cw, ch, &cols, centre, &at);
}

/// The shading as an image, one pixel per cell, row 0 at the north edge. Drawn over the map's
/// `[0, w * cell] x [0, h * cell]` metres with linear filtering, each pixel centre lands on its cell
/// centre, as the mesh's vertices do.
pub fn search_image(m: &SearchMap) -> egui::ColorImage {
    if !valid(m) {
        return egui::ColorImage::new([1, 1], vec![Color32::TRANSPARENT]);
    }
    egui::ColorImage::new([m.w, m.h], (0..m.w * m.h).map(|c| cell_color(m, c)).collect())
}

/// A cheap fingerprint of everything the shading depends on, so the texture is made again only when
/// the map changes.
pub fn fingerprint(m: &SearchMap) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (m.w, m.h, m.cell.to_bits(), m.peak.to_bits()).hash(&mut h);
    for v in m.post.iter().chain(m.pod.iter()) {
        v.to_bits().hash(&mut h);
    }
    h.finish()
}

/// The shading as a texture, uploaded again only when the map changes (#423).
#[derive(Clone, Default)]
pub struct SearchTexture {
    tex: Option<(egui::TextureHandle, u64)>,
}

impl SearchTexture {
    /// The texture for `m`, made or refreshed when `m` changed. None when the map is empty.
    pub fn texture(&mut self, ctx: &egui::Context, m: &SearchMap) -> Option<egui::TextureId> {
        if !valid(m) {
            return None;
        }
        let key = fingerprint(m);
        if !matches!(&self.tex, Some((_, k)) if *k == key) {
            let img = search_image(m);
            if self.tex.is_none() {
                self.tex = Some((ctx.load_texture("search-map", img, egui::TextureOptions::LINEAR), key));
            } else if let Some((t, k)) = self.tex.as_mut() {
                t.set(img, egui::TextureOptions::LINEAR);
                *k = key;
            }
        }
        self.tex.as_ref().map(|(t, _)| t.id())
    }

    /// The shading as one image quad on the 2D map, then the reticles.
    pub fn draw_2d(&mut self, ctx: &egui::Context, painter: &egui::Painter, m: &SearchMap, to_screen: impl Fn(f32, f32) -> Pos2) {
        if let Some(id) = self.texture(ctx, m) {
            let rect = Rect::from_two_pos(to_screen(0.0, 0.0), to_screen(m.w as f32 * m.cell, m.h as f32 * m.cell));
            painter.image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        draw_search_rings_only(painter, m, |x, y| Some(to_screen(x, y)));
    }
}

/// A small diamond, the centre badge of a recon or UAV check.
pub fn diamond_badge(painter: &egui::Painter, p: Pos2, s: f32, fill: Color32) {
    let pts = vec![p + Vec2::new(0.0, -s), p + Vec2::new(s, 0.0), p + Vec2::new(0.0, s), p + Vec2::new(-s, 0.0)];
    painter.add(Shape::convex_polygon(pts, fill, Stroke::new(1.5, Color32::from_black_alpha(220))));
    painter.circle_filled(p, s * 0.3, Color32::from_black_alpha(210));
}

/// One check as a gold crosshair reticle: the solid ring of the check, a dotted ring outside it, four
/// ticks across both at north, east, south and west, a diamond in the middle and the label on top.
fn draw_reticle(painter: &egui::Painter, at: &impl Fn(f32, f32) -> Option<Pos2>, t: &ReconTarget, label: &str) {
    let (c, r) = ((t.x, t.y), t.radius_m);
    let halo = Color32::from_black_alpha(170);
    for run in ring_runs(at, c, r) {
        painter.add(Shape::line(run.clone(), Stroke::new(3.5, Color32::BLACK)));
        painter.add(Shape::line(run, Stroke::new(2.0, RETICLE)));
    }
    // the label sits on top of the outer ring, clear of what is inside
    let mut top: Option<Pos2> = None;
    for run in ring_runs(at, c, r * OUTER_RING) {
        top = run.iter().copied().chain(top).min_by(|a, b| a.y.total_cmp(&b.y));
        painter.extend(Shape::dotted_line(&run, halo, 7.0, 2.3));
        painter.extend(Shape::dotted_line(&run, RETICLE, 7.0, 1.4));
    }
    for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
        let a = at(c.0 + dx * r * 0.72, c.1 + dy * r * 0.72);
        let b = at(c.0 + dx * r * (OUTER_RING + 0.1), c.1 + dy * r * (OUTER_RING + 0.1));
        if let (Some(a), Some(b)) = (a, b) {
            painter.line_segment([a, b], Stroke::new(3.5, halo));
            painter.line_segment([a, b], Stroke::new(1.8, RETICLE));
        }
    }
    if let Some(p) = at(c.0, c.1) {
        diamond_badge(painter, p, 6.0, RETICLE);
    }
    if let Some(p) = top {
        style::label(painter, p - Vec2::new(0.0, 3.0), Align2::CENTER_BOTTOM, label, 12.5, RETICLE);
    }
}

/// Only the checks' reticles, no shading: cheap enough for every frame in 3D.
pub fn draw_search_rings_only(painter: &egui::Painter, m: &SearchMap, at: impl Fn(f32, f32) -> Option<Pos2>) {
    for (k, t) in m.targets.iter().enumerate() {
        draw_reticle(painter, &at, t, &target_label(k, t, m.uav));
    }
}

/// Draw the search map with any world-to-screen function, in full detail: shading, then the reticles.
#[allow(dead_code)] // the 2D and 3D paths use the faster texture and coarse grid (#423)
pub fn draw_search(painter: &egui::Painter, m: &SearchMap, at: impl Fn(f32, f32) -> Option<Pos2>) {
    if !valid(m) {
        return;
    }
    draw_search_cells(painter, m, &at);
    draw_search_rings_only(painter, m, &at);
}

/// The search map on the 2D map: `to_screen` turns map metres into screen points. The shading is one
/// texture, kept in the context's memory and uploaded again only when the map changes.
pub fn draw_search_2d(painter: &egui::Painter, m: &SearchMap, to_screen: impl Fn(f32, f32) -> Pos2) {
    if !valid(m) {
        return;
    }
    let ctx = painter.ctx().clone();
    let id = egui::Id::new("search_overlay::texture");
    let mut cache: SearchTexture = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    cache.draw_2d(&ctx, painter, m, to_screen);
    ctx.data_mut(|d| d.insert_temp(id, cache));
}

/// The search map in 3D: `at` puts a ground point on screen, None behind the camera. The shading is a
/// coarse grid (see `COARSE_SIDE`); the reticles stay crisp.
pub fn draw_search_3d(painter: &egui::Painter, m: &SearchMap, at: impl Fn(f32, f32) -> Option<Pos2>) {
    if !valid(m) {
        return;
    }
    draw_search_coarse(painter, m, COARSE_SIDE, &at);
    draw_search_rings_only(painter, m, &at);
}

/// One kind of estimate circle, for the key shown when two or more kinds are on the map at once.
#[allow(dead_code)] // shown on the map once the overlays are wired to it (#424)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircleLegendItem {
    /// UAV loiter circles from the search map.
    Uav,
    /// Recon checks on foot from the search map.
    Recon,
    /// The FOB advisor's spots for our next radio.
    FriendlyFob,
    /// Where the enemy FOB likely is.
    EnemyFob,
    /// HAB overrun rings.
    HabProxy,
    /// Enemy weapon reach.
    Wez,
}

#[allow(dead_code)]
impl CircleLegendItem {
    pub fn label(self) -> &'static str {
        match self {
            CircleLegendItem::Uav => "UAV loiter circle",
            CircleLegendItem::Recon => "Recon check",
            CircleLegendItem::FriendlyFob => "Our FOB spot (advisor)",
            CircleLegendItem::EnemyFob => "Enemy FOB estimate",
            CircleLegendItem::HabProxy => "HAB overrun rings",
            CircleLegendItem::Wez => "Enemy weapon reach (WEZ)",
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            CircleLegendItem::Uav | CircleLegendItem::Recon => RETICLE,
            CircleLegendItem::FriendlyFob => crate::threat_overlay::ADVISOR,
            CircleLegendItem::EnemyFob | CircleLegendItem::Wez => style::ENEMY,
            CircleLegendItem::HabProxy => crate::threat_overlay::HAZARD_AMBER,
        }
    }

    /// A small copy of the circle's look, centred at `c`, `r` points from the centre to the edge.
    pub fn draw_swatch(self, painter: &egui::Painter, c: Pos2, r: f32) {
        let ring = |r: f32| -> Vec<Pos2> {
            (0..=24)
                .map(|k| {
                    let a = k as f32 / 24.0 * std::f32::consts::TAU;
                    c + Vec2::new(r * a.cos(), r * a.sin())
                })
                .collect()
        };
        let col = self.color();
        match self {
            CircleLegendItem::Uav | CircleLegendItem::Recon => {
                painter.circle_stroke(c, r * 0.8, Stroke::new(1.5, col));
                for d in [Vec2::X, -Vec2::X, Vec2::Y, -Vec2::Y] {
                    painter.line_segment([c + d * r * 0.55, c + d * r * 1.1], Stroke::new(1.3, col));
                }
                diamond_badge(painter, c, r * 0.35, col);
            }
            CircleLegendItem::FriendlyFob => {
                painter.circle_stroke(c, r, Stroke::new(1.5, col));
                painter.circle_stroke(c, r * 0.72, Stroke::new(1.0, style::FRIEND_TEXT));
                painter.rect_filled(Rect::from_center_size(c, Vec2::splat(r * 0.6)), 1.0, col);
            }
            CircleLegendItem::EnemyFob => {
                painter.extend(Shape::dashed_line(&ring(r), Stroke::new(1.5, col), 3.0, 2.0));
                crate::threat_overlay::triangle_badge(painter, c, r * 0.45, col);
            }
            CircleLegendItem::HabProxy => {
                let (amber, crimson) = (crate::threat_overlay::HAZARD_AMBER, crate::threat_overlay::HAZARD_CRIMSON);
                painter.circle_stroke(c, r, Stroke::new(1.5, amber));
                painter.circle_stroke(c, r * 0.4, Stroke::new(1.5, crimson));
                painter.line_segment([c + Vec2::new(r * 0.45, -r * 1.05), c + Vec2::new(r * 1.05, -r * 0.45)], Stroke::new(1.3, amber));
            }
            CircleLegendItem::Wez => {
                painter.extend(Shape::dashed_line(&ring(r), Stroke::new(2.0, col), 4.0, 2.0));
            }
        }
    }
}

/// The kinds in `active`, each once, in the order given.
#[allow(dead_code)]
pub fn legend_items(active: &[CircleLegendItem]) -> Vec<CircleLegendItem> {
    let mut items: Vec<CircleLegendItem> = Vec::new();
    for it in active {
        if !items.contains(it) {
            items.push(*it);
        }
    }
    items
}

/// A small key in the bottom-left corner of `rect`, one row per kind of circle on show, when two or
/// more kinds are. Returns the key's frame when one was drawn.
#[allow(dead_code)]
pub fn draw_circle_legend(painter: &egui::Painter, rect: Rect, active: &[CircleLegendItem]) -> Option<Rect> {
    let items = legend_items(active);
    if items.len() < 2 {
        return None;
    }
    let font = FontId::proportional(11.0);
    let galleys: Vec<_> = items.iter().map(|it| painter.layout_no_wrap(it.label().to_string(), font.clone(), style::TEXT)).collect();
    let (row, swatch, pad) = (18.0, 16.0, 7.0);
    let text_w = galleys.iter().map(|g| g.size().x).fold(0.0f32, f32::max);
    let size = Vec2::new(pad * 2.0 + swatch + 6.0 + text_w, pad * 2.0 + row * items.len() as f32);
    let card = Rect::from_min_size(Pos2::new(rect.left() + 10.0, rect.bottom() - 10.0 - size.y), size);
    painter.rect_filled(card, 4.0, Color32::from_rgba_premultiplied(17, 17, 17, 235));
    painter.rect_stroke(card, 4.0, Stroke::new(1.0, Color32::from_white_alpha(28)), egui::StrokeKind::Inside);
    for (k, (it, g)) in items.iter().zip(galleys).enumerate() {
        let y = card.top() + pad + row * (k as f32 + 0.5);
        it.draw_swatch(painter, Pos2::new(card.left() + pad + swatch * 0.5, y), swatch * 0.42);
        let gy = y - g.size().y * 0.5;
        painter.galley(Pos2::new(card.left() + pad + swatch + 6.0, gy), g, style::TEXT);
    }
    Some(card)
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
        let mut text = format!("{} #{}  {}  {:.0}%", who(m.uav), n + 1, style::grid_ref(t.x, t.y), t.expected_poc_gain * 100.0);
        if !m.uav {
            text.push_str(&format!(" · {:.0} m away", t.travel_distance_m));
        }
        if ui.add(egui::Button::new(RichText::new(text).strong().color(RETICLE)).frame(false)).on_hover_text("Go to this spot").clicked() {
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

    /// A `w` x `h` map of 10 m cells, nothing searched, everything in cell `hot`.
    fn grid(w: usize, h: usize, hot: usize) -> SearchMap {
        let n = w * h;
        let mut post = vec![0.0; n];
        post[hot] = 1.0;
        SearchMap { w, h, poc: post.clone(), pod: vec![0.0; n], post, targets: Vec::new(), ..map() }
    }

    #[test]
    fn blind_spots_are_amber_and_searched_ground_teal() {
        let m = map();
        let (seen, blind) = (cell_color(&m, 0), cell_color(&m, 1));
        assert!(blind.a() > 100 && blind.r() > blind.b(), "{blind:?}");
        assert!(seen.a() > 0 && seen.g() > seen.r(), "{seen:?}");
    }

    #[test]
    fn labels_say_who_does_the_check() {
        let m = map();
        assert_eq!(target_label(0, &m.targets[0], false), "Recon #1 · 25%");
        assert_eq!(target_label(2, &m.targets[0], true), "UAV #3 · 25%");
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
    fn the_image_has_one_pixel_per_cell_in_the_cell_colours() {
        let m = map();
        let img = search_image(&m);
        assert_eq!((img.width(), img.height()), (2, 1));
        assert_eq!(img.pixels()[0], cell_color(&m, 0));
        assert_eq!(img.pixels()[1], cell_color(&m, 1));
        // a broken map gives a blank pixel, not a panic
        let broken = SearchMap { post: vec![1.0], ..map() };
        assert_eq!(search_image(&broken).pixels(), &[Color32::TRANSPARENT]);
    }

    #[test]
    fn the_fingerprint_follows_the_shading() {
        let (a, b) = (map(), map());
        assert_eq!(fingerprint(&a), fingerprint(&b));
        // the checks are drawn apart: moving one needs no new texture
        let moved = SearchMap { targets: Vec::new(), ..map() };
        assert_eq!(fingerprint(&a), fingerprint(&moved));
        let searched = SearchMap { pod: vec![1.0, 1.0], ..map() };
        assert_ne!(fingerprint(&a), fingerprint(&searched));
    }

    #[test]
    fn a_coarse_grid_keeps_a_small_blind_spot() {
        // 100 x 3 cells, everything in cell (57, 1): 48 a side means blocks of 3 cells
        let m = grid(100, 3, 100 + 57);
        let (cw, ch, k, cols) = coarse_colors(&m, 48);
        assert_eq!((cw, ch, k), (34, 1, 3));
        assert_eq!(cols.len(), 34);
        assert_eq!(cols[57 / 3], cell_color(&m, 157));
        assert_eq!(cols.iter().filter(|c| c.a() > 0).count(), 1);
        // a grid already small enough stays as it is
        let (cw, ch, k, _) = coarse_colors(&grid(10, 4, 0), 48);
        assert_eq!((cw, ch, k), (10, 4, 1));
    }

    #[test]
    fn the_texture_is_uploaded_once_per_map() {
        let ctx = egui::Context::default();
        let mut cache = SearchTexture::default();
        let (mut first, mut again, mut changed) = (None, None, None);
        ctx.run_ui(Default::default(), |ui| {
            first = cache.texture(ui.ctx(), &map());
            again = cache.texture(ui.ctx(), &map());
            changed = cache.texture(ui.ctx(), &SearchMap { pod: vec![1.0, 1.0], ..map() });
        }).textures_delta.clear();
        assert!(first.is_some());
        assert_eq!(first, again);
        // a changed map updates the same texture in place
        assert_eq!(first, changed);
        assert_eq!(cache.texture(&ctx, &SearchMap { post: Vec::new(), ..map() }), None);
    }

    #[test]
    fn drawing_in_2d_and_3d_does_not_panic() {
        let ctx = egui::Context::default();
        let m = SearchMap { uav: true, ..map() };
        for _ in 0..2 {
            ctx.run_ui(Default::default(), |ui| {
                let p = ui.painter();
                draw_search_2d(p, &m, |x, y| Pos2::new(x * 2.0, y * 2.0));
                draw_search_3d(p, &m, |x, y| (x > 0.0).then(|| Pos2::new(x, y)));
                draw_search(p, &m, |x, y| Some(Pos2::new(x, y)));
                draw_search_rings_only(p, &grid(3, 3, 4), |_, _| None);
            }).textures_delta.clear();
        }
    }

    #[test]
    fn the_key_shows_only_for_two_or_more_kinds() {
        use CircleLegendItem::*;
        assert_eq!(legend_items(&[Uav, Wez, Uav, EnemyFob, Wez]), vec![Uav, Wez, EnemyFob]);
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let (mut one, mut same, mut many) = (None, None, None);
        ctx.run_ui(Default::default(), |ui| {
            let p = ui.painter();
            one = draw_circle_legend(p, screen, &[Recon]);
            same = draw_circle_legend(p, screen, &[Recon, Recon]);
            many = draw_circle_legend(p, screen, &[Recon, FriendlyFob, EnemyFob, HabProxy, Wez, Uav]);
        }).textures_delta.clear();
        assert_eq!((one, same), (None, None));
        let card = many.unwrap();
        assert!(screen.contains_rect(card), "{card:?}");
        // bottom-left, one row per kind
        assert!(card.left() < 20.0 && card.bottom() > 580.0);
        assert!(card.height() > 6.0 * 18.0);
        // every kind has its own colour family: gold, cyan, red, amber
        assert_ne!(Recon.color(), FriendlyFob.color());
        assert_ne!(FriendlyFob.color(), EnemyFob.color());
        assert_ne!(HabProxy.color(), Recon.color());
    }
}
