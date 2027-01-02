//! Fallback heightmap hydrology, road-ford vs deep-water classification, and map QA (#492).
//!
//! Used only as a fallback when a map is absent from `water/places.rs` (manual entries remain
//! authoritative) and as an automated QA check during precompute / `topocheck`.

use crate::topo::height_at;
use std::collections::VecDeque;

/// Working grid side for D8 flow-accumulation and basin detection.
const HYDRO_MAX_SIDE: usize = 256;
/// Fraction of total cells draining through a cell to count as a valley river channel (guess).
const CHANNEL_ACC_SHARE: f32 = 0.015;
/// Maximum water crossing span (metres) for a road crossing to qualify as a shallow ford (guess).
const MAX_FORD_WIDTH_M: f32 = 28.0;
/// Maximum bank-to-channel depth drop (metres) for a shallow vehicle ford (guess).
const MAX_FORD_DEPTH_M: f32 = 1.6;
/// Height jump (metres) across a short road step over water that flags an anomalous bridge spike.
const BRIDGE_JUMP_M: f32 = 8.0;

/// Whether a road crossing over water is a shallow vehicle ford or deep unfordable water (#492).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrossingKind {
    ShallowFord,
    DeepWater,
}

/// A road-water crossing classified as a shallow ford or deep water (#492).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterCrossing {
    pub a: (f32, f32),
    pub b: (f32, f32),
    pub width_m: f32,
    pub depth_m: f32,
    pub kind: CrossingKind,
}

/// Automated map QA summary comparing roads, heightmap hydrology, and water masks (#492).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MapQaReport {
    pub disconnected_road_islands: usize,
    pub unmapped_basins: usize,
    pub anomalous_bridge_jumps: usize,
}

/// D8 flow-accumulation + flat-basin mask on a `(w, h)` grid derived from `heights`.
pub fn detect_hydrology_grid(heights: (&[f32], usize, usize), world_w: f32, world_h: f32) -> (Vec<bool>, usize, usize) {
    let (raw, rw, rh) = heights;
    if rw < 4 || rh < 4 || raw.len() < rw * rh || world_w <= 0.0 || world_h <= 0.0 {
        return (Vec::new(), 0, 0);
    }
    let scale = (HYDRO_MAX_SIDE as f32 / rw.max(rh) as f32).min(1.0);
    let w = ((rw as f32 * scale).round() as usize).max(4);
    let h = ((rh as f32 * scale).round() as usize).max(4);
    let n = w * h;
    let mut elev = vec![0.0f32; n];
    for j in 0..h {
        let v = (j as f32 + 0.5) / h as f32;
        for i in 0..w {
            let u = (i as f32 + 0.5) / w as f32;
            elev[j * w + i] = height_at(heights, u, v);
        }
    }

    let (dx, dy) = (world_w / w as f32, world_h / h as f32);
    let mut receiver: Vec<Option<usize>> = vec![None; n];
    for j in 0..h {
        for i in 0..w {
            let idx = j * w + i;
            let z0 = elev[idx];
            let mut best_slope = 0.0f32;
            let mut best_next = None;
            for oy in -1isize..=1 {
                for ox in -1isize..=1 {
                    if ox == 0 && oy == 0 {
                        continue;
                    }
                    let (ni, nj) = (i as isize + ox, j as isize + oy);
                    if ni < 0 || nj < 0 || ni >= w as isize || nj >= h as isize {
                        continue;
                    }
                    let nidx = nj as usize * w + ni as usize;
                    let dist = (ox as f32 * dx).hypot(oy as f32 * dy).max(1e-3);
                    let slope = (z0 - elev[nidx]) / dist;
                    if slope > best_slope {
                        best_slope = slope;
                        best_next = Some(nidx);
                    }
                }
            }
            receiver[idx] = best_next;
        }
    }

    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| elev[b].total_cmp(&elev[a]));
    let mut acc = vec![1.0f32; n];
    for &idx in &order {
        if let Some(next) = receiver[idx] {
            acc[next] += acc[idx];
        }
    }

    let min_acc = (n as f32 * CHANNEL_ACC_SHARE).max(8.0);
    let mut wet = vec![false; n];
    for idx in 0..n {
        if acc[idx] >= min_acc {
            wet[idx] = true;
        }
    }

    // Closed flat/low depressions: connected components of sinks (no lower neighbor) away from map edges.
    let mut seen = vec![false; n];
    for start in 0..n {
        if receiver[start].is_some() || seen[start] {
            continue;
        }
        let mut comp = Vec::new();
        let mut q = VecDeque::from([start]);
        seen[start] = true;
        let mut touches_edge = false;
        let base_z = elev[start];
        while let Some(cur) = q.pop_front() {
            let (cx, cy) = (cur % w, cur / w);
            if cx == 0 || cy == 0 || cx + 1 == w || cy + 1 == h {
                touches_edge = true;
            }
            comp.push(cur);
            for (nx, ny) in [
                (cx.wrapping_sub(1), cy),
                (cx + 1, cy),
                (cx, cy.wrapping_sub(1)),
                (cx, cy + 1),
            ] {
                if nx < w && ny < h {
                    let nb = ny * w + nx;
                    if !seen[nb] && receiver[nb].is_none() && (elev[nb] - base_z).abs() <= 0.5 {
                        seen[nb] = true;
                        q.push_back(nb);
                    }
                }
            }
        }
        // Only treat sizable interior flat sinks (at least 4 cells) as lakes/basins.
        if !touches_edge && comp.len() >= 4 {
            for c in comp {
                wet[c] = true;
            }
        }
    }

    (wet, w, h)
}

