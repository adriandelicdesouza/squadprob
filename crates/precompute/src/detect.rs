//! Roads read off the map picture (#95, #121). Nobody publishes Squad's road network, so this looks
//! for what a road is on the picture: a ribbon a few metres wide, in the colour that map draws its
//! roads in, that runs on for tens of metres, is even along its length, and differs from the ground
//! on both sides in the same way. Shape alone also finds ridges, field edges and river banks, so a
//! map whose road colours aren't in [`palette`] gets no roads rather than wrong ones.

use squadprob_core::grid::point_in_poly;
use squadprob_core::roads::{RoadKind, Roads};
use super::traced::Traced;
use rayon::prelude::*;

/// Picture scale the detector works at (m per pixel), and its largest side.
pub const PX_M: f32 = 2.0;
pub const MAX_SIDE: usize = 2048;
const DIRS: usize = 16;
/// Bump when a change here should rebuild every map's roads.
pub const VERSION: u32 = 3;

/// A map id without its punctuation and capitals.
pub fn plain_id(map_id: &str) -> String {
    map_id.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// The colours a map's picture draws its roads in, picked by eye from the September 2026 SquadCalc
/// basemaps (Belaya: the wiki's). None for Jensen's Range, open desert
/// with no roads on its picture, and for maps not looked at yet.
pub fn palette(map_id: &str) -> Option<&'static [[u8; 3]]> {
    let id = plain_id(map_id);
    const MAPS: &[(&str, &[[u8; 3]])] = &[
        ("albasrah", &[[79, 62, 47], [108, 83, 57]]),
        ("anvil", &[[108, 107, 99], [78, 70, 60]]),
        ("belaya", &[[42, 39, 33]]),
        ("blackcoast", &[[131, 122, 109], [146, 85, 79]]),
        ("chora", &[[80, 72, 62], [97, 90, 80]]),
        ("fallujah", &[[159, 153, 148]]),
        ("foolsroad", &[[134, 133, 121], [154, 153, 142]]),
        ("goosebay", &[[125, 109, 95], [143, 72, 68]]),
        ("gorodok", &[[153, 136, 120], [150, 84, 75]]),
        ("harju", &[[151, 135, 126], [157, 134, 110], [184, 135, 82]]),
        ("kamdesh", &[[210, 201, 195]]),
        ("kohat", &[[126, 108, 84], [142, 122, 98]]),
        ("kokan", &[[140, 116, 92]]),
        ("lashkar", &[[172, 162, 151]]),
        ("logar", &[[208, 193, 176]]),
        ("manic", &[[88, 76, 66], [106, 88, 75]]),
        ("mestia", &[[153, 151, 132]]),
        ("mutaha", &[[213, 197, 173], [230, 215, 196], [69, 54, 35]]),
        ("narva", &[[204, 193, 187], [187, 174, 164], [166, 147, 127]]),
        ("oskil", &[[132, 126, 123]]),
        ("pacific", &[[196, 174, 142]]),
        ("sanxian", &[[113, 98, 72], [118, 97, 77]]),
        ("skorpo", &[[183, 184, 168], [195, 192, 186], [160, 161, 141]]),
        ("sumari", &[[142, 132, 121], [167, 157, 147], [186, 178, 170]]),
        ("tallil", &[[105, 92, 74], [142, 126, 103]]),
        ("yehorivka", &[[135, 121, 108], [141, 66, 58]]),
    ];
    MAPS.iter().find(|(k, _)| id.starts_with(k)).map(|(_, c)| *c)
}

/// How much a colour looks like one of the road colours, 0..1. Hue counts for more than brightness,
/// which shading and tree canopies change along a road (#197).
fn closeness(c: [f32; 3], roads: &[[u8; 3]]) -> f32 {
    let split = |c: [f32; 3]| {
        let l = (c[0] + c[1] + c[2]) / 3.0;
        [(c[0] - l) * 2.0, (c[1] - l) * 2.0, (c[2] - l) * 2.0, l]
    };
    let a = split(c);
    let d2 = roads
        .iter()
        .map(|r| {
            let b = split([r[0] as f32, r[1] as f32, r[2] as f32]);
            let dl = a[3] - b[3];
            // Dark shadows on a road are penalized more gently than bright sunlit patches.
            let lw = if dl < 0.0 { 0.22 } else { 0.35 };
            (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>() + (dl * lw).powi(2)
        })
        .fold(f32::MAX, f32::min);
    (-d2 / (2.0 * 9.0 * 9.0)).exp()
}

/// Resamples a square water mask `(mask, n)` to `(w, h)`.
fn resample_water(water: (&[bool], usize), w: usize, h: usize) -> Vec<bool> {
    let (mask, n) = water;
    (0..w * h)
        .map(|i| {
            let x = ((i % w) as f32 + 0.5) / w as f32 * n as f32;
            let y = ((i / w) as f32 + 0.5) / h as f32 * n as f32;
            let xi = (x as usize).min(n - 1);
            let yi = (y as usize).min(n - 1);
            mask[yi * n + xi]
        })
        .collect()
}

/// The roads of a map `width` x `height` metres, from its picture resampled to [`working_size`]
/// (RGB8). `borders` are the playable areas of the map's layers: roads are only looked for inside
/// one, and the border line some pictures draw is left out. `water` (from `water::find`) suppresses
/// dirt riverbank false positives and guides bridge straightening.
pub fn detect(
    rgb: &[u8],
    (w, h): (usize, usize),
    (width, height): (f32, f32),
    borders: &[Vec<(f32, f32)>],
    colours: &[[u8; 3]],
    by_hand: Option<&Traced>,
    water: Option<(&[bool], usize)>,
) -> Roads {
    let (sx, sy) = (width / w as f32, height / h as f32);
    let mut borders: Vec<Vec<(f32, f32)>> = borders.iter().filter(|b| b.len() >= 3).cloned().collect();
    if borders.is_empty() {
        // the layers name none (Fool's Road, for one, still draws it): a little in from the edge
        let (a, b) = (width * 0.02, height * 0.02);
        borders.push(vec![(a, b), (width - a, b), (width - a, height - b), (a, height - b)]);
    }
    let water_px = water.filter(|(m, n)| *n > 0 && m.len() == n * n).map(|wm| resample_water(wm, w, h));
    let mut hand: Vec<Vec<(f32, f32)>> = Vec::new();
    if let Some(t) = by_hand {
        // short pieces of line: these roads wind, and their course is known roughly already
        let (s, _) = ribbons(rgb, w, h, colours, 3, water_px.as_deref());
        let px = |p: (f32, f32)| (p.0 / 100.0 * w as f32, p.1 / 100.0 * h as f32);
        hand = t.roads.iter().map(|r| follow(&s, w, h, &r.iter().map(|p| px(*p)).collect::<Vec<_>>())).collect();
        hand.iter_mut().flatten().for_each(|p| *p = ((p.0 + 0.5) * sx, (p.1 + 0.5) * sy));
        match t.keep {
            Some(k) => borders = vec![k.iter().map(|p| (p.0 / 100.0 * width, p.1 / 100.0 * height)).collect()],
            // only the hand-given ones
            None => {
                let lines: Vec<_> = hand.iter().map(|l| simplify(l, 1.5)).collect();
                let kinds = classify_lines(&lines, rgb, w, h, width, height, colours, &vec![5.5; lines.len()]);
                let widths = kinds.iter().map(|k| default_kind_width(*k, 5.5)).collect();
                return Roads { lines, kinds, widths, paved: Vec::new() };
            }
        }
    }
    let without: Vec<Vec<(f32, f32)>> =
        by_hand.map(|t| t.without.iter().map(|b| b.iter().map(|p| (p.0 / 100.0 * width, p.1 / 100.0 * height)).collect()).collect()).unwrap_or_default();
    let (mut s, dir) = ribbons(rgb, w, h, colours, 10, water_px.as_deref());
    let (paved_mask, paved) = detect_paved(rgb, w, h, sx, sy, colours, water_px.as_deref(), &borders, &without);
    s.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
        for (i, v) in row.iter_mut().enumerate() {
            if paved_mask[j * w + i] {
                *v = 0.0;
                continue;
            }
            let inside = |b: &Vec<(f32, f32)>| point_in_poly((i as f32 + 0.5) * sx, (j as f32 + 0.5) * sy, b);
            if *v > 0.0 && (!borders.iter().any(inside) || without.iter().any(inside)) {
                *v = 0.0;
            }
        }
    });
    let mut lines: Vec<Vec<(f32, f32)>> = trace(&s, &dir, w, h, &Params::default())
        .into_iter()
        .map(|l| l.into_iter().map(|(x, y)| ((x + 0.5) * sx, (y + 0.5) * sy)).collect::<Vec<_>>())
        .filter(|l| {
            let along = l.iter().filter(|p| borders.iter().any(|b| edge_dist(**p, b) < 14.0)).count();
            along * 2 < l.len()
        })
        .collect();
    if let Some(wm) = water_px.as_deref() {
        lines.retain(|l| !is_riverbank_line(l, wm, w, h, sx, sy));
    }
    lines = bridge_gaps(lines, 56.0);
    lines = connected(lines, 300.0);
    let (mut lines, mut widths) = merge_parallel(lines);
    if let Some(wm) = water_px.as_deref() {
        for l in &mut lines {
            straighten_bridges(l, wm, w, h, sx, sy);
        }
    }
    for l in &mut lines {
        *l = smooth_line(l);
    }
    lines.extend(hand.iter().cloned());
    widths.resize(lines.len(), 5.5);
    let mut lines: Vec<Vec<(f32, f32)>> = lines.into_iter().map(|l| simplify(&l, 1.0)).collect();

    // Detect railroad tracks separately and keep those that don't duplicate existing roads.
    let rails: Vec<Vec<(f32, f32)>> = detect_railroads(rgb, w, h, sx, sy, &borders, &without, water_px.as_deref(), &lines)
        .into_iter()
        .map(|r| simplify(&r, 1.0))
        .collect();
    let water_grid = water_px.as_deref().map(|wm| (wm, w, h, sx, sy));
    snap_junctions(&mut lines, 15.0, water_grid, &rails);

    let mut kinds = classify_lines(&lines, rgb, w, h, width, height, colours, &widths);
    for (k, w_out) in kinds.iter().zip(widths.iter_mut()) {
        *w_out = default_kind_width(*k, *w_out);
    }
    for r in rails {
        lines.push(r);
        kinds.push(RoadKind::Railroad);
        widths.push(3.0);
    }

    Roads { lines, kinds, widths, paved }
}

