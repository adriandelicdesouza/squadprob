//! Where the enemy's mortar and rocket emplacements most likely are right now (#147).
//!
//! SquadCalc logs every weapon spot its users place, for the whole map: every layer, both teams.
//! On its own that covers half the map. Here each logged spot is scored against this match:
//!   * it must be a place an emplacement can be built: not in a main's protection zone (or within
//!     the lock distance of ours), not in a no-deploy zone, not in water;
//!   * it should sit on the enemy's side of the front, read from the flags each team holds;
//!   * it should reach what the enemy shells: the flag they attack or defend, and our marked units,
//!     within the weapon's real range;
//!   * emplacements are built at a FOB (150 m radius), so known enemy FOBs pull it in hard, and a
//!     HAB whose radio is still hidden pulls it in by how likely that radio is in range (#157);
//!   * crews prefer cover, so very exposed spots lose some weight;
//!   * an emplacement seen this match counts most of all.
//!
//! The survivors are splatted with a tight blur and the strongest clusters are reported as spots.

use crate::data::{Layer, Shape};
use crate::fobhunt::Search;
use crate::flags::{situation, slot_view, snap};
use crate::mortar;
use crate::session::FlagState;
use std::collections::BTreeMap;

/// Emplacements must be built within this radius of a FOB radio.
pub const FOB_RADIUS: f32 = 150.0;
/// Maximum search/coupling radius (m) between a FOB radio and an enemy mortar/emplacement spot.
pub const FOB_EMPLACEMENT_RADIUS: f32 = 400.0;
/// Weapon ranges are capped here: past it nobody sets up to shell a flag.
const RANGE_CAP: f32 = 1600.0;

/// Coupling strength (0..1) between a FOB and an emplacement at distance `d` (m).
/// Full strength inside `FOB_RADIUS` (150 m), tapering out to `FOB_EMPLACEMENT_RADIUS` (400 m),
/// and 0 beyond 400 m.
pub fn fob_coupling(d: f32) -> f32 {
    if d <= FOB_RADIUS {
        1.0
    } else if d <= FOB_EMPLACEMENT_RADIUS {
        let t = (d - FOB_RADIUS) / (FOB_EMPLACEMENT_RADIUS - FOB_RADIUS);
        1.0 - 0.85 * t
    } else {
        0.0
    }
}

/// The emplacement weapons SquadCalc logs, by SquadCalc's API name and ours (mortar::WEAPONS).
pub const GUNS: [(&str, &str); 3] = [("Mortar", "Mortar"), ("HellCannon", "Hell Cannon"), ("UB-32", "UB-32")];

/// (min, max) range in metres of one of `GUNS`.
pub fn gun_range(gun: usize) -> (f32, f32) {
    let w = mortar::weapon(GUNS.get(gun).map_or("Mortar", |g| g.1));
    (w.min_distance, mortar::max_range(&w, w.velocity).min(RANGE_CAP))
}

/// One logged weapon spot, in layer metres. `gun` indexes `GUNS`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Logged {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub gun: usize,
}

/// The match as it stands at the time being looked at.
pub struct Inputs<'a> {
    pub width: f32,
    pub height: f32,
    pub layer: &'a Layer,
    pub flags: &'a BTreeMap<String, FlagState>,
    pub my_team: u8,
    /// Enemy FOB radios marked and alive now.
    pub enemy_fobs: Vec<(f32, f32)>,
    /// Search areas for radios we know exist from their HABs but haven't found (#157).
    pub hidden: &'a [Search],
    /// Likely FOB spots from the FOB model / past matches (x, y, weight), in layer metres.
    pub fob_spots: &'a [(f32, f32, f32)],
    /// Past enemy HAB/FOB/rally spots from match history (x, y, weight), in layer metres.
    pub past_spawns: &'a [(f32, f32, f32)],
    /// Emplacements seen this match (Weapon marks) still standing.
    pub seen: Vec<(f32, f32)>,
    /// Our marked units and FOBs: things the enemy shells.
    pub ours: Vec<(f32, f32)>,
    /// Exposure grid (0..255, row-major, square) and its side.
    pub exposure: Option<(&'a [u8], usize)>,
    /// 1 where nothing can be built (water, no-go), on a w x h grid of `cell` metres.
    pub blocked: Option<(&'a [u8], usize, usize, f32)>,
}

/// One likely spot: the centre of a cluster and its share of the whole picture (0..1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    pub share: f32,
    /// Weighted spread of the cluster (metres), 25..=FOB_RADIUS: how big a ring should be.
    pub radius: f32,
}