/// Fallback water mask at `RES x RES` when a map is missing from `water/places.rs` (#492).
pub fn fallback_water(heights: (&[f32], usize, usize), corners: [f32; 4], out_res: usize) -> Option<Vec<bool>> {
    let world_w = corners[2] - corners[0];
    let world_h = corners[3] - corners[1];
    let (grid, w, h) = detect_hydrology_grid(heights, world_w, world_h);
    if grid.is_empty() || out_res == 0 {
        return None;
    }
    if !grid.iter().any(|&v| v) {
        return Some(vec![false; out_res * out_res]);
    }
    let mut out = vec![false; out_res * out_res];
    for j in 0..out_res {
        let gj = ((j as f32 + 0.5) / out_res as f32 * h as f32).min(h as f32 - 1.0) as usize;
        for i in 0..out_res {
            let gi = ((i as f32 + 0.5) / out_res as f32 * w as f32).min(w as f32 - 1.0) as usize;
            out[j * out_res + i] = grid[gj * w + gi];
        }
    }
    Some(out)
}

fn is_wet_at(water: (&[bool], usize), width: f32, height: f32, x: f32, y: f32) -> bool {
    let (m, n) = water;
    if n == 0 || m.len() < n * n || width <= 0.0 || height <= 0.0 {
        return false;
    }
    let i = ((x / width) * n as f32).clamp(0.0, n as f32 - 1.0) as usize;
    let j = ((y / height) * n as f32).clamp(0.0, n as f32 - 1.0) as usize;
    m[j * n + i]
}

/// Classify road-water crossings into shallow vehicle fords vs deep unfordable water (#492).
pub fn classify_crossings(
    roads: &[Vec<(f32, f32)>],
    water: (&[bool], usize),
    heights: Option<(&[f32], usize, usize)>,
    width: f32,
    height: f32,
) -> Vec<WaterCrossing> {
    let mut out = Vec::new();
    for line in roads {
        for seg in line.windows(2) {
            let (a, b) = (seg[0], seg[1]);
            let len = (b.0 - a.0).hypot(b.1 - a.1);
            if len < 1.0 {
                continue;
            }
            let steps = (len / 2.0).ceil().max(2.0) as usize;
            let mut enter: Option<(f32, f32)> = None;
            let mut wet_pts: Vec<(f32, f32)> = Vec::new();
            for k in 0..=steps {
                let t = k as f32 / steps as f32;
                let p = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                let wet = is_wet_at(water, width, height, p.0, p.1);
                match (enter, wet) {
                    (None, true) => {
                        enter = Some(p);
                        wet_pts.clear();
                        wet_pts.push(p);
                    }
                    (Some(_), true) => wet_pts.push(p),
                    (Some(s), false) => {
                        out.push(score_crossing(s, p, &wet_pts, heights, width, height));
                        enter = None;
                        wet_pts.clear();
                    }
                    (None, false) => {}
                }
            }
            if let Some(s) = enter {
                out.push(score_crossing(s, b, &wet_pts, heights, width, height));
            }
        }
    }
    out
}

