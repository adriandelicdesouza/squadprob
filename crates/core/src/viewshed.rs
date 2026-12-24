//! Exposure tool (#120): where a point on the map can be seen from.
//!
//! [`Surface`] holds two height grids over the map: the bare ground (where an observer stands) and
//! the top of whatever blocks sight (ground raised by buildings and tree crowns). [`viewshed`] casts
//! rays out from a reference point and marks every cell from which an observer's eye has a clear
//! straight line to the reference point's eye. Sight is symmetric here: if the observer sees the
//! point, the point sees the observer.

use rayon::prelude::*;

/// Ground and the top of the obstacles on a regular grid, metres above the heightmap's lowest point.
#[derive(Debug, Clone)]
pub struct Surface {
    pub width: f32,
    pub height: f32,
    /// Cells across and down.
    pub n: usize,
    pub m: usize,
    /// Cell size (m), the same both ways.
    pub cell: f32,
    ground: Vec<f32>,
    top: Vec<f32>,
    /// Lowest height of the source heightmap (m); heights here are relative to it.
    pub base: f32,
}

impl Surface {
    /// Ground from a heightmap (row-major metres, any pixel size), resampled to `cell` metres.
    /// Without a heightmap the ground is flat. Obstacles start at ground level.
    pub fn new(width: f32, height: f32, heights: Option<(&[f32], usize, usize)>, cell: f32) -> Surface {
        let cell = cell.max(0.5);
        let n = ((width / cell).ceil() as usize).max(2);
        let m = ((height / cell).ceil() as usize).max(2);
        let mut ground = vec![0f32; n * m];
        let mut base = 0.0;
        if let Some((src, sw, sh)) = heights.filter(|(s, w, h)| *w >= 2 && *h >= 2 && s.len() >= w * h) {
            let lo = src.iter().take(sw * sh).copied().filter(|v| v.is_finite()).fold(f32::MAX, f32::min);
            base = if lo.is_finite() { lo } else { 0.0 };
            let at = |x: usize, y: usize| {
                let v = src[y.min(sh - 1) * sw + x.min(sw - 1)];
                if v.is_finite() { v - base } else { 0.0 }
            };
            ground.par_chunks_mut(n).enumerate().for_each(|(j, row)| {
                let fy = (((j as f32 + 0.5) * cell / height).clamp(0.0, 1.0) * (sh - 1) as f32).min((sh - 1) as f32);
                let (y0, ty) = (fy.floor() as usize, fy.fract());
                for (i, out) in row.iter_mut().enumerate() {
                    let fx = (((i as f32 + 0.5) * cell / width).clamp(0.0, 1.0) * (sw - 1) as f32).min((sw - 1) as f32);
                    let (x0, tx) = (fx.floor() as usize, fx.fract());
                    let a = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
                    let b = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
                    *out = a * (1.0 - ty) + b * ty;
                }
            });
        }
        let top = ground.clone();
        Surface { width, height, n, m, cell, ground, top, base }
    }

    /// Lowest ground on the map (m above `base`).
    pub fn lowest(&self) -> f32 {
        self.ground.iter().copied().fold(f32::INFINITY, f32::min)
    }

    /// Ground from a height function (m above `base`) sampled at each cell centre, so the
    /// surface can follow exactly the terrain another view draws (the 3D mesh).
    pub fn from_fn(width: f32, height: f32, cell: f32, base: f32, f: impl Fn(f32, f32) -> f32 + Sync) -> Surface {
        let cell = cell.max(0.5);
        let n = ((width / cell).ceil() as usize).max(2);
        let m = ((height / cell).ceil() as usize).max(2);
        let mut ground = vec![0f32; n * m];
        ground.par_chunks_mut(n).enumerate().for_each(|(j, row)| {
            let y = ((j as f32 + 0.5) * cell).min(height);
            for (i, out) in row.iter_mut().enumerate() {
                *out = f(((i as f32 + 0.5) * cell).min(width), y);
            }
        });
        let top = ground.clone();
        Surface { width, height, n, m, cell, ground, top, base }
    }

    #[inline]
    fn idx(&self, x: f32, y: f32) -> Option<usize> {
        if !(x >= 0.0 && y >= 0.0 && x < self.width && y < self.height) {
            return None;
        }
        let i = ((x / self.cell) as usize).min(self.n - 1);
        let j = ((y / self.cell) as usize).min(self.m - 1);
        Some(j * self.n + i)
    }

    /// Ground height under a map point (0 off the map).
    pub fn ground_at(&self, x: f32, y: f32) -> f32 {
        self.idx(x, y).map(|k| self.ground[k]).unwrap_or(0.0)
    }

