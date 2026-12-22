//! Roads read off the map picture (#95, #121). Nobody publishes Squad's road network, so this looks
//! for what a road is on the picture: a ribbon a few metres wide, in the colour that map draws its
//! roads in, that runs on for tens of metres, is even along its length, and differs from the ground
//! on both sides in the same way. Shape alone also finds ridges, field edges and river banks, so a
//! map whose road colours aren't in [`palette`] gets no roads rather than wrong ones.

use squadprob_core::grid::point_in_poly;
use squadprob_core::roads::Roads;
use rayon::prelude::*;

/// Picture scale the detector works at (m per pixel), and its largest side.
pub const PX_M: f32 = 2.0;
pub const MAX_SIDE: usize = 2048;
const DIRS: usize = 16;
/// Bump when a change here should rebuild every map's roads.
pub const VERSION: u32 = 1;

/// The colours a map's picture draws its roads in, picked by eye from the September 2026 SquadCalc
/// basemaps (Belaya: the wiki's). None for maps not looked at yet and for the training ranges.
pub fn palette(map_id: &str) -> Option<&'static [[u8; 3]]> {
    let id: String = map_id.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    const MAPS: &[(&str, &[[u8; 3]])] = &[
        ("albasrah", &[[79, 62, 47], [108, 83, 57]]),
        ("anvil", &[[108, 107, 99]]),
        ("belaya", &[[42, 39, 33]]),
        ("blackcoast", &[[131, 122, 109], [146, 85, 79]]),
        ("chora", &[[208, 202, 194], [191, 183, 170]]),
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
        ("sanxian", &[[113, 98, 72], [118, 97, 77]]),
        ("skorpo", &[[183, 184, 168], [195, 192, 186], [160, 161, 141]]),
        ("sumari", &[[142, 132, 121], [167, 157, 147]]),
        ("tallil", &[[105, 92, 74], [142, 126, 103]]),
        ("yehorivka", &[[135, 121, 108], [141, 66, 58]]),
    ];
    MAPS.iter().find(|(k, _)| id.starts_with(k)).map(|(_, c)| *c)
}

/// How much a colour looks like one of the road colours, 0..1. Hue counts for more than brightness,
/// which shading changes along a road.
fn closeness(c: [f32; 3], roads: &[[u8; 3]]) -> f32 {
    let split = |c: [f32; 3]| {
        let l = (c[0] + c[1] + c[2]) / 3.0;
        [(c[0] - l) * 2.0, (c[1] - l) * 2.0, (c[2] - l) * 2.0, l * 0.6]
    };
    let a = split(c);
    let d2 = roads
        .iter()
        .map(|r| {
            let b = split([r[0] as f32, r[1] as f32, r[2] as f32]);
            (0..4).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>()
        })
        .fold(f32::MAX, f32::min);
    (-d2 / (2.0 * 9.0 * 9.0)).exp()
}

/// The roads of a map `width` x `height` metres, from its picture resampled to [`working_size`]
/// (RGB8). `borders` are the playable areas of the map's layers: roads are only looked for inside
/// one, and the border line some pictures draw is left out.
pub fn detect(rgb: &[u8], (w, h): (usize, usize), (width, height): (f32, f32), borders: &[Vec<(f32, f32)>], colours: &[[u8; 3]]) -> Roads {
    let (sx, sy) = (width / w as f32, height / h as f32);
    let mut borders: Vec<Vec<(f32, f32)>> = borders.iter().filter(|b| b.len() >= 3).cloned().collect();
    if borders.is_empty() {
        // the layers name none (Fool's Road, for one, still draws it): a little in from the edge
        let (a, b) = (width * 0.02, height * 0.02);
        borders.push(vec![(a, b), (width - a, b), (width - a, height - b), (a, height - b)]);
    }
    let (mut s, dir) = ribbons(rgb, w, h, colours);
    s.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
        for (i, v) in row.iter_mut().enumerate() {
            if *v > 0.0 && !borders.iter().any(|b| point_in_poly((i as f32 + 0.5) * sx, (j as f32 + 0.5) * sy, b)) {
                *v = 0.0;
            }
        }
    });
    let lines = trace(&s, &dir, w, h, &Params::default())
        .into_iter()
        .map(|l| l.into_iter().map(|(x, y)| ((x + 0.5) * sx, (y + 0.5) * sy)).collect::<Vec<_>>())
        .filter(|l| {
            let along = l.iter().filter(|p| borders.iter().any(|b| edge_dist(**p, b) < 14.0)).count();
            along * 2 < l.len()
        })
        .collect();
    Roads { lines: connected(lines, 300.0).iter().map(|l| simplify(l, 1.0)).collect() }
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
fn ribbons(rgb: &[u8], w: usize, h: usize, colours: &[[u8; 3]]) -> (Vec<f32>, Vec<u8>) {
    let n = w * h;
    let half = 10i32;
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
                    let at = |sx: i32| {
                        let xx = (x as i32 + ox * sx).clamp(0, w as i32 - 1) as usize;
                        let yy = (y as i32 + oy * sx).clamp(0, h as i32 - 1) as usize;
                        line[yy * w + xx]
                    };
                    let (l, r) = (at(1), at(-1));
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
        let r = detect(&rgb, (n, n), (800.0, 800.0), &[], &[[180, 170, 150]]);
        let len: f32 = r.lines.iter().flat_map(|l| l.windows(2)).map(|s| (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1)).sum();
        assert!((650.0..950.0).contains(&len), "length {len}");
        for (x, y) in r.lines.iter().flatten() {
            let road = 2.0 * (150.0 + 30.0 * (x / 2.0 / 90.0).sin());
            assert!((y - road).abs() < 12.0, "({x}, {y}) is off the road at {road}");
        }
    }

    #[test]
    fn only_looks_inside_the_border() {
        let (rgb, n) = picture();
        let half = vec![(0.0, 0.0), (400.0, 0.0), (400.0, 800.0), (0.0, 800.0)];
        let r = detect(&rgb, (n, n), (800.0, 800.0), &[half], &[[180, 170, 150]]);
        assert!(!r.lines.is_empty());
        assert!(r.lines.iter().flatten().all(|p| p.0 < 440.0));
    }

    #[test]
    fn map_ids_find_their_colours() {
        for id in ["Narva_f", "Al Basrah", "AlBasrah", "Manicouagan", "OskilRiver", "FoolsRoad"] {
            assert!(palette(id).is_some(), "{id}");
        }
        assert!(palette("JensensRange").is_none());
    }
}
