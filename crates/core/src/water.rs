//! Water on the redrawn map (#174). The game's pictures paint it green, brown, navy, teal or nearly
//! black depending on the map, so no colour rule finds it everywhere. Instead each map has a few places
//! and lines marked by hand (`water/places.rs`); from there the water spreads over ground of the same
//! colour that isn't higher, which gives its true outline.

pub mod hydrology;
mod places;

use crate::topo::{box_blur, height_at, picture_at, Rgb};
use rayon::prelude::*;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

/// Pixels across the working grid.
pub const RES: usize = 1536;
/// Water doesn't climb more than this above the place it spreads from, metres.
const CLIMB: f32 = 3.0;

struct Places {
    /// Open water: spreads as far as the colour holds.
    seeds: &'static [(i32, i32)],
    /// Largest colour difference it spreads over (of 255, on a picture of ordinary brightness).
    spread: f32,
    /// On maps where only water is bluish: how much more blue than red still counts as water, which
    /// takes in the pale shallows. Infinite elsewhere.
    cool: f32,
    /// How far the bed may rise above a marked place, metres: seas and lakes slope up to their shores,
    /// on other maps higher ground of the same colour is a field.
    bed: f32,
    /// Rivers and narrow arms, as rough lines. They are pulled onto the water, and it spreads no
    /// further than `reach` metres from them.
    lines: &'static [&'static [(i32, i32)]],
    line_spread: f32,
    reach: f32,
}

/// The water of a map as a RES x RES grid over the picture, or None where nothing is marked.
/// `corners` are the picture's in world metres (x0, y0, x1, y1).
pub fn find(map_id: &str, picture: (&[u8], usize, usize), heights: Option<(&[f32], usize, usize)>, corners: [f32; 4]) -> Option<Vec<bool>> {
    let id = match map_id.to_lowercase().as_str() {
        "pacific" => "pacificprovinggrounds".to_string(),
        s => s.to_string(),
    };
    let Some(entry) = places::MAPS.iter().find(|m| m.0 == id) else {
        // Fallback only (#492): when a map has no manual entry in water/places.rs, derive water from heightmap hydrology.
        return heights.and_then(|hs| hydrology::fallback_water(hs, corners, RES));
    };
    let p = &entry.1;
    let n = RES;
    let (w, h) = (corners[2] - corners[0], corners[3] - corners[1]);
    let to_grid = |&(x, y): &(i32, i32)| (((x as f32 - corners[0]) / w * n as f32) as isize, ((y as f32 - corners[1]) / h * n as f32) as isize);
    let on = |(x, y): (isize, isize)| x >= 0 && y >= 0 && x < n as isize && y < n as isize;

    let uv = |i: usize| (((i % n) as f32 + 0.5) / n as f32, ((i / n) as f32 + 0.5) / n as f32);
    let raw: Vec<Rgb> = (0..n * n).into_par_iter().map(|i| { let (u, v) = uv(i); picture_at(picture, u, v) }).collect();
    let ch: Vec<Vec<f32>> = (0..3)
        .into_par_iter()
        .map(|k| {
            let mut c: Vec<f32> = raw.iter().map(|p| p[k]).collect();
            let mut tmp = Vec::new();
            box_blur(&mut c, n, n, 1, &mut tmp);
            box_blur(&mut c, n, n, 1, &mut tmp);
            c
        })
        .collect();
    // brought to an ordinary brightness, so one spread means the same on dark and light pictures
    let mut some: Vec<f32> = ch.iter().flat_map(|c| c.iter().step_by(97).copied()).collect();
    some.sort_by(|a, b| a.total_cmp(b));
    let gain = 255.0 * (0.51 / some[some.len() / 2].max(0.01)).min(3.0);
    let pic: Vec<Rgb> = (0..n * n).map(|i| [ch[0][i] * gain, ch[1][i] * gain, ch[2][i] * gain]).collect();
    let ground: Option<Vec<f32>> = heights.map(|hs| (0..n * n).into_par_iter().map(|i| { let (u, v) = uv(i); height_at(hs, u, v) }).collect());

    let mut wet = vec![false; n * n];
    for s in p.seeds.iter().map(to_grid).filter(|s| on(*s)) {
        let near: Vec<usize> = around(s, 2, n).collect();
        spread(&mut wet, &pic, ground.as_deref(), &near, p.spread, p.cool, p.bed);
    }
    let reach = (p.reach / w * n as f32).max(3.0);
    for l in p.lines {
        let l: Vec<(isize, isize)> = l.iter().map(to_grid).collect();
        // the stretches of the line that are on this picture
        for part in l.split(|q| !on(*q)).filter(|p| p.len() > 1) {
            river(&mut wet, &pic, ground.as_deref(), part, p.line_spread, p.cool, reach);
        }
    }
    Some(close(wet, n))
}

