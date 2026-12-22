//! Background loading of map data: the catalog (maps, layers, units), thumbnails, and everything a
//! match needs (minimap, heightmap, terrain classification, world grid).

use crate::net::Remote;
use parking_lot::{Mutex, RwLock};
use squadprob_core::data::{decode_heights, IndexEntry, Layer, Units, VariantMeta};
use squadprob_core::grid::Grid;
use squadprob_core::rules::Config;
use squadprob_core::terrain;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// A value being produced on another thread.
pub struct Job<T> {
    rx: crossbeam_channel::Receiver<Result<T, String>>,
    done: Option<Result<T, String>>,
}

impl<T: Send + 'static> Job<T> {
    pub fn spawn(name: &str, ctx: &egui::Context, f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Job<T> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let r = f();
                let _ = tx.send(r);
                ctx.request_repaint();
            })
            .expect("spawn loader");
        Job { rx, done: None }
    }
    pub fn poll(&mut self) -> Option<&Result<T, String>> {
        if self.done.is_none() {
            if let Ok(r) = self.rx.try_recv() {
                self.done = Some(r);
            }
        }
        self.done.as_ref()
    }
    pub fn take(&mut self) -> Option<Result<T, String>> {
        self.poll();
        self.done.take()
    }
}

pub struct Catalog {
    pub maps: Vec<IndexEntry>,
    pub units: Arc<Units>,
}

pub fn load_catalog(remote: &Remote) -> Result<Catalog, String> {
    let idx = remote.data("index.json", false)?;
    let maps: Vec<IndexEntry> = serde_json::from_slice(&idx).map_err(|e| format!("index.json: {e}"))?;
    let units: Units = remote
        .data("units.json", false)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    Ok(Catalog { maps, units: Arc::new(units) })
}

/// `cached` takes the copy on disk when there is one, without asking the server for a newer one.
pub fn load_layer(remote: &Remote, raw: &str, cached: bool) -> Result<Layer, String> {
    let b = remote.data(&format!("layers/{raw}.json"), cached)?;
    let mut layer: Layer = serde_json::from_slice(&b).map_err(|e| format!("layer {raw}: {e}"))?;
    layer.name_points_apart();
    Ok(layer)
}

fn decode_image(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    image::load_from_memory(bytes).map_err(|e| format!("image: {e}"))
}

/// Thumbnails, loaded a few at a time on background threads and cached on disk.
pub struct Thumbs {
    remote: Arc<RwLock<Remote>>,
    queue: Arc<Mutex<VecDeque<String>>>,
    ready: Arc<Mutex<HashMap<String, Option<(egui::ColorImage, f32, f32)>>>>,
    extents: HashMap<String, (f32, f32)>,
    textures: HashMap<String, egui::TextureHandle>,
    requested: std::collections::HashSet<String>,
    started: bool,
}

pub const THUMB: u32 = 192;

