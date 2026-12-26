//! Opening rollout meet-line and first-contact timing map (#419).
//!
//! From each main, the quickest way to every cell over [`Grid::geodesic`] (terrain, water, cover and
//! roads already in it), turned into seconds at one mobility's pace plus each side's delay before it
//! rolls. Per cell: when we get there, when the enemy does, and the difference (enemy minus ours, so
//! positive means we arrive first). The band where the two are within [`MEET_BAND_S`] of each other is
//! the meet-line, where first contact is likely. These are estimates: both sides are assumed to drive
//! the quickest way at a steady cross-country pace.

use crate::data::{vehicle_speed, Layer};
use crate::flags;
use crate::grid::{Grid, Mobility};
use crate::rules::Config;
use crate::session::FlagState;
use std::collections::BTreeMap;

/// Within this many seconds of each other the two sides arrive together: the meet-line band.
pub const MEET_BAND_S: f32 = 15.0;

/// RGBA for each side of the meet-line on the map, unmultiplied.
pub const RGBA_OURS: [u8; 4] = [40, 190, 90, 96];
pub const RGBA_MEET: [u8; 4] = [255, 176, 40, 150];
pub const RGBA_THEIRS: [u8; 4] = [220, 60, 50, 96];

/// How both sides roll out of their mains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RolloutMode {
    /// Wheeled vehicles: trucks, APCs, MRAPs.
    #[default]
    Wheeled,
    /// Tracked vehicles: IFVs and tanks.
    Tracked,
    /// On foot.
    Foot,
}

impl RolloutMode {
    pub const ALL: [RolloutMode; 3] = [RolloutMode::Wheeled, RolloutMode::Tracked, RolloutMode::Foot];

    pub fn label(self) -> &'static str {
        match self {
            RolloutMode::Wheeled => "Wheeled",
            RolloutMode::Tracked => "Tracked",
            RolloutMode::Foot => "On foot",
        }
    }

    /// The grid's movement layer for this mode.
    pub fn mobility(self) -> Mobility {
        match self {
            RolloutMode::Wheeled | RolloutMode::Tracked => Mobility::Vehicle,
            RolloutMode::Foot => Mobility::Infantry,
        }
    }

    /// Pace over flat open ground (m/s). Estimates: the wheeled pace is an APC's and the tracked
    /// pace an IFV's from [`vehicle_speed`] (rough cross-country speeds, ported from v1); on foot is
    /// the sustained pace in [`Config::foot_speed`].
    pub fn speed(self) -> f32 {
        match self {
            RolloutMode::Wheeled => vehicle_speed("APC"),
            RolloutMode::Tracked => vehicle_speed("IFV"),
            RolloutMode::Foot => Config::default().foot_speed,
        }
    }
}

/// What the rollout map is worked out from.
#[derive(Clone, Copy)]
pub struct RolloutInputs<'a> {
    pub grid: &'a Grid,
    pub layer: &'a Layer,
    /// 1 or 2.
    pub my_team: u8,
    pub mode: RolloutMode,
    /// Seconds after the match starts before our side rolls (vehicle delay, mounting up).
    pub our_delay_s: f32,
    /// The same for the enemy.
    pub enemy_delay_s: f32,
}

/// Who gets to a spot first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lead {
    /// We arrive more than [`MEET_BAND_S`] before the enemy.
    Ours,
    /// Within [`MEET_BAND_S`] of each other: the meet-line.
    DeadHeat,
    /// The enemy arrives more than [`MEET_BAND_S`] before us.
    Theirs,
}

impl Lead {
    /// From the difference in arrival (enemy minus ours, s).
    pub fn of(delta_s: f32) -> Lead {
        if delta_s > MEET_BAND_S {
            Lead::Ours
        } else if delta_s < -MEET_BAND_S {
            Lead::Theirs
        } else {
            Lead::DeadHeat
        }
    }

    pub fn rgba(self) -> [u8; 4] {
        match self {
            Lead::Ours => RGBA_OURS,
            Lead::DeadHeat => RGBA_MEET,
            Lead::Theirs => RGBA_THEIRS,
        }
    }
}

/// Arrival times at one spot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RolloutSample {
    /// When we get there (s from match start), None where we can't.
    pub our_s: Option<f32>,
    /// When the enemy gets there, None where they can't.
    pub enemy_s: Option<f32>,
    /// Enemy minus ours (s): positive means we arrive first. Infinite where only one side gets there.
    pub delta_s: f32,
    pub lead: Lead,
}