fn around((x, y): (isize, isize), r: isize, n: usize) -> impl Iterator<Item = usize> {
    (-r..=r).flat_map(move |dy| (-r..=r).map(move |dx| (x + dx, y + dy))).filter(move |(x, y)| *x >= 0 && *y >= 0 && *x < n as isize && *y < n as isize).map(move |(x, y)| y as usize * n + x as usize)
}

fn differ(a: Rgb, b: Rgb) -> f32 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>().sqrt()
}

/// The middle colour of some pixels, channel by channel.
fn middle(pic: &[Rgb], of: &[usize]) -> Rgb {
    std::array::from_fn(|k| {
        let mut v: Vec<f32> = of.iter().map(|i| pic[*i][k]).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        v[v.len() / 2]
    })
}

fn neighbours(i: usize, n: usize) -> impl Iterator<Item = usize> {
    let (x, y) = (i % n, i / n);
    [(x > 0).then(|| i - 1), (x + 1 < n).then(|| i + 1), (y > 0).then(|| i - n), (y + 1 < n).then(|| i + n)].into_iter().flatten()
}

fn spread(wet: &mut [bool], pic: &[Rgb], ground: Option<&[f32]>, from: &[usize], tol: f32, cool: f32, rise: f32) {
    let c = middle(pic, from);
    let bed = ground.map(|g| g[from[from.len() / 2]]);
    let under = |j: usize, by: f32| bed.is_none_or(|b| ground.unwrap()[j] < b + by);
    let mut seen = vec![false; pic.len()];
    let mut todo: Vec<usize> = from.to_vec();
    while let Some(i) = todo.pop() {
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        wet[i] = true;
        todo.extend(neighbours(i, RES).filter(|&j| !seen[j] && (differ(pic[j], c) < tol && under(j, rise) || pic[j][2] - pic[j][0] > cool && under(j, CLIMB))));
    }
}

fn river(wet: &mut [bool], pic: &[Rgb], ground: Option<&[f32]>, line: &[(isize, isize)], tol: f32, cool: f32, reach: f32) {
    let n = RES;
    let marks: Vec<Vec<usize>> = line.iter().map(|p| around(*p, 1, n).collect()).collect();
    // the cheapest way through pixels of the river's colour, from mark to mark
    let mut path: Vec<usize> = Vec::new();
    for k in 0..line.len() - 1 {
        // colour of the marks round this stretch; one that missed the water is outvoted
        let near: Vec<usize> = marks[k.saturating_sub(2)..(k + 4).min(marks.len())].iter().flatten().copied().collect();
        let c = middle(pic, &near);
        let from = path.last().copied().unwrap_or(line[k].1 as usize * n + line[k].0 as usize);
        path.extend(cheapest(pic, c, tol, from, line[k], line[k + 1], reach));
    }
    if path.is_empty() {
        return;
    }
    // each pixel near the river belongs to the nearest place on it, and is compared with the river there
    let half = (n / 60).max(4);
    let colour: Vec<Rgb> = (0..path.len()).into_par_iter().map(|i| middle(pic, &path[i.saturating_sub(half)..(i + half).min(path.len())])).collect();
    let mut level: Vec<f32> = ground.map(|g| path.iter().map(|i| g[*i]).collect()).unwrap_or_default();
    if !level.is_empty() {
        // a bridge or bank on the way doesn't lift the water
        let l = level.clone();
        for (i, v) in level.iter_mut().enumerate() {
            let mut s = l[i.saturating_sub(half)..(i + half).min(l.len())].to_vec();
            s.sort_by(|a, b| a.total_cmp(b));
            *v = s[s.len() / 2];
        }
    }
    let mut owner = vec![u32::MAX; n * n];
    let mut todo = VecDeque::new();
    for (k, &i) in path.iter().enumerate() {
        wet[i] = true;
        if owner[i] == u32::MAX {
            owner[i] = k as u32;
            todo.push_back(i);
        }
    }
    while let Some(i) = todo.pop_front() {
        let k = owner[i] as usize;
        for j in neighbours(i, n) {
            let p = path[k];
            let d = ((j % n) as f32 - (p % n) as f32).hypot((j / n) as f32 - (p / n) as f32);
            if owner[j] == u32::MAX && d <= reach && (differ(pic[j], colour[k]) < tol || pic[j][2] - pic[j][0] > cool) && level.get(k).is_none_or(|l| ground.unwrap()[j] < l + CLIMB) {
                owner[j] = k as u32;
                wet[j] = true;
                todo.push_back(j);
            }
        }
    }
}

