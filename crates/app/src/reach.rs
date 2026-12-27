//! Off-thread cache and overlay texture for enemy emplacement reach (#303).

use crate::assets::Job;
use squadprob_core::reach::{self, ReachGrid};
use squadprob_core::session::DeployableKind;
use squadprob_core::viewshed::Surface;
use std::collections::VecDeque;
use std::sync::Arc;

/// Maximum number of computed emplacement reach grids kept at once.
const MAX_CACHED: usize = 8;
/// Enemy red at ~25% opacity (matches the issue spec).
const SHADE: [u8; 4] = [220, 60, 50, 64];

/// The same red, fainter, where only a helicopter flying high is in an AA gun's view (#461).
const SHADE_HIGH: [u8; 4] = [220, 60, 50, 28];

/// What uniquely determines one emplacement's reach grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReachKey {
    pub id: u64,
    pub x_bits: u32,
    pub y_bits: u32,
    pub kind: DeployableKind,
    pub surface_rev: u64,
}

impl ReachKey {
    pub fn new(id: u64, x: f32, y: f32, kind: DeployableKind, surface_rev: u64) -> Self {
        Self { id, x_bits: x.to_bits(), y_bits: y.to_bits(), kind, surface_rev }
    }
}

/// One finished reach overlay ready for 2D drawing or 3D blending.
pub struct ReachOverlay {
    pub key: ReachKey,
    /// Map rectangle `[x0, y0, x1, y1]` in metres.
    pub rect: [f32; 4],
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
    tex: Option<egui::TextureHandle>,
}

impl ReachOverlay {
    fn from_grid(key: ReachKey, g: ReachGrid) -> Self {
        let mut rgba = vec![0u8; g.w * g.h * 4];
        for (i, &hit) in g.hits.iter().enumerate() {
            if hit & reach::AIR_LOW != 0 || (hit != 0 && hit & reach::AIR_HIGH == 0) {
                rgba[i * 4..i * 4 + 4].copy_from_slice(&SHADE);
            } else if hit != 0 {
                // anti-aircraft ground only a high flyer is seen over: the low valleys stay lighter
                rgba[i * 4..i * 4 + 4].copy_from_slice(&SHADE_HIGH);
            }
        }
        let rect = [g.x0, g.y0, g.x0 + g.w as f32 * g.cell, g.y0 + g.h as f32 * g.cell];
        Self { key, rect, w: g.w, h: g.h, rgba, tex: None }
    }

    /// Texture handle for 2D drawing, uploaded on first use.
    pub fn texture(&mut self, ctx: &egui::Context) -> &egui::TextureHandle {
        self.tex.get_or_insert_with(|| {
            let img = egui::ColorImage::from_rgba_unmultiplied([self.w, self.h], &self.rgba);
            ctx.load_texture(format!("reach-{}", self.key.id), img, egui::TextureOptions::NEAREST)
        })
    }
}

/// Cache of up to [`MAX_CACHED`] emplacement reach overlays computed off the UI thread.
#[derive(Default)]
pub struct ReachCache {
    entries: VecDeque<ReachOverlay>,
    pending: Option<(ReachKey, Job<Option<ReachGrid>>)>,
    /// Incremented whenever the visible set of overlays changes, so 3D re-uploads its texture.
    pub rev: u64,
    /// Number of background jobs started (used by unit tests).
    pub jobs_started: usize,
}

impl ReachCache {
    /// Collect finished work, drop stale entries not in `want`, and spawn at most one missing job.
    pub fn sync(
        &mut self,
        ctx: &egui::Context,
        surface: &Arc<Surface>,
        want: &[(ReachKey, f32, f32)],
        cell: f32,
    ) {
        if let Some(res) = self.pending.as_mut().and_then(|(_, j)| j.take()) {
            let (key, _) = self.pending.take().expect("pending");
            if let Ok(Some(g)) = res {
                if self.entries.len() >= MAX_CACHED {
                    self.entries.pop_front();
                }
                self.entries.push_back(ReachOverlay::from_grid(key, g));
                self.rev = self.rev.wrapping_add(1);
            }
        }

        // keep only entries still wanted (capped at MAX_CACHED)
        let before = self.entries.len();
        self.entries.retain(|e| want.iter().take(MAX_CACHED).any(|(k, _, _)| *k == e.key));
        if self.entries.len() != before {
            self.rev = self.rev.wrapping_add(1);
        }

        if self.pending.is_some() {
            return;
        }
        for &(key, x, y) in want.iter().take(MAX_CACHED) {
            if reach::reach_spec(key.kind).is_none() {
                continue;
            }
            if self.entries.iter().any(|e| e.key == key) {
                continue;
            }
            let surf = surface.clone();
            let job = Job::spawn("reach", ctx, move || Ok(reach::compute(&surf, (x, y), key.kind, cell)));
            self.pending = Some((key, job));
            self.jobs_started += 1;
            break;
        }
    }

