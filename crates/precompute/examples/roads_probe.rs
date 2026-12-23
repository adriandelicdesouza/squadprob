//! Draws the roads the detector finds over the map picture, to check a map's colours by eye.
//!   cargo run --release -p squadprob-precompute --example roads_probe -- <build dir> <out dir> <variant>...

#[path = "../src/detect.rs"]
#[allow(dead_code)]
mod detect;
#[path = "../src/traced.rs"]
mod traced;

use squadprob_core::data::{Layer, VariantMeta};

fn main() {
    let mut a = std::env::args().skip(1);
    let root = std::path::PathBuf::from(a.next().expect("build dir"));
    let out = std::path::PathBuf::from(a.next().expect("out dir"));
    for v in a {
        let d = root.join("variants").join(&v);
        let m: VariantMeta = serde_json::from_slice(&std::fs::read(d.join("meta.json")).unwrap()).unwrap();
        let Some(colours) = detect::palette(&m.map_id) else {
            println!("{v}: no road colours for {}", m.map_id);
            continue;
        };
        let mut borders: Vec<Vec<(f32, f32)>> = vec![];
        for e in std::fs::read_dir(root.join("layers")).unwrap() {
            let l: Layer = serde_json::from_slice(&std::fs::read(e.unwrap().path()).unwrap()).unwrap();
            if l.variant == v && !borders.contains(&l.border) {
                borders.push(l.border);
            }
        }
        let (w, h) = detect::working_size(m.width, m.height);
        let img = image::open(d.join(&m.image.unwrap().file)).unwrap();
        let mut rgb = img.resize_exact(w as u32, h as u32, image::imageops::FilterType::Triangle).to_rgb8();
        let t = std::time::Instant::now();
        let r = detect::detect(rgb.as_raw(), (w, h), (m.width, m.height), &borders, colours, traced::traced(&m.map_id), None);
        let km: f32 = r.lines.iter().flat_map(|l| l.windows(2)).map(|s| (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1)).sum::<f32>() / 1000.0;
        println!("{v}: {} roads, {km:.1} km, {:.1}s", r.lines.len(), t.elapsed().as_secs_f32());
        rgb.pixels_mut().for_each(|p| p.0 = p.0.map(|c| c / 2));
        for s in r.lines.iter().flat_map(|l| l.windows(2)) {
            let k = ((s[1].0 - s[0].0).hypot(s[1].1 - s[0].1) as usize).max(1);
            for i in 0..=k {
                let f = i as f32 / k as f32;
                let (x, y) = ((s[0].0 + (s[1].0 - s[0].0) * f) / m.width * w as f32, (s[0].1 + (s[1].1 - s[0].1) * f) / m.height * h as f32);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1)] {
                    let (x, y) = (x as u32 + dx, y as u32 + dy);
                    if x < w as u32 && y < h as u32 {
                        rgb.put_pixel(x, y, image::Rgb([255, 60, 60]));
                    }
                }
            }
        }
        rgb.save(out.join(format!("{v}.png"))).unwrap();
    }
}