    /// Top of the obstacles at a map point (0 off the map).
    pub fn top_at(&self, x: f32, y: f32) -> f32 {
        self.idx(x, y).map(|k| self.top[k]).unwrap_or(0.0)
    }

    /// Raise the obstacle top at a map point to `h` (m above the base) if it is lower.
    pub fn raise(&mut self, x: f32, y: f32, h: f32) {
        if let Some(k) = self.idx(x, y) {
            if h > self.top[k] {
                self.top[k] = h;
            }
        }
    }

    /// Raise every cell a triangle covers to the triangle's height there. Points are (x, height, y).
    pub fn raise_triangle(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3]) {
        let e = |p: [f32; 3], q: [f32; 3]| (p[0] - q[0]).hypot(p[2] - q[2]);
        let longest = e(a, b).max(e(b, c)).max(e(c, a));
        let k = ((longest / (self.cell * 0.5)).ceil() as usize).clamp(1, 600);
        for i in 0..=k {
            for j in 0..=(k - i) {
                let (u, v) = (i as f32 / k as f32, j as f32 / k as f32);
                let p = |d: usize| a[d] + (b[d] - a[d]) * u + (c[d] - a[d]) * v;
                self.raise(p(0), p(2), p(1));
            }
        }
    }

    /// Raise a footprint given by its four corners (x, y on the map, in order) to `h`. With `round`
    /// only the ellipse inside the footprint is raised (a tree crown).
    pub fn raise_footprint(&mut self, corners: [(f32, f32); 4], h: f32, round: bool) {
        let [p0, p1, _, p3] = corners;
        let (ux, uy) = (p1.0 - p0.0, p1.1 - p0.1);
        let (vx, vy) = (p3.0 - p0.0, p3.1 - p0.1);
        let ku = ((ux.hypot(uy) / (self.cell * 0.5)).ceil() as usize).clamp(1, 400);
        let kv = ((vx.hypot(vy) / (self.cell * 0.5)).ceil() as usize).clamp(1, 400);
        for i in 0..=ku {
            let s = i as f32 / ku as f32;
            for j in 0..=kv {
                let t = j as f32 / kv as f32;
                if round && (s - 0.5).powi(2) + (t - 0.5).powi(2) > 0.25 {
                    continue;
                }
                self.raise(p0.0 + ux * s + vx * t, p0.1 + uy * s + vy * t, h);
            }
        }
    }
}

/// Settings for one [`viewshed`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewParams {
    /// Eye of the reference point above its ground (m).
    pub eye_ref: f32,
    /// Eye of the observers above their ground (m).
    pub eye_obs: f32,
    /// How far out to look (m).
    pub range: f32,
    /// Output cell size (m).
    pub cell: f32,
    /// Ray step (m); the surface cell is a good value.
    pub step: f32,
}

impl Default for ViewParams {
    fn default() -> Self {
        ViewParams { eye_ref: 1.8, eye_obs: 1.8, range: 1000.0, cell: 4.0, step: 2.0 }
    }
}

/// Which cells around a reference point can see it. The grid covers the square around the point
/// out to the range, clipped to the map.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewshed {
    /// Map position of the grid's top-left corner (m).
    pub x0: f32,
    pub y0: f32,
    pub cell: f32,
    pub w: usize,
    pub h: usize,
    /// 1 where an observer sees the point, 0 where not or out of range. Row-major.
    pub seen: Vec<u8>,
    /// The reference point and the range it was computed for.
    pub at: (f32, f32),
    pub range: f32,
}

impl Viewshed {
    pub fn seen_at(&self, x: f32, y: f32) -> bool {
        let (fx, fy) = ((x - self.x0) / self.cell, (y - self.y0) / self.cell);
        if fx < 0.0 || fy < 0.0 {
            return false;
        }
        let (i, j) = (fx as usize, fy as usize);
        i < self.w && j < self.h && self.seen[j * self.w + i] != 0
    }

    /// Share of a square of side `size` centred on (x, y) that sees the point, from 16 samples.
    pub fn seen_share(&self, x: f32, y: f32, size: f32) -> f32 {
        let at = |k: i32| (k as f32 + 0.5) / 4.0 * size - size * 0.5;
        let n = (0..16).filter(|k| self.seen_at(x + at(k % 4), y + at(k / 4))).count();
        n as f32 / 16.0
    }

