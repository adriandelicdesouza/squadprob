//! Buildings and trees for the 3D map view (#102), from the same per-map files SquadCalc's 3D mode
//! draws (sh4rkman/SquadCalc, MIT Non-Commercial, credited; geometry from the Squad SDK, (c) Offworld
//! Industries). The homeserver fetches and caches them (`/api/v2/scenery/<map>/<file>`); they are
//! kept in the app's disk cache too and never ship with the app or the repository.
//!
//! * `props.json` + `props.bin`: the real baked building, wall, bridge and train meshes, one flat
//!   colour per part. Drawn as they are, every triangle.
//! * `trees.json` + `trees.bin`: instances (position, rotation, scale) per species. Tree species
//!   that carry their own mesh are drawn with it near the camera and as a fitted low-poly shape
//!   further out; the rest (bushes, and repeated buildings known only by their bounding box) get
//!   fitted shapes.
//!
//! Positions in the files are absolute game metres (x east, y up, z = game y). The map's
//! `worldCorners` move them onto the map, and their height datum is matched to our heightmap from
//! where the trees stand.

use crate::net::Remote;
use crate::view3d::Ground;
use serde_json::Value;
use std::time::{Duration, SystemTime};

/// Refetch the cached files after this long.
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
/// Real tree meshes within this distance of the camera (m); fitted shapes beyond.
pub const NEAR_M: f32 = 650.0;
/// At most this many real-mesh tree vertices per frame; the rest of the near trees use the shapes.
pub const NEAR_BUDGET: usize = 6_000_000;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SVertex {
    /// Map metres (x, height above the heightmap's lowest point, y).
    pub pos: [f32; 3],
    /// Ground height under the part, so the exaggeration can lift it with the terrain.
    pub anchor: f32,
    pub color: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct IVertex {
    pub pos: [f32; 3],
    pub color: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Inst {
    /// Rows of the affine transform, local metres to map metres.
    pub rows: [[f32; 4]; 3],
    pub anchor: f32,
    pub color: [u8; 4],
    pub _pad: [f32; 2],
}

pub struct Mesh {
    pub verts: Vec<IVertex>,
    pub idx: Vec<u32>,
}

pub struct Species {
    /// The species' own mesh, if it has one (else the same shape as `far`).
    pub near: Option<Mesh>,
    pub far: Mesh,
    pub inst: Vec<Inst>,
}

/// Scenery ready for the GPU.
pub struct Built {
    pub solid: Vec<SVertex>,
    pub solid_idx: Vec<u32>,
    pub species: Vec<Species>,
    /// Building parts and placed structures, and tree/bush instances, on the map.
    pub buildings: usize,
    pub trees: usize,
}

/// One frame's split of the instances: per species, the near (real mesh) and far (shape) instances.
pub struct Split {
    pub near: Vec<Vec<Inst>>,
    pub far: Vec<Vec<Inst>>,
}

impl Built {
    /// Real meshes for the trees closest to the camera (within `NEAR_M`, nearest first, up to the
    /// vertex budget); shapes for the rest.
    pub fn split(&self, eye_x: f32, eye_z: f32, near_m: f32, budget: usize) -> Split {
        let n = self.species.len();
        let mut cand: Vec<(f32, usize, usize)> = Vec::new();
        for (si, s) in self.species.iter().enumerate() {
            if s.near.is_none() {
                continue;
            }
            for (ii, it) in s.inst.iter().enumerate() {
                let d = (it.rows[0][3] - eye_x).hypot(it.rows[2][3] - eye_z);
                if d < near_m {
                    cand.push((d, si, ii));
                }
            }
        }
        cand.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut is_near: Vec<Vec<bool>> = self.species.iter().map(|s| vec![false; s.inst.len()]).collect();
        let mut used = 0usize;
        for (_, si, ii) in cand {
            let cost = self.species[si].near.as_ref().map_or(0, |m| m.verts.len());
            if used + cost > budget {
                break;
            }
            used += cost;
            is_near[si][ii] = true;
        }
        let mut near = vec![Vec::new(); n];
        let mut far = vec![Vec::new(); n];
        for (si, s) in self.species.iter().enumerate() {
            for (ii, it) in s.inst.iter().enumerate() {
                if is_near[si][ii] { near[si].push(*it) } else { far[si].push(*it) }
            }
        }
        Split { near, far }
    }
}

// ---------------------------------------------------------------- loading

/// A scenery file: from a local data folder (`scenery/<map>/<file>`) if one is set, else the disk
/// cache when fresh, else the server (falling back to an old cached copy when it can't answer).
fn fetch(remote: &Remote, map_id: &str, name: &str) -> Result<Vec<u8>, String> {
    if let Some(dir) = &remote.local_data {
        let f = dir.join("scenery").join(map_id).join(name);
        if f.is_file() || remote.base.is_empty() {
            return std::fs::read(&f).map_err(|e| format!("{name}: {e}"));
        }
    }
    let cached = remote.cache_dir.join("scenery").join(map_id).join(name);
    let fresh = std::fs::metadata(&cached)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < MAX_AGE);
    if fresh {
        if let Ok(b) = std::fs::read(&cached) {
            return Ok(b);
        }
    }
    match remote.api_get(&format!("scenery/{map_id}/{name}")) {
        Ok(b) => {
            let _ = crate::store::atomic_write(&cached, &b);
            Ok(b)
        }
        Err(e) => std::fs::read(&cached).map_err(|_| format!("{name}: {e}")),
    }
}

/// Fetch a map's scenery and build it over its heightmap.
pub fn load(remote: &Remote, map_id: &str, width: f32, height: f32, corners: [f32; 4], heights: Option<(Vec<f32>, usize, usize)>) -> Result<Built, String> {
    let get = |n: &str| fetch(remote, map_id, n);
    let pj: Value = serde_json::from_slice(&get("props.json")?).map_err(|e| format!("props.json: {e}"))?;
    let pb = get("props.bin")?;
    let tj: Value = serde_json::from_slice(&get("trees.json")?).map_err(|e| format!("trees.json: {e}"))?;
    let tb = get("trees.bin")?;
    let ground = Ground::new(width, height, heights.as_ref().map(|(v, w, h)| (v.as_slice(), *w, *h)));
    Ok(build(&pj, &pb, &tj, &tb, &ground, corners))
}

fn num(v: &Value, k: &str) -> usize {
    v.get(k).and_then(|x| x.as_u64()).unwrap_or(0) as usize
}

fn f32s(buf: &[u8], r: &Value) -> Option<Vec<f32>> {
    let (off, len) = (num(r, "byteOffset"), num(r, "byteLength"));
    let b = buf.get(off..off.checked_add(len)?)?;
    Some(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

fn indices(buf: &[u8], r: &Value) -> Option<Vec<u32>> {
    let (off, len) = (num(r, "byteOffset"), num(r, "byteLength"));
    let b = buf.get(off..off.checked_add(len)?)?;
    Some(match r.get("bytesPerIndex").and_then(|x| x.as_u64()).unwrap_or(4) {
        2 => b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]) as u32).collect(),
        _ => b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
    })
}