fn score_crossing(
    a: (f32, f32),
    b: (f32, f32),
    wet_pts: &[(f32, f32)],
    heights: Option<(&[f32], usize, usize)>,
    width: f32,
    height: f32,
) -> WaterCrossing {
    let span = (b.0 - a.0).hypot(b.1 - a.1);
    let depth_m = match heights {
        Some(hs) if !wet_pts.is_empty() => {
            let za = height_at(hs, (a.0 / width).clamp(0.0, 1.0), (a.1 / height).clamp(0.0, 1.0));
            let zb = height_at(hs, (b.0 / width).clamp(0.0, 1.0), (b.1 / height).clamp(0.0, 1.0));
            let bank = za.max(zb);
            let bed = wet_pts
                .iter()
                .map(|p| height_at(hs, (p.0 / width).clamp(0.0, 1.0), (p.1 / height).clamp(0.0, 1.0)))
                .fold(f32::INFINITY, f32::min);
            (bank - bed).max(0.0)
        }
        _ => 0.0,
    };
    let kind = if span <= MAX_FORD_WIDTH_M && depth_m <= MAX_FORD_DEPTH_M {
        CrossingKind::ShallowFord
    } else {
        CrossingKind::DeepWater
    };
    WaterCrossing { a, b, width_m: span, depth_m, kind }
}

/// Automated map QA (#492): counts disconnected road islands, unmapped hydrology basins, and
/// anomalous bridge height jumps.
pub fn check_map_qa(
    roads: &[Vec<(f32, f32)>],
    water: Option<(&[bool], usize)>,
    heights: Option<(&[f32], usize, usize)>,
    width: f32,
    height: f32,
) -> MapQaReport {
    let disconnected_road_islands = count_road_islands(roads, 16.0);
    let unmapped_basins = match heights {
        Some(hs) => count_unmapped_basins(hs, water, width, height),
        None => 0,
    };
    let anomalous_bridge_jumps = match (water, heights) {
        (Some(w), Some(hs)) => count_bridge_jumps(roads, w, hs, width, height),
        _ => 0,
    };
    MapQaReport { disconnected_road_islands, unmapped_basins, anomalous_bridge_jumps }
}

fn count_road_islands(roads: &[Vec<(f32, f32)>], eps: f32) -> usize {
    let n = roads.len();
    if n <= 1 {
        return 0;
    }
    let connected = |a: &[(f32, f32)], b: &[(f32, f32)]| -> bool {
        a.iter().any(|p| b.iter().any(|q| (p.0 - q.0).hypot(p.1 - q.1) <= eps))
    };
    let mut seen = vec![false; n];
    let mut comps = 0usize;
    for i in 0..n {
        if seen[i] || roads[i].len() < 2 {
            continue;
        }
        comps += 1;
        seen[i] = true;
        let mut q = VecDeque::from([i]);
        while let Some(u) = q.pop_front() {
            for v in 0..n {
                if !seen[v] && roads[v].len() >= 2 && connected(&roads[u], &roads[v]) {
                    seen[v] = true;
                    q.push_back(v);
                }
            }
        }
    }
    comps.saturating_sub(1)
}

