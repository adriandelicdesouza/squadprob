//! FOB advice for our side: how close each HAB is to being overrun, where our next FOB radio could
//! go, and the threat rings around marked enemy weapons and spawns.
//!
//! Three parts, all estimates:
//!   * **HAB overrun risk** (`hab_proxy_risks`): expected hostiles around every HAB, ours and theirs,
//!     against Squad's sliding overrun rule. Around ours the enemy presence field (`field::Field`)
//!     says how many; around theirs our own marked units do.
//!   * **FOB placement** (`advise`): candidate spots for our next radio around the objectives, kept
//!     only where Squad lets a radio stand, and scored by cover, road access, distance to the
//!     objective and how few enemies are expected there.
//!   * **Threat rings** (`threat_rings`): how far a marked enemy weapon reaches, and the radius each
//!     enemy spawn's rule covers. Tank and IFV rings are clipped to what they can see when the 3D
//!     surface (`sight::Sight`) has loaded.

use crate::data::{Layer, Shape};
use crate::emplacement::{buildable, FOB_RADIUS};
use crate::field::Field;
use crate::flags::situation;
use crate::grid::{point_in_poly, Grid, Mobility};
use crate::stamina::sprint_time;
use crate::roads::Roads;
use crate::session::{DeployableKind, FlagState, FriendlyKind, Mark, MarkId, MarkKind};
use crate::sight::Sight;
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------------------------
// HAB overrun risk
// ---------------------------------------------------------------------------------------------

/// Squad's HAB overrun rule (Squad Wiki, "Hideout"; the figures as given in the build spec, not
/// re-checked here): spawning stops once 2 enemies are within 20 m, and the count needed grows
/// linearly with the radius up to 8 enemies within 80 m. That is one more enemy for every 10 m.
pub const OVERRUN_NEAR_M: f32 = 20.0;
pub const OVERRUN_NEAR_N: f32 = 2.0;
pub const OVERRUN_FAR_M: f32 = 80.0;
pub const OVERRUN_FAR_N: f32 = 8.0;
/// Seconds an overrun HAB needs, clear of enemies, before it spawns again (Squad Wiki, "Hideout";
/// as given in the build spec, not re-checked here).
pub const OVERRUN_RECOVERY_S: f32 = 30.0;
/// Below this chance a HAB reads as likely safe; from `RISK_HIGH` up, as likely overrun. Guesses.
const RISK_LOW: f32 = 0.15;
const RISK_HIGH: f32 = 0.5;

/// Enemies needed within `r` metres to overrun a HAB, on the sliding rule. Outside 20..80 m the
/// rule says nothing: inside 20 m it is 2, past 80 m nobody counts.
pub fn overrun_threshold(r: f32) -> f32 {
    let k = ((r - OVERRUN_NEAR_M) / (OVERRUN_FAR_M - OVERRUN_NEAR_M)).clamp(0.0, 1.0);
    OVERRUN_NEAR_N + k * (OVERRUN_FAR_N - OVERRUN_NEAR_N)
}

/// The overrun estimate for one HAB.
#[derive(Debug, Clone, PartialEq)]
pub struct HabProxyRisk {
    pub hab_id: MarkId,
    /// Our HAB (the hostiles are the enemy), else theirs (the hostiles are our units).
    pub friendly: bool,
    pub x: f32,
    pub y: f32,
    /// Expected hostiles within 20, 50 and 80 m.
    pub expected_enemies_20m: f32,
    pub expected_enemies_50m: f32,
    pub expected_enemies_80m: f32,
    /// Estimated chance the HAB is overrun now (0..1).
    pub proxy_probability: f32,
    pub status_label: String,
}

/// Chance a Poisson count with mean `lambda` reaches `k` or more.
fn poisson_at_least(lambda: f32, k: u32) -> f32 {
    if k == 0 {
        return 1.0;
    }
    if lambda <= 0.0 {
        return 0.0;
    }
    let lambda = lambda as f64;
    let (mut term, mut below) = ((-lambda).exp(), 0.0f64);
    for i in 0..k {
        if i > 0 {
            term *= lambda / i as f64;
        }
        below += term;
    }
    (1.0 - below).clamp(0.0, 1.0) as f32
}

/// Expected enemy infantry the field puts within `r` of (x, y). Each field cell counts by the share
/// of it inside the circle, so small circles over coarse cells still come out right.
pub fn field_within(f: &Field, x: f32, y: f32, r: f32) -> f32 {
    if f.w == 0 || f.h == 0 || f.cell <= 0.0 || r <= 0.0 {
        return 0.0;
    }
    let c = f.cell;
    let lo = |v: f32| ((v - r) / c).floor().max(0.0) as usize;
    let hi = |v: f32, n: usize| (((v + r) / c).ceil().max(0.0) as usize).min(n);
    let mut sum = 0.0;
    for j in lo(y)..hi(y, f.h) {
        for i in lo(x)..hi(x, f.w) {
            let v = f.expected.get(j * f.w + i).copied().unwrap_or(0.0);
            if v <= 0.0 {
                continue;
            }
            let (x0, y0) = (i as f32 * c, j as f32 * c);
            // nearest and farthest point of the cell from the centre
            let nx = x.clamp(x0, x0 + c) - x;
            let ny = y.clamp(y0, y0 + c) - y;
            if nx.hypot(ny) > r {
                continue;
            }
            let fx = (x - x0).abs().max((x - x0 - c).abs());
            let fy = (y - y0).abs().max((y - y0 - c).abs());
            let share = if fx.hypot(fy) <= r {
                1.0
            } else {
                const K: usize = 8;
                let n = (0..K * K)
                    .filter(|k| {
                        let (a, b) = ((k % K) as f32 + 0.5, (k / K) as f32 + 0.5);
                        (x0 + a * c / K as f32 - x).hypot(y0 + b * c / K as f32 - y) <= r
                    })
                    .count();
                n as f32 / (K * K) as f32
            };
            sum += v * share;
        }
    }
    sum
}

/// Chance of an overrun given the expected hostiles within radius `r`, `lambda(r)`: the worst of the
/// rule's steps (20, 30, ... 80 m), each a Poisson count reaching that step's threshold.
fn overrun_chance(lambda: impl Fn(f32) -> f32) -> f32 {
    let mut p: f32 = 0.0;
    let mut r = OVERRUN_NEAR_M;
    while r <= OVERRUN_FAR_M + 0.1 {
        let need = overrun_threshold(r).round() as u32;
        p = p.max(poisson_at_least(lambda(r), need));
        r += 10.0;
    }
    p
}

fn status(p: f32) -> String {
    if p < RISK_LOW {
        "Likely safe".into()
    } else if p < RISK_HIGH {
        "At risk".into()
    } else {
        format!("Likely overrun, {OVERRUN_RECOVERY_S:.0} s to recover once clear")
    }
}

fn is_our(m: &Mark, k: FriendlyKind) -> bool {
    m.kind == MarkKind::Friendly && m.friendly == Some(k)
}

