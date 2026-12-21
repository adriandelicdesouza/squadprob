//! The 3D view's terrain at full height detail (#156): a height grid of about 1 m a point, answered
//! for ground queries and drawn as patches of 64 x 64 quads. Patches near the camera use every height,
//! patches far off every 2nd, 4th, 8th ..., so the triangle count stays level however fine the grid is.
//! Lighting always uses the full detail, through a texture of normals.

use glam::{Mat4, Vec3, Vec4};
use std::sync::OnceLock;

/// Height points per side at most; finer sources are sampled down to this.
pub const GRID_MAX: usize = 4097;
/// Quads per side of a patch.
const PATCH: usize = 64;
/// A patch is split into four finer ones while the camera is nearer than this many patch widths.
const SPLIT: f32 = 2.5;
/// Depth of the walls under the map edges (m below the lowest point).
const WALL_M: f32 = 40.0;

/// A patch grid point: column, row (0..=64), 1 on the hanging edge, unused.
pub type PatchVertex = [u8; 4];
pub type WallVertex = [f32; 3];

/// One patch to draw: its first height point, the points between its vertices, and how far its
/// hanging edge reaches down (m).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Patch {
    pub x: u32,
    pub y: u32,
    pub step: u32,
    pub drop: f32,
}

/// Lowest and highest point per patch at one detail level.
struct Level {
    w: usize,
    h: usize,
    range: Vec<(f32, f32)>,
}

type Mip = (usize, usize, Vec<[i8; 2]>);

/// Terrain heights for drawing and for ground queries, in metres above the lowest point.
pub struct Ground {
    pub w: f32,
    pub h: f32,
    n: usize,
    m: usize,
    hs: Vec<f32>,
    /// Lowest height of the source heightmap (m); heights here are relative to it.
    pub base: f32,
    /// Finest first; the last level is a single patch.
    levels: Vec<Level>,
    normals: OnceLock<Vec<Mip>>,
}

impl Ground {
    pub fn new(width: f32, height: f32, heights: Option<(&[f32], usize, usize)>) -> Ground {
        let (n, m, hs, base) = match heights {
            Some((src, sw, sh)) if sw >= 2 && sh >= 2 && src.len() >= sw * sh => {
                let src = &src[..sw * sh];
                let lo = src.iter().copied().filter(|v| v.is_finite()).fold(f32::MAX, f32::min);
                let lo = if lo < f32::MAX { lo } else { 0.0 };
                let fix = |v: f32| if v.is_finite() { v - lo } else { 0.0 };
                let (n, m) = (sw.min(GRID_MAX), sh.min(GRID_MAX));
                let hs = if (n, m) == (sw, sh) {
                    src.iter().map(|&v| fix(v)).collect()
                } else {
                    let (kx, ky) = ((sw - 1) as f32 / (n - 1) as f32, (sh - 1) as f32 / (m - 1) as f32);
                    let mut hs = Vec::with_capacity(n * m);
                    for j in 0..m {
                        for i in 0..n {
                            hs.push(bilinear(sw, sh, i as f32 * kx, j as f32 * ky, |k| fix(src[k])));
                        }
                    }
                    hs
                };
                (n, m, hs, lo)
            }
            _ => (2, 2, vec![0.0; 4], 0.0),
        };
        let levels = levels(&hs, n, m);
        Ground { w: width, h: height, n, m, hs, base, levels, normals: OnceLock::new() }
    }

    /// Height points across and down.
    pub fn size(&self) -> (usize, usize) {
        (self.n, self.m)
    }

    pub fn heights(&self) -> &[f32] {
        &self.hs
    }

    /// Metres between height points.
    pub fn spacing(&self) -> f32 {
        (self.w / (self.n - 1) as f32).max(self.h / (self.m - 1) as f32)
    }

    /// Height (m above the lowest point) at a map point, bilinear.
    pub fn at(&self, x: f32, y: f32) -> f32 {
        let fx = (x / self.w).clamp(0.0, 1.0) * (self.n - 1) as f32;
        let fy = (y / self.h).clamp(0.0, 1.0) * (self.m - 1) as f32;
        bilinear(self.n, self.m, fx, fy, |k| self.hs[k])
    }