pub struct Sharpened {
    /// res x res, row-major, y down, peak 1.0. All zero when nothing survived.
    pub grid: Vec<f32>,
    pub res: usize,
    pub spots: Vec<Spot>,
    /// Logged spots that fit this match well (score above 0.2) and how many there were.
    pub kept: usize,
    pub total: usize,
}

fn in_shapes(shapes: &[Shape], x: f32, y: f32) -> bool {
    shapes.iter().any(|s| s.contains(x, y))
}

/// Whether the enemy of `my_team` can build (a radio, an emplacement) at (x, y). `blocked` is 1
/// where nothing can be built (water, no-go), on a w x h grid of `cell` metres.
pub fn buildable(layer: &Layer, my_team: u8, blocked: Option<(&[u8], usize, usize, f32)>, x: f32, y: f32) -> bool {
    for z in layer.protection_zones.iter().filter(|z| z.is_valid()) {
        let ours = z.team == my_team;
        let pad = if ours { z.lock_distance.max(0.0) } else { 0.0 };
        let inside = if z.shapes.is_empty() {
            (x - z.x).hypot(y - z.y) <= z.r + pad
        } else {
            in_shapes(&z.shapes, x, y) || (pad > 0.0 && (x - z.x).hypot(y - z.y) <= z.r + pad)
        };
        if inside {
            return false;
        }
    }
    if layer.no_deploy_zones.iter().any(|z| in_shapes(&z.shapes, x, y)) {
        return false;
    }
    if let Some((b, w, h, cell)) = blocked {
        if w > 0 && h > 0 && cell > 0.0 {
            let i = ((x / cell) as isize).clamp(0, w as isize - 1) as usize;
            let j = ((y / cell) as isize).clamp(0, h as isize - 1) as usize;
            if b.get(j * w + i).copied().unwrap_or(0) != 0 {
                return false;
            }
        }
    }
    true
}

/// 1 inside [min, max], fading over 120 m past max, 0 inside the minimum range.
fn band(d: f32, min: f32, max: f32) -> f32 {
    if d < min {
        0.0
    } else if d <= max {
        1.0
    } else {
        let k = (d - max) / 120.0;
        (-k * k).exp()
    }
}

fn nearest(pts: &[(f32, f32)], x: f32, y: f32) -> f32 {
    pts.iter().map(|p| (p.0 - x).hypot(p.1 - y)).fold(f32::INFINITY, f32::min)
}

/// Positions each side holds: its main and the flags marked or implied as theirs.
fn held(inp: &Inputs) -> (Vec<(f32, f32)>, Vec<(f32, f32)>) {
    let enemy = if inp.my_team == 1 { 2 } else { 1 };
    let sn = snap(inp.layer, inp.flags, inp.my_team);
    let (mut theirs, mut ours) = (Vec::new(), Vec::new());
    for (i, s) in inp.layer.slots.iter().enumerate() {
        let v = slot_view(s, inp.flags);
        let st = if v.state == FlagState::Neutral { sn.implied.get(&i).copied().unwrap_or(v.state) } else { v.state };
        if s.team == Some(enemy) || st == FlagState::Theirs {
            theirs.push((v.x, v.y));
        } else if s.team == Some(inp.my_team) || st == FlagState::Ours {
            ours.push((v.x, v.y));
        }
    }
    (theirs, ours)
}

