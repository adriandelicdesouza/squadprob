//! Bearing marks (#365): a call such as "contact, 245 from me", which gives a direction and no distance.
//!
//! The mark stands where the caller is. [`calls`] says which calls are about the same enemy: made close
//! together in time, with lines that cross in view of every caller. [`areas`] turns each into the ground the
//! enemy may be on: the lines, as wide as a compass is misread, where the callers can see, and more where
//! enemies were already likely. `field` then spreads and fades that area like a Seen mark.

use crate::field::{evaluate_before, ModelInput};
use crate::grid::Mobility;
use crate::session::{Bearing, EditState, FlagEvent, Mark, MarkId, MarkKind};
use crate::sight::{Sight, CLOSE_M};
use crate::viewshed::Viewshed;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;

/// How far out a call with no distance reaches (m). A guess: infantry contacts are called much nearer.
pub const RANGE_M: f32 = 800.0;
/// Enemies called at this distance are already less likely than close ones (m, one sigma). A guess.
const NEAR_M: f32 = 400.0;
/// A called distance is about this far off, as a share of it. A guess (the error #365 was tested with).
const DIST_ERR: f32 = 0.35;
/// Two calls this far apart in time can still be about the same enemy (s). A guess.
const PAIR_S: f32 = 90.0;
/// Callers closer together than this don't make a crossing: their lines leave from the same spot (m).
const PAIR_APART_M: f32 = 25.0;
/// Share of the likelihood that ignores where enemies were thought to be, so a call can surprise us.
const SURPRISE: f32 = 0.25;
/// The area is handed to the spreading model as at most this many spots, this far apart (m).
const SPOTS: usize = 12;
const SPOT_M: f32 = 60.0;

/// One caller: where they stand, what they called and what they can see from there.
struct Caller<'a> {
    x: f32,
    y: f32,
    b: Bearing,
    range: f32,
    view: Option<Arc<Viewshed>>,
    sight: Option<&'a Sight>,
}

impl<'a> Caller<'a> {
    fn new(m: &Mark, sight: Option<&'a Sight>) -> Option<Caller<'a>> {
        let b = m.bearing?;
        // a called distance may be further out than anyone would guess
        let range = b.dist.map_or(RANGE_M, |d| RANGE_M.max(d * (1.0 + 2.0 * DIST_ERR)).min(3.0 * RANGE_M));
        Some(Caller { x: m.x, y: m.y, b, range, view: None, sight }.with_view())
    }

    fn with_view(mut self) -> Self {
        self.view = self.sight.map(|s| s.from(self.x, self.y, self.range));
        self
    }

    /// Distance to a point, and how many reading errors it is off the called line. None out of range.
    fn off(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (dx, dy) = (x - self.x, y - self.y);
        let d = dx.hypot(dy);
        if d < 1.0 || d > self.range {
            return None;
        }
        let deg = dx.atan2(-dy).to_degrees();
        let off = (deg - self.b.deg + 180.0).rem_euclid(360.0) - 180.0;
        Some((d, off.abs() / self.b.err.max(0.5)))
    }

    fn sees(&self, x: f32, y: f32, d: f32) -> bool {
        d <= CLOSE_M || self.view.as_ref().is_none_or(|v| v.seen_at(x, y))
    }

    /// How well an enemy at this point fits the call, 0 where the caller can't see it.
    fn fit(&self, x: f32, y: f32) -> f32 {
        let Some((d, off)) = self.off(x, y).filter(|o| o.1 <= 3.0) else { return 0.0 };
        if !self.sees(x, y, d) {
            return 0.0;
        }
        let far = match self.b.dist {
            Some(at) => (d - at) / (DIST_ERR * at).max(20.0),
            None => d / NEAR_M,
        };
        (-0.5 * (off * off + far * far)).exp()
    }

    /// Points fanned out over the called line, two reading errors to each side.
    fn fan(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        const STEP: f32 = 8.0;
        (1..=(self.range / STEP) as i32).flat_map(move |k| {
            (-4..=4).map(move |j| {
                let a = (self.b.deg + j as f32 * 0.5 * self.b.err).to_radians();
                (self.x + a.sin() * k as f32 * STEP, self.y - a.cos() * k as f32 * STEP)
            })
        })
    }
}

/// Where lines cross in view of all the callers: the middle of that ground, None when there is none.
fn crossing(callers: &[Caller]) -> Option<(f32, f32)> {
    let (last, rest) = callers.split_last()?;
    let (mut sx, mut sy, mut sum) = (0.0, 0.0, 0.0);
    for (x, y) in last.fan() {
        let on_all = rest.iter().chain([last]).all(|c| c.off(x, y).is_some_and(|(d, off)| off <= 2.01 && c.sees(x, y, d)));
        if on_all {
            let w = callers.iter().map(|c| c.fit(x, y)).product::<f32>().max(1e-9);
            sx += x * w;
            sy += y * w;
            sum += w;
        }
    }
    (sum > 0.0).then(|| (sx / sum, sy / sum))
}

/// One bearing mark and the calls it goes with.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: MarkId,
    pub t: f32,
    /// Earlier calls about the same enemy.
    pub with: Vec<MarkId>,
    /// Where its line crosses theirs.
    pub cross: Option<(f32, f32)>,
    /// The next call about the same enemy and its time: from then on that one's area stands for both.
    pub joined: Option<(MarkId, f32)>,
}

