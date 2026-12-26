//! Where to look next, by Koopman's search theory: the enemy presence field as a prior, what our
//! squads have seen and cleared as a search that found nothing, and the checks that would find the
//! most for the least walking.
//!
//! The three numbers search theory works with, per cell of the model grid:
//!   * POC, the chance the enemy is in the cell (the prior): the presence field normalised to sum
//!     to 1, optionally blended with the hidden FOB search (`fobhunt`);
//!   * POD, the chance a search of the cell would have found them. Our squads look along their
//!     sightlines (`Sight`, over the 3D scene's surface when it has loaded) and a cleared area was
//!     swept on foot. Independent looks combine as `1 - prod(1 - pod_k)`;
//!   * POS = POC x POD, the chance the searching done so far would have found them.
//!
//! Nothing was found, so Bayes moves the mass to where we didn't look:
//!   `P(in j | not found) = POC_j (1 - POD_j) / sum_k POC_k (1 - POD_k)`.
//! The blind spots behind walls, in the trees and out of range end up holding most of it.
//!
//! The recon allocator picks circles one at a time by marginal gain (greedy allocation of search
//! effort, which Koopman shows is optimal for the exponential detection law used here): each pick
//! is the circle that finds the most posterior mass per metre walked, then the posterior is updated
//! as if that check came back empty, and the next is picked from what is left.
//!
//! All of it is an estimate: the sweep widths and coverage factors below are guesses, marked as such.
//!
//! The presence field (`field::evaluate`) already drains cleared ground and what our squads see.
//! Passing it in as the prior applies those looks a second time, which makes cleared ground look
//! emptier than it is; pass a field without that drain when one is to hand.

use crate::field::{sight_range, Field};
use crate::fobhunt;
use crate::grid::{point_in_poly, Grid, Mobility};
use crate::rules::Config;
use crate::session::{FriendlyKind, Mark, MarkKind};
use crate::sight::{Sight, CLOSE_M};
use crate::terrain::{COVER_FOREST, COVER_URBAN};
use rayon::prelude::*;
use std::f32::consts::PI;

/// Coverage factor (sweep width x track length / area) of a squad clearing an area: about two
/// passes over it. A guess.
pub const CLEARED_COVERAGE: f32 = 2.0;
/// Below this POD a cell counts as never searched.
pub const UNSEARCHED_POD: f32 = 0.1;
/// The likeliest cells holding this share of the prior are the hot ground.
pub const HOT_MASS: f32 = 0.5;
/// Search effort of one recon check, as area swept (m²): a squad going over a 75 m circle twice. A guess.
pub const CHECK_EFFORT_M2: f32 = 2.0 * PI * 75.0 * 75.0;
/// The circle sizes a recon check can take (m).
pub const RADII: [f32; 3] = [50.0, 80.0, 120.0];
/// Added to every walk, so a check next to a squad doesn't count as free (m).
pub const TRAVEL_FLOOR_M: f32 = 100.0;
/// How many checks to suggest.
pub const TARGETS: usize = 3;
/// How fast what a squad saw stops counting once it has moved on (s); as in the presence field.
const FRIENDLY_FADE_S: f32 = 90.0;
/// At most this many circle centres are tried per pick, spread over the map, plus the likeliest cells.
const MAX_CANDIDATES: usize = 4096;
const TOP_CANDIDATES: usize = 64;

/// How much of the open-ground sweep width is left in each kind of cover: someone in trees or among
/// buildings is harder to spot even in plain sight. A guess.
pub fn cover_factor(cover: u8) -> f32 {
    match cover {
        COVER_FOREST => 0.6,
        COVER_URBAN => 0.7,
        _ => 1.0,
    }
}

/// POD of a random search with coverage factor `c` (Koopman's exponential law): `1 - e^-c`.
pub fn random_search_pod(coverage: f32) -> f32 {
    1.0 - (-coverage.max(0.0)).exp()
}

/// POD of a look from `d` metres by someone whose sweep reaches `range` metres in this cover: Koopman's
/// inverse cube law, `1 - e^-(range/d)^3`, so 63 % at `range`. It fades to nothing between 1.2 and 1.5
/// times the range, where the sightlines stop.
pub fn glimpse_pod(d: f32, range: f32) -> f32 {
    if range <= 0.0 {
        return 0.0;
    }
    if d < 1e-3 {
        return 1.0;
    }
    let fade = ((1.5 * range - d) / (0.3 * range)).clamp(0.0, 1.0);
    (1.0 - (-(range / d).powi(3)).exp()) * fade
}

/// `v` scaled to sum to 1; all zero when it sums to nothing.
pub fn normalize(v: &[f32]) -> Vec<f32> {
    let sum: f64 = v.iter().map(|x| x.max(0.0) as f64).sum();
    if sum <= 0.0 {
        return vec![0.0; v.len()];
    }
    v.iter().map(|x| (x.max(0.0) as f64 / sum) as f32).collect()
}

/// Independent looks at one cell combined: `1 - prod(1 - pod_k)`.
pub fn combine_pod(pods: &[f32]) -> f32 {
    1.0 - pods.iter().map(|p| 1.0 - p.clamp(0.0, 1.0)).product::<f32>()
}