/// Arrival times on the grid's cells, row-major like [`Grid`].
#[derive(Debug, Clone, PartialEq)]
pub struct RolloutGrid {
    pub w: usize,
    pub h: usize,
    /// Metres per cell.
    pub cell: f32,
    pub my_team: u8,
    pub mode: RolloutMode,
    /// Where each side starts (m).
    pub our_main: (f32, f32),
    pub enemy_main: (f32, f32),
    /// Seconds from match start; infinite where that side can't get to.
    pub our_time_s: Vec<f32>,
    pub enemy_time_s: Vec<f32>,
    /// Enemy minus ours (s): positive means we arrive first. NaN where neither side gets to.
    pub delta_s: Vec<f32>,
}

/// One capture zone's arrival times.
#[derive(Debug, Clone, PartialEq)]
pub struct FlagRollout {
    pub slot: usize,
    pub point: usize,
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub sample: RolloutSample,
}

/// Arrival times from both mains to every cell. None when the layer lacks a main for either side or
/// `my_team` isn't 1 or 2.
pub fn compute_rollout(inp: &RolloutInputs) -> Option<RolloutGrid> {
    if !matches!(inp.my_team, 1 | 2) {
        return None;
    }
    let ours = inp.layer.main_of(inp.my_team)?;
    let theirs = inp.layer.main_of(3 - inp.my_team)?;
    let g = inp.grid;
    let (mob, speed) = (inp.mode.mobility(), inp.mode.speed().max(0.1));
    let d_ours = g.geodesic(ours.x, ours.y, mob);
    let d_theirs = g.geodesic(theirs.x, theirs.y, mob);
    let to_s = |d: f32, delay: f32| if d.is_finite() { d / speed + delay.max(0.0) } else { f32::INFINITY };
    let our_time_s: Vec<f32> = d_ours.iter().map(|&d| to_s(d, inp.our_delay_s)).collect();
    let enemy_time_s: Vec<f32> = d_theirs.iter().map(|&d| to_s(d, inp.enemy_delay_s)).collect();
    let delta_s = our_time_s
        .iter()
        .zip(&enemy_time_s)
        .map(|(&o, &e)| if o.is_finite() || e.is_finite() { e - o } else { f32::NAN })
        .collect();
    Some(RolloutGrid {
        w: g.w,
        h: g.h,
        cell: g.cell,
        my_team: inp.my_team,
        mode: inp.mode,
        our_main: (ours.x, ours.y),
        enemy_main: (theirs.x, theirs.y),
        our_time_s,
        enemy_time_s,
        delta_s,
    })
}

impl RolloutGrid {
    fn cell_of(&self, x: f32, y: f32) -> Option<usize> {
        if !(x >= 0.0 && y >= 0.0) {
            return None;
        }
        let (i, j) = ((x / self.cell) as usize, (y / self.cell) as usize);
        (i < self.w && j < self.h).then_some(j * self.w + i)
    }

    fn sample(&self, c: usize) -> Option<RolloutSample> {
        let d = self.delta_s[c];
        if d.is_nan() {
            return None;
        }
        let fin = |v: f32| v.is_finite().then_some(v);
        Some(RolloutSample { our_s: fin(self.our_time_s[c]), enemy_s: fin(self.enemy_time_s[c]), delta_s: d, lead: Lead::of(d) })
    }

    /// Arrival times at a map point. None off the map and where neither side gets to.
    pub fn rollout_at(&self, x: f32, y: f32) -> Option<RolloutSample> {
        self.sample(self.cell_of(x, y)?)
    }

    /// Arrival times at every capture zone still in play, in the order [`flags::zones`] lists them.
    pub fn flag_rollouts(&self, layer: &Layer, flags: &BTreeMap<String, FlagState>) -> Vec<FlagRollout> {
        flags::zones(layer, flags, self.my_team)
            .into_iter()
            .filter(|z| z.open)
            .filter_map(|z| {
                let p = layer.slots.get(z.slot)?.points.get(z.point)?;
                let sample = self.rollout_at(p.x, p.y)?;
                Some(FlagRollout { slot: z.slot, point: z.point, name: p.name.clone(), x: p.x, y: p.y, sample })
            })
            .collect()
    }