/// Overrun estimate for every HAB standing at `t`. Our HABs read the enemy presence field (enemy
/// infantry per cell); enemy HABs count our marked squads, fireteams, players and vehicles nearby.
pub fn hab_proxy_risks(marks: &[Mark], t: f32, field: &Field) -> Vec<HabProxyRisk> {
    let ours: Vec<&Mark> =
        marks.iter().filter(|m| m.kind == MarkKind::Friendly && m.friendly.is_some_and(|k| k.moves()) && m.active_at(t)).collect();
    let near_ours = |x: f32, y: f32, r: f32| -> f32 { ours.iter().filter(|m| (m.x - x).hypot(m.y - y) <= r).map(|m| m.alive(t) as f32).sum() };
    marks
        .iter()
        .filter(|m| m.active_at(t))
        .filter_map(|m| {
            let friendly = if is_our(m, FriendlyKind::Hab) {
                true
            } else if m.kind == MarkKind::Hab {
                false
            } else {
                return None;
            };
            let lambda = |r: f32| if friendly { field_within(field, m.x, m.y, r) } else { near_ours(m.x, m.y, r) };
            let p = overrun_chance(&lambda);
            Some(HabProxyRisk {
                hab_id: m.id,
                friendly,
                x: m.x,
                y: m.y,
                expected_enemies_20m: lambda(20.0),
                expected_enemies_50m: lambda(50.0),
                expected_enemies_80m: lambda(80.0),
                proxy_probability: p,
                status_label: status(p),
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Rally burn risk and concealed pockets
// ---------------------------------------------------------------------------------------------

/// An enemy within this distance burns a rally (AGENTS.md, "Game rules used by the app": "An enemy
/// within 30 m burns one").
pub const RALLY_BURN_RADIUS_M: f32 = 30.0;
/// A moving enemy contact counts when its track comes within the burn radius in this many seconds.
const CONTACT_LOOKAHEAD_S: f32 = 20.0;
/// Pockets are tried on rings this far from a primary objective (m).
const POCKET_MIN: f32 = 120.0;
const POCKET_MAX: f32 = 300.0;
const POCKET_STEP: f32 = 30.0;
/// Enemies are counted this far round a pocket (m): twice the burn radius, for some margin.
const POCKET_ENEMY_R: f32 = 2.0 * RALLY_BURN_RADIUS_M;
/// A road closer than this puts a pocket in the traffic (m); the score is full from `POCKET_ROAD_FAR`.
const POCKET_ROAD_NEAR: f32 = 30.0;
const POCKET_ROAD_FAR: f32 = 100.0;
/// A sprint back to the flag longer than this scores nothing (s). A guess.
const POCKET_SPRINT_MAX_S: f32 = 45.0;
/// Pockets closer than this to a better one are left out (m).
const POCKET_SPREAD_M: f32 = 100.0;
const POCKET_COUNT: usize = 3;
const W_P_CONCEAL: f32 = 0.3;
const W_P_ENEMY: f32 = 0.3;
const W_P_ROAD: f32 = 0.15;
const W_P_SPRINT: f32 = 0.25;

/// The burn estimate for one of our rallies.
#[derive(Debug, Clone, PartialEq)]
pub struct RallyBurnRisk {
    pub rally_id: MarkId,
    pub x: f32,
    pub y: f32,
    /// Expected enemy infantry within 30 m, from the presence field.
    pub expected_enemies: f32,
    /// Marked enemies that reach 30 m of the rally within 20 s.
    pub contacts: f32,
    /// Estimated chance an enemy is within 30 m (0..1).
    pub burn_probability: f32,
    pub status_label: String,
}

fn burn_status(p: f32) -> String {
    if p < RISK_LOW {
        "Likely safe".into()
    } else if p < RISK_HIGH {
        "At risk of a burn".into()
    } else {
        "Likely burned".into()
    }
}

/// Whether a marked enemy, standing or walking on its heading, comes within `r` of (x, y) inside
/// `CONTACT_LOOKAHEAD_S`.
fn reaches(m: &Mark, x: f32, y: f32, r: f32) -> bool {
    let (dx, dy) = (x - m.x, y - m.y);
    let v = m.speed.unwrap_or(0.0).max(0.0);
    let Some(h) = m.heading.filter(|_| v > 0.2) else { return dx.hypot(dy) <= r };
    let (ux, uy) = (h.cos(), h.sin());
    let along = (dx * ux + dy * uy).clamp(0.0, v * CONTACT_LOOKAHEAD_S);
    (dx - ux * along).hypot(dy - uy * along) <= r
}

/// Burn estimate for every friendly rally standing at `t`: the presence field within 30 m plus the
/// marked enemy contacts that walk to within 30 m soon. An estimate.
pub fn rally_burn_risks(marks: &[Mark], t: f32, field: &Field) -> Vec<RallyBurnRisk> {
    let foes: Vec<&Mark> = marks.iter().filter(|m| matches!(m.kind, MarkKind::Seen | MarkKind::Sound | MarkKind::Vehicle) && m.active_at(t)).collect();
    marks
        .iter()
        .filter(|m| is_our(m, FriendlyKind::Rally) && m.active_at(t))
        .map(|m| {
            let expected_enemies = field_within(field, m.x, m.y, RALLY_BURN_RADIUS_M);
            let contacts: f32 = foes.iter().filter(|f| reaches(f, m.x, m.y, RALLY_BURN_RADIUS_M)).map(|f| f.alive(t) as f32).sum();
            let p = (1.0 - (-(expected_enemies + contacts)).exp()).clamp(0.0, 1.0);
            RallyBurnRisk { rally_id: m.id, x: m.x, y: m.y, expected_enemies, contacts, burn_probability: p, status_label: burn_status(p) }
        })
        .collect()
}

/// A place to put a rally that is hard to find and quick to get back from.
#[derive(Debug, Clone, PartialEq)]
pub struct RallyPocket {
    pub x: f32,
    pub y: f32,
    /// Weighted total (0..1).
    pub score: f32,
    pub concealment: f32,
    pub low_enemy: f32,
    /// 1 well clear of roads.
    pub road: f32,
    /// 1 for a quick sprint back to the flag.
    pub sprint: f32,
    pub sprint_s: f32,
    pub objective: String,
    pub objective_m: f32,
    pub enemies: Option<f32>,
    pub summary: String,
}

/// Up to three concealed rally spots 120..300 m from the main objectives, apart from each other. An
/// estimate; heavy with line of sight loaded, so run it off the UI thread.
pub fn rally_pockets(inp: &AdvisorInputs) -> Vec<RallyPocket> {
    if inp.objectives.is_empty() {
        return Vec::new();
    }
    let wmax = inp.objectives.iter().map(|o| o.w).fold(0.0f32, f32::max);
    let mut cands: Vec<RallyPocket> = Vec::new();
    for o in inp.objectives.iter().filter(|o| o.w >= 0.5 * wmax) {
        let geo = inp.grid.map(|g| g.geodesic(o.x, o.y, Mobility::Infantry));
        let mut r = POCKET_MIN;
        while r <= POCKET_MAX + 0.1 {
            let n = ((std::f32::consts::TAU * r / POCKET_STEP).ceil() as usize).max(8);
            for k in 0..n {
                let a = k as f32 / n as f32 * std::f32::consts::TAU;
                let (x, y) = (o.x + r * a.cos(), o.y + r * a.sin());
                if x < 0.0 || y < 0.0 || x > inp.width || y > inp.height {
                    continue;
                }
                if inp.layer.border.len() >= 3 && !point_in_poly(x, y, &inp.layer.border) {
                    continue;
                }
                if inp.blocked.and_then(|g| grid_at(g, x, y)).is_some_and(|v| v != 0) {
                    continue;
                }
                if inp.walk.and_then(|g| grid_at(g, x, y)).is_some_and(|v| v <= 0.0) {
                    continue;
                }
                let enemies = inp.field.map(|f| field_within(f, x, y, POCKET_ENEMY_R));
                let low_enemy = enemies.map_or(0.5, |e| (-e / 1.5).exp());
                let road = match inp.roads {
                    None => 0.5,
                    Some(rd) => rd.nearest(x, y, POCKET_ROAD_FAR).map_or(1.0, |p| ((p.0 - x).hypot(p.1 - y) - POCKET_ROAD_NEAR) / (POCKET_ROAD_FAR - POCKET_ROAD_NEAR)).clamp(0.0, 1.0),
                };
                // travel distance back to the flag: over the ground when the grid is there, else straight
                let dist = match (&geo, inp.grid) {
                    (Some(d), Some(g)) => d.get(g.cell_of(x, y)).copied().filter(|v| v.is_finite()).unwrap_or(f32::INFINITY),
                    _ => r,
                };
                let sprint_s = if dist.is_finite() { sprint_time(dist) } else { f32::INFINITY };
                let sprint = if sprint_s.is_finite() { (1.0 - sprint_s / POCKET_SPRINT_MAX_S).clamp(0.0, 1.0) } else { 0.0 };
                let mut c = RallyPocket { x, y, score: 0.0, concealment: 0.5, low_enemy, road, sprint, sprint_s, objective: o.name.clone(), objective_m: r, enemies, summary: String::new() };
                c.score = pocket_total(&c);
                cands.push(c);
            }
            r += POCKET_STEP;
        }
    }
    cands.sort_by(|a, b| b.score.total_cmp(&a.score));
    if let Some(s) = inp.sight {
        // only the most promising get the line-of-sight check: how much of the ground around a spot
        // can see it (terrain, buildings and trees are in the surface)
        cands.truncate(SIGHT_CHECKS);
        for c in cands.iter_mut() {
            c.concealment = 1.0 - s.from(c.x, c.y, CONCEAL_RANGE).share();
            c.score = pocket_total(c);
        }
        cands.sort_by(|a, b| b.score.total_cmp(&a.score));
    }
    let mut out: Vec<RallyPocket> = Vec::new();
    for c in cands {
        if out.len() >= POCKET_COUNT {
            break;
        }
        if out.iter().any(|s| (s.x - c.x).hypot(s.y - c.y) < POCKET_SPREAD_M) {
            continue;
        }
        out.push(c);
    }
    let seen = inp.sight.is_some();
    for c in &mut out {
        c.summary = pocket_summary(c, seen);
    }
    out
}

fn pocket_total(c: &RallyPocket) -> f32 {
    W_P_CONCEAL * c.concealment + W_P_ENEMY * c.low_enemy + W_P_ROAD * c.road + W_P_SPRINT * c.sprint
}

fn pocket_summary(c: &RallyPocket, seen: bool) -> String {
    let mut out = vec![format!("{:.0} m from {}", c.objective_m, c.objective)];
    if seen {
        out.push(if c.concealment >= 0.7 { "well hidden" } else if c.concealment >= 0.4 { "some cover" } else { "easy to see" }.into());
    }
    if c.sprint_s.is_finite() {
        out.push(format!("about {:.0} s sprint back", c.sprint_s));
    }
    if c.road < 0.3 {
        out.push("near a road".into());
    }
    if let Some(e) = c.enemies {
        out.push(if e < 0.5 { "few enemies expected".into() } else { format!("about {e:.0} enemies expected nearby") });
    }
    out.join(", ")
}

// ---------------------------------------------------------------------------------------------
// FOB placement
// ---------------------------------------------------------------------------------------------

/// A FOB radio must stand this far from a main (AGENTS.md, "Game rules used by the app").
pub const MAIN_CLEARANCE_M: f32 = 150.0;
/// The distance to the objective a FOB is best at (m): close enough to reach, far enough not to be
/// found by everyone walking to the flag. A guess from how FOBs are played.
pub const REACH_BEST: (f32, f32) = (200.0, 350.0);
/// Candidates are tried on rings this far from each objective (m), every `RING_STEP` metres.
const RING_MIN: f32 = 100.0;
const RING_MAX: f32 = 550.0;
const RING_STEP: f32 = 25.0;
/// Enemies are counted within this distance of a candidate (m): the radio's own build range.
const ENEMY_R: f32 = FOB_RADIUS;
/// How far around a candidate its exposure is measured (m).
const CONCEAL_RANGE: f32 = 300.0;
/// A road farther than this does nothing for logistics (m). A guess.
const ROAD_FAR: f32 = 300.0;
/// Candidates closer than this to a better one are left out, so the five are real alternatives.
const SPREAD_M: f32 = 120.0;
/// How many candidates get the (slower) line-of-sight check.
const SIGHT_CHECKS: usize = 30;
/// Whether our FOB supports a flag we are defending or one we are attacking (#433).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectiveRole {
    Defense,
    Attack,
}

impl ObjectiveRole {
    pub fn label(self) -> &'static str {
        match self {
            ObjectiveRole::Defense => "Defense",
            ObjectiveRole::Attack => "Attack",
        }
    }
}

/// How much each part counts in the total. Guesses.
const W_CONCEAL: f32 = 0.25;
const W_ROAD: f32 = 0.18;
const W_REACH: f32 = 0.25;
const W_ENEMY: f32 = 0.17;
const W_FLANK: f32 = 0.15;

/// A flag our FOB should support, with how much it matters and which side the enemy approaches from.
#[derive(Debug, Clone, PartialEq)]
pub struct Objective {
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub role: ObjectiveRole,
    /// Unit vector from this objective toward the enemy approach (enemy frontline flag or enemy main).
    pub threat_dir: Option<(f32, f32)>,
}

fn unit_dir(from: (f32, f32), to: (f32, f32)) -> Option<(f32, f32)> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let d = dx.hypot(dy);
    (d > 1.0).then(|| (dx / d, dy / d))
}

/// The flags our side attacks or defends now, from the flag states as marked (#433).
pub fn objectives(layer: &Layer, flags: &BTreeMap<String, FlagState>, my_team: u8) -> Vec<Objective> {
    let enemy_team = if my_team == 1 { 2 } else { 1 };
    let enemy_main = layer.main_of(enemy_team).map(|m| (m.x, m.y));
    let slot_name = |si: usize, x: f32, y: f32| -> String {
        layer
            .slots
            .get(si)
            .and_then(|s| {
                s.points
                    .iter()
                    .min_by(|a, b| (a.x - x).hypot(a.y - y).total_cmp(&(b.x - x).hypot(b.y - y)))
                    .map(|p| p.name.clone())
                    .or_else(|| (!s.name.is_empty()).then(|| s.name.clone()))
            })
            .unwrap_or_else(|| "Objective".to_string())
    };

    let sit = situation(layer, flags, my_team, 1.0, 0.4);
    let active: Vec<usize> = (0..sit.slots.len())
        .filter(|&i| layer.slots[i].team.is_none() && sit.slots[i].state == FlagState::Active)
        .collect();
    let any_confirmed = sit.slots.iter().enumerate().any(|(i, sv)| layer.slots[i].team.is_none() && sv.state.confirms());

    // When no flag states are marked yet, fall back to the situation's default targets.
    if !any_confirmed {
        let points: Vec<(&str, f32, f32)> =
            layer.slots.iter().filter(|s| s.team.is_none()).flat_map(|s| s.points.iter().map(|p| (p.name.as_str(), p.x, p.y))).collect();
        return sit
            .targets
            .iter()
            .filter(|t| t.w > 0.0)
            .map(|t| {
                let name = points
                    .iter()
                    .min_by(|a, b| (a.1 - t.x).hypot(a.2 - t.y).total_cmp(&(b.1 - t.x).hypot(b.2 - t.y)))
                    .map_or("Objective".to_string(), |p| p.0.to_string());
                Objective { name, x: t.x, y: t.y, w: t.w, role: ObjectiveRole::Attack, threat_dir: enemy_main.and_then(|em| unit_dir((t.x, t.y), em)) }
            })
            .collect();
    }

    // Build consistent lane slot sequences oriented from our main toward the enemy main.
    let seqs = crate::flags::frontline_lanes(layer, flags, my_team);
    let inv_attacker = crate::flags::invasion_attacker(layer);
    // slot -> (weight, role, weighted threat vector sum)
    let mut picked: BTreeMap<usize, (f32, ObjectiveRole, (f32, f32))> = BTreeMap::new();
    let mut add_obj = |si: usize, w: f32, role: ObjectiveRole, threat: Option<(f32, f32)>| {
        let entry = picked.entry(si).or_insert((0.0, role, (0.0, 0.0)));
        entry.0 += w;
        // Defense takes precedence if a slot is held by us.
        if role == ObjectiveRole::Defense {
            entry.1 = ObjectiveRole::Defense;
        }
        if let Some((tx, ty)) = threat {
            entry.2.0 += tx * w;
            entry.2.1 += ty * w;
        }
    };

    if !active.is_empty() {
        for &si in &active {
            let pos = (sit.slots[si].x, sit.slots[si].y);
            let mut threat = None;
            for (seq, _) in &seqs {
                if let Some(idx) = seq.iter().position(|&s| s == si) {
                    if let Some(&nxt) = seq.get(idx + 1) {
                        threat = unit_dir(pos, (sit.slots[nxt].x, sit.slots[nxt].y));
                        break;
                    }
                }
            }
            add_obj(si, 1.0, ObjectiveRole::Attack, threat.or_else(|| enemy_main.and_then(|em| unit_dir(pos, em))));
        }
    } else {
        for (seq, wl) in &seqs {
            if *wl <= 0.0 {
                continue;
            }
            // seq is ordered from our main -> enemy main.
            if inv_attacker == Some(my_team) {
                // We attack Invasion: captured flags cannot be lost, so only support our next attack flag.
                let last_ours = seq.iter().enumerate().rfind(|&(_, &si)| layer.slots[si].team.is_none() && sit.slots[si].state == FlagState::Ours).map(|(i, _)| i);
                let start = last_ours.map_or(0, |i| i + 1);
                if let Some((idx, &att)) = seq.iter().enumerate().skip(start).find(|&(_, &si)| layer.slots[si].team.is_none() && sit.slots[si].state != FlagState::Ours) {
                    let pos = (sit.slots[att].x, sit.slots[att].y);
                    let nxt = seq.get(idx + 1).map(|&s| (sit.slots[s].x, sit.slots[s].y)).or(enemy_main);
                    add_obj(att, *wl, ObjectiveRole::Attack, nxt.and_then(|n| unit_dir(pos, n)));
                }
            } else if inv_attacker == Some(enemy_team) {
                // We defend Invasion: we cannot retake lost flags, so defend the first non-enemy flag from enemy main.
                let rev_first = seq
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|&(_, &si)| layer.slots[si].team.is_none() && sit.slots[si].state != FlagState::Theirs);
                if let Some((idx, &def)) = rev_first {
                    let pos = (sit.slots[def].x, sit.slots[def].y);
                    let nxt = seq.get(idx + 1).map(|&s| (sit.slots[s].x, sit.slots[s].y)).or(enemy_main);
                    add_obj(def, *wl, ObjectiveRole::Defense, nxt.and_then(|n| unit_dir(pos, n)));
                }
            } else {
                // AAS / RAAS: our furthest held flag is our Defense objective, the next flag toward enemy main is our Attack objective.
                let last_ours = seq
                    .iter()
                    .enumerate()
                    .rfind(|&(_, &si)| layer.slots[si].team.is_none() && sit.slots[si].state == FlagState::Ours)
                    .map(|(i, _)| i);
                let first_theirs = seq
                    .iter()
                    .enumerate()
                    .find(|&(_, &si)| layer.slots[si].team.is_none() && sit.slots[si].state == FlagState::Theirs)
                    .map(|(i, _)| i);
                if let Some(oi) = last_ours {
                    let def = seq[oi];
                    let pos = (sit.slots[def].x, sit.slots[def].y);
                    let nxt = seq.get(oi + 1).map(|&s| (sit.slots[s].x, sit.slots[s].y)).or(enemy_main);
                    add_obj(def, 0.8 * wl, ObjectiveRole::Defense, nxt.and_then(|n| unit_dir(pos, n)));
                    if let Some(&att) = seq.get(oi + 1).filter(|&&s| layer.slots[s].team.is_none()) {
                        let apos = (sit.slots[att].x, sit.slots[att].y);
                        let anxt = seq.get(oi + 2).map(|&s| (sit.slots[s].x, sit.slots[s].y)).or(enemy_main);
                        add_obj(att, 1.0 * wl, ObjectiveRole::Attack, anxt.and_then(|n| unit_dir(apos, n)));
                    }
                } else if let Some(ti) = first_theirs {
                    // Only enemy flags marked so far: attack their closest flag, defend the adjacent uncaptured flag behind it.
                    let att = seq[ti];
                    let apos = (sit.slots[att].x, sit.slots[att].y);
                    let anxt = seq.get(ti + 1).map(|&s| (sit.slots[s].x, sit.slots[s].y)).or(enemy_main);
                    add_obj(att, 1.0 * wl, ObjectiveRole::Attack, anxt.and_then(|n| unit_dir(apos, n)));
                    if ti > 0 {
                        let def = seq[ti - 1];
                        if layer.slots[def].team.is_none() {
                            let dpos = (sit.slots[def].x, sit.slots[def].y);
                            add_obj(def, 0.8 * wl, ObjectiveRole::Defense, unit_dir(dpos, apos));
                        }
                    }
                } else {
                    // Confirmed neutral flags only: support the first confirmed capture flag along the lane.
                    if let Some((idx, &si)) = seq.iter().enumerate().find(|&(_, &s)| layer.slots[s].team.is_none() && sit.slots[s].state.confirms()) {
                        let pos = (sit.slots[si].x, sit.slots[si].y);
                        let nxt = seq.get(idx + 1).map(|&s| (sit.slots[s].x, sit.slots[s].y)).or(enemy_main);
                        add_obj(si, *wl, ObjectiveRole::Attack, nxt.and_then(|n| unit_dir(pos, n)));
                    }
                }
            }
        }
    }

    picked
        .into_iter()
        .map(|(si, (w, role, (tx, ty)))| {
            let (x, y) = (sit.slots[si].x, sit.slots[si].y);
            let threat_dir = unit_dir((0.0, 0.0), (tx, ty)).or_else(|| enemy_main.and_then(|em| unit_dir((x, y), em)));
            Objective { name: slot_name(si, x, y), x, y, w, role, threat_dir }
        })
        .collect()
}

/// A grid over the map, `w` x `h` cells of `cell` metres, row-major.
pub type CellGrid<'a, T> = (&'a [T], usize, usize, f32);

