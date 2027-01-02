//! Draws every map in a data folder with the redrawn style and measures it against the game's own
//! picture (#174). Needs the game data, which isn't in the repository, so it only runs when asked:
//!
//!   TOPO_DATA=<folder with variants/ and scenery/> TOPO_OUT=<folder> [TOPO_ONLY=narva,mestia] \
//!       cargo test --release -p squadprob draw_every_map -- --ignored --nocapture

use crate::scenery;
use squadprob_core::{data::VariantMeta, topo, water};
use std::path::PathBuf;

const SIDE: usize = 4096;
/// Furthest shift tried, pixels.
const REACH: isize = 12;

/// The shift (pixels) at which `mask` lines up best with `signal`, how much better that is than the
/// average shift (standard deviations), and how the unshifted one compares with the best (0..1).
fn best_shift(mask: &[u32], signal: &[f32], w: usize, h: usize) -> (isize, isize, f32, f32) {
    let r = REACH;
    let score = |dx: isize, dy: isize| {
        let (mut s, mut n) = (0f64, 0u32);
        for &i in mask {
            let (x, y) = ((i as usize % w) as isize + dx, (i as usize / w) as isize + dy);
            if x >= 0 && y >= 0 && x < w as isize && y < h as isize {
                s += signal[y as usize * w + x as usize] as f64;
                n += 1;
            }
        }
        (s / n.max(1) as f64) as f32
    };
    let all: Vec<(isize, isize, f32)> = (-r..=r).flat_map(|dy| (-r..=r).map(move |dx| (dx, dy))).map(|(dx, dy)| (dx, dy, score(dx, dy))).collect();
    let mean = all.iter().map(|a| a.2).sum::<f32>() / all.len() as f32;
    let dev = (all.iter().map(|a| (a.2 - mean).powi(2)).sum::<f32>() / all.len() as f32).sqrt().max(1e-9);
    let b = all.iter().copied().max_by(|a, b| a.2.total_cmp(&b.2)).unwrap();
    let here = all.iter().find(|a| a.0 == 0 && a.1 == 0).unwrap().2;
    (b.0, b.1, (b.2 - mean) / dev, (here - mean) / (b.2 - mean).max(1e-9))
}

/// Every `n`th entry, so a map with many takes no longer than one with few.
fn thin(v: Vec<u32>, n: usize) -> Vec<u32> {
    let k = v.len().div_ceil(n).max(1);
    v.into_iter().step_by(k).collect()
}

fn gray(rgba: &[u8]) -> Vec<f32> {
    rgba.chunks_exact(4).map(|c| 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32).collect()
}

/// The heightmap that comes with a match.
fn heights(dir: &std::path::Path, m: &VariantMeta) -> Option<(Vec<f32>, usize, usize)> {
    let h = m.heightmap.as_ref()?;
    let b = std::fs::read(dir.join("variants").join(&m.id).join(&h.file)).ok()?;
    Some((b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(), h.w, h.h))
}

/// Traced roads (TOPO_ROADS holds <variant id>.json with lines of decimetres).
fn lines(id: &str) -> Vec<Vec<(f32, f32)>> {
    let read = || -> Option<Vec<Vec<(f32, f32)>>> {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(PathBuf::from(std::env::var("TOPO_ROADS").ok()?).join(format!("{id}.json"))).ok()?).ok()?;
        let line = |l: &serde_json::Value| -> Option<Vec<(f32, f32)>> {
            let n: Vec<f32> = l.as_array()?.iter().filter_map(|v| v.as_f64()).map(|v| v as f32 / 10.0).collect();
            Some(n.chunks_exact(2).map(|p| (p[0], p[1])).collect())
        };
        Some(v["lines"].as_array()?.iter().filter_map(line).collect())
    };
    read().unwrap_or_default()
}

