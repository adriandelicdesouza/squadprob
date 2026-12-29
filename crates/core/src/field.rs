//! The enemy presence field (spec §8.2): terrain-aware spreading kernels around marks and spawns,
//! drifting toward objectives under the rule weights, drained by cleared areas and our own eyes.
//! Ported from v1's model.ts and evaluated at any match time, past or future.

use crate::bearing::{areas, Area, ShapeCache};
use crate::data::{is_air, vehicle_speed, Layer, Vehicle};
use crate::flags::{enemy_transits, flag_events, flags_at, invasion_attacker, situation, FrontlineTransit, Route, Target};
use crate::grid::{Grid, Mobility};
use crate::rules::{Attribution, Config, Factor, Rules, Source};
use crate::session::{point_key, EditState, FlagState, FriendlyKind, Mark, MarkId, MarkKind};
use crate::sight::{Sight, CLOSE_M};
use crate::stamina::{sprint_distance, sprint_time};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Everything the field reads. Cheap to clone (big parts are shared).
#[derive(Clone)]
pub struct ModelInput {
    pub grid: Arc<Grid>,
    pub layer: Arc<Layer>,
    pub my_team: u8,
    pub state: Arc<EditState>,
    pub rules: Rules,
    pub cfg: Config,
    /// rawType -> roster entry of the enemy unit.
    pub enemy_vehicles: Arc<HashMap<String, Vehicle>>,
    /// The enemy unit's full roster, duplicate rawType slots (different delays) included.
    pub enemy_roster: Arc<Vec<Vehicle>>,
    /// Sightlines over the 3D scene (#95). None until it has loaded: then our squads see all of the
    /// circle around them.
    pub sight: Option<Arc<Sight>>,
    /// The ground bearing marks point at (#365), kept between inputs.
    pub shapes: ShapeCache,
}

/// How far a squad at (x, y) sees and clears (m). Ground cover shortens it only while there are no
/// real trees and buildings to stand in the way.
pub fn sight_range(g: &Grid, cfg: &Config, sight: Option<&Sight>, x: f32, y: f32) -> f32 {
    if sight.is_some_and(|s| s.solid) {
        cfg.sight_open
    } else {
        g.sight(x, y, cfg)
    }
}

impl ModelInput {
    pub fn enemy_team(&self) -> u8 {
        if self.my_team == 1 {
            2
        } else {
            1
        }
    }
}

#[derive(Clone)]
pub struct Field {
    pub w: usize,
    pub h: usize,
    pub cell: f32,
    pub t: f32,
    /// Expected enemy infantry per cell (intel + prior).
    pub expected: Vec<f32>,
    /// Expected enemy vehicles per cell.
    pub vehicles: Vec<f32>,
    /// The part of `expected` that comes from marks and spawns.
    pub intel: Vec<f32>,
    pub total: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct ChainInfo {
    vx: f32,
    vy: f32,
    superseded: Option<f32>,
    carry: Option<f32>,
    manual: bool,
}

/// When each contact among `marks` was seen again further on, for those that were.
pub(crate) fn superseded_at(marks: &[&Mark], cfg: &Config) -> HashMap<MarkId, f32> {
    compute_chains(marks, cfg).into_iter().filter_map(|(id, c)| Some((id, c.superseded?))).collect()
}

fn compute_chains(marks: &[&Mark], cfg: &Config) -> HashMap<MarkId, ChainInfo> {
    let mut movers: Vec<&Mark> = marks.iter().copied().filter(|m| m.kind.is_contact()).collect();
    movers.sort_by(|a, b| a.t.total_cmp(&b.t));
    let mut next: HashMap<MarkId, &Mark> = HashMap::new();
    let mut prev: HashMap<MarkId, &Mark> = HashMap::new();
    let mut groups: HashMap<u32, Vec<&Mark>> = HashMap::new();
    // linked by hand (#370): certain, so before any guess
    for m in &movers {
        if let Some(p) = m.prev.and_then(|id| movers.iter().find(|p| p.id == id && p.t < m.t)) {
            next.insert(p.id, m);
            prev.insert(m.id, p);
        }
    }
    let by_hand: HashSet<MarkId> = prev.keys().copied().collect();
    for m in &movers {
        if let Some(g) = m.group {
            groups.entry(g).or_default().push(m);
        }
    }
    for list in groups.values() {
        for p in list.windows(2) {
            next.insert(p[0].id, p[1]);
            prev.insert(p[1].id, p[0]);
        }
    }
    for m in &movers {
        if m.group.is_some() || m.solo || prev.contains_key(&m.id) {
            continue;
        }
        let mut best: Option<&Mark> = None;
        let mut best_score = f32::INFINITY;
        for p in &movers {
            if p.id == m.id || p.group.is_some() || p.solo || next.contains_key(&p.id) {
                continue;
            }
            if (p.kind == MarkKind::Vehicle) != (m.kind == MarkKind::Vehicle) {
                continue;
            }
            let dt = m.t - p.t;
            if dt <= 0.0 || dt > cfg.chain_time {
                continue;
            }
            let d = (m.x - p.x).hypot(m.y - p.y);
            let mut run = cfg.chain_speed * dt;
            if m.kind != MarkKind::Vehicle {
                run = run.max(sprint_distance(dt));
            }
            let lim = 60.0 + run;
            if d > lim {
                continue;
            }
            let score = d / lim + dt / cfg.chain_time;
            if score < best_score {
                best_score = score;
                best = Some(p);
            }
        }
        if let Some(b) = best {
            next.insert(b.id, m);
            prev.insert(m.id, b);
        }
    }
    let mut out = HashMap::new();
    for m in &movers {
        let p = prev.get(&m.id);
        let (mut vx, mut vy) = (0.0, 0.0);
        if let Some(p) = p {
            if m.t > p.t {
                vx = (m.x - p.x) / (m.t - p.t);
                vy = (m.y - p.y) / (m.t - p.t);
                let sp = vx.hypot(vy);
                if sp > cfg.max_speed {
                    vx *= cfg.max_speed / sp;
                    vy *= cfg.max_speed / sp;
                }
            }
        }
        let mut manual = (m.group.is_some() || by_hand.contains(&m.id)) && p.is_some_and(|p| m.t > p.t) && vx.hypot(vy) > 0.05;
        // a contact we dragged (#473) moved from its old spot to this one: that is its velocity
        if let (None, None, Some(((fx, fy), (tx, ty))), Some(at)) = (p, m.heading, m.displacement(), m.moved_at) {
            let (dx, dy) = (tx - fx, ty - fy);
            let d = dx.hypot(dy);
            let dt = at - m.t;
            if m.takes_heading() && d > 0.5 {
                let sp = if dt < 1.0 { cfg.moving_speed } else { (d / dt).min(cfg.max_speed) };
                vx = dx / d * sp;
                vy = dy / d * sp;
                manual = true;
            }
        }
        if let Some(hd) = m.heading {
            let sp = m.speed.unwrap_or(cfg.moving_speed);
            vx = hd.cos() * sp;
            vy = hd.sin() * sp;
            manual = true;
        }
        let n = next.get(&m.id);
        let carry = n.map(|n| {
            if by_hand.contains(&n.id) {
                // we know they went there: only those not seen again can still be here
                (1.0 - n.count as f32 / m.alive(n.t).max(1) as f32).clamp(0.0, 1.0)
            } else if m.kind == MarkKind::Vehicle {
                0.25
            } else {
                (1.0 - n.count as f32 / m.count.max(1) as f32).clamp(0.35, 1.0)
            }
        });
        out.insert(m.id, ChainInfo { vx, vy, superseded: n.map(|n| n.t), carry, manual });
    }
    out
}

/// Radius around an enemy frontline objective within which contacts and spawns split off an
/// attacking share toward our adjacent objective (#436). Estimate covering typical cap zones.
const TRANSIT_ORIGIN_R: f32 = 175.0;
/// Sustained squad advance pace (m/s) when transiting from an enemy objective to ours: about half
/// of Squad's ~4 m/s jog to account for cover and pauses (#436). Estimate.
const TRANSIT_SPEED_MPS: f32 = 2.0;
/// Seconds after an enemy flag capture during which a forward transit wave is emitted toward the
/// adjacent objective (#436). Estimate.
const TRANSIT_WAVE_HORIZON: f32 = 420.0;

struct KernelOpts {
    ring: Option<(f32, f32)>,
    manual: bool,
    mode: Mobility,
    spread_speed: f32,
    max_speed: f32,
    /// Forced transit destination, bypassing nearest-target selection (#436).
    transit_goal: Option<(f32, f32)>,
    /// Advance speed (m/s) along the geodesic toward `transit_goal` (#436).
    transit_speed: f32,
}

struct Ctx<'a> {
    g: &'a Grid,
    cfg: &'a Config,
    rules: &'a Rules,
    targets: &'a [Target],
    corridor: Option<&'a [f32]>,
    transits: &'a [FrontlineTransit],
}

/// Terrain preference multiplier per cell: roads concentrate presence, cover holds it, and wide
/// open fields are penalised.
fn terrain_weight(g: &Grid, c: usize, rules: &Rules, cfg: &Config, mode: Mobility) -> f32 {
    if mode == Mobility::Air {
        return 1.0;
    }
    if g.is_road(c) {
        return cfg.road_bias.max(1.0);
    }
    match g.cover[c] {
        crate::terrain::COVER_FOREST | crate::terrain::COVER_URBAN => 1.0 + rules.prefer_cover,
        crate::terrain::COVER_OPEN => (1.0 - rules.avoid_open).max(0.05),
        _ => 1.0,
    }
}

/// Road lift for the background prior: full `road_bias` only where the road is on the live
/// corridor (`on_corridor`, 0..=1) or near an objective (`near_obj`, 0..=1); elsewhere 1 (#223).
fn road_background_gain(cfg: &Config, on_corridor: f32, near_obj: f32) -> f32 {
    let gate = on_corridor.max(near_obj).clamp(0.0, 1.0);
    1.0 + (cfg.road_bias.max(1.0) - 1.0) * gate
}

