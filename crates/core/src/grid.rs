//! The world grid: movement factors per cell from slope, water, cover and the playable border, plus
//! cached geodesic (terrain-aware travel) distances.

use crate::data::VariantMeta;
use crate::roads::Roads;
use crate::rules::Config;
use crate::terrain::{TerrainMap, COVER_FOREST, COVER_URBAN, WATER_DEEP, WATER_SHALLOW};
use parking_lot::Mutex;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mobility {
    Infantry,
    Vehicle,
    Amphibious,
    Air,
}

pub struct Grid {
    pub w: usize,
    pub h: usize,
    /// Metres per cell.
    pub cell: f32,
    pub width_m: f32,
    pub height_m: f32,
    pub speed_inf: Vec<f32>,
    pub speed_veh: Vec<f32>,
    pub speed_amph: Vec<f32>,
    pub speed_air: Vec<f32>,
    /// Ground cover class per cell (terrain::COVER_*).
    pub cover: Vec<u8>,
    /// 1 where FOBs can't go (water, no-go).
    pub water: Vec<u8>,
    /// 1 where a road runs through the cell (#95). Empty until [`Grid::apply_roads`].
    pub road: Vec<u8>,
    /// Steepness per cell (rise over run from the heightmap; 0 where there is none).
    pub slope: Vec<f32>,
    geo_cache: Mutex<HashMap<(Mobility, usize), Arc<Vec<f32>>>>,
}

const GEO_CACHE_CAP: usize = 256;