fn grid_at<T: Copy>(g: CellGrid<T>, x: f32, y: f32) -> Option<T> {
    let (v, w, h, cell) = g;
    if w == 0 || h == 0 || cell <= 0.0 || x < 0.0 || y < 0.0 {
        return None;
    }
    let (i, j) = ((x / cell) as usize, (y / cell) as usize);
    if i >= w || j >= h {
        return None;
    }
    v.get(j * w + i).copied()
}

/// Everything the advisor reads.
pub struct AdvisorInputs<'a> {
    pub layer: &'a Layer,
    pub width: f32,
    pub height: f32,
    pub my_team: u8,
    pub t: f32,
    pub marks: &'a [Mark],
    /// Least distance between two of our FOB radios: the map's `fobExclusion`, 400 m unless set.
    pub fob_spacing: f32,
    pub objectives: &'a [Objective],
    pub field: Option<&'a Field>,
    pub roads: Option<&'a Roads>,
    pub sight: Option<&'a Sight>,
    /// Precomputed exposure (0..255, square, row-major) and its side, used when `sight` is None.
    pub exposure: Option<(&'a [u8], usize)>,
    /// 1 where nothing can be built (water, no-go): `Grid::water`.
    pub blocked: Option<CellGrid<'a, u8>>,
    /// Infantry speed factor, 0 where nobody can walk: `Grid::speed_inf`.
    pub walk: Option<CellGrid<'a, f32>>,
    /// The travel grid, for the sprint back from a rally pocket. None: straight-line distance.
    pub grid: Option<&'a Grid>,
}

