//! The cross-section chart for a route, a bearing or a mortar line (`squadprob_core::profile`): the
//! ground, the buildings and trees on it, the start-to-end sightline, the stretches the start can see
//! in green and the dead ground in red, the crest, and a readout under the pointer.
//!
//! Drawing only: work the profile out when the line changes (off the UI thread for long lines) and
//! pass it in every frame.

use crate::style;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2};
use squadprob_core::profile::{Profile, ProfileSample};

const SEEN: Color32 = style::CLEARED;
const DEAD: Color32 = style::ENEMY;
const GROUND_FILL: Color32 = Color32::from_rgb(58, 52, 44);
const OBSTACLE_FILL: Color32 = Color32::from_rgb(92, 96, 86);
/// Room for the axis labels (points).
const LEFT: f32 = 34.0;
const BOTTOM: f32 = 14.0;
const TOP: f32 = 6.0;
const RIGHT: f32 = 6.0;

/// What the chart did this frame.
pub struct ChartOutput {
    pub response: egui::Response,
    /// The sample under the pointer, so the map can mark that spot.
    pub hover: Option<usize>,
}

/// Map between profile metres and the chart's screen points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    pub plot: Rect,
    pub length: f32,
    pub lo: f32,
    pub hi: f32,
}

impl Scale {
    /// Fit the whole path across and its lowest ground to its highest point (ground, roof or sightline)
    /// up the chart, with a little room above and below.
    pub fn fit(p: &Profile, rect: Rect) -> Scale {
        let plot = Rect::from_min_max(rect.min + Vec2::new(LEFT, TOP), rect.max - Vec2::new(RIGHT, BOTTOM));
        let lo = p.samples.iter().map(|s| s.ground).fold(f32::INFINITY, f32::min);
        let hi = p.samples.iter().map(|s| s.top.max(s.ray)).fold(f32::NEG_INFINITY, f32::max);
        let (lo, hi) = if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (0.0, 1.0) };
        // never flatter than 10 m, so a flat field doesn't look like a cliff
        let span = (hi - lo).max(10.0);
        let pad = span * 0.08;
        Scale { plot, length: p.length.max(1.0), lo: lo - pad, hi: lo + span + pad }
    }

    pub fn x(&self, d: f32) -> f32 {
        self.plot.left() + d / self.length * self.plot.width()
    }

    pub fn y(&self, h: f32) -> f32 {
        self.plot.bottom() - (h - self.lo) / (self.hi - self.lo) * self.plot.height()
    }

    pub fn to_screen(&self, d: f32, h: f32) -> Pos2 {
        Pos2::new(self.x(d), self.y(h))
    }

    /// Metres along the path under a screen x, held to the path.
    pub fn distance_at(&self, x: f32) -> f32 {
        ((x - self.plot.left()) / self.plot.width()).clamp(0.0, 1.0) * self.length
    }
}

/// A round tick spacing (1, 2 or 5 times a power of ten) giving about `want` ticks over `span`.
pub fn nice_step(span: f32, want: f32) -> f32 {
    if !(span > 0.0) || !(want > 0.0) {
        return 1.0;
    }
    let raw = span / want;
    let mag = 10f32.powf(raw.log10().floor());
    let f = raw / mag;
    let k = if f < 1.5 {
        1.0
    } else if f < 3.5 {
        2.0
    } else if f < 7.5 {
        5.0
    } else {
        10.0
    };
    k * mag
}

/// The pointer readout for one sample: distance, height, slope, and what can be seen there.
pub fn readout(p: &Profile, s: &ProfileSample) -> String {
    let mut t = format!("{:.0} m, ground {:.0} m, slope {:+.0}°", s.d, s.ground + p.base, s.slope_deg);
    if s.obstacle() >= 1.0 {
        t.push_str(&format!(", cover {:.0} m tall", s.obstacle()));
    }
    if s.visible {
        t.push_str(", in sight");
    } else {
        t.push_str(&format!(", hidden below {:.0} m", s.hidden_below));
    }
    t
}

/// One line under the chart: how much of the path is dead ground and whether the end is in sight.
pub fn summary(p: &Profile) -> String {
    if p.samples.is_empty() {
        return "No line drawn".into();
    }
    let end = if p.end_visible() { "end in sight" } else { "end hidden" };
    let crest = p.crest.map_or(String::new(), |c| format!(", crest {:.0} m at {:.0} m", c.height + p.base, c.d));
    format!("{:.0} m, {:.0}% dead ground, {end}{crest}", p.length, p.blocked_share() * 100.0)
}