/// The likeliest course of a road through `points` (pixels): between each pair the path that stays
/// on the most road-like pixels, without straying far from the straight line.
fn follow(s: &[f32], w: usize, h: usize, points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    // the points are rough: start from the most road-like pixel near each
    let snap = |p: (f32, f32)| {
        let (cx, cy) = (p.0.clamp(0.0, w as f32 - 1.0) as i32, p.1.clamp(0.0, h as f32 - 1.0) as i32);
        let mut best = (0.0, (cx, cy));
        for j in -9..=9i32 {
            for i in -9..=9i32 {
                let (x, y) = (cx + i, cy + j);
                if x >= 0 && y >= 0 && x < w as i32 && y < h as i32 {
                    let v = s[y as usize * w + x as usize].min(2.0) - 0.05 * (i as f32).hypot(j as f32);
                    if v > best.0 {
                        best = (v, (x, y));
                    }
                }
            }
        }
        best.1
    };
    let pts: Vec<(i32, i32)> = points.iter().map(|p| snap(*p)).collect();
    for q in pts.windows(2) {
        let (a, b) = (q[0], q[1]);
        let len = ((b.0 - a.0) as f32).hypot((b.1 - a.1) as f32).max(1.0);
        let wide = (len * 0.4).max(12.0);
        let pad = wide.ceil() as i32;
        let (x0, y0) = ((a.0.min(b.0) - pad).max(0), (a.1.min(b.1) - pad).max(0));
        let (x1, y1) = ((a.0.max(b.0) + pad).min(w as i32 - 1), (a.1.max(b.1) + pad).min(h as i32 - 1));
        let bw = (x1 - x0 + 1) as usize;
        let id = |x: i32, y: i32| (y - y0) as usize * bw + (x - x0) as usize;
        let n = bw * (y1 - y0 + 1) as usize;
        let (mut d, mut prev) = (vec![u32::MAX; n], vec![(0i32, 0i32); n]);
        let mut heap = std::collections::BinaryHeap::new();
        d[id(a.0, a.1)] = 0;
        heap.push(std::cmp::Reverse((0u32, a)));
        while let Some(std::cmp::Reverse((k, (x, y)))) = heap.pop() {
            if (x, y) == b {
                break;
            }
            if k > d[id(x, y)] {
                continue;
            }
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
                let (nx, ny) = (x + dx, y + dy);
                if nx < x0 || ny < y0 || nx > x1 || ny > y1 {
                    continue;
                }
                let off = ((nx - a.0) as f32 * (b.1 - a.1) as f32 - (ny - a.1) as f32 * (b.0 - a.0) as f32).abs() / len;
                if off > wide {
                    continue;
                }
                let step = if dx != 0 && dy != 0 { 1.414 } else { 1.0 };
                let c = step * 100.0 / (0.12 + s[ny as usize * w + nx as usize].min(1.5));
                let nd = k + c as u32;
                if nd < d[id(nx, ny)] {
                    d[id(nx, ny)] = nd;
                    prev[id(nx, ny)] = (x, y);
                    heap.push(std::cmp::Reverse((nd, (nx, ny))));
                }
            }
        }
        let mut leg = vec![b];
        while *leg.last().unwrap() != a {
            let c = *leg.last().unwrap();
            leg.push(prev[id(c.0, c.1)]);
        }
        leg.reverse();
        let skip = !out.is_empty() as usize;
        for p in leg.iter().skip(skip).map(|p| (p.0 as f32, p.1 as f32)) {
            // out to a point beside the road and back again: drop the spur
            if let Some(i) = out.iter().rev().take(60).position(|q| (q.0 - p.0).abs() <= 1.0 && (q.1 - p.1).abs() <= 1.0).filter(|i| *i > 1) {
                out.truncate(out.len() - i);
            }
            out.push(p);
        }
    }
    // take the pixel stairs out
    let n = out.len();
    let mean = |i: usize| {
        let k = 4.min(i).min(n - 1 - i);
        let m = (2 * k + 1) as f32;
        let t = out[i - k..=i + k].iter().fold((0.0, 0.0), |t, p| (t.0 + p.0, t.1 + p.1));
        (t.0 / m, t.1 / m)
    };
    (0..n).map(mean).collect()
}