/// One place our next FOB radio could go. Each part is 0..1, higher is better.
#[derive(Debug, Clone, PartialEq)]
pub struct FriendlyFobCandidate {
    pub x: f32,
    pub y: f32,
    /// Weighted total of the four parts (0..1).
    pub score: f32,
    /// Hard to see from around it.
    pub concealment: f32,
    /// A road close by for logistics trucks.
    pub road: f32,
    /// At a good distance from the objective.
    pub reach: f32,
    /// Few enemies expected around it.
    pub low_enemy: f32,
    /// Positioned on the safe/flank side relative to the frontline (#433).
    pub flank: f32,
    /// Whether this FOB supports a Defense or Attack objective (#433).
    pub role: ObjectiveRole,
    /// The objective it supports and how far it is (m).
    pub objective: String,
    pub objective_m: f32,
    /// Distance to the nearest road (m), when roads are loaded and one is within reach.
    pub road_m: Option<f32>,
    /// Expected enemies within 150 m, when the field is there.
    pub enemies: Option<f32>,
    pub summary: String,
}

/// What the advisor found: the best spots, and our radios' exclusion circles (x, y, radius).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Advice {
    pub spots: Vec<FriendlyFobCandidate>,
    pub exclusions: Vec<(f32, f32, f32)>,
    /// Candidate spots tried and how many the placement rules allowed.
    pub tried: usize,
    pub allowed: usize,
}

/// Distance from (x, y) to the closest main (m): the edge of a protection zone, or the main's own
/// point where the layer has no zones. 0 inside.
pub fn main_distance(layer: &Layer, x: f32, y: f32) -> f32 {
    let mut best = f32::INFINITY;
    let mut any_valid_zone = false;
    for z in layer.protection_zones.iter().filter(|z| z.is_valid()) {
        any_valid_zone = true;
        let d = if z.shapes.is_empty() {
            ((x - z.x).hypot(y - z.y) - z.r).max(0.0)
        } else {
            z.shapes.iter().map(|s| shape_distance(s, x, y)).fold(f32::INFINITY, f32::min)
        };
        best = best.min(d);
    }
    if !any_valid_zone {
        for s in layer.slots.iter().filter(|s| s.team.is_some()) {
            best = best.min((x - s.x).hypot(y - s.y));
        }
    }
    best
}

fn shape_distance(s: &Shape, x: f32, y: f32) -> f32 {
    if s.contains(x, y) {
        return 0.0;
    }
    if let Shape::Circle { x: cx, y: cy, r, .. } = *s {
        return ((x - cx).hypot(y - cy) - r).max(0.0);
    }
    s.outlines().iter().map(|ring| poly_distance(ring, x, y)).fold(f32::INFINITY, f32::min)
}

fn poly_distance(ring: &[(f32, f32)], x: f32, y: f32) -> f32 {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let ((ax, ay), (bx, by)) = (ring[i], ring[(i + 1) % n]);
            let (dx, dy) = (bx - ax, by - ay);
            let u = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
            (ax + u * dx - x).hypot(ay + u * dy - y)
        })
        .fold(f32::INFINITY, f32::min)
}

/// Our FOB radios standing at `t`.
fn our_radios(marks: &[Mark], t: f32) -> Vec<&Mark> {
    marks.iter().filter(|m| is_our(m, FriendlyKind::Fob) && m.active_at(t)).collect()
}

/// Why our radio can't go at (x, y), or None when Squad allows it there. The rules (AGENTS.md, "Game
/// rules used by the app"): radios stand `fob_spacing` apart (the map's `fobExclusion`, 400 m by
/// default) and 150 m from a main, outside main protection and the Destruction layers' no-deploy
/// zones, on dry ground a soldier can walk to.
pub fn placement_blocker(inp: &AdvisorInputs, x: f32, y: f32) -> Option<&'static str> {
    if x < 0.0 || y < 0.0 || x > inp.width || y > inp.height {
        return Some("off the map");
    }
    if inp.layer.border.len() >= 3 && !point_in_poly(x, y, &inp.layer.border) {
        return Some("outside the playable area");
    }
    if our_radios(inp.marks, inp.t).iter().any(|f| (f.x - x).hypot(f.y - y) < inp.fob_spacing) {
        return Some("too close to one of our FOBs");
    }
    if main_distance(inp.layer, x, y) < MAIN_CLEARANCE_M {
        return Some("too close to a main");
    }
    // `buildable` asks whether the enemy of the team it is given can build: that is us here
    let foe = if inp.my_team == 1 { 2 } else { 1 };
    if inp.layer.no_deploy_zones.iter().any(|z| z.shapes.iter().any(|s| s.contains(x, y))) {
        return Some("in a no-deploy zone");
    }
    if !buildable(inp.layer, foe, inp.blocked, x, y) {
        return Some("in water or a protection zone");
    }
    if inp.walk.and_then(|g| grid_at(g, x, y)).is_some_and(|v| v <= 0.0) {
        return Some("on ground nobody can walk on");
    }
    None
}

/// 1 inside the best distance band, falling off to 0 at 50 m and at twice the band's far edge.
pub fn reach_score(d: f32) -> f32 {
    let (a, b) = REACH_BEST;
    if d < a {
        ((d - 50.0) / (a - 50.0)).clamp(0.0, 1.0)
    } else if d <= b {
        1.0
    } else {
        (1.0 - (d - b) / b).clamp(0.0, 1.0)
    }
}

fn road_score(d: Option<f32>) -> f32 {
    match d {
        Some(d) => (1.0 - (d - 30.0).max(0.0) / (ROAD_FAR - 30.0)).clamp(0.0, 1.0),
        None => 0.0,
    }
}

/// Tactical-side / flank score (0..1) relative to the enemy approach vector `threat_dir` (#433).
/// Penalises placing a FOB directly on the enemy's main attack axis (in front of a defended flag or
/// behind an attacked flag toward enemy main) and favours friendly-side or flanking positions.
fn flank_score(obj: &Objective, x: f32, y: f32) -> f32 {
    let Some((ux, uy)) = obj.threat_dir else { return 0.5 };
    let Some((dx, dy)) = unit_dir((obj.x, obj.y), (x, y)) else { return 0.5 };
    // dot = +1 directly toward the enemy; 0 perpendicular flank; -1 directly toward our friendly rear
    let dot = (dx * ux + dy * uy).clamp(-1.0, 1.0);
    match obj.role {
        ObjectiveRole::Defense => {
            // Safe rear and flanks (dot <= 0.1) score 1.0; directly on the enemy's incoming axis drops toward 0.05.
            if dot <= 0.1 {
                1.0
            } else {
                (1.0 - 0.95 * ((dot - 0.1) / 0.9)).clamp(0.05, 1.0)
            }
        }
        ObjectiveRole::Attack => {
            // Friendly approach flanks (-0.85..=0.15) score highest; behind the enemy flag (dot > 0.2) drops sharply.
            if dot <= 0.15 {
                let rear_trim = if dot < -0.85 { 0.12 * ((-0.85 - dot) / 0.15) } else { 0.0 };
                (1.0 - rear_trim).clamp(0.85, 1.0)
            } else {
                (1.0 - 0.95 * ((dot - 0.15) / 0.85)).clamp(0.05, 1.0)
            }
        }
    }
}