/// The prior POC per cell of the field: enemy infantry and vehicles, normalised. With hidden FOB
/// searches and `fob_weight` above 0, that share of the prior comes from them instead. Nothing known
/// at all: every cell is equally likely.
pub fn prior(field: &Field, fob: &[fobhunt::Search], fob_weight: f32) -> Vec<f32> {
    let n = field.w * field.h;
    let presence: Vec<f32> = (0..n).map(|c| field.expected.get(c).copied().unwrap_or(0.0) + field.vehicles.get(c).copied().unwrap_or(0.0)).collect();
    let presence = normalize(&presence);
    let mut radio = vec![0f32; n];
    for s in fob {
        for j in 0..s.h {
            for i in 0..s.w {
                let p = s.p[j * s.w + i];
                let (x, y) = s.at(i, j);
                if p <= 0.0 || x < 0.0 || y < 0.0 {
                    continue;
                }
                let (ci, cj) = ((x / field.cell) as usize, (y / field.cell) as usize);
                if ci < field.w && cj < field.h {
                    radio[cj * field.w + ci] += p;
                }
            }
        }
    }
    let radio = normalize(&radio);
    let have = |v: &[f32]| v.iter().any(|p| *p > 0.0);
    let w = fob_weight.clamp(0.0, 1.0);
    match (have(&presence), have(&radio) && w > 0.0) {
        (true, true) => normalize(&presence.iter().zip(&radio).map(|(p, r)| (1.0 - w) * p + w * r).collect::<Vec<_>>()),
        (true, false) => presence,
        (false, true) => radio,
        (false, false) => vec![1.0 / n.max(1) as f32; n],
    }
}

/// The cells of a w x h grid of `cell` metres whose centres fall in the box, as an index range.
fn cells_in(g: &Grid, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<(usize, usize, usize, usize)> {
    if x1 < 0.0 || y1 < 0.0 || x0 > g.width_m || y0 > g.height_m {
        return None;
    }
    let i0 = (x0 / g.cell).floor().max(0.0) as usize;
    let j0 = (y0 / g.cell).floor().max(0.0) as usize;
    let i1 = ((x1 / g.cell).ceil().max(0.0) as usize).min(g.w - 1);
    let j1 = ((y1 / g.cell).ceil().max(0.0) as usize).min(g.h - 1);
    Some((i0, j0, i1, j1))
}

/// Whether a mark is one of our units that looks around it.
fn observer(m: &Mark) -> bool {
    m.kind == MarkKind::Friendly && m.friendly.unwrap_or_default().observes()
}

/// Cumulative POD per grid cell at time `t`, from our squads' sightlines and the cleared areas.
///
/// A squad's sweep reaches as far as it sees (`field::sight_range`), cut short by the cover the
/// enemy would be in, and only where its sightlines reach. What it saw fades over 90 s once the mark
/// ends. A cleared area was swept with `CLEARED_COVERAGE`, less in cover, and fades as the enemy can
/// walk back in (`Config::cleared_refill`).
pub fn pod_grid(g: &Grid, cfg: &Config, sight: Option<&Sight>, marks: &[Mark], t: f32) -> Vec<f32> {
    let n = g.w * g.h;
    // the chance every look so far missed, per cell
    let mut miss = vec![1f32; n];
    for m in marks.iter().filter(|m| m.t <= t) {
        if m.kind == MarkKind::Cleared {
            let strength = (-(t - m.t).max(0.0) / cfg.cleared_refill.max(1.0)).exp();
            if strength < 1e-3 {
                continue;
            }
            let poly = if m.poly.len() >= 3 { Some(&m.poly) } else { None };
            let r = m.r.unwrap_or(75.0);
            let (bx0, by0, bx1, by1) = match poly {
                Some(p) => (
                    p.iter().map(|q| q.0).fold(f32::INFINITY, f32::min),
                    p.iter().map(|q| q.1).fold(f32::INFINITY, f32::min),
                    p.iter().map(|q| q.0).fold(f32::NEG_INFINITY, f32::max),
                    p.iter().map(|q| q.1).fold(f32::NEG_INFINITY, f32::max),
                ),
                None => (m.x - r, m.y - r, m.x + r, m.y + r),
            };
            let Some((i0, j0, i1, j1)) = cells_in(g, bx0, by0, bx1, by1) else { continue };
            for j in j0..=j1 {
                for i in i0..=i1 {
                    let c = j * g.w + i;
                    let (x, y) = g.center(c);
                    let inside = match poly {
                        Some(p) => point_in_poly(x, y, p),
                        None => (x - m.x).hypot(y - m.y) <= r,
                    };
                    if inside {
                        miss[c] *= 1.0 - strength * random_search_pod(CLEARED_COVERAGE * cover_factor(g.cover[c]));
                    }
                }
            }
        } else if observer(m) {
            let strength = match m.end {
                Some(e) if e <= t => (-(t - e) / FRIENDLY_FADE_S).exp(),
                _ => 1.0,
            };
            if strength < 1e-3 {
                continue;
            }
            let range = sight_range(g, cfg, sight, m.x, m.y);
            let reach = range * 1.5;
            // the same range the presence field asks for, so the cached sightlines are shared
            let view = sight.map(|s| s.from(m.x, m.y, reach));
            let Some((i0, j0, i1, j1)) = cells_in(g, m.x - reach, m.y - reach, m.x + reach, m.y + reach) else { continue };
            for j in j0..=j1 {
                for i in i0..=i1 {
                    let c = j * g.w + i;
                    let (x, y) = g.center(c);
                    let d = (x - m.x).hypot(y - m.y);
                    let p = glimpse_pod(d, range * cover_factor(g.cover[c]));
                    if p <= 0.0 {
                        continue;
                    }
                    // what stands behind a hill, a wall or trees stays unseen; close by they are heard
                    let seen = match &view {
                        Some(v) if d > CLOSE_M => v.seen_share(x, y, g.cell),
                        _ => 1.0,
                    };
                    miss[c] *= 1.0 - strength * p * seen;
                }
            }
        }
    }
    miss.into_iter().map(|q| (1.0 - q).clamp(0.0, 1.0)).collect()
}

/// Bayes after a search that found nothing: `POC_j (1 - POD_j) / sum_k POC_k (1 - POD_k)`, and the
/// overall POS, `sum_j POC_j POD_j`. When the searching would certainly have found them, nothing is
/// left to move: the prior comes back unchanged.
pub fn posterior(poc: &[f32], pod: &[f32]) -> (Vec<f32>, f32) {
    let total: f64 = poc.iter().map(|p| *p as f64).sum();
    let left: Vec<f64> = poc.iter().zip(pod).map(|(p, d)| *p as f64 * (1.0 - d.clamp(0.0, 1.0) as f64)).collect();
    let miss: f64 = left.iter().sum();
    if total <= 0.0 {
        return (vec![0.0; poc.len()], 0.0);
    }
    let pos = (1.0 - miss / total) as f32;
    if miss <= 1e-12 {
        return (normalize(poc), pos);
    }
    (left.iter().map(|v| (v / miss) as f32).collect(), pos)
}

/// How well the ground has been searched.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Coverage {
    /// Chance the searching so far would have found them (overall POS, 0..1).
    pub overall_pos: f32,
    /// Of the hot ground (the likeliest cells holding `HOT_MASS` of the prior), the share of its prior
    /// mass in cells nobody has searched (POD below `UNSEARCHED_POD`).
    pub unsearched_hot_share: f32,
    /// Share of the posterior in cells nobody has searched.
    pub unsearched_share: f32,
    /// Uncertainty left in the posterior (Shannon entropy, bits).
    pub residual_entropy_bits: f32,
}