/// How well a logged spot fits the match (0..~3). 0 where it can't be.
fn score(inp: &Inputs, ctx: &Ctx, l: &Logged) -> f32 {
    if !buildable(inp.layer, inp.my_team, inp.blocked, l.x, l.y) {
        return 0.0;
    }
    // enemy side of the front: nearer an enemy-held position than one of ours
    let side = if ctx.theirs.is_empty() || ctx.ours_held.is_empty() {
        1.0
    } else {
        let dd = nearest(&ctx.ours_held, l.x, l.y) - nearest(&ctx.theirs, l.x, l.y);
        1.0 / (1.0 + (-dd / 150.0).exp())
    };
    // reach: what share of what they shell this spot can hit
    let (min, max) = gun_range(l.gun);
    let reach = if ctx.targets.is_empty() {
        1.0
    } else {
        let tw: f32 = ctx.targets.iter().map(|t| t.2).sum::<f32>().max(1e-6);
        let r: f32 = ctx.targets.iter().map(|t| t.2 * band((t.0 - l.x).hypot(t.1 - l.y), min, max)).sum::<f32>() / tw;
        0.04 + 0.96 * r
    };
    // a FOB to build at (400 m FOB-emplacement coupling constraint)
    let has_fob_evidence = !inp.enemy_fobs.is_empty() || !inp.hidden.is_empty() || !inp.fob_spots.is_empty();
    let fob = if !has_fob_evidence {
        1.0
    } else {
        let known = if inp.enemy_fobs.is_empty() {
            0.0
        } else {
            3.0 * fob_coupling(nearest(&inp.enemy_fobs, l.x, l.y))
        };
        // a hidden radio counts by the chance that this spot is within 400 m (and 150 m build range)
        let hidden = inp
            .hidden
            .iter()
            .map(|s| 0.4 * s.within(l.x, l.y, FOB_EMPLACEMENT_RADIUS) + 2.6 * s.within(l.x, l.y, FOB_RADIUS))
            .fold(0.0, f32::max);
        let modeled = if inp.fob_spots.is_empty() {
            0.0
        } else {
            let fmax = inp.fob_spots.iter().map(|s| s.2).fold(0.0f32, f32::max).max(1e-9);
            let m = inp
                .fob_spots
                .iter()
                .map(|&(fx, fy, fw)| (fw / fmax) * fob_coupling((fx - l.x).hypot(fy - l.y)))
                .fold(0.0f32, f32::max);
            3.0 * m
        };
        let best = known.max(hidden).max(modeled);
        if best <= 0.0 {
            return 0.0;
        }
        best
    };
    let spawn_boost = if inp.past_spawns.is_empty() {
        1.0
    } else {
        let pmax = inp.past_spawns.iter().map(|s| s.2).fold(0.0f32, f32::max).max(1e-9);
        let b = inp
            .past_spawns
            .iter()
            .map(|&(px, py, pw)| (pw / pmax) * fob_coupling((px - l.x).hypot(py - l.y)))
            .fold(0.0f32, f32::max);
        1.0 + 0.8 * b
    };
    // cover
    let cover = match inp.exposure {
        Some((e, res)) if res > 0 && ctx.exp_peak > 0.0 => {
            let i = ((l.x / inp.width * res as f32) as isize).clamp(0, res as isize - 1) as usize;
            let j = ((l.y / inp.height * res as f32) as isize).clamp(0, res as isize - 1) as usize;
            let v = e.get(j * res + i).copied().unwrap_or(0) as f32 / ctx.exp_peak;
            1.15 - 0.7 * v.clamp(0.0, 1.0)
        }
        _ => 1.0,
    };
    side * reach * fob * spawn_boost * cover
}

struct Ctx {
    theirs: Vec<(f32, f32)>,
    ours_held: Vec<(f32, f32)>,
    /// (x, y, weight) of what the enemy shells.
    targets: Vec<(f32, f32, f32)>,
    exp_peak: f32,
}

/// The logged spots that can be used in this match, with their weight, and how many fit it well.
pub fn fitted(logged: &[Logged], inp: &Inputs) -> (Vec<(f32, f32, f32)>, usize) {
    let (theirs, ours_held) = held(inp);
    let sit = situation(inp.layer, inp.flags, inp.my_team, 1.0, 0.4);
    let mut targets: Vec<(f32, f32, f32)> = sit.targets.iter().map(|t| (t.x, t.y, t.w)).collect();
    // our units share half the weight of the objectives between them
    if !inp.ours.is_empty() {
        let obj: f32 = targets.iter().map(|t| t.2).sum::<f32>().max(1.0);
        let each = 0.5 * obj / inp.ours.len() as f32;
        targets.extend(inp.ours.iter().map(|p| (p.0, p.1, each)));
    }
    let exp_peak = inp.exposure.map_or(0.0, |(e, _)| e.iter().copied().max().unwrap_or(0) as f32);
    let ctx = Ctx { theirs, ours_held, targets, exp_peak };

    let mut pts: Vec<(f32, f32, f32)> = Vec::with_capacity(logged.len() + inp.seen.len());
    let mut kept = 0;
    for l in logged {
        if !(l.w > 0.0) {
            continue;
        }
        let s = score(inp, &ctx, l);
        if s > 0.2 {
            kept += 1;
        }
        if s > 0.0 {
            pts.push((l.x, l.y, l.w * s));
        }
    }
    (pts, kept)
}

