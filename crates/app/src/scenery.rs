//! Buildings and trees for the 3D map view (#102), drawn the way SquadCalc's 3D mode draws them
//! (sh4rkman/SquadCalc, MIT Non-Commercial, credited; geometry from the Squad SDK, (c) Offworld
//! Industries). The per-map files come from the homeserver (`/api/v2/scenery/<map>/<file>`), are kept
//! in the app's disk cache and never ship with the app or the repository.
//!
//! * `props.json` + `props.bin`: the real baked building, wall, bridge and train meshes, one flat
//!   colour per part (SquadCalc's `loadProps`).
//! * `trees.json` + `trees.bin`: instances per species, drawn with SquadCalc's low-poly stand-ins
//!   (`scshapes`), its species rules, colours and scaling (SquadCalc's `loadTrees`).
//!
//! Positions in the files are absolute game metres (x east, y up, z = game y). The map's
//! `worldCorners` move them onto the map, and their height datum is matched to our heightmap from
//! where the trees stand.

use crate::net::Remote;
use crate::scshapes::{self as sc, hex, Geo};
use crate::view3d::Ground;
use squadprob_core::data::Sc3dFrame;
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// Refetch the cached files after this long.
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SVertex {
    /// Map metres (x, height above the heightmap's lowest point, y).
    pub pos: [f32; 3],
    /// Ground height under the part, so the exaggeration can lift it with the terrain.
    pub anchor: f32,
    /// sRGB bytes.
    pub color: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct IVertex {
    pub pos: [f32; 3],
    /// Linear RGB.
    pub color: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Inst {
    /// Rows of the affine transform, local metres to map metres.
    pub rows: [[f32; 4]; 3],
    pub anchor: f32,
    /// Linear RGB multiplied with the vertex colour (SquadCalc's instanceColor), white for none.
    pub tint: [f32; 3],
}

/// One of SquadCalc's instanced meshes: a shape and where it stands.
pub struct Group {
    pub name: &'static str,
    pub verts: Vec<IVertex>,
    pub inst: Vec<Inst>,
    /// Shown with the buildings (else with the trees).
    pub building: bool,
}

/// The same scenery seen from above, for the redrawn map (#174). Map metres.
#[derive(Default)]
pub struct Plan {
    /// Crowns: x, y, radius.
    pub trees: Vec<[f32; 3]>,
    pub buildings: Vec<[[f32; 2]; 3]>,
    /// Heights at the ground's full detail, with their width and height, when SquadCalc has them.
    pub ground: Option<(Vec<f32>, usize, usize)>,
}

/// Scenery ready for the GPU.
pub struct Built {
    pub solid: Vec<SVertex>,
    pub solid_idx: Vec<u32>,
    pub groups: Vec<Group>,
    /// Building parts and placed structures, and tree/bush instances, on the map.
    pub buildings: usize,
    pub trees: usize,
    /// SquadCalc's 3D ground for this map (#116): its landscape.png over the map at full detail
    /// (#156) and its full-size basemap cropped to the map, when they loaded.
    pub ground: Option<Ground>,
    pub texture: Option<egui::ColorImage>,
    pub plan: Arc<Plan>,
    /// Why the scenery or the ground is missing, if one is.
    pub note: Option<String>,
}

/// Largest ground picture side uploaded (wgpu's default texture limit).
const TEX_MAX: u32 = 8192;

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

/// Fetch a map's ground (SquadCalc's landscape.png and basemap, when the map has its frame) and
/// scenery, and build the scenery over that ground (or over our own heightmap without it).
pub fn load(
    remote: &Remote,
    map_id: &str,
    width: f32,
    height: f32,
    corners: [f32; 4],
    heights: Option<(Vec<f32>, usize, usize)>,
    frame: Option<Sc3dFrame>,
    border: &[(f32, f32)],
) -> Result<Built, String> {
    let get = |n: &str| fetch(remote, map_id, n);
    let mut notes = Vec::new();
    let (sc_heights, texture) = match &frame {
        Some(f) => {
            let hs = get("landscape.png").and_then(|b| landscape_heights(&b, f, width, height, corners));
            let tex = get("basemap.webp").and_then(|b| ground_picture(&b, f, corners));
            (hs.map_err(|e| notes.push(e)).ok(), tex.map_err(|e| notes.push(e)).ok())
        }
        None => (None, None),
    };
    let has_sc = sc_heights.is_some();
    let ground = match &sc_heights {
        Some((v, w, h)) => Ground::new(width, height, Some((v.as_slice(), *w, *h))),
        None => Ground::new(width, height, heights.as_ref().map(|(v, w, h)| (v.as_slice(), *w, *h))),
    };
    let scenery = (|| {
        let pj: Value = serde_json::from_slice(&get("props.json")?).map_err(|e| format!("props.json: {e}"))?;
        let pb = get("props.bin")?;
        let tj: Value = serde_json::from_slice(&get("trees.json")?).map_err(|e| format!("trees.json: {e}"))?;
        let tb = get("trees.bin")?;
        Ok::<_, String>(build(&pj, &pb, &tj, &tb, &ground, corners, border))
    })();
    let mut b = match scenery {
        Ok(b) => b,
        Err(e) if has_sc || texture.is_some() => {
            notes.push(e);
            Built { solid: vec![], solid_idx: vec![], groups: vec![], buildings: 0, trees: 0, ground: None, texture: None, plan: Default::default(), note: None }
        }
        Err(e) => return Err(e),
    };
    apply_fallbacks(map_id, &mut b, &ground, corners, border);
    b.plan = Arc::new(plan(&b, sc_heights));
    if has_sc {
        // worked out here, off the UI thread
        ground.normal_mips();
        b.ground = Some(ground);
    }
    b.texture = texture;
    b.note = (!notes.is_empty()).then(|| notes.join("; "));
    Ok(b)
}

/// Heights over the map (metres; row-major with its width and height) from SquadCalc's landscape.png,
/// decoded as SquadCalc decodes it ((255 + r - b) * heightScale), sampled bilinearly at the picture's
/// own spacing (about 1 m on most maps). The picture covers corner0 .. corner0 + size; outside it the
/// edge is held. The steps of its 8-bit encoding are smoothed out.
pub fn landscape_heights(png: &[u8], f: &Sc3dFrame, width: f32, height: f32, corners: [f32; 4]) -> Result<(Vec<f32>, usize, usize), String> {
    let img = image::load_from_memory(png).map_err(|e| format!("landscape.png: {e}"))?.to_rgb8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 2 || h < 2 {
        return Err("landscape.png: empty".into());
    }
    let raw = img.as_raw();
    let at = |x: usize, y: usize| {
        let i = (y.min(h - 1) * w + x.min(w - 1)) * 3;
        (255.0 + raw[i] as f32 - raw[i + 2] as f32) * f.height_scale
    };
    let count = |metres: f32, px: usize| ((metres / f.size * (px - 1) as f32).round() as usize + 1).clamp(2, crate::terrain3d::GRID_MAX);
    let (n, m) = (count(width, w), count(height, h));
    let mut out = vec![0f32; n * m];
    for j in 0..m {
        let gy = corners[1] + j as f32 / (m - 1) as f32 * height;
        let fy = ((gy - f.corner0[1]) / f.size * (h - 1) as f32).clamp(0.0, (h - 1) as f32);
        let (y0, ty) = (fy.floor() as usize, fy.fract());
        for i in 0..n {
            let gx = corners[0] + i as f32 / (n - 1) as f32 * width;
            let fx = ((gx - f.corner0[0]) / f.size * (w - 1) as f32).clamp(0.0, (w - 1) as f32);
            let (x0, tx) = (fx.floor() as usize, fx.fract());
            let a = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
            let b = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
            out[j * n + i] = a * (1.0 - ty) + b * ty;
        }
    }
    Ok((crate::terrain3d::smooth_steps(out, n, m, f.height_scale), n, m))
}

/// SquadCalc's full-size basemap cropped to the map's corners, for the 3D ground.
pub fn ground_picture(webp: &[u8], f: &Sc3dFrame, corners: [f32; 4]) -> Result<egui::ColorImage, String> {
    let mut rgba = crop_picture(webp, f, corners)?;
    crate::tone::brighten(&mut rgba);
    Ok(egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

/// The same with its own brightness.
fn crop_picture(webp: &[u8], f: &Sc3dFrame, corners: [f32; 4]) -> Result<image::RgbaImage, String> {
    let img = image::load_from_memory(webp).map_err(|e| format!("basemap.webp: {e}"))?;
    let (w, h) = (img.width() as f32, img.height() as f32);
    let px = |g: f32, c: f32, n: f32| ((g - c) / f.size * n).round() as i64;
    let (x0, x1) = (px(corners[0], f.corner0[0], w), px(corners[2], f.corner0[0], w));
    let (y0, y1) = (px(corners[1], f.corner0[1], h), px(corners[3], f.corner0[1], h));
    let (cx, cy) = (x0.max(0), y0.max(0));
    let (cw, ch) = (x1.min(w as i64) - cx, y1.min(h as i64) - cy);
    if cw < 2 || ch < 2 {
        return Err("basemap.webp: does not cover the map".into());
    }
    let mut crop = img.crop_imm(cx as u32, cy as u32, cw as u32, ch as u32);
    // a layer whose frame reaches past the picture keeps its scale, with an empty margin
    if (cx, cy, cx + cw, cy + ch) != (x0, y0, x1, y1) {
        let mut full = image::RgbaImage::from_pixel((x1 - x0) as u32, (y1 - y0) as u32, image::Rgba([0, 0, 0, 255]));
        image::imageops::replace(&mut full, &crop.to_rgba8(), cx - x0, cy - y0);
        crop = image::DynamicImage::ImageRgba8(full);
    }
    let (cw, ch) = (crop.width(), crop.height());
    if cw.max(ch) > TEX_MAX {
        crop = crop.resize(TEX_MAX, TEX_MAX, image::imageops::FilterType::Triangle);
    }
    Ok(crop.to_rgba8())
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

/// Rotation (unit quaternion x, y, z, w) times scale, and a translation, as three affine rows
/// (three.js `Matrix4.compose`).
fn affine(q: [f32; 4], s: [f32; 3], t: [f32; 3]) -> [[f32; 4]; 3] {
    let [x, y, z, w] = q;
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

/// `m` times a local scale `k` then translation `o` (applied scale first: M * T(o) * S(k)).
fn local(m: [[f32; 4]; 3], o: [f32; 3], k: [f32; 3]) -> [[f32; 4]; 3] {
    let mut out = m;
    for i in 0..3 {
        out[i][3] = m[i][0] * o[0] + m[i][1] * o[1] + m[i][2] * o[2] + m[i][3];
        for j in 0..3 {
            out[i][j] = m[i][j] * k[j];
        }
    }
    out
}

#[cfg(test)]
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

fn verts(g: &Geo) -> Vec<IVertex> {
    g.pos.iter().zip(&g.col).map(|(p, c)| IVertex { pos: *p, color: *c }).collect()
}

/// One species from trees.json, placed on the map.
struct Sp<'a> {
    /// Label without the primitive suffix, as SquadCalc's colour and shape rules see it.
    name: String,
    kind: &'a str,
    bbox: Option<([f32; 3], [f32; 3])>,
    /// Height of the species' own mesh (SquadCalc's "natural height"), for vegetation.
    natural: Option<f32>,
    inst: Vec<([f32; 3], [f32; 4], [f32; 3])>,
}

/// What the scenery covers seen from above: every building triangle that isn't upright, and a disc
/// for each crown.
fn plan(b: &Built, ground: Option<(Vec<f32>, usize, usize)>) -> Plan {
    let mut p = Plan { ground, ..Default::default() };
    let mut tri = |t: [[f32; 2]; 3]| {
        let area = (t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1]);
        if area.abs() > 0.02 {
            p.buildings.push(t);
        }
    };
    for c in b.solid_idx.chunks_exact(3) {
        tri([0, 1, 2].map(|k| { let v = b.solid[c[k] as usize].pos; [v[0], v[2]] }));
    }
    for g in &b.groups {
        // trunks stand under the crowns drawn for the same trees
        if g.name == "trees_round_trunk" {
            continue;
        }
        // the stand-in reaches out to the longest branch; measured on the map pictures, a crown looks
        // solid to about two thirds of that
        let r = 0.65 * g.verts.iter().map(|v| v.pos[0].hypot(v.pos[2])).fold(0.0, f32::max);
        for i in &g.inst {
            let at = |v: [f32; 3]| [0, 2].map(|k| i.rows[k][0] * v[0] + i.rows[k][1] * v[1] + i.rows[k][2] * v[2] + i.rows[k][3]);
            if g.building {
                for t in g.verts.chunks_exact(3) {
                    tri([at(t[0].pos), at(t[1].pos), at(t[2].pos)]);
                }
            } else {
                let [x, y] = at([0.0; 3]);
                let k = (i.rows[0][0].hypot(i.rows[1][0])).hypot(i.rows[2][0]);
                p.trees.push([x, y, r * k]);
            }
        }
    }
    p
}

/// Margin outside the playable border polygon kept for 3D scenery so treeline/buildings right on
/// the edge do not pop out (#434).
const BORDER_CULL_MARGIN_M: f32 = 80.0;

/// Build the GPU-ready scenery. `corners` are the map's world corners (min x, min y, max x, max y).
/// When `border` has 3 or more vertices, trees and buildings outside the playable area (plus a small
/// edge margin) are culled before creating GPU vertices or obstacles (#434).
pub fn build(pj: &Value, pb: &[u8], tj: &Value, tb: &[u8], ground: &Ground, corners: [f32; 4], border: &[(f32, f32)]) -> Built {
    let (x0, z0) = (corners[0], corners[1]);
    let bounds = squadprob_core::grid::PlayableBorder::new(border, BORDER_CULL_MARGIN_M);
    let inside = |x: f32, z: f32| {
        x >= -50.0 && z >= -50.0 && x <= ground.w + 50.0 && z <= ground.h + 50.0 && bounds.contains(x, z)
    };
    let empty = Vec::new();
    let species_json = tj.get("species").and_then(|s| s.as_array()).unwrap_or(&empty);
    let parts_json = pj.get("parts").and_then(|s| s.as_array()).unwrap_or(&empty);

    // SquadCalc's primaryEntries: primitive 0 of each species (the others repeat its instances),
    // and every primitive of the box-like building kinds
    let mut species: Vec<Sp> = Vec::new();
    for s in species_json {
        let label = s.get("label").and_then(|k| k.as_str()).unwrap_or("");
        let kind = s.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        if !(label.ends_with("_0") || sc::BOX_LIKE_KINDS.contains(&kind)) {
            continue;
        }
        let lay = s.get("layout");
        let mut inst = Vec::new();
        if let Some(m) = lay.and_then(|l| l.get("matrices")).and_then(|r| f32s(tb, r)) {
            for c in m.chunks_exact(10) {
                let p = [c[0] - x0, c[1], c[2] - z0];
                if inside(p[0], p[2]) {
                    inst.push((p, [c[3], c[4], c[5], c[6]], [c[7], c[8], c[9]]));
                }
            }
        }
        if inst.is_empty() {
            continue;
        }
        let v3 = |k: &str| -> Option<[f32; 3]> {
            let a = s.get(k)?.as_array()?;
            Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2)?.as_f64()? as f32])
        };
        let bbox = v3("bboxMin").zip(v3("bboxMax"));
        let natural = s.get("heightOverride").and_then(|h| h.as_f64()).map(|h| h as f32).or_else(|| {
            let p = lay.and_then(|l| l.get("positions")).and_then(|r| f32s(tb, r))?;
            let (lo, hi) = p.chunks_exact(3).fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v[1]), hi.max(v[1])));
            (hi >= lo).then_some(hi - lo)
        }).or_else(|| bbox.map(|(a, b)| b[1] - a[1]));
        let name = label.strip_suffix("_0").unwrap_or(label).to_string();
        species.push(Sp { name, kind, bbox, natural, inst });
    }

    // match the files' height datum to the heightmap: trees stand on the ground
    let mut diffs = Vec::new();
    for s in species.iter().filter(|s| !sc::BOX_LIKE_KINDS.contains(&s.kind)) {
        for (p, _, _) in s.inst.iter().step_by((s.inst.len() / 400).max(1)) {
            diffs.push(ground.at(p[0], p[2]) - p[1]);
        }
    }
    let mut parts: Vec<(Vec<f32>, Vec<u32>, u32)> = Vec::new();
    for part in parts_json {
        let lay = part.get("layout");
        let (Some(pos), Some(idx)) = (lay.and_then(|l| l.get("positions")).and_then(|r| f32s(pb, r)), lay.and_then(|l| l.get("indices")).and_then(|r| indices(pb, r))) else { continue };
        let nv = pos.len() / 3;
        if nv == 0 || idx.iter().any(|&i| i as usize >= nv) {
            continue;
        }
        parts.push((pos, idx, part.get("color").and_then(|c| c.as_u64()).unwrap_or(0x8a8f94) as u32));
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
        let (mut lx, mut lz, mut hx, mut hz) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in pos.chunks_exact(3) {
            let (x, z) = (p[0] - x0, p[2] - z0);
            lx = lx.min(x);
            lz = lz.min(z);
            hx = hx.max(x);
            hz = hz.max(z);
        }
        if hx < -50.0 || hz < -50.0 || lx > ground.w + 50.0 || lz > ground.h + 50.0 || !bounds.intersects_aabb(lx, lz, hx, hz) {
            continue;
        }
        let anchor = ground.at((lx + hx) * 0.5, (lz + hz) * 0.5);
        let base = solid.len() as u32;
        let c = rgb(*color);
        for p in pos.chunks_exact(3) {
            solid.push(SVertex { pos: [p[0] - x0, p[1] + off, p[2] - z0], anchor, color: c });
        }
        solid_idx.extend(idx.iter().map(|i| base + i));
        buildings += 1;
    }

    // ---- SquadCalc's instanced stand-ins, in loadTrees' order
    let veg = |s: &Sp| !sc::BOX_LIKE_KINDS.contains(&s.kind) && s.kind != "bush";
    let round = |s: &Sp| veg(s) && !sc::is_columnar(&s.name) && !sc::is_conical(&s.name) && !sc::is_pine(&s.name) && !sc::is_trunk_only(&s.name);
    let kind = |k: &'static str| move |s: &Sp| s.kind == k;
    type Pick<'p> = Box<dyn Fn(&Sp) -> bool + 'p>;
    type Tint<'p> = Box<dyn Fn(&str) -> Option<u32> + 'p>;
    let none = || -> Tint { Box::new(|_| None) };
    let fixed = |c: u32| -> Tint { Box::new(move |_| Some(c)) };
    let wall = || -> Tint { Box::new(|n| Some(sc::wall_color(n))) };
    let roof = || -> Tint { Box::new(|n| Some(sc::roof_color(n))) };
    let boxc = || -> Tint { Box::new(|n| Some(sc::box_color(n))) };
    let tree = sc::generic_tree();
    let (columnar, columnar_h) = sc::generic_columnar_tree();
    let (conical, conical_h) = sc::generic_conical_tree();
    let (pine, pine_h) = sc::generic_pine();
    let (bush, bush_h) = sc::generic_bush();
    // (name, species filter, shape, vegetation height or None for box mode, colour)
    let mut specs: Vec<(&'static str, Pick, Geo, Option<f32>, Tint)> = vec![
        ("trees_round_trunk", Box::new(round), tree.trunk.clone(), Some(tree.height), none()),
        ("trees_round_canopy", Box::new(round), tree.canopy, Some(tree.height), Box::new(|n| Some(sc::canopy_color(n)))),
        ("trees_trunk_only", Box::new(move |s: &Sp| veg(s) && sc::is_trunk_only(&s.name)), tree.trunk, Some(tree.height), fixed(0x808080)),
        ("trees_columnar", Box::new(move |s: &Sp| veg(s) && sc::is_columnar(&s.name)), columnar, Some(columnar_h), none()),
        ("trees_conical", Box::new(move |s: &Sp| veg(s) && sc::is_conical(&s.name)), conical, Some(conical_h), none()),
        ("trees_pine", Box::new(move |s: &Sp| veg(s) && sc::is_pine(&s.name)), pine, Some(pine_h), none()),
        ("bushes_generic", Box::new(kind("bush")), bush, Some(bush_h), none()),
    ];
    let n_veg = specs.len();
    let house = sc::generic_house(false);
    let house_x = sc::generic_house(true);
    let mono = sc::generic_mono_slope_house();
    let (md_walls, md_roof, md_door) = sc::generic_mono_slope_house_door();
    let facade = sc::generic_facade_house();
    let four = sc::generic_four_story_apartment();
    let three = sc::generic_three_story_small_apartment();
    let office = sc::generic_industrial_office();
    let lh = sc::generic_l_shape_house();
    let lh2 = sc::generic_l_shape_house2();
    let dg = sc::generic_double_gable(false);
    let dgz = sc::generic_double_gable(true);
    let house_pick = |x: bool| move |s: &Sp| s.kind == "house" && sc::is_house_ridge_x(&s.name) == x;
    let dg_pick = |z: bool| move |s: &Sp| s.kind == "doublegable" && sc::is_doublegable_ridge_z(&s.name) == z;
    let b: Vec<(&'static str, Pick, Geo, Option<f32>, Tint)> = vec![
        ("box_props_generic", Box::new(kind("box")), sc::generic_box(), None, boxc()),
        ("house_props_walls", Box::new(house_pick(false)), house.walls, None, wall()),
        ("house_props_roof", Box::new(house_pick(false)), house.roof, None, roof()),
        ("house_props_walls_ridgex", Box::new(house_pick(true)), house_x.walls, None, wall()),
        ("house_props_roof_ridgex", Box::new(house_pick(true)), house_x.roof, None, roof()),
        ("monoslopehouse_props_walls", Box::new(kind("monoslopehouse")), mono.walls, None, wall()),
        ("monoslopehouse_props_roof", Box::new(kind("monoslopehouse")), mono.roof, None, fixed(sc::MONOSLOPE_ROOF_COLOR)),
        ("monoslopehousedoor_props_walls", Box::new(kind("monoslopehousedoor")), md_walls, None, fixed(sc::MONOSLOPEHOUSEDOOR_WALL_COLOR)),
        ("monoslopehousedoor_props_roof", Box::new(kind("monoslopehousedoor")), md_roof, None, fixed(sc::MONOSLOPEHOUSEDOOR_ROOF_COLOR)),
        ("monoslopehousedoor_props_door", Box::new(kind("monoslopehousedoor")), md_door, None, fixed(sc::MONOSLOPEHOUSEDOOR_DOOR_COLOR)),
        ("toppedbox_props_generic", Box::new(kind("toppedbox")), sc::generic_topped_box(), None, boxc()),
        ("notchedapartment_props_generic", Box::new(kind("notchedapartment")), sc::generic_notched_apartment(), None, boxc()),
        ("facadehouse_props_walls", Box::new(kind("facadehouse")), facade.walls, None, wall()),
        ("facadehouse_props_roof", Box::new(kind("facadehouse")), facade.roof, None, roof()),
        ("fourstoryapartment_props_walls", Box::new(kind("fourstoryapartment")), four.walls, None, wall()),
        ("fourstoryapartment_props_roof", Box::new(kind("fourstoryapartment")), four.roof, None, roof()),
        ("threestorysmallapartment_props_walls", Box::new(kind("threestorysmallapartment")), three.walls, None, wall()),
        ("threestorysmallapartment_props_roof", Box::new(kind("threestorysmallapartment")), three.roof, None, roof()),
        ("industrialoffice_props_walls", Box::new(kind("industrialoffice")), office.walls, None, wall()),
        ("industrialoffice_props_windows", Box::new(kind("industrialoffice")), office.windows, None, fixed(sc::INDUSTRIALOFFICE_WINDOW_COLOR)),
        ("industrialoffice_props_door", Box::new(kind("industrialoffice")), office.door, None, fixed(sc::INDUSTRIALOFFICE_DOOR_COLOR)),
        ("lshape_props_generic", Box::new(kind("lshape")), sc::generic_l_shape(), None, none()),
        ("lshapehouse_props_walls", Box::new(kind("lshapehouse")), lh.walls, None, wall()),
        ("lshapehouse_props_roof", Box::new(kind("lshapehouse")), lh.roof, None, roof()),
        ("lshapehouse2_props_walls", Box::new(kind("lshapehouse2")), lh2.walls, None, wall()),
        ("lshapehouse2_props_roof", Box::new(kind("lshapehouse2")), lh2.roof, None, roof()),
        ("tshape_props_generic", Box::new(kind("tshape")), sc::generic_t_shape(), None, boxc()),
        ("doublegable_props_walls", Box::new(dg_pick(false)), dg.walls, None, wall()),
        ("doublegable_props_roof", Box::new(dg_pick(false)), dg.roof, None, roof()),
        ("doublegable_props_walls_ridgez", Box::new(dg_pick(true)), dgz.walls, None, wall()),
        ("doublegable_props_roof_ridgez", Box::new(dg_pick(true)), dgz.roof, None, roof()),
        ("cylinder_props_generic", Box::new(kind("cylinder")), sc::generic_cylinder(), None, boxc()),
        ("chimney_props_generic", Box::new(kind("chimney")), sc::generic_chimney(), None, boxc()),
        ("log_props_generic", Box::new(kind("log")), sc::generic_log(), None, boxc()),
        ("lshapebox_props_generic", Box::new(kind("lshapebox")), sc::generic_l_shape_box(), None, boxc()),
        ("lshapebox2_props_generic", Box::new(kind("lshapebox2")), sc::generic_l_shape_box2(), None, boxc()),
        ("logpile_props_generic", Box::new(kind("logpile")), sc::generic_log_pile(), None, none()),
        ("bunker_props_generic", Box::new(kind("bunker")), sc::generic_bunker(), None, boxc()),
        ("tubehangar_props_generic", Box::new(kind("tubehangar")), sc::generic_tube_hangar(), None, boxc()),
    ];
    specs.extend(b);

    let mut groups = Vec::new();
    let mut trees = 0usize;
    for (i, (name, pick, geo, veg_h, tint)) in specs.into_iter().enumerate() {
        let mut inst = Vec::new();
        for s in species.iter().filter(|s| pick(s)) {
            // vegetation: one uniform scale to the species' real height; box mode: the unit shape
            // stretched over the species' bounding box
            let (o, k) = match veg_h {
                Some(gh) => {
                    let Some(nat) = s.natural else { continue };
                    let f = nat.max(0.5) / gh;
                    ([0.0; 3], [f; 3])
                }
                None => {
                    let Some((lo, hi)) = s.bbox else { continue };
                    (lo, [(hi[0] - lo[0]).max(0.01), (hi[1] - lo[1]).max(0.01), (hi[2] - lo[2]).max(0.01)])
                }
            };
            let t = tint(&s.name).map(hex).unwrap_or([1.0; 3]);
            for (p, q, sc_) in &s.inst {
                let m = local(affine(*q, *sc_, [p[0], p[1] + off, p[2]]), o, k);
                inst.push(Inst { rows: m, anchor: ground.at(p[0], p[2]), tint: t });
            }
        }
        if inst.is_empty() {
            continue;
        }
        let building = i >= n_veg;
        if building {
            buildings += inst.len();
        } else if name != "trees_round_canopy" {
            trees += inst.len();
        }
        groups.push(Group { name, verts: verts(&geo), inst, building });
    }
    Built { solid, solid_idx, groups, buildings, trees, ground: None, texture: None, plan: Default::default(), note: None }
}

