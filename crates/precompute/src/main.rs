//! squadprob-precompute: runs on the homeserver after `tools/build_data.py`. For every map variant in a
//! built data directory it classifies terrain from the minimap and heightmap (the same code the app
//! runs), computes an exposure grid and reads the roads off the minimap; for every layer it computes travel
//! distances from each main.
//! Output goes to `<data>/precomputed/` (format in `squadprob_core::precomputed`). Unchanged inputs are
//! skipped unless `--force`.
//!
//!   squadprob-precompute --data ~/squadprob-data/build [--only narva,albasrah] [--force]

mod detect;
mod traced;

use squadprob_core::data::{decode_heights, IndexEntry, Layer, VariantMeta};
use squadprob_core::grid::{Grid, Mobility};
use squadprob_core::precomputed::*;
use squadprob_core::roads::Roads;
use squadprob_core::rules::Config;
use squadprob_core::terrain::{self, TerrainMap};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Name, size and FNV-1a hash of a file's bytes: unchanged inputs are skipped even after a rebuild
/// rewrote them.
fn file_sig(p: &Path) -> String {
    match std::fs::read(p) {
        Ok(b) => {
            let mut h: u64 = 0xcbf29ce484222325;
            for x in &b {
                h ^= *x as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            format!("{}:{}:{h:016x}", p.file_name().and_then(|n| n.to_str()).unwrap_or("?"), b.len())
        }
        Err(_) => "-".into(),
    }
}

struct Args {
    data: PathBuf,
    only: Option<Vec<String>>,
    force: bool,
}

fn args() -> Result<Args, String> {
    let mut a = Args { data: PathBuf::new(), only: None, force: false };
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        match x.as_str() {
            "--data" => a.data = PathBuf::from(it.next().ok_or("--data needs a path")?),
            "--only" => a.only = Some(it.next().ok_or("--only needs a list")?.to_lowercase().split(',').map(String::from).collect()),
            "--force" => a.force = true,
            "-h" | "--help" => return Err("usage: squadprob-precompute --data <build dir> [--only map,...] [--force]".into()),
            _ => return Err(format!("unknown argument {x}")),
        }
    }
    if a.data.as_os_str().is_empty() {
        return Err("--data is required".into());
    }
    Ok(a)
}

/// Terrain the same way the app builds it (assets::load_match): minimap resized to RES, then classify.
fn classify(data: &Path, meta: &VariantMeta, heights: Option<(&[f32], usize, usize)>) -> TerrainMap {
    let Some(img) = &meta.image else { return TerrainMap::empty() };
    let p = data.join("variants").join(&meta.id).join(&img.file);
    match image::open(&p) {
        Ok(i) => {
            let small = i.resize_exact(terrain::RES as u32, terrain::RES as u32, image::imageops::FilterType::Triangle).to_rgb8();
            terrain::classify(small.as_raw(), heights)
        }
        Err(e) => {
            eprintln!("  {}: {e}", p.display());
            TerrainMap::empty()
        }
    }
}