/// Infantry spread faster right after a contact or spawn, while they still have stamina (#154):
/// their average pace so far against the pace over `PACE_REF` seconds, which leaves the learned
/// spread weight meaning the same thing it did.
fn opening_pace(age: f32) -> f32 {
    const PACE_REF: f32 = 240.0;
    let age = age.max(1.0);
    (sprint_distance(age) / age) / (sprint_distance(PACE_REF) / PACE_REF)
}

/// How far each cell is on the way from a source to a goal (#95): 1 when all the travel to the cell
/// brought it closer to the goal, -1 when it all led away. Measured along the ground, so the way
/// round a lake or down a road counts as progress even where it doesn't point at the goal.
struct Progress {
    from: (f32, f32),
    dir: (f32, f32),
    /// Travel distance to the goal from every cell and from the source; None when the goal can't be
    /// reached, and then the straight direction decides.
    left: Option<(Arc<Vec<f32>>, f32)>,
    /// How much of a detour the way there is, 0 to 1.
    detour: f32,
}

/// 0 while a distance travelled is within 10 % of the straight line, 1 once it is 30 % off.
fn off_straight(travelled: f32, straight: f32) -> f32 {
    (((travelled / straight.max(1.0) - 1.0).abs() - 0.1) / 0.2).clamp(0.0, 1.0)
}

impl Progress {
    fn new(g: &Grid, mode: Mobility, from: (f32, f32), goal: (f32, f32)) -> Progress {
        let (dx, dy) = (goal.0 - from.0, goal.1 - from.1);
        let l = dx.hypot(dy).max(1.0);
        let d = g.geodesic(goal.0, goal.1, mode);
        let here = d[g.cell_of(from.0, from.1)];
        Progress { from, dir: (dx / l, dy / l), left: here.is_finite().then_some((d, here)), detour: off_straight(here, l) }
    }

    /// `d`: travel distance from the source to cell `c`.
    fn at(&self, g: &Grid, c: usize, d: f32) -> f32 {
        let (cx, cy) = g.center(c);
        let (px, py) = (cx - self.from.0, cy - self.from.1);
        let far = px.hypot(py).max(1.0);
        let straight = (px * self.dir.0 + py * self.dir.1) / far.max(d);
        match &self.left {
            Some((left, here)) if left[c].is_finite() => {
                // on open ground the direction itself is exact, while distances counted cell to cell
                // run up to 8 % long: the way travelled takes over where it differs by more
                let k = off_straight(d, far).max(self.detour);
                let along = ((here - left[c]) / d.max(g.cell)).clamp(-1.0, 1.0);
                straight + (along - straight) * k
            }
            _ => straight,
        }
    }
}

/// The spot a mover on this heading is making for: `far` metres ahead, or the last place before the
/// playable area ends. A vehicle's is moved onto a road running close by, since that is what it is
/// most likely following.
fn heading_goal(g: &Grid, x: f32, y: f32, u: (f32, f32), far: f32, mode: Mobility) -> Option<(f32, f32)> {
    let speed = g.speed(mode);
    let step = g.cell;
    let mut last = None;
    let mut d = step;
    let mut blocked = false;
    // when the line ends in water, on to the far shore: that is where they are going
    while d <= far || blocked {
        let (px, py) = (x + u.0 * d, y + u.1 * d);
        if px < 0.0 || py < 0.0 || px >= g.width_m || py >= g.height_m {
            break;
        }
        let c = g.cell_of(px, py);
        if g.speed_air[c] <= 0.0 {
            break;
        }
        blocked = speed[c] <= 0.0;
        if !blocked {
            last = Some((px, py));
        }
        d += step;
    }
    let (px, py) = last?;
    if mode == Mobility::Vehicle {
        if let Some(c) = g.road_near(px, py, 120.0) {
            return Some(g.center(c));
        }
    }
    Some((px, py))
}

#[allow(clippy::too_many_arguments)]
fn add_kernel(ctx: &Ctx, acc: &mut [f32], x: f32, y: f32, age: f32, sigma0: f32, mass: f32, vx: f32, vy: f32, o: &KernelOpts) {
    if mass <= 1e-4 {
        return;
    }
    let g = ctx.g;
    let cfg = ctx.cfg;
    let (w, h, cell) = (g.w, g.h, g.cell);
    let speed = g.speed(o.mode);
    let age = age.max(0.0);
    let sp = vx.hypot(vy);
    let manual = o.manual && sp > 0.05;
    // the furthest anyone could have gone, and how the spread opens up
    let (furthest, pace) = if o.mode == Mobility::Infantry {
        (sprint_distance(age), opening_pace(age))
    } else {
        (o.max_speed * age, 1.0)
    };
    let spread = o.spread_speed * pace * age * if manual { 0.55 } else { 1.0 } / (1.0 + age / cfg.spread_sat.max(60.0));
    let dist = g.geodesic(x, y, o.mode);
    // where the heading leads, and how far along the way there each cell is
    let ahead = if sp > 0.05 {
        // doubling steps, so a moving mark keeps its goal (and its cached distances) between frames
        let mut far = 960.0;
        while far < sp * age * 1.2 {
            far *= 2.0;
        }
        heading_goal(g, x, y, (vx / sp, vy / sp), far, o.mode)
    } else {
        None
    };
    let mut travel = if manual { (sp * age).min(furthest) } else { 0.0 };
    if let Some((hx, hy)) = ahead.filter(|_| travel > 0.0) {
        // not past the edge of the playable area
        let d = dist[g.cell_of(hx, hy)];
        if d.is_finite() {
            travel = travel.min(d);
        }
    }
    let ahead = ahead.map(|(hx, hy)| Progress::new(g, o.mode, (x, y), (hx, hy)));
    let (mut goal, mut ko) = (None, 0.0);
    if let Some((gx, gy)) = o.transit_goal {
        let d = (gx - x).hypot(gy - y);
        if d > 30.0 {
            let p = Progress::new(g, o.mode, (x, y), (gx, gy));
            let goal_dist = p.left.as_ref().map_or(d, |(_, here)| *here);
            if o.transit_speed > 0.0 && o.ring.is_none() && !manual {
                travel = (o.transit_speed * age).min(furthest).min(goal_dist);
            }
            goal = Some(p);
            let advance = (spread / d).min(1.0).max((travel / d.max(1.0)).min(1.0));
            ko = (ctx.rules.objective.max(0.8) * 1.6).min(2.5) * advance.max((age / 180.0).min(0.65));
        }
    } else if !ctx.targets.is_empty() {
        let mut bd = f32::INFINITY;
        let mut bt = ctx.targets[0];
        for t in ctx.targets {
            if t.w <= 0.0 {
                continue;
            }
            let dd = (t.x - x).hypot(t.y - y);
            let mut d = dd / t.w;
            if sp > 0.05 {
                d *= 1.6 - 0.6 * (((t.x - x) * vx + (t.y - y) * vy) / (dd.max(1.0) * sp));
            }
            if d < bd {
                bd = d;
                bt = *t;
            }
        }
        let d = (bt.x - x).hypot(bt.y - y);
        if d > 30.0 && bd.is_finite() {
            goal = Some(Progress::new(g, o.mode, (x, y), (bt.x, bt.y)));
            ko = bt.w.min(2.0) * (spread / d).min(1.0);
        }
    }
    let ring = o.ring.or(if manual || travel > 0.0 { Some((0.0, 0.0)) } else { None });
    let ring_c = match o.ring {
        Some((a, b)) => (a + b) * 0.5,
        None => travel,
    };
    let s0 = match o.ring {
        Some((a, b)) => (b - a) / 3.0,
        None => sigma0,
    };
    let r = (s0 * s0 + spread * spread).sqrt().max(1.0);
    let reach = ring_c + 3.0 * s0 + furthest.min(3.0 * r + spread);
    let fade = (-age / 240.0).exp().max(0.35);
    let kh = if sp > 0.05 {
        fade * if manual {
            2.5 * ctx.rules.heading * (travel / r + 0.3).min(1.0)
        } else {
            ctx.rules.heading * (sp / 1.5).min(1.0) * ((sp * age) / r).min(3.0)
        }
    } else {
        0.0
    };
    // effective metres never fall short of real ones by more than the best speed factor
    let span = reach * if matches!(o.mode, Mobility::Vehicle | Mobility::Amphibious) { cfg.road_factor.max(1.0) } else { 1.0 };
    let i0 = ((x - span) / cell).floor().max(0.0) as usize;
    let i1 = (((x + span) / cell).ceil() as usize).min(w - 1);
    let j0 = ((y - span) / cell).floor().max(0.0) as usize;
    let j1 = (((y + span) / cell).ceil() as usize).min(h - 1);
    let inv2r2 = 1.0 / (2.0 * r * r);
    let corr = if o.mode == Mobility::Infantry && !manual { ctx.corridor } else { None };
    let mut tmp: Vec<(usize, f32)> = Vec::with_capacity(1024);
    let mut sum = 0.0f32;
    for j in j0..=j1 {
        for i in i0..=i1 {
            let c = j * w + i;
            let d = dist[c];
            if !(d <= reach) || speed[c] <= 0.0 {
                continue;
            }
            let e = if ring.is_some() { d - ring_c } else { d };
            let mut v = (-e * e * inv2r2).exp();
            if let Some(p) = ahead.as_ref().filter(|_| kh != 0.0) {
                v *= (kh * (p.at(g, c, d) - 1.0)).exp();
            }
            if let Some(p) = goal.as_ref().filter(|_| ko != 0.0) {
                v *= (ko * (p.at(g, c, d) - 1.0)).exp();
            }
            if let Some(cr) = corr {
                v *= cr[c];
            }
            v *= terrain_weight(g, c, ctx.rules, cfg, o.mode);
            if v < 1e-5 {
                continue;
            }
            tmp.push((c, v));
            sum += v;
        }
    }
    if sum <= 0.0 {
        return;
    }
    // normalise against the unblocked kernel area so a hemmed-in source doesn't pile up its mass
    let tau = std::f32::consts::TAU;
    let area = ((tau * r * r) / (cell * cell)).max(if ring.is_some() {
        (tau * ring_c * (tau).sqrt() * r) / (cell * cell)
    } else {
        0.0
    });
    let open_floor = if o.mode == Mobility::Air { 1.0 } else { (1.0 - ctx.rules.avoid_open).clamp(0.2, 1.0) };
    let k = mass / sum.max(0.35 * area * open_floor);
    for (c, v) in tmp {
        acc[c] += v * k;
    }
}