fn rgb(c: u32) -> [u8; 4] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]
}

/// Repeated buildings known only by their bounding box (SquadCalc's "box-like" kinds).
const STRUCTURE_KINDS: [&str; 23] = [
    "box", "house", "monoslopehouse", "monoslopehousedoor", "toppedbox", "notchedapartment", "facadehouse", "fourstoryapartment",
    "threestorysmallapartment", "industrialoffice", "lshape", "lshapehouse", "lshapehouse2", "tshape", "doublegable", "cylinder",
    "chimney", "log", "lshapebox", "lshapebox2", "logpile", "bunker", "tubehangar",
];
const GABLED: [&str; 7] = ["house", "facadehouse", "lshapehouse", "lshapehouse2", "doublegable", "monoslopehouse", "monoslopehousedoor"];

const TRUNK: u32 = 0x5c4530;
const CANOPY: u32 = 0x4a7c3f;
const CANOPY_FALL: u32 = 0x705c3a;
const CANOPY_SNOW: u32 = 0xaabc82;
const BUSH: u32 = 0x5a7548;
const WALL: u32 = 0xb0a89c;
const ROOF: u32 = 0x7a4a3a;
const BOX: u32 = 0x8a8f94;

fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn canopy_color(label: &str) -> u32 {
    let l = lower(label);
    if l.contains("fall") { CANOPY_FALL } else if l.contains("snow") { CANOPY_SNOW } else { CANOPY }
}