/// Manual building-footprint fallback for structures missing from SquadCalc's `props`/`trees` export.
struct FallbackBuilding {
    /// World metres (x, z) center of the footprint.
    pos: [f32; 2],
    /// Width (x), height (y), depth (z) in metres.
    size: [f32; 3],
    /// Clockwise yaw in degrees on the top-down map.
    yaw_deg: f32,
    /// `"house"` (gabled roof) or `"box"` (flat-roofed shed/hall).
    kind: &'static str,
}

/// Missing Black Coast structures approximated from the basemap (#201):
/// Monastery complex, Old Train Yard train sheds, and missing Kalinovka buildings.
const BLACKCOAST_FALLBACKS: &[FallbackBuilding] = &[
    // ---- Black Coast Monastery (main church/cloister + surrounding village)
    FallbackBuilding { pos: [726.0, 1144.0], size: [62.0, 16.0, 24.0], yaw_deg: -42.0, kind: "house" },
    FallbackBuilding { pos: [696.0, 1172.0], size: [18.0, 12.0, 12.0], yaw_deg: -42.0, kind: "house" },
    FallbackBuilding { pos: [718.0, 1164.0], size: [16.0, 14.0, 40.0], yaw_deg: -42.0, kind: "house" },
    FallbackBuilding { pos: [748.0, 1164.0], size: [24.0, 10.0, 10.0], yaw_deg: 48.0, kind: "house" },
    FallbackBuilding { pos: [729.0, 1183.0], size: [24.0, 10.0, 10.0], yaw_deg: 48.0, kind: "house" },
    FallbackBuilding { pos: [759.0, 1192.0], size: [28.0, 10.0, 12.0], yaw_deg: -42.0, kind: "house" },
    FallbackBuilding { pos: [650.0, 1050.0], size: [14.0, 7.0, 10.0], yaw_deg: 0.0, kind: "house" },
    FallbackBuilding { pos: [687.0, 1043.0], size: [18.0, 8.0, 12.0], yaw_deg: 0.0, kind: "house" },
    FallbackBuilding { pos: [742.0, 1048.0], size: [18.0, 8.0, 12.0], yaw_deg: 0.0, kind: "house" },
    FallbackBuilding { pos: [652.0, 1077.0], size: [22.0, 8.0, 10.0], yaw_deg: -35.0, kind: "house" },
    FallbackBuilding { pos: [624.0, 1104.0], size: [16.0, 8.0, 12.0], yaw_deg: 45.0, kind: "house" },
    FallbackBuilding { pos: [609.0, 1134.0], size: [18.0, 8.0, 12.0], yaw_deg: 15.0, kind: "house" },
    FallbackBuilding { pos: [604.0, 1170.0], size: [10.0, 5.0, 12.0], yaw_deg: 0.0, kind: "box" },
    FallbackBuilding { pos: [604.0, 1193.0], size: [12.0, 7.0, 10.0], yaw_deg: 0.0, kind: "house" },
    FallbackBuilding { pos: [642.0, 1192.0], size: [14.0, 7.0, 12.0], yaw_deg: -15.0, kind: "house" },
    FallbackBuilding { pos: [665.0, 1236.0], size: [16.0, 8.0, 12.0], yaw_deg: 45.0, kind: "house" },
    FallbackBuilding { pos: [670.0, 1280.0], size: [14.0, 7.0, 10.0], yaw_deg: 0.0, kind: "house" },
    FallbackBuilding { pos: [769.0, 1106.0], size: [16.0, 8.0, 12.0], yaw_deg: 35.0, kind: "house" },
    FallbackBuilding { pos: [796.0, 1086.0], size: [16.0, 8.0, 12.0], yaw_deg: -45.0, kind: "house" },
    FallbackBuilding { pos: [809.0, 1107.0], size: [16.0, 8.0, 12.0], yaw_deg: 45.0, kind: "house" },
    // ---- Old Train Yard (train sheds)
    FallbackBuilding { pos: [-1105.0, -89.0], size: [98.0, 10.0, 28.0], yaw_deg: 0.0, kind: "box" },
    FallbackBuilding { pos: [-1080.0, -52.0], size: [142.0, 10.0, 28.0], yaw_deg: 0.0, kind: "box" },
    FallbackBuilding { pos: [-1104.0, -66.0], size: [12.0, 10.0, 84.0], yaw_deg: 0.0, kind: "box" },
    // ---- Kalinovka (missing houses & apartment)
    FallbackBuilding { pos: [-427.0, -729.0], size: [18.0, 8.0, 18.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-384.0, -736.0], size: [12.0, 7.0, 12.0], yaw_deg: -15.0, kind: "house" },
    FallbackBuilding { pos: [-397.0, -698.0], size: [18.0, 8.0, 10.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-361.0, -708.0], size: [22.0, 8.0, 12.0], yaw_deg: -25.0, kind: "house" },
    FallbackBuilding { pos: [-339.0, -714.0], size: [18.0, 8.0, 14.0], yaw_deg: -25.0, kind: "house" },
    FallbackBuilding { pos: [-309.0, -722.0], size: [14.0, 7.0, 12.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-350.0, -678.0], size: [14.0, 7.0, 12.0], yaw_deg: 0.0, kind: "house" },
    FallbackBuilding { pos: [-329.0, -678.0], size: [14.0, 7.0, 12.0], yaw_deg: 0.0, kind: "house" },
    FallbackBuilding { pos: [-431.0, -636.0], size: [20.0, 8.0, 14.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-386.0, -638.0], size: [18.0, 8.0, 14.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-360.0, -641.0], size: [20.0, 8.0, 14.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-370.0, -596.0], size: [16.0, 8.0, 14.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-346.0, -607.0], size: [12.0, 8.0, 18.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-507.0, -604.0], size: [16.0, 12.0, 44.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-449.0, -595.0], size: [14.0, 8.0, 16.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-417.0, -586.0], size: [18.0, 8.0, 14.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-458.0, -547.0], size: [24.0, 8.0, 14.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-498.0, -541.0], size: [16.0, 8.0, 12.0], yaw_deg: 0.0, kind: "house" },
    FallbackBuilding { pos: [-395.0, -548.0], size: [30.0, 8.0, 14.0], yaw_deg: -10.0, kind: "house" },
    FallbackBuilding { pos: [-352.0, -567.0], size: [18.0, 8.0, 16.0], yaw_deg: -10.0, kind: "house" },
];

