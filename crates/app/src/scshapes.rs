//! The low-poly tree, bush and building stand-ins of SquadCalc's 3D mode, ported from
//! `src/js/squad3DTrees.js` (sh4rkman/SquadCalc, by Maxime "sharkman" Boussard, MIT Non-Commercial;
//! credited) so squadprob draws the same shapes, colours and species rules. Each builder follows the
//! JS function of the same name; three.js primitives (BoxGeometry, CylinderGeometry, ConeGeometry,
//! IcosahedronGeometry, CapsuleGeometry) are rebuilt with the same vertex layout.
//!
//! Colours are linear RGB, as three.js keeps them (`new THREE.Color(hex)` converts sRGB to linear;
//! `setUniformColor` values are already linear).

use regex::Regex;
use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;

pub type V3 = [f32; 3];

/// Non-indexed triangles with a linear colour per vertex.
#[derive(Clone, Default)]
pub struct Geo {
    pub pos: Vec<V3>,
    pub col: Vec<V3>,
}

/// sRGB byte value (0..1) to linear, as three.js's ColorManagement does.
pub fn srgb_to_linear(c: f32) -> f32 {
    if c < 0.04045 { c * 0.0773993808 } else { (c * 0.9478672986 + 0.0521327014).powf(2.4) }
}

/// `new THREE.Color(hex)`: linear RGB.
pub fn hex(c: u32) -> V3 {
    [srgb_to_linear(((c >> 16) & 255) as f32 / 255.0), srgb_to_linear(((c >> 8) & 255) as f32 / 255.0), srgb_to_linear((c & 255) as f32 / 255.0)]
}

