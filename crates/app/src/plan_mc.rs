//! The Monte Carlo deep run of a plan (#170, #171), off the UI thread: a worker runs batch after
//! batch and streams the estimates back, and a change to the plan, the seed or the settings stops it
//! and starts a fresh one. Also the panel and the map overlay for it, ready for `plan_ui.rs`.

use crate::style;
use egui::{Color32, Pos2, RichText, Shape, Stroke, Vec2};
use squadprob_core::montecarlo::{ConfidenceBand, EngageMode, SimConfig, SimProgress, SimWorld, Simulator};
use squadprob_core::plan::Plan;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Run counts on offer.
pub const RUN_CHOICES: [u32; 3] = [250, 1000, 4000];

/// Everything a deep run depends on: when any of it changes, the run starts again.
#[derive(Debug, Clone, PartialEq)]
pub struct McKey {
    pub plan: Plan,
    /// Revision of the enemy picture and rules the world is built from.
    pub base_rev: u64,
    pub config: SimConfig,
}

/// A deep run going on in the background, and the latest estimates from it.
#[derive(Default)]
pub struct McRunner {
    key: Option<McKey>,
    cancel: Arc<AtomicBool>,
    rx: Option<crossbeam_channel::Receiver<SimProgress>>,
    latest: Option<SimProgress>,
    running: bool,
    failed: bool,
}

impl Drop for McRunner {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl McRunner {
    /// Whether the run going on, or done, is the one for `key`.
    pub fn is_current(&self, key: &McKey) -> bool {
        self.key.as_ref() == Some(key)
    }

    /// Keep a run for `key` going: when it is the one already running or done, nothing happens and
    /// `world` is never called; otherwise the old run is stopped, its numbers dropped, and a new one
    /// started. `world` is called on the worker (building it evaluates the field). Returns whether a
    /// new run started.
    pub fn ensure(&mut self, ctx: &egui::Context, key: McKey, world: impl FnOnce() -> SimWorld + Send + 'static) -> bool {
        if self.is_current(&key) {
            return false;
        }
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = crossbeam_channel::unbounded();
        let (plan, config, stop, ctx) = (key.plan.clone(), key.config, cancel.clone(), ctx.clone());
        let spawned = std::thread::Builder::new().name("plan-mc".into()).spawn(move || {
            let world = world();
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let mut sim = Simulator::new(&plan, &world, config);
            loop {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let p = sim.run_batch();
                let done = p.done();
                // the runner has moved on to another run, or is gone
                if tx.send(p).is_err() {
                    return;
                }
                ctx.request_repaint();
                if done {
                    return;
                }
            }
        });
        self.cancel = cancel;
        self.key = Some(key);
        self.latest = None;
        self.failed = spawned.is_err();
        self.running = spawned.is_ok();
        self.rx = spawned.ok().map(|_| rx);
        true
    }

    /// Take in what the worker has sent since the last call, never waiting. Returns whether anything
    /// new came in.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        let mut new = false;
        loop {
            match rx.try_recv() {
                Ok(p) => {
                    self.running = !p.done();
                    self.latest = Some(p);
                    new = true;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    // finished, or the worker died before it was done
                    self.failed = self.latest.as_ref().is_none_or(|p| !p.done());
                    self.running = false;
                    self.rx = None;
                    break;
                }
            }
        }
        new
    }

    /// Stop the run. Its numbers so far stay on show.
    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.rx = None;
        self.running = false;
    }

    /// Forget the run, so the next `ensure` starts one even for the same key.
    pub fn reset(&mut self) {
        self.stop();
        self.key = None;
        self.latest = None;
        self.failed = false;
    }

    pub fn progress(&self) -> Option<&SimProgress> {
        self.latest.as_ref()
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// The worker stopped before it was done.
    pub fn failed(&self) -> bool {
        self.failed
    }
}