/// Drops groups of touching lines (within 16 m) that add up to less than `min` metres: a real road
/// is part of a network, a look-alike ridge mostly isn't.
fn connected(lines: Vec<Vec<(f32, f32)>>, min: f32) -> Vec<Vec<(f32, f32)>> {
    const TOUCH: f32 = 16.0;
    let mut group: Vec<usize> = (0..lines.len()).collect();
    fn root(g: &mut [usize], mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    let cell = |p: &(f32, f32)| ((p.0 / TOUCH) as i32, (p.1 / TOUCH) as i32);
    let mut at: std::collections::HashMap<(i32, i32), Vec<usize>> = std::collections::HashMap::new();
    for (i, l) in lines.iter().enumerate() {
        for p in l {
            let v = at.entry(cell(p)).or_default();
            if v.last() != Some(&i) {
                v.push(i);
            }
        }
    }
    for (i, l) in lines.iter().enumerate() {
        for p in l {
            let (cx, cy) = cell(p);
            for k in 0..9 {
                for &o in at.get(&(cx + k % 3 - 1, cy + k / 3 - 1)).into_iter().flatten() {
                    let (a, b) = (root(&mut group, i), root(&mut group, o));
                    group[a] = b;
                }
            }
        }
    }
    let mut len = vec![0f32; lines.len()];
    for (i, l) in lines.iter().enumerate() {
        len[root(&mut group, i)] += l.windows(2).map(|s| (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1)).sum::<f32>();
    }
    let keep: Vec<bool> = (0..lines.len()).map(|i| len[root(&mut group, i)] >= min).collect();
    lines.into_iter().zip(keep).filter(|(_, k)| *k).map(|(l, _)| l).collect()
}

fn seg_dist(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let u = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
    (a.0 + u * dx - p.0).hypot(a.1 + u * dy - p.1)
}

fn edge_dist(p: (f32, f32), poly: &[(f32, f32)]) -> f32 {
    (0..poly.len()).map(|i| seg_dist(p, poly[i], poly[(i + 1) % poly.len()])).fold(f32::MAX, f32::min)
}

/// Douglas-Peucker: drops points that lie within `tol` of the line without them.
fn simplify(l: &[(f32, f32)], tol: f32) -> Vec<(f32, f32)> {
    let mut keep = vec![false; l.len()];
    let mut todo = vec![(0, l.len() - 1)];
    while let Some((a, b)) = todo.pop() {
        keep[a] = true;
        keep[b] = true;
        let far = (a + 1..b).map(|i| (seg_dist(l[i], l[a], l[b]), i)).max_by(|x, y| x.0.total_cmp(&y.0));
        if let Some((d, i)) = far {
            if d > tol {
                todo.push((a, i));
                todo.push((i, b));
            }
        }
    }
    l.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

/// Size to resample a map picture to before [`detect`], for a map of `width` x `height` metres.
pub fn working_size(width: f32, height: f32) -> (usize, usize) {
    let px = PX_M.max(width.max(height) / MAX_SIDE as f32);
    (((width / px).round() as usize).max(16), ((height / px).round() as usize).max(16))
}

/// Ribbon strength per pixel, and which way it runs.
fn ribbons(rgb: &[u8], w: usize, h: usize, colours: &[[u8; 3]], half: i32, water: Option<&[bool]>) -> (Vec<f32>, Vec<u8>) {
    let n = w * h;
    let offs = [3.0f32, 5.0, 8.0, 12.0];
    let mut best = vec![0f32; n];
    let mut dir = vec![0u8; n];
    for k in 0..DIRS {
        let a = k as f32 / DIRS as f32 * std::f32::consts::PI;
        let (ux, uy) = (a.cos(), a.sin());
        let steps: Vec<(i32, i32)> = (-half..=half).map(|s| ((ux * s as f32).round() as i32, (uy * s as f32).round() as i32)).collect();
        // mean colour and spread along the line through each pixel
        let mut line = vec![[0f32; 4]; n];
        line.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                let (mut s, mut q) = ([0i32; 3], 0i32);
                for &(dx, dy) in &steps {
                    let xx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                    let yy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                    let p = &rgb[(yy * w + xx) * 3..(yy * w + xx) * 3 + 3];
                    let l = p[0] as i32 + p[1] as i32 + p[2] as i32;
                    q += l * l;
                    for c in 0..3 {
                        s[c] += p[c] as i32;
                    }
                }
                let m = steps.len() as f32;
                let l = (s[0] + s[1] + s[2]) as f32 / m;
                let var = (q as f32 / m - l * l).max(0.0) / 9.0;
                *out = [s[0] as f32 / m, s[1] as f32 / m, s[2] as f32 / m, var.sqrt()];
            }
        });
        best.par_chunks_mut(w).zip(dir.par_chunks_mut(w)).enumerate().for_each(|(y, (row, drow))| {
            for x in 0..w {
                let c = line[y * w + x];
                let gate = closeness([c[0], c[1], c[2]], colours);
                if gate < 0.1 {
                    continue;
                }
                for &o in &offs {
                    let (ox, oy) = ((-uy * o).round() as i32, (ux * o).round() as i32);
                    let idx_at = |sx: i32| {
                        let xx = (x as i32 + ox * sx).clamp(0, w as i32 - 1) as usize;
                        let yy = (y as i32 + oy * sx).clamp(0, h as i32 - 1) as usize;
                        yy * w + xx
                    };
                    let (i1, i2) = (idx_at(1), idx_at(-1));
                    if let Some(wm) = water {
                        // A land pixel with water on one side and land on the other is a shoreline/riverbank, not a road.
                        if !wm[y * w + x] && wm[i1] != wm[i2] {
                            continue;
                        }
                    }
                    let (l, r) = (line[i1], line[i2]);
                    let (mut dot, mut ll, mut rr) = (0f32, 0f32, 0f32);
                    for k in 0..3 {
                        let (a, b) = (c[k] - l[k], c[k] - r[k]);
                        dot += a * b;
                        ll += a * a;
                        rr += b * b;
                    }
                    if dot <= 0.0 {
                        continue;
                    }
                    let s = dot / ll.max(rr).sqrt() / (c[3] + 5.0) * gate;
                    if s > row[x] {
                        row[x] = s;
                        drow[x] = k as u8;
                    }
                }
            }
        });
    }
    (best, dir)
}

/// How the ribbons are joined into roads.
#[derive(Debug, Clone, Copy)]
struct Params {
    /// Ribbon strength a road starts from, may drop to, and must average.
    seed: f32,
    low: f32,
    mean: f32,
    /// Shortest road kept, and the longest break bridged (px).
    min_len: f32,
    gap: f32,
}

impl Default for Params {
    fn default() -> Self {
        Params { seed: 1.6, low: 0.5, mean: 1.0, min_len: 45.0, gap: 14.0 }
    }
}

fn turn(a: u8, b: u8) -> i32 {
    let d = (a as i32 - b as i32).rem_euclid(DIRS as i32);
    d.min(DIRS as i32 - d)
}