impl Geo {
    fn from_tris(tris: Vec<V3>) -> Geo {
        let n = tris.len();
        Geo { pos: tris, col: vec![[1.0; 3]; n] }
    }
    fn translate(mut self, x: f32, y: f32, z: f32) -> Geo {
        for p in &mut self.pos {
            p[0] += x;
            p[1] += y;
            p[2] += z;
        }
        self
    }
    fn scale(mut self, x: f32, y: f32, z: f32) -> Geo {
        for p in &mut self.pos {
            p[0] *= x;
            p[1] *= y;
            p[2] *= z;
        }
        self
    }
    /// `rotateX(PI / 2)`: y -> z, z -> -y.
    fn rotate_x_half_pi(mut self) -> Geo {
        for p in &mut self.pos {
            let (y, z) = (p[1], p[2]);
            p[1] = -z;
            p[2] = y;
        }
        self
    }
    fn color(mut self, c: V3) -> Geo {
        self.col = vec![c; self.pos.len()];
        self
    }
    fn merge(parts: Vec<Geo>) -> Geo {
        let mut g = Geo::default();
        for p in parts {
            g.pos.extend(p.pos);
            g.col.extend(p.col);
        }
        g
    }
    pub fn bbox(&self) -> (V3, V3) {
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        for p in &self.pos {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        (lo, hi)
    }
    pub fn height(&self) -> f32 {
        let (lo, hi) = self.bbox();
        hi[1] - lo[1]
    }
    /// Move and scale into the unit cube, as the JS does after approximate packing.
    fn normalize_unit(self) -> Geo {
        let (lo, hi) = self.bbox();
        self.translate(-lo[0], -lo[1], -lo[2]).scale(1.0 / (hi[0] - lo[0]), 1.0 / (hi[1] - lo[1]), 1.0 / (hi[2] - lo[2]))
    }
    /// `rotateXZPlus90`: (x, z) -> (z, 1 - x) in the unit cube.
    fn rotate_xz_plus_90(mut self) -> Geo {
        for p in &mut self.pos {
            let (x, z) = (p[0], p[2]);
            p[0] = z;
            p[2] = 1.0 - x;
        }
        self
    }
}

fn quad(a: V3, b: V3, c: V3, d: V3) -> [V3; 6] {
    [a, b, c, a, c, d]
}

// ---------------------------------------------------------------- three.js primitives

/// `THREE.BoxGeometry(w, h, d)`, centred on the origin.
fn boxg(w: f32, h: f32, d: f32) -> Geo {
    let (x, y, z) = (w / 2.0, h / 2.0, d / 2.0);
    let p = |sx: f32, sy: f32, sz: f32| [sx * x, sy * y, sz * z];
    let mut t = Vec::with_capacity(36);
    // +x, -x, +y, -y, +z, -z
    t.extend(quad(p(1., 1., 1.), p(1., -1., 1.), p(1., -1., -1.), p(1., 1., -1.)));
    t.extend(quad(p(-1., 1., -1.), p(-1., -1., -1.), p(-1., -1., 1.), p(-1., 1., 1.)));
    t.extend(quad(p(-1., 1., -1.), p(-1., 1., 1.), p(1., 1., 1.), p(1., 1., -1.)));
    t.extend(quad(p(-1., -1., 1.), p(-1., -1., -1.), p(1., -1., -1.), p(1., -1., 1.)));
    t.extend(quad(p(-1., 1., 1.), p(-1., -1., 1.), p(1., -1., 1.), p(1., 1., 1.)));
    t.extend(quad(p(1., 1., -1.), p(1., -1., -1.), p(-1., -1., -1.), p(-1., 1., -1.)));
    Geo::from_tris(t)
}

/// `THREE.CylinderGeometry(rTop, rBottom, h, segments)` (caps included when their radius > 0),
/// centred on the origin. Ring points sit at (r sin t, y, r cos t).
fn cylinder(rt: f32, rb: f32, h: f32, n: usize) -> Geo {
    let ring = |r: f32, y: f32, k: usize| {
        let t = k as f32 / n as f32 * TAU;
        [r * t.sin(), y, r * t.cos()]
    };
    let (y0, y1) = (-h / 2.0, h / 2.0);
    let mut t = Vec::new();
    for k in 0..n {
        t.extend(quad(ring(rt, y1, k), ring(rb, y0, k), ring(rb, y0, k + 1), ring(rt, y1, k + 1)));
    }
    if rt > 0.0 {
        for k in 0..n {
            t.extend([[0.0, y1, 0.0], ring(rt, y1, k), ring(rt, y1, k + 1)]);
        }
    }
    if rb > 0.0 {
        for k in 0..n {
            t.extend([[0.0, y0, 0.0], ring(rb, y0, k + 1), ring(rb, y0, k)]);
        }
    }
    Geo::from_tris(t)
}

/// `THREE.IcosahedronGeometry(r, 0)`.
fn icosahedron(r: f32) -> Geo {
    let t = (1.0 + 5f32.sqrt()) / 2.0;
    let v: [V3; 12] = [
        [-1.0, t, 0.0], [1.0, t, 0.0], [-1.0, -t, 0.0], [1.0, -t, 0.0],
        [0.0, -1.0, t], [0.0, 1.0, t], [0.0, -1.0, -t], [0.0, 1.0, -t],
        [t, 0.0, -1.0], [t, 0.0, 1.0], [-t, 0.0, -1.0], [-t, 0.0, 1.0],
    ];
    let f: [[usize; 3]; 20] = [
        [0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11], [1, 5, 9], [5, 11, 4], [11, 10, 2], [10, 7, 6], [7, 1, 8],
        [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9], [4, 9, 5], [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1],
    ];
    let m = (1.0 + t * t).sqrt();
    let at = |i: usize| [v[i][0] / m * r, v[i][1] / m * r, v[i][2] / m * r];
    Geo::from_tris(f.iter().flat_map(|tri| [at(tri[0]), at(tri[1]), at(tri[2])]).collect())
}

/// `THREE.CapsuleGeometry(r, length, capSegments, radialSegments)`, centred on the origin.
fn capsule(r: f32, len: f32, caps: usize, radial: usize) -> Geo {
    // profile from the bottom pole to the top pole: (radius, y)
    let mut prof: Vec<(f32, f32)> = Vec::new();
    for i in 0..=caps {
        let a = -PI / 2.0 + i as f32 / caps as f32 * PI / 2.0;
        prof.push((r * a.cos(), -len / 2.0 + r * a.sin()));
    }
    for i in 0..=caps {
        let a = i as f32 / caps as f32 * PI / 2.0;
        prof.push((r * a.cos(), len / 2.0 + r * a.sin()));
    }
    let at = |j: usize, k: usize| {
        let t = k as f32 / radial as f32 * TAU;
        let (rr, y) = prof[j];
        [rr * t.sin(), y, rr * t.cos()]
    };
    let mut t = Vec::new();
    for j in 0..prof.len() - 1 {
        for k in 0..radial {
            t.extend(quad(at(j, k), at(j, k + 1), at(j + 1, k + 1), at(j + 1, k)));
        }
    }
    Geo::from_tris(t)
}

/// `buildPrismGeometry`: a footprint (x, z) extruded from y = 0 to `h`, capped from its centroid.
fn prism(pts: &[[f32; 2]], h: f32) -> Geo {
    let n = pts.len() as f32;
    let cx = pts.iter().map(|p| p[0]).sum::<f32>() / n;
    let cz = pts.iter().map(|p| p[1]).sum::<f32>() / n;
    let mut t = Vec::new();
    for i in 0..pts.len() {
        let [x0, z0] = pts[i];
        let [x1, z1] = pts[(i + 1) % pts.len()];
        t.extend(quad([x0, 0.0, z0], [x1, 0.0, z1], [x1, h, z1], [x0, h, z0]));
        t.extend([[cx, 0.0, cz], [x1, 0.0, z1], [x0, 0.0, z0]]);
        t.extend([[cx, h, cz], [x0, h, z0], [x1, h, z1]]);
    }
    Geo::from_tris(t)
}

/// A gable roof over [x0, x1] x [z0, z1] from the wall top to `top`; `along_x` runs the ridge along X.
fn gable(x0: f32, x1: f32, z0: f32, z1: f32, wall: f32, top: f32, along_x: bool) -> Vec<V3> {
    let p: [V3; 6] = if along_x {
        let zm = (z0 + z1) / 2.0;
        [[x0, wall, z0], [x0, wall, z1], [x0, top, zm], [x1, wall, z0], [x1, wall, z1], [x1, top, zm]]
    } else {
        let xm = (x0 + x1) / 2.0;
        [[x0, wall, z0], [x1, wall, z0], [xm, top, z0], [x0, wall, z1], [x1, wall, z1], [xm, top, z1]]
    };
    [0, 1, 2, 3, 5, 4, 0, 2, 5, 0, 5, 3, 1, 4, 5, 1, 5, 2].iter().map(|&i| p[i]).collect()
}

const WALL_H: f32 = 0.62;
const DOOR_RGB: V3 = [0.25, 0.2, 0.15];
const GLASS_RGB: V3 = [0.25, 0.3, 0.35];

// ---------------------------------------------------------------- vegetation

pub struct Tree {
    pub trunk: Geo,
    pub canopy: Geo,
    pub height: f32,
}

pub fn generic_tree() -> Tree {
    let th = 1.6;
    let trunk = cylinder(0.08, 0.1467, th, 6).translate(0.0, th / 2.0, 0.0).color(hex(0x5c4530));
    let cr = 0.825;
    let canopy = icosahedron(cr).translate(0.0, th + cr * 0.6, 0.0).color([1.0; 3]);
    let height = Geo::merge(vec![trunk.clone(), canopy.clone()]).height();
    Tree { trunk, canopy, height }
}

pub fn generic_columnar_tree() -> (Geo, f32) {
    let th = 1.0;
    let trunk = cylinder(0.1, 0.16, th, 6).translate(0.0, th / 2.0, 0.0).color(hex(0x5c4530));
    let (r, len) = (0.45, 2.3);
    let canopy = capsule(r, len, 4, 8).translate(0.0, th + len / 2.0 + r, 0.0).color(hex(0x3f6b34));
    let g = Geo::merge(vec![trunk, canopy]);
    let h = g.height();
    (g, h)
}

pub fn generic_conical_tree() -> (Geo, f32) {
    let th = 0.9;
    let trunk = cylinder(0.1, 0.16, th, 6).translate(0.0, th / 2.0, 0.0).color(hex(0x5c4530));
    let (r, ch) = (0.8, 2.2);
    let canopy = cylinder(0.0, r, ch, 8).translate(0.0, th + ch / 2.0, 0.0).color(hex(0x2f5c34));
    let g = Geo::merge(vec![trunk, canopy]);
    let h = g.height();
    (g, h)
}

pub fn generic_pine() -> (Geo, f32) {
    let th = 1.8;
    let trunk = cylinder(0.09, 0.15, th, 6).translate(0.0, th / 2.0, 0.0).color(hex(0x5c4530));
    let (r, ch) = (0.55, 1.1);
    let canopy = cylinder(0.0, r, ch, 8).translate(0.0, th + ch / 2.0, 0.0).color(hex(0x3a5c3f));
    let g = Geo::merge(vec![trunk, canopy]);
    let h = g.height();
    (g, h)
}

pub fn generic_bush() -> (Geo, f32) {
    let c = hex(0x5a7548);
    let blob = |r: f32, x: f32, y: f32, z: f32| icosahedron(r).scale(1.0, 0.65, 1.0).translate(x, y, z).color(c);
    let g = Geo::merge(vec![blob(0.7, 0.0, 0.45, 0.0), blob(0.45, 0.15, 0.75, -0.1)]);
    let h = g.height();
    (g, h)
}

// ---------------------------------------------------------------- buildings (unit cube shapes)

pub fn generic_box() -> Geo {
    boxg(1.0, 1.0, 1.0).translate(0.5, 0.5, 0.5)
}

fn notched(nx: f32, nz: f32) -> Vec<[f32; 2]> {
    vec![
        [nx, 0.0], [1.0 - nx, 0.0], [1.0 - nx, nz], [1.0, nz], [1.0, 1.0 - nz], [1.0 - nx, 1.0 - nz],
        [1.0 - nx, 1.0], [nx, 1.0], [nx, 1.0 - nz], [0.0, 1.0 - nz], [0.0, nz], [nx, nz],
    ]
}

/// A thin facade box (door or window) at (x, y, z), sized (sx, sy, sz).
fn panel(sx: f32, sy: f32, sz: f32, x: f32, y: f32, z: f32, c: V3) -> Geo {
    boxg(sx, sy, sz).translate(x, y, z).color(c)
}

pub fn generic_topped_box() -> Geo {
    let (main_h, top_x, top_z, nx, nz) = (0.9184, 0.3744, 0.1526, 0.0936, 0.375);
    let mut parts = vec![prism(&notched(nx, nz), main_h)];
    let top_h = 1.0 - main_h;
    parts.push(boxg(top_x, top_h, top_z).translate(0.5, main_h + top_h / 2.0, 0.5));
    let (dhw, dh, dt) = (0.0429, 0.1005, 0.0023);
    for max_x in [false, true] {
        let x = if max_x { 1.0 + dt / 2.0 } else { -dt / 2.0 };
        parts.push(panel(dt, dh, dhw * 2.0, x, dh / 2.0, 0.5, DOOR_RGB));
    }
    let floors = 8;
    let fh = main_h / floors as f32;
    let (whw, wh, off) = (0.0191, 0.0457, 0.066);
    let wing = [nz * 0.15, nz * 0.5, nz * 0.85, 1.0 - nz * 0.85, 1.0 - nz * 0.5, 1.0 - nz * 0.15];
    let win = |x: f32, z: f32, y: f32| panel(dt, wh, whw * 2.0, x, y, z, GLASS_RGB);
    for f in 0..floors {
        let y = (f as f32 + 0.5) * fh;
        if f > 0 {
            parts.push(win(-dt / 2.0, 0.5 - off, y));
            parts.push(win(-dt / 2.0, 0.5 + off, y));
            parts.push(win(1.0 + dt / 2.0, 0.5 - off, y));
            parts.push(win(1.0 + dt / 2.0, 0.5 + off, y));
        }
        for z in wing {
            parts.push(win(nx - dt / 2.0, z, y));
            parts.push(win(1.0 - nx + dt / 2.0, z, y));
        }
    }
    Geo::merge(parts)
}

pub fn generic_notched_apartment() -> Geo {
    let (nx, nz) = (0.1127, 0.1796);
    let mut parts = vec![prism(&notched(nx, nz), 1.0)];
    let (dhw, dh, dt) = (0.0337, 0.1937, 0.0022);
    for max_x in [false, true] {
        let x = if max_x { 1.0 + dt / 2.0 } else { -dt / 2.0 };
        parts.push(panel(dt, dh, dhw * 2.0, x, dh / 2.0, 0.5, DOOR_RGB));
    }
    let floors = 4;
    let fh = 1.0 / floors as f32;
    let (whw, wh) = (0.015, 0.0881);
    let door_face = [0.2513, 0.3946, 0.6054, 0.7487];
    let notch_face = [nz * 0.3, nz * 0.7, 1.0 - nz * 0.7, 1.0 - nz * 0.3];
    let win = |x: f32, z: f32, y: f32| panel(dt, wh, whw * 2.0, x, y, z, GLASS_RGB);
    for f in 0..floors {
        let y = (f as f32 + 0.5) * fh;
        if f > 0 {
            for z in door_face {
                parts.push(win(-dt / 2.0, z, y));
                parts.push(win(1.0 + dt / 2.0, z, y));
            }
        }
        for z in notch_face {
            parts.push(win(nx - dt / 2.0, z, y));
            parts.push(win(1.0 - nx + dt / 2.0, z, y));
        }
    }
    let (ehw, et) = (0.0225, 0.0015);
    for f in 0..floors {
        let y = (f as f32 + 0.5) * fh;
        parts.push(panel(ehw * 2.0, wh, et, 0.5, y, -et / 2.0, GLASS_RGB));
        parts.push(panel(ehw * 2.0, wh, et, 0.5, y, 1.0 + et / 2.0, GLASS_RGB));
    }
    Geo::merge(parts)
}

pub fn generic_cylinder() -> Geo {
    cylinder(0.5, 0.5, 1.0, 20).translate(0.5, 0.5, 0.5)
}

pub fn generic_chimney() -> Geo {
    let bh = 0.1727;
    let base = boxg(1.0, bh, 1.0).translate(0.5, bh / 2.0, 0.5);
    let sh = 1.0 - bh;
    let shaft = cylinder(0.3, 0.3, sh, 20).translate(0.5, bh + sh / 2.0, 0.5);
    Geo::merge(vec![base, shaft]).color([1.0; 3])
}

pub fn generic_log() -> Geo {
    cylinder(0.5, 0.5, 1.0, 16).rotate_x_half_pi().translate(0.5, 0.5, 0.5)
}

pub fn generic_log_pile() -> Geo {
    let r = 1.0 / 6.0;
    let gap = r * 3f32.sqrt();
    let c = hex(0x6b4a2f);
    let logs = [[r, r], [3.0 * r, r], [5.0 * r, r], [2.0 * r, r + gap], [4.0 * r, r + gap]]
        .iter()
        .map(|&[x, y]| cylinder(r, r, 1.0, 10).rotate_x_half_pi().translate(x, y, 0.5).color(c))
        .collect();
    Geo::merge(logs).normalize_unit()
}

pub fn generic_bunker() -> Geo {
    let top = 0.386;
    let tx0 = (1.0 - top) / 2.0;
    let tx1 = 1.0 - tx0;
    let (bl0, br0, bl1, br1) = ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0]);
    let (tl0, tr0, tl1, tr1) = ([tx0, 1.0, 0.0], [tx1, 1.0, 0.0], [tx0, 1.0, 1.0], [tx1, 1.0, 1.0]);
    let mut t = Vec::new();
    for q in [quad(bl0, br0, br1, bl1), quad(tl0, tr0, tr1, tl1), quad(bl0, br0, tr0, tl0), quad(bl1, br1, tr1, tl1), quad(bl0, tl0, tl1, bl1), quad(br0, tr0, tr1, br1)] {
        t.extend(q);
    }
    let (dh, dhw, dt) = (0.8, 0.1752, 0.005);
    Geo::merge(vec![Geo::from_tris(t), panel(dhw * 2.0, dh, dt, 0.5, dh / 2.0, 1.0, [0.15; 3])])
}