fn is_conifer(label: &str) -> bool {
    let l = lower(label);
    ["spruce", "pine", "fir", "siberian", "cedar", "conifer"].iter().any(|k| l.contains(k))
}

fn is_bare(label: &str) -> bool {
    let l = lower(label);
    ["dead", "stump", "log", "burn", "fallen"].iter().any(|k| l.contains(k))
}

fn box_color(label: &str) -> u32 {
    let l = lower(label);
    if l.contains("container") {
        for (k, c) in [("white", 0xc9c9c4), ("green", 0x3f5c3a), ("red", 0x8a3328), ("yellow", 0xc9a227), ("blue", 0x2f5270)] {
            if l.contains(k) {
                return c;
            }
        }
    }
    if l.contains("wood") || l.contains("pinelog") { 0x6b4a2f } else if l.contains("olive") { 0x5a5c3a } else { BOX }
}

/// Rotation (unit quaternion x, y, z, w) times scale, and a translation, as three affine rows.
fn affine(q: [f32; 4], s: [f32; 3], t: [f32; 3]) -> [[f32; 4]; 3] {
    let [x, y, z, w] = q;
    let n = (x * x + y * y + z * z + w * w).sqrt().max(1e-9);
    let (x, y, z, w) = (x / n, y / n, z / n, w / n);
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ];
    let mut out = [[0f32; 4]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = r[i][j] * s[j];
        }
        out[i][3] = t[i];
    }
    out
}

fn apply(m: &[[f32; 4]; 3], p: [f32; 3]) -> [f32; 3] {
    let f = |r: &[f32; 4]| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3];
    [f(&m[0]), f(&m[1]), f(&m[2])]
}

fn median(mut v: Vec<f32>) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    Some(v[v.len() / 2])
}