/// Share of enemies on an enemy frontline objective expected to push toward our adjacent objective
/// rather than hold in place (#436).
fn attack_transit_share(rules: &Rules) -> f32 {
    (rules.objective / (rules.objective + rules.defend).max(1e-4)).clamp(0.15, 0.85)
}

/// Like `add_kernel`, but when an unguided infantry source sits on/near an enemy frontline
/// objective that has an adjacent forward objective, split its mass into defenders holding the
/// objective and attackers transiting toward our adjacent objective (#436).
#[allow(clippy::too_many_arguments)]
fn add_infantry_kernel(
    ctx: &Ctx,
    acc: &mut [f32],
    x: f32,
    y: f32,
    age: f32,
    sigma0: f32,
    mass: f32,
    vx: f32,
    vy: f32,
    o: &KernelOpts,
) {
    if o.mode == Mobility::Infantry
        && !o.manual
        && o.ring.is_none()
        && o.transit_goal.is_none()
        && o.spread_speed > 0.0
        && vx.hypot(vy) <= 0.05
        && !ctx.transits.is_empty()
        && ctx.rules.objective > 0.0
    {
        let origin = ctx
            .transits
            .iter()
            .filter(|tr| (tr.from.0 - x).hypot(tr.from.1 - y) <= TRANSIT_ORIGIN_R)
            .min_by(|a, b| (a.from.0 - x).hypot(a.from.1 - y).total_cmp(&(b.from.0 - x).hypot(b.from.1 - y)))
            .map(|tr| tr.from_slot);
        if let Some(slot) = origin {
            let matching: Vec<&FrontlineTransit> = ctx.transits.iter().filter(|tr| tr.from_slot == slot).collect();
            let wsum: f32 = matching.iter().map(|tr| tr.w).sum();
            if wsum > 0.0 {
                let share = attack_transit_share(ctx.rules);
                add_kernel(ctx, acc, x, y, age, sigma0, mass * (1.0 - share), vx, vy, o);
                for tr in matching {
                    let to_opts = KernelOpts {
                        transit_goal: Some(tr.to),
                        transit_speed: TRANSIT_SPEED_MPS,
                        ..*o
                    };
                    add_kernel(ctx, acc, x, y, age, sigma0, mass * share * (tr.w / wsum), 0.0, 0.0, &to_opts);
                }
                return;
            }
        }
    }
    add_kernel(ctx, acc, x, y, age, sigma0, mass, vx, vy, o);
}

fn route_corridor(g: &Grid, routes: &[Route], k: f32, sigma: f32) -> Option<Vec<f32>> {
    if routes.is_empty() || k <= 0.0 {
        return None;
    }
    let wmax = routes.iter().map(|r| r.w).fold(0.0, f32::max).max(1e-6);
    let mut segs = Vec::new();
    for r in routes {
        for p in r.pts.windows(2) {
            segs.push((p[0].0, p[0].1, p[1].0, p[1].1, r.w / wmax));
        }
    }
    let inv = 1.0 / (2.0 * sigma * sigma);
    let k = k.clamp(0.0, 1.0);
    let mut f = vec![0f32; g.w * g.h];
    for (c, out) in f.iter_mut().enumerate() {
        let (x, y) = g.center(c);
        let mut best = 0f32;
        for &(ax, ay, bx, by, sw) in &segs {
            let (dx, dy) = (bx - ax, by - ay);
            let l2 = (dx * dx + dy * dy).max(1.0);
            let u = (((x - ax) * dx + (y - ay) * dy) / l2).clamp(0.0, 1.0);
            let ex = ax + u * dx - x;
            let ey = ay + u * dy - y;
            let v = sw * (-(ex * ex + ey * ey) * inv).exp();
            best = best.max(v);
        }
        *out = 1.0 - k + k * best;
    }
    Some(f)
}

fn mobility_of(vclass: Option<&str>, amphibious: bool) -> Mobility {
    match vclass {
        Some(c) if is_air(c) => Mobility::Air,
        Some("BOAT") => Mobility::Amphibious,
        _ if amphibious => Mobility::Amphibious,
        _ => Mobility::Vehicle,
    }
}

fn point_in_poly(x: f32, y: f32, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Distance from a point to a polygon's edge (0 inside).
fn poly_outside_dist(x: f32, y: f32, poly: &[(f32, f32)]) -> f32 {
    if point_in_poly(x, y, poly) {
        return 0.0;
    }
    let mut best = f32::INFINITY;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (ax, ay) = poly[j];
        let (bx, by) = poly[i];
        let (dx, dy) = (bx - ax, by - ay);
        let l2 = (dx * dx + dy * dy).max(1e-6);
        let u = (((x - ax) * dx + (y - ay) * dy) / l2).clamp(0.0, 1.0);
        best = best.min((ax + u * dx - x).hypot(ay + u * dy - y));
        j = i;
    }
    best
}

/// Earliest match time (s) any enemy could stand in each cell (#144): the soonest of every place we
/// know they started from plus the travel time from there, on foot or, from their main and from
/// vehicle sightings, by ground vehicle after the mount delay. Sources: their main from 0:00, flags
/// they hold (from when they took them; every flag at 0:00 when they defend an Invasion layer),
/// their rallies, HABs and FOBs from when placed, and contacts from a little before they were seen.
/// `None` when the layer has no enemy main.
pub fn arrival_times(inp: &ModelInput, marks: &[&Mark], t: f32) -> Option<Vec<f32>> {
    let g = &*inp.grid;
    let cfg = &inp.cfg;
    let layer = &*inp.layer;
    let enemy = inp.enemy_team();
    let main = layer.main_of(enemy)?;
    let n = g.w * g.h;
    let foot = cfg.foot_speed.max(0.5);
    // the sooner of a sprint from full stamina (#154) and the sustained pace, so nowhere they could
    // really have reached is ruled out
    let on_foot = |d: f32| sprint_time(d).min(d / foot);
    let drive = cfg.drive_speed.max(foot);
    let mut out = vec![f32::INFINITY; n];
    let mut add = |x: f32, y: f32, t0: f32, mode: Option<Mobility>| {
        if t0 > t {
            return;
        }
        let d = g.geodesic(x, y, Mobility::Infantry);
        for (o, d) in out.iter_mut().zip(d.iter()) {
            *o = o.min(t0 + on_foot(*d));
        }
        if let Some(mode) = mode {
            let sp = if mode == Mobility::Air { drive * 3.0 } else { drive };
            let d = g.geodesic(x, y, mode);
            for (o, d) in out.iter_mut().zip(d.iter()) {
                *o = o.min(t0 + cfg.mount_delay + d / sp);
            }
        }
    };
    add(main.x, main.y, 0.0, Some(Mobility::Vehicle));

    // flags they hold: from the first time they were marked theirs
    let flags = flags_at(&inp.layer, &inp.state, t);
    let events = flag_events(layer, &inp.state);
    let defending = invasion_attacker(layer).is_some_and(|a| a != enemy);
    for s in &layer.slots {
        if s.team.is_some() {
            continue;
        }
        for p in &s.points {
            let key = point_key(&s.id, &p.name);
            if defending && !matches!(flags.get(&key), Some(FlagState::Ours)) {
                add(p.x, p.y, 0.0, None);
                continue;
            }
            if flags.get(&key) != Some(&FlagState::Theirs) {
                continue;
            }
            let since = events
                .iter()
                .filter(|e| e.key == key && e.state == FlagState::Theirs && e.t <= t)
                .map(|e| e.t)
                .fold(t, f32::min);
            add(p.x, p.y, since, None);
        }
    }

    for m in marks {
        let lead = match m.kind {
            MarkKind::Seen => on_foot(cfg.sigma_seen),
            MarkKind::Sound => on_foot(cfg.sigma_sound),
            MarkKind::Death => on_foot(cfg.ring_max),
            MarkKind::Rally | MarkKind::Hab | MarkKind::Fob | MarkKind::Vehicle => 0.0,
            _ => continue,
        };
        let mode = if m.kind == MarkKind::Vehicle {
            let ros = m.vehicle.as_ref().and_then(|v| inp.enemy_vehicles.get(v));
            let vclass = m.vclass.as_deref().or(ros.map(|r| r.veh_type.as_str()));
            Some(mobility_of(vclass, ros.is_some_and(|r| r.amphibious)))
        } else {
            None
        };
        add(m.x, m.y, (m.t - lead).max(0.0), mode);
    }
    Some(out)
}

/// How much of a cell is reachable by time `t` given its earliest arrival: 1 well inside, 0 well
/// outside, a short logistic edge between so the frontier doesn't draw as a hard line.
fn reach_weight(arrive: f32, t: f32, edge: f32) -> f32 {
    if !arrive.is_finite() {
        return 0.0;
    }
    let z = (t - arrive) / edge.max(1.0);
    1.0 / (1.0 + (-4.0 * z).exp())
}

pub fn evaluate(inp: &ModelInput, t: f32) -> Field {
    evaluate_with(inp, t, &areas(inp, t), true)
}