pub fn generic_tube_hangar() -> Geo {
    let seg = 16;
    let arc: Vec<[f32; 2]> = (0..=seg).map(|i| {
        let th = i as f32 / seg as f32 * PI;
        [0.5 - 0.5 * th.cos(), 0.5 * th.sin()]
    }).collect();
    let mut t = Vec::new();
    for i in 0..seg {
        let ([x0, y0], [x1, y1]) = (arc[i], arc[i + 1]);
        t.extend(quad([x0, y0, 0.0], [x1, y1, 0.0], [x1, y1, 1.0], [x0, y0, 1.0]));
    }
    for i in 0..seg {
        let ([x0, y0], [x1, y1]) = (arc[i], arc[i + 1]);
        t.extend([[0.5, 0.0, 0.0], [x1, y1, 0.0], [x0, y0, 0.0]]);
    }
    // z = 1 end wall with a doorway cut into its base (the JS triangulates the same outline)
    let (dx0, dx1, dh) = (0.5 - 0.07, 0.5 + 0.07, 0.5 * 0.6);
    let c = [0.5, dh, 1.0];
    for i in 0..seg {
        let ([x0, y0], [x1, y1]) = (arc[i], arc[i + 1]);
        t.extend([c, [x0, y0, 1.0], [x1, y1, 1.0]]);
    }
    t.extend([[0.0, 0.0, 1.0], [dx0, 0.0, 1.0], [dx0, dh, 1.0], [0.0, 0.0, 1.0], [dx0, dh, 1.0], c]);
    t.extend([[1.0, 0.0, 1.0], [dx1, dh, 1.0], [dx1, 0.0, 1.0], [1.0, 0.0, 1.0], c, [dx1, dh, 1.0]]);
    Geo::from_tris(t).normalize_unit()
}

