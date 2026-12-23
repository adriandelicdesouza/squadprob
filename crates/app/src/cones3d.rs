//! Attack-surface cones for live FOB and HAB marks (#168), drawn on the 3D ground and 2D map.
//! The weighting lives in `squadprob_core::attack_cones`; this module only feeds it the blended
//! enemy presence and the 3D sightline, and caches the result until the presence or positions change.

use super::*;
use crate::view3d::View3d;
use squadprob_core::attack_cones::{attack_cones, Cone, ConeParams};
use squadprob_core::session::{FriendlyKind, MarkKind};
use squadprob_core::viewshed::{viewshed, ViewParams, Viewshed};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Radius the cones reach out to (m).
const RADIUS_M: f32 = 300.0;
/// Cones weaker than this (relative to the strongest bin of the same post) are not drawn.
const MIN_WEIGHT: f32 = 0.30;
/// Cones holding less than this share of all presence within the radius are not drawn. An even
/// spread over the 12 bins gives each about 8%, so this keeps the weak sectors out (#223).
const MIN_SHARE: f32 = 0.12;

#[derive(Default)]
pub struct Cones3d {
    key: Option<u64>,
    /// Each live FOB or HAB position with its cones.
    pub list: Vec<((f32, f32), Vec<Cone>)>,
    /// Cached per-spot viewsheds for `viewshed_rev`, independent of `heat_rev` / `view_t`.
    viewshed_rev: u64,
    viewsheds: HashMap<(u32, u32), Arc<Viewshed>>,
    /// Missing viewsheds being computed off the UI thread.
    viewshed_job: Option<(u64, crate::assets::Job<Vec<((u32, u32), Viewshed)>>)>,
}

impl Cones3d {
    fn sync_surface(&mut self, rev: u64) {
        if rev != self.viewshed_rev {
            self.viewshed_rev = rev;
            self.viewsheds.clear();
            self.viewshed_job = None;
        }
    }

    fn poll_job(&mut self) {
        let Some((job_rev, job)) = &mut self.viewshed_job else { return };
        let Some(res) = job.take() else { return };
        if *job_rev == self.viewshed_rev {
            if let Ok(items) = res {
                for (k, vs) in items {
                    self.viewsheds.insert(k, Arc::new(vs));
                }
                self.key = None;
            }
        }
        self.viewshed_job = None;
    }
}

impl Live {
    /// Recompute the cones when the presence (`heat_rev`) or the set of positions changes.
    /// Viewsheds only depend on `(position, surface_rev)`, so they are cached across scrub frames
    /// and computed off the UI thread.
    pub(super) fn update_cones3d(&mut self, ctx: &egui::Context) {
        self.cones3d.poll_job();
        let t = self.view_t;
        let spots: Vec<(f32, f32)> = self
            .session
            .state
            .marks
            .iter()
            .filter(|m| m.kind == MarkKind::Friendly && m.t <= t && !m.end.is_some_and(|e| e <= t))
            .filter(|m| matches!(m.friendly, Some(FriendlyKind::Fob | FriendlyKind::Hab)))
            .map(|m| (m.x, m.y))
            .collect();
        let surface = self.sight_surface_rev();
        if let Some((_, rev)) = &surface {
            self.cones3d.sync_surface(*rev);
        }
        if let Some((s, rev)) = &surface {
            if self.cones3d.viewshed_job.is_none() {
                let mut seen = HashSet::new();
                let missing: Vec<(f32, f32)> = spots
                    .iter()
                    .copied()
                    .filter(|&(x, y)| {
                        let k = (x.to_bits(), y.to_bits());
                        seen.insert(k) && !self.cones3d.viewsheds.contains_key(&k)
                    })
                    .collect();
                if !missing.is_empty() {
                    let s = s.clone();
                    let rev = *rev;
                    let view = ViewParams { range: RADIUS_M, ..Default::default() };
                    self.cones3d.viewshed_job = Some((
                        rev,
                        crate::assets::Job::spawn("cones-viewshed", ctx, move || {
                            Ok(missing.into_iter().map(|at| ((at.0.to_bits(), at.1.to_bits()), viewshed(&s, at, &view))).collect())
                        }),
                    ));
                }
            }
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.heat_rev.hash(&mut h);
        surface.as_ref().map(|(_, rev)| *rev).hash(&mut h);
        for (x, y) in &spots {
            let k = (x.to_bits(), y.to_bits());
            k.hash(&mut h);
            self.cones3d.viewsheds.contains_key(&k).hash(&mut h);
        }
        let key = h.finish();
        if self.cones3d.key == Some(key) {
            return;
        }
        self.cones3d.key = Some(key);
        self.cones3d.list.clear();
        let g = &self.data.grid;
        if spots.is_empty() || self.exp_buf.len() != g.w * g.h {
            return;
        }
        let (w, h_cells, cell) = (g.w, g.h, g.cell);
        let presence = &self.exp_buf;
        let density = |x: f32, y: f32| {
            let (i, j) = ((x / cell).max(0.0) as usize, (y / cell).max(0.0) as usize);
            if i < w && j < h_cells { presence[j * w + i] } else { 0.0 }
        };
        let params = ConeParams { radius: RADIUS_M, ..Default::default() };
        for at in spots {
            let cones = match self.cones3d.viewsheds.get(&(at.0.to_bits(), at.1.to_bits())) {
                Some(vs) => attack_cones(at, density, |x, y| vs.seen_at(x, y), &params),
                None => attack_cones(at, density, |_, _| true, &params),
            };
            self.cones3d.list.push((at, cones));
        }
    }

    fn cone_fans(&self) -> impl Iterator<Item = (Vec<(f32, f32)>, Color32)> + '_ {
        self.cones3d.list.iter().flat_map(|(at, cones)| {
            cones.iter().filter(|c| c.weight >= MIN_WEIGHT && c.share >= MIN_SHARE).map(move |c| {
                let arc = 4;
                let mut pts = Vec::with_capacity(arc + 3);
                pts.push(*at);
                for k in 0..=arc {
                    let a = c.bearing - c.half_angle + 2.0 * c.half_angle * k as f32 / arc as f32;
                    pts.push((at.0 + RADIUS_M * a.cos(), at.1 + RADIUS_M * a.sin()));
                }
                pts.push(*at);
                let col = style::ENEMY.gamma_multiply(0.3 + 0.6 * c.weight);
                (pts, col)
            })
        })
    }