/// Coverage numbers for a prior, the POD and the posterior after it.
pub fn coverage(poc: &[f32], pod: &[f32], post: &[f32]) -> Coverage {
    let overall_pos = poc.iter().zip(pod).map(|(p, d)| *p as f64 * *d as f64).sum::<f64>() as f32;
    let mut order: Vec<usize> = (0..poc.len()).filter(|c| poc[*c] > 0.0).collect();
    order.sort_by(|a, b| poc[*b].total_cmp(&poc[*a]));
    let total: f64 = order.iter().map(|c| poc[*c] as f64).sum();
    let (mut hot, mut cold) = (0f64, 0f64);
    for c in order {
        if hot >= HOT_MASS as f64 * total {
            break;
        }
        hot += poc[c] as f64;
        if pod[c] < UNSEARCHED_POD {
            cold += poc[c] as f64;
        }
    }
    let unsearched_hot_share = if hot > 0.0 { (cold / hot) as f32 } else { 0.0 };
    let unsearched_share = post.iter().zip(pod).filter(|(_, d)| **d < UNSEARCHED_POD).map(|(p, _)| *p as f64).sum::<f64>() as f32;
    let residual_entropy_bits = -post.iter().filter(|p| **p > 0.0).map(|p| *p as f64 * (*p as f64).log2()).sum::<f64>() as f32;
    Coverage { overall_pos, unsearched_hot_share, unsearched_share, residual_entropy_bits }
}

/// One suggested recon check.
#[derive(Debug, Clone, PartialEq)]
pub struct ReconTarget {
    pub x: f32,
    pub y: f32,
    pub radius_m: f32,
    /// Chance this check is the one that finds them, if the checks before it came back empty
    /// (unconditional, so the gains of all the checks add up).
    pub expected_poc_gain: f32,
    /// Walk from the nearest squad to the edge of the circle (m, along the ground). 0 for a UAV.
    pub travel_distance_m: f32,
    /// Why here, in a few words.
    pub reason: String,
}

/// How recon checks are chosen.
#[derive(Debug, Clone)]
pub struct AllocParams {
    /// Circle sizes to try (m).
    pub radii: Vec<f32>,
    /// Effort of one check, as area swept (m²).
    pub effort_m2: f32,
    /// Ignore the walk: the best circles for a UAV to loiter over.
    pub uav: bool,
    pub count: usize,
}

impl Default for AllocParams {
    fn default() -> Self {
        AllocParams { radii: RADII.to_vec(), effort_m2: CHECK_EFFORT_M2, uav: false, count: TARGETS }
    }
}

/// Our units that can walk to a check, and how they move.
pub fn searchers(marks: &[Mark], t: f32) -> Vec<(f32, f32, Mobility)> {
    marks
        .iter()
        .filter(|m| observer(m) && m.active_at(t))
        .map(|m| (m.x, m.y, if m.friendly == Some(FriendlyKind::Vehicle) { Mobility::Vehicle } else { Mobility::Infantry }))
        .collect()
}