/// Build the GPU-ready scenery. `corners` are the map's world corners (min x, min y, max x, max y).
pub fn build(pj: &Value, pb: &[u8], tj: &Value, tb: &[u8], ground: &Ground, corners: [f32; 4]) -> Built {
    let (x0, z0) = (corners[0], corners[1]);
    let inside = |x: f32, z: f32| x >= -50.0 && z >= -50.0 && x <= ground.w + 50.0 && z <= ground.h + 50.0;
    let species_json: Vec<&Value> = tj.get("species").and_then(|s| s.as_array()).map(|a| a.iter().collect()).unwrap_or_default();
    let parts_json: Vec<&Value> = pj.get("parts").and_then(|s| s.as_array()).map(|a| a.iter().collect()).unwrap_or_default();

    // instances of every species, on the map, as (species index, pos, quat, scale)
    let mut placed: Vec<Vec<([f32; 3], [f32; 4], [f32; 3])>> = Vec::with_capacity(species_json.len());
    for s in &species_json {
        let mut v = Vec::new();
        if let Some(m) = s.get("layout").and_then(|l| l.get("matrices")).and_then(|r| f32s(tb, r)) {
            for c in m.chunks_exact(10) {
                let p = [c[0] - x0, c[1], c[2] - z0];
                if inside(p[0], p[2]) {
                    v.push((p, [c[3], c[4], c[5], c[6]], [c[7], c[8], c[9]]));
                }
            }
        }
        placed.push(v);
    }

    // match the files' height datum to the heightmap: trees stand on the ground
    let mut diffs = Vec::new();
    for (s, inst) in species_json.iter().zip(&placed) {
        let kind = s.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        if STRUCTURE_KINDS.contains(&kind) {
            continue;
        }
        for (p, _, _) in inst.iter().step_by(((inst.len() / 400).max(1)) as usize) {
            diffs.push(ground.at(p[0], p[2]) - p[1]);
        }
    }
    let mut parts: Vec<(Vec<f32>, Vec<u32>, u32)> = Vec::new();
    for part in &parts_json {
        let lay = part.get("layout");
        let (Some(pos), Some(idx)) = (lay.and_then(|l| l.get("positions")).and_then(|r| f32s(pb, r)), lay.and_then(|l| l.get("indices")).and_then(|r| indices(pb, r))) else { continue };
        let nv = pos.len() / 3;
        if nv == 0 || idx.iter().any(|&i| i as usize >= nv) {
            continue;
        }
        parts.push((pos, idx, part.get("color").and_then(|c| c.as_u64()).unwrap_or(BOX as u64) as u32));
    }
    let off = median(diffs).unwrap_or_else(|| {
        // no trees: buildings stand on the ground too
        median(parts.iter().map(|(pos, _, _)| {
            let (mut lo, mut cx, mut cz) = (f32::MAX, 0.0, 0.0);
            for p in pos.chunks_exact(3) {
                lo = lo.min(p[1]);
                cx += p[0];
                cz += p[2];
            }
            let n = (pos.len() / 3) as f32;
            ground.at(cx / n - x0, cz / n - z0) - lo
        }).collect()).unwrap_or(0.0)
    });

    // ---- buildings: every part's own triangles
    let mut solid: Vec<SVertex> = Vec::new();
    let mut solid_idx: Vec<u32> = Vec::new();
    let mut buildings = 0usize;
    for (pos, idx, color) in &parts {
        let (mut ax, mut az, mut lx, mut lz, mut hx, mut hz) = (0.0, 0.0, f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in pos.chunks_exact(3) {
            let (x, z) = (p[0] - x0, p[2] - z0);
            lx = lx.min(x);
            lz = lz.min(z);
            hx = hx.max(x);
            hz = hz.max(z);
        }
        if hx < -50.0 || hz < -50.0 || lx > ground.w + 50.0 || lz > ground.h + 50.0 {
            continue;
        }
        ax += (lx + hx) * 0.5;
        az += (lz + hz) * 0.5;
        let anchor = ground.at(ax, az);
        let base = solid.len() as u32;
        let c = rgb(*color);
        for p in pos.chunks_exact(3) {
            solid.push(SVertex { pos: [p[0] - x0, p[1] + off, p[2] - z0], anchor, color: c });
        }
        solid_idx.extend(idx.iter().map(|i| base + i));
        buildings += 1;
    }

    // ---- repeated buildings known by their box, and vegetation
    let mut species = Vec::new();
    let mut trees = 0usize;
    for (s, inst) in species_json.iter().zip(&placed) {
        if inst.is_empty() {
            continue;
        }
        let label = s.get("label").and_then(|k| k.as_str()).unwrap_or("").to_string();
        let kind = s.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        let lay = s.get("layout");
        let bbox = |k: &str| -> Option<[f32; 3]> {
            let a = s.get(k)?.as_array()?;
            Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2)?.as_f64()? as f32])
        };
        if STRUCTURE_KINDS.contains(&kind) {
            let (Some(lo), Some(hi)) = (bbox("bboxMin"), bbox("bboxMax")) else { continue };
            let shape = structure_shape(kind, &label, lo, hi);
            for (p, q, sc) in inst {
                let m = affine(*q, *sc, [p[0], p[1] + off, p[2]]);
                let anchor = ground.at(p[0], p[2]);
                let base = solid.len() as u32;
                for v in &shape.verts {
                    solid.push(SVertex { pos: apply(&m, v.pos), anchor, color: v.color });
                }
                solid_idx.extend(shape.idx.iter().map(|i| base + i));
                buildings += 1;
            }
            continue;
        }
        // other primitives of a species repeat primitive 0's instances
        if !label.ends_with("_0") {
            continue;
        }
        let mesh = match (lay.and_then(|l| l.get("positions")).and_then(|r| f32s(tb, r)), lay.and_then(|l| l.get("indices")).and_then(|r| indices(tb, r))) {
            (Some(p), Some(i)) if p.len() >= 9 && !i.is_empty() && i.iter().all(|&k| (k as usize) < p.len() / 3) => Some((p, i)),
            _ => None,
        };
        let (lo, hi) = match &mesh {
            Some((p, _)) => {
                let mut lo = [f32::MAX; 3];
                let mut hi = [f32::MIN; 3];
                for v in p.chunks_exact(3) {
                    for k in 0..3 {
                        lo[k] = lo[k].min(v[k]);
                        hi[k] = hi[k].max(v[k]);
                    }
                }
                (lo, hi)
            }
            None => match (bbox("bboxMin"), bbox("bboxMax")) {
                (Some(a), Some(b)) => (a, b),
                _ => continue,
            },
        };
        let far = vegetation_shape(kind, &label, lo, hi);
        let near = mesh.map(|(p, i)| real_tree(&label, kind, &p, i, lo, hi));
        let inst: Vec<Inst> = inst
            .iter()
            .map(|(p, q, sc)| Inst { rows: affine(*q, *sc, [p[0], p[1] + off, p[2]]), anchor: ground.at(p[0], p[2]), color: [255; 4], _pad: [0.0; 2] })
            .collect();
        trees += inst.len();
        species.push(Species { near, far, inst });
    }
    Built { solid, solid_idx, species, buildings, trees }
}