/// Draw the chart into `size` (points). Hover shows a readout.
pub fn profile_chart(ui: &mut egui::Ui, p: &Profile, size: Vec2) -> ChartOutput {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let mut hover = None;
    if !ui.is_rect_visible(rect) {
        return ChartOutput { response, hover };
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, Color32::from_rgb(12, 14, 17));
    if p.samples.len() < 2 {
        painter.text(rect.center(), Align2::CENTER_CENTER, "No line drawn", FontId::proportional(11.0), style::TEXT_DIM);
        return ChartOutput { response, hover };
    }
    let sc = Scale::fit(p, rect);
    let small = FontId::proportional(9.5);
    // grid and axis labels
    let hstep = nice_step(sc.hi - sc.lo, 3.0);
    let mut h = (sc.lo / hstep).ceil() * hstep;
    while h <= sc.hi {
        let y = sc.y(h);
        painter.line_segment([Pos2::new(sc.plot.left(), y), Pos2::new(sc.plot.right(), y)], Stroke::new(1.0, Color32::from_white_alpha(14)));
        painter.text(Pos2::new(sc.plot.left() - 3.0, y), Align2::RIGHT_CENTER, format!("{:.0}", h + p.base), small.clone(), style::TEXT_DIM);
        h += hstep;
    }
    let dstep = nice_step(sc.length, 4.0);
    let mut d = 0.0;
    while d <= sc.length + 0.5 {
        let x = sc.x(d);
        painter.text(Pos2::new(x, sc.plot.bottom() + 2.0), Align2::CENTER_TOP, format!("{:.0}", d), small.clone(), style::TEXT_DIM);
        d += dstep;
    }
    // dead ground: a red wash behind everything
    for b in &p.blocked {
        let r = Rect::from_min_max(Pos2::new(sc.x(b.from), sc.plot.top()), Pos2::new(sc.x(b.to), sc.plot.bottom()));
        painter.rect_filled(r, 0.0, DEAD.gamma_multiply(0.16));
    }
    // ground and obstacles as columns, one per sample gap (the outline is rarely convex)
    let bottom = sc.plot.bottom();
    for w in p.samples.windows(2) {
        let (x0, x1) = (sc.x(w[0].d), sc.x(w[1].d));
        let quad = |a: f32, b: f32, base0: f32, base1: f32, fill: Color32| {
            Shape::convex_polygon(
                vec![Pos2::new(x0, base0), Pos2::new(x0, sc.y(a)), Pos2::new(x1, sc.y(b)), Pos2::new(x1, base1)],
                fill,
                Stroke::NONE,
            )
        };
        painter.add(quad(w[0].ground, w[1].ground, bottom, bottom, GROUND_FILL));
        if w[0].obstacle() > 0.3 || w[1].obstacle() > 0.3 {
            painter.add(quad(w[0].top, w[1].top, sc.y(w[0].ground), sc.y(w[1].ground), OBSTACLE_FILL));
        }
    }
    // the ground line, green where someone standing there is seen and red where not
    for w in p.samples.windows(2) {
        let col = if w[0].visible && w[1].visible { SEEN } else { DEAD };
        painter.line_segment([sc.to_screen(w[0].d, w[0].ground), sc.to_screen(w[1].d, w[1].ground)], Stroke::new(2.0, col));
    }
    // the sightline from the start's eye to the end's eye, red past where something cuts it
    let a = &p.samples[0];
    let z = &p.samples[p.samples.len() - 1];
    let cut = p.first_block.unwrap_or(p.length);
    let at_cut = a.ray + (z.ray - a.ray) * (cut / p.length);
    painter.extend(Shape::dashed_line(&[sc.to_screen(0.0, a.ray), sc.to_screen(cut, at_cut)], Stroke::new(1.2, style::TEXT), 5.0, 4.0));
    if p.first_block.is_some() {
        painter.extend(Shape::dashed_line(&[sc.to_screen(cut, at_cut), sc.to_screen(p.length, z.ray)], Stroke::new(1.2, DEAD), 5.0, 4.0));
        painter.circle_filled(sc.to_screen(cut, at_cut), 3.0, DEAD);
    }
    painter.circle_filled(sc.to_screen(0.0, a.ray), 3.0, style::FRIEND_TEXT);
    painter.circle_stroke(sc.to_screen(p.length, z.ray), 3.0, Stroke::new(1.5, style::TEXT));
    // the crest
    if let Some(c) = p.crest {
        let q = sc.to_screen(c.d, c.height);
        painter.add(Shape::convex_polygon(
            vec![q + Vec2::new(0.0, -2.0), q + Vec2::new(4.0, -9.0), q + Vec2::new(-4.0, -9.0)],
            style::ACTIVE,
            Stroke::new(1.0, Color32::from_black_alpha(200)),
        ));
    }
    // the readout under the pointer
    if let Some(m) = response.hover_pos().filter(|m| sc.plot.expand(2.0).contains(*m)) {
        let d = sc.distance_at(m.x);
        if let Some(s) = p.at(d) {
            hover = p.samples.iter().position(|q| std::ptr::eq(q, s));
            let x = sc.x(s.d);
            painter.line_segment([Pos2::new(x, sc.plot.top()), Pos2::new(x, sc.plot.bottom())], Stroke::new(1.0, Color32::from_white_alpha(90)));
            painter.circle_filled(sc.to_screen(s.d, s.ground), 3.5, if s.visible { SEEN } else { DEAD });
            let text = readout(p, s);
            let anchor = if x > sc.plot.center().x { Align2::RIGHT_TOP } else { Align2::LEFT_TOP };
            let pos = Pos2::new(if anchor == Align2::RIGHT_TOP { x - 5.0 } else { x + 5.0 }, sc.plot.top() + 1.0);
            let galley = painter.layout_no_wrap(text, FontId::proportional(10.5), style::TEXT);
            let r = anchor.anchor_size(pos, galley.size()).expand(3.0);
            painter.rect_filled(r, 2.0, Color32::from_black_alpha(210));
            painter.galley(r.min + Vec2::splat(3.0), galley, style::TEXT);
        }
    }
    ChartOutput { response, hover }
}