/// Dijkstra between two marks, kept within a corridor round the straight line between them.
fn cheapest(pic: &[Rgb], c: Rgb, tol: f32, from: usize, a: (isize, isize), b: (isize, isize), reach: f32) -> Vec<usize> {
    let n = RES;
    let m = (reach * 1.5 + 12.0) as isize;
    let (fx, fy) = ((from % n) as isize, (from / n) as isize);
    let (x0, y0) = ((a.0.min(b.0).min(fx) - m).max(0), (a.1.min(b.1).min(fy) - m).max(0));
    let (x1, y1) = ((a.0.max(b.0).max(fx) + m).min(n as isize - 1), (a.1.max(b.1).max(fy) + m).min(n as isize - 1));
    let (w, h) = ((x1 - x0 + 1) as usize, (y1 - y0 + 1) as usize);
    let cost = |i: usize| {
        let d = differ(pic[(y0 as usize + i / w) * n + x0 as usize + i % w], c) / tol;
        10 + (d * d * 60.0).min(400.0) as u32
    };
    let start = (fy - y0) as usize * w + (fx - x0) as usize;
    // any water-coloured pixel close to the next mark will do, so a mark may miss a little
    let end = {
        let r = (reach * 0.5).clamp(2.0, 8.0) as isize;
        let (x, y) = b;
        around((x, y), r, n)
            .map(|i| ((i / n - y0 as usize) * w + i % n - x0 as usize, ((i % n) as f32 - x as f32).hypot((i / n) as f32 - y as f32)))
            .min_by(|p, q| (cost(p.0) as f32 + p.1 * 4.0).total_cmp(&(cost(q.0) as f32 + q.1 * 4.0)))
            .map(|p| p.0)
            .unwrap_or((y - y0) as usize * w + (x - x0) as usize)
    };
    let mut best = vec![u32::MAX; w * h];
    let mut back = vec![u32::MAX; w * h];
    let mut heap = BinaryHeap::from([Reverse((0u32, start))]);
    best[start] = 0;
    while let Some(Reverse((d, i))) = heap.pop() {
        if i == end {
            break;
        }
        if d > best[i] {
            continue;
        }
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
            let (x, y) = (x + dx, y + dy);
            if x < 0 || y < 0 || x >= w as isize || y >= h as isize {
                continue;
            }
            let j = y as usize * w + x as usize;
            let e = d + if dx != 0 && dy != 0 { cost(j) * 7 / 5 } else { cost(j) };
            if e < best[j] {
                best[j] = e;
                back[j] = i as u32;
                heap.push(Reverse((e, j)));
            }
        }
    }
    let mut out = Vec::new();
    let mut i = end;
    while i != start && back[i] != u32::MAX {
        out.push((y0 as usize + i / w) * n + x0 as usize + i % w);
        i = back[i] as usize;
    }
    out.reverse();
    out
}

