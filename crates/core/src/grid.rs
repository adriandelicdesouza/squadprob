//! The world grid: movement factors per cell from slope, water, cover and the playable border, plus
//! cached geodesic (terrain-aware travel) distances.

use crate::data::VariantMeta;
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
                    f *= (1.0 - slope / cfg.slope_limit).max(0.05);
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
        let speed = self.speed(mode);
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
                let nd = k + dl * cell * (1.0 / fc + 1.0 / fnb) * 0.5;
                if nd < d[nc] {
                    d[nc] = nd;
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
            topo: None,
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
}