/// Joins ribbons into long smooth lines; the points of each kept line, in pixels.
fn trace(s: &[f32], dir: &[u8], w: usize, h: usize, p: &Params) -> Vec<Vec<(f32, f32)>> {
    let mut seeds: Vec<u32> = (0..(w * h) as u32).filter(|&c| s[c as usize] >= p.seed).collect();
    seeds.sort_by(|a, b| s[*b as usize].total_cmp(&s[*a as usize]).then(a.cmp(b)));
    // direction each pixel is already covered in (+1), so a line isn't traced twice
    let mut used = vec![0u8; w * h];
    let covered = |used: &[u8], c: usize, d: u8| used[c] != 0 && turn(used[c] - 1, d) <= 3;
    const STEP: f32 = 3.0;
    let mut out = Vec::new();
    for c in seeds {
        let c = c as usize;
        if covered(&used, c, dir[c]) {
            continue;
        }
        let mut sides: [Vec<(f32, f32, f32)>; 2] = [Vec::new(), Vec::new()];
        for (k, side) in sides.iter_mut().enumerate() {
            let (mut x, mut y) = ((c % w) as f32, (c / w) as f32);
            let mut a = dir[c] as f32 / DIRS as f32 * std::f32::consts::PI + k as f32 * std::f32::consts::PI;
            let mut weak = 0.0;
            loop {
                let mut best: Option<(f32, f32, f32, f32, f32)> = None;
                for i in -4i32..=4 {
                    let b = a + i as f32 * 0.09;
                    let (nx, ny) = (x + b.cos() * STEP, y + b.sin() * STEP);
                    if nx < 0.0 || ny < 0.0 || nx >= w as f32 - 1.0 || ny >= h as f32 - 1.0 {
                        continue;
                    }
                    let q = ny.round() as usize * w + nx.round() as usize;
                    let qa = dir[q] as f32 / DIRS as f32 * std::f32::consts::PI;
                    let align = (qa - b).cos().abs();
                    let v = s[q].min(3.0) * align.powi(4);
                    let score = v - 0.12 * (i.abs() as f32);
                    if best.is_none_or(|o| score > o.0) {
                        best = Some((score, nx, ny, b, v));
                    }
                }
                let Some((_, nx, ny, b, v)) = best else { break };
                let q = ny.round() as usize * w + nx.round() as usize;
                weak = if v < p.low { weak + STEP } else { 0.0 };
                (x, y) = (nx, ny);
                // through a break keep going straight
                a = if v < p.low { a } else { a + (b - a) * 0.7 };
                side.push((x, y, v));
                if weak > p.gap || side.len() > 4000 || covered(&used, q, dir[q]) {
                    break;
                }
            }
            while side.last().is_some_and(|l| l.2 < p.low) {
                side.pop();
            }
        }
        let [f, b] = sides;
        let pts: Vec<(f32, f32, f32)> =
            b.into_iter().rev().chain(std::iter::once(((c % w) as f32, (c / w) as f32, s[c].min(3.0)))).chain(f).collect();
        let len = pts.len() as f32 * STEP;
        let mean = pts.iter().map(|q| q.2).sum::<f32>() / pts.len() as f32;
        // long lines may be fainter: noise doesn't run on for hundreds of metres
        let need = p.mean * (1.25 - 0.45 * ((len - p.min_len) / 250.0).clamp(0.0, 1.0));
        if len < p.min_len || mean < need {
            continue;
        }
        for q in &pts {
            let (qx, qy) = (q.0.round() as i32, q.1.round() as i32);
            for dy in -4..=4i32 {
                for dx in -4..=4i32 {
                    let (xx, yy) = (qx + dx, qy + dy);
                    if xx >= 0 && yy >= 0 && xx < w as i32 && yy < h as i32 {
                        let k = yy as usize * w + xx as usize;
                        used[k] = dir[qy as usize * w + qx as usize] + 1;
                    }
                }
            }
        }
        out.push(pts.into_iter().map(|q| (q.0, q.1)).collect());
    }
    out
}

/// Samples a polyline densely so a bridge deck between two sparse vertices is still seen crossing water.
fn dense_samples(l: &[(f32, f32)], step: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    for pair in l.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let n = ((b.0 - a.0).hypot(b.1 - a.1) / step.max(0.1)).ceil().max(1.0) as usize;
        for i in 0..n {
            let t = i as f32 / n as f32;
            out.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
        }
    }
    if let Some(&p) = l.last() {
        out.push(p);
    }
    out
}

/// True if a line is a real bridge: dry, then a stretch of at least `min_wet` water samples, then dry
/// again. A line that only nicks the water's edge, or ends in it, is a riverbank hit.
fn crosses_water(l: &[(f32, f32)], wm: &[bool], w: usize, h: usize, sx: f32, sy: f32, min_wet: usize) -> bool {
    let wet = |p: (f32, f32)| {
        let xi = ((p.0 / sx).floor() as isize).clamp(0, w as isize - 1) as usize;
        let yi = ((p.1 / sy).floor() as isize).clamp(0, h as isize - 1) as usize;
        wm[yi * w + xi]
    };
    let mut seen_dry = false;
    let mut run = 0usize;
    for p in dense_samples(l, sx.min(sy)) {
        if wet(p) {
            run += 1;
        } else {
            if seen_dry && run >= min_wet {
                return true;
            }
            run = 0;
            seen_dry = true;
        }
    }
    false
}

/// Returns true if a line hugs a water shoreline without being a bridge across it.
fn is_riverbank_line(l: &[(f32, f32)], wm: &[bool], w: usize, h: usize, sx: f32, sy: f32) -> bool {
    if l.is_empty() {
        return false;
    }
    if crosses_water(l, wm, w, h, sx, sy, 3) {
        return false;
    }
    let to_px = |p: (f32, f32)| {
        (
            ((p.0 / sx).floor() as isize).clamp(0, w as isize - 1) as usize,
            ((p.1 / sy).floor() as isize).clamp(0, h as isize - 1) as usize,
        )
    };
    let mut near_water = 0usize;
    let rad = 5isize; // ~10 m at 2 m/px
    let pts = dense_samples(l, sx.min(sy) * 4.0);
    for &p in &pts {
        let (px, py) = to_px(p);
        if wm[py * w + px] {
            near_water += 1;
            continue;
        }
        'search: for dy in -rad..=rad {
            for dx in -rad..=rad {
                if dx * dx + dy * dy > rad * rad {
                    continue;
                }
                let nx = px as isize + dx;
                let ny = py as isize + dy;
                if nx >= 0 && ny >= 0 && nx < w as isize && ny < h as isize && wm[ny as usize * w + nx as usize] {
                    near_water += 1;
                    break 'search;
                }
            }
        }
    }
    near_water * 4 >= pts.len() * 3
}

fn end_tangent(l: &[(f32, f32)], from_start: bool) -> Option<(f32, f32)> {
    if l.len() < 2 {
        return None;
    }
    let p0 = if from_start { l[0] } else { *l.last().unwrap() };
    let mut p1 = if from_start { l[1] } else { l[l.len() - 2] };
    let iter: Box<dyn Iterator<Item = &(f32, f32)>> = if from_start {
        Box::new(l.iter().skip(1))
    } else {
        Box::new(l.iter().rev().skip(1))
    };
    for &q in iter {
        p1 = q;
        if (q.0 - p0.0).hypot(q.1 - p0.1) >= 12.0 {
            break;
        }
    }
    let (dx, dy) = (p0.0 - p1.0, p0.1 - p1.1);
    let len = dx.hypot(dy);
    (len > 1e-3).then_some((dx / len, dy / len))
}

/// Bridges collinear gaps (e.g. tree/terrain shadows or railroad crossings) between endpoints.
fn bridge_gaps(mut lines: Vec<Vec<(f32, f32)>>, max_gap: f32) -> Vec<Vec<(f32, f32)>> {
    loop {
        let mut best: Option<(f32, usize, bool, usize, bool)> = None;
        for i in 0..lines.len() {
            if lines[i].len() < 2 {
                continue;
            }
            for start_i in [true, false] {
                let Some(ti) = end_tangent(&lines[i], start_i) else { continue };
                let pi = if start_i { lines[i][0] } else { *lines[i].last().unwrap() };
                for j in (i + 1)..lines.len() {
                    if lines[j].len() < 2 {
                        continue;
                    }
                    for start_j in [true, false] {
                        let pj = if start_j { lines[j][0] } else { *lines[j].last().unwrap() };
                        let (dx, dy) = (pj.0 - pi.0, pj.1 - pi.1);
                        let d = dx.hypot(dy);
                        if d < 1.0 || d > max_gap {
                            continue;
                        }
                        let Some(tj) = end_tangent(&lines[j], start_j) else { continue };
                        let (ux, uy) = (dx / d, dy / d);
                        if ti.0 * ux + ti.1 * uy >= 0.88 && (-tj.0) * ux + (-tj.1) * uy >= 0.88 {
                            if best.is_none_or(|b| d < b.0) {
                                best = Some((d, i, start_i, j, start_j));
                            }
                        }
                    }
                }
            }
        }
        let Some((_, i, start_i, j, start_j)) = best else { break };
        let mut lj = lines.remove(j);
        let mut li = lines.remove(i);
        if start_i {
            li.reverse();
        }
        if !start_j {
            lj.reverse();
        }
        li.extend(lj);
        lines.push(li);
    }
    lines
}

fn line_len(l: &[(f32, f32)]) -> f32 {
    l.windows(2).map(|s| (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1)).sum()
}

