//! A map's road network (#95, #121): centre lines the homeserver read off the map picture
//! (`squadprob-precompute`, `detect.rs`).

/// Roadway classification (#198).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoadKind {
    Highway,
    #[default]
    Secondary,
    Minor,
    Railroad,
}

/// A map's roads as centre lines, in local map metres.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Roads {
    pub lines: Vec<Vec<(f32, f32)>>,
    /// Optional per-line classification, parallel to `lines`.
    pub kinds: Vec<RoadKind>,
    /// Optional per-line width in metres, parallel to `lines`.
    pub widths: Vec<f32>,
    /// Large paved regions (e.g. parking lots), as closed polygons in local map metres.
    pub paved: Vec<Vec<(f32, f32)>>,
}

/// How `roads.json` stores a network: each line as x0, y0, x1, y1, ... in decimetres.
#[derive(serde::Serialize, serde::Deserialize)]
struct File {
    format: u32,
    lines: Vec<Vec<i32>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    kinds: Vec<RoadKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    widths: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    paved: Vec<Vec<i32>>,
}

impl Roads {
    pub fn kind(&self, i: usize) -> RoadKind {
        self.kinds.get(i).copied().unwrap_or_default()
    }

    pub fn width(&self, i: usize) -> Option<f32> {
        self.widths.get(i).copied().filter(|w| *w > 0.0)
    }

    pub fn encode(&self) -> Vec<u8> {
        let dm = |v: f32| (v * 10.0).round() as i32;
        let enc_lines = |src: &[Vec<(f32, f32)>]| -> Vec<Vec<i32>> {
            src.iter().map(|l| l.iter().flat_map(|p| [dm(p.0), dm(p.1)]).collect()).collect()
        };
        let file = File {
            format: 1,
            lines: enc_lines(&self.lines),
            kinds: self.kinds.clone(),
            widths: self.widths.iter().map(|w| dm(*w)).collect(),
            paved: enc_lines(&self.paved),
        };
        serde_json::to_vec(&file).unwrap_or_default()
    }

    pub fn decode(b: &[u8]) -> Option<Roads> {
        let f: File = serde_json::from_slice(b).ok().filter(|f: &File| f.format == 1 || f.format == 2)?;
        let dec = |l: &Vec<i32>| l.chunks_exact(2).map(|p| (p[0] as f32 / 10.0, p[1] as f32 / 10.0)).collect::<Vec<_>>();
        let mut lines = Vec::new();
        let mut kinds = Vec::new();
        let mut widths = Vec::new();
        let has_kinds = !f.kinds.is_empty();
        let has_widths = !f.widths.is_empty();
        for (i, raw) in f.lines.iter().enumerate() {
            let l = dec(raw);
            if l.len() > 1 {
                lines.push(l);
                if has_kinds {
                    kinds.push(f.kinds.get(i).copied().unwrap_or_default());
                }
                if has_widths {
                    widths.push(f.widths.get(i).copied().unwrap_or(0) as f32 / 10.0);
                }
            }
        }
        let paved = f.paved.iter().map(dec).filter(|p| p.len() >= 3).collect();
        Some(Roads { lines, kinds, widths, paved })
    }

    /// The nearest point on any road within `r` metres.
    pub fn nearest(&self, x: f32, y: f32, r: f32) -> Option<(f32, f32)> {
        let mut best: Option<(f32, (f32, f32))> = None;
        for (i, l) in self.lines.iter().enumerate() {
            if self.kind(i) == RoadKind::Railroad {
                continue;
            }
            for s in l.windows(2) {
                let ((ax, ay), (bx, by)) = (s[0], s[1]);
                let (dx, dy) = (bx - ax, by - ay);
                let u = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
                let q = (ax + u * dx, ay + u * dy);
                let d = (q.0 - x).hypot(q.1 - y);
                if d <= r && best.is_none_or(|b| d < b.0) {
                    best = Some((d, q));
                }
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
        let r = Roads {
            lines: vec![vec![(0.0, 10.0), (100.5, 10.0)], vec![(50.0, 200.0), (50.0, 300.0)]],
            kinds: vec![RoadKind::Highway, RoadKind::Minor],
            widths: vec![9.0, 4.0],
            paved: vec![vec![(10.0, 20.0), (30.0, 20.0), (30.0, 40.0), (10.0, 40.0)]],
        };
        let back = Roads::decode(&r.encode()).unwrap();
        assert_eq!(back, r);
        assert_eq!(back.nearest(40.0, 25.0, 20.0), Some((40.0, 10.0)));
        assert_eq!(back.nearest(40.0, 60.0, 20.0), None);
        // Legacy format:1 without kinds/widths/paved still decodes.
        let legacy = Roads::decode(b"{\"format\":1,\"lines\":[[0,100,1005,100]]}").unwrap();
        assert_eq!(legacy.lines, vec![vec![(0.0, 10.0), (100.5, 10.0)]]);
        assert!(legacy.kinds.is_empty());
        assert!(Roads::decode(b"{\"format\":9,\"lines\":[]}").is_none());
    }
}
