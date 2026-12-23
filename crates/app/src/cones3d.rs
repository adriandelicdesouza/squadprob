//! Attack-surface cones for live FOB and HAB marks (#168), drawn on the 3D ground and 2D map.
//! The weighting lives in `squadprob_core::attack_cones`; this module only feeds it the blended
//! enemy presence and the 3D sightline, and caches the result until the presence or positions change.

use super::*;
use crate::view3d::View3d;
use squadprob_core::attack_cones::{attack_cones, Cone, ConeParams};
use squadprob_core::session::{FriendlyKind, MarkKind};
use squadprob_core::viewshed::{viewshed, ViewParams};
use std::hash::{Hash, Hasher};

/// Radius the cones reach out to (m).
const RADIUS_M: f32 = 300.0;
/// Cones weaker than this are not drawn.
const MIN_WEIGHT: f32 = 0.15;

#[derive(Default)]
pub struct Cones3d {
    key: Option<u64>,
    /// Each live FOB or HAB position with its cones.
    pub list: Vec<((f32, f32), Vec<Cone>)>,
}

impl Live {
    /// Recompute the cones when the presence (`heat_rev`) or the set of positions changes.
    pub(super) fn update_cones3d(&mut self) {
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
        let surface = self.sight_surface();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.heat_rev.hash(&mut h);
        surface.is_some().hash(&mut h);
        for (x, y) in &spots {
            x.to_bits().hash(&mut h);
            y.to_bits().hash(&mut h);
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
        let view = ViewParams { range: RADIUS_M, ..Default::default() };
        for at in spots {
            let cones = match &surface {
                Some(s) => {
                    let vs = viewshed(s, at, &view);
                    attack_cones(at, density, |x, y| vs.seen_at(x, y), &params)
                }
                None => attack_cones(at, density, |_, _| true, &params),
            };
            self.cones3d.list.push((at, cones));
        }
    }

    fn cone_fans(&self) -> impl Iterator<Item = (Vec<(f32, f32)>, Color32)> + '_ {
        self.cones3d.list.iter().flat_map(|(at, cones)| {
            cones.iter().filter(|c| c.weight >= MIN_WEIGHT).map(move |c| {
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