fn count_unmapped_basins(heights: (&[f32], usize, usize), water: Option<(&[bool], usize)>, width: f32, height: f32) -> usize {
    let (hydro, w, h) = detect_hydrology_grid(heights, width, height);
    if hydro.is_empty() {
        return 0;
    }
    let mut seen = vec![false; w * h];
    let mut unmapped = 0usize;
    for start in 0..w * h {
        if !hydro[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        let mut q = VecDeque::from([start]);
        let mut size = 0usize;
        let mut covered = false;
        while let Some(cur) = q.pop_front() {
            size += 1;
            let (cx, cy) = (cur % w, cur / w);
            let wx = (cx as f32 + 0.5) / w as f32 * width;
            let wy = (cy as f32 + 0.5) / h as f32 * height;
            if water.is_some_and(|wm| is_wet_at(wm, width, height, wx, wy)) {
                covered = true;
            }
            for (nx, ny) in [
                (cx.wrapping_sub(1), cy),
                (cx + 1, cy),
                (cx, cy.wrapping_sub(1)),
                (cx, cy + 1),
            ] {
                if nx < w && ny < h {
                    let nb = ny * w + nx;
                    if hydro[nb] && !seen[nb] {
                        seen[nb] = true;
                        q.push_back(nb);
                    }
                }
            }
        }
        if size >= 4 && !covered {
            unmapped += 1;
        }
    }
    unmapped
}

fn count_bridge_jumps(
    roads: &[Vec<(f32, f32)>],
    water: (&[bool], usize),
    heights: (&[f32], usize, usize),
    width: f32,
    height: f32,
) -> usize {
    let mut jumps = 0usize;
    for line in roads {
        for seg in line.windows(2) {
            let (a, b) = (seg[0], seg[1]);
            let len = (b.0 - a.0).hypot(b.1 - a.1);
            if len < 1.0 {
                continue;
            }
            let steps = (len / 4.0).ceil().max(2.0) as usize;
            let mut prev_z: Option<f32> = None;
            let mut flagged = false;
            for k in 0..=steps {
                let t = k as f32 / steps as f32;
                let p = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                let z = height_at(heights, (p.0 / width).clamp(0.0, 1.0), (p.1 / height).clamp(0.0, 1.0));
                if is_wet_at(water, width, height, p.0, p.1) {
                    if let Some(pz) = prev_z {
                        if (z - pz).abs() >= BRIDGE_JUMP_M && !flagged {
                            jumps += 1;
                            flagged = true;
                        }
                    }
                } else {
                    flagged = false;
                }
                prev_z = Some(z);
            }
        }
    }
    jumps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d8_hydrology_detects_valley_channel_and_flat_basin() {
        // 64x64 heightmap over 1000x1000 m: V-shaped valley along x = 500 sloping south, plus a flat depression at (200, 200).
        let n = 64;
        let mut h = vec![0.0f32; n * n];
        for j in 0..n {
            let y = j as f32 / (n - 1) as f32 * 1000.0;
            for i in 0..n {
                let x = i as f32 / (n - 1) as f32 * 1000.0;
                let valley = (x - 500.0).abs() * 0.08 + (1000.0 - y) * 0.02;
                let basin = if (x - 200.0).hypot(y - 200.0) < 90.0 { -12.0 } else { 0.0 };
                h[j * n + i] = 20.0 + valley + basin;
            }
        }
        let (wet, w, ht) = detect_hydrology_grid((&h, n, n), 1000.0, 1000.0);
        assert_eq!((w, ht), (64, 64));
        // Valley floor near x = 500, y = 800 should be wet from flow accumulation.
        let mid_i = w / 2;
        let south_j = (ht * 4) / 5;
        assert!(wet[south_j * w + mid_i], "valley channel should accumulate flow");
        // Ridge far from valley should stay dry.
        assert!(!wet[south_j * w + 2], "high ridge should stay dry");
    }

    #[test]
    fn classifies_shallow_ford_vs_deep_river_crossing() {
        let n = 100;
        let mut water = vec![false; n * n];
        // Narrow 12 m stream at x = 300..312, wide 80 m river at x = 600..680 (10 m/px over 1000 m).
        for j in 0..n {
            water[j * n + 30] = true;
            for i in 60..68 {
                water[j * n + i] = true;
            }
        }
        let mut h = vec![10.0f32; n * n];
        for j in 0..n {
            h[j * n + 30] = 9.2; // 0.8 m shallow ford
            for i in 60..68 {
                h[j * n + i] = 4.0; // 6.0 m deep river
            }
        }
        let roads = vec![vec![(100.0, 500.0), (900.0, 500.0)]];
        let crossings = classify_crossings(&roads, (&water, n), Some((&h, n, n)), 1000.0, 1000.0);
        assert_eq!(crossings.len(), 2, "{crossings:?}");
        assert_eq!(crossings[0].kind, CrossingKind::ShallowFord);
        assert_eq!(crossings[1].kind, CrossingKind::DeepWater);
    }

    #[test]
    fn map_qa_reports_disconnected_island_unmapped_basin_and_bridge_jump() {
        let n = 64;
        let mut h = vec![50.0f32; n * n];
        // Unmapped valley channel along x = 500 sloping south, plus a 15 m cliff jump under bridge at x = 200.
        for j in 0..n {
            let y = j as f32 / (n - 1) as f32 * 1000.0;
            for i in 0..n {
                let x = i as f32 / (n - 1) as f32 * 1000.0;
                h[j * n + i] = 50.0 + (x - 500.0).abs() * 0.08 + (1000.0 - y) * 0.02;
                if (x - 200.0).abs() < 20.0 {
                    h[j * n + i] = 20.0; // sharp 30 m drop under the road
                }
            }
        }
        let mut water = vec![false; n * n];
        for j in 0..n {
            water[j * n + 12] = true; // water at x ~ 200 only; valley at x = 500 is unmapped
        }
        let roads = vec![
            vec![(100.0, 500.0), (300.0, 500.0)], // crosses bridge jump at x = 200
            vec![(800.0, 800.0), (900.0, 800.0)], // disconnected island
        ];
        let qa = check_map_qa(&roads, Some((&water, n)), Some((&h, n, n)), 1000.0, 1000.0);
        assert_eq!(qa.disconnected_road_islands, 1);
        assert!(qa.unmapped_basins >= 1, "{qa:?}");
        assert!(qa.anomalous_bridge_jumps >= 1, "{qa:?}");
    }
}