/// Add manual fallback building footprints for maps where SquadCalc's scenery export omits them.
pub fn apply_fallbacks(map_id: &str, b: &mut Built, ground: &Ground, corners: [f32; 4], border: &[(f32, f32)]) {
    let list: &[FallbackBuilding] = match map_id.to_lowercase().as_str() {
        "blackcoast" => BLACKCOAST_FALLBACKS,
        _ => return,
    };
    let bounds = squadprob_core::grid::PlayableBorder::new(border, BORDER_CULL_MARGIN_M);
    let mut box_inst = Vec::new();
    let mut wall_inst = Vec::new();
    let mut roof_inst = Vec::new();
    let wall_tint = hex(0xd2cfc7);
    let roof_tint = hex(0x7c8085);
    let box_tint = hex(0x8a8f94);
    for fb in list {
        let px = fb.pos[0] - corners[0];
        let pz = fb.pos[1] - corners[1];
        if px < -50.0 || pz < -50.0 || px > ground.w + 50.0 || pz > ground.h + 50.0 || !bounds.contains(px, pz) {
            continue;
        }
        let y = ground.at(px, pz);
        let half = -fb.yaw_deg.to_radians() * 0.5;
        let q = [0.0, half.sin(), 0.0, half.cos()];
        let rows = local(affine(q, [1.0; 3], [px, y, pz]), [-0.5, 0.0, -0.5], fb.size);
        match fb.kind {
            "house" => {
                wall_inst.push(Inst { rows, anchor: y, tint: wall_tint });
                roof_inst.push(Inst { rows, anchor: y, tint: roof_tint });
            }
            _ => box_inst.push(Inst { rows, anchor: y, tint: box_tint }),
        }
        b.buildings += 1;
    }
    let mut push = |name: &'static str, geo: fn() -> Geo, inst: Vec<Inst>| {
        if inst.is_empty() {
            return;
        }
        if let Some(g) = b.groups.iter_mut().find(|g| g.name == name) {
            g.inst.extend(inst);
        } else {
            b.groups.push(Group { name, verts: verts(&geo()), inst, building: true });
        }
    };
    push("box_props_generic", sc::generic_box, box_inst);
    push("house_props_walls", || sc::generic_house(false).walls, wall_inst);
    push("house_props_roof", || sc::generic_house(false).roof, roof_inst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bytes_f32(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    fn png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb(f(x, y)));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn landscape_heights_follow_squadcalc_frame() {
        // 101 px over 1000 m from (-500, -500); height rises east: r = x, b = 255 -> (255 + x - 255) * 0.5
        let f = Sc3dFrame { corner0: [-500.0, -500.0], size: 1000.0, height_scale: 0.5, z_offset: 0.0 };
        let p = png(101, 101, |x, _| [x as u8, 0, 255]);
        // our map: the east half, x from 0 to 500
        let (hs, n, m) = landscape_heights(&p, &f, 500.0, 1000.0, [0.0, -500.0, 500.0, 500.0]).unwrap();
        assert_eq!((n, m), (51, 101), "one sample per picture pixel");
        // smoothing moves a height by at most half an encoding step (0.25 m)
        assert!((hs[0] - 25.0).abs() <= 0.251, "{}", hs[0]); // x = 0 m -> pixel 50
        assert!((hs[n - 1] - 50.0).abs() <= 0.251); // x = 500 m -> pixel 100
        assert!((hs[(m / 2) * n + n / 2] - 37.5).abs() < 0.01);
    }

    #[test]
    fn ground_picture_crops_to_the_map() {
        let f = Sc3dFrame { corner0: [0.0, 0.0], size: 100.0, height_scale: 1.0, z_offset: 0.0 };
        let p = png(200, 200, |x, y| if x >= 100 && y >= 100 { [255, 0, 0] } else { [0, 0, 255] });
        let img = ground_picture(&p, &f, [50.0, 50.0, 100.0, 100.0]).unwrap();
        assert_eq!(img.size(), [100, 100]);
        assert_eq!(img[(0, 0)], egui::Color32::from_rgb(255, 0, 0));
        // a frame that reaches 10 m past the picture on the left keeps its scale
        let img = crop_picture(&p, &f, [-10.0, 50.0, 100.0, 100.0]).unwrap();
        assert_eq!((img.width(), img.height()), (220, 100));
        assert_eq!((img[(19, 50)][2], img[(20, 50)][2], img[(119, 50)][0], img[(120, 50)][0]), (0, 255, 0, 255));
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
        let b = build(&pj, &pb, &tj, &tb, &ground, corners, &[]);
        assert_eq!(b.trees, 1, "the off-map tree and the repeated primitive are dropped");
        assert_eq!(b.buildings, 2);
        let names: Vec<&str> = b.groups.iter().map(|g| g.name).collect();
        assert_eq!(names, ["trees_round_trunk", "trees_round_canopy", "box_props_generic"]);
        let it = b.groups[0].inst[0];
        // tree at map (100, 100), standing on the ground (5 m)
        assert!((it.rows[0][3] - 100.0).abs() < 1e-4 && (it.rows[2][3] - 100.0).abs() < 1e-4);
        assert!((it.rows[1][3] - 5.0).abs() < 1e-3, "datum matched from the trees: {}", it.rows[1][3]);
        // the building part sits on the same datum: base 5 m, roof 15 m, at map (500, 500)
        let v = b.solid[0];
        assert!((v.pos[0] - 500.0).abs() < 1e-4 && (v.pos[2] - 500.0).abs() < 1e-4 && (v.pos[1] - 5.0).abs() < 1e-3);
        assert_eq!(v.color, [0x10, 0x20, 0x30, 255]);
        assert!((b.solid[2].pos[1] - 15.0).abs() < 1e-3);
        assert!((v.anchor - 5.0).abs() < 1e-3);
        // the canopy is tinted with SquadCalc's summer green, the trunk keeps its own colour
        assert_eq!(b.groups[0].inst[0].tint, [1.0; 3]);
        assert_eq!(b.groups[1].inst[0].tint, hex(0x4a7c3f));
        // from above: one crown at the tree, the shed as a 2 x 2 m footprint; the upright wall is not seen
        let pl = plan(&b, None);
        assert_eq!(pl.trees.len(), 1);
        assert!((pl.trees[0][0] - 100.0).abs() < 1e-3 && (pl.trees[0][1] - 100.0).abs() < 1e-3 && pl.trees[0][2] > 0.5);
        let xs = pl.buildings.iter().flatten().map(|p| p[0]);
        assert!((xs.clone().fold(f32::MAX, f32::min) - 499.0).abs() < 1e-3 && (xs.fold(f32::MIN, f32::max) - 501.0).abs() < 1e-3);
        // the oak's mesh is 8 m tall: the generic tree is scaled to it
        let k = b.groups[0].inst[0].rows[1][1];
        assert!((k - 8.0 / sc::generic_tree().height).abs() < 1e-4, "{k}");
        // the shed's unit box spans its bounding box: local (0,0,0) -> bbox min, (1,1,1) -> max
        let m = b.groups[2].inst[0].rows;
        let lo = apply(&m, [0.0; 3]);
        let hi = apply(&m, [1.0; 3]);
        assert!((lo[0] - 499.0).abs() < 1e-3 && (hi[0] - 501.0).abs() < 1e-3 && (hi[1] - lo[1] - 3.0).abs() < 1e-3);
    }

    #[test]
    fn blackcoast_fallbacks_add_missing_buildings_and_plan_footprints() {
        let hs = vec![10.0f32; 16];
        let ground = Ground::new(4600.0, 4600.0, Some((&hs, 4, 4)));
        let corners = [-2300.0, -2127.0, 2300.0, 2473.0];
        let mut b = Built { solid: vec![], solid_idx: vec![], groups: vec![], buildings: 0, trees: 0, ground: None, texture: None, plan: Default::default(), note: None };
        apply_fallbacks("gorodok", &mut b, &ground, corners, &[]);
        assert_eq!(b.buildings, 0);

        apply_fallbacks("blackcoast", &mut b, &ground, corners, &[]);
        assert_eq!(b.buildings, BLACKCOAST_FALLBACKS.len());
        let pl = plan(&b, None);
        assert!(!pl.buildings.is_empty());
        // Verify Monastery (726, 1144), Old Train Yard (-1080, -52), Kalinovka (-507, -604) are covered
        let has_near = |wx: f32, wz: f32| {
            let mx = wx - corners[0];
            let mz = wz - corners[1];
            pl.buildings.iter().flatten().any(|p| (p[0] - mx).abs() < 5.0 && (p[1] - mz).abs() < 5.0)
        };
        assert!(has_near(726.0, 1144.0), "Monastery footprint missing");
        assert!(has_near(-1080.0, -52.0), "Old Train Yard footprint missing");
        assert!(has_near(-507.0, -604.0), "Kalinovka footprint missing");
    }

    #[test]
    fn scenery_outside_playable_border_is_culled() {
        let hs = vec![5.0f32; 16];
        let ground = Ground::new(1000.0, 1000.0, Some((&hs, 4, 4)));
        let corners = [0.0, 0.0, 1000.0, 1000.0];
        // One building inside (500, 500) and one outside (100, 100).
        let mut pb = bytes_f32(&[
            495.0, 5.0, 495.0, 505.0, 5.0, 495.0, 500.0, 12.0, 505.0,
            95.0, 5.0, 95.0, 105.0, 5.0, 95.0, 100.0, 12.0, 105.0,
        ]);
        let idx_off = pb.len();
        pb.extend([0u8, 0, 1, 0, 2, 0]);
        let pj = json!({"parts": [
            {"label": "in_0", "color": 0x102030, "layout": {"positions": {"byteOffset": 0, "byteLength": 36}, "indices": {"byteOffset": idx_off, "byteLength": 6, "bytesPerIndex": 2}}},
            {"label": "out_0", "color": 0x102030, "layout": {"positions": {"byteOffset": 36, "byteLength": 36}, "indices": {"byteOffset": idx_off, "byteLength": 6, "bytesPerIndex": 2}}}
        ]});
        let mut tb = bytes_f32(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 8.0, 0.0]);
        let m_off = tb.len();
        // Tree 1 inside (500, 500), Tree 2 outside (100, 100).
        tb.extend(bytes_f32(&[
            500.0, 5.0, 500.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
            100.0, 5.0, 100.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
        ]));
        let tj = json!({"species": [{
            "label": "SM_Oak_0", "kind": "tree", "instanceCount": 2,
            "layout": {"positions": {"byteOffset": 0, "byteLength": 36}, "matrices": {"byteOffset": m_off, "byteLength": 80}}
        }]});
        let border = [(350.0, 350.0), (650.0, 350.0), (650.0, 650.0), (350.0, 650.0)];
        let full = build(&pj, &pb, &tj, &tb, &ground, corners, &[]);
        let culled = build(&pj, &pb, &tj, &tb, &ground, corners, &border);
        assert_eq!((full.buildings, full.trees), (2, 2));
        assert_eq!((culled.buildings, culled.trees), (1, 1));
    }
}