fn nearest_on_line(p: (f32, f32), l: &[(f32, f32)]) -> (f32, (f32, f32), (f32, f32)) {
    let mut best = (f32::MAX, p, (1.0f32, 0.0f32));
    for s in l.windows(2) {
        let (dx, dy) = (s[1].0 - s[0].0, s[1].1 - s[0].1);
        let l2 = dx * dx + dy * dy;
        if l2 < 1e-6 {
            continue;
        }
        let u = (((p.0 - s[0].0) * dx + (p.1 - s[0].1) * dy) / l2).clamp(0.0, 1.0);
        let q = (s[0].0 + u * dx, s[0].1 + u * dy);
        let d = (q.0 - p.0).hypot(q.1 - p.1);
        if d < best.0 {
            let sl = l2.sqrt();
            best = (d, q, (dx / sl, dy / sl));
        }
    }
    best
}

/// Merges parallel nearby ribbons (e.g. split two-lane or divided highways) into one centreline.
fn merge_parallel(mut lines: Vec<Vec<(f32, f32)>>) -> (Vec<Vec<(f32, f32)>>, Vec<f32>) {
    lines.sort_by(|a, b| line_len(b).total_cmp(&line_len(a)));
    let mut widths = vec![5.5f32; lines.len()];
    let mut drop = vec![false; lines.len()];
    for i in 0..lines.len() {
        if drop[i] || lines[i].len() < 2 {
            continue;
        }
        for j in (i + 1)..lines.len() {
            if drop[j] || lines[j].len() < 2 {
                continue;
            }
            let mut hits = 0usize;
            let mut sum_sep = 0.0f32;
            for (k, &p) in lines[j].iter().enumerate() {
                let (d, _, dir_i) = nearest_on_line(p, &lines[i]);
                if (6.0..=28.0).contains(&d) {
                    let p_prev = lines[j][k.saturating_sub(1)];
                    let p_next = lines[j][(k + 1).min(lines[j].len() - 1)];
                    let (dx, dy) = (p_next.0 - p_prev.0, p_next.1 - p_prev.1);
                    let dl = dx.hypot(dy);
                    if dl > 1e-3 && ((dx / dl) * dir_i.0 + (dy / dl) * dir_i.1).abs() > 0.85 {
                        hits += 1;
                        sum_sep += d;
                    }
                }
            }
            if hits * 5 >= lines[j].len() * 3 {
                let avg_sep = sum_sep / hits as f32;
                let lj = lines[j].clone();
                for p in &mut lines[i] {
                    let (d, q, _) = nearest_on_line(*p, &lj);
                    if (6.0..=28.0).contains(&d) {
                        *p = ((p.0 + q.0) * 0.5, (p.1 + q.1) * 0.5);
                    }
                }
                widths[i] = widths[i].max(avg_sep.clamp(8.0, 12.0));
                drop[j] = true;
            }
        }
    }
    let out_lines: Vec<_> = lines.iter().zip(&drop).filter(|(_, d)| !**d).map(|(l, _)| l.clone()).collect();
    let out_widths: Vec<_> = widths.into_iter().zip(drop).filter(|(_, d)| !*d).map(|(w, _)| w).collect();
    (out_lines, out_widths)
}

/// Straightens road segments that cross water (bridges) so shoreline edges don't kink them.
fn straighten_bridges(l: &mut Vec<(f32, f32)>, wm: &[bool], w: usize, h: usize, sx: f32, sy: f32) {
    if l.len() < 3 {
        return;
    }
    let is_wet = |p: (f32, f32)| {
        let xi = ((p.0 / sx).floor() as isize).clamp(0, w as isize - 1) as usize;
        let yi = ((p.1 / sy).floor() as isize).clamp(0, h as isize - 1) as usize;
        wm[yi * w + xi]
    };
    let mut out = Vec::with_capacity(l.len());
    let mut i = 0;
    while i < l.len() {
        out.push(l[i]);
        if i + 1 < l.len() && !is_wet(l[i]) && is_wet(l[i + 1]) {
            if let Some(exit) = (i + 2..l.len()).find(|&k| !is_wet(l[k])) {
                let span = (l[exit].0 - l[i].0).hypot(l[exit].1 - l[i].1);
                if span < 250.0 {
                    i = exit;
                    continue;
                }
            }
        }
        i += 1;
    }
    *l = out;
}

fn segments_intersect(a: (f32, f32), b: (f32, f32), c: (f32, f32), d: (f32, f32)) -> bool {
    let cross = |o: (f32, f32), p: (f32, f32), q: (f32, f32)| (p.0 - o.0) * (q.1 - o.1) - (p.1 - o.1) * (q.0 - o.0);
    let on_seg = |o: (f32, f32), p: (f32, f32), q: (f32, f32)| {
        q.0 >= o.0.min(p.0) - 1e-4 && q.0 <= o.0.max(p.0) + 1e-4 && q.1 >= o.1.min(p.1) - 1e-4 && q.1 <= o.1.max(p.1) + 1e-4
    };
    let (d1, d2, d3, d4) = (cross(c, d, a), cross(c, d, b), cross(a, b, c), cross(a, b, d));
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0)) && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0)) {
        return true;
    }
    (d1.abs() < 1e-4 && on_seg(c, d, a))
        || (d2.abs() < 1e-4 && on_seg(c, d, b))
        || (d3.abs() < 1e-4 && on_seg(a, b, c))
        || (d4.abs() < 1e-4 && on_seg(a, b, d))
}

fn ray_hit_line(p: (f32, f32), dir: (f32, f32), max_dist: f32, l: &[(f32, f32)]) -> Option<(f32, (f32, f32))> {
    let mut best: Option<(f32, (f32, f32))> = None;
    for s in l.windows(2) {
        let (ax, ay) = s[0];
        let (sx, sy) = (s[1].0 - ax, s[1].1 - ay);
        let denom = dir.0 * sy - dir.1 * sx;
        if denom.abs() < 1e-5 {
            continue;
        }
        let (dx, dy) = (ax - p.0, ay - p.1);
        let t = (dx * sy - dy * sx) / denom;
        let u = (dx * dir.1 - dy * dir.0) / denom;
        if t > 0.05 && t <= max_dist && (-0.01..=1.01).contains(&u) {
            let uc = u.clamp(0.0, 1.0);
            let q = (ax + uc * sx, ay + uc * sy);
            let d = (q.0 - p.0).hypot(q.1 - p.1);
            if d <= max_dist && best.is_none_or(|b| d < b.0) {
                best = Some((d, q));
            }
        }
    }
    best
}

fn crosses_water_seg(a: (f32, f32), b: (f32, f32), water: (&[bool], usize, usize, f32, f32)) -> bool {
    let (wm, w, h, sx, sy) = water;
    let is_wet = |p: (f32, f32)| {
        let xi = ((p.0 / sx).floor() as isize).clamp(0, w as isize - 1) as usize;
        let yi = ((p.1 / sy).floor() as isize).clamp(0, h as isize - 1) as usize;
        wm[yi * w + xi]
    };
    let len = (b.0 - a.0).hypot(b.1 - a.1);
    let step = (sx.min(sy) * 0.5).max(0.5);
    let n = (len / step).ceil().max(2.0) as usize;
    (0..=n).any(|k| {
        let t = k as f32 / n as f32;
        is_wet((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t))
    })
}

fn crosses_rail_seg(a: (f32, f32), b: (f32, f32), rails: &[Vec<(f32, f32)>]) -> bool {
    rails.iter().any(|r| r.windows(2).any(|s| segments_intersect(a, b, s[0], s[1])))
}

