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
    pub minimap: Option<Arc<egui::ColorImage>>,
    /// The map picture as it came, before `tone` lifts it; the redrawn map reads its colours.
    pub picture: Option<Arc<image::RgbaImage>>,
    pub grid: Arc<Grid>,
    /// Water and ground cover read off the picture.
    pub terrain: Arc<terrain::TerrainMap>,
    /// The road network (#95); no lines when the homeserver has none for this map.
    pub roads: Arc<squadprob_core::roads::Roads>,
    pub has_heights: bool,
    /// Heights in metres, row-major, with the heightmap's pixel size.
    pub heights: Option<(Vec<f32>, usize, usize)>,
    /// Exposure grid from the homeserver (0..255 per cell) and its side length.
    pub exposure: Option<(Vec<u8>, usize)>,
    /// Terrain or travel grids came precomputed from the homeserver.
    pub precomputed: bool,
    pub prep_ms: u128,
}

impl MatchData {
    /// Ground height (m) at a map point, read between the heightmap's values, which stand for the middle of
    /// their pixels. Taking the nearest one instead makes steps of about 8 m that block flat shots (#372).
    /// None without a heightmap.
    pub fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        let (v, w, h) = self.heights.as_ref()?;
        if *w == 0 || *h == 0 || v.len() < w * h {
            return None;
        }
        // the two pixels around a place along one side, and how far it is towards the second
        let around = |p: f32, side: f32, n: usize| {
            let f = (p / side * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
            (f as usize, (f as usize + 1).min(n - 1), f.fract())
        };
        let ((x0, x1, tx), (y0, y1, ty)) = (around(x, self.meta.width, *w), around(y, self.meta.height, *h));
        let row = |j: usize| v[j * w + x0] * (1.0 - tx) + v[j * w + x1] * tx;
        Some(row(y0) * (1.0 - ty) + row(y1) * ty)
    }
}

/// A map variant's size and picture. A missing picture is no error.
pub fn load_map(remote: &Remote, vid: &str) -> Result<(VariantMeta, Option<image::DynamicImage>), String> {
    let meta: VariantMeta = serde_json::from_slice(&remote.data(&format!("variants/{vid}/meta.json"), false)?)
        .map_err(|e| format!("meta {vid}: {e}"))?;
    let img = match &meta.image {
        Some(f) => remote.data(&format!("variants/{vid}/{}", f.file), true).ok().and_then(|b| decode_image(&b).ok()),
        None => None,
    };
    Ok((meta, img))
}

/// The heightmap in metres, row-major, with its pixel size.
pub fn load_heights(remote: &Remote, meta: &VariantMeta) -> Option<(Vec<f32>, usize, usize)> {
    let h = meta.heightmap.as_ref()?;
    let b = remote.data(&format!("variants/{}/{}", meta.id, h.file), true).ok()?;
    decode_heights(&b, h.w, h.h).map(|v| (v, h.w, h.h))
}

/// The map picture as it came, and brightened for the screen.
pub fn pictures(img: image::DynamicImage) -> (Arc<image::RgbaImage>, Arc<egui::ColorImage>) {
    let i = if img.width() > 4096 { img.resize(4096, 4096, image::imageops::FilterType::Triangle) } else { img };
    let picture = Arc::new(i.to_rgba8());
    let mut rgba = image::RgbaImage::clone(&picture);
    crate::tone::brighten(&mut rgba);
    let shown = egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw());
    (picture, Arc::new(shown))
}

pub fn load_match(remote: &Remote, layer_raw: &str, cfg: &Config) -> Result<MatchData, String> {
    let t0 = std::time::Instant::now();
    let layer = load_layer(remote, layer_raw, false)?;
    let vid = layer.variant.clone();
    let (meta, img) = load_map(remote, &vid)?;
    let heights = load_heights(remote, &meta);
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
    let (picture, minimap) = img.map(pictures).unzip();
    Ok(MatchData {
        meta,
        layer: Arc::new(layer),
        minimap,
        picture,
        grid: Arc::new(grid),
        terrain: Arc::new(terr),
        roads: Arc::new(roads.unwrap_or_default()),
        has_heights: heights.is_some(),
        heights: heights.clone(),
        exposure: pre.exposure.take(),
        precomputed: precomputed || seeded > 0,
        prep_ms: t0.elapsed().as_millis(),
    })
}