// ---------------------------------------------------------------- sight blockers (#120)

/// Raise the exposure tool's obstacle surface with the buildings and trees: every building
/// triangle where it stands, every placed structure over its footprint, every tree over the
/// ellipse of its crown, each to its top. Heights match `Surface` (m above the heightmap's lowest
/// point, as `Built` is).
pub fn raise_obstacles(b: &Built, s: &mut squadprob_core::viewshed::Surface) {
    for t in b.solid_idx.chunks_exact(3) {
        let p = |k: u32| b.solid.get(k as usize).map(|v| v.pos);
        if let (Some(a), Some(c), Some(d)) = (p(t[0]), p(t[1]), p(t[2])) {
            s.raise_triangle(a, c, d);
        }
    }
    for g in &b.groups {
        if g.verts.is_empty() {
            continue;
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in &g.verts {
            for d in 0..3 {
                lo[d] = lo[d].min(v.pos[d]);
                hi[d] = hi[d].max(v.pos[d]);
            }
        }
        for i in &g.inst {
            let m = &i.rows;
            let at = |p: [f32; 3]| {
                let f = |r: &[f32; 4]| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3];
                [f(&m[0]), f(&m[1]), f(&m[2])]
            };
            let mut top = f32::MIN;
            for k in 0..8 {
                let c = [if k & 1 == 0 { lo[0] } else { hi[0] }, if k & 2 == 0 { lo[1] } else { hi[1] }, if k & 4 == 0 { lo[2] } else { hi[2] }];
                top = top.max(at(c)[1]);
            }
            let foot = |x: f32, z: f32| {
                let w = at([x, lo[1], z]);
                (w[0], w[2])
            };
            let corners = [foot(lo[0], lo[2]), foot(hi[0], lo[2]), foot(hi[0], hi[2]), foot(lo[0], hi[2])];
            s.raise_footprint(corners, top, !g.building);
        }
    }
}

