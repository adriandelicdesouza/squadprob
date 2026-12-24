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
    /// Rotate about the Y axis by `a` radians.
    fn rotate_y(mut self, a: f32) -> Geo {
        let (s, c) = a.sin_cos();
        for p in &mut self.pos {
            let (x, z) = (p[0], p[2]);
            p[0] = x * c + z * s;
            p[2] = -x * s + z * c;
        }
        self
    }
    /// Rotate about the Z axis by `a` radians (positive tilts `+X` up toward `+Y`).
    fn rotate_z(mut self, a: f32) -> Geo {
        let (s, c) = a.sin_cos();
        for p in &mut self.pos {
            let (x, y) = (p[0], p[1]);
            p[0] = x * c - y * s;
            p[1] = x * s + y * c;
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

// ---------------------------------------------------------------- unit & vehicle 3D models (#200)

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum UnitModel {
    Infantry = 0,
    Tank = 1,
    Ifv = 2,
    Truck = 3,
    Car = 4,
    Heli = 5,
    Boat = 6,
    Fob = 7,
    Hab = 8,
    Rally = 9,
    /// A FOB deployable (#275): a sandbagged emplacement with a barrel.
    Deployable = 10,
}

impl UnitModel {
    pub const ALL: [UnitModel; 11] = [
        UnitModel::Infantry,
        UnitModel::Tank,
        UnitModel::Ifv,
        UnitModel::Truck,
        UnitModel::Car,
        UnitModel::Heli,
        UnitModel::Boat,
        UnitModel::Fob,
        UnitModel::Hab,
        UnitModel::Rally,
        UnitModel::Deployable,
    ];
}

/// Classify a vehicle mark or roster entry by its `vclass` / `rawType` into a 3D model.
pub fn classify_vehicle(vclass: Option<&str>, name: Option<&str>) -> UnitModel {
    let s = format!("{} {}", vclass.unwrap_or(""), name.unwrap_or("")).to_ascii_uppercase();
    if s.contains("HELI") || s.contains("HELO") || s.contains("CHOPPER") || s.contains("UH-60") || s.contains("MI-8") || s.contains("NH90") || s.contains("Z-8") {
        UnitModel::Heli
    } else if s.contains("BOAT") || s.contains("RHIB") {
        UnitModel::Boat
    } else if s.contains("MBT") || s.contains("TANK") || s.contains("ABRAMS") || s.contains("LEOPARD") || s.contains("CHALLENGER") || s.contains("T-72") || s.contains("T-90") || s.contains("T-62") {
        UnitModel::Tank
    } else if s.contains("IFV") || s.contains("APC") || s.contains("AAV") || s.contains("BTR") || s.contains("BMP") || s.contains("LAV") || s.contains("STRYKER") || s.contains("BRADLEY") || s.contains("WARRIOR") || s.contains("MTLB") || s.contains("BMD") {
        UnitModel::Ifv
    } else if s.contains("TRUCK") || s.contains("LOGI") || s.contains("TRANSPORT") || s.contains("URAL") || s.contains("M939") || s.contains("HX60") || s.contains("KAMAZ") {
        UnitModel::Truck
    } else if s.contains("JEEP") || s.contains("MRAP") || s.contains("CAR") || s.contains("TECH") || s.contains("TIGR") || s.contains("MATV") || s.contains("TAPV") || s.contains("BRDM") || s.contains("SCOUT") || s.contains("QUAD") || s.contains("BIKE") {
        UnitModel::Car
    } else {
        UnitModel::Ifv
    }
}

/// Build the low-poly 3D mesh for a [`UnitModel`] (facing `+X`, standing on `y = 0`).
pub fn unit_mesh(m: UnitModel) -> Geo {
    match m {
        UnitModel::Infantry => infantry_figure(),
        UnitModel::Tank => vehicle_tank(),
        UnitModel::Ifv => vehicle_ifv(),
        UnitModel::Truck => vehicle_truck(),
        UnitModel::Car => vehicle_car(),
        UnitModel::Heli => vehicle_heli(),
        UnitModel::Boat => vehicle_boat(),
        UnitModel::Fob => structure_fob(),
        UnitModel::Hab => structure_hab(),
        UnitModel::Rally => structure_rally(),
        UnitModel::Deployable => structure_deployable(),
    }
}

/// Standing toy-soldier infantry figurine (~1.8 m tall, circular base, facing `+X`).
/// Neutral bright/dark shading so side colour tint reads cleanly.
pub fn infantry_figure() -> Geo {
    let base = hex(0xc8c8c8);
    let main = hex(0xe8e8e8);
    let trim = hex(0xb0b0b0);
    let dark = hex(0x4a4a4a);
    let skin = hex(0xdcc2aa);
    let gun = hex(0x323438);
    Geo::merge(vec![
        // chunky tabletop miniature plinth
        cylinder(0.50, 0.56, 0.10, 12).translate(0.0, 0.05, 0.0).color(base),
        // boots
        boxg(0.28, 0.14, 0.16).translate(0.04, 0.17, -0.13).color(dark),
        boxg(0.28, 0.14, 0.16).translate(-0.02, 0.17, 0.13).color(dark),
        // legs
        cylinder(0.09, 0.11, 0.62, 8).translate(0.01, 0.52, -0.13).color(main),
        cylinder(0.09, 0.11, 0.62, 8).translate(-0.02, 0.52, 0.13).color(main),
        // belt + pouches
        boxg(0.28, 0.10, 0.44).translate(0.0, 0.84, 0.0).color(dark),
        boxg(0.10, 0.12, 0.10).translate(0.15, 0.84, -0.12).color(trim),
        boxg(0.10, 0.12, 0.10).translate(0.15, 0.84, 0.12).color(trim),
        // torso / plate carrier
        boxg(0.30, 0.52, 0.44).translate(0.0, 1.14, 0.0).color(main),
        boxg(0.33, 0.34, 0.34).translate(0.01, 1.16, 0.0).color(trim),
        // backpack + bedroll
        boxg(0.18, 0.42, 0.34).translate(-0.22, 1.16, 0.0).color(trim),
        cylinder(0.07, 0.07, 0.32, 8).rotate_x_half_pi().translate(-0.24, 1.41, 0.0).color(dark),
        // shoulder pads + arms angled forward onto rifle
        cylinder(0.09, 0.09, 0.24, 8).rotate_z(0.6).translate(0.08, 1.24, -0.25).color(main),
        cylinder(0.09, 0.09, 0.24, 8).rotate_z(0.8).translate(0.16, 1.20, 0.23).color(main),
        boxg(0.28, 0.11, 0.11).translate(0.26, 1.16, -0.14).color(main),
        boxg(0.28, 0.11, 0.11).translate(0.24, 1.16, 0.14).color(main),
        // head + rounded helmet + NVG mount
        cylinder(0.11, 0.12, 0.20, 10).translate(0.01, 1.51, 0.0).color(skin),
        cylinder(0.10, 0.16, 0.16, 10).translate(0.0, 1.67, 0.0).color(main),
        boxg(0.30, 0.05, 0.30).translate(0.01, 1.60, 0.0).color(trim),
        boxg(0.06, 0.07, 0.08).translate(0.14, 1.66, 0.0).color(dark),
        // rifle + magazine + optic pointing +X
        boxg(0.92, 0.09, 0.07).translate(0.46, 1.18, 0.06).color(gun),
        boxg(0.18, 0.12, 0.06).translate(0.08, 1.14, 0.06).color(dark),
        boxg(0.07, 0.14, 0.05).translate(0.46, 1.09, 0.06).color(dark),
        boxg(0.16, 0.07, 0.05).translate(0.36, 1.25, 0.06).color(dark),
    ])
}

/// Toy-soldier Main Battle Tank (~7.4 m hull, roadwheels, sloped glacis, turret bustle & fume extractor, facing `+X`).
pub fn vehicle_tank() -> Geo {
    let body = hex(0xe6e6e6);
    let shade = hex(0xc2c2c2);
    let dark = hex(0x3a3c3e);
    let metal = hex(0x64686c);
    let mut parts = vec![
        // track housings & armored side skirts
        boxg(6.9, 0.62, 0.78).translate(0.0, 0.62, -1.48).color(dark),
        boxg(6.9, 0.62, 0.78).translate(0.0, 0.62, 1.48).color(dark),
        boxg(6.6, 0.36, 0.16).translate(0.0, 0.88, -1.88).color(shade),
        boxg(6.6, 0.36, 0.16).translate(0.0, 0.88, 1.88).color(shade),
        // main hull & rear engine deck
        boxg(7.0, 0.82, 2.34).translate(-0.1, 1.12, 0.0).color(body),
        boxg(2.0, 0.16, 2.04).translate(-2.4, 1.56, 0.0).color(dark),
        // sloped front glacis
        boxg(1.6, 0.56, 2.32).rotate_z(-0.34).translate(3.05, 1.02, 0.0).color(body),
        // fenders
        boxg(1.0, 0.12, 0.82).rotate_z(-0.25).translate(3.45, 0.96, -1.48).color(shade),
        boxg(1.0, 0.12, 0.82).rotate_z(-0.25).translate(3.45, 0.96, 1.48).color(shade),
        // chamfered turret + cheeks + bustle rack
        boxg(3.1, 0.78, 2.22).translate(-0.15, 1.90, 0.0).color(body),
        boxg(1.1, 0.68, 1.88).rotate_z(-0.32).translate(1.30, 1.88, 0.0).color(shade),
        boxg(1.2, 0.64, 2.10).translate(-2.05, 1.98, 0.0).color(shade),
        boxg(0.85, 0.28, 1.85).translate(-2.25, 2.36, 0.0).color(dark),
        // smoke grenade dischargers
        cylinder(0.14, 0.14, 0.42, 6).rotate_z(0.9).translate(1.25, 2.02, -1.16).color(dark),
        cylinder(0.14, 0.14, 0.42, 6).rotate_z(0.9).translate(1.25, 2.02, 1.16).color(dark),
        // commander cupola, hatch, optic & whip antenna
        cylinder(0.38, 0.42, 0.28, 10).translate(-0.75, 2.40, -0.48).color(shade),
        cylinder(0.32, 0.34, 0.18, 10).translate(-0.75, 2.36, 0.48).color(shade),
        boxg(0.36, 0.22, 0.28).translate(0.55, 2.40, 0.52).color(dark),
        cylinder(0.03, 0.04, 1.85, 6).translate(-1.85, 3.25, -0.82).color(dark),
        // stepped main gun barrel + bore evacuator (fume extractor) + coax mount
        boxg(0.75, 0.42, 0.58).translate(1.65, 1.92, 0.0).color(shade),
        cylinder(0.12, 0.13, 4.4, 10).rotate_z(-PI / 2.0).translate(3.85, 1.92, 0.0).color(metal),
        cylinder(0.20, 0.20, 0.95, 10).rotate_z(-PI / 2.0).translate(3.75, 1.92, 0.0).color(metal),
        cylinder(0.14, 0.14, 0.25, 8).rotate_z(-PI / 2.0).translate(6.05, 1.92, 0.0).color(dark),
    ];
    // 6 pairs of roadwheels + drive sprockets
    for x in [-2.7, -1.62, -0.54, 0.54, 1.62, 2.7] {
        for z in [-1.48, 1.48] {
            parts.push(cylinder(0.42, 0.42, 0.84, 10).rotate_x_half_pi().translate(x, 0.42, z).color(dark));
            parts.push(cylinder(0.20, 0.20, 0.88, 8).rotate_x_half_pi().translate(x, 0.42, z).color(shade));
        }
    }
    Geo::merge(parts)
}

/// Toy-soldier IFV / APC (~6.5 m hull, 8 hubcap wheels, sloped nose, autocannon turret facing `+X`).
pub fn vehicle_ifv() -> Geo {
    let body = hex(0xe2e2e2);
    let shade = hex(0xbcbcbc);
    let dark = hex(0x3a3c3e);
    let metal = hex(0x606468);
    let mut parts = vec![
        // lower chassis & hull
        boxg(6.3, 0.58, 2.15).translate(0.0, 0.72, 0.0).color(dark),
        boxg(6.2, 0.92, 2.54).translate(-0.1, 1.24, 0.0).color(body),
        // sloped bow & upper glacis
        boxg(1.3, 0.68, 2.46).rotate_z(-0.42).translate(3.05, 1.12, 0.0).color(body),
        // rear troop ramp + trim
        boxg(0.26, 1.05, 1.65).rotate_z(0.18).translate(-3.18, 1.16, 0.0).color(shade),
        // roof hatches
        boxg(1.1, 0.10, 1.4).translate(-1.85, 1.74, 0.0).color(shade),
        // chamfered autocannon turret
        boxg(1.95, 0.62, 1.58).translate(0.25, 2.02, 0.0).color(body),
        boxg(0.75, 0.52, 1.38).rotate_z(-0.28).translate(1.10, 2.00, 0.0).color(shade),
        cylinder(0.26, 0.28, 0.20, 8).translate(-0.15, 2.40, -0.32).color(shade),
        boxg(0.32, 0.20, 0.24).translate(0.55, 2.40, 0.36).color(dark),
        // autocannon barrel + muzzle brake + smoke tubes + antenna
        cylinder(0.07, 0.09, 2.8, 8).rotate_z(-PI / 2.0).translate(2.35, 2.04, 0.0).color(metal),
        cylinder(0.11, 0.11, 0.24, 8).rotate_z(-PI / 2.0).translate(3.75, 2.04, 0.0).color(dark),
        cylinder(0.025, 0.035, 1.55, 6).translate(-0.55, 3.05, -0.58).color(dark),
    ];
    for x in [-2.15, -0.72, 0.72, 2.15] {
        for z in [-1.28, 1.28] {
            parts.push(cylinder(0.56, 0.56, 0.40, 10).rotate_x_half_pi().translate(x, 0.56, z).color(dark));
            parts.push(cylinder(0.26, 0.26, 0.44, 8).rotate_x_half_pi().translate(x, 0.56, z).color(shade));
        }
    }
    Geo::merge(parts)
}

/// Toy-soldier Logistics / Transport Truck (~6.7 m, cab, windshield, ribbed canvas canopy facing `+X`).
pub fn vehicle_truck() -> Geo {
    let body = hex(0xe0e0e0);
    let canvas = hex(0xeeeeee);
    let shade = hex(0xb8b8b8);
    let dark = hex(0x3a3c3e);
    let glass = hex(0x526a7a);
    let mut parts = vec![
        // frame rails & front bumper
        boxg(6.5, 0.38, 1.95).translate(0.0, 0.74, 0.0).color(dark),
        boxg(0.32, 0.34, 2.38).translate(3.32, 0.84, 0.0).color(dark),
        // hood + cab
        boxg(1.25, 0.88, 2.12).translate(2.55, 1.32, 0.0).color(body),
        boxg(1.45, 1.48, 2.28).translate(1.65, 1.76, 0.0).color(body),
        // windshield + side windows + roof rack
        boxg(0.10, 0.58, 1.92).translate(2.38, 2.02, 0.0).color(glass),
        boxg(0.85, 0.50, 2.32).translate(1.72, 2.02, 0.0).color(glass),
        boxg(1.20, 0.10, 1.90).translate(1.62, 2.55, 0.0).color(dark),
        // cargo bed sides + ribbed canvas canopy
        boxg(4.25, 0.58, 2.40).translate(-1.12, 1.24, 0.0).color(shade),
        boxg(4.18, 1.18, 2.32).translate(-1.12, 2.10, 0.0).color(canvas),
        cylinder(1.16, 1.16, 4.18, 8).rotate_z(-PI / 2.0).scale(1.0, 0.28, 1.0).translate(-1.12, 2.66, 0.0).color(canvas),
        // tailgate rib + fuel tank
        boxg(0.14, 0.56, 2.36).translate(-3.24, 1.24, 0.0).color(dark),
        cylinder(0.24, 0.24, 0.90, 8).rotate_x_half_pi().translate(0.55, 0.72, 1.15).color(dark),
    ];
    for x in [-2.25, -1.05, 2.15] {
        for z in [-1.14, 1.14] {
            parts.push(cylinder(0.52, 0.52, 0.36, 10).rotate_x_half_pi().translate(x, 0.52, z).color(dark));
            parts.push(cylinder(0.24, 0.24, 0.40, 8).rotate_x_half_pi().translate(x, 0.52, z).color(shade));
        }
    }
    Geo::merge(parts)
}

/// Toy-soldier Light Tactical Vehicle / MRAP / Technical (~4.9 m, roof MG ring, spare tire, facing `+X`).
pub fn vehicle_car() -> Geo {
    let body = hex(0xe4e4e4);
    let shade = hex(0xbcbcbc);
    let dark = hex(0x3a3c3e);
    let glass = hex(0x526a7a);
    let metal = hex(0x5a5e62);
    let mut parts = vec![
        // armored chassis & bullbar
        boxg(4.6, 0.34, 1.72).translate(0.0, 0.62, 0.0).color(dark),
        boxg(0.22, 0.42, 1.98).translate(2.40, 0.88, 0.0).color(dark),
        // lower body + sloped hood
        boxg(4.7, 0.66, 2.02).translate(0.0, 1.02, 0.0).color(body),
        boxg(1.35, 0.34, 1.88).rotate_z(-0.18).translate(1.55, 1.38, 0.0).color(body),
        // cabin + windshield + side windows
        boxg(2.35, 0.78, 1.86).translate(-0.20, 1.72, 0.0).color(body),
        boxg(0.10, 0.54, 1.62).rotate_z(-0.24).translate(0.95, 1.74, 0.0).color(glass),
        boxg(1.65, 0.44, 1.90).translate(-0.22, 1.78, 0.0).color(glass),
        // roof turret ring + MG pintle
        cylinder(0.46, 0.48, 0.16, 10).translate(-0.20, 2.18, 0.0).color(shade),
        boxg(0.24, 0.28, 0.28).translate(-0.12, 2.34, 0.0).color(dark),
        cylinder(0.045, 0.055, 1.25, 8).rotate_z(-PI / 2.0).translate(0.55, 2.38, 0.0).color(metal),
        // rear spare wheel
        cylinder(0.40, 0.40, 0.24, 10).rotate_z(-PI / 2.0).translate(-2.42, 1.18, 0.0).color(dark),
    ];
    for x in [-1.52, 1.52] {
        for z in [-1.02, 1.02] {
            parts.push(cylinder(0.46, 0.46, 0.34, 10).rotate_x_half_pi().translate(x, 0.46, z).color(dark));
            parts.push(cylinder(0.22, 0.22, 0.38, 8).rotate_x_half_pi().translate(x, 0.46, z).color(shade));
        }
    }
    Geo::merge(parts)
}

/// Toy-soldier Transport Helicopter (~11.5 m, skids, glass cockpit, sponsons, tail rotor, 4-blade main rotor, facing `+X`).
pub fn vehicle_heli() -> Geo {
    let body = hex(0xe2e2e2);
    let shade = hex(0xb8b8b8);
    let dark = hex(0x3a3c3e);
    let glass = hex(0x526a7a);
    let mut parts = vec![
        // landing skids + cross struts
        boxg(4.6, 0.14, 0.18).translate(0.4, 0.14, -1.12).color(dark),
        boxg(4.6, 0.14, 0.18).translate(0.4, 0.14, 1.12).color(dark),
        boxg(0.14, 0.56, 2.24).translate(-0.75, 0.42, 0.0).color(dark),
        boxg(0.14, 0.56, 2.24).translate(1.55, 0.42, 0.0).color(dark),
        // fuselage + side sponsons + turbine cowlings
        boxg(5.5, 1.65, 2.18).translate(0.45, 1.55, 0.0).color(body),
        boxg(2.8, 0.55, 0.55).translate(0.40, 0.96, -1.25).color(shade),
        boxg(2.8, 0.55, 0.55).translate(0.40, 0.96, 1.25).color(shade),
        cylinder(0.34, 0.38, 2.4, 8).rotate_z(-PI / 2.0).translate(0.25, 2.42, -0.56).color(shade),
        cylinder(0.34, 0.38, 2.4, 8).rotate_z(-PI / 2.0).translate(0.25, 2.42, 0.56).color(shade),
        // sculpted glass cockpit + nose cone
        boxg(1.55, 1.15, 1.88).rotate_z(-0.22).translate(3.55, 1.38, 0.0).color(glass),
        boxg(0.85, 0.62, 1.36).translate(4.35, 1.04, 0.0).color(shade),
        // tapered tail boom + horizontal stabilizers + swept vertical fin
        boxg(5.4, 0.60, 0.62).translate(-4.75, 1.88, 0.0).color(body),
        boxg(0.85, 0.14, 2.90).translate(-6.75, 1.98, 0.0).color(shade),
        boxg(0.95, 1.65, 0.22).rotate_z(-0.28).translate(-7.15, 2.65, 0.0).color(body),
        // tail rotor
        cylinder(0.12, 0.12, 0.26, 8).rotate_x_half_pi().translate(-7.35, 3.22, 0.22).color(dark),
        boxg(2.2, 0.10, 0.06).rotate_z(0.5).translate(-7.35, 3.22, 0.34).color(dark),
        boxg(0.10, 2.2, 0.06).rotate_z(0.5).translate(-7.35, 3.22, 0.34).color(dark),
        // main rotor mast + hub
        cylinder(0.22, 0.28, 0.72, 10).translate(0.4, 2.75, 0.0).color(dark),
        cylinder(0.44, 0.38, 0.22, 10).translate(0.4, 3.12, 0.0).color(dark),
    ];
    // 4 main rotor blades
    for k in 0..4 {
        let a = k as f32 * PI / 2.0 + 0.35;
        parts.push(boxg(5.5, 0.07, 0.34).translate(2.75, 3.16, 0.0).rotate_y(a).translate(0.4, 0.0, 0.0).color(dark));
    }
    Geo::merge(parts)
}

/// Toy-soldier RHIB / Patrol Boat (~7.0 m, inflatable pontoon tubes, console, radar arch, outboards, facing `+X`).
pub fn vehicle_boat() -> Geo {
    let body = hex(0xe2e2e2);
    let tube = hex(0x424448);
    let glass = hex(0x526a7a);
    let shade = hex(0xb8b8b8);
    Geo::merge(vec![
        // deck floor & hull bottom
        boxg(5.8, 0.42, 1.95).translate(-0.2, 0.26, 0.0).color(shade),
        // inflatable pontoon tubes + tapered bow
        cylinder(0.38, 0.38, 5.4, 10).rotate_z(-PI / 2.0).translate(-0.2, 0.48, -1.08).color(tube),
        cylinder(0.38, 0.38, 5.4, 10).rotate_z(-PI / 2.0).translate(-0.2, 0.48, 1.08).color(tube),
        cylinder(0.18, 0.38, 1.6, 10).rotate_z(-PI / 2.0).translate(3.05, 0.56, 0.0).color(tube),
        // steering console + windshield + radar arch
        boxg(1.35, 0.92, 1.18).translate(-0.15, 0.94, 0.0).color(body),
        boxg(0.10, 0.48, 1.05).rotate_z(-0.25).translate(0.48, 1.50, 0.0).color(glass),
        boxg(0.18, 1.05, 0.16).translate(-1.35, 1.25, -0.78).color(shade),
        boxg(0.18, 1.05, 0.16).translate(-1.35, 1.25, 0.78).color(shade),
        boxg(0.24, 0.16, 1.72).translate(-1.35, 1.76, 0.0).color(shade),
        // twin outboard motors at stern
        boxg(0.48, 0.72, 0.36).translate(-3.15, 0.56, -0.45).color(tube),
        boxg(0.48, 0.72, 0.36).translate(-3.15, 0.56, 0.45).color(tube),
        // bow mount gun post
        cylinder(0.06, 0.08, 0.75, 6).translate(2.05, 0.85, 0.0).color(tube),
    ])
}

/// Toy-soldier FOB radio station prop (sandbagged base, stacked crates, tall mast + dish).
pub fn structure_fob() -> Geo {
    let base = hex(0xd4d4d4);
    let crate_c = hex(0xe8e8e8);
    let trim = hex(0xb8b8b8);
    let mast = hex(0x3a3c3e);
    Geo::merge(vec![
        cylinder(1.85, 2.0, 0.14, 12).translate(0.0, 0.07, 0.0).color(base),
        // main radio box + generator
        boxg(2.0, 1.15, 1.45).translate(-0.2, 0.70, 0.0).color(crate_c),
        boxg(0.95, 0.72, 0.90).translate(0.95, 0.50, 0.32).color(trim),
        // corner sandbag stacks
        boxg(0.85, 0.52, 0.55).translate(-1.15, 0.40, -0.95).color(trim),
        boxg(0.85, 0.52, 0.55).translate(-1.15, 0.40, 0.95).color(trim),
        // tall radio mast + cross-arms + top beacon
        cylinder(0.08, 0.11, 4.8, 8).translate(0.55, 2.95, -0.25).color(mast),
        boxg(0.08, 0.08, 1.35).translate(0.55, 4.45, -0.25).color(mast),
        boxg(0.08, 0.08, 0.95).translate(0.55, 4.95, -0.25).color(mast),
        cylinder(0.18, 0.18, 0.24, 8).translate(0.55, 5.42, -0.25).color(crate_c),
    ])
}

/// Toy-soldier HAB sandbag bunker prop (perimeter walls, doorway gap, ribbed roof, parapet).
pub fn structure_hab() -> Geo {
    let wall = hex(0xe2e2e2);
    let roof = hex(0xb4b4b4);
    let dark = hex(0x46484a);
    Geo::merge(vec![
        // floor slab
        boxg(4.6, 0.16, 4.2).translate(0.0, 0.08, 0.0).color(dark),
        // three solid walls + front wall with doorway gap
        boxg(4.2, 1.75, 0.55).translate(0.0, 1.00, -1.72).color(wall),
        boxg(4.2, 1.75, 0.55).translate(0.0, 1.00, 1.72).color(wall),
        boxg(0.55, 1.75, 3.8).translate(-1.95, 1.00, 0.0).color(wall),
        boxg(0.55, 1.75, 1.25).translate(1.95, 1.00, -1.25).color(wall),
        boxg(0.55, 1.75, 1.25).translate(1.95, 1.00, 1.25).color(wall),
        // overhead roof slab + sandbag parapet
        boxg(4.65, 0.34, 4.25).translate(0.0, 1.98, 0.0).color(roof),
        boxg(4.5, 0.30, 0.38).translate(0.0, 2.28, -1.85).color(wall),
        boxg(4.5, 0.30, 0.38).translate(0.0, 2.28, 1.85).color(wall),
        boxg(0.38, 0.30, 3.7).translate(-2.05, 2.28, 0.0).color(wall),
        // short mast
        cylinder(0.06, 0.07, 1.85, 6).translate(-1.65, 3.05, 1.35).color(dark),
    ])
}

/// Toy-soldier FOB deployable prop (#275): circular base, sandbag arc, tripod, shield, angled barrel.
pub fn structure_deployable() -> Geo {
    let base = hex(0xd4d4d4);
    let bags = hex(0xe6e6e6);
    let gun = hex(0x3a3c3e);
    let shield = hex(0xb8b8b8);
    Geo::merge(vec![
        cylinder(1.45, 1.55, 0.12, 12).translate(0.0, 0.06, 0.0).color(base),
        // curved-feeling 3-segment sandbag parapet
        boxg(0.45, 0.72, 1.70).translate(0.95, 0.44, 0.0).color(bags),
        boxg(0.45, 0.72, 1.15).rotate_y(0.75).translate(0.55, 0.44, -0.92).color(bags),
        boxg(0.45, 0.72, 1.15).rotate_y(-0.75).translate(0.55, 0.44, 0.92).color(bags),
        // tripod legs
        cylinder(0.06, 0.07, 1.05, 6).rotate_z(0.45).translate(-0.22, 0.56, 0.0).color(gun),
        cylinder(0.06, 0.07, 1.05, 6).rotate_z(-0.35).rotate_x_half_pi().translate(0.18, 0.56, -0.35).color(gun),
        cylinder(0.06, 0.07, 1.05, 6).rotate_z(-0.35).rotate_x_half_pi().translate(0.18, 0.56, 0.35).color(gun),
        // gun shield + receiver + angled barrel
        boxg(0.10, 0.58, 0.72).translate(0.35, 1.12, 0.0).color(shield),
        boxg(0.68, 0.32, 0.34).translate(0.05, 1.12, 0.0).color(gun),
        cylinder(0.07, 0.085, 1.85, 8).rotate_z(-PI / 2.0 + 0.14).translate(1.02, 1.24, 0.0).color(gun),
    ])
}

/// Toy-soldier Rally point prop (base plinth, backpack, rolled bedroll, antenna + beacon).
pub fn structure_rally() -> Geo {
    let base = hex(0xd4d4d4);
    let pack = hex(0xe8e8e8);
    let trim = hex(0xb4b4b4);
    let mast = hex(0x3a3c3e);
    Geo::merge(vec![
        cylinder(0.95, 1.05, 0.10, 12).translate(0.0, 0.05, 0.0).color(base),
        boxg(0.92, 0.85, 1.05).translate(0.0, 0.52, 0.0).color(pack),
        cylinder(0.18, 0.18, 0.96, 8).rotate_x_half_pi().translate(-0.18, 1.02, 0.0).color(trim),
        cylinder(0.045, 0.055, 2.35, 6).rotate_z(-0.08).translate(0.30, 1.48, 0.22).color(mast),
        boxg(0.42, 0.24, 0.06).translate(0.54, 2.48, 0.22).color(pack),
    ])
}

// ---------------------------------------------------------------- deployable 3D models

/// Toy-soldier low-poly mesh for a FOB deployable (facing `+X`, standing on `y = 0`).
/// Each kind gets its own silhouette; colours are neutral bright/dark so the side tint reads.
pub fn deployable_mesh(kind: squadprob_core::session::DeployableKind) -> Geo {
    use squadprob_core::session::DeployableKind as D;
    match kind {
        D::AmmoCrate => dep_ammo_crate(),
        D::RepairStation => dep_repair_station(),
        D::Mortar => dep_mortar(),
        D::Hmg => dep_hmg(),
        D::Bunker => dep_bunker(),
        D::Tow => dep_tow(),
        D::AntiAir => dep_anti_air(),
        D::Spg => dep_spg(),
        D::RocketPod => dep_rocket_pod(),
        D::Sandbags => dep_sandbags(),
        D::Hesco => dep_hesco(),
        D::RazorWire => dep_razor_wire(),
        D::Tower => dep_tower(),
        D::VehicleShelter => dep_vehicle_shelter(),
        D::FireShelter => dep_fire_shelter(),
    }
}

/// Two stacked supply crates on a pallet, strap across the big one.
fn dep_ammo_crate() -> Geo {
    let wood = hex(0xc8c8c8);
    let crate_c = hex(0xe8e8e8);
    let trim = hex(0x9a9a9a);
    let strap = hex(0x3a3c3e);
    Geo::merge(vec![
        boxg(2.0, 0.12, 1.2).translate(0.0, 0.06, 0.0).color(wood),
        boxg(1.0, 0.62, 1.0).translate(-0.45, 0.43, 0.0).color(crate_c),
        boxg(0.9, 0.5, 1.0).translate(0.55, 0.37, 0.0).color(trim),
        boxg(0.5, 0.3, 0.6).translate(0.55, 0.77, 0.0).color(crate_c),
        boxg(0.14, 0.04, 1.05).translate(-0.45, 0.75, 0.0).color(strap),
    ])
}

/// Workbench with a toolbox, a canopy on corner posts and a hanging wrench.
fn dep_repair_station() -> Geo {
    let bench = hex(0xd4d4d4);
    let leg = hex(0x6a6e72);
    let tool = hex(0x3a3c3e);
    let accent = hex(0xb8b8b8);
    Geo::merge(vec![
        boxg(1.8, 0.12, 1.0).translate(0.0, 0.92, 0.0).color(bench),
        boxg(0.12, 0.9, 0.12).translate(-0.8, 0.45, -0.42).color(leg),
        boxg(0.12, 0.9, 0.12).translate(0.8, 0.45, -0.42).color(leg),
        boxg(0.12, 0.9, 0.12).translate(-0.8, 0.45, 0.42).color(leg),
        boxg(0.12, 0.9, 0.12).translate(0.8, 0.45, 0.42).color(leg),
        boxg(0.7, 0.4, 0.6).translate(0.25, 1.18, 0.0).color(accent),
        cylinder(0.05, 0.05, 2.2, 6).translate(-0.95, 1.1, -0.45).color(leg),
        cylinder(0.05, 0.05, 2.2, 6).translate(0.95, 1.1, -0.45).color(leg),
        boxg(2.0, 0.08, 1.2).translate(0.0, 2.2, 0.0).color(accent),
        cylinder(0.04, 0.04, 0.7, 6).rotate_z(-PI / 2.0).translate(0.6, 1.6, 0.6).color(tool),
        boxg(0.14, 0.22, 0.1).translate(0.25, 1.6, 0.6).color(tool),
    ])
}

/// Mortar: round baseplate, tube raised at 57 degrees, bipod and sight.
fn dep_mortar() -> Geo {
    let plate = hex(0xd4d4d4);
    let tube = hex(0x3a3c3e);
    let trim = hex(0xb8b8b8);
    Geo::merge(vec![
        cylinder(0.7, 0.78, 0.08, 12).translate(0.0, 0.04, 0.0).color(plate),
        cylinder(0.12, 0.14, 1.4, 8).rotate_z(-PI / 2.0 + 1.0).translate(0.35, 0.95, 0.0).color(tube),
        boxg(0.06, 0.7, 0.06).rotate_z(0.35).translate(-0.2, 0.36, 0.12).color(tube),
        boxg(0.06, 0.7, 0.06).rotate_z(0.35).translate(-0.2, 0.36, -0.12).color(tube),
        boxg(0.1, 0.18, 0.1).translate(-0.1, 0.9, 0.0).color(trim),
    ])
}

/// HMG on a tripod inside a four-sided sandbag ring, long barrel out front.
fn dep_hmg() -> Geo {
    let bags = hex(0xe6e6e6);
    let gun = hex(0x3a3c3e);
    let shield = hex(0xb8b8b8);
    Geo::merge(vec![
        boxg(0.45, 0.5, 2.1).translate(1.0, 0.25, 0.0).color(bags),
        boxg(0.45, 0.5, 2.1).translate(-1.0, 0.25, 0.0).color(bags),
        boxg(2.1, 0.5, 0.45).translate(0.0, 0.25, -1.0).color(bags),
        boxg(2.1, 0.5, 0.45).translate(0.0, 0.25, 1.0).color(bags),
        cylinder(0.07, 0.07, 0.6, 6).translate(0.0, 0.8, 0.0).color(gun),
        boxg(0.9, 0.2, 0.22).translate(0.25, 1.12, 0.0).color(gun),
        cylinder(0.04, 0.05, 1.2, 6).rotate_z(-PI / 2.0).translate(0.95, 1.12, 0.0).color(gun),
        boxg(0.08, 0.4, 0.5).translate(-0.2, 1.12, 0.0).color(shield),
    ])
}

/// Concrete bunker block with a firing slit, roof slab, sandbag front and a periscope.
fn dep_bunker() -> Geo {
    let concrete = hex(0xe2e2e2);
    let roof = hex(0xb4b4b4);
    let dark = hex(0x46484a);
    let bags = hex(0xd8d8d8);
    Geo::merge(vec![
        boxg(2.2, 1.2, 2.2).translate(0.0, 0.6, 0.0).color(concrete),
        boxg(2.5, 0.22, 2.5).translate(0.0, 1.31, 0.0).color(roof),
        boxg(0.1, 0.22, 1.4).translate(1.12, 0.9, 0.0).color(dark),
        boxg(0.1, 0.6, 0.6).translate(-1.12, 0.3, 0.0).color(dark),
        boxg(0.5, 0.4, 2.6).translate(1.6, 0.2, 0.0).color(bags),
        cylinder(0.05, 0.05, 0.5, 6).translate(-0.5, 1.7, 0.5).color(dark),
    ])
}

/// TOW / ATGM: tripod on a base plate, long launcher tube with two missile noses and a sight.
fn dep_tow() -> Geo {
    let plate = hex(0xd4d4d4);
    let leg = hex(0x3a3c3e);
    let tube = hex(0xe8e8e8);
    let trim = hex(0xb4b4b4);
    Geo::merge(vec![
        cylinder(0.75, 0.8, 0.1, 10).translate(0.0, 0.05, 0.0).color(plate),
        cylinder(0.05, 0.06, 1.1, 6).rotate_z(0.4).translate(-0.25, 0.55, 0.0).color(leg),
        cylinder(0.05, 0.06, 1.1, 6).rotate_z(-0.2).rotate_x_half_pi().translate(0.25, 0.55, 0.3).color(leg),
        cylinder(0.05, 0.06, 1.1, 6).rotate_z(-0.2).rotate_x_half_pi().translate(0.25, 0.55, -0.3).color(leg),
        boxg(1.5, 0.26, 0.26).translate(0.15, 1.25, 0.0).color(tube),
        icosahedron(0.16).translate(0.95, 1.25, 0.0).color(trim),
        icosahedron(0.12).translate(-0.6, 1.25, 0.0).color(trim),
        boxg(0.2, 0.2, 0.2).translate(-0.45, 1.42, 0.0).color(leg),
    ])
}

/// Twin-barrel AA gun: round platform, pedestal, boxy turret, two barrels angled up.
fn dep_anti_air() -> Geo {
    let plate = hex(0xd4d4d4);
    let body = hex(0xe8e8e8);
    let gun = hex(0x3a3c3e);
    let trim = hex(0xb8b8b8);
    let mut parts = vec![
        cylinder(1.0, 1.05, 0.14, 12).translate(0.0, 0.07, 0.0).color(plate),
        cylinder(0.25, 0.3, 0.7, 8).translate(0.0, 0.5, 0.0).color(trim),
        boxg(0.9, 0.35, 0.9).translate(0.0, 1.0, 0.0).color(body),
        boxg(0.08, 0.4, 0.9).translate(-0.4, 1.3, 0.0).color(trim),
    ];
    for z in [-0.2, 0.2] {
        parts.push(cylinder(0.05, 0.06, 1.6, 6).rotate_z(-PI / 2.0 + 0.9).translate(0.45, 1.3, z).color(gun));
    }
    Geo::merge(parts)
}

/// Recoilless / SPG: boxy chassis on four wheels, long barrel with a breech shield.
fn dep_spg() -> Geo {
    let frame = hex(0x4a4a4a);
    let wheel = hex(0x2a2c2e);
    let barrel = hex(0x3a3c3e);
    let shield = hex(0xb8b8b8);
    let mut parts = vec![
        boxg(1.6, 0.3, 1.2).translate(0.0, 0.3, 0.0).color(frame),
        boxg(0.1, 0.6, 0.9).translate(0.2, 0.95, 0.0).color(shield),
        cylinder(0.12, 0.1, 1.9, 8).rotate_z(-PI / 2.0).translate(0.85, 0.95, 0.0).color(barrel),
    ];
    for x in [-0.55, 0.55] {
        for z in [-0.7, 0.7] {
            parts.push(cylinder(0.32, 0.32, 0.22, 10).rotate_x_half_pi().translate(x, 0.32, z).color(wheel));
        }
    }
    Geo::merge(parts)
}

/// UB-32 style pod: two rows of three rocket tubes on a stand, with nose caps.
fn dep_rocket_pod() -> Geo {
    let stand = hex(0x6a6e72);
    let tube = hex(0xd4d4d4);
    let nose = hex(0xb8b8b8);
    let mut parts = vec![
        boxg(1.0, 0.3, 1.2).translate(0.0, 0.15, 0.0).color(stand),
        boxg(0.12, 1.2, 1.2).translate(-0.6, 0.9, 0.0).color(stand),
    ];
    for y in [0.7, 1.2] {
        for z in [-0.35, 0.0, 0.35] {
            parts.push(cylinder(0.14, 0.14, 1.6, 8).rotate_z(-PI / 2.0).translate(0.1, y, z).color(tube));
            parts.push(icosahedron(0.14).translate(0.95, y, z).color(nose));
        }
    }
    Geo::merge(parts)
}

/// Two layers of sandbags laid end to end in a wall along Z.
fn dep_sandbags() -> Geo {
    let bags = hex(0xe6e6e6);
    let dark = hex(0xb4b4b4);
    let mut parts = Vec::new();
    for j in 0..2 {
        for i in 0..4 {
            let z = -1.05 + i as f32 * 0.7 + if j == 1 { 0.35 } else { 0.0 };
            let c = if j == 0 { bags } else { dark };
            let x = if j == 1 { 0.12 } else { 0.0 };
            parts.push(capsule(0.25, 0.4, 2, 6).rotate_x_half_pi().translate(x, 0.25 + j as f32 * 0.45, z).color(c));
        }
    }
    Geo::merge(parts)
}

/// HESCO gabion: grey fill block, darker wire mesh bars on the front and a top band.
fn dep_hesco() -> Geo {
    let fill = hex(0xb8bcb8);
    let wire = hex(0x4a4f4a);
    let mut parts = vec![
        boxg(1.7, 0.85, 0.92).translate(0.0, 0.5, 0.0).color(fill),
        boxg(1.85, 0.06, 1.05).translate(0.0, 0.97, 0.0).color(wire),
    ];
    for k in 0..5 {
        parts.push(boxg(0.05, 0.95, 0.05).translate(-0.8 + k as f32 * 0.4, 0.48, 0.47).color(wire));
    }
    Geo::merge(parts)
}

/// Razor wire run: three posts, two taut wire strands and a row of blade clumps.
fn dep_razor_wire() -> Geo {
    let post = hex(0x6a6e72);
    let wire = hex(0x9a9a9a);
    let blade = hex(0xd8d8d8);
    let mut parts = Vec::new();
    for x in [-1.0, 0.0, 1.0] {
        parts.push(cylinder(0.04, 0.04, 1.0, 5).translate(x, 0.5, 0.0).color(post));
    }
    for h in [0.35, 0.65] {
        parts.push(capsule(0.05, 1.8, 2, 4).rotate_z(PI / 2.0).translate(0.0, h, 0.0).color(wire));
    }
    for k in 0..8 {
        let x = -0.9 + k as f32 * 0.26;
        let h = if k % 2 == 0 { 0.35 } else { 0.65 };
        parts.push(icosahedron(0.09).scale(1.0, 0.35, 1.0).translate(x, h, 0.0).color(blade));
    }
    Geo::merge(parts)
}

/// Observation tower: four straight legs, a platform, a cabin with windows, pyramid roof and a beacon mast.
fn dep_tower() -> Geo {
    let leg = hex(0x6a6e72);
    let deck = hex(0xb8b8b8);
    let cabin = hex(0xe8e8e8);
    let glass = hex(0x3a4450);
    let mut parts = Vec::new();
    for (x, z) in [(-0.6, -0.6), (0.6, -0.6), (-0.6, 0.6), (0.6, 0.6)] {
        parts.push(cylinder(0.06, 0.09, 3.0, 6).translate(x, 1.5, z).color(leg));
    }
    parts.push(boxg(1.9, 0.12, 1.9).translate(0.0, 3.06, 0.0).color(deck));
    parts.push(boxg(1.4, 0.9, 1.4).translate(0.0, 3.56, 0.0).color(cabin));
    parts.push(boxg(0.05, 0.5, 1.0).translate(0.71, 3.6, 0.0).color(glass));
    parts.push(cylinder(0.0, 1.2, 0.4, 4).translate(0.0, 4.1, 0.0).color(deck));
    parts.push(cylinder(0.04, 0.04, 1.0, 5).translate(0.0, 4.6, 0.0).color(leg));
    parts.push(icosahedron(0.12).translate(0.0, 5.2, 0.0).color(cabin));
    Geo::merge(parts)
}

/// Half-buried Quonset-style vehicle shelter: arched tube on a pad with a dark door at the front.
fn dep_vehicle_shelter() -> Geo {
    let arch = hex(0xc8c8c8);
    let pad = hex(0x6a6e72);
    let door = hex(0x3a3c3e);
    let end = hex(0xe2e2e2);
    Geo::merge(vec![
        boxg(2.4, 0.08, 3.0).translate(0.0, 0.04, 0.0).color(pad),
        cylinder(1.0, 1.0, 2.6, 10).rotate_x_half_pi().translate(0.0, 1.0, 0.0).color(arch),
        boxg(1.3, 1.1, 0.05).translate(0.0, 0.55, 1.3).color(door),
        boxg(1.3, 1.1, 0.05).translate(0.0, 0.55, -1.3).color(end),
    ])
}

/// Indirect fire shelter: earthen mound with a dark doorway, a vent pipe and a sandbag lip.
fn dep_fire_shelter() -> Geo {
    let earth = hex(0x8a8f7a);
    let door = hex(0x2a2c2e);
    let pipe = hex(0x6a6e72);
    let bags = hex(0xe6e6e6);
    Geo::merge(vec![
        icosahedron(1.1).scale(1.0, 0.55, 0.9).translate(0.0, 0.5, 0.0).color(earth),
        boxg(0.1, 0.5, 0.6).translate(0.95, 0.25, 0.0).color(door),
        cylinder(0.12, 0.12, 1.2, 8).translate(-0.6, 1.5, 0.3).color(pipe),
        cylinder(0.2, 0.12, 0.1, 8).translate(-0.6, 2.15, 0.3).color(pipe),
        boxg(0.25, 0.25, 2.4).translate(1.3, 0.12, 0.0).color(bags),
    ])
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

    #[test]
    fn unit_meshes_valid_and_classified() {
        for m in UnitModel::ALL {
            let g = unit_mesh(m);
            assert!(!g.pos.is_empty());
            assert_eq!(g.pos.len() % 3, 0);
            assert_eq!(g.pos.len(), g.col.len());
            let (lo, _) = g.bbox();
            assert!(lo[1] >= -0.05, "model {m:?} below ground: {}", lo[1]);
        }
        assert_eq!(classify_vehicle(Some("MBT"), None), UnitModel::Tank);
        assert_eq!(classify_vehicle(Some("IFV"), Some("BTR-82A")), UnitModel::Ifv);
        assert_eq!(classify_vehicle(Some("Truck"), None), UnitModel::Truck);
        assert_eq!(classify_vehicle(Some("Helicopter"), None), UnitModel::Heli);
        assert_eq!(classify_vehicle(Some("Boat"), None), UnitModel::Boat);
        assert_eq!(classify_vehicle(Some("Jeep"), Some("MATV")), UnitModel::Car);
    }

    #[test]
    fn deployable_meshes_valid() {
        use squadprob_core::session::DeployableKind;
        for k in DeployableKind::ALL {
            let g = deployable_mesh(k);
            assert!(!g.pos.is_empty(), "{k:?} empty");
            assert_eq!(g.pos.len() % 3, 0, "{k:?} not whole triangles");
            assert_eq!(g.pos.len(), g.col.len(), "{k:?} colour count mismatch");
            let (lo, _) = g.bbox();
            assert!(lo[1] >= -0.05, "{k:?} below ground: {}", lo[1]);
        }
    }
}