/// Score the logged spots against the match and build the sharpened picture.
pub fn sharpen(logged: &[Logged], inp: &Inputs, res: usize) -> Sharpened {
    let res = res.clamp(16, 512);
    let (mut pts, kept) = fitted(logged, inp);
    let wmax = pts.iter().map(|p| p.2).fold(0.0, f32::max);
    // an emplacement seen this match outweighs anything logged
    for &(x, y) in &inp.seen {
        pts.push((x, y, (wmax * 4.0).max(1.0)));
    }

    let mut grid = vec![0.0f32; res * res];
    let (cw, ch) = (inp.width / res as f32, inp.height / res as f32);
    // ~7 m blur: tight enough to read a single emplacement, still merging near-duplicates
    let sigma_m = 7.0f32;
    let (sx, sy) = ((sigma_m / cw).max(0.6), (sigma_m / ch).max(0.6));
    let (rx, ry) = ((sx * 3.0).ceil() as isize, (sy * 3.0).ceil() as isize);
    for &(x, y, w) in &pts {
        let (fi, fj) = (x / cw - 0.5, y / ch - 0.5);
        let (ci, cj) = (fi.round() as isize, fj.round() as isize);
        for j in (cj - ry).max(0)..=(cj + ry).min(res as isize - 1) {
            let dy = (j as f32 - fj) / sy;
            for i in (ci - rx).max(0)..=(ci + rx).min(res as isize - 1) {
                let dx = (i as f32 - fi) / sx;
                grid[j as usize * res + i as usize] += w * (-0.5 * (dx * dx + dy * dy)).exp();
            }
        }
    }
    let spots = find_spots(&pts);
    let peak = grid.iter().copied().fold(0.0, f32::max);
    if peak > 0.0 {
        // cap the normalisation at 1.5x the typical spot peak, so one runaway cluster does not
        // flatten the other popular spots; the rest clips to 1
        let tops: Vec<f32> = spots
            .iter()
            .map(|s| {
                let i = ((s.x / cw) as isize).clamp(0, res as isize - 1) as usize;
                let j = ((s.y / ch) as isize).clamp(0, res as isize - 1) as usize;
                grid[j * res + i]
            })
            .collect();
        let cap = if tops.is_empty() { peak } else { (1.5 * tops.iter().sum::<f32>() / tops.len() as f32).clamp(peak * 0.2, peak) };
        for v in &mut grid {
            *v = (*v / cap).min(1.0);
        }
    }
    Sharpened { grid, res, spots, kept, total: logged.len() }
}