pub struct Gabled {
    pub walls: Geo,
    pub roof: Geo,
}

pub fn generic_house(ridge_along_x: bool) -> Gabled {
    let walls = boxg(1.0, WALL_H, 1.0).translate(0.5, WALL_H / 2.0, 0.5);
    // default ridge along Z at x = 0.5; ridge_along_x swaps
    let roof = Geo::from_tris(gable(0.0, 1.0, 0.0, 1.0, WALL_H, 1.0, ridge_along_x));
    Gabled { walls, roof }
}

/// Doors and windows on a gabled house: (x face is max, z, y centre, height, half width, is door).
fn openings(list: &[(bool, f32, f32, f32, f32, bool)]) -> Vec<Geo> {
    let t = 0.005;
    list.iter()
        .map(|&(max_x, z, y, h, hw, door)| {
            let x = if max_x { 1.0 + t / 2.0 } else { -t / 2.0 };
            panel(t, h, hw * 2.0, x, y, z, if door { DOOR_RGB } else { GLASS_RGB })
        })
        .collect()
}

fn ten_columns() -> Vec<f32> {
    (0..10).map(|i| 0.05 + (i as f32 + 0.5) * 0.09).collect()
}

pub fn generic_facade_house() -> Gabled {
    let Gabled { walls, roof } = generic_house(false);
    let fh = WALL_H / 2.0;
    let (dh, wh, dhw, whw) = (fh * 0.7, fh * 0.3, 0.022, 0.018);
    let mut list = Vec::new();
    for (i, z) in ten_columns().into_iter().enumerate() {
        for floor in 0..2 {
            let door = floor == 0 && (i == 2 || i == 7);
            let opening = |door: bool| {
                let h = if door { dh } else { wh };
                let y = if door { h / 2.0 } else if floor == 0 { dh + h / 2.0 } else { floor as f32 * fh + fh / 2.0 };
                (h, y, if door { dhw } else { whw })
            };
            let (h, y, hw) = opening(door);
            list.push((true, z, y, h, hw, door));
            let (h, y, hw) = opening(false);
            list.push((false, z, y, h, hw, false));
        }
    }
    let mut parts = vec![walls];
    parts.extend(openings(&list));
    Gabled { walls: Geo::merge(parts), roof }
}