/// The variant's roads, read again only when the picture, the borders or the detector changed.
fn roads(a: &Args, meta: &VariantMeta, hs: Option<(&[f32], usize, usize)>, out: &Path, layers: &[String]) -> Result<(Option<Roads>, bool), String> {
    let mpath = out.join("manifest.json");
    let mut m: VariantManifest = std::fs::read(&mpath)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()))
        .map_err(|e| format!("{}: {e}", mpath.display()))?;
    let (Some(img), Some(colours)) = (&meta.image, detect::palette(&meta.map_id)) else {
        return Ok((None, false));
    };
    let mut borders: Vec<Vec<(f32, f32)>> = Vec::new();
    for raw in layers {
        let l = std::fs::read(a.data.join("layers").join(format!("{raw}.json"))).ok().and_then(|b| serde_json::from_slice::<Layer>(&b).ok());
        if let Some(l) = l.filter(|l| l.border.len() >= 3 && !borders.contains(&l.border)) {
            borders.push(l.border);
        }
    }
    let inputs = format!("v{} {} {colours:?} {borders:?}", detect::VERSION, m.inputs);
    if !a.force && m.roads_inputs == inputs {
        if let Some(r) = std::fs::read(out.join("roads.json")).ok().and_then(|b| Roads::decode(&b)) {
            return Ok((Some(r), false));
        }
    }
    let p = a.data.join("variants").join(&meta.id).join(&img.file);
    let (w, h) = detect::working_size(meta.width, meta.height);
    let dyn_img = image::open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let wet = meta.world_corners.and_then(|corners| {
        let rgba = dyn_img.to_rgba8();
        squadprob_core::water::find(&meta.map_id, (rgba.as_raw(), rgba.width() as usize, rgba.height() as usize), hs, corners)
    });
    let rgb = dyn_img
        .resize_exact(w as u32, h as u32, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let water_ref = wet.as_deref().map(|m| (m, squadprob_core::water::RES));
    let r = detect::detect(rgb.as_raw(), (w, h), (meta.width, meta.height), &borders, colours, traced::traced(&meta.map_id), water_ref);
    let qa = squadprob_core::water::hydrology::check_map_qa(&r.lines, water_ref, hs, meta.width, meta.height);
    if qa.disconnected_road_islands > 0 || qa.unmapped_basins > 0 || qa.anomalous_bridge_jumps > 0 {
        eprintln!(
            "  qa {}: {} disconnected road islands, {} unmapped hydrology basins, {} bridge slope jumps",
            meta.id, qa.disconnected_road_islands, qa.unmapped_basins, qa.anomalous_bridge_jumps
        );
    }
    write(&out.join("roads.json"), &r.encode())?;
    m.roads = Some("roads.json".into());
    m.roads_inputs = inputs;
    write(&mpath, serde_json::to_string_pretty(&m).unwrap().as_bytes())?;
    Ok((Some(r), true))
}

fn variant(a: &Args, vid: &str, layers: &[String]) -> Result<(usize, usize), String> {
    let vdir = a.data.join("variants").join(vid);
    let meta: VariantMeta = serde_json::from_slice(&std::fs::read(vdir.join("meta.json")).map_err(|e| format!("{vid} meta: {e}"))?)
        .map_err(|e| format!("{vid} meta: {e}"))?;
    let out = a.data.join("precomputed").join("variants").join(vid);
    let inputs = format!(
        "format{FORMAT} {} {}",
        meta.image.as_ref().map(|f| file_sig(&vdir.join(&f.file))).unwrap_or_else(|| "-".into()),
        meta.heightmap.as_ref().map(|h| file_sig(&vdir.join(&h.file))).unwrap_or_else(|| "-".into()),
    );
    let old: Option<VariantManifest> = std::fs::read(out.join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let heights = meta.heightmap.as_ref().and_then(|h| {
        let b = std::fs::read(vdir.join(&h.file)).ok()?;
        decode_heights(&b, h.w, h.h).map(|v| (v, h.w, h.h))
    });
    let hs = heights.as_ref().map(|(v, w, h)| (v.as_slice(), *w, *h));
    let fresh = !a.force && old.as_ref().is_some_and(|m| m.inputs == inputs && m.format == FORMAT);
    let terr = if fresh {
        std::fs::read(out.join("terrain.bin")).ok().and_then(|b| decode_terrain(&b, terrain::RES))
    } else {
        None
    };
    let (terr, variant_built) = match terr {
        Some(t) => (t, false),
        None => {
            let t = classify(&a.data, &meta, hs);
            write(&out.join("terrain.bin"), &encode_terrain(&t))?;
            let p = ExposureParams::default();
            let exposure = hs.map(|h| {
                let e = squadprob_core::precomputed::exposure(meta.width, meta.height, h, &t, p);
                write(&out.join("exposure.bin"), &e).map(|_| ExposureInfo {
                    file: "exposure.bin".into(),
                    res: p.res,
                    range_m: p.range_m,
                    observer_spacing_m: p.observer_spacing_m,
                    eye_m: p.eye_m,
                })
            });
            let exposure = match exposure {
                Some(r) => Some(r?),
                None => None,
            };
            let m = VariantManifest {
                format: FORMAT,
                variant: vid.to_string(),
                built: now(),
                inputs: inputs.clone(),
                terrain: Some(FileGrid { file: "terrain.bin".into(), res: terrain::RES }),
                exposure,
                roads: None,
                roads_inputs: String::new(),
            };
            write(&out.join("manifest.json"), serde_json::to_string_pretty(&m).unwrap().as_bytes())?;
            (t, true)
        }
    };
    let (roads, roads_built) = roads(a, &meta, hs, &out, layers)?;
    let variant_built = variant_built || roads_built;
    // layers: travel distance from each main, on the app's default grid
    let cfg = Config::default();
    let mut built = 0;
    for raw in layers {
        let lpath = a.data.join("layers").join(format!("{raw}.json"));
        let lm_path = a.data.join("precomputed").join("layers").join(format!("{raw}.json"));
        let layer_sig = file_sig(&lpath);
        if !variant_built && !a.force {
            if let Some(old) = std::fs::read(&lm_path).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) {
                if current(&old, &layer_sig) {
                    continue;
                }
            }
        }
        let layer: Layer = match std::fs::read(&lpath).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("  layer {raw}: {e}");
                continue;
            }
        };
        let mut grid = Grid::build(&meta, hs, &terr, &layer.border, &cfg);
        if let Some(r) = &roads {
            grid.apply_roads(r, &cfg);
        }
        let mut travel = Vec::new();
        for team in [1u8, 2] {
            let Some(main) = layer.main_of(team) else { continue };
            let d = grid.geodesic(main.x, main.y, Mobility::Infantry);
            let file = format!("{raw}/main_t{team}_inf.u16");
            write(&a.data.join("precomputed").join("layers").join(&file), &encode_travel(&d))?;
            travel.push(TravelFile { team, mode: "infantry".into(), x: main.x, y: main.y, file });
        }
        let m = LayerManifest {
            format: FORMAT,
            layer: raw.clone(),
            variant: vid.to_string(),
            built: now(),
            w: grid.w,
            h: grid.h,
            cell: grid.cell,
            scale: TRAVEL_SCALE,
            roads: roads.is_some(),
            movement: MOVEMENT,
            travel,
        };
        let mut v = serde_json::to_value(&m).unwrap();
        v["layer_sig"] = serde_json::Value::String(layer_sig);
        write(&lm_path, serde_json::to_string_pretty(&v).unwrap().as_bytes())?;
        built += 1;
    }
    Ok((variant_built as usize, built))
}