    /// Cached overlays for drawing in 2D.
    pub fn overlays_mut(&mut self) -> impl Iterator<Item = &mut ReachOverlay> {
        self.entries.iter_mut()
    }

    /// Cached overlays for 3D blending.
    pub fn overlays(&self) -> impl Iterator<Item = &ReachOverlay> {
        self.entries.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A shading picture for the 3D ground: pixels, width, height, version and map rectangle.
type Picture<'a> = (&'a [u8], usize, usize, u64, [f32; 4]);

/// Largest side of a blended picture (pixels).
const MAX_SIDE: usize = 2048;

/// The reach overlays blended with the exposure or route shading, for the one picture the 3D ground takes.
/// Kept until one of them changes (#368).
#[derive(Default)]
pub struct Blend {
    /// Versions of the base picture and of the overlays it was made from.
    key: Option<(Option<u64>, u64)>,
    rgba: Vec<u8>,
    w: usize,
    h: usize,
    rect: [f32; 4],
    rev: u64,
}

impl Blend {
    /// Brings the picture up to date and returns whether there is one, which takes at least one overlay.
    pub fn update(&mut self, base: Option<Picture>, reach: &ReachCache) -> bool {
        if reach.is_empty() {
            return false;
        }
        let key = (base.map(|b| b.3), reach.rev);
        if self.key != Some(key) {
            let overlays: Vec<&ReachOverlay> = reach.overlays().collect();
            (self.rgba, self.w, self.h, self.rect) = blend(base.map(|(px, w, h, _, r)| (px, w, h, r)), &overlays);
            self.key = Some(key);
            self.rev += 1;
        }
        true
    }

    pub fn image(&self) -> Picture<'_> {
        // apart from the versions of the exposure and route pictures: all go into the same texture slot
        (&self.rgba, self.w, self.h, self.rev | 1 << 41, self.rect)
    }
}