pub fn generic_four_story_apartment() -> Gabled {
    let Gabled { walls, roof } = generic_house(false);
    let fh = WALL_H / 4.0;
    let (dh, wh, dhw, whw) = (fh * 0.7, fh * 0.5, 0.022, 0.018);
    let mut list = Vec::new();
    for (i, z) in ten_columns().into_iter().enumerate() {
        if i == 2 || i == 7 {
            list.push((true, z, dh / 2.0, dh, dhw, true));
            list.push((true, z, 2.0 * fh, wh, whw, false));
            list.push((true, z, 3.0 * fh, wh, whw, false));
            list.push((false, z, 2.0 * fh, wh, whw, false));
            list.push((false, z, 3.0 * fh, wh, whw, false));
        } else {
            for floor in 1..4 {
                let y = floor as f32 * fh + fh / 2.0;
                list.push((true, z, y, wh, whw, false));
                list.push((false, z, y, wh, whw, false));
            }
        }
    }
    let mut parts = vec![walls];
    parts.extend(openings(&list));
    Gabled { walls: Geo::merge(parts), roof }
}

pub fn generic_three_story_small_apartment() -> Gabled {
    let Gabled { walls, roof } = generic_house(false);
    let floors = 3;
    let wh = 1.2 / 16.43;
    let whw = (1.2 / 18.50) / 2.0;
    let dh = 2.80 / 16.43;
    let dhw = (1.47 / 18.50) / 2.0;
    let cols: Vec<f32> = (0..5).map(|i| 0.05 + (i as f32 + 0.5) * 0.18).collect();
    let gap = 0.02;
    let (bottom, top) = (dh + gap, WALL_H - gap);
    let seg = (top - bottom) / floors as f32;
    let row: Vec<f32> = (0..floors).map(|i| bottom + (i as f32 + 0.5) * seg).collect();
    let mut list = Vec::new();
    for (i, z) in cols.into_iter().enumerate() {
        if i == 2 {
            list.push((true, z, dh / 2.0, dh, dhw, true));
            list.push((true, z, (row[0] + row[1]) / 2.0, wh, whw, false));
            list.push((true, z, (row[1] + row[2]) / 2.0, wh, whw, false));
        } else {
            for &y in &row {
                list.push((true, z, y, wh, whw, false));
                list.push((false, z, y, wh, whw, false));
            }
        }
    }
    let mut parts = vec![walls];
    parts.extend(openings(&list));
    Gabled { walls: Geo::merge(parts), roof }
}

pub struct Office {
    pub walls: Geo,
    pub windows: Geo,
    pub door: Geo,
}

