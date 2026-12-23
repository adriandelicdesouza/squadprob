//! Grids that the homeserver computes once per map variant and layer (`squadprob-precompute`), and the
//! file formats the app reads them back from. The app falls back to computing terrain itself when a
//! file is missing or was built with different settings.
//!
//! Under `/data/precomputed/`:
//!   variants/<variant>/manifest.json   [`VariantManifest`]
//!   variants/<variant>/terrain.bin     water then cover, `res * res` bytes each ([`encode_terrain`])
//!   variants/<variant>/exposure.bin    u8 per cell: how visible a spot is from the ground around it
//!   variants/<variant>/roads.json      the road network ([`crate::roads::Roads::encode`]), if known
//!   layers/<raw>.json                  [`LayerManifest`]
//!   layers/<raw>/main_t<team>_inf.u16  travel distance from a main, u16 little-endian, `scale` m per unit

use crate::terrain::TerrainMap;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

pub const FORMAT: u32 = 1;
/// How infantry move over the grid, as the travel grids were built. Raise it whenever `Grid::build` or
/// `apply_roads` changes a walking speed, or the settings they use change: the homeserver then builds
/// its travel grids again, and until it has, the app works them out itself.
/// 2: ground at the slope limit is blocked, and the limit went from 1.0 to 0.85 (#211).
pub const MOVEMENT: u32 = 2;
/// Travel distances are stored as metres / TRAVEL_SCALE; u16::MAX means unreachable.
pub const TRAVEL_SCALE: f32 = 2.0;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileGrid {
    pub file: String,
    pub res: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExposureInfo {
    pub file: String,
    pub res: usize,
    pub range_m: f32,
    pub observer_spacing_m: f32,
    pub eye_m: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VariantManifest {
    pub format: u32,
    pub variant: String,
    pub built: i64,
    /// What the terrain was classified from (minimap + heightmap file names and sizes).
    pub inputs: String,
    #[serde(default)]
    pub terrain: Option<FileGrid>,
    #[serde(default)]
    pub exposure: Option<ExposureInfo>,
    /// Road file name, and what it was made from (detector version and playable borders).
    #[serde(default)]
    pub roads: Option<String>,
    #[serde(default)]
    pub roads_inputs: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TravelFile {
    pub team: u8,
    pub mode: String,
    pub x: f32,
    pub y: f32,
    pub file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LayerManifest {
    pub format: u32,
    pub layer: String,
    pub variant: String,
    pub built: i64,
    pub w: usize,
    pub h: usize,
    pub cell: f32,
    pub scale: f32,
    /// The travel grids know the variant's roads (#95).
    #[serde(default)]
    pub roads: bool,
    /// The [`MOVEMENT`] the travel grids were built with; 0 in files from before it was written down.
    #[serde(default)]
    pub movement: u32,
    pub travel: Vec<TravelFile>,
}

pub fn encode_terrain(t: &TerrainMap) -> Vec<u8> {
    let mut out = Vec::with_capacity(t.water.len() * 2);
    out.extend_from_slice(&t.water);
    out.extend_from_slice(&t.cover);
    out
}

pub fn decode_terrain(b: &[u8], res: usize) -> Option<TerrainMap> {
    let n = res * res;
    if res == 0 || b.len() != 2 * n {
        return None;
    }
    Some(TerrainMap { res, water: b[..n].to_vec(), cover: b[n..].to_vec() })
}

pub fn encode_travel(d: &[f32]) -> Vec<u8> {
    d.iter()
        .flat_map(|&v| {
            let q = if v.is_finite() { (v / TRAVEL_SCALE).round().min(u16::MAX as f32 - 1.0) as u16 } else { u16::MAX };
            q.to_le_bytes()
        })
        .collect()
}

pub fn decode_travel(b: &[u8], n: usize) -> Option<Vec<f32>> {
    if b.len() != n * 2 {
        return None;
    }
    Some(
        b.chunks_exact(2)
            .map(|c| match u16::from_le_bytes([c[0], c[1]]) {
                u16::MAX => f32::INFINITY,
                q => q as f32 * TRAVEL_SCALE,
            })
            .collect(),
    )
}

/// Settings for [`exposure`].
#[derive(Debug, Clone, Copy)]
pub struct ExposureParams {
    pub res: usize,
    pub range_m: f32,
    pub observer_spacing_m: f32,
    pub eye_m: f32,
    pub target_m: f32,
}

impl Default for ExposureParams {
    fn default() -> Self {
        ExposureParams { res: 256, range_m: 800.0, observer_spacing_m: 75.0, eye_m: 1.8, target_m: 1.0 }
    }
}

/// How exposed each spot is: the share of ground observers within `range_m` (on a regular lattice,
/// eyes `eye_m` above the ground) with line of sight to a standing target there. Terrain blocks
/// sight; forest and buildings along the line thin it out. Deep water holds no observers.
/// Returns `res * res` bytes (0 hidden .. 255 seen from everywhere in range), row-major, y south.
pub fn exposure(width_m: f32, height_m: f32, heights: (&[f32], usize, usize), terrain: &TerrainMap, p: ExposureParams) -> Vec<u8> {
    let (raw, hw, hh) = heights;
    // heightmaps carry pixel noise (JPEG-sourced ones especially); a couple of box blurs keep single
    // bad pixels from blocking sight, and a small clearance lets rays graze the ground
    let hs = box_blur(&box_blur(raw, hw, hh), hw, hh);
    let hs = hs.as_slice();
    const CLEARANCE: f32 = 0.5;
    let res = p.res.max(2);
    let cw = width_m / res as f32;
    let ch = height_m / res as f32;
    let h_at = |x: f32, y: f32| -> f32 {
        let u = ((x / width_m) * hw as f32).clamp(0.0, hw as f32 - 1.0) as usize;
        let v = ((y / height_m) * hh as f32).clamp(0.0, hh as f32 - 1.0) as usize;
        hs[v * hw + u]
    };
    let cover_at = |x: f32, y: f32| terrain.at(x / width_m, y / height_m);
    let mut observers = Vec::new();
    let sx = (p.observer_spacing_m / cw).max(1.0);
    let sy = (p.observer_spacing_m / ch).max(1.0);
    let mut oy = sy * 0.5;
    while oy < res as f32 {
        let mut ox = sx * 0.5;
        while ox < res as f32 {
            let (x, y) = (ox * cw, oy * ch);
            if cover_at(x, y).0 != crate::terrain::WATER_DEEP {
                observers.push((x, y, h_at(x, y) + p.eye_m));
            }
            ox += sx;
        }
        oy += sy;
    }
    let step = cw.min(ch) * 0.5;
    // the ground under the target itself (one cell or heightmap pixel) can't hide it
    let near = cw.max(ch).max(width_m / hw as f32).max(height_m / hh as f32);
    let r2 = p.range_m * p.range_m;
    (0..res * res)
        .into_par_iter()
        .map(|c| {
            let tx = ((c % res) as f32 + 0.5) * cw;
            let ty = ((c / res) as f32 + 0.5) * ch;
            let tz = h_at(tx, ty) + p.target_m;
            let (mut seen, mut n) = (0f32, 0u32);
            for &(ox, oy, oz) in &observers {
                let (dx, dy) = (tx - ox, ty - oy);
                let d2 = dx * dx + dy * dy;
                if d2 > r2 {
                    continue;
                }
                n += 1;
                let d = d2.sqrt();
                let steps = (d / step) as usize;
                let mut trans = 1f32;
                for k in 1..steps {
                    let f = k as f32 / steps as f32;
                    if d * (1.0 - f) < near {
                        break;
                    }
                    let (x, y) = (ox + dx * f, oy + dy * f);
                    let line = oz + (tz - oz) * f;
                    if h_at(x, y) > line + CLEARANCE {
                        trans = 0.0;
                        break;
                    }
                    // cover near either end doesn't hide (you see out of a treeline, and into the one you're beside)
                    let from_end = (d * f).min(d * (1.0 - f));
                    if from_end > 30.0 {
                        match cover_at(x, y).1 {
                            crate::terrain::COVER_FOREST => trans *= 0.93f32.powf(step / 10.0),
                            crate::terrain::COVER_URBAN => trans *= 0.88f32.powf(step / 10.0),
                            _ => {}
                        }
                        if trans < 0.02 {
                            trans = 0.0;
                            break;
                        }
                    }
                }
                seen += trans;
            }
            if n == 0 {
                0
            } else {
                ((seen / n as f32) * 255.0).round().clamp(0.0, 255.0) as u8
            }
        })
        .collect()
}

fn box_blur(h: &[f32], w: usize, hh: usize) -> Vec<f32> {
    let mut out = vec![0f32; h.len()];
    for j in 0..hh {
        for i in 0..w {
            let (mut s, mut n) = (0f32, 0f32);
            for dj in -1i32..=1 {
                for di in -1i32..=1 {
                    let (x, y) = (i as i32 + di, j as i32 + dj);
                    if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < hh {
                        s += h[y as usize * w + x as usize];
                        n += 1.0;
                    }
                }
            }
            out[j * w + i] = s / n;
        }
    }
    out
}

/// Sample an exposure grid at a map point (0..1 exposure).
pub fn exposure_at(grid: &[u8], res: usize, width_m: f32, height_m: f32, x: f32, y: f32) -> f32 {
    if res == 0 || grid.len() != res * res {
        return 0.0;
    }
    let i = ((x / width_m * res as f32) as isize).clamp(0, res as isize - 1) as usize;
    let j = ((y / height_m * res as f32) as isize).clamp(0, res as isize - 1) as usize;
    grid[j * res + i] as f32 / 255.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::{COVER_FOREST, RES};

    /// These settings are baked into the homeserver's travel grids. When this fails because one of
    /// them changed on purpose, raise [`MOVEMENT`] and update the values here.
    #[test]
    fn walking_settings_match_the_movement_version() {
        let c = crate::rules::Config::default();
        assert_eq!((MOVEMENT, c.slope_limit, c.water_factor, c.forest_factor), (2, 0.85, 0.35, 0.85));
    }

    #[test]
    fn travel_roundtrip() {
        let d = vec![0.0, 3.0, 1000.4, f32::INFINITY, 1.0e9];
        let back = decode_travel(&encode_travel(&d), d.len()).unwrap();
        assert_eq!(back[0], 0.0);
        assert_eq!(back[1], 4.0); // 3 m rounds to the 2 m step
        assert!((back[2] - 1000.0).abs() <= TRAVEL_SCALE);
        assert!(back[3].is_infinite());
        assert!(back[4].is_finite());
    }

    #[test]
    fn terrain_roundtrip() {
        let mut t = TerrainMap::empty();
        t.water[5] = 2;
        t.cover[7] = 1;
        let b = encode_terrain(&t);
        let back = decode_terrain(&b, RES).unwrap();
        assert_eq!(back.water, t.water);
        assert_eq!(back.cover, t.cover);
        assert!(decode_terrain(&b[1..], RES).is_none());
    }

    #[test]
    fn ridge_hides_the_far_side() {
        // flat 2 km map with a sharp 40 m north-south ridge down the middle
        let (hw, hh) = (64usize, 64usize);
        let mut hs = vec![0f32; hw * hh];
        for j in 0..hh {
            for (i, z) in [(30, 10.0), (31, 25.0), (32, 40.0), (33, 25.0), (34, 10.0)] {
                hs[j * hw + i] = z;
            }
        }
        let t = TerrainMap::empty();
        let p = ExposureParams { res: 64, range_m: 2000.0, observer_spacing_m: 125.0, ..Default::default() };
        let e = exposure(2000.0, 2000.0, (&hs, hw, hh), &t, p);
        let at = |x: f32, y: f32| exposure_at(&e, 64, 2000.0, 2000.0, x, y);
        // the crest is seen from both sides; a spot at the foot of the ridge only from its own side
        assert!(at(1015.0, 1000.0) > at(880.0, 1000.0) + 0.15, "ridge {}", at(1015.0, 1000.0));
        assert!(at(880.0, 1000.0) < 0.6, "foot {}", at(880.0, 1000.0));
        assert!(at(880.0, 1000.0) > 0.3);
    }

    #[test]
    fn forest_thins_sight() {
        let hs = vec![0f32; 16 * 16];
        let open = TerrainMap::empty();
        let mut forest = TerrainMap::empty();
        forest.cover.iter_mut().for_each(|c| *c = COVER_FOREST);
        let p = ExposureParams { res: 16, range_m: 600.0, observer_spacing_m: 100.0, ..Default::default() };
        let a = exposure(1600.0, 1600.0, (&hs, 16, 16), &open, p);
        let b = exposure(1600.0, 1600.0, (&hs, 16, 16), &forest, p);
        let mid = 8 * 16 + 8;
        assert_eq!(a[mid], 255);
        assert!(b[mid] < 100, "forest {}", b[mid]);
    }
}