/// Every bearing mark in time order, each with the earlier calls about the same enemy. A mark set apart by
/// hand (`solo`) goes with none.
pub fn calls(marks: &[Mark], sight: Option<&Sight>) -> Vec<Call> {
    let mut ms: Vec<&Mark> = marks.iter().filter(|m| m.kind == MarkKind::Bearing && m.bearing.is_some()).collect();
    ms.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.id.cmp(&b.id)));
    let find = |id: MarkId| ms.iter().copied().find(|m| m.id == id);
    let mut out: Vec<Call> = Vec::with_capacity(ms.len());
    for m in &ms {
        let mut call = Call { id: m.id, t: m.t, with: Vec::new(), cross: None, joined: None };
        if !m.solo {
            // the latest call it fits with, and everything that one already goes with
            for prev in out.iter_mut().rev().take_while(|p| m.t - p.t <= PAIR_S) {
                let mut ids = prev.with.clone();
                ids.push(prev.id);
                let group: Vec<&Mark> = ids.iter().filter_map(|id| find(*id)).collect();
                let fits = prev.joined.is_none()
                    && group.iter().all(|g| !g.solo && g.end.is_none_or(|e| e > m.t) && (g.x - m.x).hypot(g.y - m.y) >= PAIR_APART_M);
                if !fits {
                    continue;
                }
                let callers: Vec<Caller> = group.iter().copied().chain([*m]).filter_map(|g| Caller::new(g, sight)).collect();
                if let Some(at) = crossing(&callers) {
                    prev.joined = Some((m.id, m.t));
                    call.with = ids;
                    call.cross = Some(at);
                    break;
                }
            }
        }
        out.push(call);
    }
    out
}

/// Whether the caller can see any ground along the called line, further out than right around them.
pub fn in_sight(m: &Mark, sight: &Sight) -> bool {
    Caller::new(m, Some(sight)).is_some_and(|c| c.fan().any(|(x, y)| c.off(x, y).is_some_and(|(d, _)| d > CLOSE_M && c.sees(x, y, d))))
}

/// The ground a call points at, as shares that add up to 1. Empty when the callers see none of it.
#[derive(Debug, Default, PartialEq)]
pub struct Shape {
    pub cells: Vec<(usize, f32)>,
    /// The same as a few spots, for the model to spread from.
    pub spots: Vec<(f32, f32, f32)>,
}