    /// Whether the straight line between two world points (x, height, y; heights above the lowest point)
    /// clears the ground, with `exag` applied to the terrain. A first sightline query (#95).
    pub fn clear_line(&self, a: Vec3, b: Vec3, exag: f32) -> bool {
        let d = (b - a).length();
        let step = self.spacing().max(2.0);
        let k = (d / step).ceil().max(1.0) as usize;
        for s in 1..k {
            let p = a + (b - a) * (s as f32 / k as f32);
            if self.at(p.x, p.z) * exag > p.y + 0.5 {
                return false;
            }
        }
        true
    }

    /// The x and z of the surface normal at every height point (i8 over 127), with smaller averaged
    /// copies for the distance. Worked out once.
    pub fn normal_mips(&self) -> &[Mip] {
        self.normals.get_or_init(|| {
            let (n, m) = (self.n, self.m);
            let (dx, dz) = (self.w / (n - 1) as f32, self.h / (m - 1) as f32);
            let mut px = Vec::with_capacity(n * m);
            for j in 0..m {
                let (j0, j1) = (j.saturating_sub(1), (j + 1).min(m - 1));
                for i in 0..n {
                    let (i0, i1) = (i.saturating_sub(1), (i + 1).min(n - 1));
                    let gx = (self.hs[j * n + i1] - self.hs[j * n + i0]) / (dx * (i1 - i0) as f32);
                    let gz = (self.hs[j1 * n + i] - self.hs[j0 * n + i]) / (dz * (j1 - j0) as f32);
                    let k = -127.0 / (1.0 + gx * gx + gz * gz).sqrt();
                    px.push([(gx * k).round() as i8, (gz * k).round() as i8]);
                }
            }
            let mut mips = vec![(n, m, px)];
            while let Some((w, h, px)) = mips.last().filter(|l| l.0.max(l.1) > 1) {
                let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
                let mut out = Vec::with_capacity(nw * nh);
                for y in 0..nh {
                    let (y0, y1) = (y * 2, (y * 2 + 1).min(h - 1));
                    for x in 0..nw {
                        let (x0, x1) = (x * 2, (x * 2 + 1).min(w - 1));
                        let four = [px[y0 * w + x0], px[y0 * w + x1], px[y1 * w + x0], px[y1 * w + x1]];
                        out.push([0, 1].map(|c| (four.iter().map(|p| p[c] as i32).sum::<i32>() as f32 / 4.0).round() as i8));
                    }
                }
                mips.push((nw, nh, out));
            }
            mips
        })
    }

    /// The patches to draw from `eye`: those in view, split finer towards the camera.
    pub fn patches(&self, eye: Vec3, view_proj: &Mat4, exag: f32) -> Vec<Patch> {
        let mut out = Vec::new();
        self.visit(self.levels.len() - 1, 0, 0, eye, view_proj, exag, &mut out);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn visit(&self, l: usize, i: usize, j: usize, eye: Vec3, vp: &Mat4, exag: f32, out: &mut Vec<Patch>) {
        let lv = &self.levels[l];
        if i >= lv.w || j >= lv.h {
            return;
        }
        let (lo, hi) = lv.range[j * lv.w + i];
        let step = 1usize << l;
        let quads = PATCH * step;
        let (sx, sz) = (self.w / (self.n - 1) as f32, self.h / (self.m - 1) as f32);
        let drop = (hi - lo).min(4.0 * step as f32 * sx.max(sz)) + 0.5;
        let a = Vec3::new((i * quads) as f32 * sx, (lo - drop).max(0.0) * exag, (j * quads) as f32 * sz);
        let b = Vec3::new((((i + 1) * quads) as f32 * sx).min(self.w), hi * exag, (((j + 1) * quads) as f32 * sz).min(self.h));
        if outside(vp, a, b) {
            return;
        }
        let near = (eye - eye.clamp(a, b)).length();
        if l > 0 && near < SPLIT * quads as f32 * sx.max(sz) {
            for (di, dj) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                self.visit(l - 1, i * 2 + di, j * 2 + dj, eye, vp, exag, out);
            }
        } else {
            out.push(Patch { x: (i * quads) as u32, y: (j * quads) as u32, step: step as u32, drop });
        }
    }