/// Snaps dangling road endpoints within `max_snap` metres onto another road segment or endpoint,
/// preferring the forward tangent intersection and refusing to cross water or rail boundaries (#535).
fn snap_junctions(lines: &mut [Vec<(f32, f32)>], max_snap: f32, water: Option<(&[bool], usize, usize, f32, f32)>, rails: &[Vec<(f32, f32)>]) {
    const CONNECTED_EPS: f32 = 0.5;
    for i in 0..lines.len() {
        if lines[i].len() < 2 {
            continue;
        }
        for is_start in [true, false] {
            let p = if is_start { lines[i][0] } else { *lines[i].last().unwrap() };
            let already_connected = (0..lines.len())
                .any(|j| j != i && lines[j].len() >= 2 && nearest_on_line(p, &lines[j]).0 <= CONNECTED_EPS);
            if already_connected {
                continue;
            }
            let tangent = end_tangent(&lines[i], is_start);
            let mut best: Option<(f32, (f32, f32))> = None;
            for j in 0..lines.len() {
                if i == j || lines[j].len() < 2 {
                    continue;
                }
                let candidate = tangent
                    .and_then(|t| ray_hit_line(p, t, max_snap, &lines[j]))
                    .or_else(|| {
                        let (d, q, _) = nearest_on_line(p, &lines[j]);
                        if d <= max_snap {
                            let ok_dir = tangent.is_none_or(|t| (q.0 - p.0) * t.0 + (q.1 - p.1) * t.1 >= -0.3 * d);
                            ok_dir.then_some((d, q))
                        } else {
                            None
                        }
                    });
                let Some((_d, mut q)) = candidate else { continue };
                for ep in [lines[j][0], *lines[j].last().unwrap()] {
                    if (ep.0 - q.0).hypot(ep.1 - q.1) <= 2.0 && (ep.0 - p.0).hypot(ep.1 - p.1) <= max_snap {
                        q = ep;
                    }
                }
                let d = (q.0 - p.0).hypot(q.1 - p.1);
                if d <= CONNECTED_EPS || d > max_snap {
                    continue;
                }
                if water.is_some_and(|wm| crosses_water_seg(p, q, wm)) || crosses_rail_seg(p, q, rails) {
                    continue;
                }
                if best.is_none_or(|b| d < b.0) {
                    best = Some((d, q));
                }
            }
            if let Some((_, q)) = best {
                if is_start {
                    lines[i].insert(0, q);
                } else {
                    lines[i].push(q);
                }
            }
        }
    }
}

/// Gentle corner smoothing while keeping endpoints fixed.
fn smooth_line(l: &[(f32, f32)]) -> Vec<(f32, f32)> {
    if l.len() < 3 {
        return l.to_vec();
    }
    let mut out = Vec::with_capacity(l.len());
    out.push(l[0]);
    for w in l.windows(3) {
        out.push((
            0.25 * w[0].0 + 0.5 * w[1].0 + 0.25 * w[2].0,
            0.25 * w[0].1 + 0.5 * w[1].1 + 0.25 * w[2].1,
        ));
    }
    out.push(*l.last().unwrap());
    out
}

/// Detects large contiguous low-variance paved regions (parking lots) and returns (pixel_mask, polygons_in_m).
fn detect_paved(
    rgb: &[u8],
    w: usize,
    h: usize,
    sx: f32,
    sy: f32,
    colours: &[[u8; 3]],
    water: Option<&[bool]>,
    borders: &[Vec<(f32, f32)>],
    without: &[Vec<(f32, f32)>],
) -> (Vec<bool>, Vec<Vec<(f32, f32)>>) {
    let n = w * h;
    let mut cand = vec![false; n];
    cand.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, out) in row.iter_mut().enumerate() {
            if water.is_some_and(|wm| wm[y * w + x]) {
                continue;
            }
            let p = &rgb[(y * w + x) * 3..(y * w + x) * 3 + 3];
            let c = [p[0] as f32, p[1] as f32, p[2] as f32];
            if closeness(c, colours) < 0.35 {
                continue;
            }
            // Check low local spread in 3x3 neighbourhood.
            let mut sum = 0f32;
            let mut sum2 = 0f32;
            let mut cnt = 0f32;
            for dy in -1..=1i32 {
                for dx in -1..=1i32 {
                    let xx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                    let yy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                    let q = &rgb[(yy * w + xx) * 3..(yy * w + xx) * 3 + 3];
                    let l = (q[0] as f32 + q[1] as f32 + q[2] as f32) / 3.0;
                    sum += l;
                    sum2 += l * l;
                    cnt += 1.0;
                }
            }
            let var = (sum2 / cnt - (sum / cnt).powi(2)).max(0.0);
            if var < 100.0 {
                *out = true;
            }
        }
    });

    // Morphological erosion (r = 6 px = 12 m radius) erases all roads while keeping wide paved lots.
    let erode_r = 6i32;
    let mut eroded = vec![false; n];
    eroded.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        if (y as i32) < erode_r || (y as i32) >= h as i32 - erode_r {
            return;
        }
        for x in (erode_r as usize)..w.saturating_sub(erode_r as usize) {
            let mut all = true;
            'outer: for dy in -erode_r..=erode_r {
                for dx in -erode_r..=erode_r {
                    if dx * dx + dy * dy <= erode_r * erode_r && !cand[(y as i32 + dy) as usize * w + (x as i32 + dx) as usize] {
                        all = false;
                        break 'outer;
                    }
                }
            }
            row[x] = all;
        }
    });
    if !eroded.iter().any(|b| *b) {
        return (vec![false; n], Vec::new());
    }

    // Dilate surviving cores back by r = 7 px.
    let dilate_r = 7i32;
    let mut opened = vec![false; n];
    for y in 0..h {
        for x in 0..w {
            if !eroded[y * w + x] {
                continue;
            }
            for dy in -dilate_r..=dilate_r {
                for dx in -dilate_r..=dilate_r {
                    if dx * dx + dy * dy <= dilate_r * dilate_r {
                        let nx = x as i32 + dx;
                        let ny = y as i32 + dy;
                        if nx >= 0 && ny >= 0 && nx < w as i32 && ny < h as i32 {
                            opened[ny as usize * w + nx as usize] = true;
                        }
                    }
                }
            }
        }
    }

    // Connected components of `opened`: keep large non-road paved lots.
    let mut seen = vec![false; n];
    let mut mask = vec![false; n];
    let mut polys = Vec::new();
    for start in 0..n {
        if !opened[start] || seen[start] {
            continue;
        }
        let mut comp = Vec::new();
        let mut stack = vec![start];
        seen[start] = true;
        while let Some(c) = stack.pop() {
            comp.push(c);
            let (x, y) = (c % w, c / w);
            for (nx, ny) in [
                (x.wrapping_sub(1), y),
                (x + 1, y),
                (x, y.wrapping_sub(1)),
                (x, y + 1),
            ] {
                if nx < w && ny < h {
                    let ni = ny * w + nx;
                    if opened[ni] && !seen[ni] {
                        seen[ni] = true;
                        stack.push(ni);
                    }
                }
            }
        }
        if comp.len() < 220 {
            continue;
        }
        let (mut mx, mut my) = (0.0f32, 0.0f32);
        for &c in &comp {
            mx += (c % w) as f32 + 0.5;
            my += (c / w) as f32 + 0.5;
        }
        mx = mx / comp.len() as f32 * sx;
        my = my / comp.len() as f32 * sy;
        if !borders.iter().any(|b| point_in_poly(mx, my, b)) || without.iter().any(|b| point_in_poly(mx, my, b)) {
            continue;
        }
        for &c in &comp {
            mask[c] = true;
        }
        // Convex hull of boundary pixels gives a clean polygon for rendering.
        let mut pts: Vec<(f32, f32)> = comp
            .iter()
            .filter(|&&c| {
                let (x, y) = (c % w, c / w);
                x == 0 || y == 0 || x + 1 == w || y + 1 == h || !opened[c - 1] || !opened[c + 1] || !opened[c - w] || !opened[c + w]
            })
            .map(|&c| (((c % w) as f32 + 0.5) * sx, ((c / w) as f32 + 0.5) * sy))
            .collect();
        if pts.len() >= 3 {
            pts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
            let cross = |o: (f32, f32), a: (f32, f32), b: (f32, f32)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
            let mut hull = Vec::new();
            for &p in &pts {
                while hull.len() >= 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
                    hull.pop();
                }
                hull.push(p);
            }
            let lower_len = hull.len();
            for &p in pts.iter().rev() {
                while hull.len() > lower_len && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
                    hull.pop();
                }
                hull.push(p);
            }
            hull.pop();
            if hull.len() >= 3 {
                polys.push(hull);
            }
        }
    }
    (mask, polys)
}