pub fn generic_industrial_office() -> Office {
    let walls = generic_box();
    let fh = 0.5;
    let wh = 2.2 / 11.6;
    let ww = 1.6 / 31.93 * 2.0;
    let margin = [2.5 / 11.6, 1.8 / 11.6];
    let t = 0.005;
    let n = 7;
    let gap = (1.0 - n as f32 * ww) / (n as f32 + 1.0);
    let cols: Vec<f32> = (0..n).map(|i| gap * (i as f32 + 1.0) + ww * (i as f32 + 0.5)).collect();
    let door_ix = 2;
    let mut windows = Vec::new();
    for floor in 0..2 {
        for (i, &z) in cols.iter().enumerate() {
            if floor == 0 && i == door_ix {
                continue;
            }
            let y = floor as f32 * fh + margin[floor] + wh / 2.0;
            windows.push(panel(t, wh, ww, -t / 2.0, y, z, [1.0; 3]));
        }
    }
    let dh = 3.8 / 11.6;
    let (edw, edh) = (1.8 / 13.04, 3.2 / 11.6);
    let mut door = vec![panel(t, dh, ww, -t / 2.0, dh / 2.0, cols[door_ix], [1.0; 3])];
    for max_z in [true, false] {
        let z = if max_z { 1.0 + t / 2.0 } else { -t / 2.0 };
        door.push(panel(edw, edh, t, 0.5, fh + edh / 2.0, z, [1.0; 3]));
    }
    let n = 4;
    let (th, tw, tm) = (1.0 / 11.6, 2.0 / 31.93 * 2.0, 1.0 / 11.6);
    let gap = (1.0 - n as f32 * tw) / (n as f32 + 1.0);
    let ty = 1.0 - tm - th / 2.0;
    for i in 0..n {
        let z = gap * (i as f32 + 1.0) + tw * (i as f32 + 0.5);
        windows.push(panel(t, th, tw, 1.0 + t / 2.0, ty, z, [1.0; 3]));
    }
    Office { walls, windows: Geo::merge(windows), door: Geo::merge(door) }
}

pub fn generic_mono_slope_house() -> Gabled {
    let (grade, thick) = (0.15, 0.05);
    let b = boxg(1.0, WALL_H, 1.0).translate(0.5, WALL_H / 2.0, 0.5);
    let mut fill = Vec::new();
    for x in [0.0, 1.0] {
        fill.extend([[x, WALL_H, 0.0], [x, WALL_H, 1.0], [x, WALL_H + grade, 1.0]]);
    }
    fill.extend(quad([0.0, WALL_H, 1.0], [1.0, WALL_H, 1.0], [1.0, WALL_H + grade, 1.0], [0.0, WALL_H + grade, 1.0]));
    let walls = Geo::merge(vec![b, Geo::from_tris(fill)]).color([1.0; 3]);
    let (lo, hi) = (WALL_H, WALL_H + grade);
    let (b00, b10, b01, b11) = ([0.0, lo, 0.0], [1.0, lo, 0.0], [0.0, hi, 1.0], [1.0, hi, 1.0]);
    let (t00, t10, t01, t11) = ([0.0, lo + thick, 0.0], [1.0, lo + thick, 0.0], [0.0, hi + thick, 1.0], [1.0, hi + thick, 1.0]);
    let mut r = Vec::new();
    for q in [quad(t00, t10, t11, t01), quad(b00, b01, b11, b10), quad(b00, b10, t10, t00), quad(b01, t01, t11, b11), quad(b00, t00, t01, b01), quad(b10, b11, t11, t10)] {
        r.extend(q);
    }
    Gabled { walls, roof: Geo::from_tris(r) }
}

pub fn generic_mono_slope_house_door() -> (Geo, Geo, Geo) {
    let Gabled { walls, roof } = generic_mono_slope_house();
    let (t, dh, dw) = (0.005, 0.593, 0.549);
    let door = panel(t, dh, dw, 1.0 + t / 2.0, dh / 2.0, 0.5, [1.0; 3]);
    (walls.rotate_xz_plus_90(), roof.rotate_xz_plus_90(), door)
}

pub fn generic_l_shape() -> Geo {
    let top = boxg(1.0, WALL_H, 0.5).translate(0.5, WALL_H / 2.0, 0.75);
    let bl = boxg(0.5, WALL_H, 0.5).translate(0.25, WALL_H / 2.0, 0.25);
    Geo::merge(vec![top, bl]).color(hex(0x8a8f94))
}

pub fn generic_l_shape_box() -> Geo {
    let bottom = boxg(1.0, WALL_H, 0.5).translate(0.5, WALL_H / 2.0, 0.25);
    let tr = boxg(0.5, WALL_H, 0.5).translate(0.75, WALL_H / 2.0, 0.75);
    Geo::merge(vec![bottom, tr])
}

pub fn generic_l_shape_box2() -> Geo {
    let top = boxg(1.0, WALL_H, 0.5).translate(0.5, WALL_H / 2.0, 0.75);
    let br = boxg(0.5, WALL_H, 0.5).translate(0.75, WALL_H / 2.0, 0.25);
    Geo::merge(vec![top, br])
}

pub fn generic_l_shape_house() -> Gabled {
    let top = boxg(1.0, WALL_H, 0.5).translate(0.5, WALL_H / 2.0, 0.75);
    let right = boxg(0.5, WALL_H, 0.5).translate(0.75, WALL_H / 2.0, 0.25);
    let mut r = gable(0.0, 1.0, 0.5, 1.0, WALL_H, 1.0, true);
    r.extend(gable(0.5, 1.0, 0.0, 0.5, WALL_H, 1.0, false));
    Gabled { walls: Geo::merge(vec![top, right]), roof: Geo::from_tris(r) }
}

