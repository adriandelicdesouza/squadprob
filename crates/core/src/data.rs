//! Normalized game data, as produced by `tools/build_data.py` and served by the homeserver under `/data`.
//!
//! Coordinates are metres local to a variant's minimap: x east from its west edge, y south from its north edge.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexEntry {
    pub map_id: String,
    pub map_name: String,
    pub variants: Vec<IndexVariant>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexVariant {
    pub id: String,
    #[serde(default)]
    pub minimap: String,
    #[serde(default)]
    pub has_image: bool,
    #[serde(default)]
    pub has_heightmap: bool,
    pub layers: Vec<IndexLayer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexLayer {
    pub raw_name: String,
    pub name: String,
    pub gamemode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRef {
    pub file: String,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeightRef {
    pub file: String,
    pub w: usize,
    pub h: usize,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VariantMeta {
    pub id: String,
    pub map_id: String,
    pub map_name: String,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub image: Option<FileRef>,
    #[serde(default)]
    pub heightmap: Option<HeightRef>,
    #[serde(default = "default_fob_exclusion")]
    pub fob_exclusion: f32,
    /// The map's corners in game metres (min x, min y, max x, max y): where map (0, 0) sits in the
    /// game's own frame, for data placed in absolute coordinates such as 3D scenery.
    #[serde(default)]
    pub world_corners: Option<[f32; 4]>,
    /// SquadCalc's 3D terrain frame for this map (#116): its landscape.png and basemap.webp cover
    /// `corner0` to `corner0 + size` in game metres.
    #[serde(default)]
    pub squadcalc3d: Option<Sc3dFrame>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sc3dFrame {
    pub corner0: [f32; 2],
    pub size: f32,
    /// Metres per landscape.png height unit ((255 + r - b) * height_scale).
    pub height_scale: f32,
    #[serde(default)]
    pub z_offset: f32,
}

fn default_fob_exclusion() -> f32 {
    400.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Point {
    pub name: String,
    pub x: f32,
    pub y: f32,
    #[serde(default = "default_point_r")]
    pub r: f32,
    /// Real capture-zone outline (#29), in layer metres. Empty when the layer has no shape data:
    /// draw the circle of radius `r` then.
    #[serde(default)]
    pub shapes: Vec<Shape>,
}

fn default_point_r() -> f32 {
    50.0
}

/// One piece of a capture zone, as built from SquadCalc's layer data (sphere, box, capsule).
/// `rot` is degrees clockwise on screen (y down). `z` is the centre height in absolute game metres,
/// when the data has it (the 3D view's volumes, #119).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Shape {
    /// A sphere in the game, drawn as its circle in 2D.
    Circle { x: f32, y: f32, r: f32, #[serde(default, skip_serializing_if = "Option::is_none")] z: Option<f32> },
    /// `hz` is the half height.
    Box { x: f32, y: f32, hx: f32, hy: f32, #[serde(default)] rot: f32, #[serde(default, skip_serializing_if = "Option::is_none")] z: Option<f32>, #[serde(default, skip_serializing_if = "Option::is_none")] hz: Option<f32> },
    /// Lying flat: its axis runs along the unrotated y.
    Capsule { x: f32, y: f32, r: f32, half: f32, #[serde(default)] rot: f32, #[serde(default, skip_serializing_if = "Option::is_none")] z: Option<f32> },
}

impl Shape {
    /// Whether a map point lies inside this piece.
    pub fn contains(&self, px: f32, py: f32) -> bool {
        // into the shape's own frame: undo the clockwise rotation about its centre
        fn local(px: f32, py: f32, x: f32, y: f32, rot: f32) -> (f32, f32) {
            let (sn, cs) = rot.to_radians().sin_cos();
            let (dx, dy) = (px - x, py - y);
            (dx * cs + dy * sn, -dx * sn + dy * cs)
        }
        match *self {
            Shape::Circle { x, y, r, .. } => (px - x).hypot(py - y) <= r,
            Shape::Box { x, y, hx, hy, rot, .. } => {
                let (lx, ly) = local(px, py, x, y, rot);
                lx.abs() <= hx && ly.abs() <= hy
            }
            Shape::Capsule { x, y, r, half, rot, .. } => {
                let (lx, ly) = local(px, py, x, y, rot);
                // distance to the axis segment from (0, -half) to (0, half)
                let cy = ly.clamp(-half, half);
                lx.hypot(ly - cy) <= r
            }
        }
    }

    /// Centre height in absolute game metres, when the data has it.
    pub fn z(&self) -> Option<f32> {
        match *self {
            Shape::Circle { z, .. } | Shape::Box { z, .. } | Shape::Capsule { z, .. } => z,
        }
    }

    /// The piece's centre in layer metres.
    pub fn centre(&self) -> (f32, f32) {
        match *self {
            Shape::Circle { x, y, .. } | Shape::Box { x, y, .. } | Shape::Capsule { x, y, .. } => (x, y),
        }
    }

    /// One closed outline in layer metres (a capsule is a single stadium), counter-clockwise on screen.
    pub fn ring(&self) -> Vec<(f32, f32)> {
        match *self {
            Shape::Capsule { x, y, r, half, rot, .. } => {
                let (sn, cs) = rot.to_radians().sin_cos();
                let k = 24;
                let mut out = Vec::with_capacity(2 * k + 2);
                // local frame: end caps centred on (0, +half) and (0, -half)
                for (cy, a0) in [(half, 0.0f32), (-half, std::f32::consts::PI)] {
                    for i in 0..=k {
                        let a = a0 + i as f32 / k as f32 * std::f32::consts::PI;
                        let (lx, ly) = (r * a.cos(), cy + r * a.sin());
                        out.push((x + lx * cs - ly * sn, y + lx * sn + ly * cs));
                    }
                }
                out
            }
            _ => self.outlines().into_iter().next().unwrap_or_default(),
        }
    }

    /// Closed outlines in layer metres. A capsule is its rectangle plus two end circles.
    pub fn outlines(&self) -> Vec<Vec<(f32, f32)>> {
        fn circle(cx: f32, cy: f32, r: f32) -> Vec<(f32, f32)> {
            (0..48).map(|i| {
                let a = i as f32 / 48.0 * std::f32::consts::TAU;
                (cx + r * a.cos(), cy + r * a.sin())
            }).collect()
        }
        fn rect(x: f32, y: f32, hx: f32, hy: f32, rot: f32) -> Vec<(f32, f32)> {
            let (sn, cs) = rot.to_radians().sin_cos();
            [(-hx, -hy), (hx, -hy), (hx, hy), (-hx, hy)]
                .iter()
                .map(|&(dx, dy)| (x + dx * cs - dy * sn, y + dx * sn + dy * cs))
                .collect()
        }
        match *self {
            Shape::Circle { x, y, r, .. } => vec![circle(x, y, r)],
            Shape::Box { x, y, hx, hy, rot, .. } => vec![rect(x, y, hx, hy, rot)],
            Shape::Capsule { x, y, r, half, rot, .. } => {
                let (sn, cs) = rot.to_radians().sin_cos();
                let (ax, ay) = (x - half * sn, y + half * cs);
                let (bx, by) = (x + half * sn, y - half * cs);
                vec![rect(x, y, r, half, rot), circle(ax, ay, r), circle(bx, by, r)]
            }
        }
    }
}

#[cfg(test)]
mod shape_tests {
    use super::*;

    #[test]
    fn capsule_ring_hugs_the_shape() {
        let k = Shape::Capsule { x: 50.0, y: 50.0, r: 5.0, half: 20.0, rot: 30.0, z: None };
        let ring = k.ring();
        assert!(ring.len() > 40);
        for &(px, py) in &ring {
            // on the edge: a hair inward is inside, a hair outward is not
            let (dx, dy) = (px - 50.0, py - 50.0);
            let l = dx.hypot(dy);
            assert!(k.contains(px - dx / l * 0.05, py - dy / l * 0.05));
            assert!(!k.contains(px + dx / l * 0.05, py + dy / l * 0.05));
        }
        assert_eq!(Shape::Circle { x: 0.0, y: 0.0, r: 3.0, z: None }.ring().len(), 48);
    }

    #[test]
    fn contains_matches_the_outlines() {
        let c = Shape::Circle { x: 0.0, y: 0.0, r: 10.0, z: None };
        assert!(c.contains(6.0, 6.0) && !c.contains(8.0, 8.0));
        // a 20x4 box turned 90 degrees stands upright
        let b = Shape::Box { x: 100.0, y: 100.0, hx: 10.0, hy: 2.0, rot: 90.0, z: None, hz: None };
        assert!(b.contains(100.0, 108.0) && !b.contains(108.0, 100.0));
        // every outline vertex nudged toward the centre is inside
        for sh in [b.clone(), Shape::Capsule { x: 50.0, y: 50.0, r: 5.0, half: 20.0, rot: 30.0, z: None }] {
            for ring in sh.outlines() {
                let (cx, cy) = ring.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
                let (cx, cy) = (cx / ring.len() as f32, cy / ring.len() as f32);
                for &(x, y) in &ring {
                    assert!(sh.contains(x + (cx - x) * 0.02, y + (cy - y) * 0.02), "{sh:?} at {x},{y}");
                }
            }
        }
        let cap = Shape::Capsule { x: 0.0, y: 0.0, r: 5.0, half: 20.0, rot: 0.0, z: None };
        assert!(cap.contains(0.0, 24.0) && !cap.contains(0.0, 26.0) && !cap.contains(6.0, 0.0));
    }

    #[test]
    fn parses_sample_shapes_and_rotates_boxes() {
        let p: Point = serde_json::from_str(
            r#"{"name":"A","x":10,"y":20,"r":30,"shapes":[
                {"kind":"circle","x":1,"y":2,"r":3},
                {"kind":"box","x":0,"y":0,"hx":10,"hy":4,"rot":90},
                {"kind":"capsule","x":0,"y":0,"r":2,"half":5,"rot":0}]}"#,
        )
        .unwrap();
        assert_eq!(p.shapes.len(), 3);
        let Shape::Box { .. } = p.shapes[1] else { panic!("expected box") };
        // corner (hx, -hy) = (10, -4) turned 90° clockwise on screen lands on (4, 10)
        let corner = p.shapes[1].outlines()[0][1];
        assert!((corner.0 - 4.0).abs() < 1e-3 && (corner.1 - 10.0).abs() < 1e-3, "{corner:?}");
        assert_eq!(p.shapes[2].outlines().len(), 3);
    }

    #[test]
    fn points_of_a_cluster_get_their_own_names() {
        let mut l: Layer = serde_json::from_str(
            r#"{"rawName":"L","name":"L","gamemode":"RAAS","variant":"v","slots":[{"id":"A","name":"A","x":0,"y":0,"points":[
                {"name":"Hill","x":0,"y":0},{"name":"Hill","x":0,"y":0},{"name":"Hill","x":200,"y":0},{"name":"Farm","x":0,"y":90}]}]}"#,
        )
        .unwrap();
        l.name_points_apart();
        let names: Vec<&str> = l.slots[0].points.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Hill", "Hill (2)", "Farm"]);
    }

    #[test]
    fn points_without_shapes_still_parse() {
        let p: Point = serde_json::from_str(r#"{"name":"A","x":1,"y":2}"#).unwrap();
        assert!(p.shapes.is_empty());
        assert_eq!(p.r, 50.0);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Slot {
    pub id: String,
    #[serde(default)]
    pub order: i32,
    /// Some(1|2) for a team's main base.
    #[serde(default)]
    pub team: Option<u8>,
    pub name: String,
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub points: Vec<Point>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamInfo {
    #[serde(default)]
    pub faction: Option<String>,
    #[serde(default)]
    pub short: Option<String>,
    #[serde(default)]
    pub tickets: Option<f32>,
    #[serde(default)]
    pub player_percent: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lane {
    pub name: String,
    pub slots: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtectionZone {
    #[serde(default)]
    pub team: u8,
    pub x: f32,
    pub y: f32,
    pub r: f32,
    /// Real outline (#30). Empty on older data: draw the circle of radius `r`.
    #[serde(default)]
    pub shapes: Vec<Shape>,
    /// Enemy deployables can't be placed within this many metres of the zone. 0 means none.
    #[serde(default, rename = "lockDistance")]
    pub lock_distance: f32,
}

/// Wider protection zones (m) than any real one are not believed. Three Goose Bay layers carry a faulty ~4,672 km zone.
pub const WIDEST_ZONE: f32 = 5000.0;

impl ProtectionZone {
    /// Whether this protection zone has a plausible radius (`r < 5000.0` m).
    pub fn is_valid(&self) -> bool {
        self.r.is_finite() && self.r < WIDEST_ZONE
    }
}

/// A no-deploy zone (radios, FOBs, emplacements can't go here, in some layers only until a phase).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoDeployZone {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub shapes: Vec<Shape>,
}

/// The camera of Squad's respawn screen, from the layer data (#271).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MapCamera {
    pub x: f32,
    pub y: f32,
    /// Absolute game height (m), like the capture zones'.
    pub z: f32,
    /// Degrees clockwise from east.
    pub yaw: f32,
    /// Degrees, up is positive.
    pub pitch: f32,
}

impl MapCamera {
    /// The way it faces, as a mark's heading (radians clockwise from east).
    pub fn heading(&self) -> f32 {
        self.yaw.to_radians()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    pub raw_name: String,
    pub name: String,
    pub gamemode: String,
    #[serde(default)]
    pub version: Option<String>,
    pub variant: String,
    #[serde(default)]
    pub team1: TeamInfo,
    #[serde(default)]
    pub team2: TeamInfo,
    pub slots: Vec<Slot>,
    #[serde(default)]
    pub edges: Vec<(String, String)>,
    #[serde(default)]
    pub lanes: Vec<Lane>,
    #[serde(default)]
    pub protection_zones: Vec<ProtectionZone>,
    /// No-deploy zones (#30). Only four layers have them, so most layers have none.
    #[serde(default, rename = "noDeployZones")]
    pub no_deploy_zones: Vec<NoDeployZone>,
    #[serde(default)]
    pub border: Vec<(f32, f32)>,
    /// Where the respawn screen's camera sits (#271). None in older map data and on layers without one.
    #[serde(default)]
    pub camera: Option<MapCamera>,
    /// "1" / "2" -> unit ids allowed for that team.
    #[serde(default)]
    pub units: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub default_units: HashMap<String, String>,
}

impl Layer {
    pub fn team(&self, t: u8) -> &TeamInfo {
        if t == 1 {
            &self.team1
        } else {
            &self.team2
        }
    }
    pub fn main_of(&self, team: u8) -> Option<&Slot> {
        self.slots.iter().find(|s| s.team == Some(team))
    }
    pub fn allowed_units(&self, team: u8) -> &[String] {
        self.units.get(&team.to_string()).map(|v| v.as_slice()).unwrap_or(&[])
    }
    pub fn default_unit(&self, team: u8) -> Option<&str> {
        self.default_units
            .get(&team.to_string())
            .map(|s| s.as_str())
            .or_else(|| self.allowed_units(team).first().map(|s| s.as_str()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vehicle {
    #[serde(rename = "type")]
    pub name: String,
    pub raw_type: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default = "one")]
    pub count: u32,
    #[serde(default)]
    pub delay: f32,
    #[serde(default)]
    pub respawn: f32,
    #[serde(default)]
    pub veh_type: String,
    #[serde(default)]
    pub seats: u32,
    #[serde(default)]
    pub amphibious: bool,
    #[serde(default)]
    pub atgm: bool,
    #[serde(default)]
    pub tickets: Option<f32>,
    #[serde(default)]
    pub single_use: bool,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unit {
    pub id: String,
    #[serde(default)]
    pub faction: Option<String>,
    #[serde(default)]
    pub faction_name: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub vehicles: Vec<Vehicle>,
}

impl Unit {
    pub fn label(&self) -> String {
        let f = self.faction.clone().unwrap_or_else(|| "?".into());
        let n = self.name.clone().unwrap_or_else(|| self.id.clone());
        match &self.kind {
            Some(k) if !k.is_empty() && k != "Layer default" => format!("{f} · {k} · {n}"),
            _ => format!("{f} · {n}"),
        }
    }
}

pub type Units = HashMap<String, Unit>;

/// Rough cross-country speed per vehicle class (m/s), not top speed. Ported from v1.
pub fn vehicle_speed(class: &str) -> f32 {
    match class {
        "MBT" | "SPA" => 9.0,
        "IFV" | "MSV" => 10.0,
        "APC" | "MGS" | "SPAA" | "TRAN" | "LOGI" => 11.0,
        "TD" | "RSV" => 12.0,
        "MRAP" => 13.0,
        "LTV" => 14.0,
        "ULTV" => 15.0,
        "UH" | "AH" => 40.0,
        "BOAT" => 10.0,
        _ => 10.0,
    }
}

pub fn is_air(class: &str) -> bool {
    matches!(class, "UH" | "AH")
}

/// Decode `height.bin`: little-endian f32 heights, row-major.
pub fn decode_heights(bytes: &[u8], w: usize, h: usize) -> Option<Vec<f32>> {
    if bytes.len() < w * h * 4 {
        return None;
    }
    Some(
        bytes
            .chunks_exact(4)
            .take(w * h)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    )
}

impl Layer {
    /// Give every capture point of a cluster its own name. Flag states are stored by slot and point
    /// name, and some layers name two zones of a cluster alike (Fool's Road "Hill 123"), so picking
    /// one picked the other too. A repeat of the same spot is dropped; another spot gets a number.
    pub fn name_points_apart(&mut self) {
        for s in &mut self.slots {
            let mut out: Vec<Point> = Vec::with_capacity(s.points.len());
            let mut seen: Vec<(String, f32, f32)> = Vec::new();
            for mut p in std::mem::take(&mut s.points) {
                let same: Vec<&(String, f32, f32)> = seen.iter().filter(|q| q.0 == p.name).collect();
                if same.iter().any(|q| (p.x - q.1).hypot(p.y - q.2) < 5.0) {
                    continue;
                }
                let n = same.len();
                seen.push((p.name.clone(), p.x, p.y));
                if n > 0 {
                    p.name = format!("{} ({})", p.name, n + 1);
                }
                out.push(p);
            }
            s.points = out;
        }
    }
}

#[cfg(test)]
mod camera_tests {
    use super::*;

    #[test]
    fn a_layer_has_a_camera_only_when_the_data_does() {
        let mut j = serde_json::json!({"rawName": "T", "name": "T", "variant": "t", "gamemode": "AAS", "slots": []});
        let old: Layer = serde_json::from_value(j.clone()).unwrap();
        assert_eq!(old.camera, None);
        j["camera"] = serde_json::json!({"x": 1213.9, "y": 1849.5, "z": 63.5, "yaw": 90.0, "pitch": -0.77});
        let cam = serde_json::from_value::<Layer>(j).unwrap().camera.unwrap();
        // game yaw 90 is south on the map, where y grows
        let (dx, dy) = (cam.heading().cos(), cam.heading().sin());
        assert!((cam.x, cam.y) == (1213.9, 1849.5) && dx.abs() < 1e-6 && (dy - 1.0).abs() < 1e-6);
    }
}