    /// Share of the in-range cells on the map that see the point (0..1).
    pub fn share(&self) -> f32 {
        let r2 = self.range * self.range;
        let (mut n, mut s) = (0usize, 0usize);
        for j in 0..self.h {
            for i in 0..self.w {
                let (x, y) = (self.x0 + (i as f32 + 0.5) * self.cell, self.y0 + (j as f32 + 0.5) * self.cell);
                if (x - self.at.0).powi(2) + (y - self.at.1).powi(2) <= r2 {
                    n += 1;
                    s += (self.seen[j * self.w + i] != 0) as usize;
                }
            }
        }
        if n == 0 { 0.0 } else { s as f32 / n as f32 }
    }
}

/// Obstacles this close to the reference point or to the observer don't block: the person stands
/// beside the wall or tree, not inside it.
const NEAR_M: f32 = 3.0;
/// A line may graze an obstacle by this much (heightmap noise).
const CLEARANCE_M: f32 = 0.5;

/// The steepest obstacle angle along rays cast out from one eye: what hides the ground around it.
struct Horizon {
    at: (f32, f32),
    eye: f32,
    rays: usize,
    steps: usize,
    step: f32,
    near: usize,
    /// slope[r * steps + k]: steepest obstacle slope (dh / d) on ray r up to and including step k.
    slope: Vec<f32>,
}

impl Horizon {
    /// Cast rays from `at` (eye `eye_m` above the ground) out to `range`, enough that neighbouring
    /// rays are about `spacing` apart at the far end. Parallel over rays when `par`.
    fn cast(s: &Surface, at: (f32, f32), eye_m: f32, range: f32, spacing: f32, step: f32, par: bool) -> Horizon {
        let eye = s.ground_at(at.0, at.1) + eye_m;
        let rays = ((std::f32::consts::TAU * range / spacing).ceil() as usize).clamp(360, 16384);
        let steps = (range / step).ceil() as usize + 1;
        let near = (NEAR_M / step).ceil() as usize;
        let mut slope = vec![f32::NEG_INFINITY; rays * steps];
        let ray = |(r, row): (usize, &mut [f32])| {
            let a = r as f32 / rays as f32 * std::f32::consts::TAU;
            let (dx, dy) = (a.cos(), a.sin());
            let mut best = f32::NEG_INFINITY;
            for (k, out) in row.iter_mut().enumerate() {
                if k > near {
                    let d = k as f32 * step;
                    let (x, y) = (at.0 + dx * d, at.1 + dy * d);
                    // off the map nothing blocks; the horizon so far still holds
                    if x >= 0.0 && y >= 0.0 && x < s.width && y < s.height {
                        let v = (s.top_at(x, y) - CLEARANCE_M - eye) / d;
                        if v > best {
                            best = v;
                        }
                    }
                }
                *out = best;
            }
        };
        if par {
            slope.par_chunks_mut(steps).enumerate().for_each(ray);
        } else {
            slope.chunks_mut(steps).enumerate().for_each(ray);
        }
        Horizon { at, eye, rays, steps, step, near, slope }
    }

    /// Whether an eye `eye_m` above the ground at (x, y) has a clear line to this eye. Within range only.
    fn sees(&self, s: &Surface, x: f32, y: f32, eye_m: f32) -> bool {
        let (dx, dy) = (x - self.at.0, y - self.at.1);
        let d = (dx * dx + dy * dy).sqrt();
        // the last obstacle sample that counts sits NEAR_M short of the other end
        let lim = ((d - NEAR_M) / self.step).floor();
        if lim <= self.near as f32 {
            return true;
        }
        let a = dy.atan2(dx).rem_euclid(std::f32::consts::TAU);
        let r = ((a / std::f32::consts::TAU * self.rays as f32).round() as usize) % self.rays;
        let k = (lim as usize).min(self.steps - 1);
        (s.ground_at(x, y) + eye_m - self.eye) / d >= self.slope[r * self.steps + k]
    }
}