pub fn generic_l_shape_house2() -> Gabled {
    let bottom = boxg(1.0, WALL_H, 0.5).translate(0.5, WALL_H / 2.0, 0.25);
    let right = boxg(0.5, WALL_H, 0.5).translate(0.75, WALL_H / 2.0, 0.75);
    let mut r = gable(0.0, 1.0, 0.0, 0.5, WALL_H, 1.0, true);
    r.extend(gable(0.5, 1.0, 0.5, 1.0, WALL_H, 1.0, false));
    Gabled { walls: Geo::merge(vec![bottom, right]), roof: Geo::from_tris(r) }
}

pub fn generic_double_gable(ridge_along_z: bool) -> Gabled {
    let walls = boxg(1.0, WALL_H, 1.0).translate(0.5, WALL_H / 2.0, 0.5);
    let mut r = Vec::new();
    if ridge_along_z {
        r.extend(gable(0.0, 0.5, 0.0, 1.0, WALL_H, 1.0, false));
        r.extend(gable(0.5, 1.0, 0.0, 1.0, WALL_H, 1.0, false));
    } else {
        r.extend(gable(0.0, 1.0, 0.0, 0.5, WALL_H, 1.0, true));
        r.extend(gable(0.0, 1.0, 0.5, 1.0, WALL_H, 1.0, true));
    }
    Gabled { walls, roof: Geo::from_tris(r) }
}

pub fn generic_t_shape() -> Geo {
    let bar = boxg(1.0, WALL_H, 1.0 / 3.0).translate(0.5, WALL_H / 2.0, 1.0 / 6.0);
    let stem = boxg(1.0 / 3.0, WALL_H, 2.0 / 3.0).translate(0.5, WALL_H / 2.0, 2.0 / 3.0);
    Geo::merge(vec![bar, stem])
}

// ---------------------------------------------------------------- species rules and colours

pub const INDUSTRIALOFFICE_WINDOW_COLOR: u32 = 0x404d59;
pub const INDUSTRIALOFFICE_DOOR_COLOR: u32 = 0x403326;
pub const MONOSLOPE_ROOF_COLOR: u32 = 0x8a8a8a;
pub const MONOSLOPEHOUSEDOOR_ROOF_COLOR: u32 = 0x8fa695;
pub const MONOSLOPEHOUSEDOOR_WALL_COLOR: u32 = 0xa0927f;
pub const MONOSLOPEHOUSEDOOR_DOOR_COLOR: u32 = 0x403326;

pub const BOX_LIKE_KINDS: [&str; 23] = [
    "box", "house", "monoslopehouse", "monoslopehousedoor", "toppedbox", "notchedapartment", "facadehouse", "fourstoryapartment",
    "threestorysmallapartment", "industrialoffice", "lshape", "lshapehouse", "lshapehouse2", "tshape", "doublegable", "cylinder",
    "chimney", "log", "lshapebox", "lshapebox2", "logpile", "bunker", "tubehangar",
];

struct Rules {
    columnar: Vec<Regex>,
    conical: Vec<Regex>,
    pine: Vec<Regex>,
    trunk_only: Vec<Regex>,
    house_ridge_x: Vec<Regex>,
    doublegable_ridge_z: Vec<Regex>,
    box_color: Vec<(Regex, u32)>,
    roof_color: Vec<(Regex, u32)>,
    wall_color: Vec<(Regex, u32)>,
}