/// Pick up to `p.count` recon checks by greedy marginal gain. `post` is the posterior and `pod` the
/// searching so far (for the reasons), both per grid cell. Gain per metre walked from the nearest
/// of `from`, or gain alone for a UAV or when no squad is marked. A circle is never centred inside
/// one picked before it, so the suggestions are three places, not one place three times.
pub fn allocate(g: &Grid, post: &[f32], pod: &[f32], from: &[(f32, f32, Mobility)], p: &AllocParams) -> Vec<ReconTarget> {
    let n = g.w * g.h;
    if post.len() != n || pod.len() != n || p.radii.is_empty() {
        return Vec::new();
    }
    let uav = p.uav || from.is_empty();
    // walk to every cell from the nearest squad
    let travel: Vec<f32> = if uav {
        vec![0.0; n]
    } else {
        let mut best = vec![f32::INFINITY; n];
        for &(x, y, mode) in from {
            let d = g.geodesic(x, y, mode);
            for (b, v) in best.iter_mut().zip(d.iter()) {
                *b = b.min(*v);
            }
        }
        best
    };
    let stride = ((n as f32 / MAX_CANDIDATES as f32).sqrt().ceil() as usize).max(1);
    let mut left = normalize(post);
    let mut alive = 1f32;
    let mut out: Vec<ReconTarget> = Vec::new();
    let in_circle = |cx: f32, cy: f32, r: f32| -> Vec<usize> {
        let Some((i0, j0, i1, j1)) = cells_in(g, cx - r, cy - r, cx + r, cy + r) else { return Vec::new() };
        let mut v = Vec::new();
        for j in j0..=j1 {
            for i in i0..=i1 {
                let c = j * g.w + i;
                let (x, y) = g.center(c);
                if (x - cx).hypot(y - cy) <= r {
                    v.push(c);
                }
            }
        }
        v
    };
    // POD of one check over a circle of radius r, in the cover of cell c
    let check_pod = |r: f32, c: usize| random_search_pod(p.effort_m2 / (PI * r * r) * cover_factor(g.cover[c]));
    while out.len() < p.count {
        let mut cands: Vec<usize> = (0..g.h).step_by(stride).flat_map(|j| (0..g.w).step_by(stride).map(move |i| j * g.w + i)).collect();
        let mut top: Vec<usize> = (0..n).filter(|c| left[*c] > 0.0).collect();
        top.sort_by(|a, b| left[*b].total_cmp(&left[*a]));
        cands.extend(top.into_iter().take(TOP_CANDIDATES));
        cands.sort_unstable();
        cands.dedup();
        let taken = &out;
        let best = cands
            .par_iter()
            .filter(|c| travel[**c].is_finite())
            .filter(|c| {
                let (x, y) = g.center(**c);
                !taken.iter().any(|t| (t.x - x).hypot(t.y - y) <= t.radius_m)
            })
            .flat_map_iter(|&c| {
                let (x, y) = g.center(c);
                let (left, in_circle, travel, check_pod) = (&left, &in_circle, &travel, &check_pod);
                p.radii.iter().map(move |&r| {
                    let (mut gain, mut centred) = (0f32, 0f32);
                    for k in in_circle(x, y, r) {
                        let v = left[k] * check_pod(r, k);
                        let (kx, ky) = g.center(k);
                        gain += v;
                        centred += v * (1.0 - (kx - x).hypot(ky - y) / r);
                    }
                    let walk = (travel[c] - r).max(0.0);
                    let score = if uav { gain } else { gain / (walk + TRAVEL_FLOOR_M) };
                    (score, gain, c, r, walk, centred)
                })
            })
            .filter(|b| b.1 > 1e-6)
            // equal finds: the circle with the mass nearest its middle, then the first cell
            .max_by(|a, b| a.0.total_cmp(&b.0).then(a.5.total_cmp(&b.5)).then(b.2.cmp(&a.2)));
        let Some((_, gain, c, r, walk, _)) = best else { break };
        let (x, y) = g.center(c);
        let cells = in_circle(x, y, r);
        let mass: f32 = cells.iter().map(|k| left[*k]).sum();
        let searched = cells.iter().map(|k| left[*k] * pod[*k]).sum::<f32>() / mass.max(1e-12);
        let covered = cells.iter().filter(|k| g.cover[**k] == COVER_FOREST || g.cover[**k] == COVER_URBAN).map(|k| left[*k]).sum::<f32>() / mass.max(1e-12);
        let mut why = vec![if searched < UNSEARCHED_POD {
            "Never searched"
        } else if searched < 0.5 {
            "Only partly searched"
        } else {
            "Searched, but worth a second look"
        }
        .to_string()];
        if covered > 0.5 {
            why.push("in cover".into());
        }
        if uav {
            why.push("UAV loiter".into());
        }
        let mut reason = why.join(", ");
        reason.push_str(&format!(" · holds {:.0}% of what is left", mass * 100.0));
        out.push(ReconTarget { x, y, radius_m: r, expected_poc_gain: alive * gain, travel_distance_m: if uav { 0.0 } else { walk }, reason });
        // the check came back empty: Bayes again, inside the circle only
        for k in cells {
            left[k] *= 1.0 - check_pod(r, k);
        }
        left = normalize(&left);
        alive *= 1.0 - gain;
    }
    out
}