/// Up to five places for our next FOB radio, best first. Heavy with line of sight loaded: run it off
/// the UI thread.
pub fn advise(inp: &AdvisorInputs) -> Advice {
    let mut out = Advice { exclusions: our_radios(inp.marks, inp.t).iter().map(|f| (f.x, f.y, inp.fob_spacing)).collect(), ..Default::default() };
    if inp.objectives.is_empty() {
        return out;
    }
    let wmax = inp.objectives.iter().map(|o| o.w).fold(0.0f32, f32::max).max(1e-6);
    let exp_peak = inp.exposure.map_or(0.0, |(e, _)| e.iter().copied().max().unwrap_or(0) as f32);
    let mut cands: Vec<FriendlyFobCandidate> = Vec::new();
    for o in inp.objectives {
        let mut r = RING_MIN;
        while r <= RING_MAX + 0.1 {
            // about one candidate every `RING_STEP` metres round the ring
            let n = ((std::f32::consts::TAU * r / (2.0 * RING_STEP)).ceil() as usize).max(8);
            for k in 0..n {
                let a = k as f32 / n as f32 * std::f32::consts::TAU;
                let (x, y) = (o.x + r * a.cos(), o.y + r * a.sin());
                out.tried += 1;
                if placement_blocker(inp, x, y).is_some() {
                    continue;
                }
                out.allowed += 1;
                // the objective it serves best
                let (obj, d, reach) = inp
                    .objectives
                    .iter()
                    .map(|q| {
                        let d = (q.x - x).hypot(q.y - y);
                        (q, d, q.w / wmax * reach_score(d))
                    })
                    .max_by(|a, b| a.2.total_cmp(&b.2))
                    .unwrap();
                let road_m = inp.roads.and_then(|rd| rd.nearest(x, y, ROAD_FAR)).map(|p| (p.0 - x).hypot(p.1 - y));
                let road = if inp.roads.is_some() { road_score(road_m) } else { 0.5 };
                let enemies = inp.field.map(|f| field_within(f, x, y, ENEMY_R));
                let low_enemy = enemies.map_or(0.5, |e| (-e / 2.0).exp());
                let concealment = match inp.exposure {
                    Some((e, res)) if res > 0 && exp_peak > 0.0 && inp.sight.is_none() => {
                        let i = ((x / inp.width * res as f32) as usize).min(res - 1);
                        let j = ((y / inp.height * res as f32) as usize).min(res - 1);
                        1.0 - e.get(j * res + i).copied().unwrap_or(0) as f32 / exp_peak
                    }
                    _ => 0.5,
                };
                let flank = flank_score(obj, x, y);
                cands.push(FriendlyFobCandidate {
                    x,
                    y,
                    score: 0.0,
                    concealment,
                    road,
                    reach,
                    low_enemy,
                    flank,
                    role: obj.role,
                    objective: obj.name.clone(),
                    objective_m: d,
                    road_m,
                    enemies,
                    summary: String::new(),
                });
            }
            r += RING_STEP;
        }
    }
    let total = |c: &FriendlyFobCandidate| {
        W_CONCEAL * c.concealment + W_ROAD * c.road + W_REACH * c.reach + W_ENEMY * c.low_enemy + W_FLANK * c.flank
    };
    cands.iter_mut().for_each(|c| c.score = total(c));
    cands.sort_by(|a, b| b.score.total_cmp(&a.score));
    if let Some(s) = inp.sight {
        // only the most promising get a line-of-sight check: from how much of the ground around it
        // a spot can be seen
        cands.truncate(SIGHT_CHECKS);
        for c in cands.iter_mut() {
            c.concealment = 1.0 - s.from(c.x, c.y, CONCEAL_RANGE).share();
            c.score = total(c);
        }
        cands.sort_by(|a, b| b.score.total_cmp(&a.score));
    }
    for c in cands {
        if out.spots.len() >= 5 {
            break;
        }
        if out.spots.iter().any(|s| (s.x - c.x).hypot(s.y - c.y) < SPREAD_M) {
            continue;
        }
        out.spots.push(c);
    }
    let concealed = inp.sight.is_some() || exp_peak > 0.0;
    for c in &mut out.spots {
        c.summary = summary(c, concealed);
    }
    out
}

/// What speaks for a spot, in a few words.
fn summary(c: &FriendlyFobCandidate, concealed: bool) -> String {
    let mut out = vec![format!("{} FOB, {:.0} m from {}", c.role.label(), c.objective_m, c.objective)];
    out.push(match c.road_m {
        Some(d) if d <= 40.0 => "on a road".into(),
        Some(d) => format!("{d:.0} m from a road"),
        None => "no road close by".into(),
    });
    if concealed {
        out.push(if c.concealment >= 0.7 { "well hidden" } else if c.concealment >= 0.4 { "some cover" } else { "easy to see" }.into());
    }
    if let Some(e) = c.enemies {
        out.push(if e < 0.5 { "few enemies expected".into() } else { format!("about {e:.0} enemies expected nearby") });
    }
    out.join(", ")
}

// ---------------------------------------------------------------------------------------------
// Threat rings
// ---------------------------------------------------------------------------------------------

/// TOW emplacement reach (m) (Squad Wiki, "Deployables"; as given in the build spec, not re-checked
/// here).
pub const TOW_RANGE_M: f32 = 1500.0;
/// Mortar emplacement reach (m) (Squad Wiki, "Deployables"; as given in the build spec, not
/// re-checked here). `mortar::max_range` for the mortar's 110 m/s shell gives about 1237 m.
pub const MORTAR_RANGE_M: f32 = 1250.0;
/// How far a tank or an IFV is taken to engage (m). A guess at the usual fighting distance, not a
/// game limit: both can hit farther than this.
pub const MBT_RANGE_M: f32 = 1200.0;
pub const IFV_RANGE_M: f32 = 1000.0;
/// An enemy within this distance burns a rally (AGENTS.md, "Game rules used by the app").
pub const RALLY_BURN_M: f32 = 30.0;
/// Rays round a tank or IFV when its ring is clipped to what it sees.
const SIGHT_RAYS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreatKind {
    Tow,
    Mortar,
    /// A tank or IFV's direct fire.
    DirectFire,
    /// An anti-aircraft gun (ZU-23 / SPAA).
    AntiAir,
    /// Where the enemy radio of a HAB must stand.
    HabRadio,
    /// Where an enemy rally burns.
    RallyBurn,
    /// Where no second enemy radio can go.
    FobExclusion,
}

impl ThreatKind {
    /// Weapon reach, as opposed to the radius of a rule.
    pub fn is_weapon(self) -> bool {
        matches!(self, ThreatKind::Tow | ThreatKind::Mortar | ThreatKind::DirectFire | ThreatKind::AntiAir)
    }
}

/// One ring round a marked enemy.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreatRing {
    pub mark_id: MarkId,
    pub kind: ThreatKind,
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    /// Short label for the ring's edge, e.g. "TOW 1500 m".
    pub label: String,
    /// The outline clipped to what the vehicle can see (closed, map metres). None: the full circle.
    pub outline: Option<Vec<(f32, f32)>>,
}

/// Farthest point the vehicle at (x, y) sees along each of `SIGHT_RAYS` rays, out to `range`: the
/// outer edge of what it can hit. A valley behind a ridge it sees beyond stays inside.
pub fn sight_outline(sight: &Sight, x: f32, y: f32, range: f32) -> Vec<(f32, f32)> {
    let v = sight.from(x, y, range);
    let step = v.cell.max(1.0);
    (0..SIGHT_RAYS)
        .map(|k| {
            let a = k as f32 / SIGHT_RAYS as f32 * std::f32::consts::TAU;
            let (dx, dy) = (a.cos(), a.sin());
            let mut far = 0.0;
            let mut d = step;
            while d <= range {
                if v.seen_at(x + dx * d, y + dy * d) {
                    far = d;
                }
                d += step;
            }
            (x + dx * far, y + dy * far)
        })
        .collect()
}

