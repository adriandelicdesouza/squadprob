//! Navigation node mesh for one layer: a sparse lattice of nodes over the passable part of the
//! [`Grid`], joined to their neighbours by edges whose cost is the same flat-ground-equivalent
//! travel model as the grid (`length / speed` per cell). Water, cliffs (slope past the infantry
//! limit) and the playable border block edges. [`NavMesh::route`] runs Dijkstra over the mesh from
//! any point to any point and returns the way-points, for plan-mode motion.

use crate::grid::Grid;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

/// Node spacing in metres, aimed at (the grid cell count is rounded to whole cells).
pub const NODE_SPACING_M: f32 = 40.0;

pub struct NavMesh {
    /// Grid cells between neighbouring nodes.
    pub stride: usize,
    /// Node lattice size.
    pub nw: usize,
    pub nh: usize,
    /// Grid cell size (m), copied from the grid the mesh was built on.
    pub cell: f32,
    /// Node is passable (its grid cell can be stood in).
    open: Vec<bool>,
    /// Adjacency: (neighbour node, edge cost). Empty for closed nodes.
    adj: Vec<Vec<(usize, f32)>>,
    /// Grid cell index of each node's centre.
    node_cell: Vec<usize>,
    grid_w: usize,
    grid_h: usize,
    /// Steepest cell infantry can cross (the grid's `slope_limit`).
    pub slope_limit: f32,
}

/// A route over the mesh: total cost (flat-ground-equivalent metres) and the way-points.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub cost: f32,
    pub points: Vec<(f32, f32)>,
}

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

const NB: [(i32, i32); 8] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];

impl NavMesh {
    /// Build the mesh over `grid`. Nodes sit on a lattice of about [`NODE_SPACING_M`]; a node is
    /// open where infantry can stand; an edge is kept when every grid cell it crosses is passable
    /// for infantry (no water, no border exit, slope under `slope_limit`).
    pub fn build(grid: &Grid, slope_limit: f32) -> NavMesh {
        let stride = ((NODE_SPACING_M / grid.cell).round() as usize).max(1);
        let nw = grid.w.div_ceil(stride);
        let nh = grid.h.div_ceil(stride);
        let n = nw * nh;
        let mut mesh = NavMesh {
            stride,
            nw,
            nh,
            cell: grid.cell,
            open: vec![false; n],
            adj: vec![Vec::new(); n],
            node_cell: vec![0; n],
            grid_w: grid.w,
            grid_h: grid.h,
            slope_limit,
        };
        for nj in 0..nh {
            for ni in 0..nw {
                let id = nj * nw + ni;
                let c = mesh.cell_of_node(ni, nj);
                mesh.node_cell[id] = c;
                mesh.open[id] = mesh.passable(grid, c);
            }
        }
        for nj in 0..nh {
            for ni in 0..nw {
                let a = nj * nw + ni;
                if !mesh.open[a] {
                    continue;
                }
                for &(dx, dy) in &NB {
                    let (mi, mj) = (ni as i32 + dx, nj as i32 + dy);
                    if mi < 0 || mj < 0 || mi >= nw as i32 || mj >= nh as i32 {
                        continue;
                    }
                    let b = mj as usize * nw + mi as usize;
                    if !mesh.open[b] {
                        continue;
                    }
                    if let Some(cost) = mesh.segment_cost(grid, mesh.node_xy(a), mesh.node_xy(b)) {
                        mesh.adj[a].push((b, cost));
                    }
                }
            }
        }
        mesh
    }

    /// Number of nodes that can be stood on.
    pub fn open_nodes(&self) -> usize {
        self.open.iter().filter(|&&o| o).count()
    }

    /// Number of directed edges.
    pub fn edge_count(&self) -> usize {
        self.adj.iter().map(|a| a.len()).sum()
    }

    /// Node-to-node cost along the mesh (Dijkstra from `from`). `f32::INFINITY` where unreachable.
    /// Also returns the predecessor of each node (`usize::MAX` for the source and unreached nodes).
    pub fn dijkstra(&self, from: usize) -> (Vec<f32>, Vec<usize>) {
        let n = self.open.len();
        let mut d = vec![f32::INFINITY; n];
        let mut prev = vec![usize::MAX; n];
        let mut heap = BinaryHeap::new();
        if from < n && self.open[from] {
            d[from] = 0.0;
            heap.push(Item(0.0, from));
        }
        while let Some(Item(k, c)) = heap.pop() {
            if k > d[c] {
                continue;
            }
            for &(nb, cost) in &self.adj[c] {
                let nd = k + cost;
                if nd < d[nb] {
                    d[nb] = nd;
                    prev[nb] = c;
                    heap.push(Item(nd, nb));
                }
            }
        }
        (d, prev)
    }

