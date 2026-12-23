//! The redrawn map (#174) in the app: gathers what `squadprob_core::topo` draws from, renders the
//! chosen look off the UI thread and hands it to the 2D and 3D maps. The first drawing uses the
//! heightmap that came with the match; it is drawn again once the 1 m ground, the trees and the
//! buildings have loaded.

use super::*;
use crate::assets::Job;
use crate::scenery::Plan;
use squadprob_core::{topo, water};

/// Pixels along the map's longer edge, the size of the real map pictures.
const SIDE: usize = 4096;

struct Drawn {
    img: Arc<egui::ColorImage>,
    tex: egui::TextureHandle,
    /// Which inputs it was drawn from.
    rev: u32,
    contours: bool,
}

#[derive(Default)]
pub(super) struct TopoMap {
    plan: Option<Arc<Plan>>,
    /// Goes up when better inputs arrive.
    rev: u32,
    drawn: [Option<Drawn>; 2],
    job: Option<(usize, u32, bool, Job<egui::ColorImage>)>,
}

impl TopoMap {
    /// The 1 m ground, trees and buildings have loaded.
    pub(super) fn set_plan(&mut self, plan: Arc<Plan>) {
        self.plan = Some(plan);
        self.rev += 1;
    }
}

/// Which drawing a map style shows: None for the game's own picture.
pub(super) fn look(settings: &Settings) -> Option<usize> {
    map_style(settings).checked_sub(1)
}

impl Live {
    /// Start or collect the drawing the chosen style needs.
    pub(super) fn update_topo(&mut self, ctx: &egui::Context, settings: &Settings) {
        let t = &mut self.topo;
        if let Some((l, rev, contours, r)) = t.job.as_mut().and_then(|(l, rev, c, j)| j.take().map(|r| (*l, *rev, *c, r))) {
            t.job = None;
            match r {
                Ok(img) => {
                    let img = Arc::new(img);
                    let opts = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
                    t.drawn[l] = Some(Drawn { tex: ctx.load_texture(format!("topo{l}"), img.clone(), opts), img, rev, contours });
                }
                Err(e) => self.notice = Some(format!("Couldn't draw the map: {e}")),
            }
        }
        let Some(l) = look(settings) else { return };
        let contours = settings.show_contours;
        if t.job.is_some() || t.drawn[l].as_ref().is_some_and(|d| d.rev == t.rev && d.contours == contours) {
            return;
        }
        let d = &self.data;
        let (w, h, pic, plan) = (d.meta.width, d.meta.height, d.picture.clone(), t.plan.clone());
        let (map, corners, roads) = (d.meta.map_id.clone(), d.meta.world_corners, d.roads.clone());
        // the plan's ground is finer than the heightmap that came with the match
        let coarse = if plan.as_ref().is_some_and(|p| p.ground.is_some()) { None } else { d.heights.clone() };
        let job = Job::spawn("topo", ctx, move || {
            let none = Plan::default();
            let plan = plan.as_deref().unwrap_or(&none);
            let picture = pic.as_ref().map(|p| (p.as_raw().as_slice(), p.width() as usize, p.height() as usize));
            let heights = plan.ground.as_ref().or(coarse.as_ref()).map(|(v, a, b)| (v.as_slice(), *a, *b));
            let wet = picture.zip(corners).and_then(|(p, c)| water::find(&map, p, heights, c));
            let topo_roads = topo::roads_from(&roads, picture, w, h);
            let scene = topo::Scene {
                width: w,
                height: h,
                picture,
                heights,
                water: wet.as_deref().map(|m| (m, water::RES)),
                trees: &plan.trees,
                buildings: &plan.buildings,
                roads: &topo_roads,
                paved: &roads.paved,
                hide_contours: !contours,
            };
            let (px, pw, ph) = topo::render(&scene, SIDE, [&topo::DAY, &topo::NIGHT][l]);
            Ok(egui::ColorImage::from_rgba_unmultiplied([pw, ph], &px))
        });
        t.job = Some((l, t.rev, contours, job));
    }

    /// The picture under everything else on the 2D map.
    pub(super) fn base_texture(&self, settings: &Settings) -> Option<&egui::TextureHandle> {
        look(settings).and_then(|l| self.topo.drawn[l].as_ref()).map(|d| &d.tex).or(self.minimap_tex.as_ref())
    }

    /// The drawing for the 3D ground, with a key that changes when the picture does.
    pub(super) fn topo_image(&self, settings: &Settings) -> Option<(Arc<egui::ColorImage>, u32)> {
        let l = look(settings)?;
        self.topo.drawn[l].as_ref().map(|d| (d.img.clone(), topo_key(d.rev, l, d.contours)))
    }
}

/// The 3D overlay's cache key: changes whenever the drawing does (inputs, style or contour lines).
fn topo_key(rev: u32, look: usize, contours: bool) -> u32 {
    rev.wrapping_mul(4).wrapping_add((look as u32) * 2).wrapping_add(u32::from(contours))
}

#[cfg(test)]
mod tests {
    use super::topo_key;

    #[test]
    fn key_changes_when_contours_toggle() {
        for rev in [0, 1, 7] {
            for look in 0..2 {
                assert_ne!(topo_key(rev, look, false), topo_key(rev, look, true));
            }
        }
    }

    #[test]
    fn key_changes_with_rev_and_look() {
        assert_ne!(topo_key(1, 0, true), topo_key(2, 0, true));
        assert_ne!(topo_key(1, 0, true), topo_key(1, 1, true));
        assert_ne!(topo_key(1, 0, false), topo_key(1, 1, false));
    }
}
