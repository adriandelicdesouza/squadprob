//! Where the enemy's hidden FOB radio is, from the HABs we found (#157).
//!
//! A HAB can only be built within `FOB_RADIUS` of a FOB radio. An enemy HAB with no FOB mark in
//! range therefore proves there is a radio nearby that nobody has found. The search area is the
//! build range around the HAB, weighted by what else is known:
//!   * no radio in water, a protection or no-deploy zone, or closer to a known enemy FOB than the
//!     map's FOB spacing allows;
//!   * emplacements need the radio within the same range, so ones seen this match and the likely
//!     spots (`emplacement`) pull it towards them;
//!   * FOBs from past matches, ours and theirs, mark ground people like (`fobmodel`);
//!   * one radio may serve several HABs, and HABs too close together for two radios must share one;
//!   * ground we cleared is unlikely, less so the longer before the HAB was seen we checked it.
//!
//! With none of that known, every buildable spot in range is equally likely.

use crate::data::Layer;
use crate::emplacement::{buildable, fob_coupling, FOB_EMPLACEMENT_RADIUS, FOB_RADIUS};
use crate::grid::point_in_poly;
use crate::rules::{Attribution, Factor, Source};
use crate::session::{FriendlyKind, Mark, MarkId, MarkKind};

/// Side of one search cell (m).
pub const CELL: f32 = 5.0;
/// A reported spot is a circle of this radius: about what a squad sweeps in one go.
pub const SPOT_R: f32 = 40.0;
/// How much likelier a cell gets for each further HAB (or seen emplacement) one radio there explains.
const SHARED: f32 = 3.0;

/// Whether `m` is a FOB radio mark of the side that `hab` belongs to.
fn radio_for(hab: &Mark, m: &Mark) -> bool {
    match hab.kind {
        MarkKind::Hab => m.kind == MarkKind::Fob,
        MarkKind::Friendly => hab.friendly == Some(FriendlyKind::Hab) && m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Fob),
        _ => false,
    }
}

fn is_hab(m: &Mark) -> bool {
    m.kind == MarkKind::Hab || (m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Hab))
}

/// The FOB mark a HAB stands at: the nearest of its side in build range that wasn't already gone
/// when the HAB was marked. A radio destroyed later still counts: its HAB went with it.
pub fn radio_of<'a>(hab: &Mark, marks: &'a [Mark]) -> Option<&'a Mark> {
    marks
        .iter()
        .filter(|f| radio_for(hab, f) && f.end.is_none_or(|e| e > hab.t))
        .map(|f| ((f.x - hab.x).hypot(f.y - hab.y), f))
        .filter(|(d, _)| *d <= FOB_RADIUS)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, f)| f)
}

/// Point every HAB's `fob` at its radio again, after marks were placed, moved or deleted.
pub fn relink(marks: &mut [Mark]) {
    let links: Vec<(usize, Option<MarkId>)> =
        marks.iter().enumerate().filter(|(_, m)| is_hab(m)).map(|(i, m)| (i, radio_of(m, marks).map(|f| f.id))).collect();
    for (i, l) in links {
        marks[i].fob = l;
    }
}

/// Whether one of our own HABs could stand at (x, y) at time `t`: a live FOB of ours is in range.
pub fn our_fob_in_range(marks: &[Mark], x: f32, y: f32, t: f32) -> bool {
    marks
        .iter()
        .any(|m| m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Fob) && m.active_at(t) && (m.x - x).hypot(m.y - y) <= FOB_RADIUS)
}

/// Whether moving `moved` by `d` leaves one of our HABs without one of our FOBs in range at `t`. A HAB that
/// moves is checked where it lands. A HAB that stays put is checked only when it was in range before and the
/// move takes it out, so moving a FOB away from its HABs is refused, and moving the pair together is fine.
pub fn move_strands_hab(marks: &[Mark], moved: &[MarkId], d: (f32, f32), t: f32) -> bool {
    let mut after = marks.to_vec();
    after.iter_mut().filter(|m| moved.contains(&m.id)).for_each(|m| m.shift(d));
    let is_hab = |m: &Mark| m.kind == MarkKind::Friendly && m.friendly == Some(FriendlyKind::Hab);
    let stranded = |m: &Mark| is_hab(m) && !our_fob_in_range(&after, m.x, m.y, t);
    after.iter().any(|m| {
        if moved.contains(&m.id) {
            stranded(m)
        } else {
            m.active_at(t) && stranded(m) && our_fob_in_range(marks, m.x, m.y, t)
        }
    })
}