    /// Walls down from each map edge, so the map reads as a solid block from low angles (triangles).
    pub fn walls(&self) -> Vec<WallVertex> {
        let (n, m) = (self.n, self.m);
        let (sx, sz) = (self.w / (n - 1) as f32, self.h / (m - 1) as f32);
        let mut out = Vec::with_capacity((n + m) * 12);
        let mut wall = |edge: &mut dyn Iterator<Item = (usize, usize)>| {
            let mut last: Option<WallVertex> = None;
            for (i, j) in edge {
                let p = [i as f32 * sx, self.hs[j * n + i], j as f32 * sz];
                if let Some(q) = last {
                    let (pd, qd) = ([p[0], -WALL_M, p[2]], [q[0], -WALL_M, q[2]]);
                    out.extend([q, qd, p, p, qd, pd]);
                }
                last = Some(p);
            }
        };
        wall(&mut (0..n).map(|i| (i, 0)));
        wall(&mut (0..n).map(|i| (i, m - 1)));
        wall(&mut (0..m).map(|j| (0, j)));
        wall(&mut (0..m).map(|j| (n - 1, j)));
        out
    }
}

/// Value at a fractional grid position, blended from the four points around it.
fn bilinear(w: usize, h: usize, fx: f32, fy: f32, g: impl Fn(usize) -> f32) -> f32 {
    let (x0, y0) = ((fx as usize).min(w - 2), (fy as usize).min(h - 2));
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    let k = y0 * w + x0;
    let a = g(k) * (1.0 - tx) + g(k + 1) * tx;
    let b = g(k + w) * (1.0 - tx) + g(k + w + 1) * tx;
    a * (1.0 - ty) + b * ty
}

/// True when a box lies wholly beyond one side of the view.
fn outside(vp: &Mat4, a: Vec3, b: Vec3) -> bool {
    let c: [Vec4; 8] = std::array::from_fn(|k| {
        let pick = |bit: usize, lo: f32, hi: f32| if k & bit == 0 { lo } else { hi };
        *vp * Vec4::new(pick(1, a.x, b.x), pick(2, a.y, b.y), pick(4, a.z, b.z), 1.0)
    });
    c.iter().all(|p| p.x < -p.w) || c.iter().all(|p| p.x > p.w) || c.iter().all(|p| p.y < -p.w) || c.iter().all(|p| p.y > p.w) || c.iter().all(|p| p.z < 0.0)
}

/// Height ranges per patch, from the finest patches up to the one that covers the map.
fn levels(hs: &[f32], n: usize, m: usize) -> Vec<Level> {
    let (w, h) = ((n - 1).div_ceil(PATCH), (m - 1).div_ceil(PATCH));
    let mut range = Vec::with_capacity(w * h);
    for j in 0..h {
        for i in 0..w {
            // both edges belong to the patch
            let (x0, x1) = (i * PATCH, ((i + 1) * PATCH).min(n - 1));
            let mut r = (f32::MAX, f32::MIN);
            for y in j * PATCH..=((j + 1) * PATCH).min(m - 1) {
                for &v in &hs[y * n + x0..=y * n + x1] {
                    r = (r.0.min(v), r.1.max(v));
                }
            }
            range.push(r);
        }
    }
    let mut out = vec![Level { w, h, range }];
    while let Some(l) = out.last().filter(|l| l.w.max(l.h) > 1) {
        let (w, h) = (l.w.div_ceil(2), l.h.div_ceil(2));
        let mut range = Vec::with_capacity(w * h);
        for j in 0..h {
            for i in 0..w {
                let mut r = (f32::MAX, f32::MIN);
                for y in j * 2..(j * 2 + 2).min(l.h) {
                    for x in i * 2..(i * 2 + 2).min(l.w) {
                        let c = l.range[y * l.w + x];
                        r = (r.0.min(c.0), r.1.max(c.1));
                    }
                }
                range.push(r);
            }
        }
        out.push(Level { w, h, range });
    }
    out
}

/// The grid every patch is drawn with: its vertices and triangle indices, with a hanging edge around it.
pub fn patch_mesh() -> (Vec<PatchVertex>, Vec<u16>) {
    let s = PATCH + 1;
    let mut v: Vec<PatchVertex> = (0..s * s).map(|k| [(k % s) as u8, (k / s) as u8, 0, 0]).collect();
    let mut idx = Vec::with_capacity(PATCH * (PATCH + 4) * 6);
    let mut quad = |a: usize, b: usize, c: usize, d: usize| idx.extend([a, c, b, b, c, d].map(|k| k as u16));
    for j in 0..PATCH {
        for i in 0..PATCH {
            let a = j * s + i;
            quad(a, a + 1, a + s, a + s + 1);
        }
    }
    let edges: [fn(usize) -> (usize, usize); 4] = [|k| (k, 0), |k| (k, PATCH), |k| (0, k), |k| (PATCH, k)];
    for e in edges {
        let start = v.len();
        for k in 0..s {
            let (i, j) = e(k);
            v.push([i as u8, j as u8, 1, 0]);
        }
        for k in 0..PATCH {
            let ((i0, j0), (i1, j1)) = (e(k), e(k + 1));
            quad(j0 * s + i0, j1 * s + i1, start + k, start + k + 1);
        }
    }
    (v, idx)
}