/// Where `at` can be seen from: radial sweep. Rays go out from the point; along each the steepest
/// obstacle angle so far is kept, and an observer is in sight when the line to their eye rises
/// above every obstacle between.
pub fn viewshed(s: &Surface, at: (f32, f32), p: &ViewParams) -> Viewshed {
    let range = p.range.max(p.cell);
    let cell = p.cell.max(0.5);
    let x0 = (at.0 - range).max(0.0);
    let y0 = (at.1 - range).max(0.0);
    let x1 = (at.0 + range).min(s.width);
    let y1 = (at.1 + range).min(s.height);
    let w = (((x1 - x0) / cell).ceil() as usize).max(1);
    let h = (((y1 - y0) / cell).ceil() as usize).max(1);
    let hz = Horizon::cast(s, at, p.eye_ref, range, cell, p.step.max(0.5), true);
    let r2 = range * range;
    let mut seen = vec![0u8; w * h];
    seen.par_chunks_mut(w).enumerate().for_each(|(j, row)| {
        let y = y0 + (j as f32 + 0.5) * cell;
        for (i, out) in row.iter_mut().enumerate() {
            let x = x0 + (i as f32 + 0.5) * cell;
            let d2 = (x - at.0).powi(2) + (y - at.1).powi(2);
            if d2 <= r2 && x < s.width && y < s.height && hz.sees(s, x, y, p.eye_obs) {
                *out = 1;
            }
        }
    });
    Viewshed { x0, y0, cell, w, h, seen, at, range }
}

/// Settings for [`exposure_grid`]: the same meaning as the homeserver's precomputed grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridParams {
    /// Cells per side.
    pub res: usize,
    pub range_m: f32,
    pub observer_spacing_m: f32,
    pub eye_m: f32,
    pub target_m: f32,
}

impl Default for GridParams {
    fn default() -> Self {
        GridParams { res: 256, range_m: 800.0, observer_spacing_m: 75.0, eye_m: 1.8, target_m: 1.0 }
    }
}