/// Enemy HABs standing at `t` whose radio wasn't marked by then.
pub fn orphans(marks: &[Mark], t: f32) -> Vec<&Mark> {
    let known: Vec<Mark> = marks.iter().filter(|m| m.kind == MarkKind::Fob && m.t <= t).cloned().collect();
    marks.iter().filter(|m| m.kind == MarkKind::Hab && m.active_at(t) && radio_of(m, &known).is_none()).collect()
}

pub struct Inputs<'a> {
    pub width: f32,
    pub height: f32,
    pub layer: &'a Layer,
    pub my_team: u8,
    /// The match time being looked at, and every mark of the match.
    pub t: f32,
    pub marks: &'a [Mark],
    /// Least distance between two FOB radios of one team on this map (m).
    pub fob_spacing: f32,
    /// FOBs from past matches with how well each fits this one (`fobmodel::Model::weighted`).
    pub past: &'a [(f32, f32, f32)],
    /// Likely emplacement spots with their weight (`emplacement::fitted`).
    pub guns: &'a [(f32, f32, f32)],
    /// 1 where nothing can be built (water, no-go), on a w x h grid of `cell` metres.
    pub blocked: Option<(&'a [u8], usize, usize, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    /// Chance the radio is within `SPOT_R` of here (0..1).
    pub share: f32,
}

/// The search area for one HAB, or for several close enough to share a radio.
#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    /// The HABs: mark id and position.
    pub habs: Vec<(MarkId, f32, f32)>,
    /// Top-left corner of the grid (m), its size in cells, and the chance per cell (sums to 1).
    pub x0: f32,
    pub y0: f32,
    pub w: usize,
    pub h: usize,
    pub p: Vec<f32>,
    pub peak: f32,
    /// The best places to look, best first. Empty when nothing sets one place apart.
    pub spots: Vec<Spot>,
}

impl Search {
    /// Centre of a cell (m).
    pub fn at(&self, i: usize, j: usize) -> (f32, f32) {
        (self.x0 + (i as f32 + 0.5) * CELL, self.y0 + (j as f32 + 0.5) * CELL)
    }

    /// Chance the radio is within `r` of (x, y).
    pub fn within(&self, x: f32, y: f32, r: f32) -> f32 {
        let lo = |v: f32, o: f32| (((v - r - o) / CELL).floor().max(0.0)) as usize;
        let hi = |v: f32, o: f32, n: usize| (((v + r - o) / CELL).ceil().max(0.0) as usize).min(n);
        let mut s = 0.0;
        for j in lo(y, self.y0)..hi(y, self.y0, self.h) {
            for i in lo(x, self.x0)..hi(x, self.x0, self.w) {
                let (cx, cy) = self.at(i, j);
                if (cx - x).hypot(cy - y) <= r {
                    s += self.p[j * self.w + i];
                }
            }
        }
        s
    }
}

fn gauss(d: f32, sigma: f32) -> f32 {
    (-0.5 * (d / sigma) * (d / sigma)).exp()
}

/// One search per group of HABs that could stand at the same radio.
pub fn search(inp: &Inputs) -> Vec<Search> {
    let habs: Vec<(MarkId, f32, f32, f32)> = orphans(inp.marks, inp.t).iter().map(|m| (m.id, m.x, m.y, m.t)).collect();
    // chain HABs whose build ranges touch
    let mut group: Vec<usize> = (0..habs.len()).collect();
    for a in 0..habs.len() {
        for b in 0..a {
            if (habs[a].1 - habs[b].1).hypot(habs[a].2 - habs[b].2) <= 2.0 * FOB_RADIUS {
                let (from, to) = (group[a], group[b]);
                group.iter_mut().filter(|g| **g == from).for_each(|g| *g = to);
            }
        }
    }
    let mut ids: Vec<usize> = group.clone();
    ids.sort_unstable();
    ids.dedup();
    ids.iter()
        .map(|g| {
            let hs: Vec<_> = habs.iter().zip(&group).filter(|(_, k)| *k == g).map(|(h, _)| *h).collect();
            search_group(inp, &hs)
        })
        .collect()
}

