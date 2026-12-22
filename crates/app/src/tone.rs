//! Brightness for the map pictures (#174). The game's minimaps are drawn dark, and some much darker
//! than others, so each picture is measured and lifted to the same middle brightness. Pictures that
//! are bright enough already stay as they are. Only what is shown changes: the terrain
//! classification reads the original picture.

/// Middle brightness (0..255) a picture is lifted to.
const TARGET: f32 = 130.0;
/// Darker than this is the empty frame round the map, which says nothing about the ground.
const FRAME: usize = 8;

fn luma(p: &[u8]) -> usize {
    (p[0] as usize * 54 + p[1] as usize * 183 + p[2] as usize * 19) >> 8
}

/// The lookup table that lifts this picture, or None when it is bright enough.
/// First a plain gain, which keeps colours true, as far as the highlights allow; a gamma does the rest.
fn curve(rgba: &[u8]) -> Option<[u8; 256]> {
    let mut hist = [0u32; 256];
    // every 7th pixel is plenty, and keeps a 4096 px picture quick
    for p in rgba.chunks_exact(4).step_by(7) {
        hist[luma(p)] += 1;
    }
    let total: u32 = hist[FRAME..].iter().sum();
    if total == 0 {
        return None;
    }
    let pct = |q: f32| {
        let want = (total as f32 * q) as u32;
        let mut n = 0;
        (FRAME..256).find(|&v| { n += hist[v]; n > want }).unwrap_or(255) as f32
    };
    let (mid, high) = (pct(0.5), pct(0.97));
    if mid >= TARGET {
        return None;
    }
    let gain = (TARGET / mid).min(245.0 / high).clamp(1.0, 3.0);
    let lifted = (mid * gain / 255.0).min(0.99);
    let gamma = ((TARGET / 255.0).ln() / lifted.ln()).clamp(0.6, 1.0);
    Some(std::array::from_fn(|v| ((v as f32 * gain / 255.0).min(1.0).powf(gamma) * 255.0).round() as u8))
}

/// Brighten an RGBA picture in place if it is dark.
pub fn brighten(rgba: &mut [u8]) {
    let Some(lut) = curve(rgba) else { return };
    for p in rgba.chunks_exact_mut(4) {
        for c in &mut p[..3] {
            *c = lut[*c as usize];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(mid: u8, spread: u8) -> Vec<u8> {
        (0..7000u32).flat_map(|i| { let v = mid - spread + (i * 13 % (2 * spread as u32 + 1)) as u8; [v, v, v, 255] }).collect()
    }
    fn mid(p: &[u8]) -> u8 {
        let mut l: Vec<u8> = p.chunks_exact(4).map(|p| luma(p) as u8).collect();
        l.sort();
        l[l.len() / 2]
    }

    #[test]
    fn dark_pictures_reach_the_same_brightness() {
        for m in [42, 60, 90] {
            let mut p = picture(m, 25);
            brighten(&mut p);
            assert!((mid(&p) as f32 - TARGET).abs() < 6.0, "{m} -> {}", mid(&p));
            assert!(p.chunks_exact(4).all(|p| p[3] == 255));
        }
    }

    #[test]
    fn bright_and_empty_pictures_are_left_alone() {
        for orig in [picture(150, 40), vec![0; 4000]] {
            let mut p = orig.clone();
            brighten(&mut p);
            assert_eq!(p, orig);
        }
    }

    #[test]
    fn highlights_keep_their_detail_and_the_frame_does_not_count() {
        // dark ground with bright roofs, inside a black frame
        let mut p = picture(50, 20);
        for (i, px) in p.chunks_exact_mut(4).enumerate() {
            if i % 10 == 0 { let v = 180 + (i / 10 % 40) as u8; px[..3].fill(v); }
        }
        p.extend(vec![0; p.len()]);
        brighten(&mut p);
        let hi: std::collections::BTreeSet<u8> = p.chunks_exact(4).map(|p| p[0]).filter(|v| *v > 200).collect();
        assert!(hi.len() > 20, "roofs clipped to {} levels", hi.len());
        assert_eq!(p[p.len() - 4], 0);
    }
}
