//! One clean topographic picture of a map (#174), drawn from the game's own data: relief and contour
//! lines from the heightmap, every tree and building at its true place, water with the shoreline of
//! the real map picture, and the ground tinted by that picture's own colours with the noise taken
//! out. Everything is placed in map metres, so it lines up with the pictures it replaces.
//!
//! The picture is drawn in square tiles on all cores; each tile carries a margin, so the blurs in it
//! don't show at its edges.

use crate::grid::PlayableBorder;
use crate::roads::{RoadKind, Roads};
use rayon::prelude::*;

/// What there is to draw. Anything missing is left out of the picture.
#[derive(Clone, Copy, Default)]
pub struct Scene<'a> {
    /// Map size, metres.
    pub width: f32,
    pub height: f32,
    /// The real map picture: RGBA8 and its size.
    pub picture: Option<(&'a [u8], usize, usize)>,
    /// Heights in metres over the whole map, first and last samples on its edges.
    pub heights: Option<(&'a [f32], usize, usize)>,
    /// Water, as a square grid over the whole map (see `water::find`), and its size.
    pub water: Option<(&'a [bool], usize)>,
    /// Crowns: x, y, radius (metres).
    pub trees: &'a [[f32; 3]],
    /// Buildings seen from above, as triangles (metres).
    pub buildings: &'a [[[f32; 2]; 3]],
    pub roads: &'a [Road],
    /// Large paved areas (e.g. parking lots), as polygons in metres.
    pub paved: &'a [Vec<(f32, f32)>],
    /// The playable area as a box in metres (min x, min y, max x, max y). A height-coloured style
    /// spreads its ramp over the ground inside it and shows the game picture outside it.
    pub playable: Option<[f32; 4]>,
    /// The playable border polygon in metres; when non-empty (>= 3 vertices), contours, trees,
    /// buildings, roads and paved areas outside it are culled (#434).
    pub border: &'a [(f32, f32)],
    /// Steepest slope infantry can cross (the grid's `slope_limit`, rise over run). Ground steeper than
    /// this is hachured as an impassable cliff; 0 draws none.
    pub slope_limit: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Road {
    pub points: Vec<(f32, f32)>,
    /// Metres across.
    pub width: f32,
    /// A main road, drawn in its own colour.
    pub main: bool,
    /// Roadway classification (#198).
    pub kind: RoadKind,
}

fn is_red_road(l: &[(f32, f32)], picture: Option<(&[u8], usize, usize)>, width: f32, height: f32) -> bool {
    let Some(p) = picture else { return false };
    // points along the line, so a long straight counts for its length
    let on = l.windows(2).flat_map(|s| {
        (0..8).map(move |k| k as f32 / 8.0).map(move |t| {
            (s[0].0 + (s[1].0 - s[0].0) * t, s[0].1 + (s[1].1 - s[0].1) * t, (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1))
        })
    });
    let (mut hit, mut all) = (0.0, 0.0);
    for (x, y, len) in on {
        let c = picture_at(p, x / width, y / height);
        all += len;
        if c[0] - (c[1] + c[2]) * 0.5 > 0.32 * c[0].max(0.2) && (c[1] - c[2]).abs() < 0.16 * c[0] {
            hit += len;
        }
    }
    hit > all * 0.5
}

fn default_width(kind: RoadKind) -> f32 {
    match kind {
        RoadKind::Highway => 9.0,
        RoadKind::Secondary => 5.0,
        RoadKind::Minor => 3.5,
        RoadKind::Railroad => 3.0,
    }
}

/// Turns traced centre lines into roads. The pictures paint main roads red on the maps that tell them
/// apart, so a line that runs on red is one.
pub fn roads(lines: &[Vec<(f32, f32)>], picture: Option<(&[u8], usize, usize)>, width: f32, height: f32) -> Vec<Road> {
    lines
        .iter()
        .filter(|l| l.len() > 1)
        .map(|l| {
            let main = is_red_road(l, picture, width, height);
            let kind = if main { RoadKind::Highway } else { RoadKind::Secondary };
            Road { points: l.clone(), width: default_width(kind), main, kind }
        })
        .collect()
}

/// Turns a [`Roads`] network (with optional classifications and widths) into renderable [`Road`]s.
pub fn roads_from(net: &Roads, picture: Option<(&[u8], usize, usize)>, width: f32, height: f32) -> Vec<Road> {
    net.lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.len() > 1)
        .map(|(i, l)| {
            let mut kind = if net.kinds.is_empty() {
                if is_red_road(l, picture, width, height) { RoadKind::Highway } else { RoadKind::Secondary }
            } else {
                net.kind(i)
            };
            if kind == RoadKind::Secondary && is_red_road(l, picture, width, height) {
                kind = RoadKind::Highway;
            }
            let w = net.width(i).unwrap_or_else(|| default_width(kind));
            Road { points: l.clone(), width: w, main: kind == RoadKind::Highway, kind }
        })
        .collect()
}

pub(crate) type Rgb = [f32; 3];

const fn hex(c: u32) -> Rgb {
    [((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0]
}

/// The colours of one style.
pub struct Theme {
    /// Lightness of open ground, how much the picture's light and dark patches move it, and how much
    /// of the picture's colour is kept.
    ground: f32,
    spread: f32,
    chroma: f32,
    forest: Rgb,
    tree: Rgb,
    contour: Rgb,
    water: Rgb,
    shore: Rgb,
    road: Rgb,
    minor_road: Rgb,
    main_road: Rgb,
    rail: Rgb,
    paved: Rgb,
    casing: Rgb,
    building: Rgb,
    outline: Rgb,
    /// How strongly slopes shade the ground.
    relief: f32,
    /// Colours of the ground by height, low to high, instead of the picture's ground.
    ramp: Option<[Rgb; 4]>,
}

pub const DAY: Theme = Theme {
    ground: 0.865,
    spread: 0.085,
    chroma: 0.75,
    forest: hex(0xbfdc9c),
    tree: hex(0x7fb063),
    contour: hex(0xa8763f),
    water: hex(0x9fd0ea),
    shore: hex(0x3f8bb5),
    road: hex(0xffffff),
    minor_road: hex(0xf3ead7),
    main_road: hex(0xf7b267),
    rail: hex(0x4a4642),
    paved: hex(0xd5d0c8),
    casing: hex(0x6d6358),
    building: hex(0x5a4b43),
    outline: hex(0x332a26),
    relief: 0.38,
    ramp: None,
};

pub const NIGHT: Theme = Theme {
    ground: 0.27,
    spread: 0.05,
    chroma: 0.28,
    forest: hex(0x2b4637),
    tree: hex(0x47704f),
    contour: hex(0x8a7a58),
    water: hex(0x1d4a68),
    shore: hex(0x57a0c6),
    road: hex(0xb4bac0),
    minor_road: hex(0x8c877c),
    main_road: hex(0xd9924a),
    rail: hex(0x9aa0a6),
    paved: hex(0x3a3e44),
    casing: hex(0x14171b),
    building: hex(0xdcd6c8),
    outline: hex(0x14171b),
    relief: 0.6,
    ramp: None,
};

/// Height colours, as SquadCalc draws them: dark green low, then light green, yellow and orange high.
pub const HEIGHT: Theme = Theme {
    ground: 0.6,
    spread: 0.0,
    chroma: 0.0,
    forest: hex(0x3f8a3f),
    tree: hex(0x3f8a3f),
    contour: hex(0x3b3427),
    water: hex(0xb4dcf0),
    shore: hex(0x6fa8c8),
    road: hex(0xffffff),
    minor_road: hex(0xf3ead7),
    main_road: hex(0xf7b267),
    rail: hex(0x4a4642),
    paved: hex(0xd5d0c8),
    casing: hex(0x4a4238),
    building: hex(0x5a4b43),
    outline: hex(0x332a26),
    relief: 0.9,
    ramp: Some([hex(0x1f5a2c), hex(0x8fcf6a), hex(0xf1e35a), hex(0xe8862a)]),
};

/// The ramp's colour at `t` (0 low, 1 high).
fn ramp_colour(ramp: &[Rgb; 4], t: f32) -> Rgb {
    let x = t.clamp(0.0, 1.0) * 3.0;
    let i = (x as usize).min(2);
    let f = x - i as f32;
    std::array::from_fn(|c| ramp[i][c] * (1.0 - f) + ramp[i + 1][c] * f)
}

/// The heights the ramp spreads over: the ground inside the playable area and out of the water,
/// without the extreme 2 % at either end.
fn ramp_range(h: (&[f32], usize, usize), water: Option<(&[bool], usize)>, playable: Option<[f32; 4]>, (mw, mh): (f32, f32)) -> (f32, f32) {
    let (hv, hw, hh) = h;
    let mut v = Vec::new();
    for y in (0..hh).step_by(2) {
        for x in (0..hw).step_by(2) {
            let (u, w) = (x as f32 / (hw - 1).max(1) as f32, y as f32 / (hh - 1).max(1) as f32);
            if let Some([x0, y0, x1, y1]) = playable {
                if u * mw < x0 || u * mw > x1 || w * mh < y0 || w * mh > y1 {
                    continue;
                }
            }
            if let Some((m, r)) = water {
                let (i, j) = (((u * r as f32) as usize).min(r - 1), ((w * r as f32) as usize).min(r - 1));
                if m.get(j * r + i).copied().unwrap_or(false) {
                    continue;
                }
            }
            v.push(hv[y * hw + x]);
        }
    }
    if v.len() < 2 {
        return (0.0, 1.0);
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let (lo, hi) = (v[v.len() * 2 / 100], v[(v.len() - 1) * 98 / 100]);
    (lo, hi.max(lo + 1.0))
}

const TILE: usize = 256;
/// Margin round each tile: wider than all the blurs of one tile together.
const PAD: usize = 14;
/// Points per pixel side when filling building shapes.
const SUB: usize = 3;
/// Cell of the forest density grid, metres.
const CELL: f32 = 4.0;
/// The pictures paint roads far wider than they are; ground this near a road (metres) is drawn without
/// that paint.
const PAINT: f32 = 22.0;

/// The width of that paint by road kind (metres): a dirt track is painted far narrower than a highway.
fn paint_for(kind: RoadKind) -> f32 {
    match kind {
        RoadKind::Minor => 8.0,
        RoadKind::Secondary => 14.0,
        RoadKind::Highway => PAINT,
        RoadKind::Railroad => 0.0,
    }
}

/// A summit: where it is (metres) and its height (metres).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    pub h: f32,
}

/// The major summits of the playable ground: local maxima of the calmed heights that stand at least
/// `prominence` metres over the ground a `radius` away, not in water, at least `spacing` metres apart
/// (the highest wins), at most `max` of them.
pub fn spot_heights(scene: &Scene, prominence: f32, radius: f32, spacing: f32, max: usize) -> Vec<Spot> {
    let Some((h, w, ht)) = scene.heights else { return Vec::new() };
    if w < 4 || ht < 4 || h.len() < w * ht || max == 0 {
        return Vec::new();
    }
    let (ds, w, ht) = downsample_heights(h, w, ht, 256);
    let g = calm(&ds, w, ht, 1, 2);
    let (dx, dy) = (scene.width / (w - 1) as f32, scene.height / (ht - 1) as f32);
    let bounds = PlayableBorder::new(scene.border, 25.0);
    let rc = ((radius / dx.min(dy)).round() as isize).max(2);
    let wet = |x: f32, y: f32| {
        scene.water.is_some_and(|(m, n)| {
            let (i, j) = (((x / scene.width * n as f32) as usize).min(n - 1), ((y / scene.height * n as f32) as usize).min(n - 1));
            m.get(j * n + i).copied().unwrap_or(false)
        })
    };
    let at = |i: isize, j: isize| g[(j.clamp(0, ht as isize - 1) as usize) * w + i.clamp(0, w as isize - 1) as usize];
    let mut found: Vec<Spot> = Vec::new();
    for j in 0..ht as isize {
        for i in 0..w as isize {
            let (x, y) = (i as f32 * dx, j as f32 * dy);
            let v = g[j as usize * w + i as usize];
            if let Some([x0, y0, x1, y1]) = scene.playable {
                if x < x0 || x > x1 || y < y0 || y > y1 {
                    continue;
                }
            }
            if !bounds.contains(x, y) || wet(x, y) {
                continue;
            }
            // the highest in its neighbourhood (ties go to the first in reading order)
            let mut top = true;
            'near: for b in -rc..=rc {
                for a in -rc..=rc {
                    if (a == 0 && b == 0) || a * a + b * b > rc * rc {
                        continue;
                    }
                    let o = at(i + a, j + b);
                    if o > v || (o == v && (b < 0 || (b == 0 && a < 0))) {
                        top = false;
                        break 'near;
                    }
                }
            }
            if !top {
                continue;
            }
            // and standing clear of the ground all round, at twice that reach
            let ring = (rc * 2) as f32;
            let low = (0..8)
                .map(|k| {
                    let t = k as f32 * std::f32::consts::FRAC_PI_4;
                    at(i + (ring * t.cos()).round() as isize, j + (ring * t.sin()).round() as isize)
                })
                .fold(f32::MAX, f32::min);
            if v - low >= prominence {
                found.push(Spot { x, y, h: v });
            }
        }
    }
    found.sort_by(|a, b| b.h.total_cmp(&a.h));
    let mut out: Vec<Spot> = Vec::new();
    for s in found {
        if out.len() >= max {
            break;
        }
        if out.iter().all(|o| (o.x - s.x).hypot(o.y - s.y) >= spacing) {
            out.push(s);
        }
    }
    out
}

/// The major saddles and mountain passes of the playable ground (#535): points where the ground
/// rises by at least `prominence` metres in two opposite directions and falls by at least
/// `prominence` metres in the orthogonal pair within `radius` metres, not in water, at least
/// `spacing` metres apart (highest prominence wins), at most `max` of them.
pub fn saddle_heights(scene: &Scene, prominence: f32, radius: f32, spacing: f32, max: usize) -> Vec<Spot> {
    let Some((h, w, ht)) = scene.heights else { return Vec::new() };
    if w < 6 || ht < 6 || h.len() < w * ht || max == 0 || prominence <= 0.0 || radius <= 0.0 {
        return Vec::new();
    }
    let (ds, w, ht) = downsample_heights(h, w, ht, 256);
    let g = calm(&ds, w, ht, 1, 2);
    let (dx, dy) = (scene.width / (w - 1) as f32, scene.height / (ht - 1) as f32);
    let cell = dx.max(dy);
    let bounds = PlayableBorder::new(scene.border, 25.0);
    let wet = |x: f32, y: f32| {
        scene.water.is_some_and(|(m, n)| {
            let (i, j) = (((x / scene.width * n as f32) as usize).min(n - 1), ((y / scene.height * n as f32) as usize).min(n - 1));
            m.get(j * n + i).copied().unwrap_or(false)
        })
    };
    let sample = |x: f32, y: f32| -> Option<f32> {
        if x < 0.0 || y < 0.0 || x > scene.width || y > scene.height {
            return None;
        }
        let fx = (x / dx).clamp(0.0, (w - 1) as f32);
        let fy = (y / dy).clamp(0.0, (ht - 1) as f32);
        let x0 = (fx as usize).min(w - 2);
        let y0 = (fy as usize).min(ht - 2);
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let a = g[y0 * w + x0];
        let b = g[y0 * w + x0 + 1];
        let c = g[(y0 + 1) * w + x0];
        let d = g[(y0 + 1) * w + x0 + 1];
        Some((a + (b - a) * tx) * (1.0 - ty) + (c + (d - c) * tx) * ty)
    };
    let step = cell.max(1.0);
    let steps = ((radius / step).ceil() as usize).max(2);
    let tol = (prominence * 0.03).clamp(0.15, 0.35);
    let dirs: [(f32, f32); 8] = std::array::from_fn(|k| {
        let a = k as f32 * std::f32::consts::FRAC_PI_8;
        (a.cos(), a.sin())
    });
    let ray_rise = |x: f32, y: f32, v: f32, ux: f32, uy: f32| -> f32 {
        let mut best = 0.0f32;
        for k in 1..=steps {
            let d = (k as f32 * step).min(radius);
            let Some(z) = sample(x + ux * d, y + uy * d) else { break };
            if z < v - tol {
                break;
            }
            best = best.max(z - v);
        }
        best
    };
    let ray_fall = |x: f32, y: f32, v: f32, vx: f32, vy: f32| -> f32 {
        let mut best = 0.0f32;
        for k in 1..=steps {
            let d = (k as f32 * step).min(radius);
            let Some(z) = sample(x + vx * d, y + vy * d) else { break };
            if z > v + tol {
                break;
            }
            best = best.max(v - z);
        }
        best
    };

    let mut found: Vec<(f32, Spot)> = Vec::new();
    for j in 2..ht - 2 {
        let y = j as f32 * dy;
        for i in 2..w - 2 {
            let x = i as f32 * dx;
            if let Some([x0, y0, x1, y1]) = scene.playable {
                if x < x0 || x > x1 || y < y0 || y > y1 {
                    continue;
                }
            }
            if !bounds.contains(x, y) || wet(x, y) {
                continue;
            }
            let v = g[j * w + i];
            let gx = (g[j * w + i + 1] - g[j * w + i - 1]) / (2.0 * dx);
            let gy = (g[(j + 1) * w + i] - g[(j - 1) * w + i]) / (2.0 * dy);
            let grad = gx.hypot(gy);
            if !grad.is_finite() || grad >= 2.0 {
                continue;
            }
            let mut best_prom = 0.0f32;
            for &(ux, uy) in &dirs {
                let (vx, vy) = (-uy, ux);
                // Quick 1-step check before marching full rays.
                let ok_near = sample(x + ux * step, y + uy * step).is_some_and(|z| z >= v - tol)
                    && sample(x - ux * step, y - uy * step).is_some_and(|z| z >= v - tol)
                    && sample(x + vx * step, y + vy * step).is_some_and(|z| z <= v + tol)
                    && sample(x - vx * step, y - vy * step).is_some_and(|z| z <= v + tol);
                if !ok_near {
                    continue;
                }
                let rise = ray_rise(x, y, v, ux, uy).min(ray_rise(x, y, v, -ux, -uy));
                if rise < prominence {
                    continue;
                }
                let fall = ray_fall(x, y, v, vx, vy).min(ray_fall(x, y, v, -vx, -vy));
                best_prom = best_prom.max(rise.min(fall));
            }
            if best_prom >= prominence {
                let score = best_prom - 2.0 * grad * cell;
                found.push((score, Spot { x, y, h: v }));
            }
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<Spot> = Vec::new();
    for (_, s) in found {
        if out.len() >= max {
            break;
        }
        if out.iter().all(|o| (o.x - s.x).hypot(o.y - s.y) >= spacing) {
            out.push(s);
        }
    }
    out
}

/// Metres between contour lines: the round step that gives a map some twenty of them. Every fifth is
/// drawn heavier.
pub fn contour_step(range: f32) -> f32 {
    [1.0, 2.0, 2.5, 5.0, 10.0, 20.0, 25.0].into_iter().find(|s| range / s <= 28.0).unwrap_or(50.0)
}

impl Theme {
    /// The colour of this style's contour lines, 0..=255.
    pub fn contour_rgb(&self) -> [u8; 3] {
        self.contour.map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8)
    }
}

/// Contour lines as straight segments in metres: x0, y0, x1, y1.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Contours {
    /// The ordinary lines.
    pub minor: Vec<[f32; 4]>,
    /// Every fifth line, drawn heavier.
    pub major: Vec<[f32; 4]>,
    /// Summit spot heights, labelled on the map when asked for.
    pub peaks: Vec<Spot>,
    /// Saddle and mountain pass spot heights, labelled alongside summits (#535).
    pub saddles: Vec<Spot>,
    /// Where to write the height on the heavier (index) lines, spaced well apart.
    pub index_labels: Vec<ContourLabel>,
    /// Short ticks on closed contours round hollows, pointing downhill into them: x0, y0, x1, y1.
    pub depressions: Vec<[f32; 4]>,
}

/// An index contour's height, written along the line: where (metres), the height (metres), and the
/// reading angle of the text (clockwise from east, kept within a quarter turn either way so it
/// never runs upside down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContourLabel {
    pub x: f32,
    pub y: f32,
    pub elev_m: f32,
    pub angle_rad: f32,
}

/// One traced contour segment, kept to join into lines.
struct RawSeg {
    level: i64,
    /// Ids of the grid edges its ends sit on, so neighbouring cells join exactly.
    ka: u64,
    kb: u64,
    a: (f32, f32),
    b: (f32, f32),
    /// Unit normal pointing downhill.
    n: (f32, f32),
}

/// Metres between index labels on one map, at least.
const LABEL_APART: f32 = 260.0;
/// Most labels and depression ticks one map gets.
const MAX_LABELS: usize = 300;
const MAX_TICKS: usize = 8000;

/// Join segments into lines by the grid edges they share, then set the index labels and the
/// depression ticks. `step` is the contour step, `cell` the grid cell in metres.
fn decorate_contours(segs: &[RawSeg], step: f32, cell: f32, spots: &[Spot], out: &mut Contours) {
    use std::collections::HashMap;
    let mut at: HashMap<(i64, u64), Vec<usize>> = HashMap::with_capacity(segs.len() * 2);
    for (i, s) in segs.iter().enumerate() {
        at.entry((s.level, s.ka)).or_default().push(i);
        at.entry((s.level, s.kb)).or_default().push(i);
    }
    let tick_len = (cell * 1.5).max(6.0);
    let gap = tick_len * 5.0;
    let mut seen = vec![false; segs.len()];
    for s0 in 0..segs.len() {
        if seen[s0] {
            continue;
        }
        seen[s0] = true;
        // (segment, runs from b to a)
        let mut chain = vec![(s0, false)];
        let level = segs[s0].level;
        let mut end = segs[s0].kb;
        let closed;
        loop {
            let near = &at[&(level, end)];
            let Some(&nx) = near.iter().find(|&&i| !seen[i]) else {
                closed = chain.len() >= 3 && near.contains(&s0);
                break;
            };
            seen[nx] = true;
            let rev = segs[nx].ka != end;
            end = if rev { segs[nx].ka } else { segs[nx].kb };
            chain.push((nx, rev));
        }
        // the line as points, and the length up to each
        let ends = |&(i, rev): &(usize, bool)| if rev { (segs[i].b, segs[i].a) } else { (segs[i].a, segs[i].b) };
        let mut pts: Vec<(f32, f32)> = chain.iter().map(|c| ends(c).0).collect();
        pts.push(ends(chain.last().unwrap()).1);
        let mut cum = vec![0f32];
        for w in pts.windows(2) {
            cum.push(cum.last().unwrap() + (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1));
        }
        let total = *cum.last().unwrap();

        // a closed line with the ground falling to its inside is a hollow
        if closed && total >= tick_len * 4.0 && out.depressions.len() < MAX_TICKS {
            let (mut inward, mut area) = (0f32, 0f32);
            for (c, w) in chain.iter().zip(pts.windows(2)) {
                let (t, n) = ((w[1].0 - w[0].0, w[1].1 - w[0].1), segs[c.0].n);
                inward += n.0 * -t.1 + n.1 * t.0;
                area += w[0].0 * w[1].1 - w[1].0 * w[0].1;
            }
            if inward * area > 0.0 {
                let mut next = gap * 0.5;
                for (c, w) in chain.iter().zip(pts.windows(2)).enumerate().map(|(k, (c, w))| (c, (w, cum[k]))) {
                    let (w, from) = w;
                    let l = w[1].0 - w[0].0;
                    let m = w[1].1 - w[0].1;
                    let len = l.hypot(m);
                    while len > 0.0 && next < from + len {
                        let f = (next - from) / len;
                        let (x, y) = (w[0].0 + l * f, w[0].1 + m * f);
                        let n = segs[c.0].n;
                        out.depressions.push([x, y, x + n.0 * tick_len, y + n.1 * tick_len]);
                        next += gap;
                    }
                }
            }
        }

        // index lines get their height written along them, where the line runs straight
        if (level % 5 == 0) && out.index_labels.len() < MAX_LABELS && total >= LABEL_APART * 0.4 {
            let mut since = LABEL_APART * 0.5;
            for k in 0..chain.len() {
                if k > 0 {
                    since += cum[k] - cum[k - 1];
                }
                if since < LABEL_APART * 0.5 {
                    continue;
                }
                let (lo, hi) = (k.saturating_sub(4), (k + 5).min(pts.len() - 1));
                let path = cum[hi] - cum[lo];
                let chord = (pts[hi].0 - pts[lo].0).hypot(pts[hi].1 - pts[lo].1);
                if path < cell * 4.0 || chord < path * 0.93 {
                    continue;
                }
                let (x, y) = pts[k];
                let elev = level as f32 * step;
                let clear = out.index_labels.iter().all(|o| (o.x - x).hypot(o.y - y) >= LABEL_APART) && spots.iter().all(|p| (p.x - x).hypot(p.y - y) >= 40.0);
                if !clear {
                    continue;
                }
                let mut a = (pts[hi].1 - pts[lo].1).atan2(pts[hi].0 - pts[lo].0);
                if a > std::f32::consts::FRAC_PI_2 {
                    a -= std::f32::consts::PI;
                } else if a <= -std::f32::consts::FRAC_PI_2 {
                    a += std::f32::consts::PI;
                }
                out.index_labels.push(ContourLabel { x, y, elev_m: elev, angle_rad: a });
                since = 0.0;
                if out.index_labels.len() >= MAX_LABELS {
                    break;
                }
            }
        }
    }
}

/// Largest height-grid side used for marching-squares contour tracing (#432). Downsampling 1 m
/// scenery grounds (1009–2017 px) to at most 512 cells per side avoids 4x–16x redundant tiny
/// segments and keeps 2D contours smooth and fast.
const MAX_CONTOUR_GRID: usize = 512;

fn downsample_heights(h: &[f32], w: usize, ht: usize, max_side: usize) -> (Vec<f32>, usize, usize) {
    let long = w.max(ht);
    if long <= max_side {
        return (h[..w * ht].to_vec(), w, ht);
    }
    let scale = max_side as f32 / long as f32;
    let nw = ((w as f32 * scale).round() as usize).clamp(2, max_side);
    let nh = ((ht as f32 * scale).round() as usize).clamp(2, max_side);
    let mut out = vec![0.0; nw * nh];
    for j in 0..nh {
        let fy = j as f32 * (ht - 1) as f32 / (nh - 1) as f32;
        let y0 = (fy.floor() as usize).min(ht - 1);
        let y1 = (y0 + 1).min(ht - 1);
        let ty = fy - y0 as f32;
        for i in 0..nw {
            let fx = i as f32 * (w - 1) as f32 / (nw - 1) as f32;
            let x0 = (fx.floor() as usize).min(w - 1);
            let x1 = (x0 + 1).min(w - 1);
            let tx = fx - x0 as f32;
            let a = h[y0 * w + x0];
            let b = h[y0 * w + x1];
            let c = h[y1 * w + x0];
            let d = h[y1 * w + x1];
            let top = a + (b - a) * tx;
            let bot = c + (d - c) * tx;
            out[j * nw + i] = top + (bot - top) * ty;
        }
    }
    (out, nw, nh)
}

/// Trace the contour lines of the scene's heights by marching squares, on despiked and slightly
/// smoothed ground so a bad sample, a kerb or a crater rim doesn't fray them. The step comes from the
/// span of most of the heights, so one wild sample doesn't thin them out. Water, level ground and the
/// wall where the ground data ends get none. Drawing them is up to the caller, at screen resolution.
pub fn contour_lines(scene: &Scene) -> Contours {
    let Some((h, w, ht)) = scene.heights else { return Contours::default() };
    if w < 2 || ht < 2 || h.len() < w * ht {
        return Contours::default();
    }
    let (ds, w, ht) = downsample_heights(h, w, ht, MAX_CONTOUR_GRID);
    let bounds = PlayableBorder::new(scene.border, 25.0);
    let (dx, dy) = (scene.width / (w - 1) as f32, scene.height / (ht - 1) as f32);
    let (lo, hi) = if bounds.is_active() {
        let mut inside_vals = Vec::new();
        for j in (0..ht).step_by(2) {
            let y = j as f32 * dy;
            for i in (0..w).step_by(2) {
                let x = i as f32 * dx;
                if bounds.contains(x, y) {
                    inside_vals.push(ds[j * w + i]);
                }
            }
        }
        if inside_vals.len() >= 16 {
            height_span(inside_vals.into_iter())
        } else {
            height_span(ds.iter().step_by(7).copied())
        }
    } else {
        height_span(ds.iter().step_by(7).copied())
    };
    let step = contour_step(hi - lo);
    // more blurring would spread the wall where the data ends into slopes that get lines
    let g = calm(&ds, w, ht, 1, 2);
    let wet = |x: f32, y: f32| {
        scene.water.is_some_and(|(m, n)| {
            let (i, j) = (((x / scene.width * n as f32) as usize).min(n - 1), ((y / scene.height * n as f32) as usize).min(n - 1));
            m.get(j * n + i).copied().unwrap_or(false)
        })
    };
    let peaks = spot_heights(scene, (step * 2.0).max(8.0), 120.0, 400.0, 12);
    let saddles = saddle_heights(scene, (step * 1.5).max(8.0), 180.0, 400.0, 10)
        .into_iter()
        .filter(|s| peaks.iter().all(|p| (p.x - s.x).hypot(p.y - s.y) >= 100.0))
        .collect();
    let mut out = Contours { peaks, saddles, ..Default::default() };
    let mut raw: Vec<RawSeg> = Vec::new();
    for j in 0..ht - 1 {
        let y0 = j as f32 * dy;
        let cy = y0 + dy * 0.5;
        for i in 0..w - 1 {
            let x0 = i as f32 * dx;
            let cx = x0 + dx * 0.5;
            if !bounds.contains(cx, cy) {
                continue;
            }
            // corners clockwise from the top left
            let z = [g[j * w + i], g[j * w + i + 1], g[(j + 1) * w + i + 1], g[(j + 1) * w + i]];
            let (zmin, zmax) = z.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
            // steepest rise across the cell, metres per metre
            let slope = (zmax - zmin) / dx.min(dy);
            if !(0.01..=5.0).contains(&slope) {
                continue;
            }
            if wet(cx, cy) {
                continue;
            }
            // the way the ground falls across the cell: a unit vector, or none on level ground
            let (gx, gy) = (((z[1] + z[2]) - (z[0] + z[3])) / dx, ((z[3] + z[2]) - (z[0] + z[1])) / dy);
            let gl = gx.hypot(gy).max(1e-9);
            let down = (-gx / gl, -gy / gl);
            let p = [(x0, y0), (x0 + dx, y0), (x0 + dx, y0 + dy), (x0, y0 + dy)];
            for n in (zmin / step).floor() as i64 + 1..=(zmax / step).floor() as i64 {
                let level = n as f32 * step;
                if level <= zmin || level > zmax {
                    continue;
                }
                // where this level crosses each edge
                let mut hits = Vec::with_capacity(4);
                for e in 0..4 {
                    let (a, b) = (z[e], z[(e + 1) % 4]);
                    if (a < level) != (b < level) {
                        let t = (level - a) / (b - a);
                        let (pa, pb) = (p[e], p[(e + 1) % 4]);
                        // the grid edge it sits on, the same from either cell: horizontal or vertical, and where
                        let id = match e {
                            0 => (i, j),
                            1 => (1 << 30 | (i + 1), j),
                            2 => (i, j + 1),
                            _ => (1 << 30 | i, j),
                        };
                        hits.push((pa.0 + (pb.0 - pa.0) * t, pa.1 + (pb.1 - pa.1) * t, (id.0 as u64) << 32 | id.1 as u64));
                    }
                }
                let mut seg = |a: (f32, f32, u64), b: (f32, f32, u64)| {
                    let line = [a.0, a.1, b.0, b.1];
                    if n % 5 == 0 { out.major.push(line) } else { out.minor.push(line) }
                    let (tx, ty) = (b.0 - a.0, b.1 - a.1);
                    let tl = tx.hypot(ty);
                    if tl > 1e-4 && gl > 1e-6 {
                        // normal to the line, on the side the ground falls to
                        let mut nrm = (-ty / tl, tx / tl);
                        if nrm.0 * down.0 + nrm.1 * down.1 < 0.0 {
                            nrm = (-nrm.0, -nrm.1);
                        }
                        raw.push(RawSeg { level: n, ka: a.2, kb: b.2, a: (a.0, a.1), b: (b.0, b.1), n: nrm });
                    }
                };
                match hits[..] {
                    [a, b] => seg(a, b),
                    // a saddle: join by the centre value so the two lines don't cross
                    [a, b, c, d] => {
                        let centre = z.iter().sum::<f32>() / 4.0;
                        if (centre < level) == (z[0] < level) {
                            // corners 0 and 2 join through the middle, 1 and 3 are cut off
                            seg(a, b);
                            seg(c, d);
                        } else {
                            seg(a, d);
                            seg(b, c);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let spots: Vec<Spot> = out.peaks.iter().chain(&out.saddles).copied().collect();
    decorate_contours(&raw, step, dx.max(dy), &spots, &mut out);
    out
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn luma(c: Rgb) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

fn mix(c: &mut Rgb, to: Rgb, a: f32) {
    for k in 0..3 {
        c[k] += (to[k] - c[k]) * a;
    }
}

/// Mean over a (2r+1) square, edges held. Two running sums, so the radius costs nothing.
pub(crate) fn box_blur(v: &mut [f32], w: usize, h: usize, r: usize, tmp: &mut Vec<f32>) {
    tmp.clear();
    tmp.resize(w * h, 0.0);
    let k = 1.0 / (2 * r + 1) as f32;
    for (o, i) in tmp.chunks_exact_mut(w).zip(v.chunks_exact(w)) {
        let mut s: f32 = i[0] * r as f32 + i[..=r.min(w - 1)].iter().sum::<f32>() + i[w - 1] * (r + 1).saturating_sub(w) as f32;
        for x in 0..w {
            o[x] = s * k;
            s += i[(x + r + 1).min(w - 1)] - i[x.saturating_sub(r)];
        }
    }
    let mut s = vec![0f32; w];
    for d in 0..=2 * r {
        let y = d.saturating_sub(r).min(h - 1);
        for x in 0..w {
            s[x] += tmp[y * w + x];
        }
    }
    for y in 0..h {
        let (add, sub) = ((y + r + 1).min(h - 1) * w, y.saturating_sub(r) * w);
        for x in 0..w {
            v[y * w + x] = s[x] * k;
            s[x] += tmp[add + x] - tmp[sub + x];
        }
    }
}

/// Heights with lone spikes and pits taken out: each sample is held between the lowest and highest of
/// its eight neighbours (inside the edge), and a sample that isn't a number takes their middle. A ridge or a valley has
/// neighbours along it at its own height, so it stays; a single bad sample standing out of its
/// surroundings goes. Catmull-Rom would ring round such a sample, and the slopes either side of it
/// would shade as a cliff.
pub(crate) fn despike(h: &[f32], w: usize, ht: usize) -> Vec<f32> {
    let mut out = h[..w * ht].to_vec();
    for y in 0..ht {
        for x in 0..w {
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for j in y.saturating_sub(1)..=(y + 1).min(ht - 1) {
                for i in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let v = h[j * w + i];
                    if (i, j) != (x, y) && v.is_finite() {
                        lo = lo.min(v);
                        hi = hi.max(v);
                    }
                }
            }
            let v = &mut out[y * w + x];
            if lo > hi {
                continue; // no usable neighbours
            }
            if !v.is_finite() {
                *v = (lo + hi) * 0.5;
            } else if x > 0 && y > 0 && x < w - 1 && y < ht - 1 {
                // on the edge the ground may go on rising past the last sample
                *v = v.max(lo).min(hi);
            }
        }
    }
    out
}

/// Heights made fit to shade: despiked, then `passes` box blurs of radius `r` samples.
fn calm(h: &[f32], w: usize, ht: usize, r: usize, passes: usize) -> Vec<f32> {
    let mut g = despike(h, w, ht);
    let mut tmp = Vec::new();
    for _ in 0..passes {
        box_blur(&mut g, w, ht, r, &mut tmp);
    }
    g
}

/// The span of most of some heights: from the 1st to the 99th percentile, so one wild sample (a hole
/// where the data ends, a spike) doesn't stretch it. At least 1 m.
fn height_span(v: impl Iterator<Item = f32>) -> (f32, f32) {
    let mut v: Vec<f32> = v.filter(|v| v.is_finite()).collect();
    if v.is_empty() {
        return (0.0, 1.0);
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let (lo, hi) = (v[(v.len() - 1) / 100], v[(v.len() - 1) * 99 / 100]);
    (lo, hi.max(lo + 1.0))
}

/// The usual steepness of the ground, metres per metre: the 90th percentile of the slopes between
/// samples, leaving out the walls where the ground data ends. 0 for level ground.
fn typical_slope((h, w, ht): (&[f32], usize, usize), (mw, mh): (f32, f32)) -> f32 {
    if w < 3 || ht < 3 {
        return 0.0;
    }
    let (dx, dy) = (mw / (w - 1) as f32, mh / (ht - 1) as f32);
    let step = ((w * ht / 250_000) as f32).sqrt().ceil().max(1.0) as usize;
    let mut s = Vec::new();
    for y in (1..ht - 1).step_by(step) {
        for x in (1..w - 1).step_by(step) {
            let gx = (h[y * w + x + 1] - h[y * w + x - 1]) / (2.0 * dx);
            let gy = (h[(y + 1) * w + x] - h[(y - 1) * w + x]) / (2.0 * dy);
            let g = gx.hypot(gy);
            if g.is_finite() && g < WALL {
                s.push(g);
            }
        }
    }
    if s.is_empty() {
        return 0.0;
    }
    s.sort_by(|a, b| a.total_cmp(b));
    s[(s.len() - 1) * 9 / 10]
}

/// Slope (metres per metre) from which ground is taken for the wall where the data ends.
const WALL: f32 = 7.0;
/// Steepening a flat map stops where its usual slope (`typical_slope`) reaches this, about 31 degrees:
/// past it the shading of rough ground is mostly noise, and mountains would shade to their limits.
const TYPICAL: f32 = 0.6;
/// How far shading may darken and lighten the ground.
const DARKEST: f32 = 0.5;
const LIGHTEST: f32 = 1.13;

/// How much to darken or lighten the ground for a `lit` value (1 = flat). Gentle slopes move it by
/// `relief` per unit of `lit`, as before; steeper ones ease into the limits instead of being cut off at
/// them, so steep or rough ground doesn't break up into flat black and white patches.
fn shade(lit: f32, relief: f32) -> f32 {
    let x = (lit - 1.0) * relief;
    let lim = if x < 0.0 { DARKEST - 1.0 } else { LIGHTEST - 1.0 };
    // lim * (1 - e^(-x/lim)): slope 1 at 0, and never past lim
    1.0 + lim * (1.0 - (-x / lim).exp())
}

/// Catmull-Rom through the four samples around a point: smooth slopes that still pass through every
/// stored height.
fn cubic(p: [f32; 4], t: f32) -> f32 {
    p[1] + 0.5 * t * (p[2] - p[0] + t * (2.0 * p[0] - 5.0 * p[1] + 4.0 * p[2] - p[3] + t * (3.0 * (p[1] - p[2]) + p[3] - p[0])))
}

/// Height at a fractional place (0..1) on the map.
pub fn height_at(h: (&[f32], usize, usize), u: f32, v: f32) -> f32 {
    let (d, w, hh) = h;
    let fx = (u * (w - 1) as f32).clamp(0.0, (w - 1) as f32);
    let fy = (v * (hh - 1) as f32).clamp(0.0, (hh - 1) as f32);
    let (x, y) = (fx as isize, fy as isize);
    let (tx, ty) = (fx - x as f32, fy - y as f32);
    let at = |i: isize, j: isize| d[j.clamp(0, hh as isize - 1) as usize * w + i.clamp(0, w as isize - 1) as usize];
    let row = |j: isize| cubic([at(x - 1, j), at(x, j), at(x + 1, j), at(x + 2, j)], tx);
    cubic([row(y - 1), row(y), row(y + 1), row(y + 2)], ty)
}

/// A picture sampled at a fractional place, pixel centres at half steps.
pub(crate) fn picture_at(p: (&[u8], usize, usize), u: f32, v: f32) -> Rgb {
    let (d, w, h) = p;
    let fx = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
    let fy = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let (x, y) = (fx as usize, fy as usize);
    let (x1, y1) = ((x + 1).min(w - 1), (y + 1).min(h - 1));
    let (tx, ty) = (fx - x as f32, fy - y as f32);
    let at = |x: usize, y: usize, k: usize| d[(y * w + x) * 4 + k] as f32;
    std::array::from_fn(|k| {
        let a = at(x, y, k) * (1.0 - tx) + at(x1, y, k) * tx;
        let b = at(x, y1, k) * (1.0 - tx) + at(x1, y1, k) * tx;
        (a * (1.0 - ty) + b * ty) / 255.0
    })
}

/// The picture's own tone: its middle lightness and how far its light and dark parts lie from it.
struct Tone {
    mid: f32,
    dev: f32,
    /// The usual ground's colour, less its lightness.
    tint: Rgb,
}

/// `water` is left out, or an island would take its colours from the sea.
fn tone(p: (&[u8], usize, usize), water: Option<(&[bool], usize)>) -> Tone {
    let step = (p.1 * p.2 / 200_000).max(1);
    let dry = |i: usize| water.is_none_or(|(m, n)| !m[i / p.1 * n / p.2 * n + i % p.1 * n / p.1]);
    let some: Vec<Rgb> = (0..p.1 * p.2)
        .step_by(step)
        .filter(|i| dry(*i))
        .map(|i| std::array::from_fn(|k| p.0[i * 4 + k] as f32 / 255.0))
        .filter(|c| luma(*c) > 0.03)
        .collect();
    if some.is_empty() {
        return Tone { mid: 0.5, dev: 0.2, tint: [0.0; 3] };
    }
    let mut l: Vec<f32> = some.iter().map(|c| luma(*c)).collect();
    let tint = std::array::from_fn(|k| some.iter().zip(&l).map(|(c, l)| c[k] - l).sum::<f32>() / l.len() as f32);
    l.sort_by(|a, b| a.total_cmp(b));
    let q = |f: f32| l[((l.len() - 1) as f32 * f) as usize];
    Tone { mid: q(0.5).max(0.05), dev: ((q(0.9) - q(0.1)) * 0.5).max(0.03), tint }
}

/// Where the water is, sharper than the coarse classification. Round each coarse shoreline the
/// picture has a typical water colour and a typical land colour; a pixel goes with the nearer one.
struct Shore {
    res: usize,
    /// Water share of each cell's surroundings (0 = none near, 1 = open water).
    share: Vec<f32>,
    wet: Vec<Rgb>,
    dry: Vec<Rgb>,
}

impl Shore {
    fn new((mask, n): (&[bool], usize), p: (&[u8], usize, usize)) -> Option<Shore> {
        let water: Vec<f32> = mask.iter().map(|w| *w as u8 as f32).collect();
        if !water.iter().any(|w| *w > 0.0) {
            return None;
        }
        let mut tmp = Vec::new();
        let mut share = water.clone();
        // the true shore is within a pixel or two of the grid's
        box_blur(&mut share, n, n, 2, &mut tmp);
        // cells well inside and well outside the water give the two colours
        let mut inner = water.clone();
        box_blur(&mut inner, n, n, 1, &mut tmp);
        let cell = |i: usize| picture_at(p, ((i % n) as f32 + 0.5) / n as f32, ((i / n) as f32 + 0.5) / n as f32);
        let colours: Vec<Rgb> = (0..n * n).into_par_iter().map(cell).collect();
        let mean = |pick: &dyn Fn(usize) -> f32, tmp: &mut Vec<f32>| -> Vec<Rgb> {
            let mut wsum: Vec<f32> = (0..n * n).map(pick).collect();
            let mut ch: Vec<Vec<f32>> = (0..3).map(|k| (0..n * n).map(|i| colours[i][k] * wsum[i]).collect()).collect();
            box_blur(&mut wsum, n, n, 10, tmp);
            for c in &mut ch {
                box_blur(c, n, n, 10, tmp);
            }
            (0..n * n).map(|i| if wsum[i] > 1e-3 { std::array::from_fn(|k| ch[k][i] / wsum[i]) } else { colours[i] }).collect()
        };
        let wet = mean(&|i| if inner[i] > 0.8 { 1.0 } else { water[i] * 0.05 }, &mut tmp);
        let dry = mean(&|i| (inner[i] < 0.05) as u8 as f32, &mut tmp);
        Some(Shore { res: n, share, wet, dry })
    }

    /// How sure it is water, 0..1, for a pixel of colour `c`.
    fn at(&self, u: f32, v: f32, c: Rgb) -> f32 {
        let n = self.res;
        let fx = (u * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
        let fy = (v * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
        let (x, y) = (fx as usize, fy as usize);
        let (x1, y1) = ((x + 1).min(n - 1), (y + 1).min(n - 1));
        let (tx, ty) = (fx - x as f32, fy - y as f32);
        let q = [(y * n + x, (1.0 - tx) * (1.0 - ty)), (y * n + x1, tx * (1.0 - ty)), (y1 * n + x, (1.0 - tx) * ty), (y1 * n + x1, tx * ty)];
        let share: f32 = q.iter().map(|(i, w)| self.share[*i] * w).sum();
        if share <= 0.02 || share >= 0.98 {
            return (share > 0.5) as u8 as f32;
        }
        let near = |v: &[Rgb]| -> Rgb { std::array::from_fn(|k| q.iter().map(|(i, w)| v[*i][k] * w).sum()) };
        let (wet, dry) = (near(&self.wet), near(&self.dry));
        let d2 = |a: Rgb, b: Rgb| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>();
        let apart = d2(wet, dry);
        // -1 = land colour .. 1 = water colour
        let by_colour = ((d2(c, dry) - d2(c, wet)) / apart.max(1e-5)).clamp(-1.0, 1.0);
        // where the two hardly differ, the coarse shape decides
        let trust = smoothstep(0.0004, 0.006, apart);
        let s = by_colour * trust + (share * 2.0 - 1.0) * (1.35 - trust);
        smoothstep(-0.12, 0.12, s)
    }
}

/// Indices of the things that touch each tile.
fn bucket(n: usize, nx: usize, ny: usize, ext: impl Fn(usize) -> [f32; 4]) -> Vec<Vec<u32>> {
    let mut out = vec![Vec::new(); nx * ny];
    let t = |v: f32, n: usize| (v / TILE as f32).floor().clamp(0.0, (n - 1) as f32) as usize;
    let m = PAD as f32;
    for i in 0..n {
        let [x0, y0, x1, y1] = ext(i);
        // broken entries (a stray NaN in the game's data) are left out
        if !(x0 + y0 + x1 + y1).is_finite() || x1 < -m || y1 < -m || x0 > (nx * TILE) as f32 + m || y0 > (ny * TILE) as f32 + m {
            continue;
        }
        for ty in t(y0 - m, ny)..=t(y1 + m, ny) {
            for tx in t(x0 - m, nx)..=t(x1 + m, nx) {
                out[ty * nx + tx].push(i as u32);
            }
        }
    }
    out
}

/// Distance from a point to a line piece.
fn to_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l = dx * dx + dy * dy;
    let t = if l > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l).clamp(0.0, 1.0) } else { 0.0 };
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}

/// Widest a wall or fence can be, metres: a roof triangle narrower than this across (its shortest
/// height) is a thin prop, not a building footprint. Compound walls come as slivers about a metre wide.
const THIN_PROP: f32 = 2.0;

/// Whether a building triangle is a thin linear prop (a wall or barrier) rather than part of a roof:
/// its shortest altitude, twice its area over its longest edge, is under `THIN_PROP` and it is long
/// enough to be a line, not a speck.
fn is_thin_prop(t: &[[f32; 2]; 3]) -> bool {
    let e = |a: usize, b: usize| (t[a][0] - t[b][0]).hypot(t[a][1] - t[b][1]);
    let longest = e(0, 1).max(e(1, 2)).max(e(2, 0));
    let area2 = ((t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1])).abs();
    longest >= THIN_PROP * 2.0 && area2 / longest < THIN_PROP
}

/// Fill a triangle on a point grid.
fn fill(bits: &mut [bool], w: usize, h: usize, t: [[f32; 2]; 3]) {
    let y0 = t.iter().map(|p| p[1]).fold(f32::MAX, f32::min).max(0.0).ceil() as usize;
    let y1 = t.iter().map(|p| p[1]).fold(f32::MIN, f32::max).min(h as f32 - 1.0);
    let mut y = y0;
    while y as f32 <= y1 {
        let fy = y as f32;
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            if (a[1] <= fy) != (b[1] <= fy) {
                let x = a[0] + (fy - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
                lo = lo.min(x);
                hi = hi.max(x);
            }
        }
        if hi >= 0.0 && lo <= hi {
            let (x0, x1) = (lo.max(0.0).ceil() as usize, hi.min(w as f32 - 1.0));
            let mut x = x0;
            while x as f32 <= x1 {
                bits[y * w + x] = true;
                x += 1;
            }
        }
        y += 1;
    }
}

/// Size of the picture `render` draws for a map: `side` pixels along its longer edge.
pub fn size(scene: &Scene, side: usize) -> (usize, usize) {
    let k = side as f32 / scene.width.max(scene.height);
    (((scene.width * k).round() as usize).max(1), ((scene.height * k).round() as usize).max(1))
}

/// Draw the map, RGBA8, `side` pixels along its longer edge.
pub fn render(scene: &Scene, side: usize, theme: &Theme) -> (Vec<u8>, usize, usize) {
    let (pw, ph) = size(scene, side);
    let k = pw as f32 / scene.width; // pixels per metre
    let (nx, ny) = (pw.div_ceil(TILE), ph.div_ceil(TILE));
    let bounds = PlayableBorder::new(scene.border, 60.0);

    let trees = bucket(scene.trees.len(), nx, ny, |i| {
        let [x, y, r] = scene.trees[i];
        if !bounds.contains(x, y) {
            return [f32::NAN; 4];
        }
        [(x - r) * k, (y - r) * k, (x + r) * k, (y + r) * k]
    });
    let buildings = bucket(scene.buildings.len(), nx, ny, |i| {
        let t = &scene.buildings[i];
        let lx = t[0][0].min(t[1][0]).min(t[2][0]);
        let ly = t[0][1].min(t[1][1]).min(t[2][1]);
        let hx = t[0][0].max(t[1][0]).max(t[2][0]);
        let hy = t[0][1].max(t[1][1]).max(t[2][1]);
        if !bounds.intersects_aabb(lx, ly, hx, hy) {
            return [f32::NAN; 4];
        }
        [lx * k, ly * k, hx * k, hy * k]
    });
    let pieces: Vec<([f32; 2], [f32; 2], f32, RoadKind)> = scene
        .roads
        .iter()
        .flat_map(|r| {
            let kind = if r.main && r.kind == RoadKind::Secondary { RoadKind::Highway } else { r.kind };
            r.points.windows(2).filter_map(move |p| {
                let lx = p[0].0.min(p[1].0);
                let ly = p[0].1.min(p[1].1);
                let hx = p[0].0.max(p[1].0);
                let hy = p[0].1.max(p[1].1);
                if !bounds.intersects_aabb(lx, ly, hx, hy) {
                    return None;
                }
                Some(([p[0].0 * k, p[0].1 * k], [p[1].0 * k, p[1].1 * k], (r.width * 0.5 * k).max(0.9), kind))
            })
        })
        .collect();
    let roads = bucket(pieces.len(), nx, ny, |i| {
        let (a, b, r, _) = pieces[i];
        let r = r + PAINT * k;
        [a[0].min(b[0]) - r, a[1].min(b[1]) - r, a[0].max(b[0]) + r, a[1].max(b[1]) + r]
    });
    let paved_px: Vec<Vec<[f32; 2]>> = scene
        .paved
        .iter()
        .filter(|poly| {
            if !bounds.is_active() {
                return true;
            }
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for &(x, y) in *poly {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
            bounds.intersects_aabb(x0, y0, x1, y1)
        })
        .map(|poly| poly.iter().map(|p| [p.0 * k, p.1 * k]).collect())
        .collect();
    let paved = bucket(paved_px.len(), nx, ny, |i| {
        let poly = &paved_px[i];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &[x, y] in poly {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        [x0, y0, x1, y1]
    });

    // share of the ground under crowns, smoothed: where it is high the ground is drawn as woods
    let (cw, ch) = ((scene.width / CELL).ceil() as usize + 1, (scene.height / CELL).ceil() as usize + 1);
    let mut woods = vec![0f32; if scene.trees.is_empty() { 0 } else { cw * ch }];
    if !woods.is_empty() {
        for [x, y, r] in scene.trees {
            if !bounds.contains(*x, *y) {
                continue;
            }
            let (i, j) = ((x / CELL) as usize, (y / CELL) as usize);
            if *x >= 0.0 && *y >= 0.0 && i < cw && j < ch {
                woods[j * cw + i] += std::f32::consts::PI * r * r / (CELL * CELL);
            }
        }
        let mut tmp = Vec::new();
        box_blur(&mut woods, cw, ch, 3, &mut tmp);
        box_blur(&mut woods, cw, ch, 2, &mut tmp);
    }
    // the ground, calmed once for the whole map: lone spikes out, then smoothed over about a picture
    // pixel, so detail finer than the picture doesn't alias into speckle when sampled once a pixel
    let calmed = scene.heights.filter(|(v, w, ht)| *w >= 2 && *ht >= 2 && v.len() >= w * ht).map(|(v, w, ht)| {
        // two box blurs of radius r spread a sample over about r samples either way (one standard
        // deviation): about a pixel
        let per_px = (w as f32 / pw as f32).max(ht as f32 / ph as f32);
        let r = (per_px.round() as usize).max(1);
        (calm(v, w, ht, r, 2), w, ht)
    });
    let heights = calmed.as_ref().map(|(v, w, ht)| (v.as_slice(), *w, *ht));
    let (lo, hi) = height_span(heights.iter().flat_map(|h| h.0.iter().step_by(7).copied()));
    let range = hi - lo;
    let ramp_span = theme.ramp.zip(heights).map(|(_, h)| ramp_range(h, scene.water, scene.playable, (scene.width, scene.height)));
    // flat maps get their slopes steepened, so the lie of the land still shows; but not past a usual
    // slope of `TYPICAL`, where rough ground would show its noise and steep ground shade to its limits
    let mut steep = (220.0 / range).clamp(1.3, 3.5);
    if let Some(h) = heights {
        let t = typical_slope(h, (scene.width, scene.height));
        if t > 0.0 {
            steep = steep.min(TYPICAL / t).max(0.5);
        }
    }
    let tone = scene.picture.map(|p| tone(p, scene.water));
    let shore = scene.picture.zip(scene.water).and_then(|(p, m)| Shore::new(m, p));

    let tiles: Vec<(usize, Vec<u8>)> = (0..nx * ny)
        .into_par_iter()
        .map(|ti| {
            let (ox, oy) = ((ti % nx * TILE) as isize - PAD as isize, (ti / nx * TILE) as isize - PAD as isize);
            let n = TILE + 2 * PAD;
            // centre of a tile pixel, in picture pixels
            let at = |i: usize| ((ox + (i % n) as isize) as f32 + 0.5, (oy + (i / n) as isize) as f32 + 0.5);
            let uv = |i: usize| {
                let (x, y) = at(i);
                (x / pw as f32, y / ph as f32)
            };
            let mut tmp = Vec::new();
            let mut px: Vec<Rgb> = vec![[theme.ground; 3]; n * n];
            let mut wet = vec![0f32; n * n];
            // pixels to the edge of the nearest road by kind: [Minor, Secondary, Highway]
            let empty_road = || vec![f32::MAX; if roads[ti].is_empty() { 0 } else { n * n }];
            let mut to_road = [empty_road(), empty_road(), empty_road()];
            let mut rail_ink = vec![0f32; if roads[ti].is_empty() { 0 } else { n * n }];
            let tie_step = (6.0 * k).max(4.0);
            let tie_half = (0.9 * k).max(0.65);
            for &r in &roads[ti] {
                let (a, b, half, kind) = pieces[r as usize];
                let lim = |v: f32, o: isize| (v - o as f32).clamp(0.0, n as f32) as usize;
                if kind == RoadKind::Railroad {
                    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                    let slen = dx.hypot(dy).max(1e-6);
                    let (ux, uy) = (dx / slen, dy / slen);
                    let m = half * 1.4 + 2.0;
                    for j in lim(a[1].min(b[1]) - m, oy)..lim(a[1].max(b[1]) + m + 1.0, oy) {
                        for i in lim(a[0].min(b[0]) - m, ox)..lim(a[0].max(b[0]) + m + 1.0, ox) {
                            let q = j * n + i;
                            let (x, y) = at(q);
                            let d = to_segment([x, y], a, b);
                            let rail_line = ((half * 0.45).max(0.65) + 0.5 - d).clamp(0.0, 1.0);
                            let along = (x - a[0]) * ux + (y - a[1]) * uy;
                            let tie_pos = (along.rem_euclid(tie_step) - tie_step * 0.5).abs();
                            let tie = if d <= (half * 1.25).max(1.8) && along >= -tie_half && along <= slen + tie_half {
                                (tie_half + 0.4 - tie_pos).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            rail_ink[q] = rail_ink[q].max(rail_line.max(tie * 0.9));
                        }
                    }
                    continue;
                }
                let idx = match kind {
                    RoadKind::Minor => 0,
                    RoadKind::Secondary => 1,
                    RoadKind::Highway => 2,
                    RoadKind::Railroad => unreachable!(),
                };
                let m = half + PAINT * k;
                let d = &mut to_road[idx];
                for j in lim(a[1].min(b[1]) - m, oy)..lim(a[1].max(b[1]) + m + 1.0, oy) {
                    for i in lim(a[0].min(b[0]) - m, ox)..lim(a[0].max(b[0]) + m + 1.0, ox) {
                        let q = j * n + i;
                        let (x, y) = at(q);
                        d[q] = d[q].min(to_segment([x, y], a, b) - half);
                    }
                }
            }

            // the ground, from the real picture: a guided filter (He et al.) evens out grass and gravel
            // but keeps the edges of fields, tracks and yards where they are
            if let (Some(p), Some(tone)) = (scene.picture, &tone) {
                let src: Vec<Rgb> = (0..n * n).map(|i| { let (u, v) = uv(i); picture_at(p, u, v) }).collect();
                let l: Vec<f32> = src.iter().map(|c| luma(*c)).collect();
                let r = (2.5 * k).round().clamp(2.0, 5.0) as usize;
                let eps = (tone.dev * 0.8).powi(2);
                let mut blur = |mut v: Vec<f32>| { box_blur(&mut v, n, n, r, &mut tmp); v };
                let ml = blur(l.clone());
                let mll = blur(l.iter().map(|l| l * l).collect());
                let mut smooth = vec![[0f32; 3]; n * n];
                for c in 0..3 {
                    let mc = blur(src.iter().map(|p| p[c]).collect());
                    let mlc = blur(src.iter().zip(&l).map(|(p, l)| p[c] * l).collect());
                    let a: Vec<f32> = (0..n * n).map(|i| (mlc[i] - ml[i] * mc[i]) / ((mll[i] - ml[i] * ml[i]).max(0.0) + eps)).collect();
                    let b: Vec<f32> = (0..n * n).map(|i| mc[i] - a[i] * ml[i]).collect();
                    let (a, b) = (blur(a), blur(b));
                    for i in 0..n * n {
                        smooth[i][c] = a[i] * l[i] + b[i];
                    }
                }
                for i in 0..n * n {
                    let y = luma(smooth[i]);
                    let d = ((y - tone.mid) / tone.dev).clamp(-1.6, 1.6);
                    // a tree's shadow is dark, not blue: only ground of ordinary lightness shows its full colour
                    let keep = theme.chroma * 0.5 / y.max(tone.mid);
                    px[i] = std::array::from_fn(|c| (theme.ground + d * theme.spread + ((smooth[i][c] - y) * keep).clamp(-0.2, 0.2)).clamp(0.0, 1.0));
                    if !roads[ti].is_empty() {
                        let near = [RoadKind::Minor, RoadKind::Secondary, RoadKind::Highway]
                            .iter()
                            .enumerate()
                            .map(|(c, kind)| 1.0 - smoothstep(paint_for(*kind) * 0.45, paint_for(*kind), to_road[c][i] / k))
                            .fold(0.0f32, f32::max);
                        let plain = std::array::from_fn(|c| theme.ground + tone.tint[c] * theme.chroma * 0.5 / tone.mid);
                        mix(&mut px[i], plain, near);
                    }
                    if let Some(s) = &shore {
                        let (u, v) = uv(i);
                        wet[i] = s.at(u, v, smooth[i]);
                    }
                }
                if shore.is_some() {
                    box_blur(&mut wet, n, n, 1, &mut tmp);
                }
            }

            // woods and single crowns
            if !woods.is_empty() {
                for i in 0..n * n {
                    let (x, y) = at(i);
                    let (fx, fy) = ((x / k / CELL - 0.5).clamp(0.0, cw as f32 - 1.001), (y / k / CELL - 0.5).clamp(0.0, ch as f32 - 1.001));
                    let (gx, gy) = (fx as usize, fy as usize);
                    let (tx, ty) = (fx - gx as f32, fy - gy as f32);
                    let g = gy * cw + gx;
                    let d = (woods[g] * (1.0 - tx) + woods[g + 1] * tx) * (1.0 - ty) + (woods[g + cw] * (1.0 - tx) + woods[g + cw + 1] * tx) * ty;
                    // no woods over water: a riverbank's crowns leave no green halo round the shore
                    mix(&mut px[i], theme.forest, smoothstep(0.12, 0.4, d) * 0.85 * (1.0 - wet[i]).clamp(0.0, 1.0));
                }
                for &t in &trees[ti] {
                    let [x, y, r] = scene.trees[t as usize];
                    let (cx, cy, r) = (x * k - ox as f32, y * k - oy as f32, (r * k).max(0.7));
                    let (x0, y0) = ((cx - r - 1.0).max(0.0) as usize, (cy - r - 1.0).max(0.0) as usize);
                    let (x1, y1) = ((cx + r + 1.0).min(n as f32) as usize, (cy + r + 1.0).min(n as f32) as usize);
                    for j in y0..y1 {
                        for i in x0..x1 {
                            let (dx, dy) = (i as f32 + 0.5 - cx, j as f32 + 0.5 - cy);
                            let d = dx.hypot(dy);
                            // lit from the north-west, like the relief
                            let lit = 1.0 - 0.16 * ((dx + dy) / (r * 1.4)).clamp(-1.0, 1.0);
                            mix(&mut px[j * n + i], theme.tree.map(|c| c * lit), (r + 0.5 - d).clamp(0.0, 1.0) * 0.8 * (1.0 - wet[j * n + i]).clamp(0.0, 1.0));
                        }
                    }
                }
            }

            if let Some(hs) = heights {
                let mut h: Vec<f32> = (0..n * n).map(|i| { let (u, v) = uv(i); height_at(hs, u, v) }).collect();
                box_blur(&mut h, n, n, 1, &mut tmp);
                let slope = |h: &[f32], i: usize| {
                    let (x, y) = (i % n, i / n);
                    let (l, r) = (x.saturating_sub(1), (x + 1).min(n - 1));
                    let (u, d) = (y.saturating_sub(1), (y + 1).min(n - 1));
                    ((h[y * n + r] - h[y * n + l]) / (r - l) as f32, (h[d * n + x] - h[u * n + x]) / (d - u) as f32)
                };
                if let (Some(r), Some((a, b))) = (&theme.ramp, ramp_span) {
                    for i in 0..n * n {
                        px[i] = ramp_colour(r, (h[i] - a) / (b - a));
                    }
                }
                for i in 0..n * n {
                    let (gx, gy) = slope(&h, i);
                    let (gx, gy) = (gx * k * steep, gy * k * steep);
                    // light from the north-west at 45 degrees; flat ground keeps its colour
                    let lit = ((gx + gy) * 0.5 + 0.7071) / (gx * gx + gy * gy + 1.0).sqrt() / 0.7071;
                    // where the ground data ends it drops like a wall, which is no hillside
                    let wall = smoothstep(WALL, 10.0, gx.hypot(gy) / steep);
                    let f = 1.0 + (shade(lit, theme.relief) - 1.0) * (1.0 - wall);
                    px[i] = px[i].map(|c| c * (f + (1.0 - f) * wet[i]));
                    // slopes past what infantry can cross: hachures, ticks down the slope over a tint
                    if scene.slope_limit > 0.0 {
                        let raw = gx.hypot(gy) / steep;
                        let cliff = smoothstep(scene.slope_limit, scene.slope_limit * 1.25, raw) * (1.0 - wall) * (1.0 - wet[i]);
                        if cliff > 0.0 {
                            let (x, y) = (ox + (i % n) as isize, oy + (i / n) as isize);
                            let tick = if (x + y).rem_euclid(4) < 2 { 0.55 } else { 0.2 };
                            mix(&mut px[i], theme.contour, cliff * tick);
                        }
                    }
                }
            }

            if shore.is_some() {
                for i in 0..n * n {
                    let w = wet[i];
                    mix(&mut px[i], theme.water, smoothstep(0.35, 0.65, w));
                    mix(&mut px[i], theme.shore, (1.0 - (w - 0.5).abs() * 3.0).clamp(0.0, 1.0) * 0.9);
                }
            }

            if !paved[ti].is_empty() {
                for &pi in &paved[ti] {
                    let poly = &paved_px[pi as usize];
                    if poly.len() < 3 {
                        continue;
                    }
                    let y0 = poly.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
                    let y1 = poly.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
                    let j0 = (y0 - oy as f32).floor().clamp(0.0, n as f32) as usize;
                    let j1 = (y1 - oy as f32).ceil().clamp(0.0, n as f32) as usize;
                    for j in j0..j1 {
                        let fy = oy as f32 + j as f32 + 0.5;
                        let mut xs = Vec::new();
                        for e in 0..poly.len() {
                            let (a, b) = (poly[e], poly[(e + 1) % poly.len()]);
                            if (a[1] <= fy) != (b[1] <= fy) {
                                xs.push(a[0] + (fy - a[1]) / (b[1] - a[1]) * (b[0] - a[0]));
                            }
                        }
                        xs.sort_by(|a, b| a.total_cmp(b));
                        for pair in xs.chunks_exact(2) {
                            let i0 = (pair[0] - ox as f32).ceil().clamp(0.0, n as f32) as usize;
                            let i1 = (pair[1] - ox as f32).floor().clamp(0.0, n as f32) as usize;
                            for i in i0..i1 {
                                mix(&mut px[j * n + i], theme.paved, 0.85);
                            }
                        }
                    }
                }
            }

            if !roads[ti].is_empty() {
                let [minor, sec, hwy] = &to_road;
                for i in 0..n * n {
                    if rail_ink[i] > 0.0 {
                        mix(&mut px[i], theme.rail, rail_ink[i]);
                    }
                    let any_road = minor[i].min(sec[i]).min(hwy[i]);
                    // a bridge: over water the deck is edged by dark parapets
                    let over = smoothstep(0.35, 0.65, wet[i]);
                    if over > 0.0 {
                        mix(&mut px[i], theme.outline, (2.2 - any_road).clamp(0.0, 1.0) * over);
                    }
                    mix(&mut px[i], theme.casing, (1.5 - any_road).clamp(0.0, 1.0) * (1.0 - over));
                    mix(&mut px[i], theme.minor_road, (0.5 - minor[i]).clamp(0.0, 1.0));
                    mix(&mut px[i], theme.road, (0.5 - sec[i]).clamp(0.0, 1.0));
                    mix(&mut px[i], theme.main_road, (0.5 - hwy[i]).clamp(0.0, 1.0));
                }
            }

            if !buildings[ti].is_empty() {
                let m = n * SUB;
                let mut bits = vec![false; m * m];
                let mut wall_bits = vec![false; m * m];
                let mut any_wall = false;
                let s = SUB as f32;
                for &b in &buildings[ti] {
                    let tri = &scene.buildings[b as usize];
                    let t = tri.map(|[x, y]| [(x * k - ox as f32) * s - 0.5, (y * k - oy as f32) * s - 0.5]);
                    // thin props (compound walls, fences) stay out of the blurred footprints
                    if is_thin_prop(tri) {
                        any_wall = true;
                        fill(&mut wall_bits, m, m, t);
                    } else {
                        fill(&mut bits, m, m, t);
                    }
                }
                let mut cover = vec![0f32; n * n];
                for (i, _) in bits.iter().enumerate().filter(|b| *b.1) {
                    cover[i / m / SUB * n + i % m / SUB] += 1.0 / (SUB * SUB) as f32;
                }
                let mut edge = cover.clone();
                box_blur(&mut edge, n, n, 1, &mut tmp);
                for i in 0..n * n {
                    mix(&mut px[i], theme.outline, (edge[i] * 2.2).min(1.0));
                    // a pixel ringed by building is roof; the rest is its outline
                    mix(&mut px[i], theme.building, smoothstep(0.7, 1.0, edge[i]));
                }
                if any_wall {
                    // walls are drawn as crisp dark lines: coverage straight to the outline, no blur
                    let mut wall = vec![0f32; n * n];
                    for (i, _) in wall_bits.iter().enumerate().filter(|b| *b.1) {
                        wall[i / m / SUB * n + i % m / SUB] += 1.0 / (SUB * SUB) as f32;
                    }
                    for i in 0..n * n {
                        if wall[i] > 0.0 {
                            mix(&mut px[i], theme.outline, (wall[i] * 3.0).min(1.0));
                        }
                    }
                }
            }

            // outside the playable area the game's own picture shows
            if let (Some(_), Some([x0, y0, x1, y1]), Some(p)) = (&theme.ramp, scene.playable, scene.picture) {
                for i in 0..n * n {
                    let (x, y) = at(i);
                    let (wx, wy) = (x / k, y / k);
                    if wx < x0 || wx > x1 || wy < y0 || wy > y1 {
                        px[i] = picture_at(p, x / pw as f32, y / ph as f32);
                    }
                }
            }

            let (tw, th) = (TILE.min(pw - ti % nx * TILE), TILE.min(ph - ti / nx * TILE));
            let mut out = Vec::with_capacity(tw * th * 4);
            for y in 0..th {
                for c in &px[(y + PAD) * n + PAD..][..tw] {
                    out.extend(c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8));
                    out.push(255);
                }
            }
            (ti, out)
        })
        .collect();
    let mut img = vec![0u8; pw * ph * 4];
    for (ti, t) in tiles {
        let (x0, y0) = (ti % nx * TILE, ti / nx * TILE);
        let row = TILE.min(pw - x0) * 4;
        for (j, r) in t.chunks_exact(row).enumerate() {
            let o = ((y0 + j) * pw + x0) * 4;
            img[o..o + row].copy_from_slice(r);
        }
    }
    (img, pw, ph)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(img: &(Vec<u8>, usize, usize), x: usize, y: usize) -> [u8; 3] {
        let i = (y * img.1 + x) * 4;
        [img.0[i], img.0[i + 1], img.0[i + 2]]
    }

    #[test]
    fn heights_pass_through_their_samples() {
        let h: Vec<f32> = (0..20).map(|i| ((i * 37) % 11) as f32).collect();
        for j in 0..4 {
            for i in 0..5 {
                let v = height_at((&h, 5, 4), i as f32 / 4.0, j as f32 / 3.0);
                assert!((v - h[j * 5 + i]).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn blur_keeps_a_flat_field_flat() {
        for (w, h) in [(9, 7), (3, 2)] {
            let mut v = vec![2.0; w * h];
            box_blur(&mut v, w, h, 4, &mut Vec::new());
            assert!(v.iter().all(|v| (v - 2.0).abs() < 1e-4), "{v:?}");
        }
    }

    #[test]
    fn buildings_and_roads_land_where_they_are() {
        // a 40 x 20 m block with its corner at (300, 500), across a tile border, and a road along y = 100
        let b = [[[300.0, 500.0], [340.0, 500.0], [340.0, 520.0]], [[300.0, 500.0], [340.0, 520.0], [300.0, 520.0]]];
        let roads = [Road { points: vec![(0.0, 100.0), (1000.0, 100.0)], width: 6.0, main: false, kind: RoadKind::Secondary }];
        let s = Scene { width: 1000.0, height: 1000.0, buildings: &b, roads: &roads, ..Default::default() };
        let img = render(&s, 1000, &DAY);
        assert_eq!((img.1, img.2), (1000, 1000));
        let dark = |x, y| px(&img, x, y)[0] < 120;
        assert!(dark(302, 502) && dark(338, 518) && dark(320, 510));
        assert!(!dark(296, 510) && !dark(344, 510) && !dark(320, 496) && !dark(320, 524));
        assert_eq!(px(&img, 512, 100), [255, 255, 255]);
        assert!(px(&img, 512, 96)[0] < 200 && px(&img, 512, 90)[0] == px(&img, 512, 50)[0]);
    }

    #[test]
    fn red_lines_are_main_roads() {
        let n = 200;
        let pic: Vec<u8> = (0..n * n).flat_map(|i| if i / n / 10 == 5 { [230, 110, 95, 255] } else if i / n / 10 == 10 { [235, 225, 200, 255] } else { [120, 100, 75, 255] }).collect();
        let line = |y: f32| vec![(10.0, y), (90.0, y), (180.0, y)];
        let r = roads(&[line(55.0), line(105.0), vec![(1.0, 1.0)]], Some((&pic, n, n)), 200.0, 200.0);
        assert_eq!(r.iter().map(|r| r.main).collect::<Vec<_>>(), [true, false]);
        assert!(!roads(&[line(55.0)], None, 200.0, 200.0)[0].main);
    }

    #[test]
    fn contours_follow_the_height() {
        // a plane rising 100 m west to east over 1000 m: a 5 m line every 50 m, every 5th heavier
        let h: Vec<f32> = (0..101 * 101).map(|i| (i % 101) as f32).collect();
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&h, 101, 101)), ..Default::default() };
        assert_eq!(contour_step(100.0), 5.0);
        let c = contour_lines(&s);
        assert!(!c.minor.is_empty() && !c.major.is_empty());
        for l in c.minor.iter().chain(&c.major) {
            assert!((l[0] - l[2]).abs() < 0.01, "not vertical: {l:?}");
            let r = (l[0] / 50.0).fract();
            assert!(r < 0.02 || r > 0.98, "off a 5 m level: {l:?}");
        }
        assert!(c.major.iter().all(|l| ((l[0] / 250.0).round() * 250.0 - l[0]).abs() < 1.0));
        assert!(c.major.iter().any(|l| (l[0] - 250.0).abs() < 1.0));
        assert!(!c.minor.iter().any(|l| (l[0] - 250.0).abs() < 1.0));
        assert!(c.minor.iter().any(|l| (l[0] - 300.0).abs() < 1.0));
    }

    #[test]
    fn rendering_draws_no_contour_lines() {
        let h: Vec<f32> = (0..101 * 101).map(|i| (i % 101) as f32).collect();
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&h, 101, 101)), ..Default::default() };
        let img = render(&s, 1000, &DAY);
        let row: Vec<u8> = (0..1000).map(|x| px(&img, x, 400)[2]).collect();
        assert_eq!(row[150], row[170]);
        assert_eq!(row[500], row[520]);
    }

    #[test]
    fn contours_skip_water_flat_ground_and_walls() {
        let h: Vec<f32> = (0..101 * 101).map(|i| (i % 101) as f32).collect();
        let wet = vec![true; 16];
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&h, 101, 101)), water: Some((&wet, 4)), ..Default::default() };
        assert_eq!(contour_lines(&s), Contours::default());
        let flat = vec![3.0; 101 * 101];
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&flat, 101, 101)), ..Default::default() };
        assert_eq!(contour_lines(&s), Contours::default());
        // a 500 m cliff in one cell is the edge of the data, not a slope
        let wall: Vec<f32> = (0..101 * 101).map(|i| if i % 101 < 50 { 0.0 } else { 500.0 }).collect();
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&wall, 101, 101)), ..Default::default() };
        assert_eq!(contour_lines(&s), Contours::default());
        assert_eq!(contour_lines(&Scene::default()), Contours::default());
    }

    #[test]
    fn contours_close_around_a_hill() {
        // a cone 60 m high at (500, 500)
        let h: Vec<f32> = (0..101 * 101).map(|i| 60.0 - ((i % 101) as f32 - 50.0).hypot((i / 101) as f32 - 50.0)).collect();
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&h, 101, 101)), ..Default::default() };
        let c = contour_lines(&s);
        assert!(c.minor.len() > 40 && !c.major.is_empty());
        for l in c.minor.iter().chain(&c.major) {
            let d = (l[0] - 500.0).hypot(l[1] - 500.0);
            // the heights range over about 70 m, so the step is 2.5 m: a ring every 25 m of radius
            // (the rounded summit is left out)
            if d > 50.0 {
                assert!((d - (d / 25.0).round() * 25.0).abs() < 6.0, "off a ring: {l:?}");
            }
        }
    }

    #[test]
    fn renders_railroads_minor_roads_and_paved_lots() {
        let roads = [
            Road { points: vec![(0.0, 100.0), (1000.0, 100.0)], width: 3.0, main: false, kind: RoadKind::Railroad },
            Road { points: vec![(0.0, 300.0), (1000.0, 300.0)], width: 3.5, main: false, kind: RoadKind::Minor },
            Road { points: vec![(0.0, 500.0), (1000.0, 500.0)], width: 9.0, main: true, kind: RoadKind::Highway },
        ];
        let paved = [vec![(200.0, 700.0), (300.0, 700.0), (300.0, 800.0), (200.0, 800.0)]];
        let s = Scene { width: 1000.0, height: 1000.0, roads: &roads, paved: &paved, ..Default::default() };
        let img = render(&s, 1000, &DAY);
        // Railroad at y=100 is dark rail ink, distinct from ground.
        assert!(px(&img, 500, 100)[0] < 120);
        // Highway at y=500 is main_road (warm orange).
        assert!(px(&img, 500, 500)[0] > 230 && px(&img, 500, 500)[2] < 130);
        // Paved lot at (250, 750) differs from open ground at (50, 750).
        assert_ne!(px(&img, 250, 750), px(&img, 50, 750));
    }

    /// Repeatable noise in -1..1 for sample `i` (a 32-bit integer hash).
    fn noise(i: usize) -> f32 {
        let mut x = (i as u32).wrapping_mul(2_654_435_761) ^ 0x9e37_79b9;
        x ^= x >> 15;
        x = x.wrapping_mul(0x85eb_ca6b);
        x ^= x >> 13;
        (x & 0xffff) as f32 / 65535.0 * 2.0 - 1.0
    }

    /// Luma of every pixel in the square from `a` to `b` (exclusive), 0..255.
    fn lumas(img: &(Vec<u8>, usize, usize), a: usize, b: usize) -> Vec<f32> {
        (a..b).flat_map(|y| (a..b).map(move |x| (x, y))).map(|(x, y)| { let c = px(img, x, y); luma(c.map(|v| v as f32)) }).collect()
    }

    fn spread(v: &[f32]) -> f32 {
        let m = v.iter().sum::<f32>() / v.len() as f32;
        (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt()
    }

    #[test]
    fn rough_ground_does_not_blow_out_the_relief() {
        // a 20 m rise over 1000 m, sampled every metre, with up to 2 m of noise on every sample: drawn 4 m
        // to a pixel, the noise is far finer than the picture and must not speckle the shading. 2 m on
        // gentle ground is the sort of jitter a rough heightmap carries.
        let n = 1001;
        let clean: Vec<f32> = (0..n * n).map(|i| (i % n) as f32 * 0.02).collect();
        let rough: Vec<f32> = clean.iter().enumerate().map(|(i, h)| h + 2.0 * noise(i)).collect();
        let draw = |h: &[f32], theme: &Theme| render(&Scene { width: 1000.0, height: 1000.0, heights: Some((h, n, n)), ..Default::default() }, 250, theme);
        for theme in [&DAY, &NIGHT, &HEIGHT] {
            let (c, r) = (draw(&clean, theme), draw(&rough, theme));
            let (lc, lr) = (lumas(&c, 20, 230), lumas(&r, 20, 230));
            // the noise may move the clean picture by a few levels in 255, no more
            let d: Vec<f32> = lc.iter().zip(&lr).map(|(a, b)| b - a).collect();
            assert!(spread(&d) < 5.0, "spread {}", spread(&d));
            let worst = d.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(worst < 25.0, "a pixel moved by {worst}");
        }
    }

    #[test]
    fn spikes_do_not_blow_out_the_height_colours() {
        // a plane rising 100 m over 1000 m, sampled every 5 m, with 80 single samples shot 300 m up or
        // down: bad samples, not ground. The picture should be the plane's, bar a pixel here and there.
        let n = 201;
        let clean: Vec<f32> = (0..n * n).map(|i| (i % n) as f32 * 0.5).collect();
        let mut spiked = clean.clone();
        for k in 0..80 {
            let (x, y) = (10 + (k * 37) % 180, 10 + (k * 53) % 180);
            spiked[y * n + x] += if k % 2 == 0 { 300.0 } else { -300.0 };
        }
        let draw = |h: &[f32], theme: &Theme| render(&Scene { width: 1000.0, height: 1000.0, heights: Some((h, n, n)), ..Default::default() }, 250, theme);
        for theme in [&HEIGHT, &DAY] {
            let (c, s) = (draw(&clean, theme), draw(&spiked, theme));
            let changed = (0..250 * 250)
                .filter(|i| {
                    let (a, b) = (px(&c, i % 250, i / 250), px(&s, i % 250, i / 250));
                    (0..3).any(|k| (a[k] as i32 - b[k] as i32).abs() > 30)
                })
                .count();
            assert!(changed < 250 * 250 / 300, "{changed} pixels blown out");
        }
    }

    #[test]
    fn stray_spikes_do_not_set_the_contour_step() {
        // the plane of `contours_follow_the_height` with two wild samples: the lines stay 5 m apart and
        // straight, with no rings round the bad samples (what is left of them bends a line by a few
        // centimetres)
        let mut h: Vec<f32> = (0..101 * 101).map(|i| (i % 101) as f32).collect();
        // both on samples the range is read from (every 7th)
        h[40 * 101 + 62] = 10_000.0;
        h[60 * 101 + 23] = -10_000.0;
        assert!((40 * 101 + 62) % 7 == 0 && (60 * 101 + 23) % 7 == 0);
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&h, 101, 101)), ..Default::default() };
        let c = contour_lines(&s);
        assert!(c.major.iter().any(|l| (l[0] - 250.0).abs() < 1.0));
        assert!(c.minor.iter().any(|l| (l[0] - 300.0).abs() < 1.0));
        for l in c.minor.iter().chain(&c.major) {
            for x in [l[0], l[2]] {
                assert!((x - (x / 50.0).round() * 50.0).abs() < 1.0, "off a 5 m level: {l:?}");
            }
        }
    }

    #[test]
    fn despiking_keeps_ridges_and_valleys() {
        // 7 x 5: a ridge 10 m high along row 1, a valley 10 m deep along column 5, a lone spike at
        // (2, 3) and a sample that is not a number at (4, 3)
        let (w, ht) = (7, 5);
        let mut h = vec![0.0f32; w * ht];
        for x in 0..w {
            h[w + x] = 10.0;
        }
        for y in 0..ht {
            h[y * w + 5] = -10.0;
        }
        h[3 * w + 2] = 500.0;
        h[3 * w + 4] = f32::NAN;
        let d = despike(&h, w, ht);
        // the ridge stops at the valley
        for x in 0..5 {
            assert_eq!(d[w + x], 10.0, "ridge at {x}");
        }
        for y in 0..ht {
            assert_eq!(d[y * w + 5], -10.0, "valley at {y}");
        }
        // the spike's neighbours are all level ground; the gap takes the middle of 0 and -10
        assert_eq!(d[3 * w + 2], 0.0);
        assert_eq!(d[3 * w + 4], -5.0);
        // a plane is left alone
        let plane: Vec<f32> = (0..w * ht).map(|i| (i % w) as f32 * 2.0 + (i / w) as f32).collect();
        assert_eq!(despike(&plane, w, ht), plane);
    }

    #[test]
    fn the_height_span_ignores_wild_samples() {
        // 0..=999 m in steps of 1 m, and five samples off by a kilometre or more
        let mut v: Vec<f32> = (0..1000).map(|i| i as f32).collect();
        v.extend([-5000.0, -2000.0, 9000.0, 20_000.0, f32::NAN]);
        let (lo, hi) = height_span(v.into_iter());
        assert!((0.0..=20.0).contains(&lo) && (980.0..=999.0).contains(&hi), "{lo} {hi}");
        assert_eq!(height_span([3.0; 10].into_iter()), (3.0, 4.0));
        assert_eq!(height_span(std::iter::empty()), (0.0, 1.0));
    }

    #[test]
    fn shading_eases_into_its_limits() {
        for relief in [DAY.relief, NIGHT.relief, HEIGHT.relief] {
            assert_eq!(shade(1.0, relief), 1.0);
            // gentle slopes shade as they always did: relief per unit of lit
            for d in [-0.01, 0.01] {
                assert!(((shade(1.0 + d, relief) - 1.0) / d - relief).abs() < relief * 0.05);
            }
            // steeper ones never reach the limits, and steeper is never lighter
            let mut last = 0.0;
            for k in 0..=200 {
                let f = shade(k as f32 / 100.0, relief);
                assert!(f > DARKEST && f < LIGHTEST && f >= last, "{relief} {k} {f}");
                last = f;
            }
        }
    }

    #[test]
    fn mountains_are_not_shaded_to_their_limits() {
        // ridges 150 m high every 200 m, sloping up to about 2.4 m/m: steep ground, but every pixel
        // should keep some of its colour rather than going to the darkest or lightest shade
        let n = 201;
        let h: Vec<f32> = (0..n * n).map(|i| 75.0 * ((i % n) as f32 * 5.0 / 200.0 * std::f32::consts::TAU).sin()).collect();
        let img = render(&Scene { width: 1000.0, height: 1000.0, heights: Some((&h, n, n)), ..Default::default() }, 250, &DAY);
        let ground = DAY.ground * 255.0;
        for l in lumas(&img, 10, 240) {
            assert!(l > ground * DARKEST + 4.0 && l < (ground * LIGHTEST).min(255.0) - 1.0, "{l}");
        }
    }

    #[test]
    fn the_shoreline_is_the_pictures_own() {
        // water left of x = 437 px in a 1024 px picture; the coarse map only knows it to 2 px cells
        let n = 1024;
        let pic: Vec<u8> = (0..n * n).flat_map(|i| if i % n < 437 { [40, 60, 90, 255] } else { [120, 110, 70, 255] }).collect();
        let t: Vec<bool> = (0..512 * 512).map(|i| i % 512 < 217).collect();
        let s = Scene { width: 1024.0, height: 1024.0, picture: Some((&pic, n, n)), water: Some((&t, 512)), ..Default::default() };
        let img = render(&s, 1024, &DAY);
        let blue = |x: usize| { let c = px(&img, x, 500); c[2] as i32 - c[0] as i32 > 40 };
        assert!(blue(300) && blue(433) && !blue(442) && !blue(700));
    }

    #[test]
    fn high_res_heightmaps_downsample_for_contours() {
        // 1024x1024 hill should downsample to <=512x512 so segment count stays bounded (#432)
        let n = 1024usize;
        let mut h = vec![0.0f32; n * n];
        for j in 0..n {
            for i in 0..n {
                let (dx, dy) = (i as f32 / n as f32 - 0.5, j as f32 / n as f32 - 0.5);
                h[j * n + i] = (1.0 - (dx * dx + dy * dy).sqrt() * 2.0).max(0.0) * 60.0;
            }
        }
        let s = Scene { width: 4000.0, height: 4000.0, heights: Some((&h, n, n)), ..Scene::default() };
        let c = contour_lines(&s);
        assert!(!c.major.is_empty() && !c.minor.is_empty());
        // On a 512x512 grid, a single hill produces far fewer segments than on 1024x1024.
        assert!(c.major.len() + c.minor.len() < 40_000, "too many segments: {}", c.major.len() + c.minor.len());
    }

    #[test]
    fn contours_and_features_outside_playable_border_are_culled() {
        // Plane rising west-to-east across 1000x1000 m, with playable border only in x=250..750, y=250..750.
        let h: Vec<f32> = (0..101 * 101).map(|i| (i % 101) as f32).collect();
        let border = [(250.0, 250.0), (750.0, 250.0), (750.0, 750.0), (250.0, 750.0)];
        // One building inside (500, 500) and one well outside (80, 80).
        let b = [
            [[480.0, 480.0], [520.0, 480.0], [520.0, 520.0]],
            [[480.0, 480.0], [520.0, 520.0], [480.0, 520.0]],
            [[60.0, 60.0], [100.0, 60.0], [100.0, 100.0]],
            [[60.0, 60.0], [100.0, 100.0], [60.0, 100.0]],
        ];
        let s = Scene {
            width: 1000.0,
            height: 1000.0,
            heights: Some((&h, 101, 101)),
            buildings: &b,
            border: &border,
            ..Default::default()
        };
        let c = contour_lines(&s);
        assert!(!c.minor.is_empty() || !c.major.is_empty());
        // No contour segment should appear far outside the 250..750 playable border (margin 25 m).
        for seg in c.minor.iter().chain(&c.major) {
            let mx = (seg[0] + seg[2]) * 0.5;
            let my = (seg[1] + seg[3]) * 0.5;
            assert!(mx >= 215.0 && mx <= 785.0 && my >= 215.0 && my <= 785.0, "out-of-bounds contour {seg:?}");
        }
        // Inside building is rendered dark; outside building at (80, 80) is culled.
        let img = render(&s, 1000, &DAY);
        assert!(px(&img, 500, 500)[0] < 120, "inside building should render");
        assert!(px(&img, 80, 80)[0] > 180, "outside building should be culled, got {:?}", px(&img, 80, 80));
    }

    #[test]
    fn road_paint_clearing_scales_with_the_road_kind() {
        assert!(paint_for(RoadKind::Minor) < paint_for(RoadKind::Secondary));
        assert!(paint_for(RoadKind::Secondary) < paint_for(RoadKind::Highway));
        assert_eq!(paint_for(RoadKind::Highway), PAINT);
        assert_eq!(paint_for(RoadKind::Railroad), 0.0);
    }

    #[test]
    fn cliffs_steeper_than_the_slope_limit_are_hachured() {
        // a 1 in 1 ramp across the middle of the map, flat either side
        let n = 101;
        let h: Vec<f32> = (0..n * n).map(|i| ((i % n) as f32 * 10.0 - 400.0).clamp(0.0, 200.0) * 0.5 + (i % n) as f32 * 0.0).collect();
        let base = Scene { width: 1000.0, height: 1000.0, heights: Some((&h, n, n)), ..Default::default() };
        let plain = render(&base, 250, &DAY);
        let marked = render(&Scene { slope_limit: 0.4, ..base }, 250, &DAY);
        // the ramp (x 400..600) changes; flat ground does not
        let diff = |x: usize| (0..250).map(|y| (px(&plain, x, y)[0] as i32 - px(&marked, x, y)[0] as i32).abs()).sum::<i32>();
        assert!((100..150).map(diff).sum::<i32>() > 0, "cliff drawn");
        assert_eq!((0..40).map(diff).sum::<i32>(), 0, "flat ground untouched");
    }

    #[test]
    fn spot_heights_find_the_summit_and_skip_water() {
        let n = 101;
        let hill = |i: usize, cx: f32, cy: f32, a: f32| {
            let (x, y) = ((i % n) as f32 * 10.0, (i / n) as f32 * 10.0);
            a * (-((x - cx).powi(2) + (y - cy).powi(2)) / (2.0 * 120.0f32.powi(2))).exp()
        };
        let h: Vec<f32> = (0..n * n).map(|i| 100.0 + hill(i, 300.0, 300.0, 60.0) + hill(i, 700.0, 700.0, 30.0)).collect();
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&h, n, n)), ..Default::default() };
        let spots = spot_heights(&s, 10.0, 120.0, 300.0, 5);
        assert_eq!(spots.len(), 2, "{spots:?}");
        assert!((spots[0].h - 160.0).abs() < 3.0 && (spots[0].x - 300.0).abs() < 30.0);
        assert!(spots[1].h < spots[0].h);
        assert_eq!(spot_heights(&s, 10.0, 120.0, 300.0, 1).len(), 1);
        assert_eq!(contour_lines(&s).peaks.len(), 2);
        // the lower hill drowned
        let mut wet = vec![false; 100];
        for j in 6..9 {
            for i in 6..9 {
                wet[j * 10 + i] = true;
            }
        }
        let w = Scene { water: Some((&wet, 10)), ..s };
        assert_eq!(spot_heights(&w, 10.0, 120.0, 300.0, 5).len(), 1);
        // a flat map has none
        let flat = vec![50.0; n * n];
        assert!(spot_heights(&Scene { heights: Some((&flat, n, n)), ..s }, 10.0, 120.0, 300.0, 5).is_empty());
    }

    #[test]
    fn saddle_heights_find_passes_and_reject_slopes_peaks_and_water() {
        let n = 101;
        let hill = |i: usize, cx: f32, cy: f32, a: f32, sigma: f32| {
            let (x, y) = ((i % n) as f32 * 10.0, (i / n) as f32 * 10.0);
            a * (-((x - cx).powi(2) + (y - cy).powi(2)) / (2.0 * sigma * sigma)).exp()
        };
        // Two 60 m peaks at (250, 500) and (750, 500) (> 400 m apart) forming a pass at (500, 500).
        let h: Vec<f32> = (0..n * n).map(|i| 100.0 + hill(i, 250.0, 500.0, 60.0, 140.0) + hill(i, 750.0, 500.0, 60.0, 140.0)).collect();
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&h, n, n)), ..Default::default() };
        let saddles = saddle_heights(&s, 10.0, 180.0, 300.0, 5);
        assert_eq!(saddles.len(), 1, "{saddles:?}");
        assert!((saddles[0].x - 500.0).abs() <= 20.0 && (saddles[0].y - 500.0).abs() <= 20.0, "{:?}", saddles[0]);
        assert!((saddles[0].h - 124.4).abs() < 4.0, "expected ~124 m at pass, got {}", saddles[0].h);
        let c = contour_lines(&s);
        assert_eq!(c.peaks.len(), 2, "expected 2 peaks: {:?}", c.peaks);
        assert_eq!(c.saddles.len(), 1, "expected 1 saddle: {:?}", c.saddles);

        // Rotated 45-degree pass between (360, 360) and (640, 640).
        let diag: Vec<f32> = (0..n * n).map(|i| 100.0 + hill(i, 360.0, 360.0, 60.0, 100.0) + hill(i, 640.0, 640.0, 60.0, 100.0)).collect();
        let sd = Scene { heights: Some((&diag, n, n)), ..s };
        let ds = saddle_heights(&sd, 10.0, 200.0, 300.0, 5);
        assert_eq!(ds.len(), 1, "{ds:?}");
        assert!((ds[0].x - 500.0).abs() <= 20.0 && (ds[0].y - 500.0).abs() <= 20.0, "{:?}", ds[0]);

        // Drowned pass in water is skipped.
        let mut wet = vec![false; 100];
        for j in 4..6 {
            for i in 4..6 {
                wet[j * 10 + i] = true;
            }
        }
        assert!(saddle_heights(&Scene { water: Some((&wet, 10)), ..s }, 10.0, 180.0, 300.0, 5).is_empty());

        // Single peak, bowl, and monotonic slope have no saddles.
        let single: Vec<f32> = (0..n * n).map(|i| 100.0 + hill(i, 500.0, 500.0, 60.0, 120.0)).collect();
        assert!(saddle_heights(&Scene { heights: Some((&single, n, n)), ..s }, 10.0, 180.0, 300.0, 5).is_empty());
        let bowl: Vec<f32> = (0..n * n).map(|i| 160.0 - hill(i, 500.0, 500.0, 60.0, 120.0)).collect();
        assert!(saddle_heights(&Scene { heights: Some((&bowl, n, n)), ..s }, 10.0, 180.0, 300.0, 5).is_empty());
        let slope: Vec<f32> = (0..n * n).map(|i| (i % n) as f32).collect();
        assert!(saddle_heights(&Scene { heights: Some((&slope, n, n)), ..s }, 10.0, 180.0, 300.0, 5).is_empty());
    }

    #[test]
    fn index_labels_sit_on_major_lines_well_apart() {
        // a plane rising 100 m west to east over 1000 m: 5 m lines, so index lines every 25 m (250 m apart)
        let h: Vec<f32> = (0..101 * 101).map(|i| (i % 101) as f32).collect();
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&h, 101, 101)), ..Default::default() };
        let c = contour_lines(&s);
        assert!(!c.index_labels.is_empty());
        for l in &c.index_labels {
            assert!((l.elev_m / 25.0 - (l.elev_m / 25.0).round()).abs() < 1e-3, "not an index height: {l:?}");
            // the height is the line's own: the ground at x metres is x / 10
            assert!((l.x / 10.0 - l.elev_m).abs() < 1.0, "label off its line: {l:?}");
            // vertical lines read sideways, never upside down
            assert!(l.angle_rad.abs() <= std::f32::consts::FRAC_PI_2 + 1e-3);
        }
        for (a, i) in c.index_labels.iter().zip(0..) {
            for b in &c.index_labels[i + 1..] {
                assert!((a.x - b.x).hypot(a.y - b.y) >= LABEL_APART - 1.0, "crowded: {a:?} {b:?}");
            }
        }
        // level ground has none
        let flat = vec![50.0; 101 * 101];
        assert!(contour_lines(&Scene { heights: Some((&flat, 101, 101)), ..s }).index_labels.is_empty());
    }

    #[test]
    fn depression_ticks_point_down_into_a_bowl_only() {
        // a bowl: the ground rises 0.5 m per 10 m cell away from (500, 500)
        let bowl: Vec<f32> = (0..101 * 101).map(|i| 0.5 * ((i % 101) as f32 - 50.0).hypot((i / 101) as f32 - 50.0)).collect();
        let s = Scene { width: 1000.0, height: 1000.0, heights: Some((&bowl, 101, 101)), ..Default::default() };
        let c = contour_lines(&s);
        assert!(c.depressions.len() > 8, "{}", c.depressions.len());
        for t in &c.depressions {
            let (d0, d1) = ((t[0] - 500.0).hypot(t[1] - 500.0), (t[2] - 500.0).hypot(t[3] - 500.0));
            assert!(d1 < d0 - 5.0, "tick points out of the bowl: {t:?}");
        }
        // a hill of the same shape upside down has closed rings but no hollow
        let hill: Vec<f32> = bowl.iter().map(|v| 40.0 - v).collect();
        let c = contour_lines(&Scene { heights: Some((&hill, 101, 101)), ..s });
        assert!(!c.major.is_empty() && c.depressions.is_empty());
        // and a slope has no closed lines at all
        let ramp: Vec<f32> = (0..101 * 101).map(|i| (i % 101) as f32).collect();
        assert!(contour_lines(&Scene { heights: Some((&ramp, 101, 101)), ..s }).depressions.is_empty());
    }

    #[test]
    fn thin_walls_stay_sharp_and_buildings_stay_filled() {
        // a 100 m long, 1 m thick wall at y = 500, and a 40 x 20 m building at (600, 500)
        let b = [
            [[300.0, 500.0], [400.0, 500.0], [400.0, 501.0]],
            [[300.0, 500.0], [400.0, 501.0], [300.0, 501.0]],
            [[600.0, 500.0], [640.0, 500.0], [640.0, 520.0]],
            [[600.0, 500.0], [640.0, 520.0], [600.0, 520.0]],
        ];
        assert!(is_thin_prop(&b[0]) && is_thin_prop(&b[1]) && !is_thin_prop(&b[2]) && !is_thin_prop(&b[3]));
        let s = Scene { width: 1000.0, height: 1000.0, buildings: &b, ..Default::default() };
        let img = render(&s, 1000, &DAY);
        let dark = |x, y| px(&img, x, y)[0] < 120;
        // the wall is a dark line along its length
        assert!((499..=501).any(|y| dark(350, y)) && (499..=501).any(|y| dark(310, y)) && (499..=501).any(|y| dark(390, y)));
        // blurring would have spread it a few pixels either side; it hasn't
        let bg = px(&img, 350, 300);
        assert_eq!(px(&img, 350, 496), bg);
        assert_eq!(px(&img, 350, 504), bg);
        // no blob: a thin line's worth of dark pixels along the wall
        let dark_near_wall = (300..400).flat_map(|x| (490..510).map(move |y| (x, y))).filter(|&(x, y)| dark(x, y)).count();
        assert!(dark_near_wall <= 100 * 3, "{dark_near_wall}");
        // the building is still a filled footprint
        assert!(dark(620, 510) && dark(603, 503) && dark(637, 517));
    }
}