/// A call's area and when it counts.
#[derive(Debug, Clone)]
pub struct Area {
    pub shape: Arc<Shape>,
    pub t: f32,
    /// From when a later call or the mark's end takes its place.
    pub until: Option<f32>,
    pub count: u32,
}

impl Area {
    pub fn active_at(&self, t: f32) -> bool {
        self.t <= t && self.until.is_none_or(|u| u > t)
    }
}

/// All that a shape depends on, to know when an old one still holds.
struct Key {
    inp: ModelInput,
    callers: Vec<Mark>,
    before: Vec<Mark>,
    flags: Vec<FlagEvent>,
}

impl Key {
    fn same(&self, o: &Key) -> bool {
        let (a, b) = (&self.inp, &o.inp);
        Arc::ptr_eq(&a.grid, &b.grid)
            && Arc::ptr_eq(&a.layer, &b.layer)
            && Arc::ptr_eq(&a.enemy_vehicles, &b.enemy_vehicles)
            && Arc::ptr_eq(&a.enemy_roster, &b.enemy_roster)
            && match (&a.sight, &b.sight) {
                (Some(x), Some(y)) => Arc::ptr_eq(x, y),
                (None, None) => true,
                _ => false,
            }
            && (a.my_team, a.rules, a.cfg) == (b.my_team, b.rules, b.cfg)
            && self.callers == o.callers
            && self.before == o.before
            && self.flags == o.flags
    }
}

/// Shapes worked out before. Each needs the presence before its call, a whole evaluation, so they are kept
/// while nothing they depend on changes. Clones share them.
#[derive(Clone, Default)]
pub struct ShapeCache(Arc<Mutex<HashMap<MarkId, (Key, Arc<Shape>)>>>);

/// The areas of all calls made up to `t`, in time order.
pub(crate) fn areas(inp: &ModelInput, t: f32) -> Vec<Area> {
    let marks = &inp.state.marks;
    if !marks.iter().any(|m| m.kind == MarkKind::Bearing && m.t <= t) {
        return Vec::new();
    }
    let calls = calls(marks, inp.sight.as_deref());
    let mark = |id: MarkId| marks.iter().find(|m| m.id == id);
    let mut out: Vec<(MarkId, Area)> = Vec::new();
    // the other frame workers wait here, and then find the shapes done
    let mut cache = inp.shapes.0.lock();
    cache.retain(|id, _| mark(*id).is_some());
    for c in calls.iter().filter(|c| c.t <= t) {
        let group: Vec<&Mark> = c.with.iter().chain([&c.id]).filter_map(|id| mark(*id)).collect();
        let before: Vec<Mark> = marks.iter().filter(|m| m.t <= c.t && !group.iter().any(|g| g.id == m.id)).cloned().collect();
        let flags: Vec<FlagEvent> = inp.state.flag_events.iter().filter(|e| e.t <= c.t).cloned().collect();
        // without the cache itself, which would then hold on to itself
        let own = ModelInput { state: Default::default(), shapes: Default::default(), ..inp.clone() };
        let key = Key { inp: own, callers: group.iter().map(|m| (*m).clone()).collect(), before, flags };
        let shape = match cache.get(&c.id).filter(|(k, _)| k.same(&key)) {
            Some((_, s)) => s.clone(),
            None => {
                let state = EditState { marks: key.before.clone(), flag_events: key.flags.clone(), ..Default::default() };
                let past = ModelInput { state: Arc::new(state), ..inp.clone() };
                let known: Vec<Area> = out.iter().filter(|(id, _)| !c.with.contains(id)).map(|(_, a)| a.clone()).collect();
                let s = Arc::new(shape(inp, &group, &evaluate_before(&past, c.t, &known)));
                cache.insert(c.id, (key, s.clone()));
                s
            }
        };
        let ends = group.iter().filter_map(|m| m.end).chain(c.joined.map(|j| j.1));
        let until = ends.min_by(f32::total_cmp);
        let count = group.iter().map(|m| m.count).max().unwrap_or(1);
        out.push((c.id, Area { shape, t: c.t, until, count }));
    }
    out.into_iter().map(|(_, a)| a).collect()
}