#[cfg(test)]
mod obstacle_tests {
    use super::*;
    use squadprob_core::viewshed::Surface;

    #[test]
    fn buildings_and_trees_raise_the_surface() {
        let sv = |x: f32, y: f32, z: f32| SVertex { pos: [x, y, z], anchor: 0.0, color: [0; 4] };
        // a flat roof triangle 8 m up around (100, 100)
        let solid = vec![sv(95.0, 8.0, 95.0), sv(105.0, 8.0, 95.0), sv(100.0, 8.0, 105.0)];
        // a 2 m wide, 12 m tall tree shape, placed at (200, 50) scaled x3 across
        let iv = |x: f32, y: f32, z: f32| IVertex { pos: [x, y, z], color: [1.0; 3] };
        let tree = Group {
            name: "tree",
            verts: vec![iv(-1.0, 0.0, -1.0), iv(1.0, 12.0, 1.0)],
            inst: vec![Inst { rows: [[3.0, 0.0, 0.0, 200.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 3.0, 50.0]], anchor: 0.0, tint: [1.0; 3] }],
            building: false,
        };
        let b = Built { solid, solid_idx: vec![0, 1, 2], groups: vec![tree], buildings: 1, trees: 1, ground: None, texture: None, plan: Default::default(), note: None };
        let mut s = Surface::new(400.0, 400.0, None, 2.0);
        raise_obstacles(&b, &mut s);
        assert_eq!(s.top_at(100.0, 98.0), 8.0);
        assert_eq!(s.top_at(150.0, 150.0), 0.0);
        assert_eq!(s.top_at(200.0, 50.0), 12.0);
        assert_eq!(s.top_at(202.0, 50.0), 12.0, "crown is 6 m across");
        assert_eq!(s.top_at(210.0, 50.0), 0.0);
        assert_eq!(s.ground_at(200.0, 50.0), 0.0);
    }
}