/// Even-odd test: is the point inside the closed polygon?
pub fn point_in_poly(x: f32, y: f32, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Fast playable-area culling test with a margin in metres (#434).
/// When `poly.len() < 3` (a layer with no playable border), every point is accepted.
#[derive(Clone, Copy)]
pub struct PlayableBorder<'a> {
    poly: &'a [(f32, f32)],
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    margin: f32,
    margin_sq: f32,
}

impl<'a> PlayableBorder<'a> {
    pub fn new(poly: &'a [(f32, f32)], margin: f32) -> Self {
        let margin = margin.max(0.0);
        if poly.len() < 3 {
            return Self { poly: &[], min_x: 0.0, min_y: 0.0, max_x: 0.0, max_y: 0.0, margin, margin_sq: margin * margin };
        }
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in poly {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        Self { poly, min_x, min_y, max_x, max_y, margin, margin_sq: margin * margin }
    }

    pub fn is_active(&self) -> bool {
        self.poly.len() >= 3
    }

    /// True if `(x, y)` lies inside the playable polygon or within `margin` metres of its edge.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        if self.poly.len() < 3 {
            return true;
        }
        if x < self.min_x - self.margin || x > self.max_x + self.margin || y < self.min_y - self.margin || y > self.max_y + self.margin {
            return false;
        }
        if point_in_poly(x, y, self.poly) {
            return true;
        }
        if self.margin <= 0.0 {
            return false;
        }
        let n = self.poly.len();
        let mut j = n - 1;
        for i in 0..n {
            let (ax, ay) = self.poly[j];
            let (bx, by) = self.poly[i];
            let (dx, dy) = (bx - ax, by - ay);
            let l2 = dx * dx + dy * dy;
            let u = if l2 > 1e-6 { (((x - ax) * dx + (y - ay) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
            let ex = ax + u * dx - x;
            let ey = ay + u * dy - y;
            if ex * ex + ey * ey <= self.margin_sq {
                return true;
            }
            j = i;
        }
        false
    }

    /// True if an axis-aligned box `[lx..hx] x [ly..hy]` intersects or lies within `margin` of the playable area.
    pub fn intersects_aabb(&self, lx: f32, ly: f32, hx: f32, hy: f32) -> bool {
        if self.poly.len() < 3 {
            return true;
        }
        if hx < self.min_x - self.margin || lx > self.max_x + self.margin || hy < self.min_y - self.margin || ly > self.max_y + self.margin {
            return false;
        }
        if self.contains((lx + hx) * 0.5, (ly + hy) * 0.5)
            || self.contains(lx, ly)
            || self.contains(hx, ly)
            || self.contains(hx, hy)
            || self.contains(lx, hy)
        {
            return true;
        }
        // Handle a very large building/box that encloses part of the border polygon.
        self.poly.iter().any(|&(px, py)| px >= lx - self.margin && px <= hx + self.margin && py >= ly - self.margin && py <= hy + self.margin)
    }
}

impl Grid {
    pub fn build(
        meta: &VariantMeta,
        heights: Option<(&[f32], usize, usize)>,
        terrain: &TerrainMap,
        border: &[(f32, f32)],
        cfg: &Config,
    ) -> Grid {
        let side = meta.width.max(meta.height);
        let cell = (side / cfg.max_cells as f32).max(cfg.min_cell);
        let w = (meta.width / cell).ceil().max(1.0) as usize;
        let h = (meta.height / cell).ceil().max(1.0) as usize;
        let n = w * h;
        let mut g = Grid {
            w,
            h,
            cell,
            width_m: meta.width,
            height_m: meta.height,
            speed_inf: vec![1.0; n],
            speed_veh: vec![1.0; n],
            speed_amph: vec![1.0; n],
            speed_air: vec![1.0; n],
            cover: vec![0; n],
            water: vec![0; n],
            road: Vec::new(),
            slope: vec![0.0; n],
            geo_cache: Mutex::new(HashMap::new()),
        };
        let use_border = border.len() >= 3;
        let sample_h = |x: f32, y: f32| -> Option<f32> {
            let (hs, hw, hh) = heights?;
            let u = ((x / meta.width) * hw as f32).round().clamp(0.0, hw as f32 - 1.0) as usize;
            let v = ((y / meta.height) * hh as f32).round().clamp(0.0, hh as f32 - 1.0) as usize;
            hs.get(v * hw + u).copied()
        };
        for j in 0..h {
            for i in 0..w {
                let x = (i as f32 + 0.5) * cell;
                let y = (j as f32 + 0.5) * cell;
                let c = j * w + i;
                let (mut f, mut fv) = (1f32, 1f32);
                if let (Some(a), Some(b), Some(cc), Some(d)) =
                    (sample_h(x + cell, y), sample_h(x - cell, y), sample_h(x, y + cell), sample_h(x, y - cell))
                {
                    let gx = (a - b) / (2.0 * cell);
                    let gy = (cc - d) / (2.0 * cell);
                    let slope = (gx * gx + gy * gy).sqrt();
                    g.slope[c] = slope;
                    f *= if slope >= cfg.slope_limit { 0.0 } else { (1.0 - slope / cfg.slope_limit).max(0.05) };
                    fv *= if slope >= cfg.veh_slope_limit { 0.0 } else { (1.0 - slope / cfg.veh_slope_limit).max(0.05) };
                }
                let (wt, cv) = terrain.at(x / meta.width, y / meta.height);
                let mut fa = fv;
                g.cover[c] = cv;
                if cv == COVER_FOREST {
                    f *= cfg.forest_factor;
                    fv *= 0.5;
                    fa *= 0.5;
                } else if cv == COVER_URBAN {
                    fv *= 0.8;
                    fa *= 0.8;
                }
                match wt {
                    WATER_SHALLOW => {
                        f *= cfg.water_factor;
                        fv = 0.0;
                        fa = 0.6;
                        g.water[c] = 1;
                    }
                    WATER_DEEP => {
                        f = 0.0;
                        fv = 0.0;
                        fa = 0.6;
                        g.water[c] = 1;
                    }
                    _ => {}
                }
                let inside = !use_border || point_in_poly(x, y, border);
                if !inside {
                    f = 0.0;
                    fv = 0.0;
                    fa = 0.0;
                }
                g.speed_inf[c] = f;
                g.speed_veh[c] = fv;
                g.speed_amph[c] = fa;
                g.speed_air[c] = if inside { 1.0 } else { 0.0 };
            }
        }
        g
    }

    /// Lay the road network over the cells (#95): vehicles are faster on it than off it, forest
    /// doesn't slow anyone on it, and where it crosses water there is a bridge. Call before the
    /// first [`Grid::geodesic`], and before seeding travel grids.
    pub fn apply_roads(&mut self, roads: &Roads, cfg: &Config) {
        self.road = vec![0; self.w * self.h];
        for (idx, l) in roads.lines.iter().enumerate() {
            if roads.kind(idx) == crate::roads::RoadKind::Railroad {
                continue;
            }
            for s in l.windows(2) {
                let len = (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1);
                let k = (len / (self.cell * 0.4)).ceil().max(1.0) as usize;
                for i in 0..=k {
                    let f = i as f32 / k as f32;
                    let (x, y) = (s[0].0 + (s[1].0 - s[0].0) * f, s[0].1 + (s[1].1 - s[0].1) * f);
                    if x >= 0.0 && y >= 0.0 && x < self.width_m && y < self.height_m {
                        let c = self.cell_of(x, y);
                        self.road[c] = 1;
                    }
                }
            }
        }
        for c in 0..self.road.len() {
            // outside the playable border a road helps nobody
            if self.road[c] == 0 || self.speed_air[c] <= 0.0 {
                continue;
            }
            if self.water[c] != 0 {
                // a bridge: level, and the cell still can't hold a FOB
                self.speed_inf[c] = 1.0;
                self.speed_veh[c] = cfg.road_factor;
                self.speed_amph[c] = cfg.road_factor;
                continue;
            }
            if self.cover[c] == COVER_FOREST && cfg.forest_factor > 0.0 {
                self.speed_inf[c] /= cfg.forest_factor;
            }
            // roads are graded: the heights beside one overstate how steep it is
            self.speed_inf[c] = self.speed_inf[c].max(0.6);
            let v = cfg.road_factor * self.speed_veh[c].max(0.6).min(1.0);
            self.speed_veh[c] = v;
            self.speed_amph[c] = self.speed_amph[c].max(v);
        }
    }

    pub fn is_road(&self, c: usize) -> bool {
        self.road.get(c).is_some_and(|r| *r != 0)
    }

    /// The road cell nearest a point, within `r` metres.
    pub fn road_near(&self, x: f32, y: f32, r: f32) -> Option<usize> {
        if self.road.is_empty() {
            return None;
        }
        let k = (r / self.cell).ceil() as i32;
        let (ci, cj) = ((x / self.cell) as i32, (y / self.cell) as i32);
        let mut best: Option<(f32, usize)> = None;
        for j in (cj - k).max(0)..=(cj + k).min(self.h as i32 - 1) {
            for i in (ci - k).max(0)..=(ci + k).min(self.w as i32 - 1) {
                let c = j as usize * self.w + i as usize;
                if self.road[c] == 0 || self.speed_veh[c] <= 0.0 {
                    continue;
                }
                let (px, py) = self.center(c);
                let d = (px - x).hypot(py - y);
                if d <= r && best.is_none_or(|b| d < b.0) {
                    best = Some((d, c));
                }
            }
        }
        best.map(|b| b.1)
    }

    /// The quickest way between two points: the cells passed, start first, and the effective
    /// (flat open ground) metres. None when there is no way through for this mobility.
    pub fn path(&self, from: (f32, f32), to: (f32, f32), mode: Mobility) -> Option<(Vec<usize>, f32)> {
        let (s, goal) = (self.cell_of(from.0, from.1), self.cell_of(to.0, to.1));
        let mut prev = vec![u32::MAX; self.w * self.h];
        let d = self.search(s, self.speed(mode), Some(goal), Some(&mut prev));
        if !d[goal].is_finite() {
            return None;
        }
        let mut out = vec![goal];
        let mut c = goal;
        while c != s {
            c = prev[c] as usize;
            out.push(c);
        }
        out.reverse();
        Some((out, d[goal]))
    }

    /// Way between two points balancing travel cost and a per-cell `penalty` (0..1, e.g. exposure)
    /// scaled by `weight` (#397). Falls back to [`Grid::path`] when `weight <= 0` or sizes differ.
    pub fn path_with_penalty(&self, from: (f32, f32), to: (f32, f32), mode: Mobility, penalty: &[f32], weight: f32) -> Option<(Vec<usize>, f32)> {
        if weight <= 0.0 || penalty.len() != self.w * self.h {
            return self.path(from, to, mode);
        }
        let (s, goal) = (self.cell_of(from.0, from.1), self.cell_of(to.0, to.1));
        let mut prev = vec![u32::MAX; self.w * self.h];
        let d = self.search_weighted(s, self.speed(mode), Some((penalty, weight)), Some(goal), Some(&mut prev));
        if !d[goal].is_finite() {
            return None;
        }
        let mut out = vec![goal];
        let mut c = goal;
        while c != s {
            c = prev[c] as usize;
            out.push(c);
        }
        out.reverse();
        Some((out, d[goal]))
    }

    pub fn speed(&self, m: Mobility) -> &[f32] {
        match m {
            Mobility::Infantry => &self.speed_inf,
            Mobility::Vehicle => &self.speed_veh,
            Mobility::Amphibious => &self.speed_amph,
            Mobility::Air => &self.speed_air,
        }
    }

    pub fn cell_of(&self, x: f32, y: f32) -> usize {
        let i = ((x / self.cell) as isize).clamp(0, self.w as isize - 1) as usize;
        let j = ((y / self.cell) as isize).clamp(0, self.h as isize - 1) as usize;
        j * self.w + i
    }

    pub fn center(&self, c: usize) -> (f32, f32) {
        (((c % self.w) as f32 + 0.5) * self.cell, ((c / self.w) as f32 + 0.5) * self.cell)
    }

    /// How far a squad can see and clear around a spot (m), from ground cover.
    pub fn sight(&self, x: f32, y: f32, cfg: &Config) -> f32 {
        match self.cover[self.cell_of(x, y)] {
            COVER_FOREST => cfg.sight_forest,
            COVER_URBAN => cfg.sight_urban,
            _ => cfg.sight_open,
        }
    }

    /// Effective (flat-ground equivalent) travel distance in metres from the cell containing (x, y)
    /// to every cell, over the whole map. Cached per source cell and mobility.
    pub fn geodesic(&self, x: f32, y: f32, mode: Mobility) -> Arc<Vec<f32>> {
        let s = self.cell_of(x, y);
        if let Some(d) = self.geo_cache.lock().get(&(mode, s)) {
            return d.clone();
        }
        let d = Arc::new(self.dijkstra(s, mode));
        let mut c = self.geo_cache.lock();
        if c.len() >= GEO_CACHE_CAP {
            c.clear();
        }
        c.insert((mode, s), d.clone());
        d
    }

    /// Put a distance field computed elsewhere (the homeserver's precomputed travel grids) into the
    /// cache, so [`Grid::geodesic`] from that spot doesn't recompute it. Ignored if the size is wrong.
    pub fn seed_geodesic(&self, x: f32, y: f32, mode: Mobility, d: Vec<f32>) -> bool {
        if d.len() != self.w * self.h {
            return false;
        }
        let s = self.cell_of(x, y);
        self.geo_cache.lock().insert((mode, s), Arc::new(d));
        true
    }

    fn dijkstra(&self, s: usize, mode: Mobility) -> Vec<f32> {
        self.search(s, self.speed(mode), None, None)
    }

    /// The quickest ways from cell `s` to every cell at the given speed per cell (`speed`, or a changed copy of
    /// it): effective metres, and the cell each one is reached from (`u32::MAX` for `s` and where none leads).
    pub fn tree(&self, s: usize, speed: &[f32]) -> (Vec<f32>, Vec<u32>) {
        let mut prev = vec![u32::MAX; self.w * self.h];
        let d = self.search(s, speed, None, Some(&mut prev));
        (d, prev)
    }

    /// Dijkstra over the cells from `s`: to every cell, or until `goal` is settled. `prev` gets the
    /// cell each one is reached from.
    fn search(&self, s: usize, speed: &[f32], goal: Option<usize>, prev: Option<&mut Vec<u32>>) -> Vec<f32> {
        self.search_weighted(s, speed, None, goal, prev)
    }

    fn search_weighted(
        &self,
        s: usize,
        speed: &[f32],
        penalty: Option<(&[f32], f32)>,
        goal: Option<usize>,
        mut prev: Option<&mut Vec<u32>>,
    ) -> Vec<f32> {
        #[derive(PartialEq)]
        struct Item(f32, usize);
        impl Eq for Item {}
        impl PartialOrd for Item {
            fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
                Some(self.cmp(o))
            }
        }
        impl Ord for Item {
            fn cmp(&self, o: &Self) -> Ordering {
                o.0.total_cmp(&self.0) // min-heap
            }
        }
        const SQ2: f32 = std::f32::consts::SQRT_2;
        const NB: [(i32, i32, f32); 8] =
            [(1, 0, 1.0), (-1, 0, 1.0), (0, 1, 1.0), (0, -1, 1.0), (1, 1, SQ2), (1, -1, SQ2), (-1, 1, SQ2), (-1, -1, SQ2)];
        let (w, h, cell) = (self.w as i32, self.h as i32, self.cell);
        let mut d = vec![f32::INFINITY; self.w * self.h];
        let mut done = vec![false; self.w * self.h];
        let mut heap = BinaryHeap::with_capacity(4096);
        d[s] = 0.0;
        heap.push(Item(0.0, s));
        while let Some(Item(k, c)) = heap.pop() {
            if done[c] {
                continue;
            }
            done[c] = true;
            if goal == Some(c) {
                break;
            }
            let ci = (c % self.w) as i32;
            let cj = (c / self.w) as i32;
            let fc = speed[c].max(0.02); // allow leaving a blocked start cell
            for &(dx, dy, dl) in &NB {
                let (ni, nj) = (ci + dx, cj + dy);
                if ni < 0 || nj < 0 || ni >= w || nj >= h {
                    continue;
                }
                let nc = (nj * w + ni) as usize;
                let fnb = speed[nc];
                if fnb <= 0.0 || done[nc] {
                    continue;
                }
                let mul = match penalty {
                    Some((pen, wt)) => 1.0 + wt * 0.5 * (pen[c].max(0.0) + pen[nc].max(0.0)),
                    None => 1.0,
                };
                let nd = k + dl * cell * (1.0 / fc + 1.0 / fnb) * 0.5 * mul;
                if nd < d[nc] {
                    d[nc] = nd;
                    if let Some(p) = prev.as_deref_mut() {
                        p[nc] = c as u32;
                    }
                    heap.push(Item(nd, nc));
                }
            }
        }
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(wm: f32) -> VariantMeta {
        VariantMeta {
            id: "t".into(),
            map_id: "t".into(),
            map_name: "t".into(),
            width: wm,
            height: wm,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        }
    }

    #[test]
    fn geodesic_goes_around_deep_water() {
        let mut t = TerrainMap::empty();
        // a deep wall down the middle with a gap at the bottom
        for j in 0..(t.res * 9 / 10) {
            for i in (t.res / 2 - 4)..(t.res / 2 + 4) {
                t.water[j * t.res + i] = WATER_DEEP;
            }
        }
        let cfg = Config::default();
        let g = Grid::build(&meta(2560.0), None, &t, &[], &cfg);
        assert_eq!(g.w, 256);
        let d = g.geodesic(1000.0, 200.0, Mobility::Infantry);
        let straight = 560.0;
        let across = d[g.cell_of(1560.0, 200.0)];
        assert!(across > straight * 3.0, "should detour, got {across}");
        let same_side = d[g.cell_of(1000.0, 760.0)];
        assert!((same_side - straight).abs() < 40.0, "{same_side}");
    }

    /// A lake across the map with a road bridge over it at y = 300.
    fn lake_with_bridge() -> Grid {
        let mut t = TerrainMap::empty();
        for j in 0..t.res {
            for i in (t.res / 2 - 10)..(t.res / 2 + 10) {
                t.water[j * t.res + i] = WATER_DEEP;
            }
        }
        let cfg = Config::default();
        let mut g = Grid::build(&meta(2560.0), None, &t, &[], &cfg);
        g.apply_roads(&Roads { lines: vec![vec![(200.0, 300.0), (2400.0, 300.0)]], ..Default::default() }, &cfg);
        g
    }

    #[test]
    fn a_road_over_water_is_a_bridge() {
        let g = lake_with_bridge();
        for mode in [Mobility::Infantry, Mobility::Vehicle] {
            let (p, d) = g.path((600.0, 1500.0), (2000.0, 1500.0), mode).expect("a way over");
            assert!(p.iter().any(|&c| g.water[c] != 0 && (g.center(c).1 - 300.0).abs() < 15.0), "crosses on the bridge");
            assert!((d - g.geodesic(600.0, 1500.0, mode)[g.cell_of(2000.0, 1500.0)]).abs() < 1.0);
        }
    }

    #[test]
    fn vehicles_detour_onto_a_road_and_soldiers_do_not() {
        let cfg = Config::default();
        let mut g = Grid::build(&meta(2560.0), None, &TerrainMap::empty(), &[], &cfg);
        g.apply_roads(&Roads { lines: vec![vec![(100.0, 1100.0), (2400.0, 1100.0)]], ..Default::default() }, &cfg);
        let on_road = |mode| {
            let (p, _) = g.path((200.0, 1000.0), (2300.0, 1000.0), mode).unwrap();
            p.iter().filter(|&&c| g.is_road(c)).count() as f32 / p.len() as f32
        };
        assert!(on_road(Mobility::Vehicle) > 0.7, "vehicle {}", on_road(Mobility::Vehicle));
        assert!(on_road(Mobility::Infantry) < 0.1, "infantry {}", on_road(Mobility::Infantry));
        assert_eq!(g.road_near(505.0, 1150.0, 80.0), Some(g.cell_of(505.0, 1100.0)));
        assert_eq!(g.road_near(500.0, 1500.0, 80.0), None);
    }

    #[test]
    fn steep_slope_blocks_infantry_completely() {
        let cfg = Config::default();
        let wm = 2560.0f32;
        let res = 256usize;
        let mut hs = vec![0f32; res * res];
        for v in 0..res {
            for u in 0..res {
                let x = (u as f32 + 0.5) / res as f32 * wm;
                // a sheer ridge down the middle of the map
                if (1260.0..1290.0).contains(&x) {
                    hs[v * res + u] = 40.0;
                }
            }
        }
        let g = Grid::build(&meta(wm), Some((&hs, res, res)), &TerrainMap::empty(), &[], &cfg);
        assert_eq!(g.speed_inf[g.cell_of(1255.0, 1280.0)], 0.0);
        assert!(g.path((900.0, 1280.0), (1600.0, 1280.0), Mobility::Infantry).is_none());
        assert!(!g.geodesic(900.0, 1280.0, Mobility::Infantry)[g.cell_of(1600.0, 1280.0)].is_finite());
        assert!(g.path((900.0, 500.0), (900.0, 1800.0), Mobility::Infantry).is_some());
    }
}