/// Greedy clustering on the weighted points: the heaviest 150 m neighbourhood becomes a spot, the
/// points within 255 m of it are taken out, and so on. Up to five spots holding at least 5% each.
fn find_spots(pts: &[(f32, f32, f32)]) -> Vec<Spot> {
    const R: f32 = FOB_RADIUS;
    let total: f32 = pts.iter().map(|p| p.2).sum();
    if total <= 0.0 {
        return Vec::new();
    }
    let mut left: Vec<(f32, f32, f32)> = pts.to_vec();
    let mut out = Vec::new();
    while out.len() < 5 && !left.is_empty() {
        // the point whose neighbourhood is heaviest
        let mass = |c: &(f32, f32, f32)| left.iter().filter(|p| (p.0 - c.0).hypot(p.1 - c.1) <= R).map(|p| p.2).sum::<f32>();
        let (best, m) = left.iter().map(|c| (*c, mass(c))).fold(((0.0, 0.0, 0.0), -1.0), |a, b| if b.1 > a.1 { b } else { a });
        let share = m / total;
        if share < 0.05 {
            break;
        }
        // weighted centre of the neighbourhood
        let near: Vec<&(f32, f32, f32)> = left.iter().filter(|p| (p.0 - best.0).hypot(p.1 - best.1) <= R).collect();
        let sw: f32 = near.iter().map(|p| p.2).sum::<f32>().max(1e-9);
        let x = near.iter().map(|p| p.0 * p.2).sum::<f32>() / sw;
        let y = near.iter().map(|p| p.1 * p.2).sum::<f32>() / sw;
        let var = near.iter().map(|p| p.2 * ((p.0 - x).powi(2) + (p.1 - y).powi(2))).sum::<f32>() / sw;
        let radius = (2.0 * var.sqrt()).clamp(25.0, R);
        out.push(Spot { x, y, share, radius });
        // clear a wider ring so the next spot is a separate cluster, not the edge of this one
        left.retain(|p| (p.0 - best.0).hypot(p.1 - best.1) > 1.7 * R);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Point, ProtectionZone, Slot};
    use crate::session::point_key;

    fn slot(id: &str, team: Option<u8>, x: f32) -> Slot {
        Slot { id: id.into(), order: 0, team, name: id.into(), x, y: 500.0, points: vec![Point { name: id.into(), x, y: 500.0, r: 50.0, shapes: vec![] }] }
    }

    // a 4 km strip: our main at x=0, flags A (1000), B (2000), C (3000), their main at 4000
    fn layer() -> Layer {
        Layer {
            raw_name: "T".into(),
            name: "T".into(),
            gamemode: "RAAS".into(),
            version: None,
            variant: "t".into(),
            team1: Default::default(),
            team2: Default::default(),
            slots: vec![slot("M1", Some(1), 0.0), slot("A", None, 1000.0), slot("B", None, 2000.0), slot("C", None, 3000.0), slot("M2", Some(2), 4000.0)],
            edges: vec![],
            lanes: vec![crate::data::Lane { name: "l".into(), slots: ["M1", "A", "B", "C", "M2"].iter().map(|s| s.to_string()).collect() }],
            protection_zones: vec![
                ProtectionZone { team: 1, x: 0.0, y: 500.0, r: 200.0, shapes: vec![], lock_distance: 100.0 },
                ProtectionZone { team: 2, x: 4000.0, y: 500.0, r: 200.0, shapes: vec![], lock_distance: 100.0 },
            ],
            no_deploy_zones: vec![],
            border: vec![], camera: None,
            units: Default::default(),
            default_units: Default::default(),
        }
    }

    fn inputs<'a>(l: &'a Layer, f: &'a BTreeMap<String, FlagState>) -> Inputs<'a> {
        Inputs {
            width: 4000.0,
            height: 1000.0,
            layer: l,
            flags: f,
            my_team: 1,
            enemy_fobs: vec![],
            hidden: &[],
            fob_spots: &[],
            past_spawns: &[],
            seen: vec![],
            ours: vec![],
            exposure: None,
            blocked: None,
        }
    }

    fn at(x: f32) -> Logged {
        Logged { x, y: 500.0, w: 1.0, gun: 0 }
    }

    fn value(s: &Sharpened, x: f32) -> f32 {
        let i = ((x / 4000.0) * s.res as f32) as usize;
        let j = s.res / 2;
        s.grid[j * s.res + i]
    }

    #[test]
    fn ranges_come_from_the_weapon() {
        let (min, max) = gun_range(0);
        assert_eq!(min, 51.0);
        assert!((max - 110.0 * 110.0 / mortar::GRAVITY).abs() < 1.0);
        assert!(gun_range(1).1 < max);
        assert!(gun_range(2).1 <= RANGE_CAP);
    }

    #[test]
    fn mains_and_our_lock_distance_are_ruled_out() {
        let l = layer();
        let f = BTreeMap::new();
        let inp = inputs(&l, &f);
        let s = sharpen(&[at(4000.0), at(250.0)], &inp, 64);
        assert_eq!(s.kept, 0);
        assert!(s.grid.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn enemy_side_in_range_of_the_active_flag_wins() {
        let l = layer();
        let mut f = BTreeMap::new();
        f.insert(point_key("A", "A"), FlagState::Ours);
        f.insert(point_key("B", "B"), FlagState::Active);
        f.insert(point_key("C", "C"), FlagState::Theirs);
        let inp = inputs(&l, &f);
        // 2800: their side, 800 m from the active flag. 1200: our side. 3700: their side but out of range.
        let s = sharpen(&[at(2800.0), at(1200.0), at(3500.0)], &inp, 128);
        let (a, b, c) = (value(&s, 2800.0), value(&s, 1200.0), value(&s, 3500.0));
        assert!(a > 0.9, "{a}");
        assert!(b < 0.1, "{b}");
        assert!(c < 0.1, "{c}");
        assert_eq!(s.spots.len(), 1);
        assert!((s.spots[0].x - 2800.0).abs() < 1.0);
        assert!(s.spots[0].share > 0.8);
    }

    #[test]
    fn a_known_fob_pulls_the_spots_in() {
        let l = layer();
        let mut f = BTreeMap::new();
        f.insert(point_key("B", "B"), FlagState::Active);
        let mut inp = inputs(&l, &f);
        inp.enemy_fobs = vec![(2900.0, 500.0)];
        let s = sharpen(&[at(2950.0), at(2500.0)], &inp, 128);
        assert!(value(&s, 2950.0) > 5.0 * value(&s, 2500.0));
    }

    #[test]
    fn a_hidden_fob_pulls_the_spots_in() {
        use crate::session::{Mark, MarkKind};
        let l = layer();
        let f = BTreeMap::new();
        let marks = [Mark::new(1, MarkKind::Hab, 2750.0, 500.0, 0.0)];
        let hidden = crate::fobhunt::search(&crate::fobhunt::Inputs {
            width: 4000.0, height: 1000.0, layer: &l, my_team: 1, t: 10.0, marks: &marks, fob_spacing: 400.0, past: &[], guns: &[], blocked: None,
        });
        let mut inp = inputs(&l, &f);
        inp.hidden = &hidden;
        let s = sharpen(&[at(2800.0), at(3200.0)], &inp, 128);
// both 200 m from flag C, only one near the HAB
        assert!(value(&s, 2800.0) > 4.0 * value(&s, 3200.0));
    }

    #[test]
    fn a_seen_emplacement_dominates() {
        let l = layer();
        let f = BTreeMap::new();
        let mut inp = inputs(&l, &f);
        inp.seen = vec![(2600.0, 500.0)];
        let s = sharpen(&[at(3000.0)], &inp, 128);
        assert!((s.spots[0].x - 2600.0).abs() < 1.0);
        assert!(value(&s, 2600.0) > 0.99);
    }

    #[test]
    fn water_is_ruled_out() {
        let l = layer();
        let f = BTreeMap::new();
        let mut inp = inputs(&l, &f);
        let mut b = vec![0u8; 40 * 10];
        b[5 * 40 + 28] = 1; // the cell holding (2850, 550)
        inp.blocked = Some((&b, 40, 10, 100.0));
        let s = sharpen(&[at(2850.0)], &inp, 64);
        assert_eq!(s.kept, 0);
    }

    #[test]
    fn enforces_400m_fob_emplacement_constraint() {
        let l = layer();
        let mut f = BTreeMap::new();
        f.insert(point_key("B", "B"), FlagState::Active);
        let mut inp = inputs(&l, &f);
        inp.enemy_fobs = vec![(2900.0, 500.0)];
        // 3250 is 350 m from the FOB (within 400 m); 3400 is 500 m (> 400 m, ruled out).
        let s = sharpen(&[at(3250.0), at(3400.0)], &inp, 128);
        assert_eq!(s.kept, 1);
        assert!(value(&s, 3250.0) > 0.9);
        assert_eq!(value(&s, 3400.0), 0.0);
    }

    #[test]
    fn fob_spots_and_past_spawns_reinforce_emplacements() {
        let l = layer();
        let mut f = BTreeMap::new();
        f.insert(point_key("B", "B"), FlagState::Active);
        let fob_spots = [(2800.0, 500.0, 0.8)];
        let past_spawns = [(2800.0, 500.0, 1.0)];
        let mut inp = inputs(&l, &f);
        inp.fob_spots = &fob_spots;
        inp.past_spawns = &past_spawns;
        // 2850 is 50 m from the modeled FOB + past spawn; 3300 is 500 m away (> 400 m).
        let s = sharpen(&[at(2850.0), at(3300.0)], &inp, 128);
        assert_eq!(s.kept, 1);
        assert!(value(&s, 2850.0) > 0.9);
        assert_eq!(value(&s, 3300.0), 0.0);
    }

    #[test]
    fn oversized_protection_zone_is_ignored_by_buildable() {
        let mut l = layer();
        l.protection_zones.push(crate::data::ProtectionZone {
            team: 1,
            x: 2000.0,
            y: 500.0,
            r: 4_672_435.5,
            shapes: Vec::new(),
            lock_distance: 150.0,
        });
        assert!(buildable(&l, 1, None, 2850.0, 500.0));
        assert!(!buildable(&l, 1, None, 100.0, 500.0));
    }
}