#[test]
#[ignore = "needs the game data"]
fn draw_every_map() {
    let dir = PathBuf::from(std::env::var("TOPO_DATA").expect("TOPO_DATA"));
    let out = PathBuf::from(std::env::var("TOPO_OUT").expect("TOPO_OUT"));
    let only: Option<Vec<String>> = std::env::var("TOPO_ONLY").ok().map(|s| s.to_lowercase().split(',').map(String::from).collect());
    std::fs::create_dir_all(&out).unwrap();
    let remote = crate::net::Remote::new("", Default::default(), Some(dir.clone()), &crate::store::Paths { root: out.join("cache") });
    let mut metas: Vec<VariantMeta> = std::fs::read_dir(dir.join("variants"))
        .unwrap()
        .filter_map(|e| serde_json::from_slice(&std::fs::read(e.ok()?.path().join("meta.json")).ok()?).ok())
        .filter(|m: &VariantMeta| m.image.is_some() && m.world_corners.is_some())
        .collect();
    // the variant that shows most of the map
    metas.sort_by(|a, b| a.map_id.cmp(&b.map_id).then(b.squadcalc3d.is_some().cmp(&a.squadcalc3d.is_some())).then((b.width * b.height).total_cmp(&(a.width * a.height))));
    metas.dedup_by(|a, b| a.map_id == b.map_id);
    println!("map,metres,seconds,trees,tris,step,tree_dx,tree_dy,tree_sigma,tree_here,bld_dx,bld_dy,bld_sigma,bld_here,contour_err_m,contour_max_m,water,note");
    for m in metas {
        if only.as_ref().is_some_and(|o| !o.contains(&m.map_id.to_lowercase())) {
            continue;
        }
        let (w, h, corners) = (m.width, m.height, m.world_corners.unwrap());
        // a map without 3D data is drawn from its picture and its coarse heightmap, as the app does
        let b = match m.squadcalc3d.clone() {
            Some(f) => scenery::load(&remote, &m.map_id, w, h, corners, None, Some(f), &[]).map(|b| (b.plan, b.note)),
            None => Ok((std::sync::Arc::new(scenery::Plan { ground: heights(&dir, &m), ..Default::default() }), None)),
        };
        let (plan, note) = match b {
            Ok(b) => b,
            Err(e) => {
                println!("{},failed: {e}", m.map_id);
                continue;
            }
        };
        // the picture the app draws from
        let full = match image::open(dir.join("variants").join(&m.id).join(&m.image.as_ref().unwrap().file)) {
            Ok(p) => p.to_rgba8(),
            Err(e) => {
                println!("{},no picture: {e}", m.map_id);
                continue;
            }
        };
        let hs = plan.ground.as_ref().map(|(v, a, c)| (v.as_slice(), *a, *c));
        let picture = (full.as_raw().as_slice(), full.width() as usize, full.height() as usize);
        let wet = water::find(&m.map_id, picture, hs, corners);
        let roads = topo::roads(&lines(&m.id), Some(picture), w, h);
        let road_lines: Vec<Vec<(f32, f32)>> = roads.iter().map(|r| r.points.clone()).collect();
        let qa = water::hydrology::check_map_qa(&road_lines, wet.as_deref().map(|m| (m, water::RES)), hs, w, h);
        if qa.disconnected_road_islands > 0 || qa.unmapped_basins > 0 || qa.anomalous_bridge_jumps > 0 {
            println!("{},qa:islands={},unmapped_basins={},bridge_jumps={}", m.map_id, qa.disconnected_road_islands, qa.unmapped_basins, qa.anomalous_bridge_jumps);
        }
        let scene = topo::Scene {
            width: w,
            height: h,
            picture: Some(picture),
            heights: hs,
            water: wet.as_deref().map(|m| (m, water::RES)),
            trees: &plan.trees,
            buildings: &plan.buildings,
            roads: &roads,
            paved: &[],
            playable: None,
            border: &[],
            slope_limit: squadprob_core::rules::Config::default().slope_limit,
        };
        if std::env::var("TOPO_TREES").is_ok() {
            let flat: Vec<u8> = plan.trees.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
            std::fs::write(out.join(format!("{}_trees.bin", m.map_id)), flat).unwrap();
        }
        let t0 = std::time::Instant::now();
        let (day, pw, ph) = topo::render(&scene, SIDE, &topo::DAY);
        let secs = t0.elapsed().as_secs_f32();
        let save = |n: &str, px: &[u8]| {
            let i = image::RgbaImage::from_raw(pw as u32, ph as u32, px.to_vec()).unwrap();
            image::DynamicImage::ImageRgba8(i).to_rgb8().save(out.join(format!("{}_{n}.png", m.map_id))).unwrap();
        };
        save("day", &day);
        let shown = image::imageops::resize(&full, pw as u32, ph as u32, image::imageops::FilterType::Triangle);
        save("real", shown.as_raw());

        // against the real picture: crowns are darker than what is round them, building outlines sit on
        // its strongest edges
        let k = pw as f32 / w;
        let g = gray(shown.as_raw());
        let at = |x: usize, y: usize| g[y.min(ph - 1) * pw + x.min(pw - 1)];
        let mut edge = vec![0f32; pw * ph];
        let mut dark = vec![0f32; pw * ph];
        let d = (6.0 * k) as usize;
        for y in d..ph - d {
            for x in d..pw - d {
                edge[y * pw + x] = (at(x + 1, y) - at(x - 1, y)).hypot(at(x, y + 1) - at(x, y - 1)).min(80.0);
                dark[y * pw + x] = ((at(x + d, y) + at(x - d, y) + at(x, y + d) + at(x, y - d)) * 0.25 - at(x, y)).clamp(-60.0, 60.0);
            }
        }
        let inside = |x: f32, y: f32| x > 0.0 && y > 0.0 && x < pw as f32 && y < ph as f32;
        let crowns: Vec<u32> = plan.trees.iter().filter(|t| t[2] > 1.0 && inside(t[0] * k, t[1] * k)).map(|t| (t[1] * k) as u32 * pw as u32 + (t[0] * k) as u32).collect();
        // where the drawing without anything but buildings turns dark is the buildings' outline
        let bare = topo::Scene { picture: None, heights: None, water: None, trees: &[], roads: &[], ..scene };
        let (bimg, _, _) = topo::render(&bare, SIDE, &topo::DAY);
        let roof = gray(&bimg);
        let outline: Vec<u32> = (0..pw * ph).filter(|&i| i % pw > 0 && i > pw && (roof[i] < 100.0) != (roof[i - 1] < 100.0) || i > pw && (roof[i] < 100.0) != (roof[i - pw] < 100.0)).map(|i| i as u32).collect();
        let (n_trees, n_tris) = (plan.trees.len(), plan.buildings.len());
        let t = best_shift(&thin(crowns, 60_000), &dark, pw, ph);
        let o = best_shift(&thin(outline, 60_000), &edge, pw, ph);

        // the ground's height under the drawn index contours, against the heights as stored
        let (mut errs, mut step, mut far) = (Vec::new(), 0.0, [0u32; 64]);
        if let Some(hs) = hs {
            let (lo, hi) = hs.0.iter().step_by(7).fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
            step = topo::contour_step((hi - lo).max(1.0));
            let lines = topo::contour_lines(&scene);
            for l in &lines.major {
                let (x, y) = ((l[0] + l[2]) * 0.5 / w, (l[1] + l[3]) * 0.5 / h);
                let z = topo::height_at(hs, x, y) / (step * 5.0);
                errs.push((z - z.round()).abs() * step * 5.0);
                far[((y * 8.0) as usize).min(7) * 8 + ((x * 8.0) as usize).min(7)] += (errs[errs.len() - 1] > step) as u32;
            }
            errs.sort_by(|a, b| a.total_cmp(b));
        }
        if std::env::var("TOPO_FAR").is_ok() {
            far.chunks(8).for_each(|r| println!("far {r:?}"));
        }
        let q = |f: f32| errs.get(((errs.len().max(1) - 1) as f32 * f) as usize).copied().unwrap_or(f32::NAN);
        let water = wet.as_ref().map_or(0.0, |w| w.iter().filter(|w| **w).count() as f32 / w.len() as f32);
        println!(
            "{},{w:.0}x{h:.0},{secs:.1},{n_trees},{n_tris},{step},{:.1},{:.1},{:.1},{:.2},{:.1},{:.1},{:.1},{:.2},{:.2},{:.2},{:.3},{}",
            m.map_id,
            t.0 as f32 / k, t.1 as f32 / k, t.2, t.3,
            o.0 as f32 / k, o.1 as f32 / k, o.2, o.3,
            q(0.5), q(0.95), water,
            note.clone().unwrap_or_default().replace(',', ";")
        );
    }
}