/// Everything the search map reads.
pub struct Inputs<'a> {
    pub grid: &'a Grid,
    pub cfg: &'a Config,
    /// The enemy presence field at `t`, on `grid`'s cells.
    pub field: &'a Field,
    /// Hidden FOB searches, and how much of the prior they make up (0..1).
    pub fob: &'a [fobhunt::Search],
    pub fob_weight: f32,
    /// Sightlines over the 3D scene. None while it loads: our squads then see the whole circle.
    pub sight: Option<&'a Sight>,
    pub marks: &'a [Mark],
    pub t: f32,
    /// Suggest UAV loiter circles instead of walks.
    pub uav: bool,
}

/// The search picture at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchMap {
    pub w: usize,
    pub h: usize,
    pub cell: f32,
    pub t: f32,
    /// Prior chance per cell (sums to 1).
    pub poc: Vec<f32>,
    /// Chance the searching so far would have found them, per cell.
    pub pod: Vec<f32>,
    /// Chance per cell now that nothing was found (sums to 1).
    pub post: Vec<f32>,
    /// Largest value in `post`.
    pub peak: f32,
    pub coverage: Coverage,
    /// Best checks first.
    pub targets: Vec<ReconTarget>,
    /// The targets are UAV loiter circles (asked for, or no squad is marked).
    pub uav: bool,
}

impl SearchMap {
    /// Centre of a cell (m).
    pub fn at(&self, c: usize) -> (f32, f32) {
        (((c % self.w) as f32 + 0.5) * self.cell, ((c / self.w) as f32 + 0.5) * self.cell)
    }

    /// Chance now that they are within `r` of (x, y).
    pub fn within(&self, x: f32, y: f32, r: f32) -> f32 {
        (0..self.post.len())
            .filter(|c| {
                let (cx, cy) = self.at(*c);
                (cx - x).hypot(cy - y) <= r
            })
            .map(|c| self.post[c])
            .sum()
    }
}