    /// Draw the cones as fans on the ground, strongest bins most visible.
    pub(super) fn draw3d_cones(&self, v3: &View3d, painter: &egui::Painter) {
        for (pts, col) in self.cone_fans() {
            for run in Self::draped(v3, &pts, false, 1.5) {
                painter.add(Shape::line(run, Stroke::new(1.5, col)));
            }
        }
    }

    /// Draw the same 3D-occluded cones projected onto the 2D map.
    pub(super) fn draw2d_cones(&self, rect: Rect, painter: &egui::Painter) {
        for (pts, col) in self.cone_fans() {
            let screen: Vec<Pos2> = pts.iter().map(|&(x, y)| self.to_screen(rect, x, y)).collect();
            painter.add(Shape::line(screen, Stroke::new(1.5, col)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use squadprob_core::viewshed::Surface;

    #[test]
    fn only_strong_sectors_are_drawn() {
        // a post with one dominant direction and a faint even background: the faint bins fall below
        // both thresholds, the dominant one stays
        let at = (1000.0f32, 1000.0f32);
        let density = |x: f32, y: f32| if x > 1000.0 && (y - 1000.0).abs() < 60.0 { 1.0 } else { 0.01 };
        let cones = attack_cones(at, density, |_, _| true, &ConeParams::default());
        let kept: Vec<&Cone> = cones.iter().filter(|c| c.weight >= MIN_WEIGHT && c.share >= MIN_SHARE).collect();
        assert!(!kept.is_empty() && kept.len() < cones.len());
        assert!(kept.iter().all(|c| c.share >= MIN_SHARE && c.weight >= MIN_WEIGHT));
        // an even ~8% sector is rejected even though its relative weight is 1.0
        let even = attack_cones(at, |_, _| 1.0, |_, _| true, &ConeParams::default());
        assert!(even.iter().all(|c| c.weight >= MIN_WEIGHT && c.share < MIN_SHARE));
    }

    #[test]
    fn viewshed_cache_persists_across_scrub_and_clears_on_surface_rev() {
        let mut cones = Cones3d::default();
        let surf = Surface::new(1000.0, 1000.0, None, 10.0);
        let at = (500.0f32, 500.0f32);
        let vs = viewshed(&surf, at, &ViewParams { range: RADIUS_M, ..Default::default() });
        let k = (at.0.to_bits(), at.1.to_bits());

        cones.sync_surface(1);
        cones.viewsheds.insert(k, Arc::new(vs));
        cones.key = Some(42);

        // Same surface revision (e.g. during timeline scrub) keeps cached viewsheds.
        cones.sync_surface(1);
        assert!(cones.viewsheds.contains_key(&k));

        // New surface revision (e.g. scenery loaded) invalidates cached viewsheds.
        cones.sync_surface(2);
        assert!(cones.viewsheds.is_empty());
        assert_eq!(cones.viewshed_rev, 2);
    }
}