    /// Shortest route between two points, or `None` when either point cannot reach the mesh or the
    /// two are cut off from each other. Endpoints connect to the mesh through straight passable
    /// segments to nearby nodes (or directly, when the straight line itself is passable).
    pub fn route(&self, grid: &Grid, a: (f32, f32), b: (f32, f32)) -> Option<Route> {
        let direct = self.segment_cost(grid, a, b);
        let starts = self.access(grid, a);
        let ends = self.access(grid, b);
        if starts.is_empty() || ends.is_empty() {
            return direct.map(|cost| Route { cost, points: vec![a, b] });
        }
        let n = self.open.len();
        let mut d = vec![f32::INFINITY; n];
        let mut prev = vec![usize::MAX; n];
        let mut heap = BinaryHeap::new();
        for &(id, c) in &starts {
            if c < d[id] {
                d[id] = c;
                heap.push(Item(c, id));
            }
        }
        // stop once the heap can no longer beat the best end (Dijkstra pops in cost order)
        let mut best: Option<(f32, usize)> = None;
        if let Some(c) = direct {
            best = Some((c, usize::MAX));
        }
        while let Some(Item(k, c)) = heap.pop() {
            if k > d[c] {
                continue;
            }
            if best.is_some_and(|(bc, _)| k >= bc) {
                break;
            }
            if let Some(&(_, ec)) = ends.iter().find(|(id, _)| *id == c) {
                let tot = k + ec;
                if best.map_or(true, |(bc, _)| tot < bc) {
                    best = Some((tot, c));
                }
            }
            for &(nb, cost) in &self.adj[c] {
                let nd = k + cost;
                if nd < d[nb] {
                    d[nb] = nd;
                    prev[nb] = c;
                    heap.push(Item(nd, nb));
                }
            }
        }
        let (cost, end_node) = best?;
        if end_node == usize::MAX {
            return Some(Route { cost, points: vec![a, b] });
        }
        let mut nodes = vec![end_node];
        let mut cur = end_node;
        while prev[cur] != usize::MAX {
            cur = prev[cur];
            nodes.push(cur);
        }
        let mut points = vec![a];
        points.extend(nodes.iter().rev().map(|&id| self.node_xy(id)));
        points.push(b);
        Some(Route { cost, points })
    }

    /// Open nodes within a short straight, passable reach of `p`, with the cost to walk there.
    fn access(&self, grid: &Grid, p: (f32, f32)) -> Vec<(usize, f32)> {
        let (px, py) = p;
        let si = (px / (self.cell * self.stride as f32)).round() as i64;
        let sj = (py / (self.cell * self.stride as f32)).round() as i64;
        let r = 2i64;
        let mut out = Vec::new();
        for nj in (sj - r).max(0)..=(sj + r).min(self.nh as i64 - 1) {
            for ni in (si - r).max(0)..=(si + r).min(self.nw as i64 - 1) {
                let id = nj as usize * self.nw + ni as usize;
                if !self.open[id] {
                    continue;
                }
                if let Some(c) = self.segment_cost(grid, p, self.node_xy(id)) {
                    out.push((id, c));
                }
            }
        }
        out
    }

    /// Cost of walking the straight line a -> b over grid cells, or `None` if any cell it crosses
    /// blocks infantry. Cost is `step / speed` summed along the line (flat-ground-equivalent metres).
    fn segment_cost(&self, grid: &Grid, a: (f32, f32), b: (f32, f32)) -> Option<f32> {
        let len = (b.0 - a.0).hypot(b.1 - a.1);
        let steps = (len / (self.cell * 0.5)).ceil().max(1.0) as usize;
        let step = len / steps as f32;
        let speed = &grid.speed_inf;
        let mut cost = 0.0;
        for k in 0..=steps {
            let t = k as f32 / steps as f32;
            let x = a.0 + (b.0 - a.0) * t;
            let y = a.1 + (b.1 - a.1) * t;
            if x < 0.0 || y < 0.0 || x >= grid.width_m || y >= grid.height_m {
                return None;
            }
            let c = grid.cell_of(x, y);
            if speed[c] <= 0.0 || grid.slope[c] > self.slope_limit {
                return None;
            }
            if k < steps {
                cost += step / speed[c].max(0.02);
            }
        }
        Some(cost)
    }

    fn passable(&self, grid: &Grid, c: usize) -> bool {
        grid.speed_inf[c] > 0.0 && grid.slope[c] <= self.slope_limit
    }

    fn cell_of_node(&self, ni: usize, nj: usize) -> usize {
        let i = (ni * self.stride).min(self.grid_w - 1);
        let j = (nj * self.stride).min(self.grid_h - 1);
        j * self.grid_w + i
    }

