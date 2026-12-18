//! Terrain read off the minimap image and heightmap: water (with depth from the heightmap) and
//! ground cover (open, forest, built-up). Ported from v1's water.ts. Hand paint (later) overrides it.

pub const RES: usize = 512;

pub const WATER_NONE: u8 = 0;
pub const WATER_SHALLOW: u8 = 1;
pub const WATER_DEEP: u8 = 2;

pub const COVER_OPEN: u8 = 0;
pub const COVER_FOREST: u8 = 1;
pub const COVER_URBAN: u8 = 2;
pub const COVER_WATER: u8 = 3;

/// Water deeper than this (metres) is no-go for infantry.
pub const DEEP_M: f32 = 3.0;

#[derive(Debug, Clone)]
pub struct TerrainMap {
    pub res: usize,
    pub water: Vec<u8>,
    pub cover: Vec<u8>,
}

impl TerrainMap {
    pub fn empty() -> Self {
        TerrainMap { res: RES, water: vec![0; RES * RES], cover: vec![0; RES * RES] }
    }
    /// Sample by fractional map position (0..1, 0..1).
    pub fn at(&self, u: f32, v: f32) -> (u8, u8) {
        let i = ((u * self.res as f32) as isize).clamp(0, self.res as isize - 1) as usize;
        let j = ((v * self.res as f32) as isize).clamp(0, self.res as isize - 1) as usize;
        let k = j * self.res + i;
        (self.water[k], self.cover[k])
    }
}

/// `rgb` is a RES x RES RGB8 image of the minimap. `heights` is the variant heightmap (hw x hh), if any.
pub fn classify(rgb: &[u8], heights: Option<(&[f32], usize, usize)>) -> TerrainMap {
    let n = RES * RES;
    assert!(rgb.len() >= n * 3, "minimap sample must be {RES}x{RES} RGB");
    let px = |i: usize| (rgb[i * 3] as i32, rgb[i * 3 + 1] as i32, rgb[i * 3 + 2] as i32);
    let mut lum = vec![0f32; n];
    let mut wet = vec![0u8; n];
    for i in 0..n {
        let (r, g, b) = px(i);
        lum[i] = (r + g + b) as f32 / 3.0;
        if b - r >= 8 && b >= g - 8 && lum[i] < 170.0 {
            wet[i] = 1;
        }
    }
    let mut water = window_count(&wet, 1, 5);
    let count = water.iter().filter(|w| **w != 0).count();
    let mut out_water = vec![WATER_NONE; n];
    if count >= (n as f32 * 0.003) as usize {
        let mut deep = vec![0u8; n];
        match heights {
            Some((h, hw, hh)) if hw > 0 && hh > 0 && h.len() >= hw * hh => {
                let h_at = |i: usize| {
                    let u = (((i % RES) as f32 + 0.5) * (hw as f32 / RES as f32)) as usize;
                    let v = (((i / RES) as f32 + 0.5) * (hh as f32 / RES as f32)) as usize;
                    h[v.min(hh - 1) * hw + u.min(hw - 1)]
                };
                // the water surface sits at the top of the heights under water pixels
                let mut hs: Vec<f32> = (0..n).filter(|&i| water[i] != 0).map(h_at).collect();
                hs.sort_by(|a, b| a.total_cmp(b));
                let level = hs[((hs.len() - 1) as f32 * 0.97) as usize];
                for i in 0..n {
                    if water[i] == 0 {
                        continue;
                    }
                    let depth = level - h_at(i);
                    if depth < -1.5 {
                        water[i] = 0; // blue-ish but above the waterline
                    } else if depth > DEEP_M {
                        deep[i] = 1;
                    }
                }
            }
            _ => {
                // no heightmap: much darker than the usual water tone is deep
                let mut hist = [0u32; 64];
                for i in 0..n {
                    if water[i] != 0 {
                        hist[((lum[i] as usize) >> 2).min(63)] += 1;
                    }
                }
                let mode = (0..64).max_by_key(|&k| hist[k]).unwrap_or(0);
                let cut = (mode as f32 * 4.0 + 2.0) * 0.72;
                for i in 0..n {
                    if water[i] != 0 && lum[i] < cut {
                        deep[i] = 1;
                    }
                }
            }
        }
        let deep = window_count(&deep, 1, 5);
        for i in 0..n {
            if water[i] != 0 {
                out_water[i] = if deep[i] != 0 { WATER_DEEP } else { WATER_SHALLOW };
            }
        }
    }

    let mut forest = vec![0u8; n];
    let mut urban = vec![0u8; n];
    for y in 0..RES {
        for x in 0..RES {
            let i = y * RES + x;
            let (r, g, b) = px(i);
            let sat = r.max(g).max(b) - r.min(g).min(b);
            let (mut mn, mut mx) = (255f32, 0f32);
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let yy = (y as i32 + dy).clamp(0, RES as i32 - 1) as usize;
                    let xx = (x as i32 + dx).clamp(0, RES as i32 - 1) as usize;
                    let v = lum[yy * RES + xx];
                    mn = mn.min(v);
                    mx = mx.max(v);
                }
            }
            let tex = mx - mn;
            if g >= r - 4 && g >= b + 4 && lum[i] < 110.0 && sat > 12 {
                forest[i] = 1;
            } else if sat < 22 && (tex > 28.0 || lum[i] > 165.0) {
                urban[i] = 1;
            }
        }
    }
    let f2 = window_count(&forest, 2, 13);
    let u2 = window_count(&urban, 2, 16);
    let cover = (0..n)
        .map(|i| {
            if out_water[i] != WATER_NONE {
                COVER_WATER
            } else if u2[i] != 0 {
                COVER_URBAN
            } else if f2[i] != 0 {
                COVER_FOREST
            } else {
                COVER_OPEN
            }
        })
        .collect();
    TerrainMap { res: RES, water: out_water, cover }
}

/// Keeps a pixel set when at least `k` pixels of its (2r+1)^2 window are set.
fn window_count(src: &[u8], r: i32, k: u32) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    for y in 0..RES as i32 {
        for x in 0..RES as i32 {
            let mut s = 0u32;
            for dy in -r..=r {
                let yy = (y + dy).clamp(0, RES as i32 - 1) as usize;
                for dx in -r..=r {
                    let xx = (x + dx).clamp(0, RES as i32 - 1) as usize;
                    s += (src[yy * RES + xx] != 0) as u32;
                }
            }
            out[y as usize * RES + x as usize] = (s >= k) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_blue_lake_and_dark_forest() {
        let mut rgb = vec![0u8; RES * RES * 3];
        for y in 0..RES {
            for x in 0..RES {
                let i = (y * RES + x) * 3;
                let (r, g, b) = if x < 100 {
                    (60, 90, 140) // water
                } else if x > 400 {
                    (50, 80, 40) // forest
                } else {
                    (150, 140, 110) // fields
                };
                rgb[i] = r;
                rgb[i + 1] = g;
                rgb[i + 2] = b;
            }
        }
        let t = classify(&rgb, None);
        assert_ne!(t.water[200 * RES + 50], WATER_NONE);
        assert_eq!(t.water[200 * RES + 250], WATER_NONE);
        assert_eq!(t.cover[200 * RES + 450], COVER_FOREST);
        assert_eq!(t.cover[200 * RES + 250], COVER_OPEN);
    }
}