/// Smooth out the steps of heights stored in whole multiples of `step` metres. The true height lies
/// within half a step of the stored one, so no point moves further than that: gentle slopes lose
/// their terraces while banks, walls and cliffs stay as they are. Works from coarse to fine, so it
/// reaches across wide terraces cheaply.
pub fn smooth_steps(v: Vec<f32>, w: usize, h: usize, step: f32) -> Vec<f32> {
    let half = step.abs() * 0.5;
    if half <= 0.0 || w < 2 || h < 2 {
        return v;
    }
    let mut pyramid = vec![(v, w, h)];
    while pyramid.len() < 7 {
        let (d, w, h) = pyramid.last().unwrap();
        let (w, h) = (*w, *h);
        if w.min(h) < 16 {
            break;
        }
        let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
        let mut out = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            let (r0, r1) = (y * 2 * w, (y * 2 + 1).min(h - 1) * w);
            for x in 0..nw {
                let (x0, x1) = (x * 2, (x * 2 + 1).min(w - 1));
                out.push((d[r0 + x0] + d[r0 + x1] + d[r1 + x0] + d[r1 + x1]) * 0.25);
            }
        }
        pyramid.push((out, nw, nh));
    }
    let (mut u, mut uw, mut uh) = pyramid.last().cloned().unwrap();
    while let Some((d, w, h)) = pyramid.pop() {
        if (uw, uh) != (w, h) {
            let mut up = Vec::with_capacity(w * h);
            for y in 0..h {
                let fy = (y as f32 * 0.5 - 0.25).clamp(0.0, (uh - 1) as f32);
                for x in 0..w {
                    let fx = (x as f32 * 0.5 - 0.25).clamp(0.0, (uw - 1) as f32);
                    up.push(bilinear(uw, uh, fx, fy, |k| u[k]));
                }
            }
            (u, uw, uh) = (up, w, h);
        }
        let mut tmp = vec![0f32; w * h];
        for _ in 0..3 {
            for (o, r) in tmp.chunks_exact_mut(w).zip(u.chunks_exact(w)) {
                o[0] = (r[0] * 3.0 + r[1]) * 0.25;
                for (o, r) in o[1..w - 1].iter_mut().zip(r.windows(3)) {
                    *o = (r[0] + 2.0 * r[1] + r[2]) * 0.25;
                }
                o[w - 1] = (r[w - 1] * 3.0 + r[w - 2]) * 0.25;
            }
            for y in 0..h {
                let above = &tmp[y.saturating_sub(1) * w..][..w];
                let here = &tmp[y * w..][..w];
                let below = &tmp[(y + 1).min(h - 1) * w..][..w];
                let (out, src) = (&mut u[y * w..][..w], &d[y * w..][..w]);
                for x in 0..w {
                    out[x] = ((above[x] + 2.0 * here[x] + below[x]) * 0.25).clamp(src[x] - half, src[x] + half);
                }
            }
        }
    }
    u
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hills(n: usize) -> Vec<f32> {
        (0..n * n).map(|k| 40.0 + 30.0 * ((k % n) as f32 * 0.02).sin() * ((k / n) as f32 * 0.013).cos()).collect()
    }

    fn view(eye: Vec3, to: Vec3) -> Mat4 {
        Mat4::perspective_rh(50f32.to_radians(), 1.6, 0.5, 30000.0) * Mat4::look_at_rh(eye, to, Vec3::Y)
    }

    #[test]
    fn ground_interpolates_heights() {
        // 2x2 heightmap over a 100 m square: 10 m rise west to east
        let h = [10.0, 20.0, 10.0, 20.0];
        let g = Ground::new(100.0, 100.0, Some((&h, 2, 2)));
        assert!((g.base - 10.0).abs() < 1e-4);
        assert!(g.at(0.0, 50.0).abs() < 1e-3);
        assert!((g.at(100.0, 50.0) - 10.0).abs() < 1e-3);
        assert!((g.at(50.0, 0.0) - 5.0).abs() < 1e-3);
    }

    #[test]
    fn sightline_blocked_by_a_ridge() {
        // 3 columns: low, high ridge, low
        let h = [0.0, 50.0, 0.0, 0.0, 50.0, 0.0];
        let g = Ground::new(200.0, 100.0, Some((&h, 3, 2)));
        let a = Vec3::new(5.0, 2.0, 50.0);
        let b = Vec3::new(195.0, 2.0, 50.0);
        assert!(!g.clear_line(a, b, 1.0));
        assert!(g.clear_line(Vec3::new(5.0, 80.0, 50.0), Vec3::new(195.0, 80.0, 50.0), 1.0));
    }

    #[test]
    fn detail_of_the_source_is_kept() {
        // a 1 m wide, 5 m high wall on a 1 m grid
        let n = 1025;
        let mut h = vec![0.0f32; n * n];
        for j in 0..n {
            h[j * n + 700] = 5.0;
        }
        let g = Ground::new(1024.0, 1024.0, Some((&h, n, n)));
        assert_eq!(g.size(), (n, n));
        assert!((g.at(700.0, 300.0) - 5.0).abs() < 1e-3);
        assert!(g.at(698.0, 300.0).abs() < 1e-3);
    }

    #[test]
    fn patches_cover_the_map_once() {
        // looking straight down from high up: everything is in view
        let (n, m) = (1000, 700);
        let h: Vec<f32> = (0..n * m).map(|k| (k % 97) as f32 * 0.1).collect();
        let g = Ground::new(2000.0, 1400.0, Some((&h, n, m)));
        let eye = Vec3::new(300.0, 2500.0, 700.0);
        let ps = g.patches(eye, &view(eye, Vec3::new(1000.0, 0.0, 701.0)), 1.0);
        let mut seen = vec![0u8; (n - 1) * (m - 1)];
        for p in &ps {
            let q = PATCH * p.step as usize;
            for y in p.y as usize..(p.y as usize + q).min(m - 1) {
                for x in p.x as usize..(p.x as usize + q).min(n - 1) {
                    seen[y * (n - 1) + x] += 1;
                }
            }
        }
        assert!(seen.iter().all(|&c| c == 1), "a gap or an overlap");
    }

    #[test]
    fn patches_are_fine_near_the_camera_and_few() {
        let n = 4097;
        let hs = hills(n);
        let g = Ground::new(4096.0, 4096.0, Some((&hs, n, n)));
        let eye = Vec3::new(2000.0, 90.0, 2000.0);
        let ps = g.patches(eye, &view(eye, Vec3::new(2300.0, 40.0, 1500.0)), 1.0);
        assert_eq!(ps.iter().map(|p| p.step).min(), Some(1));
        assert!(ps.iter().any(|p| p.step >= 8));
        assert!(ps.len() < 200, "{} patches", ps.len());
        // behind the camera nothing is drawn
        assert!(ps.iter().all(|p| !(p.x < 1000 && p.y > 3000)));
    }

    #[test]
    fn normals_lean_downhill() {
        // 45 degree slope rising east
        let hs: Vec<f32> = (0..33 * 33).map(|k| (k % 33) as f32).collect();
        let g = Ground::new(32.0, 32.0, Some((&hs, 33, 33)));
        let mips = g.normal_mips();
        assert_eq!((mips[0].0, mips[0].1), (33, 33));
        assert_eq!(mips[0].2[16 * 33 + 16], [-90, 0]);
        assert_eq!((mips.last().unwrap().0, mips.len()), (1, 6));
        assert_eq!(mips.last().unwrap().2, vec![[-90, 0]]);
    }

    #[test]
    fn smoothing_removes_terraces_and_keeps_cliffs() {
        // a 2% slope stored in 0.5 m steps (25 m terraces), then a 20 m cliff
        let (w, h, step) = (512, 64, 0.5f32);
        let real = |x: usize| x as f32 * 0.02 + if x >= 400 { 20.0 } else { 0.0 };
        let v: Vec<f32> = (0..w * h).map(|k| (real(k % w) / step).round() * step).collect();
        let s = smooth_steps(v.clone(), w, h, step);
        assert!(v.iter().zip(&s).all(|(a, b)| (a - b).abs() <= step / 2.0 + 1e-4));
        let row = &s[32 * w..33 * w];
        let steepest = (40..360).map(|x| (row[x + 1] - row[x]).abs()).fold(0.0, f32::max);
        assert!(steepest < 0.06, "terrace edge left: {steepest} m in 1 m");
        assert!(row[400] - row[399] > 19.0, "cliff blurred: {}", row[400] - row[399]);
    }
}