    /// The map as RGBA, `w * h * 4` bytes row-major with y south: green where we arrive first, amber
    /// on the meet-line band, red where the enemy does, clear where neither side gets to.
    pub fn rgba(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.w * self.h * 4];
        for (c, px) in out.chunks_exact_mut(4).enumerate() {
            if let Some(s) = self.sample(c) {
                px.copy_from_slice(&s.lead.rgba());
            }
        }
        out
    }

    /// The map's extent `[x0, y0, x1, y1]` in metres, for placing the RGBA image.
    pub fn rect(&self) -> [f32; 4] {
        [0.0, 0.0, self.w as f32 * self.cell, self.h as f32 * self.cell]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::VariantMeta;
    use crate::terrain::{TerrainMap, WATER_DEEP};

    fn meta(wm: f32) -> VariantMeta {
        VariantMeta {
            id: "t".into(),
            map_id: "t".into(),
            map_name: "t".into(),
            width: wm,
            height: wm,
            image: None,
            heightmap: None,
            fob_exclusion: 400.0,
            world_corners: None,
            squadcalc3d: None,
        }
    }

    /// Mains at (200, 1280) and (2360, 1280), one flag "A" half way between and one "B" near our main.
    fn layer() -> Layer {
        serde_json::from_value(serde_json::json!({
            "rawName": "T", "name": "T", "gamemode": "AAS", "variant": "t",
            "slots": [
                {"id": "M1", "name": "Main 1", "team": 1, "x": 200, "y": 1280},
                {"id": "A", "name": "A", "x": 1280, "y": 1280, "points": [{"name": "Mid", "x": 1280, "y": 1280}]},
                {"id": "B", "name": "B", "x": 600, "y": 1280, "points": [{"name": "Near", "x": 600, "y": 1280}]},
                {"id": "M2", "name": "Main 2", "team": 2, "x": 2360, "y": 1280}
            ]
        }))
        .unwrap()
    }

    fn flat() -> Grid {
        // 2560 m over 256 cells: 10 m cells, every speed factor 1
        Grid::build(&meta(2560.0), None, &TerrainMap::empty(), &[], &Config::default())
    }

    fn inputs<'a>(g: &'a Grid, l: &'a Layer, mode: RolloutMode, ours: f32, theirs: f32) -> RolloutInputs<'a> {
        RolloutInputs { grid: g, layer: l, my_team: 1, mode, our_delay_s: ours, enemy_delay_s: theirs }
    }

    #[test]
    fn worked_timing_along_a_straight_row() {
        let (g, l) = (flat(), layer());
        assert_eq!(g.cell, 10.0);
        let r = compute_rollout(&inputs(&g, &l, RolloutMode::Foot, 0.0, 0.0)).unwrap();
        // cell centres: our main (200) sits in the cell centred on 205, the midpoint (1280) in 1285 and
        // the enemy main (2360) in 2365. Both ways are 1080 m of flat open ground; at 4 m/s on foot that
        // is 270 s each
        let s = r.rollout_at(1280.0, 1280.0).unwrap();
        assert!((s.our_s.unwrap() - 270.0).abs() < 0.01, "{s:?}");
        assert!((s.enemy_s.unwrap() - 270.0).abs() < 0.01, "{s:?}");
        assert_eq!(s.lead, Lead::DeadHeat);
        // near our main: 400 m for us (100 s), 1760 m for them (440 s)
        let s = r.rollout_at(600.0, 1280.0).unwrap();
        assert!((s.our_s.unwrap() - 100.0).abs() < 0.01 && (s.enemy_s.unwrap() - 440.0).abs() < 0.01, "{s:?}");
        assert!((s.delta_s - 340.0).abs() < 0.01);
        assert_eq!(s.lead, Lead::Ours);
    }

    #[test]
    fn delays_and_vehicle_pace_move_the_meet_line() {
        let (g, l) = (flat(), layer());
        // wheeled at 11 m/s: 1080 m is 98.18 s; the enemy rolls 60 s late, so we beat them by 60 s
        let r = compute_rollout(&inputs(&g, &l, RolloutMode::Wheeled, 0.0, 60.0)).unwrap();
        let s = r.rollout_at(1280.0, 1280.0).unwrap();
        assert!((s.our_s.unwrap() - 1080.0 / 11.0).abs() < 0.01, "{s:?}");
        assert!((s.delta_s - 60.0).abs() < 0.01 && s.lead == Lead::Ours);
        // the meet-line (delta 0) shifts toward their main by half of 60 s at 11 m/s: 330 m, to x = 1615
        let mid = r.rollout_at(1615.0, 1280.0).unwrap();
        assert!(mid.delta_s.abs() < 1.0, "{mid:?}");
        // 15 s either side is 82.5 m; well past that it is theirs
        assert_eq!(r.rollout_at(1800.0, 1280.0).unwrap().lead, Lead::Theirs);
        // a diagonal: 30 cells across and 30 down from our main is 30 * 14.142 m
        let r = compute_rollout(&inputs(&g, &l, RolloutMode::Tracked, 0.0, 0.0)).unwrap();
        let s = r.rollout_at(505.0, 1585.0).unwrap();
        assert!((s.our_s.unwrap() - 30.0 * std::f32::consts::SQRT_2 * 10.0 / 10.0).abs() < 0.05, "{s:?}");
    }

    #[test]
    fn the_raster_colours_each_side() {
        let (g, l) = (flat(), layer());
        let r = compute_rollout(&inputs(&g, &l, RolloutMode::Foot, 0.0, 0.0)).unwrap();
        let img = r.rgba();
        assert_eq!(img.len(), g.w * g.h * 4);
        let px = |x: f32, y: f32| {
            let c = g.cell_of(x, y) * 4;
            [img[c], img[c + 1], img[c + 2], img[c + 3]]
        };
        assert_eq!(px(600.0, 1280.0), RGBA_OURS);
        assert_eq!(px(1280.0, 1280.0), RGBA_MEET);
        assert_eq!(px(2000.0, 1280.0), RGBA_THEIRS);
        assert_eq!(r.rect(), [0.0, 0.0, 2560.0, 2560.0]);
    }

    #[test]
    fn deep_water_leaves_cells_unreachable() {
        let mut t = TerrainMap::empty();
        // a lake round x = 1280 from top to bottom: nobody crosses it
        for j in 0..t.res {
            for i in (t.res / 2 - 6)..(t.res / 2 + 6) {
                t.water[j * t.res + i] = WATER_DEEP;
            }
        }
        let g = Grid::build(&meta(2560.0), None, &t, &[], &Config::default());
        let l = layer();
        let r = compute_rollout(&inputs(&g, &l, RolloutMode::Wheeled, 0.0, 0.0)).unwrap();
        let s = r.rollout_at(600.0, 1280.0).unwrap();
        assert!(s.enemy_s.is_none() && s.our_s.is_some() && s.lead == Lead::Ours);
        let s = r.rollout_at(2000.0, 1280.0).unwrap();
        assert!(s.our_s.is_none() && s.lead == Lead::Theirs);
        // in the lake itself neither side gets there
        assert!(r.rollout_at(1280.0, 1280.0).is_none());
        assert!(r.rollout_at(-5.0, 10.0).is_none());
    }

    #[test]
    fn flag_rollouts_list_the_open_zones() {
        let (g, l) = (flat(), layer());
        let r = compute_rollout(&inputs(&g, &l, RolloutMode::Foot, 0.0, 0.0)).unwrap();
        let f = r.flag_rollouts(&l, &BTreeMap::new());
        assert_eq!(f.len(), 2, "{f:?}");
        let mid = f.iter().find(|z| z.name == "Mid").unwrap();
        assert_eq!(mid.sample.lead, Lead::DeadHeat);
        let near = f.iter().find(|z| z.name == "Near").unwrap();
        assert!((near.sample.delta_s - 340.0).abs() < 0.01);
    }

    #[test]
    fn needs_both_mains_and_a_real_team() {
        let g = flat();
        let mut l = layer();
        assert!(compute_rollout(&RolloutInputs { my_team: 3, ..inputs(&g, &l, RolloutMode::Foot, 0.0, 0.0) }).is_none());
        // seen from team 2 the sides swap
        let r = compute_rollout(&RolloutInputs { my_team: 2, ..inputs(&g, &l, RolloutMode::Foot, 0.0, 0.0) }).unwrap();
        assert_eq!(r.rollout_at(600.0, 1280.0).unwrap().lead, Lead::Theirs);
        l.slots.retain(|s| s.team != Some(2));
        assert!(compute_rollout(&inputs(&g, &l, RolloutMode::Foot, 0.0, 0.0)).is_none());
    }
}