// ---------------------------------------------------------------- shapes

struct Shape {
    verts: Vec<IVertex>,
    idx: Vec<u32>,
}

impl Shape {
    fn new() -> Shape {
        Shape { verts: Vec::new(), idx: Vec::new() }
    }
    fn tri(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3], col: u32) {
        let base = self.verts.len() as u32;
        let color = rgb(col);
        for p in [a, b, c] {
            self.verts.push(IVertex { pos: p, color });
        }
        self.idx.extend_from_slice(&[base, base + 1, base + 2]);
    }
    fn quad(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3], col: u32) {
        self.tri(a, b, c, col);
        self.tri(a, c, d, col);
    }
    /// Axis-aligned box from `lo` to `hi`.
    fn cuboid(&mut self, lo: [f32; 3], hi: [f32; 3], col: u32, top: bool) {
        let p = |x: bool, y: bool, z: bool| [if x { hi[0] } else { lo[0] }, if y { hi[1] } else { lo[1] }, if z { hi[2] } else { lo[2] }];
        self.quad(p(false, false, false), p(true, false, false), p(true, true, false), p(false, true, false), col);
        self.quad(p(false, false, true), p(true, false, true), p(true, true, true), p(false, true, true), col);
        self.quad(p(false, false, false), p(false, false, true), p(false, true, true), p(false, true, false), col);
        self.quad(p(true, false, false), p(true, false, true), p(true, true, true), p(true, true, false), col);
        if top {
            self.quad(p(false, true, false), p(true, true, false), p(true, true, true), p(false, true, true), col);
        }
    }
    /// Six-sided cylinder (or cone when `r1` is 0) on the y axis.
    fn prism(&mut self, c: [f32; 2], y0: f32, y1: f32, r0: f32, r1: f32, sides: usize, col: u32) {
        let at = |k: usize, y: f32, r: f32| {
            let t = k as f32 / sides as f32 * std::f32::consts::TAU;
            [c[0] + r * t.cos(), y, c[1] + r * t.sin()]
        };
        for k in 0..sides {
            let (a, b) = (at(k, y0, r0), at(k + 1, y0, r0));
            if r1 > 0.0 {
                self.quad(a, b, at(k + 1, y1, r1), at(k, y1, r1), col);
            } else {
                self.tri(a, b, [c[0], y1, c[1]], col);
            }
        }
    }
    /// Icosahedron filling the box from `lo` to `hi`.
    fn blob(&mut self, lo: [f32; 3], hi: [f32; 3], col: u32) {
        let t = (1.0 + 5f32.sqrt()) / 2.0;
        let v = [
            [-1.0, t, 0.0], [1.0, t, 0.0], [-1.0, -t, 0.0], [1.0, -t, 0.0],
            [0.0, -1.0, t], [0.0, 1.0, t], [0.0, -1.0, -t], [0.0, 1.0, -t],
            [t, 0.0, -1.0], [t, 0.0, 1.0], [-t, 0.0, -1.0], [-t, 0.0, 1.0],
        ];
        let f: [[usize; 3]; 20] = [
            [0, 11, 5], [0, 5, 1], [0, 1, 7], [0, 7, 10], [0, 10, 11], [1, 5, 9], [5, 11, 4], [11, 10, 2], [10, 7, 6], [7, 1, 8],
            [3, 9, 4], [3, 4, 2], [3, 2, 6], [3, 6, 8], [3, 8, 9], [4, 9, 5], [2, 4, 11], [6, 2, 10], [8, 6, 7], [9, 8, 1],
        ];
        let m = t.hypot(1.0);
        let at = |i: usize| -> [f32; 3] {
            let mut p = [0f32; 3];
            for k in 0..3 {
                p[k] = lo[k] + (v[i][k] / m * 0.5 + 0.5) * (hi[k] - lo[k]);
            }
            p
        };
        for tri in f {
            self.tri(at(tri[0]), at(tri[1]), at(tri[2]), col);
        }
    }
}

