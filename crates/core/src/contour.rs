//! Contour lines and sight wedges for the Model Lens (#442): pure geometry, so the app only draws.

use std::f32::consts::TAU;

/// A line piece in map metres.
pub type Seg = ((f32, f32), (f32, f32));

/// The pieces of the line where `vals` (one per cell of a `w` × `h` grid of `cell` m, row by row, a cell's value at its
/// centre) crosses `level`, by marching squares sampled every `stride` cells. Squares touching a value that is not
/// finite (unreachable ground) are skipped, so the line stops at walls and water instead of running through them.
pub fn level_segments(vals: &[f32], w: usize, h: usize, cell: f32, stride: usize, level: f32) -> Vec<Seg> {
    let mut out = Vec::new();
    let s = stride.max(1);
    if w < s + 1 || h < s + 1 || vals.len() < w * h {
        return out;
    }
    let pos = |i: usize, j: usize| ((i as f32 + 0.5) * cell, (j as f32 + 0.5) * cell);
    let mut j = 0;
    while j + s < h {
        let mut i = 0;
        while i + s < w {
            // corners clockwise from the north-west
            let c = [(i, j), (i + s, j), (i + s, j + s), (i, j + s)];
            let v = c.map(|(a, b)| vals[b * w + a]);
            if v.iter().all(|x| x.is_finite()) {
                let above = |k: usize| v[k] >= level;
                let mut hits: Vec<(f32, f32)> = Vec::with_capacity(4);
                for k in 0..4 {
                    let n = (k + 1) % 4;
                    if above(k) != above(n) {
                        let f = (level - v[k]) / (v[n] - v[k]);
                        let (p, q) = (pos(c[k].0, c[k].1), pos(c[n].0, c[n].1));
                        hits.push((p.0 + (q.0 - p.0) * f, p.1 + (q.1 - p.1) * f));
                    }
                }
                // 2 crossings: one piece; 4 (a saddle): two pieces, split by the corner values
                match hits.len() {
                    2 => out.push((hits[0], hits[1])),
                    4 => {
                        out.push((hits[0], hits[1]));
                        out.push((hits[2], hits[3]));
                    }
                    _ => {}
                }
            }
            i += s;
        }
        j += s;
    }
    out
}

/// The outline of a sight wedge: the apex, then points along an arc of `r` m on either side of `heading`
/// (radians, clockwise from east, as marks use) by `half` radians, `steps` pieces. Closed by the caller.
pub fn wedge(apex: (f32, f32), heading: f32, half: f32, r: f32, steps: usize) -> Vec<(f32, f32)> {
    let n = steps.max(1);
    let mut pts = vec![apex];
    for k in 0..=n {
        let a = heading - half + 2.0 * half * k as f32 / n as f32;
        pts.push((apex.0 + r * a.cos(), apex.1 + r * a.sin()));
    }
    pts
}

/// A full circle's outline, for a sight range with no direction.
pub fn circle(c: (f32, f32), r: f32, steps: usize) -> Vec<(f32, f32)> {
    (0..steps.max(3)).map(|k| {
        let a = k as f32 / steps.max(3) as f32 * TAU;
        (c.0 + r * a.cos(), c.1 + r * a.sin())
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cone of distance from the middle of a 21 × 21 grid of 10 m cells: the 50 m line is a ring of that radius.
    #[test]
    fn level_line_follows_the_distance_ring() {
        let (w, h, cell) = (21usize, 21usize, 10.0f32);
        let c = (10.5 * cell, 10.5 * cell);
        let vals: Vec<f32> = (0..w * h).map(|k| ((((k % w) as f32 + 0.5) * cell - c.0).hypot(((k / w) as f32 + 0.5) * cell - c.1))).collect();
        let segs = level_segments(&vals, w, h, cell, 1, 50.0);
        assert!(segs.len() >= 20);
        for (a, b) in &segs {
            for p in [a, b] {
                let d = (p.0 - c.0).hypot(p.1 - c.1);
                // linear interpolation of a cone: within a few metres of the true ring
                assert!((d - 50.0).abs() < 2.5, "{d}");
            }
        }
    }

    #[test]
    fn level_line_skips_unreachable_squares_and_flat_grids() {
        let mut vals = vec![0.0f32; 16];
        vals[5] = f32::INFINITY;
        assert!(level_segments(&vals, 4, 4, 10.0, 1, 1.0).is_empty());
        let ramp: Vec<f32> = (0..16).map(|k| (k % 4) as f32 * 10.0).collect();
        // a straight ramp west to east crosses 15 once per row of squares, all on x = 20
        let segs = level_segments(&ramp, 4, 4, 10.0, 1, 15.0);
        assert_eq!(segs.len(), 3);
        assert!(segs.iter().all(|(a, b)| (a.0 - 20.0).abs() < 1e-3 && (b.0 - 20.0).abs() < 1e-3));
        assert!(level_segments(&ramp, 4, 4, 10.0, 1, 500.0).is_empty());
    }

    #[test]
    fn wedge_spans_the_heading() {
        // facing south (+y), 30 degrees each side, 100 m
        let pts = wedge((0.0, 0.0), std::f32::consts::FRAC_PI_2, 30f32.to_radians(), 100.0, 4);
        assert_eq!(pts.len(), 6);
        assert_eq!(pts[0], (0.0, 0.0));
        let mid = pts[3];
        assert!(mid.0.abs() < 1e-3 && (mid.1 - 100.0).abs() < 1e-3);
        assert!(pts[1].0 > 0.0 && pts[5].0 < 0.0, "east edge first, west edge last when facing south");
        assert!(pts[1..].iter().all(|p| (p.0.hypot(p.1) - 100.0).abs() < 1e-3));
    }
}