/// `presence`: expected enemies per cell just before the call.
fn shape(inp: &ModelInput, group: &[&Mark], presence: &[f32]) -> Shape {
    let g = &*inp.grid;
    let callers: Vec<Caller> = group.iter().filter_map(|m| Caller::new(m, inp.sight.as_deref())).collect();
    let Some(last) = callers.last() else { return Shape::default() };
    let foot = g.speed(Mobility::Infantry);
    let col = |v: f32, n: usize| ((v / g.cell).max(0.0) as usize).min(n - 1);
    let mut cells: Vec<(usize, f32)> = Vec::new();
    for j in col(last.y - last.range, g.h)..=col(last.y + last.range, g.h) {
        for i in col(last.x - last.range, g.w)..=col(last.x + last.range, g.w) {
            let c = j * g.w + i;
            if foot[c] <= 0.0 {
                continue;
            }
            // a line is narrower than a cell close to the caller, so look at 16 spots in each
            let at = |k: usize| (k as f32 + 0.5) / 4.0;
            let fit: f32 = (0..16)
                .map(|k| {
                    let (x, y) = ((i as f32 + at(k % 4)) * g.cell, (j as f32 + at(k / 4)) * g.cell);
                    callers.iter().map(|o| o.fit(x, y)).product::<f32>()
                })
                .sum();
            if fit > 0.0 {
                cells.push((c, fit));
            }
        }
    }
    let total: f32 = cells.iter().map(|c| c.1).sum();
    if total <= 0.0 {
        return Shape::default();
    }
    let mean = cells.iter().map(|&(c, w)| w * presence[c]).sum::<f32>() / total;
    if mean > 0.0 {
        for (c, w) in &mut cells {
            *w *= SURPRISE + (1.0 - SURPRISE) * presence[*c] / mean;
        }
    }
    let total: f32 = cells.iter().map(|c| c.1).sum();
    cells.iter_mut().for_each(|c| c.1 /= total);
    cells.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut spots: Vec<(f32, f32, f32)> = Vec::new();
    for &(c, w) in &cells {
        let (x, y) = g.center(c);
        let d = |s: &(f32, f32, f32)| (s.0 - x).hypot(s.1 - y);
        let near = (0..spots.len()).min_by(|&a, &b| d(&spots[a]).total_cmp(&d(&spots[b])));
        match near {
            Some(k) if spots.len() == SPOTS || d(&spots[k]) <= SPOT_M => spots[k].2 += w,
            _ => spots.push((x, y, w)),
        }
    }
    Shape { cells, spots }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::evaluate;
    use crate::field::tests_support::test_input;
    use crate::viewshed::Surface;

    fn call(id: MarkId, x: f32, y: f32, t: f32, deg: f32) -> Mark {
        Mark { bearing: Some(Bearing::new(deg)), ..Mark::new(id, MarkKind::Bearing, x, y, t) }
    }

    /// Flat ground with a 10 m wall across the map at `x`.
    fn wall(x: f32) -> Arc<Sight> {
        let mut s = Surface::new(2000.0, 2000.0, None, 4.0);
        for k in 0..500 {
            s.raise(x, k as f32 * 4.0 + 2.0, 10.0);
        }
        Arc::new(Sight::new(Arc::new(s), true))
    }

    /// Expected enemies from the marks alone within `r` of a point.
    fn near(inp: &ModelInput, t: f32, x: f32, y: f32, r: f32) -> f32 {
        let f = evaluate(inp, t);
        (0..f.w * f.h)
            .filter(|c| {
                let (cx, cy) = inp.grid.center(*c);
                (cx - x).hypot(cy - y) <= r
            })
            .map(|c| f.intel[c])
            .sum()
    }

    #[test]
    fn one_bearing_shades_its_line_only() {
        // due east is 090 on a compass
        let inp = test_input(vec![call(1, 600.0, 600.0, 300.0, 90.0)]);
        assert!(near(&inp, 300.0, 750.0, 600.0, 40.0) > 0.03);
        assert_eq!(near(&inp, 300.0, 450.0, 600.0, 100.0), 0.0, "behind the caller");
        assert_eq!(near(&inp, 300.0, 600.0, 850.0, 100.0), 0.0, "off to the side");
        let all = near(&inp, 300.0, 1000.0, 1000.0, 3000.0);
        assert!((all - 1.0).abs() < 0.02, "one enemy in all: {all}");
        assert_eq!(near(&inp, 299.0, 750.0, 600.0, 400.0), 0.0, "nothing before the call");
    }

    #[test]
    fn a_called_distance_narrows_it() {
        let open = test_input(vec![call(1, 600.0, 600.0, 300.0, 90.0)]);
        let mut m = call(1, 600.0, 600.0, 300.0, 90.0);
        m.bearing.as_mut().unwrap().dist = Some(300.0);
        let told = test_input(vec![m]);
        assert!(near(&told, 300.0, 900.0, 600.0, 100.0) > 1.5 * near(&open, 300.0, 900.0, 600.0, 100.0));
    }

    #[test]
    fn enemies_already_likely_draw_the_area() {
        let mut hab = Mark::new(2, MarkKind::Hab, 900.0, 600.0, 0.0);
        hab.end = None;
        let plain = areas(&test_input(vec![call(1, 600.0, 600.0, 300.0, 90.0)]), 300.0);
        let drawn = areas(&test_input(vec![hab, call(1, 600.0, 600.0, 300.0, 90.0)]), 300.0);
        let inp = test_input(vec![]);
        let at = |a: &[Area]| a[0].shape.cells.iter().filter(|c| (inp.grid.center(c.0).0 - 900.0).abs() < 60.0).map(|c| c.1).sum::<f32>();
        assert!(at(&drawn) > 1.5 * at(&plain), "{} {}", at(&drawn), at(&plain));
    }

    #[test]
    fn hidden_ground_is_not_shaded() {
        let mut inp = test_input(vec![call(1, 600.0, 600.0, 300.0, 90.0)]);
        inp.sight = Some(wall(800.0));
        // the wall stands at 800 m; the cells there are 20 m wide
        assert!(near(&inp, 300.0, 700.0, 600.0, 60.0) > 0.1);
        assert_eq!(near(&inp, 300.0, 1150.0, 600.0, 300.0), 0.0, "behind the wall");
        assert!(in_sight(&inp.state.marks[0], inp.sight.as_ref().unwrap()));
        // a caller right behind the wall sees nothing along the line
        let blind = call(2, 790.0, 600.0, 300.0, 90.0);
        assert!(!in_sight(&blind, inp.sight.as_ref().unwrap()));
    }

    #[test]
    fn two_crossing_bearings_give_one_area() {
        // 090 from (600, 600) and 000 from (900, 900) cross at (900, 600)
        let (a, b) = (call(1, 600.0, 600.0, 300.0, 90.0), call(2, 900.0, 900.0, 320.0, 0.0));
        let c = calls(&[a.clone(), b.clone()], None);
        assert_eq!((c[0].joined, &c[1].with), (Some((2, 320.0)), &vec![1]));
        let (x, y) = c[1].cross.unwrap();
        assert!((x - 900.0).hypot(y - 600.0) < 30.0, "{x} {y}");
        let inp = test_input(vec![a.clone(), b.clone()]);
        let all = near(&inp, 320.0, 1000.0, 1000.0, 3000.0);
        assert!((all - 1.0).abs() < 0.02, "still one enemy: {all}");
        assert!(near(&inp, 320.0, 900.0, 600.0, 80.0) > 0.9);
        // before the second call the first one stands alone
        assert!(near(&inp, 310.0, 900.0, 600.0, 80.0) < 0.5);

        // split by hand: two enemies on two lines
        let solo = Mark { solo: true, ..b };
        assert!(calls(&[a.clone(), solo.clone()], None).iter().all(|c| c.with.is_empty() && c.joined.is_none()));
        let all = near(&test_input(vec![a, solo]), 320.0, 1000.0, 1000.0, 3000.0);
        assert!(all > 1.8, "{all}");
    }

    #[test]
    fn calls_that_do_not_match_stay_apart() {
        let a = call(1, 600.0, 600.0, 300.0, 90.0);
        let paired = |b: Mark, s: Option<&Sight>| !calls(&[a.clone(), b], s)[1].with.is_empty();
        assert!(!paired(call(2, 600.0, 900.0, 310.0, 180.0), None), "lines that never meet");
        assert!(!paired(call(2, 900.0, 900.0, 500.0, 0.0), None), "minutes later");
        assert!(!paired(call(2, 605.0, 600.0, 310.0, 100.0), None), "from the same spot");
        assert!(!paired(call(2, 900.0, 900.0, 310.0, 0.0), Some(&*wall(800.0))), "out of the first caller's view");
        let gone = Mark { end: Some(305.0), ..a.clone() };
        assert!(calls(&[gone, call(2, 900.0, 900.0, 310.0, 0.0)], None)[1].with.is_empty(), "that one had left");
    }

    #[test]
    fn a_third_bearing_joins_the_pair() {
        let ms = [call(1, 600.0, 600.0, 300.0, 90.0), call(2, 900.0, 900.0, 310.0, 0.0), call(3, 900.0, 300.0, 320.0, 180.0)];
        let c = calls(&ms, None);
        assert_eq!(c[2].with, vec![1, 2]);
        assert!((near(&test_input(ms.to_vec()), 320.0, 1000.0, 1000.0, 3000.0) - 1.0).abs() < 0.02);
    }

    #[test]
    fn it_fades_and_ends() {
        let m = call(1, 600.0, 600.0, 300.0, 90.0);
        let sum = |m: &Mark, t: f32| near(&test_input(vec![m.clone()]), t, 1000.0, 1000.0, 3000.0);
        assert!(sum(&m, 900.0) < 0.5 * sum(&m, 300.0));
        assert_eq!(sum(&Mark { end: Some(400.0), ..m }, 410.0), 0.0);
    }

    /// The caller's own squad sees the ground it calls on. That must not wipe the call out.
    #[test]
    fn the_callers_own_eyes_do_not_clear_it() {
        let squad = Mark::new(1, MarkKind::Friendly, 600.0, 600.0, 100.0);
        let mut m = call(2, 600.0, 600.0, 300.0, 90.0);
        m.bearing.as_mut().unwrap().dist = Some(100.0);
        let checked = Mark { r: Some(150.0), ..Mark::new(3, MarkKind::Cleared, 700.0, 600.0, 305.0) };
        assert!(near(&test_input(vec![squad.clone(), m.clone()]), 306.0, 700.0, 600.0, 90.0) > 0.7);
        // someone looking there afterwards does
        assert!(near(&test_input(vec![squad, m, checked]), 306.0, 700.0, 600.0, 90.0) < 0.1);
    }

    #[test]
    fn shapes_are_kept_until_something_before_them_changes() {
        let inp = test_input(vec![call(1, 600.0, 600.0, 300.0, 90.0)]);
        let first = areas(&inp, 300.0)[0].shape.clone();
        let with = |m: Mark| {
            let mut st = (*inp.state).clone();
            st.marks.push(m);
            areas(&ModelInput { state: Arc::new(st), ..inp.clone() }, 400.0)[0].shape.clone()
        };
        assert!(Arc::ptr_eq(&first, &with(Mark::new(9, MarkKind::Seen, 900.0, 600.0, 350.0))), "a later mark");
        assert!(!Arc::ptr_eq(&first, &with(Mark::new(9, MarkKind::Seen, 900.0, 600.0, 250.0))), "an earlier mark");
    }
}