/// A building known by its box: walls and a gabled roof for houses, a plain block otherwise.
fn structure_shape(kind: &str, label: &str, lo: [f32; 3], hi: [f32; 3]) -> Shape {
    let mut s = Shape::new();
    let hi = [hi[0].max(lo[0] + 0.05), hi[1].max(lo[1] + 0.05), hi[2].max(lo[2] + 0.05)];
    if GABLED.contains(&kind) {
        let eave = lo[1] + (hi[1] - lo[1]) * 0.62;
        s.cuboid(lo, [hi[0], eave, hi[2]], WALL, false);
        // ridge along the longer side
        let (mx, mz) = ((lo[0] + hi[0]) * 0.5, (lo[2] + hi[2]) * 0.5);
        if hi[0] - lo[0] >= hi[2] - lo[2] {
            let (r0, r1) = ([lo[0], hi[1], mz], [hi[0], hi[1], mz]);
            s.quad([lo[0], eave, lo[2]], [hi[0], eave, lo[2]], r1, r0, ROOF);
            s.quad([lo[0], eave, hi[2]], [hi[0], eave, hi[2]], r1, r0, ROOF);
            s.tri([lo[0], eave, lo[2]], [lo[0], eave, hi[2]], r0, WALL);
            s.tri([hi[0], eave, lo[2]], [hi[0], eave, hi[2]], r1, WALL);
        } else {
            let (r0, r1) = ([mx, hi[1], lo[2]], [mx, hi[1], hi[2]]);
            s.quad([lo[0], eave, lo[2]], [lo[0], eave, hi[2]], r1, r0, ROOF);
            s.quad([hi[0], eave, lo[2]], [hi[0], eave, hi[2]], r1, r0, ROOF);
            s.tri([lo[0], eave, lo[2]], [hi[0], eave, lo[2]], r0, WALL);
            s.tri([lo[0], eave, hi[2]], [hi[0], eave, hi[2]], r1, WALL);
        }
    } else if kind == "cylinder" || kind == "chimney" {
        let r = ((hi[0] - lo[0]).min(hi[2] - lo[2]) * 0.5).max(0.1);
        let c = [(lo[0] + hi[0]) * 0.5, (lo[2] + hi[2]) * 0.5];
        let col = if kind == "chimney" { 0xb07f68 } else { box_color(label) };
        s.prism(c, lo[1], hi[1], r, r, 10, col);
        s.prism(c, hi[1], hi[1] + 0.01, r, 0.0, 10, col);
    } else {
        s.cuboid(lo, hi, box_color(label), true);
    }
    s
}