impl Thumbs {
    pub fn new(remote: Arc<RwLock<Remote>>) -> Thumbs {
        Thumbs {
            remote,
            queue: Arc::default(),
            ready: Arc::default(),
            extents: HashMap::new(),
            textures: HashMap::new(),
            requested: Default::default(),
            started: false,
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.started = true;
        for i in 0..2 {
            let (q, ready, remote, ctx) = (self.queue.clone(), self.ready.clone(), self.remote.clone(), ctx.clone());
            std::thread::Builder::new()
                .name(format!("thumbs-{i}"))
                .spawn(move || loop {
                    let next = q.lock().pop_front();
                    let Some(vid) = next else {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        continue;
                    };
                    let r = remote.read().clone();
                    let img = make_thumb(&r, &vid);
                    ready.lock().insert(vid, img);
                    ctx.request_repaint();
                })
                .expect("spawn thumbs");
        }
    }

    /// Texture for a variant's thumbnail, requesting it if needed.
    pub fn get(&mut self, ctx: &egui::Context, variant: &str) -> Option<egui::TextureId> {
        if let Some(t) = self.textures.get(variant) {
            return Some(t.id());
        }
        if !self.started {
            self.start(ctx);
        }
        if let Some(img) = self.ready.lock().remove(variant) {
            if let Some((img, w, h)) = img {
                self.extents.insert(variant.to_string(), (w, h));
                let t = ctx.load_texture(format!("thumb-{variant}"), img, egui::TextureOptions::LINEAR);
                let id = t.id();
                self.textures.insert(variant.to_string(), t);
                return Some(id);
            }
            return None;
        }
        if self.requested.insert(variant.to_string()) {
            self.queue.lock().push_back(variant.to_string());
        }
        None
    }

    /// Variant size in metres, known once its thumbnail is loaded.
    pub fn extent(&self, variant: &str) -> Option<(f32, f32)> {
        self.extents.get(variant).copied()
    }
}

fn make_thumb(remote: &Remote, vid: &str) -> Option<(egui::ColorImage, f32, f32)> {
    let cache = remote.cache_dir.join("thumbs").join(format!("{vid}.png"));
    let meta: VariantMeta = serde_json::from_slice(&remote.data(&format!("variants/{vid}/meta.json"), true).ok()?).ok()?;
    let img = match std::fs::read(&cache).ok().and_then(|b| image::load_from_memory(&b).ok()) {
        Some(i) => i,
        None => {
            let f = meta.image.clone()?.file;
            let full = decode_image(&remote.data(&format!("variants/{vid}/{f}"), true).ok()?).ok()?;
            let t = full.resize_exact(THUMB, THUMB, image::imageops::FilterType::Triangle);
            let _ = std::fs::create_dir_all(cache.parent()?);
            let _ = t.save(&cache);
            t
        }
    };
    let mut rgba = img.to_rgba8();
    crate::tone::brighten(&mut rgba);
    Some((egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()), meta.width, meta.height))
}

/// Everything a match needs, built off the UI thread.
pub struct MatchData {
    pub meta: VariantMeta,
    pub layer: Arc<Layer>,
    pub minimap: Option<egui::ColorImage>,
    pub grid: Arc<Grid>,
    pub terrain: Arc<terrain::TerrainMap>,
    /// The road network (#95); no lines when the homeserver has none for this map.
    pub roads: Arc<squadprob_core::roads::Roads>,
    pub has_heights: bool,
    /// Shaded elevation overlay (SquadMC-style colour ramp) from the heightmap.
    pub elevation: Option<egui::ColorImage>,
    /// Topographic contour lines from the same heightmap.
    pub contours: Option<egui::ColorImage>,
    /// Heights in metres, row-major, with the heightmap's pixel size.
    pub heights: Option<(Vec<f32>, usize, usize)>,
    /// Exposure grid from the homeserver (0..255 per cell) and its side length.
    pub exposure: Option<(Vec<u8>, usize)>,
    /// Terrain or travel grids came precomputed from the homeserver.
    pub precomputed: bool,
    pub prep_ms: u128,
}

impl MatchData {
    /// Ground height (m) at a map point, sampled from the heightmap. None without one.
    pub fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        let (v, w, h) = self.heights.as_ref()?;
        let px = ((x / self.meta.width) * *w as f32).clamp(0.0, (*w - 1) as f32) as usize;
        let py = ((y / self.meta.height) * *h as f32).clamp(0.0, (*h - 1) as f32) as usize;
        v.get(py * w + px).copied()
    }
}