#[cfg(test)]
mod tests {
    use super::*;
    use squadprob_core::profile::{sample_elevation_profile, ProfileParams};
    use squadprob_core::viewshed::Surface;

    fn ridge_profile() -> Profile {
        let s = Surface::from_fn(1000.0, 1000.0, 2.0, 100.0, |x, _| (40.0 - (x - 300.0).abs() * 0.4).max(0.0));
        sample_elevation_profile(&s, &[(100.0, 500.0), (600.0, 500.0)], &ProfileParams::default())
    }

    #[test]
    fn nice_steps_are_round() {
        assert_eq!(nice_step(500.0, 4.0), 100.0);
        assert_eq!(nice_step(1000.0, 4.0), 200.0);
        assert_eq!(nice_step(45.0, 3.0), 20.0);
        assert_eq!(nice_step(8.0, 4.0), 2.0);
        assert_eq!(nice_step(0.0, 4.0), 1.0);
    }

    #[test]
    fn scale_maps_both_ways() {
        let p = ridge_profile();
        let sc = Scale::fit(&p, Rect::from_min_size(Pos2::ZERO, Vec2::new(340.0, 120.0)));
        assert_eq!(sc.x(0.0), sc.plot.left());
        assert!((sc.x(p.length) - sc.plot.right()).abs() < 1e-3);
        assert!((sc.distance_at(sc.x(250.0)) - 250.0).abs() < 1e-2);
        assert_eq!(sc.distance_at(-100.0), 0.0);
        // everything drawn fits inside the plot
        for s in &p.samples {
            let q = sc.to_screen(s.d, s.top.max(s.ray));
            assert!(sc.plot.contains(q), "{q:?}");
        }
        assert!(sc.y(sc.lo) > sc.y(sc.hi), "higher is up");
    }

    #[test]
    fn flat_ground_gets_at_least_ten_metres_of_height() {
        let s = Surface::new(500.0, 500.0, None, 2.0);
        let p = sample_elevation_profile(&s, &[(10.0, 10.0), (400.0, 10.0)], &ProfileParams::default());
        let sc = Scale::fit(&p, Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 100.0)));
        assert!(sc.hi - sc.lo >= 10.0);
    }

    #[test]
    fn readout_and_summary_say_what_is_seen() {
        let p = ridge_profile();
        let near = readout(&p, p.at(150.0).unwrap());
        assert!(near.starts_with("150 m, ground 120 m") && near.contains("in sight"), "{near}");
        let far = readout(&p, p.at(300.0).unwrap());
        assert!(far.contains("hidden below"), "{far}");
        let sum = summary(&p);
        assert!(sum.contains("end hidden") && sum.contains("crest 140 m at 200 m"), "{sum}");
        assert_eq!(summary(&Profile::default()), "No line drawn");
    }

    #[test]
    fn chart_draws_with_and_without_a_line() {
        let ctx = egui::Context::default();
        let p = ridge_profile();
        let mut drawn = 0;
        ctx.run_ui(Default::default(), |ui| {
            let out = profile_chart(ui, &p, Vec2::new(320.0, 110.0));
            assert!(out.hover.is_none(), "no pointer, no readout");
            profile_chart(ui, &Profile::default(), Vec2::new(320.0, 110.0));
            drawn += 1;
        }).textures_delta.clear();
        assert_eq!(drawn, 1);
    }
}
