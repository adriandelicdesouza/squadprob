//! Capture zones as see-through volumes in the 3D view (#119): every piece of a zone as the shape the
//! game uses (sphere, box, flat-lying capsule), at its real height when the layer data has it. Built
//! as plain triangles for view3d's zone pipeline, which depth-tests them against the terrain and the
//! buildings and lights their edges.

use crate::scenery::SVertex;
use crate::view3d::Ground;
use squadprob_core::data::Shape;
use std::f32::consts::{PI, TAU};

/// Half height of a box whose data has none (the game's usual 30 m).
const BOX_HZ: f32 = 30.0;

/// Ground height to add to a piece's game z: the median over the pieces that carry a z of
/// (ground under the centre - z), so a typical zone centre sits on the ground. None without any z.
pub fn datum(ground: &Ground, pieces: &[&Shape]) -> Option<f32> {
    let mut d: Vec<f32> = pieces.iter().filter_map(|s| {
        let (x, y) = s.centre();
        s.z().map(|z| ground.at(x, y) - z)
    }).collect();
    if d.is_empty() {
        return None;
    }
    d.sort_by(|a, b| a.total_cmp(b));
    Some(d[d.len() / 2])
}

/// Triangles for one piece in `color` (sRGB with alpha). `datum` from [`datum`].
pub fn piece(ground: &Ground, s: &Shape, datum: Option<f32>, color: [u8; 4], out: &mut Vec<SVertex>) {
    let (cx, cy) = s.centre();
    let anchor = ground.at(cx, cy);
    // centre height above the heightmap's lowest point
    let h = match (s.z(), datum) {
        (Some(z), Some(d)) => z + d,
        _ => anchor,
    };
    let v = |x: f32, up: f32, y: f32| SVertex { pos: [x, up, y], anchor, color };
    let mut quad = |a: SVertex, b: SVertex, c: SVertex, d: SVertex| out.extend_from_slice(&[a, b, c, a, c, d]);
    match *s {
        Shape::Circle { x, y, r, .. } => {
            let (seg, rings) = (32usize, 16usize);
            let p = |i: usize, j: usize| {
                let (a, b) = (i as f32 / seg as f32 * TAU, j as f32 / rings as f32 * PI - PI / 2.0);
                v(x + r * b.cos() * a.cos(), h + r * b.sin(), y + r * b.cos() * a.sin())
            };
            for j in 0..rings {
                for i in 0..seg {
                    quad(p(i, j), p(i + 1, j), p(i + 1, j + 1), p(i, j + 1));
                }
            }
        }
        Shape::Box { x, y, hx, hy, rot, hz, .. } => {
            let hz = hz.filter(|h| *h > 0.5).unwrap_or(BOX_HZ);
            let (sn, cs) = rot.to_radians().sin_cos();
            let c = |sx: f32, sy: f32, sz: f32| {
                let (dx, dy) = (sx * hx, sy * hy);
                v(x + dx * cs - dy * sn, h + sz * hz, y + dx * sn + dy * cs)
            };
            let faces = [
                [(-1., -1., -1.), (1., -1., -1.), (1., 1., -1.), (-1., 1., -1.)],
                [(-1., -1., 1.), (1., -1., 1.), (1., 1., 1.), (-1., 1., 1.)],
                [(-1., -1., -1.), (1., -1., -1.), (1., -1., 1.), (-1., -1., 1.)],
                [(-1., 1., -1.), (1., 1., -1.), (1., 1., 1.), (-1., 1., 1.)],
                [(-1., -1., -1.), (-1., 1., -1.), (-1., 1., 1.), (-1., -1., 1.)],
                [(1., -1., -1.), (1., 1., -1.), (1., 1., 1.), (1., -1., 1.)],
            ];
            for f in faces {
                let [a, b, cc, d] = f.map(|(sx, sy, sz)| c(sx, sy, sz));
                quad(a, b, cc, d);
            }
        }
        Shape::Capsule { x, y, r, half, rot, .. } => {
            // rings along the axis (local y): a cap, the straight part, the other cap
            let (sn, cs) = rot.to_radians().sin_cos();
            let cap = 8usize;
            let mut rings: Vec<(f32, f32)> = Vec::new(); // (axial position, radius)
            for k in 0..=cap {
                let t = k as f32 / cap as f32 * PI / 2.0;
                rings.push((-half - r * t.cos(), r * t.sin()));
            }
            for k in 0..=cap {
                let t = k as f32 / cap as f32 * PI / 2.0;
                rings.push((half + r * t.sin(), r * t.cos()));
            }
            let seg = 24usize;
            let p = |ring: (f32, f32), i: usize| {
                let a = i as f32 / seg as f32 * TAU;
                let (lx, ly, up) = (ring.1 * a.cos(), ring.0, ring.1 * a.sin());
                v(x + lx * cs - ly * sn, h + up, y + lx * sn + ly * cs)
            };
            for w in rings.windows(2) {
                for i in 0..seg {
                    quad(p(w[0], i), p(w[0], i + 1), p(w[1], i + 1), p(w[1], i));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(h: f32) -> Ground {
        let hs = vec![h; 4];
        Ground::new(1000.0, 1000.0, Some((&hs, 2, 2)))
    }

    #[test]
    fn heights_follow_the_data() {
        let g = flat(50.0); // heights relative to the lowest point: all 0
        let a = Shape::Circle { x: 100.0, y: 100.0, r: 10.0, z: Some(-40.0) };
        let b = Shape::Box { x: 300.0, y: 300.0, hx: 20.0, hy: 10.0, rot: 0.0, z: Some(-28.0), hz: Some(5.0) };
        let c = Shape::Circle { x: 500.0, y: 500.0, r: 10.0, z: Some(-40.0) };
        let d = datum(&g, &[&a, &b, &c]).unwrap();
        assert!((d - 40.0).abs() < 1e-4, "{d}");
        // the box stands 12 m higher than the spheres, and is 10 m tall
        let mut out = Vec::new();
        piece(&g, &b, Some(d), [255; 4], &mut out);
        let (lo, hi) = out.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v.pos[1]), hi.max(v.pos[1])));
        assert!((lo - 7.0).abs() < 1e-3 && (hi - 17.0).abs() < 1e-3, "{lo} {hi}");
        assert_eq!(out.len(), 36);
    }

    #[test]
    fn without_heights_pieces_sit_on_the_ground() {
        let g = flat(0.0);
        let k = Shape::Capsule { x: 500.0, y: 500.0, r: 5.0, half: 20.0, rot: 90.0, z: None };
        assert!(datum(&g, &[&k]).is_none());
        let mut out = Vec::new();
        piece(&g, &k, None, [255; 4], &mut out);
        // turned 90 degrees clockwise, the axis runs east-west: 50 m long, 10 m wide and tall
        let ext = |i: usize| out.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v.pos[i]), hi.max(v.pos[i])));
        let (x, up, y) = (ext(0), ext(1), ext(2));
        assert!((x.1 - x.0 - 50.0).abs() < 0.1 && (y.1 - y.0 - 10.0).abs() < 0.1 && (up.1 - up.0 - 10.0).abs() < 0.1, "{x:?} {up:?} {y:?}");
    }
}