/// The whole search picture. None when the field isn't on the grid's cells.
pub fn run(inp: &Inputs) -> Option<SearchMap> {
    let g = inp.grid;
    let f = inp.field;
    if f.w != g.w || f.h != g.h || f.expected.len() != g.w * g.h {
        return None;
    }
    let poc = prior(f, inp.fob, inp.fob_weight);
    let pod = pod_grid(g, inp.cfg, inp.sight, inp.marks, inp.t);
    let (post, _) = posterior(&poc, &pod);
    let coverage = coverage(&poc, &pod, &post);
    let from = searchers(inp.marks, inp.t);
    let params = AllocParams { uav: inp.uav, ..Default::default() };
    let targets = allocate(g, &post, &pod, &from, &params);
    let peak = post.iter().copied().fold(0.0, f32::max);
    Some(SearchMap { w: g.w, h: g.h, cell: g.cell, t: inp.t, poc, pod, post, peak, coverage, targets, uav: inp.uav || from.is_empty() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::VariantMeta;
    use crate::terrain::TerrainMap;
    use std::sync::Arc;

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    /// Sum in f64, so tens of thousands of small cells don't pile up rounding.
    fn total(v: &[f32]) -> f32 {
        v.iter().map(|x| *x as f64).sum::<f64>() as f32
    }

    /// A flat open map `side` metres across, in cells of `cell` metres.
    fn grid(side: f32, cell: f32) -> Grid {
        let meta = VariantMeta {
            id: "t".into(),
            map_id: "t".into(),
            map_name: "t".into(),
            width: side,
            height: side,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        let cfg = Config { max_cells: (side / cell) as usize, min_cell: cell, ..Config::default() };
        Grid::build(&meta, None, &TerrainMap::empty(), &[], &cfg)
    }

    fn field(g: &Grid, expected: Vec<f32>) -> Field {
        let total = expected.iter().sum();
        Field { w: g.w, h: g.h, cell: g.cell, t: 0.0, vehicles: vec![0.0; expected.len()], intel: expected.clone(), expected, total }
    }

    fn squad(id: u64, x: f32, y: f32) -> Mark {
        Mark { friendly: Some(FriendlyKind::Squad), ..Mark::new(id, MarkKind::Friendly, x, y, 0.0) }
    }

    fn cleared(id: u64, x: f32, y: f32, r: f32, t: f32) -> Mark {
        Mark { r: Some(r), ..Mark::new(id, MarkKind::Cleared, x, y, t) }
    }

    #[test]
    fn bayes_after_a_negative_sweep_by_hand() {
        // worked by hand: POC 0.4 0.3 0.2 0.1, POD 0.8 0.5 0 0
        // left: 0.4*0.2 = 0.08, 0.3*0.5 = 0.15, 0.2, 0.1; they sum to 0.53
        let poc = [0.4, 0.3, 0.2, 0.1];
        let pod = [0.8, 0.5, 0.0, 0.0];
        let (post, pos) = posterior(&poc, &pod);
        let want = [8.0 / 53.0, 15.0 / 53.0, 20.0 / 53.0, 10.0 / 53.0];
        for (p, w) in post.iter().zip(want) {
            assert!(close(*p, w, 1e-6), "{post:?}");
        }
        // POS = 0.4*0.8 + 0.3*0.5 = 0.47, which is 1 - 0.53
        assert!(close(pos, 0.47, 1e-6));
        // the unsearched cell 3 was the likeliest-but-one, now it is the likeliest
        assert!(post[2] > post[1] && post[2] > post[0]);
        let c = coverage(&poc, &pod, &post);
        assert!(close(c.overall_pos, 0.47, 1e-6));
        // entropy of 8/53, 15/53, 20/53, 10/53 worked with logs:
        // 0.41176 + 0.51539 + 0.53056 + 0.45396 = 1.9117 bits
        let h: f64 = [8.0f64, 15.0, 20.0, 10.0].iter().map(|k| -(k / 53.0) * (k / 53.0).log2()).sum();
        assert!(close(c.residual_entropy_bits, h as f32, 1e-5));
        assert!(close(c.residual_entropy_bits, 1.9117, 1e-3));
        // hot ground: cells 0 and 1 hold 0.7 >= 0.5; both searched, so none of it is unsearched
        assert_eq!(c.unsearched_hot_share, 0.0);
        // unsearched posterior: cells 2 and 3, 30/53
        assert!(close(c.unsearched_share, 30.0 / 53.0, 1e-6));
    }

    #[test]
    fn two_sweeps_combine_as_independent_looks() {
        // a 60 % look and a 50 % look miss together 0.4 * 0.5 = 0.2 of the time
        assert!(close(combine_pod(&[0.6, 0.5]), 0.8, 1e-6));
        // Koopman's random search: coverage 1 finds 1 - 1/e
        assert!(close(random_search_pod(1.0), 1.0 - (-1.0f32).exp(), 1e-6));
        // sequential updates equal one update with the combined POD
        let poc = [0.5, 0.25, 0.25];
        let (a, _) = posterior(&poc, &[0.6, 0.0, 0.2]);
        let (b, _) = posterior(&a, &[0.5, 0.3, 0.0]);
        let (c, _) = posterior(&poc, &[combine_pod(&[0.6, 0.5]), combine_pod(&[0.0, 0.3]), combine_pod(&[0.2, 0.0])]);
        for (x, y) in b.iter().zip(&c) {
            assert!(close(*x, *y, 1e-6));
        }
    }

    #[test]
    fn certain_search_leaves_the_prior_alone_and_poc_sums_to_one() {
        let (post, pos) = posterior(&[0.5, 0.5], &[1.0, 1.0]);
        assert_eq!(post, vec![0.5, 0.5]);
        assert!(close(pos, 1.0, 1e-6));
        // an unnormalised prior: POC still sums to 1 at the end
        let g = grid(400.0, 20.0);
        let f = field(&g, (0..g.w * g.h).map(|c| (c % 7) as f32 * 0.3).collect());
        let poc = prior(&f, &[], 0.0);
        assert!(close(total(&poc), 1.0, 1e-5));
        let pod = pod_grid(&g, &Config::default(), None, &[squad(1, 200.0, 200.0)], 10.0);
        let (post, _) = posterior(&poc, &pod);
        assert!(close(total(&post), 1.0, 1e-5));
        // nothing known at all: even
        let empty = prior(&field(&g, vec![0.0; g.w * g.h]), &[], 0.0);
        assert!(empty.iter().all(|p| close(*p, 1.0 / (g.w * g.h) as f32, 1e-9)));
    }

    #[test]
    fn a_cleared_area_holds_less_and_refills() {
        let g = grid(1000.0, 20.0);
        let cfg = Config::default();
        let f = field(&g, vec![1.0; g.w * g.h]);
        let poc = prior(&f, &[], 0.0);
        let marks = [cleared(1, 500.0, 500.0, 100.0, 0.0)];
        // just cleared, open ground: POD = 1 - e^-2 = 0.8647 inside, 0 outside
        let pod = pod_grid(&g, &cfg, None, &marks, 0.0);
        let (inside, outside) = (g.cell_of(510.0, 510.0), g.cell_of(900.0, 900.0));
        assert!(close(pod[inside], 0.864_664_7, 1e-5), "{}", pod[inside]);
        assert_eq!(pod[outside], 0.0);
        // posterior ratio inside to outside is 1 - POD = e^-2
        let (post, _) = posterior(&poc, &pod);
        assert!(close(post[inside] / post[outside], (-2.0f32).exp(), 1e-5));
        // one refill time later the sweep counts for 1/e of it
        let pod = pod_grid(&g, &cfg, None, &marks, cfg.cleared_refill);
        assert!(close(pod[inside], 0.864_664_7 * (-1.0f32).exp(), 1e-5));
        // a polygon works the same
        let mut m = Mark::new(2, MarkKind::Cleared, 0.0, 0.0, 0.0);
        m.poly = vec![(100.0, 100.0), (300.0, 100.0), (300.0, 300.0), (100.0, 300.0)];
        let pod = pod_grid(&g, &cfg, None, &[m], 0.0);
        assert!(close(pod[g.cell_of(200.0, 200.0)], 0.864_664_7, 1e-5));
        assert_eq!(pod[g.cell_of(350.0, 200.0)], 0.0);
    }

    #[test]
    fn cover_cuts_the_sweep() {
        // in forest the sweep is 0.6 as wide: coverage 1.2, POD 1 - e^-1.2
        let mut t = TerrainMap::empty();
        t.cover.iter_mut().for_each(|c| *c = COVER_FOREST);
        let meta = VariantMeta {
            id: "t".into(),
            map_id: "t".into(),
            map_name: "t".into(),
            width: 1000.0,
            height: 1000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        let cfg = Config { max_cells: 50, min_cell: 20.0, ..Config::default() };
        let g = Grid::build(&meta, None, &t, &[], &cfg);
        let pod = pod_grid(&g, &cfg, None, &[cleared(1, 500.0, 500.0, 100.0, 0.0)], 0.0);
        assert!(close(pod[g.cell_of(500.0, 500.0)], 1.0 - (-1.2f32).exp(), 1e-5));
    }

    #[test]
    fn a_squad_sees_near_ground_not_far() {
        let g = grid(2000.0, 20.0);
        let cfg = Config::default();
        let pod = pod_grid(&g, &cfg, None, &[squad(1, 1000.0, 1000.0)], 10.0);
        // inverse cube law: at 150 m (the open range) 1 - 1/e; well inside it, about certain
        let r = cfg.sight_open;
        assert!(close(glimpse_pod(r, r), 1.0 - (-1.0f32).exp(), 1e-6));
        assert!(pod[g.cell_of(1010.0, 1010.0)] > 0.99);
        assert_eq!(pod[g.cell_of(1500.0, 1000.0)], 0.0);
        // an ended squad's look fades
        let mut gone = squad(1, 1000.0, 1000.0);
        gone.end = Some(10.0);
        let later = pod_grid(&g, &cfg, None, &[gone], 10.0 + FRIENDLY_FADE_S);
        let c = g.cell_of(1010.0, 1010.0);
        assert!(close(later[c], pod[c] * (-1.0f32).exp(), 1e-3));
    }

    #[test]
    fn the_blind_spot_behind_a_wall_takes_the_mass() {
        let g = grid(2000.0, 10.0);
        let cfg = Config::default();
        let mut s = crate::viewshed::Surface::new(2000.0, 2000.0, None, 2.0);
        // 8 m high, 40 m east of the squad, as in the presence field's test
        s.raise_footprint([(1040.0, 900.0), (1046.0, 900.0), (1046.0, 1100.0), (1040.0, 1100.0)], 8.0, false);
        let sight = Sight::new(Arc::new(s), true);
        let f = field(&g, vec![1.0; g.w * g.h]);
        let marks = [squad(1, 1000.0, 1000.0)];
        let inp = Inputs { grid: &g, cfg: &cfg, field: &f, fob: &[], fob_weight: 0.0, sight: Some(&sight), marks: &marks, t: 10.0, uav: false };
        let m = run(&inp).unwrap();
        let (behind, open) = (g.cell_of(1090.0, 1000.0), g.cell_of(910.0, 1000.0));
        assert!(m.pod[behind] < UNSEARCHED_POD && m.pod[open] > 0.9, "{} {}", m.pod[behind], m.pod[open]);
        assert!(m.post[behind] > 10.0 * m.post[open]);
        assert!(close(total(&m.post), 1.0, 1e-5));
    }

    #[test]
    fn fob_search_blends_into_the_prior() {
        let g = grid(1000.0, 20.0);
        let f = field(&g, vec![1.0; g.w * g.h]);
        // a FOB search with all its chance in one 5 m cell at (602.5, 402.5)
        let s = fobhunt::Search { habs: vec![], x0: 600.0, y0: 400.0, w: 2, h: 2, p: vec![1.0, 0.0, 0.0, 0.0], peak: 1.0, spots: vec![] };
        let poc = prior(&f, &[s], 0.5);
        let n = (g.w * g.h) as f32;
        // half the prior spread evenly, half on the radio's cell
        assert!(close(poc[g.cell_of(602.5, 402.5)], 0.5 / n + 0.5, 1e-6));
        assert!(close(poc[g.cell_of(100.0, 100.0)], 0.5 / n, 1e-7));
        assert!(close(total(&poc), 1.0, 1e-5));
    }

    /// All the mass in two cells far apart, 0.6 and 0.4.
    fn two_spots(g: &Grid) -> (Vec<f32>, usize, usize) {
        let mut post = vec![0.0; g.w * g.h];
        let (a, b) = (g.cell_of(210.0, 210.0), g.cell_of(810.0, 810.0));
        post[a] = 0.6;
        post[b] = 0.4;
        (post, a, b)
    }

    #[test]
    fn greedy_gains_add_up_by_hand() {
        let g = grid(1000.0, 20.0);
        let (post, a, b) = two_spots(&g);
        let p = AllocParams { radii: vec![50.0], effort_m2: CHECK_EFFORT_M2, uav: true, count: 3 };
        let t = allocate(&g, &post, &vec![0.0; g.w * g.h], &[], &p);
        // one check over a 50 m circle: coverage 2 * 75² / 50² = 4.5, so q = 1 - e^-4.5
        let q = 1.0 - (-4.5f32).exp();
        assert_eq!((t[0].x, t[0].y), g.center(a));
        assert!(close(t[0].expected_poc_gain, 0.6 * q, 1e-5));
        // after it comes back empty, P(b) = 0.4 / (1 - 0.6 q); the second check finds q of that, times
        // the 1 - 0.6 q chance of getting there: 0.4 q unconditionally
        assert_eq!((t[1].x, t[1].y), g.center(b));
        assert!(close(t[1].expected_poc_gain, 0.4 * q, 1e-5));
        // no third place holds anything; UAV checks need no walk
        assert_eq!(t.len(), 2);
        assert!(t.iter().all(|t| t.travel_distance_m == 0.0 && t.reason.contains("UAV")));
        assert!(t[0].reason.starts_with("Never searched"));
    }

    #[test]
    fn the_nearer_spot_wins_on_foot_and_the_bigger_by_air() {
        let g = grid(1000.0, 20.0);
        let (post, a, b) = two_spots(&g);
        let p = AllocParams { radii: vec![50.0], count: 1, ..Default::default() };
        // a squad next to the smaller spot: 0.4 q / 100 m beats 0.6 q / ~800 m
        let from = [(800.0, 700.0, Mobility::Infantry)];
        let t = allocate(&g, &post, &vec![0.0; g.w * g.h], &from, &p);
        let holds = |t: &ReconTarget, c: usize| (t.x - g.center(c).0).hypot(t.y - g.center(c).1) <= t.radius_m;
        assert!(holds(&t[0], b), "{:?}", t[0]);
        assert!(t[0].travel_distance_m < 100.0);
        // the same circle centred nearer the squad finds as much for a shorter walk, so it sits on the
        // near side of the spot
        let (bx, by) = g.center(b);
        assert!((t[0].x - 800.0).hypot(t[0].y - 700.0) < (bx - 800.0).hypot(by - 700.0));
        // then the far spot: the straight line, less up to 50 m for the circle's centre and 50 m for its
        // edge, and the grid's paths run up to 8 % long
        let t = allocate(&g, &post, &vec![0.0; g.w * g.h], &from, &AllocParams { count: 2, ..p.clone() });
        assert!(holds(&t[1], a), "{:?}", t[1]);
        let line = (g.center(a).0 - 800.0).hypot(g.center(a).1 - 700.0);
        let walk = t[1].travel_distance_m;
        assert!(walk >= line - 100.0 - 1.0 && walk <= 1.08 * line - 50.0, "{walk} vs {line}");
        // by air the walk doesn't count
        let t = allocate(&g, &post, &vec![0.0; g.w * g.h], &from, &AllocParams { uav: true, ..p });
        assert_eq!((t[0].x, t[0].y), g.center(a));
    }

    #[test]
    fn a_bigger_circle_when_the_mass_is_spread() {
        let g = grid(1000.0, 10.0);
        // even mass over a 120 m disc: a 50 m check finds less of it than a 120 m one
        let mut post = vec![0.0; g.w * g.h];
        for c in 0..post.len() {
            let (x, y) = g.center(c);
            if (x - 500.0).hypot(y - 500.0) <= 120.0 {
                post[c] = 1.0;
            }
        }
        let post = normalize(&post);
        let t = allocate(&g, &post, &vec![0.0; g.w * g.h], &[], &AllocParams { count: 1, ..Default::default() });
        // by hand with areas: 50 m catches (50/120)² of it at q = 1 - e^-4.5, 120 m all of it at 1 - e^-0.78
        let small = (50.0f32 / 120.0).powi(2) * (1.0 - (-4.5f32).exp());
        let big = 1.0 - (-(2.0f32 * 75.0 * 75.0 / (120.0 * 120.0))).exp();
        assert!(big > small);
        assert_eq!(t[0].radius_m, 120.0);
        assert!(close(t[0].expected_poc_gain, big, 0.03), "{} vs {big}", t[0].expected_poc_gain);
    }

    #[test]
    fn run_suggests_checks_in_the_blind_spots() {
        let g = grid(1000.0, 20.0);
        let cfg = Config::default();
        let f = field(&g, vec![1.0; g.w * g.h]);
        // our squad in the middle has seen around it; the corners are unseen
        let marks = [squad(1, 500.0, 500.0)];
        let inp = Inputs { grid: &g, cfg: &cfg, field: &f, fob: &[], fob_weight: 0.0, sight: None, marks: &marks, t: 10.0, uav: false };
        let m = run(&inp).unwrap();
        assert_eq!(m.targets.len(), TARGETS);
        assert!(!m.uav);
        for t in &m.targets {
            // centred on ground the squad hasn't really seen, and some walk away
            assert!(m.pod[g.cell_of(t.x, t.y)] < 0.9, "{t:?}");
            assert!(t.expected_poc_gain > 0.0 && t.travel_distance_m > 0.0, "{t:?}");
        }
        // a sliver of the even prior lay in sight, so a little was searched and most of the hot ground wasn't
        assert!(m.coverage.overall_pos > 0.0 && m.coverage.overall_pos < 0.2, "{:?}", m.coverage);
        assert!(m.coverage.unsearched_hot_share > 0.7, "{:?}", m.coverage);
        // by air the walk doesn't count, and greedy picks each find less than the one before
        let air = run(&Inputs { uav: true, ..inp }).unwrap();
        assert!(air.uav && air.targets.iter().all(|t| t.travel_distance_m == 0.0));
        assert!(air.targets.windows(2).all(|w| w[0].expected_poc_gain >= w[1].expected_poc_gain - 1e-6));
        // a field on other cells gives nothing
        let other = grid(500.0, 20.0);
        assert!(run(&Inputs { grid: &other, ..inp }).is_none());
    }
}