fn search_group(inp: &Inputs, habs: &[(MarkId, f32, f32, f32)]) -> Search {
    let fold = |f: fn(&(MarkId, f32, f32, f32)) -> f32, op: fn(f32, f32) -> f32, z: f32| habs.iter().map(f).fold(z, op);
    let x0 = fold(|h| h.1, f32::min, f32::INFINITY) - FOB_RADIUS;
    let y0 = fold(|h| h.2, f32::min, f32::INFINITY) - FOB_RADIUS;
    let w = ((fold(|h| h.1, f32::max, f32::NEG_INFINITY) + FOB_RADIUS - x0) / CELL).ceil() as usize;
    let h = ((fold(|h| h.2, f32::max, f32::NEG_INFINITY) + FOB_RADIUS - y0) / CELL).ceil() as usize;
    let mut s = Search { habs: habs.iter().map(|h| (h.0, h.1, h.2)).collect(), x0, y0, w, h, p: vec![0.0; w * h], peak: 0.0, spots: Vec::new() };

    let fobs: Vec<&Mark> = inp.marks.iter().filter(|m| m.kind == MarkKind::Fob && m.active_at(inp.t)).collect();
    let seen: Vec<&Mark> = inp.marks.iter().filter(|m| m.kind == MarkKind::Weapon && m.active_at(inp.t)).collect();
    let cleared: Vec<&Mark> = inp.marks.iter().filter(|m| m.kind == MarkKind::Cleared && m.t <= inp.t).collect();
    let near = |x: f32, y: f32| {
        x > x0 - FOB_EMPLACEMENT_RADIUS
            && y > y0 - FOB_EMPLACEMENT_RADIUS
            && x < x0 + w as f32 * CELL + FOB_EMPLACEMENT_RADIUS
            && y < y0 + h as f32 * CELL + FOB_EMPLACEMENT_RADIUS
    };
    let guns: Vec<_> = inp.guns.iter().filter(|g| near(g.0, g.1)).collect();
    // against the best spot around here, not on the map: the HAB already says the FOB is here
    let gmax = guns.iter().map(|g| g.2).fold(0.0, f32::max).max(1e-9);
    let past: Vec<_> = inp.past.iter().filter(|p| near(p.0, p.1)).collect();

    // what the ground says, whichever HAB the radio belongs to; `strict` false drops the spacing
    // and buildable rules, for a HAB marked where they leave nothing
    let ground = |x: f32, y: f32, strict: bool| -> f32 {
        if x < 0.0 || y < 0.0 || x > inp.width || y > inp.height {
            return 0.0;
        }
        if strict && (!buildable(inp.layer, inp.my_team, inp.blocked, x, y) || fobs.iter().any(|f| (f.x - x).hypot(f.y - y) < inp.fob_spacing)) {
            return 0.0;
        }
        let mut v = 1.0;
        // a logged spot counts by how well it fits this match, coupled within 400 m of the FOB
        let g: f32 = guns
            .iter()
            .map(|g| ((g.0 - x).hypot(g.1 - y), g.2))
            .filter(|(d, _)| *d <= FOB_EMPLACEMENT_RADIUS)
            .map(|(d, gw)| gw / gmax * fob_coupling(d) * gauss(d, 60.0))
            .sum();
        v *= 1.0 + 4.0 * g / (g + 1.0);
        // a radio on the same spot as in a past match; marks are rarely better than 40 m
        let o: f32 = past.iter().map(|p| p.2 * gauss((p.0 - x).hypot(p.1 - y), 40.0)).sum();
        v *= 1.0 + 3.0 * o.min(4.0);
        for m in &seen {
            let c = fob_coupling((m.x - x).hypot(m.y - y));
            if c > 0.0 {
                v *= 1.0 + (SHARED - 1.0) * c;
            }
        }
        v
    };
    let mut fill = |strict: bool| {
        for hab in habs {
            // two radios can't be closer than the spacing, so nearby HABs have to share one
            let forced = inp.fob_spacing - 2.0 * FOB_RADIUS;
            let mut one = vec![0.0f32; s.p.len()];
            for j in 0..h {
                for i in 0..w {
                    let (x, y) = s.at(i, j);
                    if (x - hab.1).hypot(y - hab.2) > FOB_RADIUS {
                        continue;
                    }
                    let mut v = ground(x, y, strict);
                    for o in habs.iter().filter(|o| o.0 != hab.0) {
                        if (x - o.1).hypot(y - o.2) <= FOB_RADIUS {
                            v *= SHARED;
                        } else if (o.1 - hab.1).hypot(o.2 - hab.2) < forced {
                            v = 0.0;
                        }
                    }
                    for c in &cleared {
                        let inside = if c.poly.len() >= 3 { point_in_poly(x, y, &c.poly) } else { (c.x - x).hypot(c.y - y) <= c.r.unwrap_or(75.0) };
                        if inside {
                            v *= 1.0 - 0.9 * (-(hab.3 - c.t).max(0.0) / 600.0).exp();
                        }
                    }
                    one[j * w + i] = v;
                }
            }
            let sum: f32 = one.iter().sum();
            if sum > 0.0 {
                for (a, b) in s.p.iter_mut().zip(&one) {
                    *a += b / sum;
                }
            }
        }
    };
    fill(true);
    if s.p.iter().all(|v| *v == 0.0) {
        for j in 0..h {
            for i in 0..w {
                let (x, y) = s.at(i, j);
                if habs.iter().any(|hab| (x - hab.1).hypot(y - hab.2) <= FOB_RADIUS) {
                    s.p[j * w + i] = ground(x, y, false);
                }
            }
        }
    }
    let sum: f32 = s.p.iter().sum();
    if sum > 0.0 {
        s.p.iter_mut().for_each(|v| *v /= sum);
    }
    s.peak = s.p.iter().copied().fold(0.0, f32::max);
    s.spots = find_spots(&s);
    s
}