pub fn load_match(remote: &Remote, layer_raw: &str, cfg: &Config) -> Result<MatchData, String> {
    let t0 = std::time::Instant::now();
    let layer = load_layer(remote, layer_raw, false)?;
    let vid = layer.variant.clone();
    let meta: VariantMeta = serde_json::from_slice(&remote.data(&format!("variants/{vid}/meta.json"), false)?)
        .map_err(|e| format!("meta {vid}: {e}"))?;
    let img = match &meta.image {
        Some(f) => remote.data(&format!("variants/{vid}/{}", f.file), true).ok().and_then(|b| decode_image(&b).ok()),
        None => None,
    };
    let heights = match &meta.heightmap {
        Some(h) => remote
            .data(&format!("variants/{vid}/{}", h.file), true)
            .ok()
            .and_then(|b| decode_heights(&b, h.w, h.h))
            .map(|v| (v, h.w, h.h)),
        None => None,
    };
    let hs = heights.as_ref().map(|(v, w, h)| (v.as_slice(), *w, *h));
    // the homeserver's precomputed grids, when it has them (same classification code, done once there)
    let mut pre = crate::feeds::Precomputed::load(remote, &vid, layer_raw);
    let precomputed = pre.terrain.is_some();
    let terr = match (pre.terrain.take(), &img) {
        (Some(t), _) => t,
        (None, Some(i)) => {
            let small = i.resize_exact(terrain::RES as u32, terrain::RES as u32, image::imageops::FilterType::Triangle).to_rgb8();
            terrain::classify(small.as_raw(), hs)
        }
        (None, None) => terrain::TerrainMap::empty(),
    };
    let mut grid = Grid::build(&meta, hs, &terr, &layer.border, cfg);
    let roads = pre.roads.take();
    if let Some(r) = &roads {
        grid.apply_roads(r, cfg);
    }
    let seeded = pre.seed(&grid);
    let minimap = img.map(|i| {
        let i = if i.width() > 4096 { i.resize(4096, 4096, image::imageops::FilterType::Triangle) } else { i };
        let mut rgba = i.to_rgba8();
        crate::tone::brighten(&mut rgba);
        egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw())
    });
    Ok(MatchData {
        meta,
        layer: Arc::new(layer),
        minimap,
        grid: Arc::new(grid),
        terrain: Arc::new(terr),
        roads: Arc::new(roads.unwrap_or_default()),
        elevation: heights.as_ref().map(|(v, w, h)| elevation_image(v, *w, *h)),
        contours: heights.as_ref().map(|(v, w, h)| contour_image(v, *w, *h)),
        has_heights: heights.is_some(),
        heights: heights.clone(),
        exposure: pre.exposure.take(),
        precomputed: precomputed || seeded > 0,
        prep_ms: t0.elapsed().as_millis(),
    })
}

/// Colour ramp from the lowest to the highest point, as in SquadMC: deep blue,
/// green lowlands, tan hills, pale peaks.
const ELEV_RAMP: [(f32, [f32; 3]); 5] = [
    (0.0, [29.0, 59.0, 107.0]),
    (0.25, [47.0, 125.0, 91.0]),
    (0.5, [127.0, 181.0, 74.0]),
    (0.75, [201.0, 162.0, 74.0]),
    (1.0, [244.0, 241.0, 232.0]),
];

fn ramp(t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    for w in ELEV_RAMP.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = (t - t0) / (t1 - t0);
            return [0, 1, 2].map(|k| c0[k] + (c1[k] - c0[k]) * f);
        }
    }
    ELEV_RAMP[4].1
}