/// Low-poly stand-in for a tree or bush, filling its bounding box.
fn vegetation_shape(kind: &str, label: &str, lo: [f32; 3], hi: [f32; 3]) -> Mesh {
    let mut s = Shape::new();
    let h = (hi[1] - lo[1]).max(0.3);
    let top = lo[1] + h;
    let c = [(lo[0] + hi[0]) * 0.5, (lo[2] + hi[2]) * 0.5];
    let rad = ((hi[0] - lo[0]).max(hi[2] - lo[2]) * 0.5).max(0.3);
    let trunk_r = (h * 0.025).clamp(0.08, 0.5);
    let base = lo[1].min(0.0);
    if kind == "bush" {
        s.blob([lo[0], lo[1], lo[2]], [hi[0], top, hi[2]], BUSH);
    } else if is_bare(label) {
        s.prism(c, base, top, trunk_r * 1.4, trunk_r, 6, TRUNK);
    } else if is_conifer(label) {
        let r = rad.min(h * 0.3);
        s.prism(c, base, lo[1] + h * 0.2, trunk_r, trunk_r, 5, TRUNK);
        s.prism(c, lo[1] + h * 0.12, top, r, 0.0, 7, canopy_color(label));
    } else {
        let cr = rad.min(h * 0.45).max(0.4);
        let cb = (top - cr * 2.0).max(lo[1] + h * 0.25);
        s.prism(c, base, cb + (top - cb) * 0.3, trunk_r, trunk_r * 0.7, 5, TRUNK);
        s.blob([c[0] - cr, cb, c[1] - cr], [c[0] + cr, top, c[1] + cr], canopy_color(label));
    }
    Mesh { verts: s.verts, idx: s.idx }
}

