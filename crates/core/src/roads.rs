//! A map's road network (#95, #121): centre lines the homeserver read off the map picture
//! (`squadprob-precompute`, `detect.rs`).

/// A map's roads as centre lines, in local map metres.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Roads {
    pub lines: Vec<Vec<(f32, f32)>>,
}

/// How `roads.json` stores a network: each line as x0, y0, x1, y1, ... in decimetres.
#[derive(serde::Serialize, serde::Deserialize)]
struct File {
    format: u32,
    lines: Vec<Vec<i32>>,
}

impl Roads {
    pub fn encode(&self) -> Vec<u8> {
        let dm = |v: f32| (v * 10.0).round() as i32;
        let lines = self.lines.iter().map(|l| l.iter().flat_map(|p| [dm(p.0), dm(p.1)]).collect()).collect();
        serde_json::to_vec(&File { format: 1, lines }).unwrap_or_default()
    }

    pub fn decode(b: &[u8]) -> Option<Roads> {
        let f: File = serde_json::from_slice(b).ok().filter(|f: &File| f.format == 1)?;
        let line = |l: &Vec<i32>| l.chunks_exact(2).map(|p| (p[0] as f32 / 10.0, p[1] as f32 / 10.0)).collect::<Vec<_>>();
        Some(Roads { lines: f.lines.iter().map(line).filter(|l| l.len() > 1).collect() })
    }

    /// The nearest point on any road within `r` metres.
    pub fn nearest(&self, x: f32, y: f32, r: f32) -> Option<(f32, f32)> {
        let mut best: Option<(f32, (f32, f32))> = None;
        for s in self.lines.iter().flat_map(|l| l.windows(2)) {
            let ((ax, ay), (bx, by)) = (s[0], s[1]);
            let (dx, dy) = (bx - ax, by - ay);
            let u = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
            let q = (ax + u * dx, ay + u * dy);
            let d = (q.0 - x).hypot(q.1 - y);
            if d <= r && best.is_none_or(|b| d < b.0) {
                best = Some((d, q));
            }
        }
        best.map(|b| b.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_round_trip_and_nearest() {
        let r = Roads { lines: vec![vec![(0.0, 10.0), (100.5, 10.0)], vec![(50.0, 200.0), (50.0, 300.0)]] };
        let back = Roads::decode(&r.encode()).unwrap();
        assert_eq!(back, r);
        assert_eq!(back.nearest(40.0, 25.0, 20.0), Some((40.0, 10.0)));
        assert_eq!(back.nearest(40.0, 60.0, 20.0), None);
        assert!(Roads::decode(b"{\"format\":9,\"lines\":[]}").is_none());
    }
}