/// Green through yellow to red with the chance, as the quick estimate draws routes.
fn band_color(p: f32) -> Color32 {
    let t = (p / 0.6).clamp(0.0, 1.0);
    let stops = [(70.0, 205.0, 95.0), (245.0, 205.0, 60.0), (235.0, 55.0, 45.0)];
    let (a, b, f) = if t < 0.5 { (stops[0], stops[1], t * 2.0) } else { (stops[1], stops[2], t * 2.0 - 1.0) };
    let mix = |x: f32, y: f32| (x + (y - x) * f) as u8;
    Color32::from_rgb(mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

fn pct(b: &ConfidenceBand) -> (String, String) {
    (format!("{:.0}%", b.mid * 100.0), format!("{:.0}–{:.0}%", b.low * 100.0, b.high * 100.0))
}

/// The deep run's settings and its estimates. Returns whether a setting changed; the caller then
/// starts a new run with `config` (see [`McRunner::ensure`]).
pub fn draw_mc_controls_and_results(ui: &mut egui::Ui, config: &mut SimConfig, runner: &McRunner) -> bool {
    let before = *config;
    ui.label(RichText::new("Deep run").strong());
    ui.horizontal(|ui| {
        for mode in EngageMode::ALL {
            ui.selectable_value(&mut config.engage_mode, mode, mode.label());
        }
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut config.include_vehicles, "Vehicles");
        ui.checkbox(&mut config.include_helicopters, "Helicopters");
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Runs").size(11.0).color(style::TEXT_DIM));
        for n in RUN_CHOICES {
            ui.selectable_value(&mut config.total_runs, n, n.to_string());
        }
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Seed").size(11.0).color(style::TEXT_DIM));
        ui.add(egui::DragValue::new(&mut config.seed).speed(1.0));
        if ui.small_button("New seed").on_hover_text("Run again with other enemies").clicked() {
            config.seed = next_seed(config.seed);
        }
    });

    match runner.progress() {
        Some(p) if p.runs_done > 0 => {
            let bar = egui::ProgressBar::new(p.fraction()).text(format!("{} of {} runs", p.runs_done, p.total_runs)).desired_height(14.0);
            ui.add(bar);
            egui::Grid::new("plan-mc-grid").striped(true).spacing(Vec2::new(8.0, 4.0)).show(ui, |ui| {
                ui.label("");
                ui.label(RichText::new("Estimate").size(11.0).color(style::TEXT_DIM));
                ui.label(RichText::new("95% band").size(11.0).color(style::TEXT_DIM));
                ui.end_row();
                let (mid, band) = pct(&p.detection_chance);
                ui.label("Seen");
                ui.label(RichText::new(mid).color(band_color(p.detection_chance.mid)));
                ui.label(band);
                ui.end_row();
                ui.label("Losses");
                if config.engage_mode == EngageMode::StopAtContact {
                    ui.label("–");
                    ui.label(RichText::new("No fights played out").size(11.0).color(style::TEXT_DIM));
                } else {
                    let b = p.expected_losses;
                    ui.label(format!("{:.1}", b.mid));
                    ui.label(format!("{:.1}–{:.1}", b.low, b.high));
                }
                ui.end_row();
                let (mid, band) = pct(&p.arrival_success);
                ui.label("All get there");
                ui.label(mid);
                ui.label(band);
                ui.end_row();
            });
            let status = if runner.is_running() {
                "Estimate, still running…"
            } else if runner.failed() {
                "Estimate. The run stopped early."
            } else {
                "Estimate from enemies drawn at random."
            };
            ui.label(RichText::new(status).size(10.5).color(style::TEXT_DIM));
        }
        Some(p) if p.total_runs == 0 => {
            ui.label(RichText::new("Draw a route to run the plan.").size(11.5).color(style::TEXT_DIM));
        }
        _ if runner.failed() => {
            ui.label(RichText::new("The deep run stopped before its first results.").size(11.5).color(style::DANGER));
        }
        _ if runner.is_running() => {
            ui.label(RichText::new("Starting the runs…").size(11.5).color(style::TEXT_DIM));
        }
        _ => {}
    }
    *config != before
}

/// The next seed after `seed`: spread out, so neighbouring seeds don't look alike.
pub fn next_seed(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    // small enough to type back in
    (z ^ (z >> 31)) % 1_000_000
}

/// Each route segment's chance of being seen, with its band, in 2D or 3D: a wide pale stroke as wide
/// as the band is uncertain, coloured by its top, under a line coloured by the estimate. `at` puts a
/// map point on screen and `line` a polyline, as for `draw_plan_overlay`.
pub fn draw_mc_confidence_bands(painter: &egui::Painter, progress: &SimProgress, at: impl Fn(f32, f32) -> Option<Pos2>, line: impl Fn(&[(f32, f32)]) -> Vec<Vec<Pos2>>) {
    if progress.runs_done == 0 {
        return;
    }
    let stroke = |pts: &[(f32, f32)], w: f32, c: Color32| {
        for run in line(pts) {
            painter.add(Shape::line(run, Stroke::new(w, c)));
        }
    };
    for seg in progress.items.iter().flat_map(|i| &i.segments) {
        let wide = 5.0 + 30.0 * seg.risk.width().clamp(0.0, 0.5);
        stroke(&[seg.from, seg.to], wide, band_color(seg.risk.high).gamma_multiply(0.35));
    }
    for seg in progress.items.iter().flat_map(|i| &i.segments) {
        stroke(&[seg.from, seg.to], 3.0, band_color(seg.risk.mid));
    }
    if let Some((_, seg)) = progress.riskiest().filter(|(_, s)| s.risk.mid >= 0.02) {
        let mid = ((seg.from.0 + seg.to.0) * 0.5, (seg.from.1 + seg.to.1) * 0.5);
        if let Some(q) = at(mid.0, mid.1) {
            let (est, band) = pct(&seg.risk);
            painter.circle(q, 6.0, band_color(seg.risk.mid), Stroke::new(2.0, Color32::BLACK));
            style::label(painter, q + Vec2::new(10.0, 0.0), egui::Align2::LEFT_CENTER, &format!("Deep run: {est} ({band})"), 12.0, style::TEXT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use squadprob_core::data::VariantMeta;
    use squadprob_core::field::Field;
    use squadprob_core::grid::Grid;
    use squadprob_core::montecarlo::simulate;
    use squadprob_core::plan::{time_route, PlanKind, Plans};
    use squadprob_core::roads::Roads;
    use squadprob_core::rules::Config;
    use squadprob_core::session::EditState;
    use squadprob_core::terrain::TerrainMap;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    fn world() -> SimWorld {
        let meta = VariantMeta {
            id: "mc".into(),
            map_id: "mc".into(),
            map_name: "mc".into(),
            width: 2000.0,
            height: 2000.0,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        };
        let cfg = Config::default();
        let grid = Grid::build(&meta, None, &TerrainMap::empty(), &[], &cfg);
        let w = 100usize;
        let mut expected = vec![0f32; w * w];
        // a fire team 150 m off the route
        expected[(850 / 20) * w + 1000 / 20] = 4.0;
        let field = Field { w, h: w, cell: 20.0, t: 0.0, intel: expected.clone(), expected, vehicles: vec![0.0; w * w], total: 4.0 };
        SimWorld {
            grid: Arc::new(grid),
            roads: Arc::new(Roads::default()),
            field: Arc::new(field),
            spawns: Vec::new(),
            enemy_vehicles: Arc::new(HashMap::new()),
            enemy_roster: Arc::new(Vec::new()),
            sight: None,
            cfg,
            air_threats: Vec::new(),
        }
    }

    fn plan() -> Plan {
        let mut plans = Plans::default();
        let id = plans.fork(&EditState::default(), 0.0, "P");
        let p = plans.get_mut(id).unwrap();
        let u = p.add_item(PlanKind::Squad, "SQ1", 200.0, 1000.0);
        let line = |a: (f32, f32), b: (f32, f32)| Some((b.0 - a.0).hypot(b.1 - a.1));
        p.set_route(u, time_route(0.0, 4.0, &[(200.0, 1000.0), (1800.0, 1000.0)], line).unwrap());
        p.clone()
    }

    fn key(seed: u64) -> McKey {
        McKey { plan: plan(), base_rev: 1, config: SimConfig { seed, total_runs: 400, batch_size: 40, ..Default::default() } }
    }

    /// Poll until the run is over, keeping every batch that came in.
    fn finish(r: &mut McRunner) -> Vec<u32> {
        let start = Instant::now();
        let mut seen = Vec::new();
        while r.is_running() {
            assert!(start.elapsed() < Duration::from_secs(60), "the deep run never finished");
            if r.poll() {
                seen.push(r.progress().unwrap().runs_done);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        r.poll();
        seen
    }

    #[test]
    fn results_stream_in_and_match_a_run_in_one_go() {
        let ctx = egui::Context::default();
        let mut r = McRunner::default();
        assert!(r.ensure(&ctx, key(3), world));
        assert!(r.is_running() && r.progress().is_none(), "nothing yet, and nothing waited for");
        let seen = finish(&mut r);
        assert!(!seen.is_empty() && seen.windows(2).all(|w| w[1] > w[0]), "{seen:?}");
        let p = r.progress().unwrap().clone();
        assert!(p.done() && !r.failed());
        assert_eq!(p, simulate(&plan(), &world(), key(3).config));
        // the same key again: nothing to do, and the world isn't built
        assert!(!r.ensure(&ctx, key(3), || panic!("built again")));
    }

    #[test]
    fn a_change_starts_again_and_the_old_numbers_never_come_back() {
        let ctx = egui::Context::default();
        let mut r = McRunner::default();
        r.ensure(&ctx, key(3), world);
        let old = r.cancel.clone();
        assert!(r.ensure(&ctx, key(4), world));
        assert!(old.load(Ordering::Relaxed), "the old run is told to stop");
        finish(&mut r);
        assert_eq!(r.progress(), Some(&simulate(&plan(), &world(), key(4).config)));
        // another engage mode is another run too
        let mut k = key(4);
        k.config.engage_mode = EngageMode::ResolveFight;
        assert!(r.ensure(&ctx, k.clone(), world));
        finish(&mut r);
        assert_eq!(r.progress(), Some(&simulate(&plan(), &world(), k.config)));
        // stopping keeps what was there; a reset starts over even for the same key
        r.stop();
        assert!(r.progress().is_some() && !r.is_running());
        r.reset();
        assert!(r.progress().is_none() && r.ensure(&ctx, k, world));
    }

    #[test]
    fn a_worker_that_dies_is_reported() {
        let ctx = egui::Context::default();
        let mut r = McRunner::default();
        r.ensure(&ctx, key(3), || panic!("no world"));
        finish(&mut r);
        assert!(r.failed() && r.progress().is_none());
    }

    #[test]
    fn the_panel_and_the_overlay_draw() {
        let ctx = egui::Context::default();
        let mut r = McRunner::default();
        r.ensure(&ctx, key(3), world);
        finish(&mut r);
        let mut config = key(3).config;
        let mut changed = true;
        ctx.run_ui(Default::default(), |ui| {
            changed = draw_mc_controls_and_results(ui, &mut config, &r);
            let painter = ui.painter().clone();
            draw_mc_confidence_bands(&painter, r.progress().unwrap(), |x, y| Some(Pos2::new(x, y)), |pts| vec![pts.iter().map(|p| Pos2::new(p.0, p.1)).collect()]);
        }).textures_delta.clear();
        assert!(!changed, "drawing alone changes nothing");
        assert_ne!(next_seed(3), 3);
        assert_eq!(next_seed(3), next_seed(3));
    }
}
