//! Times the field on a real layer: `cargo run --release -p squadprob-core --example bench -- <data dir> <layer>`
use squadprob_core::data::*;
use squadprob_core::field::{evaluate, ModelInput};
use squadprob_core::frames::FrameCache;
use squadprob_core::grid::Grid;
use squadprob_core::rules::{Config, Rules};
use squadprob_core::session::*;
use squadprob_core::terrain;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = std::path::Path::new(&a[1]);
    let layer: Layer = serde_json::from_slice(&std::fs::read(dir.join("layers").join(format!("{}.json", a[2]))).unwrap()).unwrap();
    let vdir = dir.join("variants").join(&layer.variant);
    let meta: VariantMeta = serde_json::from_slice(&std::fs::read(vdir.join("meta.json")).unwrap()).unwrap();
    let t0 = Instant::now();
    let img = image::open(vdir.join(&meta.image.as_ref().expect("variant has a map picture").file)).unwrap().resize_exact(512, 512, image::imageops::FilterType::Triangle).to_rgb8();
    let terr = terrain::classify(img.as_raw(), None);
    let cfg = Config::default();
    let grid = Grid::build(&meta, None, &terr, &layer.border, &cfg);
    println!("terrain+grid {:?} ({}x{} cells of {:.1} m)", t0.elapsed(), grid.w, grid.h, grid.cell);
    let mut st = EditState::default();
    let mut id = 1;
    for k in 0..25 {
        let kind = [MarkKind::Seen, MarkKind::Sound, MarkKind::Death, MarkKind::Vehicle, MarkKind::Friendly][k % 5];
        let mut m = Mark::new(id, kind, 800.0 + 100.0 * k as f32, 1500.0 + 60.0 * (k % 7) as f32, 30.0 * k as f32);
        m.count = 1 + (k % 4) as u32;
        st.marks.push(m);
        id += 1;
    }
    st.marks.push(Mark::new(id, MarkKind::Hab, 2500.0, 1200.0, 100.0));
    for k in 0..6 {
        let b = Some(Bearing::new(60.0 * k as f32));
        st.marks.push(Mark { bearing: b, ..Mark::new(id + 1 + k, MarkKind::Bearing, 2000.0, 1800.0 + 50.0 * k as f32, 60.0 * k as f32) });
    }
    let inp = ModelInput {
        grid: Arc::new(grid),
        layer: Arc::new(layer),
        my_team: 1,
        state: Arc::new(st),
        rules: Rules::default(),
        cfg,
        enemy_vehicles: Arc::new(Default::default()),
        enemy_roster: Arc::new(Vec::new()),
        sight: None,
        shapes: Default::default(),
    };
    for t in [600.0, 610.0, 900.0, 1200.0] {
        let t1 = Instant::now();
        let f = evaluate(&inp, t);
        println!("evaluate t={t}: {:?} total={:.1}", t1.elapsed(), f.total);
    }
    let cache = FrameCache::new(std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).saturating_sub(1).max(1));
    let t2 = Instant::now();
    cache.set_input(Arc::new(inp), None);
    cache.set_focus(900.0, 900.0, 1500.0);
    cache.wait_for(900.0, std::time::Duration::from_secs(30));
    println!("first frame at cursor: {:?}", t2.elapsed());
    loop {
        let (r, w) = cache.progress();
        if r == w { break; }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    println!("all {} wanted frames: {:?}", cache.progress().1, t2.elapsed());
}