/// Closes the gaps a wave, a boat or a reed leaves (up to four pixels across).
fn close(v: Vec<bool>, n: usize) -> Vec<bool> {
    let pass = |v: &[bool], to: bool| -> Vec<bool> { (0..n * n).into_par_iter().map(|i| if v[i] == to || neighbours(i, n).any(|j| v[j] == to) { to } else { !to }).collect() };
    let grown = pass(&pass(&v, true), true);
    pass(&pass(&grown, false), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_river_is_found_from_a_rough_line() {
        // a winding 40 px river, darker to the south, on speckled ground; the line's marks miss its middle
        let n = RES;
        let mid = |y: usize| 700.0 + (y as f32 / 150.0).sin() * 120.0;
        let pic: Vec<Rgb> = (0..n * n)
            .map(|i| {
                let (x, y) = (i % n, i / n);
                let d = 1.0 - y as f32 / n as f32 * 0.4;
                if (x as f32 - mid(y)).abs() < 20.0 { [60.0 * d, 90.0 * d, 95.0 * d] } else { [120.0 + (x * 7 + y * 13) as f32 % 9.0, 115.0, 80.0] }
            })
            .collect();
        let line: Vec<(isize, isize)> = (0..9).map(|k| (100 + k * 160) as usize).map(|y| (mid(y) as isize + 12, y as isize)).collect();
        let mut wet = vec![false; n * n];
        river(&mut wet, &pic, None, &line, 14.0, f32::INFINITY, 40.0);
        let (mut hit, mut miss, mut wrong) = (0, 0, 0);
        for y in 150..1300 {
            for x in 0..n {
                match ((x as f32 - mid(y)).abs() < 20.0, wet[y * n + x]) {
                    (true, true) => hit += 1,
                    (true, false) => miss += 1,
                    (false, true) => wrong += 1,
                    _ => {}
                }
            }
        }
        assert!(miss * 50 < hit && wrong * 50 < hit, "{hit} {miss} {wrong}");
    }

    #[test]
    fn closing_fills_holes_and_keeps_the_outline() {
        let n = 40;
        let mut v: Vec<bool> = (0..n * n).map(|i| (10..30).contains(&(i % n)) && (10..30).contains(&(i / n))).collect();
        let whole = v.clone();
        v[20 * n + 20] = false;
        v[20 * n + 21] = false;
        assert!(close(v, n) == whole);
    }

    #[test]
    fn blackcoast_has_derevnya_river_line() {
        let p = &places::MAPS.iter().find(|m| m.0 == "blackcoast").unwrap().1;
        assert!(!p.lines.is_empty(), "blackcoast must define river polyline");
        // Derevnya is near (132, -966); river passes just south of it around y = -915
        assert!(p.lines[0].iter().any(|&(x, y)| (x - 130).abs() <= 50 && (y - -915).abs() <= 50));
    }

    #[test]
    fn find_falls_back_to_heightmap_hydrology_only_when_map_missing_from_places() {
        let pic = vec![0u8; 16 * 16 * 4];
        let n = 32;
        let mut h = vec![0.0f32; n * n];
        for j in 0..n {
            let y = j as f32 / (n - 1) as f32 * 1000.0;
            for i in 0..n {
                let x = i as f32 / (n - 1) as f32 * 1000.0;
                h[j * n + i] = 20.0 + (x - 500.0).abs() * 0.08 + (1000.0 - y) * 0.02;
            }
        }
        assert!(find("unknown_fallback_map", (&pic, 16, 16), None, [0.0, 0.0, 1000.0, 1000.0]).is_none());
        let wet = find("unknown_fallback_map", (&pic, 16, 16), Some((&h, n, n)), [0.0, 0.0, 1000.0, 1000.0]).unwrap();
        assert_eq!(wet.len(), RES * RES);
        assert!(wet.iter().any(|&v| v));
    }
}