/// Detects dark neutral low-curvature railroad tracks that don't duplicate existing roads.
fn detect_railroads(
    rgb: &[u8],
    w: usize,
    h: usize,
    sx: f32,
    sy: f32,
    borders: &[Vec<(f32, f32)>],
    without: &[Vec<(f32, f32)>],
    water: Option<&[bool]>,
    existing_roads: &[Vec<(f32, f32)>],
) -> Vec<Vec<(f32, f32)>> {
    let rail_colours = &[[52, 52, 52], [72, 70, 68]];
    let (mut s, dir) = ribbons(rgb, w, h, rail_colours, 12, water);
    s.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
        for (i, v) in row.iter_mut().enumerate() {
            if *v <= 0.0 {
                continue;
            }
            let p = &rgb[(j * w + i) * 3..(j * w + i) * 3 + 3];
            let max_c = p[0].max(p[1]).max(p[2]);
            let min_c = p[0].min(p[1]).min(p[2]);
            let l = (p[0] as f32 + p[1] as f32 + p[2] as f32) / 3.0;
            // Railroads are dark and nearly neutral (low chroma).
            if max_c - min_c > 24 || l < 22.0 || l > 105.0 {
                *v = 0.0;
                continue;
            }
            let inside = |b: &Vec<(f32, f32)>| point_in_poly((i as f32 + 0.5) * sx, (j as f32 + 0.5) * sy, b);
            if !borders.iter().any(inside) || without.iter().any(inside) {
                *v = 0.0;
            }
        }
    });
    let rail_params = Params { seed: 1.8, low: 0.6, mean: 1.15, min_len: 90.0, gap: 12.0 };
    let mut rails: Vec<Vec<(f32, f32)>> = trace(&s, &dir, w, h, &rail_params)
        .into_iter()
        .map(|l| l.into_iter().map(|(x, y)| ((x + 0.5) * sx, (y + 0.5) * sy)).collect::<Vec<_>>())
        .filter(|l| line_len(l) >= 240.0)
        .collect();
    rails = bridge_gaps(rails, 45.0);
    // Keep only low-curvature tracks that don't overlap existing roads.
    rails.retain(|l| {
        if l.len() < 3 {
            return false;
        }
        let straight = (l.last().unwrap().0 - l[0].0).hypot(l.last().unwrap().1 - l[0].1);
        let total = line_len(l).max(1.0);
        if straight / total < 0.65 {
            return false;
        }
        let overlap = l
            .iter()
            .filter(|&&p| existing_roads.iter().any(|r| nearest_on_line(p, r).0 < 12.0))
            .count();
        overlap * 3 < l.len()
    });
    rails
}

fn default_kind_width(kind: RoadKind, est: f32) -> f32 {
    match kind {
        RoadKind::Highway => est.max(9.0),
        RoadKind::Secondary => 5.5,
        RoadKind::Minor => 3.5,
        RoadKind::Railroad => 3.0,
    }
}