/// Whether a layer's travel grids are still good: same layer file, same walking rules.
fn current(old: &serde_json::Value, layer_sig: &str) -> bool {
    old.get("layer_sig").and_then(|v| v.as_str()) == Some(layer_sig) && old.get("movement").and_then(|v| v.as_u64()) == Some(MOVEMENT as u64)
}

fn main() {
    let a = match args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let index: Vec<IndexEntry> = match std::fs::read(a.data.join("index.json")).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("index.json: {e}");
            std::process::exit(1);
        }
    };
    let jobs: Vec<(String, Vec<String>)> = index
        .iter()
        .filter(|e| a.only.as_ref().is_none_or(|o| o.iter().any(|m| e.map_id.to_lowercase().contains(m.as_str()))))
        .flat_map(|e| e.variants.iter().map(|v| (v.id.clone(), v.layers.iter().map(|l| l.raw_name.clone()).collect())))
        .collect();
    let t0 = Instant::now();
    // variants one at a time (exposure is parallel inside); layers within a variant sequential
    let results: Vec<_> = jobs
        .iter()
        .map(|(vid, layers)| {
            let t = Instant::now();
            let r = variant(&a, vid, layers);
            match &r {
                Ok((v, l)) => println!("{vid}: variant {}, {l} layer(s) in {:.1}s", if *v == 1 { "built" } else { "fresh" }, t.elapsed().as_secs_f32()),
                Err(e) => eprintln!("{vid}: {e}"),
            }
            r
        })
        .collect();
    let failed = results.iter().filter(|r| r.is_err()).count();
    let (v, l) = results.iter().flatten().fold((0, 0), |acc, (v, l)| (acc.0 + v, acc.1 + l));
    println!("done: {v} variant(s) and {l} layer(s) built, {failed} failed, {:.0}s", t0.elapsed().as_secs_f32());
    if failed > 0 {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn travel_grids_are_rebuilt_when_the_walking_rules_change() {
        let j = |m: Option<u32>| serde_json::json!({"layer_sig": "a", "movement": m});
        assert!(current(&j(Some(MOVEMENT)), "a"));
        assert!(!current(&j(Some(MOVEMENT)), "b"));
        assert!(!current(&j(Some(MOVEMENT - 1)), "a"));
        assert!(!current(&serde_json::json!({"layer_sig": "a"}), "a"), "files from before it was written down");
    }
}