/// Paints the water found on every map's largest picture, to look at.
#[test]
#[ignore = "needs the game data"]
fn mark_every_water() {
    let dir = PathBuf::from(std::env::var("TOPO_DATA").expect("TOPO_DATA"));
    let out = PathBuf::from(std::env::var("TOPO_OUT").expect("TOPO_OUT"));
    let only: Option<Vec<String>> = std::env::var("TOPO_ONLY").ok().map(|s| s.to_lowercase().split(',').map(String::from).collect());
    let mut metas: Vec<VariantMeta> = std::fs::read_dir(dir.join("variants"))
        .unwrap()
        .filter_map(|e| serde_json::from_slice(&std::fs::read(e.ok()?.path().join("meta.json")).ok()?).ok())
        .filter(|m: &VariantMeta| m.image.is_some() && m.world_corners.is_some() && only.as_ref().is_none_or(|o| o.contains(&m.map_id.to_lowercase())))
        .collect();
    metas.sort_by(|a, b| a.map_id.cmp(&b.map_id).then(b.squadcalc3d.is_some().cmp(&a.squadcalc3d.is_some())).then((b.width * b.height).total_cmp(&(a.width * a.height))));
    metas.dedup_by(|a, b| a.map_id == b.map_id);
    metas.iter().for_each(|m| {
        let d = dir.join("variants").join(&m.id);
        let img = image::open(d.join(&m.image.as_ref().unwrap().file)).unwrap().to_rgba8();
        let heights = heights(&dir, m);
        let t = std::time::Instant::now();
        let hs = heights.as_ref().map(|(v, a, b)| (v.as_slice(), *a, *b));
        let Some(wet) = water::find(&m.map_id, (img.as_raw(), img.width() as usize, img.height() as usize), hs, m.world_corners.unwrap()) else {
            println!("{}: none marked", m.map_id);
            return;
        };
        let n = water::RES as u32;
        println!("{}: {:.4} in {:.1} s", m.map_id, wet.iter().filter(|w| **w).count() as f32 / wet.len() as f32, t.elapsed().as_secs_f32());
        let mut show = image::DynamicImage::ImageRgba8(image::imageops::resize(&img, n, n, image::imageops::FilterType::Triangle)).to_rgb8();
        let mid = { let mut l: Vec<u8> = show.pixels().step_by(31).map(|p| p[1]).collect(); l.sort(); l[l.len() / 2].max(40) as f32 };
        for (p, w) in show.pixels_mut().zip(&wet) {
            p.0 = p.0.map(|c| (c as f32 * 130.0 / mid).min(255.0) as u8);
            if *w {
                p.0 = [p[0] / 3, p[1] / 3 + 70, p[2] / 3 + 170];
            }
        }
        show.save(out.join(format!("water_{}.jpg", m.map_id))).unwrap();
    });
}