/// Why the search gives a radio at (x, y) the chance it does (#441). `posterior` is the cell's chance in the
/// `Search` it falls in; `prior` is an even spread over that search's build range. Each factor's `raw_score` is
/// its log-multiplier on the cell (`NEG_INFINITY` when it rules the spot out). Built on request only, from the
/// same rules `search` applies; `search` itself does no extra work. Largest effect first. `None` when no
/// orphan HAB has (x, y) in build range.
pub fn explain_search_spot(inp: &Inputs, x: f32, y: f32) -> Option<Attribution> {
    let searches = search(inp);
    let s = searches.iter().find(|s| s.habs.iter().any(|h| (h.1 - x).hypot(h.2 - y) <= FOB_RADIUS))?;
    let (i, j) = (((x - s.x0) / CELL).floor(), ((y - s.y0) / CELL).floor());
    let in_grid = i >= 0.0 && j >= 0.0 && (i as usize) < s.w && (j as usize) < s.h;
    let posterior = if in_grid { s.p[j as usize * s.w + i as usize] } else { 0.0 };
    let open = s.p.iter().filter(|v| **v > 0.0).count().max(1) as f32;
    let prior = 1.0 / open;

    let mark_src = |m: &Mark| Source::Mark { id: m.id, kind: m.kind.label(), x: m.x, y: m.y };
    let mut out: Vec<Factor> = Vec::new();
    let mut add = |rule: &str, label: &str, w: f32, score: f32, source: Source| {
        if score != 0.0 {
            out.push(Factor { rule_id: rule.into(), label: label.into(), learned_weight: w, raw_score: score, source });
        }
    };
    if x < 0.0 || y < 0.0 || x > inp.width || y > inp.height || !buildable(inp.layer, inp.my_team, inp.blocked, x, y) {
        add("buildable", "Water, protection or no-deploy ground, or off the map", 1.0, f32::NEG_INFINITY, Source::None);
    }
    for f in inp.marks.iter().filter(|m| m.kind == MarkKind::Fob && m.active_at(inp.t)) {
        if (f.x - x).hypot(f.y - y) < inp.fob_spacing {
            add("fob_exclusion", "Within FOB spacing of a known FOB", 1.0, f32::NEG_INFINITY, Source::Exclusion { x: f.x, y: f.y, r: inp.fob_spacing });
        }
    }
    let on = |px: f32, py: f32| (px - s.x0 + FOB_EMPLACEMENT_RADIUS).min(s.x0 + s.w as f32 * CELL + FOB_EMPLACEMENT_RADIUS - px) > 0.0
        && (py - s.y0 + FOB_EMPLACEMENT_RADIUS).min(s.y0 + s.h as f32 * CELL + FOB_EMPLACEMENT_RADIUS - py) > 0.0;
    let guns: Vec<_> = inp.guns.iter().filter(|g| on(g.0, g.1)).collect();
    let gmax = guns.iter().map(|g| g.2).fold(0.0, f32::max).max(1e-9);
    let g: f32 = guns
        .iter()
        .map(|g| ((g.0 - x).hypot(g.1 - y), g.2))
        .filter(|(d, _)| *d <= FOB_EMPLACEMENT_RADIUS)
        .map(|(d, gw)| gw / gmax * fob_coupling(d) * gauss(d, 60.0))
        .sum();
    if let Some(top) = guns.iter().min_by(|a, b| (a.0 - x).hypot(a.1 - y).total_cmp(&(b.0 - x).hypot(b.1 - y))) {
        add("gun_spots", "Likely emplacement spots within 400 m", 1.0, (1.0 + 4.0 * g / (g + 1.0)).ln(), Source::Exclusion { x: top.0, y: top.1, r: FOB_EMPLACEMENT_RADIUS });
    }
    let o: f32 = inp.past.iter().filter(|p| on(p.0, p.1)).map(|p| p.2 * gauss((p.0 - x).hypot(p.1 - y), 40.0)).sum();
    if let Some(p) = inp.past.iter().filter(|p| on(p.0, p.1)).min_by(|a, b| (a.0 - x).hypot(a.1 - y).total_cmp(&(b.0 - x).hypot(b.1 - y))) {
        add("past_fobs", "A radio on the same spot in a past match", 1.0, (1.0 + 3.0 * o.min(4.0)).ln(), Source::Exclusion { x: p.0, y: p.1, r: 40.0 });
    }
    for m in inp.marks.iter().filter(|m| m.kind == MarkKind::Weapon && m.active_at(inp.t)) {
        let c = fob_coupling((m.x - x).hypot(m.y - y));
        if c > 0.0 {
            add("weapon_coupling", "Seen emplacement needs a radio within 400 m", c, (1.0 + (SHARED - 1.0) * c).ln(), mark_src(m));
        }
    }
    let forced = inp.fob_spacing - 2.0 * FOB_RADIUS;
    for hab in s.habs.iter().filter(|h| (h.1 - x).hypot(h.2 - y) <= FOB_RADIUS) {
        for o in s.habs.iter().filter(|o| o.0 != hab.0) {
            let src = inp.marks.iter().find(|m| m.id == o.0).map_or(Source::None, mark_src);
            if (x - o.1).hypot(y - o.2) <= FOB_RADIUS {
                add("shared_hab", "One radio could serve another HAB too", SHARED, SHARED.ln(), src);
            } else if (o.1 - hab.1).hypot(o.2 - hab.2) < forced {
                add("shared_hab", "HABs too close for two radios must share one", SHARED, f32::NEG_INFINITY, src);
            }
        }
        for c in inp.marks.iter().filter(|m| m.kind == MarkKind::Cleared && m.t <= inp.t) {
            let hab_t = inp.marks.iter().find(|m| m.id == hab.0).map_or(inp.t, |m| m.t);
            let inside = if c.poly.len() >= 3 { point_in_poly(x, y, &c.poly) } else { (c.x - x).hypot(c.y - y) <= c.r.unwrap_or(75.0) };
            if inside {
                add("cleared_area", "Ground we cleared before the HAB was seen", 0.9, (1.0 - 0.9 * (-(hab_t - c.t).max(0.0) / 600.0).exp()).ln(), mark_src(c));
            }
        }
    }
    Some(Attribution::sorted(prior, posterior, out))
}