/// Expected enemies per cell at `t` as it stood before a call at `t` (#365). What our own squads see is left
/// in: the call says someone is there after all.
pub(crate) fn evaluate_before(inp: &ModelInput, t: f32, areas: &[Area]) -> Vec<f32> {
    evaluate_with(inp, t, areas, false).expected
}

/// `areas`: where the bearing marks point. `eyes`: whether our squads clear what they can see.
fn evaluate_with(inp: &ModelInput, t: f32, areas: &[Area], eyes: bool) -> Field {
    let g = &*inp.grid;
    let cfg = &inp.cfg;
    let rules = &inp.rules;
    let (w, h, cell) = (g.w, g.h, g.cell);
    let n = w * h;
    let mut acc = vec![0f32; n];
    let mut vacc = vec![0f32; n];
    let marks: Vec<&Mark> = inp.state.marks.iter().filter(|m| m.t <= t).collect();
    let chains = compute_chains(&marks, cfg);
    let flags = flags_at(&inp.layer, &inp.state, t);
    let sit = situation(&inp.layer, &flags, inp.my_team, rules.objective, rules.defend);
    let transits = enemy_transits(&inp.layer, &flags, inp.my_team);
    let corridor = route_corridor(g, &sit.routes, rules.lane, cfg.route_sigma.max(30.0));

    // our positions are contacts: nearby enemies get pulled toward the fight
    let mut targets = sit.targets.clone();
    for m in &marks {
        // a FOB/HAB we removed is no place to fight from then on (#225); while it stood, it was
        if m.kind != MarkKind::Friendly || (m.removed && !m.active_at(t)) {
            continue;
        }
        let kind = m.friendly.unwrap_or_default();
        let base = match kind {
            FriendlyKind::Squad => 0.7 * ((m.count as f32 + 1.0) / 5.0).min(1.0),
            FriendlyKind::Fob | FriendlyKind::Hab => 0.6,
            _ => 0.4,
        };
        let fade = match m.end {
            Some(e) if e <= t => (-(t - e) / 120.0).exp(),
            _ => 1.0,
        };
        let wgt = base * fade * rules.engage_friendly;
        if wgt > 0.05 {
            targets.push(Target { x: m.x, y: m.y, w: wgt });
        }
    }
    let ctx = Ctx { g, cfg, rules, targets: &targets, corridor: corridor.as_deref(), transits: &transits };
    let inf = |spread: f32| KernelOpts {
        ring: None,
        manual: false,
        mode: Mobility::Infantry,
        spread_speed: spread,
        max_speed: cfg.max_speed,
        transit_goal: None,
        transit_speed: 0.0,
    };
    let mut mark_mass = 0f32;

    // how engaged a contact is with our squads (0..1)
    let engagement = |x: f32, y: f32| -> f32 {
        let mut e = 0f32;
        for f in &marks {
            if f.kind != MarkKind::Friendly || !f.friendly.unwrap_or_default().observes() || !f.active_at(t) {
                continue;
            }
            e = e.max((-(f.x - x).hypot(f.y - y) / 150.0).exp());
        }
        e
    };

    // the share of a contact still known about after `age` seconds
    let lasting = |age: f32, info: f32, eng: f32| -> f32 {
        // the diffuse floor is only for contacts near our squads or still fresh: it fades
        // with age (time constant twice the detail decay), so a marker far from any
        // objective decays to about zero instead of staying a permanent presence (#223)
        let fade = (-age / (2.0 * info)).exp();
        let fl = rules.info_floor.clamp(0.0, 1.0) * (1.0 - eng) * fade;
        fl + (1.0 - fl) * (-age / (info * (1.0 - 0.6 * eng))).exp()
    };

    for m in &marks {
        let age = t - m.t;
        // a friendly FOB/HAB the enemy destroyed is a contact at its spot, fading like a sighting (#225).
        // One we removed ourselves (dug down) is not.
        if let Some(e) = m.friendly_destroyed_at().filter(|&e| e <= t) {
            let mass = rules.fob_spawn * (-(t - e) / cfg.info_seen).exp();
            mark_mass += mass;
            add_infantry_kernel(&ctx, &mut acc, m.x, m.y, t - e, cfg.sigma_seen, mass, 0.0, 0.0, &inf(rules.spread_speed));
            continue;
        }
        match m.kind {
            // a bearing mark is where the caller stands: its area comes below
            MarkKind::Cleared | MarkKind::Friendly | MarkKind::Impact | MarkKind::Weapon | MarkKind::Bearing => continue,
            MarkKind::Rally | MarkKind::Hab | MarkKind::Fob => {
                let weight = match m.kind {
                    MarkKind::Hab => rules.hab_spawn,
                    MarkKind::Rally => rules.rally_spawn,
                    _ => rules.fob_spawn,
                };
                let destroyed = m.end.is_some_and(|e| e <= t);
                let t_end = if destroyed { m.end.unwrap() } else { t };
                let step = 30.0;
                let k = (cfg.spawn_horizon / step).ceil().max(1.0) as usize;
                let decay = if destroyed { (-(t - t_end) / cfg.info_seen).exp() } else { 1.0 };
                for s in 0..k {
                    let emit_t = t_end - s as f32 * step;
                    if emit_t < m.t {
                        break;
                    }
                    let mass = weight / k as f32 * decay;
                    add_infantry_kernel(&ctx, &mut acc, m.x, m.y, t - emit_t, 15.0, mass, 0.0, 0.0, &inf(rules.spread_speed));
                    mark_mass += mass;
                }
                if m.kind == MarkKind::Fob && !destroyed && m.count > 1 {
                    // defenders dug in around the radio
                    let mass = m.count as f32 - 1.0;
                    add_kernel(&ctx, &mut acc, m.x, m.y, 0.0, 70.0, mass, 0.0, 0.0, &inf(0.0));
                    mark_mass += mass;
                }
            }
            MarkKind::Vehicle => {
                let ch = chains.get(&m.id).copied().unwrap_or_default();
                let ros = m.vehicle.as_ref().and_then(|v| inp.enemy_vehicles.get(v));
                let vclass = m.vclass.as_deref().or(ros.map(|r| r.veh_type.as_str()));
                let vsp = vehicle_speed(vclass.unwrap_or(""));
                let mode = mobility_of(vclass, ros.is_some_and(|r| r.amphibious));
                let vo = |manual| KernelOpts {
                    ring: None,
                    manual,
                    mode,
                    spread_speed: vsp * 0.45,
                    max_speed: vsp * 1.6,
                    transit_goal: None,
                    transit_speed: 0.0,
                };
                if m.end.is_none_or(|e| e > t) {
                    let mut vm = m.count as f32 * (-age / cfg.veh_info).exp();
                    if ch.superseded.is_some_and(|s| s <= t) {
                        vm *= ch.carry.unwrap_or(0.25);
                    }
                    add_kernel(&ctx, &mut vacc, m.x, m.y, age, 30.0, vm, ch.vx, ch.vy, &vo(ch.manual));
                } else if let Some(r) = ros.filter(|r| !r.single_use && r.respawn > 0.0) {
                    // destroyed: it comes back from the enemy main after its respawn time
                    let back = m.end.unwrap() + r.respawn * 60.0;
                    if let Some(main) = inp.layer.main_of(inp.enemy_team()) {
                        if t >= back {
                            add_kernel(&ctx, &mut vacc, main.x, main.y, t - back, 60.0, m.count as f32, 0.0, 0.0, &vo(false));
                        }
                    }
                }
            }
            MarkKind::Seen | MarkKind::Sound | MarkKind::Death => {
                let ch = chains.get(&m.id).copied().unwrap_or_default();
                let info = match m.kind {
                    MarkKind::Seen => cfg.info_seen,
                    MarkKind::Sound => cfg.info_sound,
                    _ => cfg.info_death,
                };
                let mut mass = m.alive(t) as f32 * lasting(age, info, engagement(m.x, m.y));
                if ch.superseded.is_some_and(|s| s <= t) {
                    mass *= ch.carry.unwrap_or(0.5);
                }
                mark_mass += mass;
                if m.kind == MarkKind::Death {
                    let o = KernelOpts { ring: Some((cfg.ring_min, cfg.ring_max)), manual: ch.manual, ..inf(rules.spread_speed) };
                    add_kernel(&ctx, &mut acc, m.x, m.y, age, 0.0, mass, ch.vx, ch.vy, &o);
                } else {
                    let sigma = if m.kind == MarkKind::Seen { cfg.sigma_seen } else { cfg.sigma_sound };
                    let spread = if m.speed == Some(0.0) { rules.spread_speed * 0.3 } else { rules.spread_speed };
                    let o = KernelOpts { manual: ch.manual, ..inf(spread) };
                    add_infantry_kernel(&ctx, &mut acc, m.x, m.y, age, sigma, mass, ch.vx, ch.vy, &o);
                }
            }
        }
    }

    // bearing marks (#365), each on its own: who already stood there when it was called doesn't clear it
    let mut called: Vec<(f32, Vec<f32>)> = Vec::new();
    for a in areas.iter().filter(|a| a.active_at(t)) {
        let Some(&(x, y, _)) = a.shape.spots.first() else { continue };
        let age = t - a.t;
        let mass = a.count as f32 * lasting(age, cfg.info_seen, engagement(x, y));
        mark_mass += mass;
        // the area as it was called, which within a minute or so turns into people on the move
        let still = (-age / 60.0).exp();
        let mut buf = vec![0f32; n];
        for &(c, w) in &a.shape.cells {
            buf[c] += mass * still * w;
        }
        for &(x, y, w) in &a.shape.spots {
            add_infantry_kernel(&ctx, &mut buf, x, y, age, cfg.sigma_seen, mass * (1.0 - still) * w, 0.0, 0.0, &inf(rules.spread_speed));
        }
        called.push((a.t, buf));
    }

    let mut intel = acc.clone();
    // Recent enemy captures launch a forward transit wave toward our adjacent objective (#436).
    if !transits.is_empty() && rules.objective > 0.0 {
        let events = flag_events(&inp.layer, &inp.state);
        let share = attack_transit_share(rules);
        let base_wave = (cfg.enemy_count * 0.16 * share).min(8.0);
        for tr in &transits {
            let slot = &inp.layer.slots[tr.from_slot];
            let latest_cap = events
                .iter()
                .filter(|e| {
                    e.state == FlagState::Theirs
                        && e.t <= t
                        && slot.points.iter().any(|p| point_key(&slot.id, &p.name) == e.key)
                })
                .map(|e| e.t)
                .fold(None, |acc: Option<f32>, et| Some(acc.map_or(et, |v| v.max(et))));
            let Some(t_cap) = latest_cap else { continue };
            let age = (t - t_cap).max(0.0);
            if age > TRANSIT_WAVE_HORIZON {
                continue;
            }
            let mass = base_wave * tr.w * (-age / 360.0).exp();
            let o = KernelOpts {
                transit_goal: Some(tr.to),
                transit_speed: TRANSIT_SPEED_MPS,
                ..inf(rules.spread_speed)
            };
            add_kernel(&ctx, &mut acc, tr.from.0, tr.from.1, age, 45.0, mass, 0.0, 0.0, &o);
            mark_mass += mass;
        }
    }
    // the enemy main keeps emitting
    if let Some(main) = inp.layer.main_of(inp.enemy_team()) {
        if rules.main_spawn > 0.0 {
            let step = 30.0;
            let k = (cfg.spawn_horizon / step).ceil().max(1.0) as usize;
            for s in 0..k {
                // a wave that left the main `a` seconds ago; none left before the match started
                let a = 30.0 + s as f32 * step;
                if a > t.max(30.0) {
                    break;
                }
                add_kernel(&ctx, &mut acc, main.x, main.y, a, 40.0, rules.main_spawn / k as f32, 0.0, 0.0, &inf(rules.spread_speed));
                mark_mass += rules.main_spawn / k as f32;
            }
        }
    }

    // background: the enemies we know nothing about, biased toward objectives, the lane and cover
    let remaining = (cfg.enemy_count - mark_mass).max(0.0);
    if remaining > 0.0 {
        // only where they could have got to by now (#144)
        let arrive = arrival_times(inp, &marks, t);
        let mut bg = vec![0f32; n];
        let mut sum = 0f32;
        let speed = &g.speed_inf;
        for c in 0..n {
            if speed[c] <= 0.0 {
                continue;
            }
            let reach = arrive.as_ref().map_or(1.0, |a| reach_weight(a[c], t, cfg.reach_edge));
            if reach < 1e-3 {
                continue;
            }
            let (x, y) = g.center(c);
            let mut v = 0.15f32;
            let mut near_obj = 0f32;
            for tg in &targets {
                let d2 = (tg.x - x).powi(2) + (tg.y - y).powi(2);
                v += tg.w * (-d2 / (2.0 * 250.0 * 250.0)).exp();
                near_obj = near_obj.max((-d2 / (2.0 * 400.0 * 400.0)).exp());
            }
            // Ongoing background transit bridge from enemy frontline objectives to our adjacent ones (#436).
            for tr in &transits {
                let (dx, dy) = (tr.to.0 - tr.from.0, tr.to.1 - tr.from.1);
                let l2 = (dx * dx + dy * dy).max(1.0);
                let u = (((x - tr.from.0) * dx + (y - tr.from.1) * dy) / l2).clamp(0.0, 1.0);
                let ex = tr.from.0 + u * dx - x;
                let ey = tr.from.1 + u * dy - y;
                v += 0.45 * rules.objective * tr.w * (-(ex * ex + ey * ey) / (2.0 * 140.0 * 140.0)).exp();
            }
            if g.is_road(c) {
                // the road bias only counts on roads that are part of the live corridor or near an
                // objective; quiet off-MSR roads across the map get no lift (#223)
                let on_corridor = corridor.as_ref().map_or(0.0, |cr| {
                    let k = rules.lane.clamp(0.0, 1.0);
                    if k > 0.0 { ((cr[c] - (1.0 - k)) / k).clamp(0.0, 1.0) } else { 0.0 }
                });
                v *= road_background_gain(cfg, on_corridor, near_obj);
            } else {
                v *= terrain_weight(g, c, rules, cfg, Mobility::Infantry);
            }
            if let Some(cr) = &corridor {
                v *= cr[c];
            }
            v *= reach;
            bg[c] = v;
            sum += v;
        }
        if sum > 0.0 {
            let k = remaining / sum;
            for c in 0..n {
                acc[c] += bg[c] * k;
            }
        }
    }

    // cleared areas and our own eyes drain what was there, then it refills
    for m in &marks {
        let friendly = m.kind == MarkKind::Friendly;
        if m.kind != MarkKind::Cleared && !friendly {
            continue;
        }
        if friendly && !(eyes && m.friendly.unwrap_or_default().observes()) {
            continue;
        }
        let age = t - m.t;
        let strength = if friendly {
            match m.end {
                Some(e) if e <= t => (-(t - e) / 90.0).exp(),
                _ => 1.0,
            }
        } else {
            0.95 * (-age / cfg.cleared_refill).exp()
        };
        if strength < 0.02 {
            continue;
        }
        let poly = if !friendly && m.poly.len() >= 3 { Some(&m.poly) } else { None };
        let r = if friendly { sight_range(g, cfg, inp.sight.as_deref(), m.x, m.y) } else { m.r.unwrap_or(75.0) };
        let view = inp.sight.as_ref().filter(|_| friendly).map(|s| s.from(m.x, m.y, r * 1.5));
        let (bx0, by0, bx1, by1) = match poly {
            Some(p) => {
                let pad = 40.0;
                let xs = p.iter().map(|q| q.0);
                let ys = p.iter().map(|q| q.1);
                (
                    xs.clone().fold(f32::INFINITY, f32::min) - pad,
                    ys.clone().fold(f32::INFINITY, f32::min) - pad,
                    xs.fold(f32::NEG_INFINITY, f32::max) + pad,
                    ys.fold(f32::NEG_INFINITY, f32::max) + pad,
                )
            }
            None => (m.x - r * 1.5, m.y - r * 1.5, m.x + r * 1.5, m.y + r * 1.5),
        };
        let i0 = (bx0 / cell).floor().max(0.0) as usize;
        let i1 = ((bx1 / cell).ceil().max(0.0) as usize).min(w - 1);
        let j0 = (by0 / cell).floor().max(0.0) as usize;
        let j1 = ((by1 / cell).ceil().max(0.0) as usize).min(h - 1);
        for j in j0..=j1 {
            for i in i0..=i1 {
                let x = (i as f32 + 0.5) * cell;
                let y = (j as f32 + 0.5) * cell;
                let edge = match poly {
                    Some(p) => (1.0 - poly_outside_dist(x, y, p) / 40.0).max(0.0),
                    None => {
                        let d = (x - m.x).hypot(y - m.y);
                        if d <= r {
                            1.0
                        } else {
                            (1.0 - (d - r) / (0.5 * r)).max(0.0)
                        }
                    }
                };
                // what stands behind a hill, a wall or trees stays
                let seen = match &view {
                    Some(v) if edge > 0.0 && (x - m.x).hypot(y - m.y) > CLOSE_M => v.seen_share(x, y, cell),
                    _ => 1.0,
                };
                let f = 1.0 - strength * edge * seen;
                let c = j * w + i;
                acc[c] *= f;
                intel[c] *= f;
                for (_, buf) in called.iter_mut().filter(|b| m.t > b.0) {
                    buf[c] *= f;
                }
            }
        }
    }
    for (_, buf) in &called {
        for c in 0..n {
            acc[c] += buf[c];
            intel[c] += buf[c];
        }
    }

    let total = acc.iter().sum();
    Field { w, h, cell, t, expected: acc, vehicles: vacc, intel, total }
}