/// How exposed each spot is, over this surface (so buildings and trees block sight as solids): the
/// share of ground observers within range (on a regular lattice, eyes `eye_m` up) with a clear line
/// to a target `target_m` up there. Observers where `skip` says so (deep water) are left out.
/// `res * res` bytes, 0 hidden .. 255 seen by every observer in range, row-major, y south.
pub fn exposure_grid(s: &Surface, p: &GridParams, skip: impl Fn(f32, f32) -> bool + Sync) -> Vec<u8> {
    let res = p.res.max(2);
    let (cw, ch) = (s.width / res as f32, s.height / res as f32);
    let spacing = p.observer_spacing_m.max(cw.min(ch));
    let mut observers = Vec::new();
    let mut y = spacing * 0.5;
    while y < s.height {
        let mut x = spacing * 0.5;
        while x < s.width {
            if !skip(x, y) {
                observers.push((x, y));
            }
            x += spacing;
        }
        y += spacing;
    }
    let range = p.range_m.max(cw);
    let r2 = range * range;
    let step = s.cell.max(cw.min(ch) * 0.25);
    let (seen, n) = observers
        .par_iter()
        .fold(
            || (vec![0u32; res * res], vec![0u32; res * res]),
            |(mut seen, mut n), &at| {
                let hz = Horizon::cast(s, at, p.eye_m, range, cw.min(ch), step, false);
                let i0 = ((at.0 - range) / cw).floor().max(0.0) as usize;
                let i1 = (((at.0 + range) / cw).ceil() as usize).min(res);
                let j0 = ((at.1 - range) / ch).floor().max(0.0) as usize;
                let j1 = (((at.1 + range) / ch).ceil() as usize).min(res);
                for j in j0..j1 {
                    let ty = (j as f32 + 0.5) * ch;
                    for i in i0..i1 {
                        let tx = (i as f32 + 0.5) * cw;
                        if (tx - at.0).powi(2) + (ty - at.1).powi(2) > r2 {
                            continue;
                        }
                        let c = j * res + i;
                        n[c] += 1;
                        if hz.sees(s, tx, ty, p.target_m) {
                            seen[c] += 1;
                        }
                    }
                }
                (seen, n)
            },
        )
        .reduce(
            || (vec![0u32; res * res], vec![0u32; res * res]),
            |(mut a, mut an), (b, bn)| {
                for c in 0..a.len() {
                    a[c] += b[c];
                    an[c] += bn[c];
                }
                (a, an)
            },
        );
    seen.iter().zip(&n).map(|(&k, &m)| if m == 0 { 0 } else { ((k as f32 / m as f32) * 255.0).round() as u8 }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(size: f32) -> Surface {
        Surface::new(size, size, None, 2.0)
    }

    #[test]
    fn flat_ground_is_seen_everywhere_in_range() {
        let s = flat(1000.0);
        let v = viewshed(&s, (500.0, 500.0), &ViewParams { range: 300.0, ..Default::default() });
        assert!(v.seen_at(500.0, 250.0));
        assert!(v.seen_at(700.0, 600.0));
        // beyond the range
        assert!(!v.seen_at(500.0, 120.0));
        assert!(v.share() > 0.99, "share {}", v.share());
    }

    #[test]
    fn a_wall_hides_what_is_behind_it() {
        let mut s = flat(1000.0);
        // a 10 m high wall running north-south at x = 550, from y = 450 to 550
        s.raise_triangle([550.0, 10.0, 450.0], [550.0, 10.0, 550.0], [552.0, 10.0, 500.0]);
        s.raise_triangle([551.0, 10.0, 450.0], [551.0, 10.0, 550.0], [549.0, 10.0, 500.0]);
        let v = viewshed(&s, (500.0, 500.0), &ViewParams { range: 400.0, ..Default::default() });
        assert!(v.seen_at(530.0, 500.0), "in front of the wall");
        assert!(!v.seen_at(700.0, 500.0), "behind the wall");
        assert!(v.seen_at(300.0, 500.0), "the other way");
        assert!(v.seen_at(650.0, 800.0), "around the end of the wall");
    }

    #[test]
    fn a_hill_hides_the_far_slope() {
        // ground rises to a ridge at x = 300 and falls away behind it
        let n = 200usize;
        let hs: Vec<f32> = (0..n * n)
            .map(|k| {
                let x = (k % n) as f32 * 5.0;
                (40.0 - (x - 300.0).abs() * 0.4).max(0.0)
            })
            .collect();
        let s = Surface::new(1000.0, 1000.0, Some((&hs, n, n)), 2.0);
        let v = viewshed(&s, (100.0, 500.0), &ViewParams { range: 600.0, ..Default::default() });
        assert!(v.seen_at(250.0, 500.0), "the near slope");
        assert!(!v.seen_at(450.0, 500.0), "just behind the ridge");
    }

    #[test]
    fn from_fn_follows_the_given_terrain() {
        let s = Surface::from_fn(100.0, 100.0, 2.0, 5.0, |x, _| x * 0.1);
        assert!((s.ground_at(51.0, 10.0) - 5.1).abs() < 0.01);
        assert_eq!(s.top_at(51.0, 10.0), s.ground_at(51.0, 10.0));
        assert_eq!(s.base, 5.0);
    }

    #[test]
    fn exposure_grid_is_lower_behind_a_hill() {
        // a ridge 60 m high across x = 500; observers everywhere
        let n = 200usize;
        let hs: Vec<f32> = (0..n * n).map(|k| (60.0 - ((k % n) as f32 * 5.0 - 500.0).abs() * 0.5).max(0.0)).collect();
        let s = Surface::new(1000.0, 1000.0, Some((&hs, n, n)), 2.0);
        let p = GridParams { res: 50, range_m: 400.0, observer_spacing_m: 50.0, ..Default::default() };
        let g = exposure_grid(&s, &p, |_, _| false);
        let at = |x: f32, y: f32| g[(y / 20.0) as usize * 50 + (x / 20.0) as usize];
        // just past the ridge's foot only the near side sees you; far out on open flat ground most do
        assert!(at(650.0, 500.0) + 40 < at(100.0, 500.0), "behind {} open {}", at(650.0, 500.0), at(100.0, 500.0));
        // flat ground far from the ridge sees most observers in range
        assert!(at(100.0, 500.0) > 150);
    }

    #[test]
    fn exposure_grid_counts_buildings() {
        let mut a = flat(600.0);
        let p = GridParams { res: 30, range_m: 250.0, observer_spacing_m: 40.0, ..Default::default() };
        let open = exposure_grid(&a, &p, |_, _| false);
        // a ring of 20 m buildings around (300, 300)
        for k in 0..72 {
            let t = k as f32 / 72.0 * std::f32::consts::TAU;
            let (x, y) = (300.0 + 30.0 * t.cos(), 300.0 + 30.0 * t.sin());
            a.raise_footprint([(x - 3.0, y - 3.0), (x + 3.0, y - 3.0), (x + 3.0, y + 3.0), (x - 3.0, y + 3.0)], 20.0, false);
        }
        let walled = exposure_grid(&a, &p, |_, _| false);
        let c = 15 * 30 + 15;
        assert!(walled[c] < open[c] / 2, "walled {} open {}", walled[c], open[c]);
    }

    #[test]
    fn a_tree_crown_blocks() {
        let mut s = flat(400.0);
        s.raise_footprint([(240.0, 190.0), (260.0, 190.0), (260.0, 210.0), (240.0, 210.0)], 15.0, true);
        let v = viewshed(&s, (200.0, 200.0), &ViewParams { range: 150.0, ..Default::default() });
        assert!(!v.seen_at(300.0, 200.0));
        assert!(v.seen_at(300.0, 260.0));
    }
}