/// A species' own mesh, coloured: bark near the stem low down, foliage elsewhere. Meshes that
/// float (canopy-only primitives) get a stem down to the ground.
fn real_tree(label: &str, kind: &str, pos: &[f32], idx: Vec<u32>, lo: [f32; 3], hi: [f32; 3]) -> Mesh {
    let h = (hi[1] - lo[1]).max(0.3);
    let leaf = if kind == "bush" { BUSH } else { canopy_color(label) };
    let bare = is_bare(label);
    let stem_r = (h * 0.06).max(0.5);
    let mut verts: Vec<IVertex> = pos
        .chunks_exact(3)
        .map(|p| {
            let trunk = bare || (kind != "bush" && p[0].hypot(p[2]) < stem_r && p[1] < lo[1] + h * 0.45);
            IVertex { pos: [p[0], p[1], p[2]], color: rgb(if trunk { TRUNK } else { leaf }) }
        })
        .collect();
    let mut idx = idx;
    if lo[1] > 1.0 && kind != "bush" {
        let mut s = Shape::new();
        let r = (lo[1] * 0.03).clamp(0.1, 0.4);
        s.prism([0.0, 0.0], 0.0, lo[1] + 0.5, r, r * 0.8, 5, TRUNK);
        let base = verts.len() as u32;
        verts.extend(s.verts);
        idx.extend(s.idx.iter().map(|i| base + i));
    }
    Mesh { verts, idx }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bytes_f32(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn affine_rotates_about_y() {
        // 90 degrees about +y: x -> -z
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let m = affine([0.0, h, 0.0, h], [2.0, 2.0, 2.0], [10.0, 0.0, 0.0]);
        let p = apply(&m, [1.0, 0.0, 0.0]);
        assert!((p[0] - 10.0).abs() < 1e-5 && p[1].abs() < 1e-5 && (p[2] + 2.0).abs() < 1e-5, "{p:?}");
    }

    #[test]
    fn builds_parts_and_trees_on_the_map() {
        // flat ground 5 m above the lowest point (the far corner) around the test points
        let mut hs = vec![5.0f32; 16];
        hs[15] = 0.0;
        let ground = Ground::new(1000.0, 1000.0, Some((&hs, 4, 4)));
        // the map's (0, 0) is world (-500, 200); files put the ground at absolute y = 105
        let corners = [-500.0, 200.0, 500.0, 1200.0];
        // one triangle building part at world (0, 105..115, 700) -> map (500, 500)
        let mut pb = bytes_f32(&[0.0, 105.0, 700.0, 4.0, 105.0, 700.0, 0.0, 115.0, 700.0]);
        pb.extend([0u8, 0, 1, 0, 2, 0]);
        let pj = json!({"parts": [{"label": "building_x_0_0", "color": 0x102030,
            "layout": {"positions": {"byteOffset": 0, "byteLength": 36}, "indices": {"byteOffset": 36, "byteLength": 6, "bytesPerIndex": 2}}}]});
        // a tree species with a 3-vertex mesh and two instances (one off the map), and a box species
        let mut tb = bytes_f32(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 8.0, 0.0]);
        tb.extend([0u8, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0]);
        let m_off = tb.len();
        tb.extend(bytes_f32(&[-400.0, 105.0, 300.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 9000.0, 105.0, 300.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]));
        let b_off = tb.len();
        tb.extend(bytes_f32(&[0.0, 105.0, 700.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]));
        let tj = json!({"species": [
            {"label": "SM_Oak_0", "kind": "tree", "instanceCount": 2, "layout": {
                "positions": {"byteOffset": 0, "byteLength": 36}, "indices": {"byteOffset": 36, "byteLength": 12, "bytesPerIndex": 4},
                "matrices": {"byteOffset": m_off, "byteLength": 80}}},
            {"label": "SM_Oak_1", "kind": "tree", "instanceCount": 2, "layout": {"matrices": {"byteOffset": m_off, "byteLength": 80}}},
            {"label": "shed_0", "kind": "box", "bboxMin": [-1, 0, -1], "bboxMax": [1, 3, 1], "instanceCount": 1,
                "layout": {"matrices": {"byteOffset": b_off, "byteLength": 40}}}]});
        let b = build(&pj, &pb, &tj, &tb, &ground, corners);
        assert_eq!(b.trees, 1, "the off-map tree and the repeated primitive are dropped");
        assert_eq!(b.buildings, 2);
        assert_eq!(b.species.len(), 1);
        let it = b.species[0].inst[0];
        // tree at map (100, 100), standing on the ground (5 m)
        assert!((it.rows[0][3] - 100.0).abs() < 1e-4 && (it.rows[2][3] - 100.0).abs() < 1e-4);
        assert!((it.rows[1][3] - 5.0).abs() < 1e-3, "datum matched from the trees: {}", it.rows[1][3]);
        // the building part sits on the same datum: base 5 m, roof 15 m, at map (500, 500)
        let v = b.solid[0];
        assert!((v.pos[0] - 500.0).abs() < 1e-4 && (v.pos[2] - 500.0).abs() < 1e-4 && (v.pos[1] - 5.0).abs() < 1e-3);
        assert_eq!(v.color, [0x10, 0x20, 0x30, 255]);
        assert!((b.solid[2].pos[1] - 15.0).abs() < 1e-3);
        assert!((v.anchor - 5.0).abs() < 1e-3);
        // near/far split
        let s = b.split(100.0, 100.0, 650.0, NEAR_BUDGET);
        assert_eq!((s.near[0].len(), s.far[0].len()), (1, 0));
        let s = b.split(900.0, 900.0, 650.0, NEAR_BUDGET);
        assert_eq!((s.near[0].len(), s.far[0].len()), (0, 1));
        let s = b.split(100.0, 100.0, 650.0, 0);
        assert_eq!((s.near[0].len(), s.far[0].len()), (0, 1), "over budget falls back to the shape");
    }
}