/// The rule that carries a mark's effect on the field, and what to call it.
fn mark_rule(m: &Mark) -> (&'static str, &'static str) {
    match m.kind {
        MarkKind::Rally => ("rally_spawn", "Enemy rally spawn"),
        MarkKind::Hab => ("hab_spawn", "Enemy HAB spawn"),
        MarkKind::Fob => ("fob_spawn", "Enemy FOB spawn"),
        MarkKind::Friendly => ("engage_friendly", "Enemies drawn toward our position"),
        MarkKind::Seen | MarkKind::Sound | MarkKind::Death | MarkKind::Vehicle => ("spread_speed", "Contact spreading from where it was seen"),
        MarkKind::Cleared => ("cleared_area", "Area we cleared"),
        MarkKind::Bearing => ("bearing", "Called direction"),
        MarkKind::Impact | MarkKind::Weapon => ("mark", "Mark"),
    }
}

/// Why the field holds what it does at the cell under (x, y) at `t` (#441). `prior` is the expected enemy
/// infantry there without marks and spawns (`Field::expected - Field::intel`), `posterior` with them.
/// Each factor's `raw_score` is the change in expected enemies at the cell when that one mark is left out
/// (marks) or that one rule is switched off (rules), so it is computed by re-evaluating the field: on
/// request only, and nothing on the normal path pays for it. Factors do not sum to the posterior, as they
/// interact. Largest effect first. `None` when the point is off the grid.
pub fn explain_cell(inp: &ModelInput, t: f32, x: f32, y: f32) -> Option<Attribution> {
    let g = &*inp.grid;
    if !(x >= 0.0 && y >= 0.0) {
        return None;
    }
    let (i, j) = ((x / g.cell) as usize, (y / g.cell) as usize);
    if i >= g.w || j >= g.h {
        return None;
    }
    let c = j * g.w + i;
    let base = evaluate(inp, t);
    let here = base.expected[c];
    let mut factors = Vec::new();
    let factor = |rule_id: &str, label: String, weight: f32, off: &Field, source: Source| -> Option<Factor> {
        let d = here - off.expected[c];
        (d.is_finite() && d.abs() > 1e-9).then(|| Factor { rule_id: rule_id.into(), label, learned_weight: weight, raw_score: d, source })
    };
    for m in inp.state.marks.iter().filter(|m| m.t <= t) {
        let (rule, label) = mark_rule(m);
        let mut state = (*inp.state).clone();
        state.marks.retain(|o| o.id != m.id);
        let off = evaluate(&ModelInput { state: Arc::new(state), ..inp.clone() }, t);
        let weight = inp.rules.weight_of(rule).unwrap_or(1.0);
        let source = Source::Mark { id: m.id, kind: m.kind.label(), x: m.x, y: m.y };
        factors.extend(factor(rule, format!("{label} ({})", m.kind.label()), weight, &off, source));
    }
    // the flag nearest the cell is what objective, defend and lane rules point it at
    let nearest_flag = inp
        .layer
        .slots
        .iter()
        .filter(|s| s.team.is_none())
        .min_by(|a, b| (a.x - x).hypot(a.y - y).total_cmp(&(b.x - x).hypot(b.y - y)))
        .map(|s| Source::Flag { name: s.name.clone(), x: s.x, y: s.y });
    let labels = [
        ("objective", "Push toward flags"),
        ("defend", "Defend own flags"),
        ("lane", "Keep to the lane between flags"),
        ("heading", "Follow tracked headings"),
        ("info_floor", "Diffuse presence once detail fades"),
        ("prefer_cover", "Prefer forest and built-up cover"),
        ("avoid_open", "Avoid open ground"),
        ("engage_friendly", "Pull toward our squads"),
    ];
    for (rule, label) in labels {
        let w = inp.rules.weight_of(rule).unwrap_or(0.0);
        let off = evaluate(&ModelInput { rules: inp.rules.with(rule, 0.0), ..inp.clone() }, t);
        let source = if matches!(rule, "objective" | "defend" | "lane") { nearest_flag.clone().unwrap_or(Source::None) } else { Source::None };
        factors.extend(factor(rule, label.into(), w, &off, source));
    }
    Some(Attribution::sorted(base.expected[c] - base.intel[c], here, factors))
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;
    use crate::data::{Point, Slot, VariantMeta};
    use crate::terrain::TerrainMap;

    pub(crate) fn test_input(marks: Vec<Mark>) -> ModelInput {
        let meta = VariantMeta {
            id: "v".into(),
            map_id: "m".into(),
            map_name: "m".into(),
            width: 2000.0,
            height: 2000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        let mut cfg = Config::default();
        cfg.max_cells = 100;
        let grid = Grid::build(&meta, None, &TerrainMap::empty(), &[], &cfg);
        let slot = |id: &str, team: Option<u8>, x: f32, y: f32| Slot {
            id: id.into(),
            order: 0,
            team,
            name: id.into(),
            x,
            y,
            points: vec![Point { name: id.into(), x, y, r: 50.0, shapes: vec![] }],
        };
        let layer = Layer {
            raw_name: "L".into(),
            name: "L".into(),
            gamemode: "RAAS".into(),
            version: None,
            variant: "v".into(),
            team1: Default::default(),
            team2: Default::default(),
            slots: vec![slot("M1", Some(1), 100.0, 1000.0), slot("A", None, 1000.0, 1000.0), slot("M2", Some(2), 1900.0, 1000.0)],
            edges: vec![],
            lanes: vec![],
            protection_zones: vec![],
            no_deploy_zones: vec![],
            border: vec![],
            camera: None,
            units: Default::default(),
            default_units: Default::default(),
        };
        ModelInput {
            grid: Arc::new(grid),
            layer: Arc::new(layer),
            my_team: 1,
            state: Arc::new(EditState { marks, ..Default::default() }),
            rules: Rules::default(),
            cfg,
            enemy_vehicles: Arc::new(HashMap::new()),
            enemy_roster: Arc::new(Vec::new()),
            sight: None,
            shapes: Default::default(),
        }
    }

}

#[cfg(test)]
mod tests {
    use super::tests_support::test_input;
    use super::*;

    fn mass_near(f: &Field, x: f32, y: f32, r: f32) -> f32 {
        let mut s = 0.0;
        for c in 0..f.w * f.h {
            let cx = ((c % f.w) as f32 + 0.5) * f.cell;
            let cy = ((c / f.w) as f32 + 0.5) * f.cell;
            if (cx - x).hypot(cy - y) <= r {
                s += f.expected[c];
            }
        }
        s
    }

    #[test]
    fn total_matches_enemy_count() {
        let inp = test_input(vec![]);
        let f = evaluate(&inp, 300.0);
        assert!((f.total - inp.cfg.enemy_count).abs() < 1.0, "total {}", f.total);
    }

    fn friendly_fob(id: u64, x: f32, y: f32, t: f32, end: f32, removed: bool) -> Mark {
        let mut m = Mark::new(id, MarkKind::Friendly, x, y, t);
        m.friendly = Some(FriendlyKind::Fob);
        m.end = Some(end);
        m.removed = removed;
        m
    }

    /// A friendly FOB the enemy destroyed reads as enemy presence at its spot; one we removed
    /// ourselves (dug down) does not (#225).
    #[test]
    fn destroyed_friendly_fob_is_enemy_presence_removed_is_not() {
        // just after the end: the destroyed presence is still local (info_seen is 240 s)
        let t = 450.0;
        let none = mass_near(&evaluate(&test_input(vec![]), t), 800.0, 800.0, 80.0);
        let removed = mass_near(&evaluate(&test_input(vec![friendly_fob(1, 800.0, 800.0, 100.0, 400.0, true)]), t), 800.0, 800.0, 80.0);
        let destroyed = mass_near(&evaluate(&test_input(vec![friendly_fob(1, 800.0, 800.0, 100.0, 400.0, false)]), t), 800.0, 800.0, 80.0);
        assert!(destroyed > removed + 0.05, "destroyed {destroyed} removed {removed}");
        assert!((removed - none).abs() < 0.05, "removed {removed} vs no mark {none}");
    }

    /// Removing a FOB changes nothing about the time it still stood.
    #[test]
    fn removing_a_fob_leaves_the_past_alone() {
        let mut standing = friendly_fob(1, 800.0, 800.0, 100.0, 400.0, false);
        standing.end = None;
        let before = evaluate(&test_input(vec![standing]), 300.0);
        let after = evaluate(&test_input(vec![friendly_fob(1, 800.0, 800.0, 100.0, 400.0, true)]), 300.0);
        assert!(before.expected.iter().zip(after.expected.iter()).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    /// The presence from a destroyed FOB fades with time, like a sighting does.
    #[test]
    fn destroyed_friendly_fob_presence_fades() {
        let inp = test_input(vec![friendly_fob(1, 800.0, 800.0, 100.0, 400.0, false)]);
        let soon = mass_near(&evaluate(&inp, 450.0), 800.0, 800.0, 80.0);
        let late = mass_near(&evaluate(&inp, 3000.0), 800.0, 800.0, 80.0);
        assert!(soon > late, "soon {soon} late {late}");
    }

    #[test]
    fn sighting_concentrates_then_spreads() {
        let mut m = Mark::new(1, MarkKind::Seen, 600.0, 400.0, 100.0);
        m.count = 6;
        let inp = test_input(vec![m]);
        let fresh = mass_near(&evaluate(&inp, 100.0), 600.0, 400.0, 60.0);
        let later = mass_near(&evaluate(&inp, 400.0), 600.0, 400.0, 60.0);
        assert!(fresh > 4.0, "fresh {fresh}");
        assert!(later < fresh * 0.5, "later {later} fresh {fresh}");
        // before the mark existed it contributes nothing
        let before = mass_near(&evaluate(&inp, 50.0), 600.0, 400.0, 60.0);
        assert!(before < 1.0, "before {before}");
    }

    /// Contacts linked by hand are one group: the forecast leaves the old place and follows it on, also when
    /// they are too far apart in time to be linked by themselves (#370).
    #[test]
    fn a_link_by_hand_moves_the_forecast() {
        for kind in [MarkKind::Seen, MarkKind::Vehicle] {
            let mut a = Mark::new(1, kind, 500.0, 600.0, 100.0);
            a.count = 6;
            let b = Mark { count: 6, ..Mark::new(2, kind, 1100.0, 600.0, 400.0) };
            let near = |link: bool, x: f32, t: f32| {
                let mut inp = test_input(vec![a.clone(), b.clone()]);
                let st = Arc::make_mut(&mut inp.state);
                assert!(!link || st.link_moved(1, 2));
                inp.cfg.enemy_count = 12.0;
                inp.rules.main_spawn = 0.0;
                let f = evaluate(&inp, t);
                let src = if kind == MarkKind::Vehicle { &f.vehicles } else { &f.intel };
                (0..f.w * f.h).filter(|&c| { let (cx, cy) = inp.grid.center(c); (cx - x).hypot(cy - 600.0) < 250.0 }).map(|c| src[c]).sum::<f32>()
            };
            assert!(near(true, 500.0, 410.0) < 0.2 * near(false, 500.0, 410.0), "{kind:?}: gone from the old place");
            assert!((near(true, 500.0, 390.0) - near(false, 500.0, 390.0)).abs() < 1e-3, "{kind:?}: not before it was seen again");
            // 600 m in 300 s is 2 m/s east, so a minute later they are more to the east than to the west
            let (east, west) = (near(true, 1350.0, 460.0), near(true, 850.0, 460.0));
            assert!(east > 1.5 * west, "{kind:?}: east {east} west {west}");
        }
    }

    #[test]
    fn friendly_squad_clears_its_surroundings() {
        let mut f = Mark::new(1, MarkKind::Friendly, 1000.0, 1000.0, 0.0);
        f.friendly = Some(FriendlyKind::Squad);
        let with = evaluate(&test_input(vec![f]), 200.0);
        let without = evaluate(&test_input(vec![]), 200.0);
        assert!(mass_near(&with, 1000.0, 1000.0, 80.0) < 0.05 * mass_near(&without, 1000.0, 1000.0, 80.0).max(1e-3) + 1e-3);
    }

    #[test]
    fn unknown_enemies_stay_within_travel_time() {
        // enemy main at x=1900; our side of the map is 1.5+ km away, out of reach early (#144)
        let inp = test_input(vec![]);
        let early = evaluate(&inp, 90.0);
        assert!(mass_near(&early, 300.0, 1000.0, 200.0) < 0.01, "early far {}", mass_near(&early, 300.0, 1000.0, 200.0));
        assert!(mass_near(&early, 1800.0, 1000.0, 300.0) > 10.0, "early near {}", mass_near(&early, 1800.0, 1000.0, 300.0));
        assert!((early.total - inp.cfg.enemy_count).abs() < 1.0, "total {}", early.total);
        let late = evaluate(&inp, 900.0);
        assert!(mass_near(&late, 300.0, 1000.0, 200.0) > 0.1, "late far {}", mass_near(&late, 300.0, 1000.0, 200.0));
    }

    #[test]
    fn arrival_is_foot_or_vehicle_from_the_main() {
        let inp = test_input(vec![]);
        let a = arrival_times(&inp, &[], 10_000.0).unwrap();
        let g = &inp.grid;
        // 1 km from the main: by truck 45 s + 1000/12, sooner than 250 s on foot
        let at = a[g.cell_of(900.0, 1000.0)];
        let by_truck = inp.cfg.mount_delay + 1000.0 / inp.cfg.drive_speed;
        assert!((at - by_truck).abs() < 25.0, "arrival {at} vs {by_truck}");
        // a sighting there 30 s in makes its surroundings reachable from then
        let m = Mark::new(1, MarkKind::Seen, 400.0, 1000.0, 30.0);
        let a = arrival_times(&inp, &[&m], 10_000.0).unwrap();
        assert!(a[g.cell_of(400.0, 1000.0)] < 40.0);
    }

    #[test]
    fn a_short_dash_arrives_sooner_than_the_sustained_pace() {
        let inp = test_input(vec![]);
        let rally = Mark::new(1, MarkKind::Rally, 410.0, 1010.0, 0.0);
        let a = arrival_times(&inp, &[&rally], 10_000.0).unwrap();
        let g = &inp.grid;
        // 200 m: sprinting beats 4 m/s; the map is flat and empty
        let at = a[g.cell_of(610.0, 1010.0)];
        assert!((at - sprint_time(200.0)).abs() < 3.0 && at < 200.0 / inp.cfg.foot_speed, "dash {at}");
        assert!(opening_pace(20.0) > 1.2 && (opening_pace(240.0) - 1.0).abs() < 1e-4);
    }

    /// The 2 km test map with a lake across the way east, open only at the bottom, and optionally a
    /// road.
    fn lake_input(marks: Vec<Mark>, road: Option<Vec<(f32, f32)>>) -> ModelInput {
        let mut inp = test_input(marks);
        let mut t = crate::terrain::TerrainMap::empty();
        for j in 0..t.res * 7 / 10 {
            for i in t.res * 5 / 10..t.res * 6 / 10 {
                t.water[j * t.res + i] = crate::terrain::WATER_DEEP;
            }
        }
        let meta = crate::data::VariantMeta {
            id: "v".into(),
            map_id: "m".into(),
            map_name: "m".into(),
            width: 2000.0,
            height: 2000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        let mut g = Grid::build(&meta, None, &t, &[], &inp.cfg);
        if let Some(l) = road {
            g.apply_roads(&crate::roads::Roads { lines: vec![l], ..Default::default() }, &inp.cfg);
        }
        inp.grid = Arc::new(g);
        inp
    }

    #[test]
    fn a_heading_blocked_by_water_leads_round_it() {
        // moving east at (850, 1000), 150 m from a lake whose southern end is at y = 1400
        let mut m = Mark::new(1, MarkKind::Seen, 850.0, 1000.0, 0.0);
        m.count = 6;
        m.heading = Some(0.0);
        m.speed = Some(3.0);
        let mut inp = lake_input(vec![m], None);
        inp.cfg.enemy_count = 6.0;
        inp.rules.main_spawn = 0.0;
        let f = evaluate(&inp, 150.0);
        let (south, north) = (mass_near(&f, 950.0, 1450.0, 150.0), mass_near(&f, 950.0, 550.0, 150.0));
        assert!(south > 1.5 * north, "south {south} north {north}");
    }

    #[test]
    fn a_road_takes_a_vehicle_further_round_the_lake() {
        let mut m = Mark::new(1, MarkKind::Vehicle, 300.0, 1000.0, 0.0);
        m.heading = Some(0.0);
        m.speed = Some(10.0);
        // the road runs east, turns south past the lake's end and carries on east
        let road = vec![(200.0, 1000.0), (700.0, 1000.0), (900.0, 1500.0), (1900.0, 1500.0)];
        let near = |inp: &ModelInput, x: f32, y: f32| {
            let f = evaluate(inp, 60.0);
            let g = &inp.grid;
            (0..f.w * f.h).filter(|&c| (g.center(c).0 - x).hypot(g.center(c).1 - y) < 120.0).map(|c| f.vehicles[c]).sum::<f32>()
        };
        let with = near(&lake_input(vec![m.clone()], Some(road)), 1000.0, 1500.0);
        let without = near(&lake_input(vec![m], None), 1000.0, 1500.0);
        assert!(with > 1.3 * without, "with {with} without {without}");
    }

    #[test]
    fn single_use_vehicle_never_respawns_from_the_enemy_main() {
        let veh_mass = |single_use: bool| {
            let v: crate::data::Vehicle = serde_json::from_str(&format!(
                r#"{{"type": "Drone", "rawType": "BP_D", "respawn": 1, "vehType": "MBT", "singleUse": {single_use}}}"#
            ))
            .unwrap();
            let mut m = Mark::new(1, MarkKind::Vehicle, 300.0, 1000.0, 0.0);
            m.vehicle = Some("Drone".into());
            m.end = Some(10.0);
            let mut inp = test_input(vec![m]);
            inp.rules.main_spawn = 0.0;
            inp.enemy_vehicles = Arc::new(HashMap::from([("Drone".to_string(), v)]));
            let f = evaluate(&inp, 200.0);
            mass_near_of(&f.vehicles, &f, 1900.0, 1000.0, 200.0)
        };
        let once = veh_mass(true);
        let again = veh_mass(false);
        assert!(once < 1e-4, "single-use vehicle respawned: {once}");
        assert!(again > 0.1, "ordinary vehicle should respawn: {again}");
    }

    fn mass_near_of(v: &[f32], f: &Field, x: f32, y: f32, r: f32) -> f32 {
        let mut s = 0.0;
        for c in 0..f.w * f.h {
            let cx = ((c % f.w) as f32 + 0.5) * f.cell;
            let cy = ((c / f.w) as f32 + 0.5) * f.cell;
            if (cx - x).hypot(cy - y) <= r {
                s += v[c];
            }
        }
        s
    }

    #[test]
    fn a_distant_marker_fades_to_about_zero() {
        // a lone sighting 2 km-scale away from any squad: its mass should be gone within half an hour,
        // not held up by a permanent floor (#223)
        let mut no_mark = test_input(vec![]);
        no_mark.rules.main_spawn = 0.0;
        let mut inp = test_input(vec![Mark::new(1, MarkKind::Seen, 1000.0, 1000.0, 0.0)]);
        inp.rules.main_spawn = 0.0;
        let excess = |t: f32| {
            let with = mass_near(&evaluate(&inp, t), 1000.0, 1000.0, 150.0);
            let without = mass_near(&evaluate(&no_mark, t), 1000.0, 1000.0, 150.0);
            with - without
        };
        let fresh = excess(30.0);
        let old = excess(1800.0);
        assert!(fresh > 0.05, "fresh sighting should carry mass, got {fresh}");
        assert!(old < 0.1 * fresh, "old sighting should have faded: fresh {fresh} old {old}");
    }

    #[test]
    fn road_background_gain_needs_a_corridor_or_objective() {
        let cfg = Config::default();
        // no corridor and no objective nearby: no lift at all
        assert_eq!(road_background_gain(&cfg, 0.0, 0.0), 1.0);
        // on the live corridor or next to an objective: the full road bias
        assert!((road_background_gain(&cfg, 1.0, 0.0) - cfg.road_bias).abs() < 1e-6);
        assert!((road_background_gain(&cfg, 0.0, 1.0) - cfg.road_bias).abs() < 1e-6);
        // a partial gate scales the bias between the two
        let half = road_background_gain(&cfg, 0.5, 0.2);
        assert!(half > 1.0 && half < cfg.road_bias);
    }

    #[test]
    fn a_squad_does_not_clear_behind_a_wall() {
        let mut m = Mark::new(1, MarkKind::Friendly, 1000.0, 1000.0, 0.0);
        m.friendly = Some(FriendlyKind::Squad);
        let mut inp = test_input(vec![m]);
        let mut s = crate::viewshed::Surface::new(2000.0, 2000.0, None, 2.0);
        // 8 m high, 40 m east of the squad
        s.raise_footprint([(1040.0, 900.0), (1046.0, 900.0), (1046.0, 1100.0), (1040.0, 1100.0)], 8.0, false);
        inp.sight = Some(Arc::new(Sight::new(Arc::new(s), true)));
        let f = evaluate(&inp, 600.0);
        let (behind, open) = (mass_near(&f, 1090.0, 1000.0, 25.0), mass_near(&f, 910.0, 1000.0, 25.0));
        assert!(behind > 5.0 * open.max(1e-6), "behind {behind} open {open}");
    }

    #[test]
    fn heading_moves_mass_forward() {
        let mut m = Mark::new(1, MarkKind::Seen, 500.0, 500.0, 0.0);
        m.count = 5;
        m.heading = Some(0.0); // east
        m.speed = Some(2.5);
        let f = evaluate(&test_input(vec![m]), 120.0);
        let ahead = mass_near(&f, 800.0, 500.0, 100.0);
        let behind = mass_near(&f, 200.0, 500.0, 100.0);
        assert!(ahead > 3.0 * behind.max(1e-3), "ahead {ahead} behind {behind}");
    }

    #[test]
    fn a_dragged_contact_moves_mass_along_its_displacement() {
        let mut m = Mark::new(1, MarkKind::Seen, 200.0, 500.0, 0.0);
        m.count = 5;
        m.displace((300.0, 0.0), 120.0); // dragged east, now at 500
        let f = evaluate(&test_input(vec![m]), 120.0);
        let ahead = mass_near(&f, 800.0, 500.0, 100.0);
        let behind = mass_near(&f, 200.0, 500.0, 100.0);
        assert!(ahead > 3.0 * behind.max(1e-3), "ahead {ahead} behind {behind}");
    }

    #[test]
    fn steep_slope_blocks_probability_leak() {
        let mut m = Mark::new(1, MarkKind::Seen, 1300.0, 1000.0, 0.0);
        m.count = 8;
        let mut inp = test_input(vec![m]);
        inp.rules.main_spawn = 0.0;
        inp.cfg.enemy_count = 8.0;
        let res = 200usize;
        let mut hs = vec![0f32; res * res];
        for v in 0..res {
            for u in 0..res {
                let x = (u as f32 + 0.5) / res as f32 * 2000.0;
                if (980.0..1020.0).contains(&x) {
                    hs[v * res + u] = 40.0;
                }
            }
        }
        let meta = crate::data::VariantMeta {
            id: "v".into(),
            map_id: "m".into(),
            map_name: "m".into(),
            width: 2000.0,
            height: 2000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        inp.grid = Arc::new(Grid::build(&meta, Some((&hs, res, res)), &crate::terrain::TerrainMap::empty(), &[], &inp.cfg));
        let f = evaluate(&inp, 300.0);
        let west_of_cliff = mass_near(&f, 700.0, 1000.0, 250.0);
        let east_of_cliff = mass_near(&f, 1300.0, 1000.0, 250.0);
        assert_eq!(west_of_cliff, 0.0, "steep ridge must block probability, got {west_of_cliff}");
        assert!(east_of_cliff > 1.0, "east side should hold mass, got {east_of_cliff}");
    }

    #[test]
    fn probability_concentrates_along_roads_over_open_ground() {
        let mut m = Mark::new(1, MarkKind::Seen, 500.0, 1000.0, 0.0);
        m.count = 6;
        let mut inp = test_input(vec![m]);
        let meta = crate::data::VariantMeta {
            id: "v".into(),
            map_id: "m".into(),
            map_name: "m".into(),
            width: 2000.0,
            height: 2000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        let mut g = Grid::build(&meta, None, &crate::terrain::TerrainMap::empty(), &[], &inp.cfg);
        g.apply_roads(
            &crate::roads::Roads { lines: vec![vec![(100.0, 1000.0), (1900.0, 1000.0)]], ..Default::default() },
            &inp.cfg,
        );
        inp.grid = Arc::new(g);
        let f = evaluate(&inp, 180.0);
        // Compare cells at the same distance (200 m) from the sighting: on the road vs off in open ground.
        let on_road = f.expected[inp.grid.cell_of(700.0, 1000.0)];
        let open_field = f.expected[inp.grid.cell_of(500.0, 1200.0)];
        assert!(on_road > open_field * 2.0, "road {on_road} should exceed open field {open_field}");
    }

    fn two_flag_input(marks: Vec<Mark>, gamemode: &str, flag_events: Vec<crate::session::FlagEvent>) -> ModelInput {
        let mut inp = test_input(marks);
        let slot = |id: &str, team: Option<u8>, x: f32, y: f32| crate::data::Slot {
            id: id.into(),
            order: 0,
            team,
            name: id.into(),
            x,
            y,
            points: vec![crate::data::Point { name: id.into(), x, y, r: 50.0, shapes: vec![] }],
        };
        let mut layer = (*inp.layer).clone();
        layer.gamemode = gamemode.into();
        layer.slots = vec![
            slot("M1", Some(1), 100.0, 1000.0),
            slot("A", None, 700.0, 1000.0),
            slot("B", None, 1300.0, 1000.0),
            slot("M2", Some(2), 1900.0, 1000.0),
        ];
        layer.lanes = vec![crate::data::Lane {
            name: "L".into(),
            slots: vec!["M1".into(), "A".into(), "B".into(), "M2".into()],
        }];
        inp.layer = Arc::new(layer);
        let st = Arc::make_mut(&mut inp.state);
        st.flag_events = flag_events;
        inp
    }

    #[test]
    fn enemies_on_their_objective_transit_toward_our_adjacent_objective() {
        let mut m = Mark::new(1, MarkKind::Seen, 1300.0, 1000.0, 100.0);
        m.count = 8;
        let evs = vec![
            crate::session::FlagEvent { t: 0.0, key: point_key("A", "A"), state: FlagState::Ours },
            crate::session::FlagEvent { t: 0.0, key: point_key("B", "B"), state: FlagState::Theirs },
        ];
        let mut inp = two_flag_input(vec![m], "AAS", evs);
        inp.rules.main_spawn = 0.0;
        let f = evaluate(&inp, 250.0);
        let intel_near = |x: f32, y: f32, r: f32| -> f32 {
            (0..f.w * f.h)
                .filter(|&c| {
                    let (cx, cy) = inp.grid.center(c);
                    (cx - x).hypot(cy - y) <= r
                })
                .map(|c| f.intel[c])
                .sum()
        };
        let toward_ours = intel_near(1000.0, 1000.0, 160.0);
        let behind_theirs = intel_near(1600.0, 1000.0, 160.0);
        let holding_theirs = intel_near(1300.0, 1000.0, 140.0);
        assert!(
            toward_ours > behind_theirs * 2.0,
            "mass should transit toward our adjacent flag: toward {toward_ours} behind {behind_theirs}"
        );
        assert!(holding_theirs > 0.2, "a defending share should stay near their flag: {holding_theirs}");
    }

    #[test]
    fn enemy_flag_capture_emits_advancing_transit_wave() {
        let evs = vec![
            crate::session::FlagEvent { t: 0.0, key: point_key("A", "A"), state: FlagState::Ours },
            crate::session::FlagEvent { t: 600.0, key: point_key("B", "B"), state: FlagState::Theirs },
        ];
        let mut inp = two_flag_input(vec![], "AAS", evs);
        inp.rules.main_spawn = 0.0;
        // Mid-match capture (t = 600 s): the entire map is already reachable, isolating the wave.
        let early = evaluate(&inp, 610.0);
        let mid = evaluate(&inp, 760.0);
        let mid_toward = mass_near(&mid, 980.0, 1000.0, 150.0);
        let mid_behind = mass_near(&mid, 1620.0, 1000.0, 150.0);
        let early_toward = mass_near(&early, 980.0, 1000.0, 150.0);
        assert!(
            mid_toward > mid_behind * 1.8,
            "captured flag should push mass toward our adjacent flag: toward {mid_toward} behind {mid_behind}"
        );
        assert!(
            mid_toward > early_toward * 1.15,
            "wave should advance toward our flag over time: early {early_toward} mid {mid_toward}"
        );
    }

    #[test]
    fn invasion_defenders_do_not_transit_back_to_fallen_friendly_flag() {
        let evs = vec![
            crate::session::FlagEvent { t: 0.0, key: point_key("A", "A"), state: FlagState::Ours },
            crate::session::FlagEvent { t: 0.0, key: point_key("B", "B"), state: FlagState::Theirs },
        ];
        let inp = two_flag_input(vec![], "Invasion", evs);
        let flags = flags_at(&inp.layer, &inp.state, 100.0);
        assert!(enemy_transits(&inp.layer, &flags, inp.my_team).is_empty());
    }

    #[test]
    fn explaining_a_cell_names_the_marks_and_rules_behind_it() {
        let hab = Mark::new(7, MarkKind::Hab, 1000.0, 1000.0, 10.0);
        let inp = test_input(vec![hab, Mark::new(8, MarkKind::Cleared, 100.0, 100.0, 20.0)]);
        let f = evaluate(&inp, 120.0);
        let a = explain_cell(&inp, 120.0, 1010.0, 1010.0).unwrap();
        let c = (1010.0f32 / f.cell) as usize * f.w + (1010.0f32 / f.cell) as usize;
        assert!((a.posterior - f.expected[c]).abs() < 1e-9);
        assert!((a.prior - (f.expected[c] - f.intel[c])).abs() < 1e-9);
        // the HAB puts mass here, weighted by the hab_spawn rule, and tops the list
        let top = &a.factors[0];
        assert_eq!(top.rule_id, "hab_spawn");
        assert_eq!(top.learned_weight, Rules::default().hab_spawn);
        assert_eq!(top.source, Source::Mark { id: 7, kind: "HAB", x: 1000.0, y: 1000.0 });
        assert!(top.raw_score > 0.0 && a.posterior > a.prior);
        assert!(a.factors.windows(2).all(|w| w[0].raw_score.abs() >= w[1].raw_score.abs()));
        // a cell far from the HAB gets less from it
        let far = explain_cell(&inp, 120.0, 100.0, 1900.0).unwrap();
        let far_hab = far.factors.iter().find(|f| f.rule_id == "hab_spawn").map_or(0.0, |f| f.raw_score);
        assert!(far_hab < top.raw_score);
        assert!(explain_cell(&inp, 120.0, -1.0, 0.0).is_none());
        assert!(explain_cell(&inp, 120.0, 1e7, 0.0).is_none());
    }
}