/// Heightmap to an RGBA overlay: the colour ramp, lit from the north-west so slopes read.
fn elevation_image(h: &[f32], w: usize, hh: usize) -> egui::ColorImage {
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for &v in h.iter().take(w * hh) {
        if v.is_finite() {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    let span = (hi - lo).max(1.0);
    let at = |x: usize, y: usize| h[y.min(hh - 1) * w + x.min(w - 1)];
    let mut px = Vec::with_capacity(w * hh * 4);
    for y in 0..hh {
        for x in 0..w {
            let v = at(x, y);
            let (xl, xr) = (x.saturating_sub(1), (x + 1).min(w - 1));
            let (yu, yd) = (y.saturating_sub(1), (y + 1).min(hh - 1));
            // slope toward the light (north-west) gives a brighter face
            let dzdx = (at(xr, y) - at(xl, y)) * 0.5;
            let dzdy = (at(x, yd) - at(x, yu)) * 0.5;
            let shade = (0.6 + 0.4 * ((dzdx + dzdy) * 0.5).clamp(-1.0, 1.0)).clamp(0.4, 1.0);
            let c = ramp((v - lo) / span);
            px.extend_from_slice(&[(c[0] * shade) as u8, (c[1] * shade) as u8, (c[2] * shade) as u8, 150]);
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([w, hh], &px)
}

/// Contour lines every `step` metres: a pixel is on a line where its height band differs from its right or lower neighbour.
fn contour_image(h: &[f32], w: usize, hh: usize) -> egui::ColorImage {
    // Marching squares on a lightly smoothed copy, with the crossings interpolated along each cell edge,
    // so the lines are smooth rather than stepped. Index lines every 5th level are darker and heavier.
    let mut lo = f32::MAX;
    let mut hi = f32::MIN;
    for &v in h.iter().take(w * hh) {
        if v.is_finite() {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    let mut px = vec![0u8; w * hh * 4];
    if w < 2 || hh < 2 || !lo.is_finite() || hi <= lo {
        return egui::ColorImage::from_rgba_premultiplied([w, hh], &px);
    }
    // smoothing: one 3x3 box blur
    let mut sm = vec![0f32; w * hh];
    for y in 0..hh {
        for x in 0..w {
            let (mut acc, mut n) = (0f32, 0f32);
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                    if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < hh {
                        acc += h[yy as usize * w + xx as usize];
                        n += 1.0;
                    }
                }
            }
            sm[y * w + x] = acc / n;
        }
    }
    // about 14 lines across the range, on a round interval
    let raw = ((hi - lo) / 14.0).max(1.0);
    let step = [1.0, 2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 100.0].into_iter().find(|s| *s >= raw).unwrap_or(100.0);
    let first = (lo / step).ceil() as i64;
    let last = (hi / step).floor() as i64;
    let draw = |px: &mut [u8], x: f32, y: f32, col: [u8; 4]| {
        let (xi, yi) = (x.round() as i64, y.round() as i64);
        if xi >= 0 && yi >= 0 && (xi as usize) < w && (yi as usize) < hh {
            let i = (yi as usize * w + xi as usize) * 4;
            // premultiplied colour
            let a = col[3] as u16;
            for k in 0..3 {
                px[i + k] = ((col[k] as u16 * a) / 255) as u8;
            }
            px[i + 3] = col[3];
        }
    };
    for lvl in first..=last {
        let v = lvl as f32 * step;
        let index = lvl.rem_euclid(5) == 0;
        let col = if index { [120, 92, 52, 235] } else { [170, 140, 96, 150] };
        for y in 0..hh - 1 {
            for x in 0..w - 1 {
                // corners: a top-left, b top-right, c bottom-right, d bottom-left
                let a = sm[y * w + x];
                let b = sm[y * w + x + 1];
                let c = sm[(y + 1) * w + x + 1];
                let d = sm[(y + 1) * w + x];
                let code = ((a >= v) as u8) | (((b >= v) as u8) << 1) | (((c >= v) as u8) << 2) | (((d >= v) as u8) << 3);
                if code == 0 || code == 15 {
                    continue;
                }
                let (fx, fy) = (x as f32, y as f32);
                // crossing points on the four edges, interpolated
                let t = |p: f32, q: f32| if (q - p).abs() < 1e-6 { 0.5 } else { ((v - p) / (q - p)).clamp(0.0, 1.0) };
                let top = (fx + t(a, b), fy);
                let right = (fx + 1.0, fy + t(b, c));
                let bottom = (fx + t(d, c), fy + 1.0);
                let left = (fx, fy + t(a, d));
                let segs: &[((f32, f32), (f32, f32))] = match code {
                    1 | 14 => &[(left, top)],
                    2 | 13 => &[(top, right)],
                    3 | 12 => &[(left, right)],
                    4 | 11 => &[(right, bottom)],
                    6 | 9 => &[(top, bottom)],
                    7 | 8 => &[(bottom, left)],
                    5 => &[(left, top), (right, bottom)],
                    10 => &[(top, right), (bottom, left)],
                    _ => &[],
                };
                for &((x0, y0), (x1, y1)) in segs {
                    let n = ((x1 - x0).abs().max((y1 - y0).abs()).ceil() as usize).max(1);
                    for k in 0..=n {
                        let f = k as f32 / n as f32;
                        draw(&mut px, x0 + (x1 - x0) * f, y0 + (y1 - y0) * f, col);
                    }
                }
            }
        }
    }
    egui::ColorImage::from_rgba_premultiplied([w, hh], &px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevation_runs_low_to_high() {
        // 3x2 heightmap: one low corner, one high corner
        let h = [0.0, 50.0, 100.0, 10.0, 60.0, 100.0];
        let img = elevation_image(&h, 3, 2);
        assert_eq!(img.width(), 3);
        assert_eq!(img.height(), 2);
        let low = img.as_raw()[0..3].to_vec();
        let high = img.as_raw()[8..11].to_vec();
        // low is dark blue-ish, high is pale
        assert!(low[2] > low[0]);
        // ColorImage stores premultiplied alpha (150/255), so compare against the low end
        assert!(high[0] > low[0] && high[0] > 120);
    }
}