/// Reach overlays over an optional base picture, covering all of them.
fn blend(base: Option<(&[u8], usize, usize, [f32; 4])>, overlays: &[&ReachOverlay]) -> (Vec<u8>, usize, usize, [f32; 4]) {
    let union = |a: [f32; 4], b: [f32; 4]| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
    let rect = base.map(|b| b.3).into_iter().chain(overlays.iter().map(|o| o.rect)).reduce(union).unwrap_or([0.0; 4]);
    let (rw, rh) = ((rect[2] - rect[0]).max(1e-3), (rect[3] - rect[1]).max(1e-3));
    // as fine as the finest of them, unless that makes the picture too large
    let pixel = |w: usize, r: &[f32; 4]| (r[2] - r[0]).max(1e-3) / w.max(1) as f32;
    let cell = base.iter().map(|b| pixel(b.1, &b.3)).chain(overlays.iter().map(|o| pixel(o.w, &o.rect))).fold(f32::MAX, f32::min);
    let cell = cell.max(rw.max(rh) / MAX_SIDE as f32);
    let (w, h) = (((rw / cell).round() as usize).clamp(1, MAX_SIDE), ((rh / cell).round() as usize).clamp(1, MAX_SIDE));
    let mut rgba = vec![0u8; w * h * 4];
    // pixel of a picture `n` wide from `lo` to `hi` that holds `v`
    let index = |v: f32, lo: f32, hi: f32, n: usize| (v >= lo && v < hi).then(|| (((v - lo) / (hi - lo) * n as f32) as usize).min(n - 1));
    let mut lay = |src: &[u8], sw: usize, sh: usize, r: &[f32; 4], replace: bool| {
        if sw == 0 || sh == 0 || src.len() < sw * sh * 4 {
            return;
        }
        let cols: Vec<Option<usize>> = (0..w).map(|i| index(rect[0] + (i as f32 + 0.5) / w as f32 * rw, r[0], r[2], sw)).collect();
        for j in 0..h {
            let Some(sj) = index(rect[1] + (j as f32 + 0.5) / h as f32 * rh, r[1], r[3], sh) else { continue };
            for (i, si) in cols.iter().enumerate() {
                let Some(si) = si else { continue };
                let s = &src[(sj * sw + si) * 4..][..4];
                let d = &mut rgba[(j * w + i) * 4..][..4];
                if replace {
                    d.copy_from_slice(s);
                } else if s[3] != 0 {
                    // over ground with no shading the colour is the overlay's own
                    let a = if d[3] == 0 { 1.0 } else { s[3] as f32 / 255.0 };
                    for c in 0..3 {
                        d[c] = (s[c] as f32 * a + d[c] as f32 * (1.0 - a)).round() as u8;
                    }
                    d[3] = d[3].max(s[3]);
                }
            }
        }
    };
    if let Some((px, bw, bh, r)) = base {
        lay(px, bw, bh, &r, true);
    }
    for o in overlays {
        lay(&o.rgba, o.w, o.h, &o.rect, false);
    }
    (rgba, w, h, rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_mark_recomputes_once_and_unchanged_recomputes_nothing() {
        let ctx = egui::Context::default();
        let surf = Arc::new(Surface::new(400.0, 400.0, None, 20.0));
        let mut cache = ReachCache::default();
        let k1 = ReachKey::new(1, 200.0, 200.0, DeployableKind::Mortar, 1);
        let want1 = [(k1, 200.0, 200.0)];

        cache.sync(&ctx, &surf, &want1, 20.0);
        assert_eq!(cache.jobs_started, 1);
        for _ in 0..200 {
            cache.sync(&ctx, &surf, &want1, 20.0);
            if !cache.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!cache.is_empty());
        // Drawing repeatedly without moving recomputes nothing.
        cache.sync(&ctx, &surf, &want1, 20.0);
        cache.sync(&ctx, &surf, &want1, 20.0);
        assert_eq!(cache.jobs_started, 1);

        // Moving the mark recomputes once.
        let k2 = ReachKey::new(1, 250.0, 200.0, DeployableKind::Mortar, 1);
        let want2 = [(k2, 250.0, 200.0)];
        cache.sync(&ctx, &surf, &want2, 20.0);
        assert_eq!(cache.jobs_started, 2);
    }

    fn overlay(id: u64, rect: [f32; 4]) -> ReachOverlay {
        let key = ReachKey::new(id, 0.0, 0.0, DeployableKind::Mortar, 1);
        ReachOverlay { key, rect, w: 10, h: 10, rgba: SHADE.repeat(100), tex: None }
    }

    fn at(b: &Blend, x: f32, y: f32) -> [u8; 4] {
        let (px, w, h, _, r) = b.image();
        let (i, j) = (((x - r[0]) / (r[2] - r[0]) * w as f32) as usize, ((y - r[1]) / (r[3] - r[1]) * h as f32) as usize);
        px[(j * w + i) * 4..][..4].try_into().unwrap()
    }

    /// Reach is drawn in full in 3D wherever the exposure tool's picture lies (#368).
    #[test]
    fn reach_outside_the_exposure_picture_is_kept() {
        let blue = [66, 135, 245, 105];
        let exposure = blue.repeat(50 * 50);
        let mut reach = ReachCache::default();
        reach.entries.push_back(overlay(1, [2000.0, 1000.0, 2200.0, 1200.0]));
        let mut b = Blend::default();
        assert!(b.update(Some((&exposure, 50, 50, 7, [0.0, 0.0, 500.0, 500.0])), &reach));
        assert_eq!(at(&b, 2100.0, 1100.0), SHADE);
        assert_eq!(at(&b, 250.0, 250.0), blue);
        assert_eq!(at(&b, 1000.0, 600.0), [0; 4]);
    }

    /// The picture is made again only when something in it changed (#368).
    #[test]
    fn an_unchanged_blend_is_kept() {
        let exposure = [0u8, 0, 0, 60].repeat(100);
        let base = |rev| Some((exposure.as_slice(), 10, 10, rev, [0.0, 0.0, 100.0, 100.0]));
        let mut reach = ReachCache::default();
        let mut b = Blend::default();
        assert!(!b.update(base(1), &reach), "nothing to blend");
        reach.entries.push_back(overlay(1, [50.0, 50.0, 150.0, 150.0]));
        reach.rev += 1;
        let mut revs = Vec::new();
        for (base_rev, reach_rev) in [(1, 1), (1, 1), (2, 1), (2, 1), (2, 2)] {
            reach.rev = reach_rev;
            assert!(b.update(base(base_rev), &reach));
            revs.push(b.image().3);
        }
        assert!(revs[0] == revs[1] && revs[1] != revs[2] && revs[2] == revs[3] && revs[3] != revs[4], "{revs:?}");
    }
}
