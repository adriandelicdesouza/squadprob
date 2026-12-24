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
            if hit != 0 {
                rgba[i * 4..i * 4 + 4].copy_from_slice(&SHADE);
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

/// Blend all cached reach overlays onto an optional base exposure RGBA picture for the single
/// `Scene::exposure` 3D texture slot. Returns `(rgba, w, h, rect)`.
pub fn blend_for_3d(
    base: Option<(&[u8], usize, usize, [f32; 4])>,
    overlays: &[&ReachOverlay],
) -> Option<(Vec<u8>, usize, usize, [f32; 4])> {
    if overlays.is_empty() {
        return None;
    }
    // Use the base image bounds when present, otherwise cover the first overlay.
    let (mut rgba, w, h, rect) = if let Some((px, bw, bh, brect)) = base {
        (px.to_vec(), bw, bh, brect)
    } else {
        let mut r = overlays[0].rect;
        for o in &overlays[1..] {
            r[0] = r[0].min(o.rect[0]);
            r[1] = r[1].min(o.rect[1]);
            r[2] = r[2].max(o.rect[2]);
            r[3] = r[3].max(o.rect[3]);
        }
        let bw = 256usize;
        let bh = 256usize;
        (vec![0u8; bw * bh * 4], bw, bh, r)
    };
    let rw = (rect[2] - rect[0]).max(1e-3);
    let rh = (rect[3] - rect[1]).max(1e-3);
    for o in overlays {
        let ow = (o.rect[2] - o.rect[0]).max(1e-3);
        let oh = (o.rect[3] - o.rect[1]).max(1e-3);
        for j in 0..h {
            let y = rect[1] + (j as f32 + 0.5) / h as f32 * rh;
            if y < o.rect[1] || y >= o.rect[3] {
                continue;
            }
            let oj = (((y - o.rect[1]) / oh) * o.h as f32).floor() as usize;
            let oj = oj.min(o.h - 1);
            for i in 0..w {
                let x = rect[0] + (i as f32 + 0.5) / w as f32 * rw;
                if x < o.rect[0] || x >= o.rect[2] {
                    continue;
                }
                let oi = (((x - o.rect[0]) / ow) * o.w as f32).floor() as usize;
                let oi = oi.min(o.w - 1);
                let src = &o.rgba[(oj * o.w + oi) * 4..][..4];
                if src[3] == 0 {
                    continue;
                }
                let dst = &mut rgba[(j * w + i) * 4..][..4];
                let a = src[3] as f32 / 255.0;
                for c in 0..3 {
                    dst[c] = (src[c] as f32 * a + dst[c] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
                }
                dst[3] = dst[3].max(src[3]);
            }
        }
    }
    Some((rgba, w, h, rect))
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
}