fn classify_lines(
    lines: &[Vec<(f32, f32)>],
    rgb: &[u8],
    w: usize,
    h: usize,
    width: f32,
    height: f32,
    colours: &[[u8; 3]],
    widths: &[f32],
) -> Vec<RoadKind> {
    let sample = |x: f32, y: f32| -> [f32; 3] {
        let xi = ((x / width) * w as f32).floor().clamp(0.0, w as f32 - 1.0) as usize;
        let yi = ((y / height) * h as f32).floor().clamp(0.0, h as f32 - 1.0) as usize;
        let p = &rgb[(yi * w + xi) * 3..(yi * w + xi) * 3 + 3];
        [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]
    };
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if widths.get(i).copied().unwrap_or(5.5) >= 8.0 {
                return RoadKind::Highway;
            }
            let mut red_hits = 0.0f32;
            let mut all = 0.0f32;
            let mut mean_rgb = [0.0f32; 3];
            let mut cnt = 0.0f32;
            for s in l.windows(2) {
                let len = (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1);
                for k in 0..4 {
                    let t = k as f32 / 4.0;
                    let c = sample(s[0].0 + (s[1].0 - s[0].0) * t, s[0].1 + (s[1].1 - s[0].1) * t);
                    all += len;
                    if c[0] - (c[1] + c[2]) * 0.5 > 0.32 * c[0].max(0.2) && (c[1] - c[2]).abs() < 0.16 * c[0] {
                        red_hits += len;
                    }
                    for ch in 0..3 {
                        mean_rgb[ch] += c[ch] * 255.0;
                    }
                    cnt += 1.0;
                }
            }
            if red_hits > all * 0.5 {
                return RoadKind::Highway;
            }
            if cnt > 0.0 && colours.len() > 1 {
                mean_rgb = mean_rgb.map(|v| v / cnt);
                let luma = (mean_rgb[0] + mean_rgb[1] + mean_rgb[2]) / 3.0;
                let warm = mean_rgb[0] - mean_rgb[2];
                // Warm/dark dirt tones vs pale/neutral paved tones.
                if luma < 115.0 && warm > 14.0 {
                    return RoadKind::Minor;
                }
            }
            RoadKind::Secondary
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 800 x 800 m at 2 m per pixel: grassland with some noise, a road (pale) curving across, and a
    /// river (blue) beside it.
    fn picture() -> (Vec<u8>, usize) {
        let n = 400;
        let mut rgb = Vec::with_capacity(n * n * 3);
        for y in 0..n {
            for x in 0..n {
                let noise = ((x * 7919 + y * 104_729) % 17) as u8;
                let road = 150.0 + 30.0 * (x as f32 / 90.0).sin();
                let c = if (y as f32 - road).abs() < 3.0 {
                    [180, 170, 150]
                } else if (y as f32 - road - 60.0).abs() < 4.0 {
                    [60, 90, 140]
                } else {
                    [80 + noise, 100 + noise, 50 + noise]
                };
                rgb.extend_from_slice(&c);
            }
        }
        (rgb, n)
    }

    #[test]
    fn finds_the_road_and_not_the_river() {
        let (rgb, n) = picture();
        let r = detect(&rgb, (n, n), (800.0, 800.0), &[], &[[180, 170, 150]], None, None);
        let len: f32 = r.lines.iter().flat_map(|l| l.windows(2)).map(|s| (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1)).sum();
        assert!((650.0..950.0).contains(&len), "length {len}");
        for (x, y) in r.lines.iter().flatten() {
            let road = 2.0 * (150.0 + 30.0 * (x / 2.0 / 90.0).sin());
            assert!((y - road).abs() < 12.0, "({x}, {y}) is off the road at {road}");
        }
    }

    #[test]
    fn rough_points_are_pulled_onto_the_road() {
        // a road-like stripe along y = 50, and points up to 6 px off it
        let (w, h) = (200, 100);
        let s: Vec<f32> = (0..w * h).map(|c| if c / w == 50 { 1.5 } else { 0.0 }).collect();
        let l = follow(&s, w, h, &[(10.0, 46.0), (100.0, 56.0), (190.0, 47.0)]);
        assert!(l.iter().all(|p| (p.1 - 50.0).abs() < 1.5), "{l:?}");
        assert!(l[0].0 < 15.0 && l[l.len() - 1].0 > 185.0);
    }

    #[test]
    fn only_looks_inside_the_border() {
        let (rgb, n) = picture();
        let half = vec![(0.0, 0.0), (400.0, 0.0), (400.0, 800.0), (0.0, 800.0)];
        let r = detect(&rgb, (n, n), (800.0, 800.0), &[half], &[[180, 170, 150]], None, None);
        assert!(!r.lines.is_empty());
        assert!(r.lines.iter().flatten().all(|p| p.0 < 440.0));
    }

    #[test]
    fn suppresses_dirt_riverbank_using_water_mask() {
        let n = 400;
        let mut rgb = Vec::with_capacity(n * n * 3);
        let mut water = vec![false; n * n];
        for y in 0..n {
            for x in 0..n {
                // River along y = 180..220, dirt riverbank along y = 175..180 matching road palette.
                let is_water = (180..220).contains(&y);
                water[y * n + x] = is_water;
                let c = if is_water {
                    [50, 75, 110]
                } else if (175..180).contains(&y) {
                    [106, 88, 75]
                } else {
                    [85, 105, 55]
                };
                rgb.extend_from_slice(&c);
            }
        }
        let r = detect(&rgb, (n, n), (800.0, 800.0), &[], &[[106, 88, 75]], None, Some((&water, n)));
        assert!(r.lines.is_empty(), "expected riverbank to be suppressed, got {:?}", r.lines);
    }

    #[test]
    fn bridges_collinear_shadow_gap_and_merges_parallel_ribbons() {
        let lines = vec![
            vec![(0.0, 100.0), (100.0, 100.0)],
            vec![(135.0, 100.0), (250.0, 100.0)],
        ];
        let bridged = bridge_gaps(lines, 56.0);
        assert_eq!(bridged.len(), 1);
        assert_eq!(bridged[0].len(), 4);

        let parallel = vec![
            vec![(0.0, 100.0), (100.0, 100.0), (200.0, 100.0)],
            vec![(0.0, 114.0), (100.0, 114.0), (200.0, 114.0)],
        ];
        let (merged, widths) = merge_parallel(parallel);
        assert_eq!(merged.len(), 1);
        assert!(widths[0] >= 8.0);
        assert!((merged[0][1].1 - 107.0).abs() < 1.0);
    }

    #[test]
    fn separates_large_paved_parking_lot() {
        let n = 400;
        let mut rgb = Vec::with_capacity(n * n * 3);
        for y in 0..n {
            for x in 0..n {
                let c = if (100..150).contains(&x) && (100..150).contains(&y) {
                    [151, 135, 126]
                } else {
                    [80, 100, 50]
                };
                rgb.extend_from_slice(&c);
            }
        }
        let r = detect(&rgb, (n, n), (800.0, 800.0), &[], &[[151, 135, 126]], None, None);
        assert!(!r.paved.is_empty(), "expected parking lot polygon");
        assert!(r.lines.is_empty(), "expected parking lot not to be traced as roads: {:?}", r.lines);
    }

    #[test]
    fn detects_railroad_without_breaking_crossing_road() {
        let n = 400;
        let mut rgb = Vec::with_capacity(n * n * 3);
        for y in 0..n {
            for x in 0..n {
                // Horizontal road along y = 200, vertical dark neutral railroad along x = 200.
                let is_rail = (198..=201).contains(&x);
                let is_road = (198..=201).contains(&y);
                let c = if is_rail {
                    [52, 52, 52]
                } else if is_road {
                    [180, 170, 150]
                } else {
                    [80, 100, 50]
                };
                rgb.extend_from_slice(&c);
            }
        }
        let r = detect(&rgb, (n, n), (800.0, 800.0), &[], &[[180, 170, 150]], None, None);
        assert!(r.kinds.contains(&RoadKind::Railroad), "expected a railroad: {:?}", r.kinds);
        let road_pts: Vec<_> = r.lines.iter().zip(&r.kinds).filter(|(_, k)| **k != RoadKind::Railroad).flat_map(|(l, _)| l.iter()).collect();
        assert!(!road_pts.is_empty(), "expected crossing road");
        assert!(road_pts.iter().any(|p| p.0 < 100.0) && road_pts.iter().any(|p| p.0 > 700.0), "road should stay continuous across railroad: {road_pts:?}");
    }

    #[test]
    fn map_ids_find_their_colours() {
        for id in ["Narva_f", "Al Basrah", "AlBasrah", "Manicouagan", "OskilRiver", "FoolsRoad"] {
            assert!(palette(id).is_some(), "{id}");
        }
        assert!(palette("JensensRange").is_none());
    }

    #[test]
    fn real_bridges_are_told_from_riverbank_hits() {
        // a river 10 px wide across a 100 x 100 picture at 1 m / px, x in 40..50
        let (w, h) = (100usize, 100usize);
        let wm: Vec<bool> = (0..w * h).map(|i| (40..50).contains(&(i % w))).collect();
        let bridge = vec![(10.0, 50.0), (90.0, 50.0)];
        assert!(crosses_water(&bridge, &wm, w, h, 1.0, 1.0, 3));
        assert!(!is_riverbank_line(&bridge, &wm, w, h, 1.0, 1.0), "sparse vertices still cross the water");
        let bank = vec![(30.0, 10.0), (38.0, 40.0), (39.0, 90.0)];
        assert!(!crosses_water(&bank, &wm, w, h, 1.0, 1.0, 3));
        assert!(is_riverbank_line(&bank, &wm, w, h, 1.0, 1.0));
        let nick = vec![(36.0, 10.0), (40.0, 50.0), (36.0, 90.0)];
        assert!(!crosses_water(&nick, &wm, w, h, 1.0, 1.0, 3), "a brief edge hit is no bridge");
        assert!(!is_riverbank_line(&[(5.0, 5.0), (5.0, 90.0)], &wm, w, h, 1.0, 1.0));
    }

    #[test]
    fn snaps_dangling_spurs_and_respects_water_and_rail_boundaries() {
        // Diagonal spur stopping 10 m short of an east-west highway: snaps along its tangent onto (100, 100).
        let mut lines = vec![
            vec![(0.0, 100.0), (300.0, 100.0)],
            vec![(50.0, 50.0), (92.0, 92.0)],
        ];
        snap_junctions(&mut lines, 15.0, None, &[]);
        let snapped = *lines[1].last().unwrap();
        assert!((snapped.0 - 100.0).abs() < 0.1 && (snapped.1 - 100.0).abs() < 0.1, "got {snapped:?}");

        // Two meeting endpoints within 12 m connect once without duplicating a return segment.
        let mut corner = vec![
            vec![(0.0, 100.0), (94.0, 100.0)],
            vec![(102.0, 106.0), (102.0, 200.0)],
        ];
        snap_junctions(&mut corner, 15.0, None, &[]);
        assert_eq!(*corner[0].last().unwrap(), (102.0, 106.0));
        assert_eq!(corner[1].len(), 2, "second road must not snap back: {:?}", corner[1]);

        // Endpoint already touching one road does not snap across 10 m to a second nearby road.
        let mut connected = vec![
            vec![(0.0, 100.0), (200.0, 100.0)],
            vec![(100.0, 40.0), (100.0, 100.0)],
            vec![(0.0, 110.0), (200.0, 110.0)],
        ];
        snap_junctions(&mut connected, 15.0, None, &[]);
        assert_eq!(connected[1].len(), 2);

        // Water strip at y = 94..98 (1 m/px) blocks snapping across the river.
        let (w, h) = (200usize, 200usize);
        let mut wm = vec![false; w * h];
        for y in 94..98 {
            for x in 0..w {
                wm[y * w + x] = true;
            }
        }
        let mut across_water = vec![
            vec![(0.0, 102.0), (200.0, 102.0)],
            vec![(100.0, 40.0), (100.0, 91.0)],
        ];
        snap_junctions(&mut across_water, 15.0, Some((&wm, w, h, 1.0, 1.0)), &[]);
        assert_eq!(across_water[1].len(), 2, "must not snap across water");

        // Rail line at y = 96 blocks snapping across the tracks.
        let rails = vec![vec![(0.0, 96.0), (200.0, 96.0)]];
        let mut across_rail = vec![
            vec![(0.0, 102.0), (200.0, 102.0)],
            vec![(100.0, 40.0), (100.0, 91.0)],
        ];
        snap_junctions(&mut across_rail, 15.0, None, &rails);
        assert_eq!(across_rail[1].len(), 2, "must not snap across railroad");
    }
}
