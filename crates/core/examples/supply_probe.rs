//! Checks the supply roads (#364) on every layer with road data, for both sides:
//! `cargo run --release -p squadprob-core --example supply_probe -- <data dir> <folder of road files> [taste of the test drivers]`
//! Spots are picked on some simulated drivers and scored on others. Prints the share caught, how close spots
//! come to a protection zone and the time taken.
use rayon::prelude::*;
use squadprob_core::data::*;
use squadprob_core::fobmodel::{Live, Model};
use squadprob_core::grid::Grid;
use squadprob_core::roads::Roads;
use squadprob_core::rules::Config;
use squadprob_core::session::EditState;
use squadprob_core::{supply, terrain};
use std::path::Path;
use std::time::Instant;

struct Case {
    name: String,
    map: String,
    /// Caught by the first one, two and three spots: other drivers, then the forecast's own count of three.
    held_out: [f32; 3],
    own: f32,
    spots: usize,
    margin: f32,
    ms: f32,
}

fn read<T: serde::de::DeserializeOwned>(p: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

fn variant(dir: &Path, roads: &Path, v: &IndexVariant, taste: f32) -> Option<Vec<Case>> {
    let vdir = dir.join("variants").join(&v.id);
    let meta: VariantMeta = read(&vdir.join("meta.json"))?;
    let roads = Roads::decode(&std::fs::read(roads.join(format!("{}.json", v.id))).ok()?)?;
    let heights = meta.heightmap.as_ref().and_then(|h| Some((decode_heights(&std::fs::read(vdir.join(&h.file)).ok()?, h.w, h.h)?, h.w, h.h)));
    let hs = heights.as_ref().map(|(v, w, h)| (v.as_slice(), *w, *h));
    let r = terrain::RES as u32;
    let img = image::open(vdir.join(&meta.image.as_ref()?.file)).ok()?.resize_exact(r, r, image::imageops::FilterType::Triangle).to_rgb8();
    let terr = terrain::classify(img.as_raw(), hs);
    let cfg = Config::default();
    let model = Model::fit(Vec::new(), &v.id, meta.width, meta.height);
    let mut out = Vec::new();
    for l in &v.layers {
        let Some(layer) = read::<Layer>(&dir.join("layers").join(format!("{}.json", l.raw_name))) else { continue };
        let mut g = Grid::build(&meta, hs, &terr, &layer.border, &cfg);
        g.apply_roads(&roads, &cfg);
        for team in [1, 2] {
            let Some(main) = layer.main_of(team) else { continue };
            // nothing marked well into the match: every flag counts
            let ctx = supply::context(&layer, &EditState::default(), 1, team, None, 900.0);
            let live = Live { layer: &layer, t: 900.0, marks: &[], fob_spacing: meta.fob_exclusion, blocked: Some((&g.water, g.w, g.h, g.cell)), arrival: None, guns: &[], past_spawns: &[] };
            let t0 = Instant::now();
            let places = supply::places(&model, &ctx, &live);
            let f = supply::forecast(&g, &roads, &layer, (main.x, main.y), &places, &[], &cfg);
            let ms = t0.elapsed().as_secs_f32() * 1000.0;
            let test = supply::trips(&g, (main.x, main.y), &places, 1000..1024, taste);
            let at: Vec<(f32, f32)> = f.spots.iter().map(|s| (s.x, s.y)).collect();
            let margin = at.iter().flat_map(|p| layer.protection_zones.iter().map(|z| supply::zone_dist(z, p.0, p.1))).fold(f32::INFINITY, f32::min);
            let held_out = [1, 2, 3].map(|n| supply::caught(&g, &test, &at[..at.len().min(n)]));
            out.push(Case { name: format!("{} team {team}", l.raw_name), map: meta.map_id.clone(), held_out, own: f.together, spots: at.len(), margin, ms });
        }
    }
    Some(out)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (dir, roads) = (Path::new(&a[1]), Path::new(&a[2]));
    let taste = a.get(3).and_then(|t| t.parse().ok()).unwrap_or(0.25);
    let index: Vec<IndexEntry> = read(&dir.join("index.json")).expect("index.json");
    let variants: Vec<&IndexVariant> = index.iter().flat_map(|m| &m.variants).collect();
    let cases: Vec<Case> = variants.par_iter().filter_map(|v| variant(dir, roads, v, taste)).flatten().collect();
    let maps: std::collections::HashSet<&str> = cases.iter().map(|c| c.map.as_str()).collect();
    println!("{} cases on {} maps", cases.len(), maps.len());
    let row = |name: &str, f: &dyn Fn(&Case) -> f32| {
        let mut v: Vec<f32> = cases.iter().map(f).collect();
        v.sort_by(f32::total_cmp);
        let q = |p: f32| v[((v.len() - 1) as f32 * p) as usize];
        println!("{name:28} median {:7.2}   10% {:7.2}   90% {:7.2}   least {:7.2}   most {:7.2}", q(0.5), q(0.1), q(0.9), q(0.0), q(1.0));
    };
    row("best spot, other drivers", &|c| c.held_out[0]);
    row("best two", &|c| c.held_out[1]);
    row("best three", &|c| c.held_out[2]);
    row("best three, as forecast", &|c| c.own);
    row("m outside protection zones", &|c| c.margin);
    row("ms", &|c| c.ms);
    for c in cases.iter().filter(|c| c.spots < 3 || c.margin < supply::MAIN_MARGIN) {
        println!("  {}: {} spots, caught {:.2}, margin {:.0}", c.name, c.spots, c.own, c.margin);
    }
}