/// Up to three circles worth checking first. Only ones clearly better than an even spread over the
/// area would be: an even area has no best place, and saying so is more use than a random ring.
fn find_spots(s: &Search) -> Vec<Spot> {
    let open = s.p.iter().filter(|v| **v > 0.0).count() as f32;
    if open == 0.0 {
        return Vec::new();
    }
    let even = (std::f32::consts::PI * SPOT_R * SPOT_R / (CELL * CELL) / open).min(1.0);
    let mut left = s.clone();
    let mut out: Vec<Spot> = Vec::new();
    while out.len() < 3 {
        let mut best = Spot { x: 0.0, y: 0.0, share: 0.0 };
        for j in (0..s.h).step_by(2) {
            for i in (0..s.w).step_by(2) {
                if left.p[j * s.w + i] > 0.0 {
                    let (x, y) = s.at(i, j);
                    let share = left.within(x, y, SPOT_R);
                    if share > best.share {
                        best = Spot { x, y, share };
                    }
                }
            }
        }
        if best.share < 1.4 * even || best.share < 0.05 {
            break;
        }
        for j in 0..s.h {
            for i in 0..s.w {
                let (x, y) = s.at(i, j);
                if (x - best.x).hypot(y - best.y) <= 2.0 * SPOT_R {
                    left.p[j * s.w + i] = 0.0;
                }
            }
        }
        out.push(best);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ours(id: MarkId, fk: FriendlyKind, x: f32, y: f32) -> Mark {
        Mark { friendly: Some(fk), ..Mark::new(id, MarkKind::Friendly, x, y, 0.0) }
    }

    #[test]
    fn hab_and_fob_move_together_or_not_at_all() {
        let marks = [ours(1, FriendlyKind::Fob, 0.0, 0.0), ours(2, FriendlyKind::Hab, 50.0, 0.0)];
        // the pair moves as one: the HAB keeps its distance to the FOB
        assert!(!move_strands_hab(&marks, &[1, 2], (800.0, 300.0), 10.0));
        // the FOB alone leaves the HAB 800 m out of range
        assert!(move_strands_hab(&marks, &[1], (800.0, 0.0), 10.0));
        // a small FOB move keeps the HAB in range
        assert!(!move_strands_hab(&marks, &[1], (20.0, 0.0), 10.0));
        // the HAB alone must still land in range of a FOB
        assert!(move_strands_hab(&marks, &[2], (500.0, 0.0), 10.0));
        assert!(!move_strands_hab(&marks, &[2], (60.0, 0.0), 10.0));
    }

    #[test]
    fn move_ignores_hab_already_out_of_range_or_ended() {
        // a HAB already out of range of any FOB is not the move's doing
        let marks = [ours(1, FriendlyKind::Fob, 0.0, 0.0), ours(2, FriendlyKind::Hab, 900.0, 0.0)];
        assert!(!move_strands_hab(&marks, &[1], (10.0, 0.0), 10.0));
        // an ended HAB has no radio to keep
        let mut gone = ours(3, FriendlyKind::Hab, 50.0, 0.0);
        gone.end = Some(5.0);
        let marks = [ours(1, FriendlyKind::Fob, 0.0, 0.0), gone];
        assert!(!move_strands_hab(&marks, &[1], (800.0, 0.0), 10.0));
    }

    fn layer() -> Layer {
        serde_json::from_value(serde_json::json!({
            "rawName": "T", "name": "T", "gamemode": "RAAS", "version": null, "variant": "t",
            "team1": {}, "team2": {}, "slots": [], "edges": [], "lanes": [], "protectionZones": [], "noDeployZones": [], "border": []
        }))
        .unwrap()
    }

    fn mark(id: MarkId, kind: MarkKind, x: f32, y: f32, t: f32) -> Mark {
        Mark::new(id, kind, x, y, t)
    }

    fn inputs<'a>(layer: &'a Layer, marks: &'a [Mark]) -> Inputs<'a> {
        Inputs { width: 4000.0, height: 4000.0, layer, my_team: 1, t: 1000.0, marks, fob_spacing: 400.0, past: &[], guns: &[], blocked: None }
    }

    fn inside_build_range(s: &Search) {
        for j in 0..s.h {
            for i in 0..s.w {
                if s.p[j * s.w + i] > 0.0 {
                    let (x, y) = s.at(i, j);
                    assert!(s.habs.iter().any(|h| (h.1 - x).hypot(h.2 - y) <= FOB_RADIUS));
                }
            }
        }
        assert!((s.p.iter().sum::<f32>() - 1.0).abs() < 1e-3);
    }

    #[test]
    fn nothing_known_is_even_over_the_build_range() {
        let l = layer();
        let m = [mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0)];
        let r = search(&inputs(&l, &m));
        assert_eq!(r.len(), 1);
        inside_build_range(&r[0]);
        let on: Vec<f32> = r[0].p.iter().copied().filter(|v| *v > 0.0).collect();
        assert!(on.iter().all(|v| (v - on[0]).abs() < 1e-9));
        // the whole circle, and no made-up best spot
        assert!((on.len() as f32 * CELL * CELL / (std::f32::consts::PI * FOB_RADIUS * FOB_RADIUS) - 1.0).abs() < 0.02);
        assert!(r[0].spots.is_empty());
    }

    #[test]
    fn a_fob_in_range_ends_the_search_and_deleting_it_brings_it_back() {
        let l = layer();
        let mut m = vec![mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0), mark(2, MarkKind::Fob, 1140.0, 1000.0, 500.0)];
        relink(&mut m);
        assert_eq!(m[0].fob, Some(2));
        assert!(search(&inputs(&l, &m)).is_empty());
        // scrubbed back to before the radio was found
        assert_eq!(orphans(&m, 400.0).len(), 1);
        m[1].x = 1160.0;
        relink(&mut m);
        assert_eq!(m[0].fob, None);
        assert_eq!(search(&inputs(&l, &m)).len(), 1);
        m.pop();
        assert_eq!(search(&inputs(&l, &m)).len(), 1);
    }

    #[test]
    fn a_radio_lost_before_the_hab_was_seen_is_not_its_radio() {
        let mut m = vec![mark(1, MarkKind::Hab, 1000.0, 1000.0, 600.0), mark(2, MarkKind::Fob, 1050.0, 1000.0, 100.0)];
        m[1].end = Some(500.0);
        assert_eq!(orphans(&m, 1000.0).len(), 1);
        // lost afterwards: the HAB went down with it, no hidden radio
        m[1].end = Some(700.0);
        assert!(orphans(&m, 1000.0).is_empty());
    }

    #[test]
    fn past_fobs_and_guns_shift_the_weight() {
        let l = layer();
        let m = [mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0)];
        let past = [(1080.0, 1000.0, 1.0), (1085.0, 1005.0, 1.0)];
        let mut i = inputs(&l, &m);
        i.past = &past;
        let s = &search(&i)[0];
        inside_build_range(s);
        assert!(s.within(1080.0, 1000.0, 40.0) > 3.0 * s.within(920.0, 1000.0, 40.0));
        assert!((s.spots[0].x - 1080.0).hypot(s.spots[0].y - 1000.0) < 20.0, "{:?}", s.spots);

        let guns = [(1000.0, 910.0, 2.0)];
        let mut i = inputs(&l, &m);
        i.guns = &guns;
        let s = &search(&i)[0];
        assert!(s.within(1000.0, 910.0, 40.0) > 2.0 * s.within(1000.0, 1100.0, 40.0));
    }

    #[test]
    fn known_fobs_and_water_are_ruled_out_and_cleared_ground_nearly() {
        let l = layer();
        let mut c = mark(3, MarkKind::Cleared, 1000.0, 1100.0, 200.0);
        c.r = Some(40.0);
        let m = [mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0), mark(2, MarkKind::Fob, 1450.0, 1000.0, 50.0), c];
        let mut b = vec![0u8; 400 * 400];
        for j in 0..400 {
            for i in 0..90 {
                b[j * 400 + i] = 1; // water west of x = 900
            }
        }
        let mut i = inputs(&l, &m);
        i.blocked = Some((&b, 400, 400, 10.0));
        let s = &search(&i)[0];
        assert_eq!(s.within(1120.0, 1000.0, 20.0), 0.0); // under 400 m from the known radio
        assert_eq!(s.within(870.0, 1000.0, 20.0), 0.0);
        assert!(s.within(1000.0, 1100.0, 20.0) < 0.15 * s.within(1000.0, 900.0, 20.0));
    }

    #[test]
    fn habs_too_close_for_two_radios_share_one() {
        let l = layer();
        let m = [mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0), mark(2, MarkKind::Hab, 1090.0, 1000.0, 100.0)];
        let r = search(&inputs(&l, &m));
        assert_eq!(r.len(), 1);
        inside_build_range(&r[0]);
        assert_eq!(r[0].within(870.0, 1000.0, 10.0), 0.0); // in range of the first only
        // 250 m apart: could be two radios, but one in the overlap is likelier
        let m = [mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0), mark(2, MarkKind::Hab, 1250.0, 1000.0, 100.0)];
        let r = search(&inputs(&l, &m));
        assert_eq!(r.len(), 1);
        let s = &r[0];
        assert!(s.within(900.0, 1000.0, 10.0) > 0.0);
        assert!(s.within(1125.0, 1000.0, 10.0) > 3.0 * s.within(900.0, 1000.0, 10.0));
        // far apart: two hunts
        let m = [mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0), mark(2, MarkKind::Hab, 1400.0, 1000.0, 100.0)];
        assert_eq!(search(&inputs(&l, &m)).len(), 2);
    }

    #[test]
    fn our_habs_need_our_own_live_fob() {
        let mut m = vec![mark(1, MarkKind::Fob, 1000.0, 1000.0, 0.0), mark(2, MarkKind::Friendly, 1000.0, 1000.0, 0.0)];
        assert!(!our_fob_in_range(&m, 1000.0, 1100.0, 10.0));
        m[1].friendly = Some(FriendlyKind::Fob);
        assert!(our_fob_in_range(&m, 1000.0, 1100.0, 10.0));
        assert!(!our_fob_in_range(&m, 1000.0, 1160.0, 10.0));
        m[1].end = Some(5.0);
        assert!(!our_fob_in_range(&m, 1000.0, 1100.0, 10.0));
    }

    #[test]
    fn everything_ruled_out_still_shows_the_build_range() {
        let l = layer();
        let m = [mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0), mark(2, MarkKind::Fob, 1160.0, 1000.0, 50.0)];
        let mut i = inputs(&l, &m);
        i.fob_spacing = 400.0;
        let s = &search(&i)[0];
        inside_build_range(s);
    }

    #[test]
    fn seen_weapon_within_400m_pulls_hidden_fob_search() {
        let l = layer();
        // HAB at (1000, 1000); seen weapon at (1300, 1000) is 300 m from HAB,
        // so it is within 400 m of the eastern side of the build circle (1100, 1000)
        // and > 400 m from the western side (870, 1000).
        let m = [mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0), mark(2, MarkKind::Weapon, 1300.0, 1000.0, 100.0)];
        let s = &search(&inputs(&l, &m))[0];
        inside_build_range(s);
        assert!(s.within(1100.0, 1000.0, 40.0) > s.within(880.0, 1000.0, 40.0));
    }

    #[test]
    fn explaining_a_search_spot_names_each_piece_of_evidence() {
        let l = layer();
        let m = [
            mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0),
            mark(2, MarkKind::Weapon, 1300.0, 1000.0, 100.0),
            Mark { r: Some(30.0), ..mark(3, MarkKind::Cleared, 900.0, 1000.0, 50.0) },
        ];
        let past = [(1100.0, 1000.0, 1.0)];
        let guns = [(1150.0, 1000.0, 1.0)];
        let mut i = inputs(&l, &m);
        i.past = &past;
        i.guns = &guns;
        let a = explain_search_spot(&i, 1100.0, 1000.0).unwrap();
        let get = |a: &Attribution, id: &str| a.factors.iter().find(|f| f.rule_id == id).map(|f| f.raw_score);
        assert!(get(&a, "weapon_coupling").unwrap() > 0.0);
        assert!(get(&a, "past_fobs").unwrap() > 0.5);
        assert!(get(&a, "gun_spots").unwrap() > 0.5);
        assert_eq!(a.factors.iter().find(|f| f.rule_id == "weapon_coupling").unwrap().source, Source::Mark { id: 2, kind: "Weapon", x: 1300.0, y: 1000.0 });
        assert!(a.posterior > a.prior);
        assert!(a.factors.windows(2).all(|w| w[0].raw_score.abs() >= w[1].raw_score.abs()));
        // cleared ground counts against the western side
        let c = explain_search_spot(&i, 900.0, 1000.0).unwrap();
        assert!(get(&c, "cleared_area").unwrap() < 0.0);
        // outside every build range: nothing to explain
        assert!(explain_search_spot(&i, 3000.0, 3000.0).is_none());
        // a known FOB within spacing rules the spot out
        let m2 = [mark(1, MarkKind::Hab, 1000.0, 1000.0, 100.0), mark(2, MarkKind::Fob, 1300.0, 1000.0, 50.0)];
        let x = explain_search_spot(&inputs(&l, &m2), 1100.0, 1000.0).unwrap();
        assert_eq!(x.factors[0].rule_id, "fob_exclusion");
        assert_eq!(x.factors[0].source, Source::Exclusion { x: 1300.0, y: 1000.0, r: 400.0 });
    }
}