fn rules() -> &'static Rules {
    static R: OnceLock<Rules> = OnceLock::new();
    R.get_or_init(|| {
        let re = |s: &str| Regex::new(&format!("(?i){s}")).expect("pattern");
        let list = |v: &[&str]| v.iter().map(|s| re(s)).collect::<Vec<_>>();
        let colors = |v: &[(&str, u32)]| v.iter().map(|(s, c)| (re(s), *c)).collect::<Vec<_>>();
        Rules {
            columnar: list(&["^LombardyPoplar"]),
            conical: list(&["^SM_Norwayspruce"]),
            pine: list(&["^SM_Siberian", "^SM_Beech_03$"]),
            trunk_only: list(&["^SM_Tree_Destroyed", "^SM_Tree_Norway_Spruce_Dead_A$", "^SM_Tree_Norway_Spruce_Dead_B$", "^SM_Tree_Norway_Spruce_Dead_C$"]),
            house_ridge_x: list(&["^SM_NA_Barn_Beams$", "^Half_Ass_Factory_Main$", "^Half_Ass_Factory_Connector$", "^SM_EastAsia_VillageHouse_4mFill_01a$"]),
            doublegable_ridge_z: list(&["^StaticMesh_bigwarehouse2$"]),
            box_color: colors(&[
                ("^SM_ME_UrbRes_Bld_Med_09$", 0x555145),
                ("^SM_ME_UrbRes_Bld_Med_12$", 0x638085),
                ("^SM_Factory_Chimney_01", 0xb07f68),
                ("SM_ShippingContainer.*White", 0xc9c9c4),
                ("SM_ShippingContainer.*Green", 0x3f5c3a),
                ("SM_ShippingContainer.*Red", 0x8a3328),
                ("SM_ShippingContainer.*Yellow", 0xc9a227),
                ("SM_ShippingContainer.*Blue", 0x2f5270),
                ("olive", 0x5a5c3a),
                ("_tan_", 0xb0a89c),
                ("wood", 0x6b4a2f),
                ("pinelog", 0x6b4a2f),
                ("SM_Apartment_Block_8story_Base02", 0x8b8072),
                ("SM_Apartment_Block_4story02v1", 0x817f79),
                ("^(SM_)?ME_|^SM_IRQ_|^afg_|UrbCnt|Market_Buildings|Market_Shops|^shopfront_|^policestation|^SM_Construction_Site", 0xa89a7c),
                ("^SM_EastAsia_Offices_01a", 0x9c5b3c),
            ]),
            roof_color: colors(&[
                ("^SM_Norwayhouse_(2b|6a|5a)$", 0x626272),
                ("^SM_Norwayhouse_3c$", 0x8a8a8a),
                ("yellow", 0xab9a6e),
                ("red", 0xad7e74),
                ("blue", 0x536165),
                ("green", 0x708673),
                ("brick", 0x9c5b3c),
                ("white", 0xd8d4c8),
                ("gr[ae]y", 0x8a8a8a),
                ("wooden|wood", 0x6b4a2f),
                ("SM_Industrial_02", 0x8a8a8a),
            ]),
            wall_color: colors(&[
                ("SM_Industrial_02", 0x9c5b3c),
                ("^SM_Industrial_Small_Addon_01$", 0xbfb8a9),
                ("^SM_Norwayhouse_2b$", 0x908f51),
                ("^SM_Norwayhouse_(6a|5a)$", 0x613133),
                ("^SM_Norwayhouse_3c$", 0x1f3965),
                ("^(industrial_office1(_plain)?|CAF_industrial_office1)$", 0x636963),
            ]),
        }
    })
}

fn any(v: &[Regex], s: &str) -> bool {
    v.iter().any(|r| r.is_match(s))
}

fn pick(v: &[(Regex, u32)], s: &str, default: u32) -> u32 {
    v.iter().find(|(r, _)| r.is_match(s)).map_or(default, |(_, c)| *c)
}

pub fn is_columnar(name: &str) -> bool { any(&rules().columnar, name) }
pub fn is_conical(name: &str) -> bool { any(&rules().conical, name) }
pub fn is_pine(name: &str) -> bool { any(&rules().pine, name) }
pub fn is_trunk_only(name: &str) -> bool { any(&rules().trunk_only, name) }
pub fn is_house_ridge_x(name: &str) -> bool { any(&rules().house_ridge_x, name) }
pub fn is_doublegable_ridge_z(name: &str) -> bool { any(&rules().doublegable_ridge_z, name) }
pub fn box_color(label: &str) -> u32 { pick(&rules().box_color, label, 0x8a8f94) }
pub fn roof_color(label: &str) -> u32 { pick(&rules().roof_color, label, 0x7a4a3a) }
pub fn wall_color(label: &str) -> u32 { pick(&rules().wall_color, label, 0xb0a89c) }

pub fn canopy_color(label: &str) -> u32 {
    let l = label.to_ascii_lowercase();
    if l.contains("snowy") { 0xaabc82 } else if l.contains("fall") { 0x705c3a } else { 0x4a7c3f }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_fill_the_unit_cube() {
        for g in [generic_box(), generic_cylinder(), generic_chimney(), generic_log(), generic_log_pile(), generic_tube_hangar(), generic_bunker(), generic_t_shape()] {
            let (lo, hi) = g.bbox();
            for k in 0..3 {
                assert!(lo[k] > -0.01 && hi[k] < 1.01, "{lo:?} {hi:?}");
            }
            assert_eq!(g.pos.len() % 3, 0);
            assert_eq!(g.pos.len(), g.col.len());
        }
        let h = generic_house(false);
        assert!((h.roof.bbox().1[1] - 1.0).abs() < 1e-6 && (h.walls.bbox().1[1] - WALL_H).abs() < 1e-6);
    }

    #[test]
    fn tree_heights_match_three() {
        // trunk 0..1.6 m, icosahedron of 0.825 m centred at 2.095 m
        let t = generic_tree();
        let top = 1.6 + 0.825 * 0.6 + 0.825 * (1.0 + 5f32.sqrt()) / 2.0 / (1.0 + ((1.0 + 5f32.sqrt()) / 2.0).powi(2)).sqrt();
        assert!((t.height - top).abs() < 1e-4, "{}", t.height);
        let (_, h) = generic_conical_tree();
        assert!((h - 3.1).abs() < 1e-4);
    }

    #[test]
    fn species_rules() {
        assert!(is_conical("SM_Norwayspruce_Med01"));
        assert!(is_pine("SM_Beech_03") && !is_pine("SM_Beech_031"));
        assert_eq!(box_color("SM_ShippingContainer_40ft_Red"), 0x8a3328);
        assert_eq!(roof_color("barn_grey_roof"), 0x8a8a8a);
        assert_eq!(roof_color("SM_Norwayhouse_5a"), 0x626272);
        assert_eq!(wall_color("CAF_industrial_office1"), 0x636963);
        assert_eq!(canopy_color("SM_BirchLarge03_Fall"), 0x705c3a);
        assert!((hex(0xffffff)[0] - 1.0).abs() < 1e-6 && (hex(0x808080)[1] - 0.2158605).abs() < 1e-5);
    }
}