/// The rings round every enemy mark standing at `t` that has one: TOW and mortar emplacements, tanks
/// and IFVs, HABs, rallies and FOBs. `fob_spacing` is the map's `fobExclusion`.
pub fn threat_rings(marks: &[Mark], t: f32, fob_spacing: f32, sight: Option<&Sight>) -> Vec<ThreatRing> {
    let mut out = Vec::new();
    for m in marks.iter().filter(|m| m.active_at(t)) {
        let ring = |kind: ThreatKind, radius: f32, label: String| ThreatRing { mark_id: m.id, kind, x: m.x, y: m.y, radius, label, outline: None };
        match m.kind {
            MarkKind::Weapon => match m.deployable {
                Some(DeployableKind::Tow) => {
                    let mut r = ring(ThreatKind::Tow, TOW_RANGE_M, format!("TOW {TOW_RANGE_M:.0} m"));
                    r.outline = sight.map(|s| sight_outline(s, m.x, m.y, TOW_RANGE_M));
                    out.push(r);
                }
                Some(DeployableKind::Mortar) => out.push(ring(ThreatKind::Mortar, MORTAR_RANGE_M, format!("Mortar {MORTAR_RANGE_M:.0} m"))),
                Some(DeployableKind::AntiAir) => {
                    let range = crate::reach::ZU23.max_range;
                    out.push(ring(ThreatKind::AntiAir, range, format!("AA {range:.0} m")));
                }
                _ => {}
            },
            MarkKind::Vehicle => {
                let class = m.vclass.as_deref().unwrap_or("");
                if class == "SPAA" {
                    let range = crate::reach::SPAA.max_range;
                    out.push(ring(ThreatKind::AntiAir, range, format!("SPAA {range:.0} m")));
                    continue;
                }
                let range = match class {
                    "MBT" => MBT_RANGE_M,
                    "IFV" => IFV_RANGE_M,
                    _ => continue,
                };
                let mut r = ring(ThreatKind::DirectFire, range, format!("{class} {range:.0} m"));
                r.outline = sight.map(|s| sight_outline(s, m.x, m.y, range));
                out.push(r);
            }
            MarkKind::Hab => out.push(ring(ThreatKind::HabRadio, FOB_RADIUS, format!("Radio within {FOB_RADIUS:.0} m"))),
            MarkKind::Rally => out.push(ring(ThreatKind::RallyBurn, RALLY_BURN_M, format!("Burn {RALLY_BURN_M:.0} m"))),
            MarkKind::Fob => out.push(ring(ThreatKind::FobExclusion, fob_spacing, format!("No radio {fob_spacing:.0} m"))),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{NoDeployZone, ProtectionZone};
    use crate::viewshed::Surface;
    use std::sync::Arc;

    /// A 4 km square: our main west at (200, 2000), theirs east at (3800, 2000), flag B in the middle.
    fn layer() -> Layer {
        let mut l: Layer = serde_json::from_value(serde_json::json!({
            "rawName": "T", "name": "T", "gamemode": "RAAS", "variant": "t",
            "slots": [
                {"id": "M1", "name": "M1", "team": 1, "x": 200.0, "y": 2000.0},
                {"id": "B", "name": "B", "x": 2000.0, "y": 2000.0, "points": [{"name": "Bridge", "x": 2000.0, "y": 2000.0}]},
                {"id": "M2", "name": "M2", "team": 2, "x": 3800.0, "y": 2000.0}
            ],
            "lanes": [{"name": "L", "slots": ["M1", "B", "M2"]}]
        }))
        .unwrap();
        l.protection_zones = vec![
            ProtectionZone { team: 1, x: 200.0, y: 2000.0, r: 200.0, shapes: vec![], lock_distance: 0.0 },
            ProtectionZone { team: 2, x: 3800.0, y: 2000.0, r: 200.0, shapes: vec![], lock_distance: 0.0 },
        ];
        l
    }

    fn field(cell: f32, side: f32) -> Field {
        let w = (side / cell) as usize;
        Field { w, h: w, cell, t: 0.0, expected: vec![0.0; w * w], vehicles: vec![0.0; w * w], intel: vec![0.0; w * w], total: 0.0 }
    }

    fn ours(id: MarkId, k: FriendlyKind, x: f32, y: f32) -> Mark {
        Mark { friendly: Some(k), ..Mark::new(id, MarkKind::Friendly, x, y, 0.0) }
    }

    fn obj(x: f32, y: f32) -> Vec<Objective> {
        vec![Objective { name: "Bridge".into(), x, y, w: 1.0, role: ObjectiveRole::Attack, threat_dir: Some((1.0, 0.0)) }]
    }

    fn inputs<'a>(l: &'a Layer, marks: &'a [Mark], objs: &'a [Objective]) -> AdvisorInputs<'a> {
        AdvisorInputs {
            layer: l,
            width: 4000.0,
            height: 4000.0,
            my_team: 1,
            t: 100.0,
            marks,
            fob_spacing: 400.0,
            objectives: objs,
            field: None,
            roads: None,
            sight: None,
            exposure: None,
            blocked: None,
            walk: None,
            grid: None,
        }
    }

    #[test]
    fn a_rally_with_enemies_around_reads_burned() {
        let mut f = field(10.0, 400.0);
        let marks = [ours(1, FriendlyKind::Rally, 200.0, 200.0), ours(2, FriendlyKind::Hab, 100.0, 100.0)];
        let calm = rally_burn_risks(&marks, 10.0, &f);
        assert_eq!(calm.len(), 1);
        assert_eq!((calm[0].burn_probability, calm[0].status_label.as_str()), (0.0, "Likely safe"));
        f.expected.iter_mut().for_each(|v| *v = 2.0);
        let hot = &rally_burn_risks(&marks, 10.0, &f)[0];
        assert!(hot.burn_probability > 0.95 && hot.status_label == "Likely burned");
    }

    #[test]
    fn a_walking_contact_burns_a_rally_it_heads_for() {
        let f = field(10.0, 400.0);
        let mut foe = Mark::new(5, MarkKind::Seen, 100.0, 200.0, 0.0);
        foe.heading = Some(0.0);
        foe.speed = Some(4.0);
        let marks = [ours(1, FriendlyKind::Rally, 200.0, 200.0), foe.clone()];
        assert_eq!(rally_burn_risks(&marks, 10.0, &f)[0].contacts, 1.0);
        foe.heading = Some(std::f32::consts::PI);
        let marks = [ours(1, FriendlyKind::Rally, 200.0, 200.0), foe.clone()];
        assert_eq!(rally_burn_risks(&marks, 10.0, &f)[0].contacts, 0.0);
        // Killed enemy infantry marks (alive == 0 while still active_at(t)) contribute zero burn risk.
        let mut dead = Mark::new(6, MarkKind::Seen, 200.0, 200.0, 0.0);
        dead.count = 1;
        dead.kills.push(crate::session::Kill { t: 5.0, n: 1 });
        assert!(dead.active_at(10.0) && dead.alive(10.0) == 0);
        let marks = [ours(1, FriendlyKind::Rally, 200.0, 200.0), dead];
        let r = &rally_burn_risks(&marks, 10.0, &f)[0];
        assert_eq!((r.contacts, r.burn_probability), (0.0, 0.0));
    }

    #[test]
    fn rally_pockets_keep_clear_of_enemies_and_apart() {
        let l = layer();
        let o = obj(2000.0, 2000.0);
        let mut f = field(100.0, 4000.0);
        // enemies pile up east of the flag
        for j in 0..40 {
            for i in 21..30 {
                f.expected[j * 40 + i] = 2.0;
            }
        }
        let mut inp = inputs(&l, &[], &o);
        inp.field = Some(&f);
        let p = rally_pockets(&inp);
        assert_eq!(p.len(), 3);
        assert!(p.iter().all(|c| (119.9..=300.1).contains(&(c.x - 2000.0).hypot(c.y - 2000.0))));
        assert!(p.iter().all(|c| c.x < 2100.0), "{p:?}");
        for (i, a) in p.iter().enumerate() {
            assert!(p[i + 1..].iter().all(|b| (a.x - b.x).hypot(a.y - b.y) >= POCKET_SPREAD_M));
        }
        assert!(p.windows(2).all(|w| w[0].score >= w[1].score));
        assert!(rally_pockets(&inputs(&l, &[], &[])).is_empty());
    }

    #[test]
    fn the_overrun_rule_slides_from_2_at_20m_to_8_at_80m() {
        assert_eq!(overrun_threshold(20.0), 2.0);
        assert_eq!(overrun_threshold(50.0), 5.0);
        assert_eq!(overrun_threshold(80.0), 8.0);
        assert_eq!(overrun_threshold(10.0), 2.0);
        assert_eq!(overrun_threshold(200.0), 8.0);
    }

    #[test]
    fn poisson_tail_matches_a_hand_calculation() {
        // P(N >= 2 | 2) = 1 - 3 e^-2
        assert!((poisson_at_least(2.0, 2) - (1.0 - 3.0 * (-2.0f32).exp())).abs() < 1e-5);
        assert_eq!(poisson_at_least(0.0, 1), 0.0);
        assert_eq!(poisson_at_least(5.0, 0), 1.0);
    }

    #[test]
    fn field_within_counts_cells_by_their_share_of_the_circle() {
        let mut f = field(10.0, 400.0);
        f.expected.iter_mut().for_each(|v| *v = 1.0); // 1 per 100 m²
        let got = field_within(&f, 200.0, 200.0, 50.0);
        let want = std::f32::consts::PI * 50.0 * 50.0 / 100.0;
        assert!((got / want - 1.0).abs() < 0.02, "{got} {want}");
        // a 20 m circle over 10 m cells
        let got = field_within(&f, 203.0, 207.0, 20.0);
        let want = std::f32::consts::PI * 400.0 / 100.0;
        assert!((got / want - 1.0).abs() < 0.03, "{got} {want}");
    }

    #[test]
    fn hab_overrun_chance_grows_with_enemy_density() {
        let marks = [ours(1, FriendlyKind::Hab, 200.0, 200.0)];
        let mut last = -1.0;
        for density in [0.0, 0.002, 0.005, 0.01, 0.03] {
            let mut f = field(10.0, 400.0);
            f.expected.iter_mut().for_each(|v| *v = density * 100.0); // enemies per m² times cell area
            let r = &hab_proxy_risks(&marks, 10.0, &f)[0];
            assert!(r.friendly && r.hab_id == 1);
            assert!(r.proxy_probability >= last, "{density}: {} < {last}", r.proxy_probability);
            assert!(r.expected_enemies_20m <= r.expected_enemies_50m && r.expected_enemies_50m <= r.expected_enemies_80m);
            last = r.proxy_probability;
        }
        assert!(last > 0.95);
        let mut f = field(10.0, 400.0);
        let calm = &hab_proxy_risks(&marks, 10.0, &f)[0];
        assert_eq!((calm.proxy_probability, calm.status_label.as_str()), (0.0, "Likely safe"));
        f.expected.iter_mut().for_each(|v| *v = 3.0);
        assert!(hab_proxy_risks(&marks, 10.0, &f)[0].status_label.starts_with("Likely overrun"));
    }

    #[test]
    fn four_enemies_40m_out_give_the_hand_worked_chance() {
        // one 10 m cell 35..45 m east holding 4 enemies: all inside 50 m, none inside 30 m, about
        // half inside 40 m. Steps: 40 m needs 4 of ~2 (0.14), 50 m needs 5 of 4, 60 m needs 6 of 4
        // (0.21). The worst is 50 m: P(N >= 5 | 4) = 1 - e^-4 (1 + 4 + 8 + 32/3 + 32/3) = 0.3712.
        let mut f = field(10.0, 400.0);
        f.expected[20 * 40 + 24] = 4.0; // cell (24, 20) spans x 240..250, y 200..210
        let marks = [ours(1, FriendlyKind::Hab, 205.0, 205.0)];
        let r = &hab_proxy_risks(&marks, 10.0, &f)[0];
        assert_eq!(r.expected_enemies_20m, 0.0);
        assert!((r.expected_enemies_50m - 4.0).abs() < 1e-4);
        let want = 1.0 - (1.0 + 4.0 + 8.0 + 32.0 / 3.0 + 32.0 / 3.0) * (-4.0f32).exp();
        assert!((want - 0.3712).abs() < 1e-3);
        assert!((r.proxy_probability - want).abs() < 1e-3, "{} {want}", r.proxy_probability);
        assert_eq!(r.status_label, "At risk");
    }

    #[test]
    fn enemy_habs_count_our_units_and_gone_habs_are_skipped() {
        let f = field(10.0, 400.0);
        let mut squad = ours(2, FriendlyKind::Squad, 215.0, 200.0);
        squad.count = 6;
        let mut gone = Mark::new(3, MarkKind::Hab, 100.0, 100.0, 0.0);
        gone.end = Some(5.0);
        let marks = [Mark::new(1, MarkKind::Hab, 200.0, 200.0, 0.0), squad, gone];
        let r = hab_proxy_risks(&marks, 10.0, &f);
        assert_eq!(r.len(), 1);
        assert!(!r[0].friendly);
        assert_eq!(r[0].expected_enemies_20m, 6.0);
        // 6 within 20 m, 2 needed
        assert!(r[0].proxy_probability > 0.95);
    }

    #[test]
    fn our_radios_keep_the_maps_fob_spacing() {
        let l = layer();
        let marks = [ours(1, FriendlyKind::Fob, 2000.0, 1000.0)];
        let o = obj(2000.0, 1300.0);
        let mut inp = inputs(&l, &marks, &o);
        assert_eq!(placement_blocker(&inp, 2000.0, 1390.0), Some("too close to one of our FOBs"));
        assert_eq!(placement_blocker(&inp, 2000.0, 1410.0), None);
        // a layer with a 600 m fobExclusion
        inp.fob_spacing = 600.0;
        assert!(placement_blocker(&inp, 2000.0, 1590.0).is_some());
        assert_eq!(placement_blocker(&inp, 2000.0, 1610.0), None);
        // a radio taken down no longer counts
        let mut down = marks[0].clone();
        down.end = Some(50.0);
        let gone = [down];
        let inp = inputs(&l, &gone, &o);
        assert_eq!(placement_blocker(&inp, 2000.0, 1100.0), None);
        // every advised spot keeps the spacing
        let a = advise(&inputs(&l, &marks, &o));
        assert_eq!(a.spots.len(), 5);
        assert!(a.spots.iter().all(|s| (s.x - 2000.0).hypot(s.y - 1000.0) >= 400.0), "{:?}", a.spots);
        assert_eq!(a.exclusions, vec![(2000.0, 1000.0, 400.0)]);
    }

    #[test]
    fn radios_stay_150m_from_a_main() {
        let l = layer();
        let o = obj(500.0, 2000.0);
        let inp = inputs(&l, &[], &o);
        // our main's zone reaches x = 400: 150 m more is x = 550
        assert_eq!(main_distance(&l, 450.0, 2000.0), 50.0);
        assert_eq!(placement_blocker(&inp, 540.0, 2000.0), Some("too close to a main"));
        assert_eq!(placement_blocker(&inp, 560.0, 2000.0), None);
        // the enemy main counts as well
        assert_eq!(placement_blocker(&inp, 3460.0, 2000.0), Some("too close to a main"));
        let a = advise(&inp);
        assert!(!a.spots.is_empty());
        assert!(a.spots.iter().all(|s| main_distance(&l, s.x, s.y) >= MAIN_CLEARANCE_M));
        // a layer without zones measures from the main's own point
        let mut bare = layer();
        bare.protection_zones.clear();
        assert_eq!(main_distance(&bare, 300.0, 2000.0), 100.0);
        // an oversized Goose Bay zone falls back to main slots when no valid zones remain
        let mut faulty = layer();
        for z in &mut faulty.protection_zones {
            z.r = 4_672_435.5;
        }
        assert_eq!(main_distance(&faulty, 300.0, 2000.0), 100.0);
    }

    #[test]
    fn destruction_no_deploy_zones_are_left_out() {
        let mut l = layer();
        l.no_deploy_zones = vec![NoDeployZone { name: "Phase 1".into(), shapes: vec![Shape::Circle { x: 2000.0, y: 2000.0, r: 380.0, z: None }] }];
        let o = obj(2000.0, 2000.0);
        let inp = inputs(&l, &[], &o);
        assert_eq!(placement_blocker(&inp, 2000.0, 2300.0), Some("in a no-deploy zone"));
        assert_eq!(placement_blocker(&inp, 2000.0, 2400.0), None);
        let a = advise(&inp);
        assert_eq!(a.spots.len(), 5);
        // the best band (200..350 m) is all inside the zone, so every spot is beyond it
        assert!(a.spots.iter().all(|s| (s.x - 2000.0).hypot(s.y - 2000.0) > 380.0), "{:?}", a.spots);
    }

    #[test]
    fn water_and_ground_nobody_walks_on_are_left_out() {
        let l = layer();
        let o = obj(2000.0, 2000.0);
        let mut water = vec![0u8; 40 * 40];
        let mut walk = vec![1.0f32; 40 * 40];
        water[20 * 40 + 22] = 1; // x 2200..2300, y 2000..2100
        walk[20 * 40 + 17] = 0.0; // x 1700..1800
        let mut inp = inputs(&l, &[], &o);
        inp.blocked = Some((&water, 40, 40, 100.0));
        inp.walk = Some((&walk, 40, 40, 100.0));
        assert!(placement_blocker(&inp, 2250.0, 2050.0).is_some());
        assert_eq!(placement_blocker(&inp, 1750.0, 2050.0), Some("on ground nobody can walk on"));
        assert_eq!(placement_blocker(&inp, 2250.0, 1950.0), None);
    }

    #[test]
    fn the_advisor_prefers_the_sweet_spot_roads_and_quiet_ground() {
        let l = layer();
        let o = obj(2000.0, 2000.0);
        // a road running north-south 280 m west of the flag
        let roads = Roads { lines: vec![vec![(1720.0, 1000.0), (1720.0, 3000.0)]], ..Default::default() };
        // enemies crowd the east side
        let mut f = field(20.0, 4000.0);
        for j in 0..f.h {
            for i in (2000 / 20)..f.w {
                f.expected[j * f.w + i] = 0.5;
            }
        }
        let mut inp = inputs(&l, &[], &o);
        inp.roads = Some(&roads);
        inp.field = Some(&f);
        let a = advise(&inp);
        assert_eq!(a.spots.len(), 5);
        let best = &a.spots[0];
        assert!(best.x < 2000.0, "{best:?}");
        assert!((REACH_BEST.0..=REACH_BEST.1).contains(&best.objective_m), "{best:?}");
        assert!(best.road_m.is_some_and(|d| d < 40.0), "{best:?}");
        assert_eq!(best.reach, 1.0);
        assert!(best.enemies.is_some_and(|e| e < 0.1));
        assert!(best.summary.contains("from Bridge") && best.summary.contains("road"), "{}", best.summary);
        // ranked and spread out
        assert!(a.spots.windows(2).all(|w| w[0].score >= w[1].score));
        for (i, s) in a.spots.iter().enumerate() {
            assert!(a.spots[..i].iter().all(|q| (q.x - s.x).hypot(q.y - s.y) >= SPREAD_M));
        }
    }

    #[test]
    fn the_reach_band_peaks_between_200_and_350m() {
        assert_eq!(reach_score(50.0), 0.0);
        assert_eq!(reach_score(125.0), 0.5);
        assert_eq!(reach_score(200.0), 1.0);
        assert_eq!(reach_score(350.0), 1.0);
        assert_eq!(reach_score(525.0), 0.5);
        assert_eq!(reach_score(700.0), 0.0);
    }

    #[test]
    fn no_objective_means_no_advice() {
        let l = layer();
        let a = advise(&inputs(&l, &[], &[]));
        assert!(a.spots.is_empty() && a.tried == 0);
    }

    #[test]
    fn objectives_come_from_the_flags_with_their_names() {
        let l = layer();
        let o = objectives(&l, &BTreeMap::new(), 1);
        assert!(!o.is_empty());
        assert!(o.iter().all(|o| o.name == "Bridge" && o.w > 0.0));
    }

    #[test]
    fn flipping_flag_state_shifts_fob_roles_and_favours_safe_side() {
        let mut l: Layer = serde_json::from_value(serde_json::json!({
            "rawName": "T3", "name": "T3", "gamemode": "AAS", "variant": "t",
            "slots": [
                {"id": "M1", "name": "M1", "team": 1, "x": 200.0, "y": 2000.0},
                {"id": "A", "name": "A", "x": 1200.0, "y": 2000.0, "points": [{"name": "Alpha", "x": 1200.0, "y": 2000.0}]},
                {"id": "B", "name": "B", "x": 2000.0, "y": 2000.0, "points": [{"name": "Bravo", "x": 2000.0, "y": 2000.0}]},
                {"id": "C", "name": "C", "x": 2800.0, "y": 2000.0, "points": [{"name": "Charlie", "x": 2800.0, "y": 2000.0}]},
                {"id": "M2", "name": "M2", "team": 2, "x": 3800.0, "y": 2000.0}
            ],
            "lanes": [{"name": "L", "slots": ["M1", "A", "B", "C", "M2"]}]
        }))
        .unwrap();
        l.protection_zones = vec![
            ProtectionZone { team: 1, x: 200.0, y: 2000.0, r: 200.0, shapes: vec![], lock_distance: 0.0 },
            ProtectionZone { team: 2, x: 3800.0, y: 2000.0, r: 200.0, shapes: vec![], lock_distance: 0.0 },
        ];
        // Frontline between Alpha (Ours) and Bravo (Theirs): Alpha is Defense, Bravo is Attack.
        let mut flags = BTreeMap::new();
        flags.insert(crate::session::point_key("A", "Alpha"), FlagState::Ours);
        flags.insert(crate::session::point_key("B", "Bravo"), FlagState::Theirs);
        let o1 = objectives(&l, &flags, 1);
        assert!(o1.iter().any(|o| o.name == "Alpha" && o.role == ObjectiveRole::Defense), "{o1:?}");
        assert!(o1.iter().any(|o| o.name == "Bravo" && o.role == ObjectiveRole::Attack), "{o1:?}");
        assert!(!o1.iter().any(|o| o.name == "Charlie"), "{o1:?}");

        // Now we capture Bravo: frontline shifts forward -> Bravo becomes Defense, Charlie becomes Attack.
        flags.insert(crate::session::point_key("B", "Bravo"), FlagState::Ours);
        flags.insert(crate::session::point_key("C", "Charlie"), FlagState::Theirs);
        let o2 = objectives(&l, &flags, 1);
        assert!(o2.iter().any(|o| o.name == "Bravo" && o.role == ObjectiveRole::Defense), "{o2:?}");
        assert!(o2.iter().any(|o| o.name == "Charlie" && o.role == ObjectiveRole::Attack), "{o2:?}");
        assert!(!o2.iter().any(|o| o.name == "Alpha"), "{o2:?}");

        // For a single Defense flag at Bravo with enemy east (+x), top spot sits on the friendly/flank side (x <= 2050),
        // not directly in front of Bravo toward the enemy (x > 2200).
        let def_only: Vec<Objective> = o2.into_iter().filter(|o| o.role == ObjectiveRole::Defense).collect();
        let a = advise(&inputs(&l, &[], &def_only));
        assert!(!a.spots.is_empty());
        assert_eq!(a.spots[0].role, ObjectiveRole::Defense);
        assert!(a.spots[0].summary.starts_with("Defense FOB"), "{}", a.spots[0].summary);
        assert!(a.spots[0].x <= 2100.0, "defense FOB should avoid the enemy's incoming axis: {:?}", a.spots[0]);
    }

    fn flat_sight(wall: bool) -> Sight {
        let mut s = Surface::from_fn(3000.0, 3000.0, 4.0, 0.0, |_, _| 0.0);
        if wall {
            // a 20 m wall 200 m east of the tank, running north-south
            for k in 0..400 {
                s.raise(1700.0, 1100.0 + k as f32 * 2.0, 20.0);
                s.raise(1702.0, 1100.0 + k as f32 * 2.0, 20.0);
            }
        }
        Sight::new(Arc::new(s), true)
    }

    #[test]
    fn threat_rings_have_the_game_radii() {
        let mut tow = Mark::new(1, MarkKind::Weapon, 100.0, 100.0, 0.0);
        tow.deployable = Some(DeployableKind::Tow);
        let mut mortar = Mark::new(2, MarkKind::Weapon, 100.0, 100.0, 0.0);
        mortar.deployable = Some(DeployableKind::Mortar);
        let mut ammo = Mark::new(3, MarkKind::Weapon, 100.0, 100.0, 0.0);
        ammo.deployable = Some(DeployableKind::AmmoCrate);
        let mut truck = Mark::new(4, MarkKind::Vehicle, 100.0, 100.0, 0.0);
        truck.vclass = Some("LOGI".into());
        let mut gone = Mark::new(9, MarkKind::Rally, 100.0, 100.0, 0.0);
        gone.end = Some(1.0);
        let marks = [
            tow,
            mortar,
            ammo,
            truck,
            Mark::new(5, MarkKind::Hab, 100.0, 100.0, 0.0),
            Mark::new(6, MarkKind::Rally, 100.0, 100.0, 0.0),
            Mark::new(7, MarkKind::Fob, 100.0, 100.0, 0.0),
            ours(8, FriendlyKind::Fob, 100.0, 100.0),
            gone,
        ];
        let r = threat_rings(&marks, 10.0, 500.0, None);
        let got: Vec<(MarkId, ThreatKind, f32)> = r.iter().map(|r| (r.mark_id, r.kind, r.radius)).collect();
        assert_eq!(got, vec![
            (1, ThreatKind::Tow, 1500.0),
            (2, ThreatKind::Mortar, 1250.0),
            (5, ThreatKind::HabRadio, 150.0),
            (6, ThreatKind::RallyBurn, 30.0),
            (7, ThreatKind::FobExclusion, 500.0),
        ]);
        assert!(r.iter().all(|r| r.outline.is_none()));
        assert_eq!(r[0].label, "TOW 1500 m");
        assert!(r[0].kind.is_weapon() && !r[2].kind.is_weapon());
    }

    #[test]
    fn tank_rings_are_clipped_to_what_the_tank_sees() {
        let mut tank = Mark::new(1, MarkKind::Vehicle, 1500.0, 1500.0, 0.0);
        tank.vclass = Some("MBT".into());
        let mut ifv = Mark::new(2, MarkKind::Vehicle, 1500.0, 1500.0, 0.0);
        ifv.vclass = Some("IFV".into());
        let marks = [tank, ifv];
        // without sight: the plain circle
        let r = threat_rings(&marks, 10.0, 400.0, None);
        assert_eq!(r.iter().map(|r| r.radius).collect::<Vec<_>>(), [MBT_RANGE_M, IFV_RANGE_M]);
        assert!(r[0].outline.is_none());
        // open ground: the outline reaches the full range all round
        let open = flat_sight(false);
        let r = threat_rings(&marks[..1], 10.0, 400.0, Some(&open));
        let o = r[0].outline.as_ref().unwrap();
        assert_eq!(o.len(), SIGHT_RAYS);
        for &(x, y) in o {
            let d = (x - 1500.0).hypot(y - 1500.0);
            assert!(d <= MBT_RANGE_M + 1e-3 && d > MBT_RANGE_M - 10.0, "{d}");
        }
        // a wall 200 m east stops it there, west is still open
        let walled = flat_sight(true);
        let o = sight_outline(&walled, 1500.0, 1500.0, MBT_RANGE_M);
        let east = o[0];
        let west = o[SIGHT_RAYS / 2];
        assert!((east.0 - 1500.0) < 205.0 && (east.0 - 1500.0) > 150.0, "{east:?}");
        assert!((1500.0 - west.0) > MBT_RANGE_M - 10.0, "{west:?}");
    }

    #[test]
    fn tow_is_sight_clipped_and_aa_gets_air_ring() {
        let mut tow = Mark::new(1, MarkKind::Weapon, 1500.0, 1500.0, 0.0);
        tow.deployable = Some(DeployableKind::Tow);
        let mut aa = Mark::new(2, MarkKind::Weapon, 500.0, 500.0, 0.0);
        aa.deployable = Some(DeployableKind::AntiAir);
        let mut spaa = Mark::new(3, MarkKind::Vehicle, 700.0, 700.0, 0.0);
        spaa.vclass = Some("SPAA".into());
        let walled = flat_sight(true);
        let r = threat_rings(&[tow, aa, spaa], 10.0, 400.0, Some(&walled));
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].kind, ThreatKind::Tow);
        let tow_east = r[0].outline.as_ref().unwrap()[0];
        assert!((tow_east.0 - 1500.0) < 205.0, "TOW should be clipped by east wall: {tow_east:?}");
        assert_eq!((r[1].kind, r[1].radius, r[1].outline.is_none()), (ThreatKind::AntiAir, 2500.0, true));
        assert_eq!((r[2].kind, r[2].radius, r[2].outline.is_none()), (ThreatKind::AntiAir, 2500.0, true));
        assert!(r[1].kind.is_weapon());
    }
}
