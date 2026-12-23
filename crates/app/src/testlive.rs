//! A small Live screen for tests: a flat, empty 2 km map with one flag in the middle.

use super::*;
use squadprob_core::data::{Layer, VariantMeta};
use squadprob_core::grid::Grid;
use squadprob_core::terrain::TerrainMap;

pub(super) fn live() -> (Live, egui::Context) {
    let meta: VariantMeta = serde_json::from_value(serde_json::json!({
        "id": "t", "mapId": "t", "mapName": "Test", "width": 2000.0, "height": 2000.0, "image": null, "heightmap": null, "fobExclusion": 400.0
    }))
    .unwrap();
    let layer: Layer = serde_json::from_value(serde_json::json!({
        "rawName": "T", "name": "Test", "variant": "t", "gamemode": "AAS",
        "slots": [
            {"id": "M1", "name": "M1", "x": 100.0, "y": 1000.0, "team": 1, "points": [{"name": "Main 1", "x": 100.0, "y": 1000.0, "r": 50.0}]},
            {"id": "A", "name": "A", "x": 1000.0, "y": 1000.0, "points": [{"name": "A", "x": 1000.0, "y": 1000.0, "r": 60.0}]},
            {"id": "M2", "name": "M2", "x": 1900.0, "y": 1000.0, "team": 2, "points": [{"name": "Main 2", "x": 1900.0, "y": 1000.0, "r": 50.0}]}
        ],
        "edges": [["M1", "A"], ["A", "M2"]]
    }))
    .unwrap();
    let cfg = Config::default();
    let grid = Grid::build(&meta, None, &TerrainMap::empty(), &[], &cfg);
    let data = MatchData {
        meta,
        layer: Arc::new(layer),
        minimap: None,
        picture: None,
        grid: Arc::new(grid),
        terrain: Arc::new(TerrainMap::empty()),
        roads: Default::default(),
        has_heights: false,
        heights: None,
        exposure: None,
        precomputed: false,
        prep_ms: 0,
    };
    let ctx = egui::Context::default();
    let session = Session::new("now".into(), "T", "t", 1, [None, None], wall_ms());
    (Live::new(session, data, Default::default(), Rules::default(), &ctx), ctx)
}

/// Run `f` every few milliseconds until it returns true; background jobs finish in between.
pub(super) fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t0 = std::time::Instant::now();
    while !f() {
        assert!(t0.elapsed().as_secs() < 60, "timed out waiting for {what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