    fn node_xy(&self, id: usize) -> (f32, f32) {
        let c = self.node_cell[id];
        (((c % self.grid_w) as f32 + 0.5) * self.cell, ((c / self.grid_w) as f32 + 0.5) * self.cell)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::VariantMeta;
    use crate::rules::Config;
    use crate::terrain::{TerrainMap, WATER_DEEP};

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

    fn flat(wm: f32, t: &TerrainMap, cfg: &Config) -> Grid {
        Grid::build(&meta(wm), None, t, &[], cfg)
    }

    #[test]
    fn dijkstra_on_a_hand_built_mesh() {
        // a 3-node chain 0 - 1 - 2 with a costly shortcut 0 - 2
        let mesh = NavMesh {
            stride: 1,
            nw: 3,
            nh: 1,
            cell: 10.0,
            open: vec![true; 3],
            adj: vec![vec![(1, 1.0), (2, 5.0)], vec![(0, 1.0), (2, 1.0)], vec![(1, 1.0), (0, 5.0)]],
            node_cell: vec![0, 1, 2],
            grid_w: 3,
            grid_h: 1,
            slope_limit: 1.0,
        };
        let (d, prev) = mesh.dijkstra(0);
        assert_eq!(d, vec![0.0, 1.0, 2.0], "two hops beat the direct edge");
        assert_eq!(prev[2], 1);
        let (d2, _) = mesh.dijkstra(2);
        assert_eq!(d2[0], 2.0);
    }

    #[test]
    fn mesh_is_built_over_open_ground() {
        let cfg = Config::default();
        let g = flat(2560.0, &TerrainMap::empty(), &cfg);
        let m = NavMesh::build(&g, cfg.slope_limit);
        assert_eq!(m.stride, 4, "40 m nodes on 10 m cells");
        assert_eq!(m.open_nodes(), m.nw * m.nh);
        // an interior node has all eight neighbours
        let id = (m.nh / 2) * m.nw + m.nw / 2;
        assert_eq!(m.adj[id].len(), 8);
        let r = m.route(&g, (100.0, 100.0), (2400.0, 2400.0)).expect("open ground routes");
        let straight = 2300.0f32 * std::f32::consts::SQRT_2;
        assert!(r.cost >= straight * 0.99 && r.cost < straight * 1.1, "cost {} vs {straight}", r.cost);
        assert_eq!(r.points.first(), Some(&(100.0, 100.0)));
        assert_eq!(r.points.last(), Some(&(2400.0, 2400.0)));
    }

    #[test]
    fn deep_water_blocks_edges_and_the_route_detours() {
        let cfg = Config::default();
        let mut t = TerrainMap::empty();
        // a deep wall down the middle with a gap at the bottom
        for j in 0..(t.res * 9 / 10) {
            for i in (t.res / 2 - 4)..(t.res / 2 + 4) {
                t.water[j * t.res + i] = WATER_DEEP;
            }
        }
        let g = flat(2560.0, &t, &cfg);
        let m = NavMesh::build(&g, cfg.slope_limit);
        // no edge crosses the wall: every edge's endpoints are on the same side
        let mid = m.nw / 2;
        for id in 0..m.nw * m.nh {
            for &(nb, _) in &m.adj[id] {
                let (a, b) = (id % m.nw, nb % m.nw);
                assert!(!(a < mid && b > mid) && !(a > mid && b < mid), "edge crosses the wall");
            }
        }
        let across = m.route(&g, (1000.0, 200.0), (1560.0, 200.0)).expect("a way round exists");
        assert!(across.cost > 560.0 * 3.0, "should detour, got {}", across.cost);
        let same_side = m.route(&g, (1000.0, 200.0), (1000.0, 760.0)).unwrap();
        assert!((same_side.cost - 560.0).abs() < 60.0, "{}", same_side.cost);
    }

    #[test]
    fn a_sealed_wall_cuts_the_map_in_two() {
        let cfg = Config::default();
        let mut t = TerrainMap::empty();
        for j in 0..t.res {
            for i in (t.res / 2 - 4)..(t.res / 2 + 4) {
                t.water[j * t.res + i] = WATER_DEEP;
            }
        }
        let g = flat(2560.0, &t, &cfg);
        let m = NavMesh::build(&g, cfg.slope_limit);
        assert!(m.route(&g, (1000.0, 200.0), (1560.0, 200.0)).is_none());
    }

    #[test]
    fn steep_slope_blocks_edges() {
        let cfg = Config::default();
        let wm = 2560.0f32;
        let res = 256usize;
        // a cliff: slope past the infantry limit (1.0) on the cells either side of the step
        let mut hs = vec![0f32; res * res];
        for v in 0..res {
            for u in 0..res {
                let x = (u as f32 + 0.5) / res as f32 * wm;
                // a cliff wall: a 30 m step over one 10 m cell, the whole height of the map
                if (1200.0..1210.0).contains(&x) {
                    hs[v * res + u] = 30.0;
                }
            }
        }
        let g = Grid::build(&meta(wm), Some((&hs, res, res)), &TerrainMap::empty(), &[], &cfg);
        let m = NavMesh::build(&g, cfg.slope_limit);
        let left = (1100.0, 500.0);
        let right = (1400.0, 500.0);
        assert!(m.route(&g, left, (1100.0, 1500.0)).is_some(), "the same side is still open");
        let r = m.route(&g, left, right);
        // the cliff is a full wall of steep cells over the whole height, so nothing crosses it
        assert!(r.is_none(), "cliff should block: {:?}", r.map(|r| r.cost));
    }
}
