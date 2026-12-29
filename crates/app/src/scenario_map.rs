//! The Scenario Builder's map (#246): the picked layer's map with the scenario on it. Pick what to put
//! down, click where it goes, drag it to move it.

use crate::assets::{self, Job};
use crate::feeds::Precomputed;
use crate::live::topomap;
use crate::mapview::{self, MapView};
use crate::net::Remote;
use crate::scenery;
use crate::store::Settings;
use crate::style;
use egui::{Align2, Color32, Key, PointerButton, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use parking_lot::RwLock;
use squadprob_core::data::{Layer, VariantMeta};
use squadprob_core::flags::{self, Zone};
use squadprob_core::plan::PlanKind;
use squadprob_core::scenario::{Placing, Scenario, ScenarioItem, SpawnKind};
use squadprob_core::session::{fmt_clock, point_key, EditState, FlagState, FriendlyKind, MarkKind};
use std::collections::BTreeMap;
use std::sync::Arc;

/// How close (screen points) a click must be to an item to take it.
const HIT_PX: f32 = 14.0;

struct Loaded {
    layer: Layer,
    meta: VariantMeta,
    picture: Option<Arc<image::RgbaImage>>,
    shown: Option<Arc<egui::ColorImage>>,
}

struct Map {
    layer: Layer,
    meta: VariantMeta,
    picture: Option<Arc<image::RgbaImage>>,
    tex: Option<egui::TextureHandle>,
    /// The picture as loaded, and the (contrast, brightness) `tex` is graded with (#276).
    shown: Option<Arc<egui::ColorImage>>,
    graded: (f32, f32),
    /// The redrawn map, for the (look, roads and buildings) it was drawn with, with its contour lines
    /// (drawn on top at screen resolution); no texture when that failed.
    topo: Option<((usize, u8), Arc<squadprob_core::topo::Contours>, Option<egui::TextureHandle>, Option<Arc<egui::ColorImage>>)>,
    /// The capture zones for the success flags and side they were worked out with.
    zones: Vec<Zone>,
    flags: BTreeMap<String, FlagState>,
    zones_for: Option<(Vec<String>, u8)>,
}

/// The (look, detail), and the picture and contour lines being drawn in it.
type Drawing = ((usize, u8), Job<(egui::ColorImage, squadprob_core::topo::Contours)>);

pub struct ScenarioMap {
    /// Marker size factor from the settings, kept each frame (#277).
    marker_size: f32,
    /// Raw name of the layer that is shown or loading.
    raw: String,
    load: Option<Job<Loaded>>,
    error: Option<String>,
    map: Option<Map>,
    drawing: Option<Drawing>,
    /// Grades the redrawn picture with the contrast and brightness settings (#310).
    topo_grader: crate::tone::Grader,
    view: MapView,
    rect: Rect,
    armed: Option<Placing>,
    /// Whether units and spawns, and waves, go down for our side. Waves are the enemy's unless changed.
    ours: bool,
    wave_ours: bool,
    pub selected: Option<ScenarioItem>,
    /// The item being dragged, and where on it the pointer took hold (world units).
    drag: Option<(ScenarioItem, (f32, f32))>,
    /// The selection was made on the map, so the list should scroll to it.
    pub reveal: bool,
}

impl Default for ScenarioMap {
    fn default() -> Self {
        ScenarioMap {
            marker_size: 1.0,
            raw: String::new(),
            load: None,
            error: None,
            map: None,
            drawing: None,
            topo_grader: Default::default(),
            view: MapView::new((1.0, 1.0)),
            rect: Rect::NOTHING,
            armed: None,
            ours: true,
            wave_ours: false,
            selected: None,
            drag: None,
            reveal: false,
        }
    }
}

/// The mark an item is drawn as.
fn icon(ours: bool, unit: FriendlyKind) -> (MarkKind, Option<FriendlyKind>) {
    if ours {
        return (MarkKind::Friendly, Some(unit));
    }
    let k = match unit {
        FriendlyKind::Vehicle => MarkKind::Vehicle,
        FriendlyKind::Fob => MarkKind::Fob,
        FriendlyKind::Hab => MarkKind::Hab,
        FriendlyKind::Rally => MarkKind::Rally,
        _ => MarkKind::Seen,
    };
    (k, None)
}

fn unit_kind(k: PlanKind) -> FriendlyKind {
    match k {
        PlanKind::Squad => FriendlyKind::Squad,
        PlanKind::Vehicle => FriendlyKind::Vehicle,
        PlanKind::Rally => FriendlyKind::Rally,
        PlanKind::Fob => FriendlyKind::Fob,
        PlanKind::Hab => FriendlyKind::Hab,
    }
}

fn placing_kind(p: Placing) -> FriendlyKind {
    match p {
        Placing::Squad | Placing::Wave => FriendlyKind::Squad,
        Placing::Vehicle => FriendlyKind::Vehicle,
        Placing::Fob => FriendlyKind::Fob,
        Placing::Hab => FriendlyKind::Hab,
        Placing::Rally => FriendlyKind::Rally,
    }
}

/// An item's side, shape and label.
fn describe(sc: &Scenario, item: ScenarioItem) -> Option<(bool, FriendlyKind, String)> {
    Some(match item {
        ScenarioItem::Unit(i) => {
            let u = sc.start_positions.get(i)?;
            (u.team == sc.my_team, unit_kind(u.kind), u.label.clone())
        }
        ScenarioItem::Spawn(i) => {
            let s = sc.spawns.get(i)?;
            let k = match s.kind {
                SpawnKind::Main | SpawnKind::Fob => FriendlyKind::Fob,
                SpawnKind::Hab => FriendlyKind::Hab,
                SpawnKind::Rally => FriendlyKind::Rally,
            };
            (s.team == sc.my_team, k, s.label.clone())
        }
        ScenarioItem::Wave(i) => {
            let w = sc.reinforcements.get(i)?;
            (w.team == sc.my_team, unit_kind(w.kind), format!("{} · {}", w.label, fmt_clock(w.t)))
        }
    })
}

/// Every key a capture zone goes by.
pub fn zone_keys(layer: &Layer, z: &Zone) -> Vec<String> {
    z.copies.iter().map(|&(s, p)| point_key(&layer.slots[s].id, &layer.slots[s].points[p].name)).collect()
}

fn load(remote: &Remote, raw: &str) -> Result<Loaded, String> {
    let layer = assets::load_layer(remote, raw, false)?;
    let (meta, img) = assets::load_map(remote, &layer.variant)?;
    let (picture, shown) = img.map(assets::pictures).unzip();
    Ok(Loaded { layer, meta, picture, shown })
}

/// The redrawn map, with its buildings, trees and fine ground when they can be had.
fn draw(
    remote: &Remote,
    meta: VariantMeta,
    picture: Option<Arc<image::RgbaImage>>,
    look: usize,
    detail: u8,
    playable: Option<[f32; 4]>,
    border: Vec<(f32, f32)>,
) -> (egui::ColorImage, squadprob_core::topo::Contours) {
    let heights = assets::load_heights(remote, &meta);
    let roads = Precomputed::roads_of(remote, &meta.id).unwrap_or_default();
    let plan = meta
        .world_corners
        .and_then(|c| scenery::load(remote, &meta.map_id, meta.width, meta.height, c, heights.clone(), meta.squadcalc3d.clone(), &border).ok())
        .map(|b| b.plan)
        .unwrap_or_default();
    let from = topomap::Source { size: (meta.width, meta.height), map: meta.map_id, corners: meta.world_corners, picture, heights, roads: Arc::new(roads), playable, border };
    from.draw(&plan, look, detail)
}

impl ScenarioMap {
    /// Another scenario is open: nothing of the old one stays selected.
    pub fn reset(&mut self) {
        self.selected = None;
        self.drag = None;
        self.armed = None;
    }

    /// The layer on show and its capture zones, once it has loaded.
    pub fn zones(&self) -> Option<(&Layer, &[Zone])> {
        self.map.as_ref().map(|m| (&m.layer, m.zones.as_slice()))
    }

    /// Whether a point is off the map on show, as things placed on another map can be.
    pub fn outside(&self, (x, y): (f32, f32)) -> bool {
        self.map.as_ref().is_some_and(|m| x < 0.0 || y < 0.0 || x > m.meta.width || y > m.meta.height)
    }

    /// Select an item from the list, and bring it into view if it isn't.
    pub fn select(&mut self, sc: &Scenario, item: ScenarioItem) {
        self.selected = Some(item);
        if let Some((x, y)) = sc.item_pos(item) {
            if self.rect.is_positive() && !self.rect.shrink(30.0).contains(self.view.to_screen(self.rect, x, y)) {
                self.view.center = (x, y);
            }
        }
    }

    /// Take an item out. The numbers of the others change, so nothing stays selected.
    pub fn remove(&mut self, sc: &mut Scenario, item: ScenarioItem) {
        sc.remove_item(item);
        self.selected = None;
        self.drag = None;
    }

    /// Load and draw what the scenario's layer needs, and keep up with its flags.
    pub fn update(&mut self, ctx: &egui::Context, settings: &Settings, remote: &Arc<RwLock<Remote>>, sc: &Scenario) {
        if self.raw != sc.layer {
            self.raw = sc.layer.clone();
            (self.map, self.error, self.drawing, self.load) = (None, None, None, None);
            self.drag = None;
            self.view.fitted = false;
            if !self.raw.is_empty() {
                let (r, raw) = (remote.read().clone(), self.raw.clone());
                self.load = Some(Job::spawn("scenario-map", ctx, move || load(&r, &raw)));
            }
        }
        if let Some(r) = self.load.as_mut().and_then(|j| j.take()) {
            self.load = None;
            match r {
                Ok(l) => {
                    let g = (settings.map_contrast, settings.ground_brightness);
                    let tex = l.shown.as_ref().map(|i| ctx.load_texture("scenario-map", crate::tone::grade(i, g.0, g.1), texture_options()));
                    self.map = Some(Map { layer: l.layer, meta: l.meta, picture: l.picture, tex, shown: l.shown, graded: g, topo: None, zones: Vec::new(), flags: BTreeMap::new(), zones_for: None });
                }
                Err(e) => self.error = Some(e),
            }
        }
        let Some(m) = &mut self.map else { return };
        let g = (settings.map_contrast, settings.ground_brightness);
        if g != m.graded {
            m.graded = g;
            if let (Some(i), Some(t)) = (&m.shown, &mut m.tex) {
                t.set(crate::tone::grade(i, g.0, g.1), texture_options());
            }
        }
        if m.zones_for.as_ref().is_none_or(|(f, t)| *f != sc.success_flags || *t != sc.my_team) {
            // as a run will read them
            let state = EditState { flag_events: sc.flag_events(), ..Default::default() };
            m.flags = flags::flags_at(&m.layer, &state, 0.0);
            m.zones = flags::zones(&m.layer, &m.flags, sc.my_team);
            m.zones_for = Some((sc.success_flags.clone(), sc.my_team));
        }
        if let Some((key, r)) = self.drawing.as_mut().and_then(|(k, j)| j.take().map(|r| (*k, r))) {
            self.drawing = None;
            let (lines, tex, src) = match r {
                Ok((img, lines)) => {
                    let img = Arc::new(img);
                    (lines, Some(ctx.load_texture("scenario-topo", img.clone(), texture_options())), Some(img))
                }
                Err(_) => Default::default(),
            };
            m.topo = Some((key, Arc::new(lines), tex, src));
        }
        if let Some((_, _, Some(t), Some(src))) = &mut m.topo {
            if let Some(img) = self.topo_grader.poll(ctx, src, g) {
                t.set(img, texture_options());
            }
        }
        if let Some(look) = topomap::look(settings) {
            let key = (look, topomap::detail(settings));
            if self.drawing.is_none() && m.topo.as_ref().is_none_or(|t| t.0 != key) {
                let (r, meta, pic) = (remote.read().clone(), m.meta.clone(), m.picture.clone());
                let playable = topomap::border_box(&m.layer.border);
                let border = m.layer.border.clone();
                self.drawing = Some((key, Job::spawn("scenario-topo", ctx, move || Ok(draw(&r, meta, pic, key.0, key.1, playable, border)))));
            }
        }
    }

    /// The nearest item under the pointer.
    fn hit(&self, sc: &Scenario, pos: Pos2) -> Option<ScenarioItem> {
        let hit_px = style::hit_px(HIT_PX, self.marker_size);
        let d = |i: &ScenarioItem| sc.item_pos(*i).map_or(f32::MAX, |(x, y)| self.view.to_screen(self.rect, x, y).distance(pos));
        // the last one drawn is on top
        sc.items().into_iter().rev().filter(|i| d(i) <= hit_px).min_by(|a, b| d(a).total_cmp(&d(b)))
    }

    /// A world point, kept on the map.
    fn on_map(&self, (x, y): (f32, f32)) -> (f32, f32) {
        let (w, h) = self.map.as_ref().map_or((f32::MAX, f32::MAX), |m| (m.meta.width, m.meta.height));
        (x.clamp(0.0, w), y.clamp(0.0, h))
    }

    /// Whether what is placed next is ours.
    fn side(&mut self) -> &mut bool {
        if self.armed == Some(Placing::Wave) { &mut self.wave_ours } else { &mut self.ours }
    }

    /// The keys of the capture zone whose number is under the pointer.
    fn flag_hit(&self, pos: Pos2) -> Option<Vec<String>> {
        let m = self.map.as_ref()?;
        let d = |z: &Zone| {
            let p = &m.layer.slots[z.slot].points[z.point];
            self.view.to_screen(self.rect, p.x, p.y).distance(pos)
        };
        let z = m.zones.iter().filter(|z| z.open && d(z) <= 12.0).min_by(|a, b| d(a).total_cmp(&d(b)))?;
        Some(zone_keys(&m.layer, z))
    }

    /// A click: take the item there, else put down what is armed, else tick or untick the flag there,
    /// else let go of the selection.
    fn click(&mut self, sc: &mut Scenario, pos: Pos2) {
        let w = self.view.to_world(self.rect, pos);
        if let Some(i) = self.hit(sc, pos) {
            self.selected = Some(i);
            self.reveal = true;
        } else if let Some(what) = self.armed {
            if self.outside(w) {
                return;
            }
            let team = if *self.side() { sc.my_team } else { 3 - sc.my_team };
            self.selected = Some(sc.place(what, team, w.0, w.1));
            self.reveal = true;
        } else if let Some(keys) = self.flag_hit(pos) {
            sc.toggle_success_flag(&keys);
        } else {
            self.selected = None;
        }
    }

    fn start_drag(&mut self, sc: &Scenario, pos: Pos2) {
        self.drag = self.hit(sc, pos).and_then(|i| {
            let (at, w) = (sc.item_pos(i)?, self.view.to_world(self.rect, pos));
            self.selected = Some(i);
            self.reveal = true;
            Some((i, (w.0 - at.0, w.1 - at.1)))
        });
    }

    fn drag_to(&mut self, sc: &mut Scenario, pos: Pos2) {
        if let Some((i, grab)) = self.drag {
            let w = self.view.to_world(self.rect, pos);
            let (x, y) = self.on_map((w.0 - grab.0, w.1 - grab.1));
            sc.move_item(i, x, y);
        }
    }

    fn keys(&mut self, ctx: &egui::Context, sc: &mut Scenario) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) && self.armed.take().is_none() {
            self.selected = None;
        }
        if ctx.input(|i| i.key_pressed(Key::Delete)) {
            if let Some(i) = self.selected {
                self.remove(sc, i);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, settings: &Settings, sc: &mut Scenario) {
        self.marker_size = settings.marker_size;
        let ctx = ui.ctx().clone();
        let rect = ui.available_rect_before_wrap();
        self.rect = rect;
        let resp = ui.interact(rect, ui.scope_id().with("scenario-map"), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, style::BG);
        let Some(size) = self.map.as_ref().map(|m| (m.meta.width, m.meta.height)) else {
            let mut retry = false;
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(rect.height() * 0.4);
                    if let Some(e) = &self.error {
                        ui.label(RichText::new("Couldn't load this map").strong());
                        ui.label(RichText::new(e).color(style::ENEMY_TEXT));
                        retry = ui.button("Try again").clicked();
                    } else {
                        ui.spinner();
                        ui.label("Loading the map…");
                    }
                });
            });
            if retry {
                self.raw.clear();
            }
            return;
        };
        if !self.view.fitted && rect.width() > 10.0 {
            // clear of the tool bar at the bottom
            self.view.fit(rect, size, 120.0);
        }
        if let Some(hp) = resp.hover_pos() {
            self.view.wheel(ui, rect, size, hp);
        }

        self.keys(&ctx, sc);
        if resp.drag_started_by(PointerButton::Primary) {
            if let Some(start) = ui.input(|i| i.pointer.press_origin()) {
                self.start_drag(sc, start);
            }
        }
        if resp.dragged_by(PointerButton::Primary) && self.drag.is_some() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.drag_to(sc, p);
            }
        } else if resp.dragged() {
            self.view.pan(resp.drag_delta());
        }
        if resp.drag_stopped() {
            self.drag = None;
        }
        if resp.clicked_by(PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                self.click(sc, p);
            }
        }

        self.draw(&painter, settings, sc);
        if let Some(h) = resp.hover_pos() {
            let w = self.view.to_world(rect, h);
            if let (Some(what), None, None) = (self.armed, self.hit(sc, h), self.drag) {
                if !self.outside(w) {
                    let (k, f) = icon(*self.side(), placing_kind(what));
                    style::draw_mark(&painter, h + Vec2::splat(16.0), k, f, style::msize(7.0, self.marker_size), 0.8, false);
                }
            }
            ctx.set_cursor_icon(match (self.drag, self.hit(sc, h), self.armed) {
                (Some(_), ..) => egui::CursorIcon::Grabbing,
                (_, Some(_), _) => egui::CursorIcon::Grab,
                (.., Some(_)) => egui::CursorIcon::Crosshair,
                _ if self.flag_hit(h).is_some() => egui::CursorIcon::PointingHand,
                _ => egui::CursorIcon::Default,
            });
        }
        self.tool_bar(&ctx, sc);
    }

    fn draw(&self, painter: &egui::Painter, settings: &Settings, sc: &Scenario) {
        let Some(m) = &self.map else { return };
        let (view, rect, size) = (&self.view, self.rect, (m.meta.width, m.meta.height));
        let map_rect = Rect::from_min_max(view.to_screen(rect, 0.0, 0.0), view.to_screen(rect, size.0, size.1));
        let topo = m.topo.as_ref().filter(|_| topomap::look(settings).is_some()).and_then(|t| t.2.as_ref());
        match topo.or(m.tex.as_ref()) {
            Some(t) => drop(painter.image(t.id(), map_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE)),
            None => drop(painter.rect_filled(map_rect, 0.0, Color32::from_rgb(52, 58, 50))),
        }
        if let (Some(look), true, Some((_, lines, _, _))) = (topomap::look(settings), settings.show_contours, m.topo.as_ref()) {
            topomap::paint_contours(painter, lines, topomap::line_color(look), view.zoom, rect, |x, y| view.to_screen(rect, x, y));
        }
        if let (Some(look), true, Some((_, lines, _, _))) = (topomap::look(settings), settings.show_contours && settings.show_contour_labels, m.topo.as_ref()) {
            topomap::paint_contour_labels(painter, lines, topomap::line_color(look), view.zoom, rect, |x, y| view.to_screen(rect, x, y));
        }
        if let (Some(look), true, Some((_, lines, _, _))) = (topomap::look(settings), settings.show_spot_heights, m.topo.as_ref()) {
            topomap::paint_spot_heights(painter, lines, topomap::line_color(look), rect, |x, y| view.to_screen(rect, x, y));
        }
        if settings.show_grid {
            mapview::draw_grid(painter, view, rect, size, rect.min);
        }
        mapview::draw_border(painter, view, rect, &m.layer, size);
        mapview::draw_protection(painter, view, rect, &m.layer, sc.my_team);
        let sit = squadprob_core::flags::situation(&m.layer, &m.flags, sc.my_team, 1.0, 0.4);
        mapview::draw_lanes(painter, view, rect, &m.layer, &m.flags, &sit);
        mapview::draw_mains(painter, view, rect, &m.layer, sc.my_team);
        for z in m.zones.iter().filter(|z| z.open) {
            let pt = &m.layer.slots[z.slot].points[z.point];
            let on = z.state == FlagState::Active;
            let col = style::flag_color(z.state);
            let r = mapview::draw_zone(painter, view, rect, pt, col, 1.0, on);
            let p = view.to_screen(rect, pt.x, pt.y);
            mapview::draw_badge(painter, p, &z.number.map(|n| n.to_string()).unwrap_or_default(), col, 1.0);
            if on || view.zoom > 0.35 {
                style::label(painter, p + Vec2::new(0.0, r + 2.0), Align2::CENTER_TOP, &pt.name, 11.5, style::TEXT);
            }
        }
        for item in sc.items() {
            let (Some((ours, kind, label)), Some((x, y))) = (describe(sc, item), sc.item_pos(item)) else { continue };
            let p = view.to_screen(rect, x, y);
            let on = self.selected == Some(item);
            if on && kind == FriendlyKind::Fob {
                mapview::fob_rings(painter, p, view.zoom, m.meta.fob_exclusion, if ours { style::FRIEND } else { style::ENEMY });
            }
            let (k, f) = icon(ours, kind);
            let ms = self.marker_size;
            style::draw_mark(painter, p, k, f, style::msize(10.0, ms), 1.0, on);
            if matches!(item, ScenarioItem::Wave(_)) {
                // not there yet: a yellow ring, and when it comes in the label
                painter.circle_stroke(p, style::msize(14.0, ms), Stroke::new(3.5, Color32::from_black_alpha(160)));
                painter.circle_stroke(p, style::msize(14.0, ms), Stroke::new(2.0, style::ACTIVE));
            }
            style::label(painter, p + Vec2::new(0.0, style::msize(18.0, ms)), Align2::CENTER_TOP, &label, style::label_pt(11.5, ms), if ours { style::FRIEND_TEXT } else { style::ENEMY_TEXT });
        }
    }

    /// What to put down and for whom, over the bottom of the map.
    fn tool_bar(&mut self, ctx: &egui::Context, sc: &Scenario) {
        const CELL: Vec2 = Vec2::new(56.0, 38.0);
        let button = |ui: &mut egui::Ui, on: bool, name: &str, mark: (MarkKind, Option<FriendlyKind>), wave: bool| {
            let (r, resp) = ui.allocate_exact_size(CELL, Sense::click());
            let p = ui.painter();
            p.rect_filled(r, 3.0, if on { style::ACCENT } else if resp.hovered() { Color32::from_rgb(52, 52, 54) } else { Color32::TRANSPARENT });
            let at = Pos2::new(r.center().x, r.top() + 13.0);
            if on {
                p.circle_filled(at, 11.0, Color32::from_black_alpha(150));
            }
            style::draw_mark(p, at, mark.0, mark.1, 6.5, 1.0, false);
            if wave {
                p.circle_stroke(at, 10.0, Stroke::new(1.5, style::ACTIVE));
            }
            p.text(r.center_bottom() - Vec2::new(0.0, 1.0), Align2::CENTER_BOTTOM, name, egui::FontId::proportional(11.0), if on { style::TEXT } else { style::TEXT_DIM });
            resp
        };
        let (rect, side) = (self.rect, *self.side());
        let foot = Pos2::new(rect.center().x, rect.bottom() - 12.0);
        egui::Area::new(egui::Id::unique("scenario-tools")).order(egui::Order::Middle).pivot(Align2::CENTER_BOTTOM).fixed_pos(foot).show(ctx, |ui| {
            style::card().inner_margin(4.0).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    let what = match self.armed {
                        Some(p) => format!("Click the map to place: {} {}. Esc to stop.", if side { "our" } else { "enemy" }, p.label()),
                        None if sc.items().is_empty() => "Pick what to place, then click the map.".into(),
                        None => "Drag to move, Del removes. Click a flag to make it a success flag.".to_string(),
                    };
                    ui.label(RichText::new(what).size(11.5).color(style::TEXT_DIM));
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (ours, name, tip) in [(true, "Ours", "Place for our side"), (false, "Enemy", "Place for the enemy")] {
                        let txt = RichText::new(name).size(12.0).color(if side == ours { style::TEXT } else { style::TEXT_DIM });
                        let fill = match (side == ours, ours) {
                            (false, _) => Color32::TRANSPARENT,
                            (_, true) => style::FRIEND,
                            _ => style::ENEMY_DARK,
                        };
                        if ui.add(egui::Button::new(txt).fill(fill).min_size(Vec2::new(50.0, CELL.y))).on_hover_text(tip).clicked() {
                            *self.side() = ours;
                        }
                    }
                    ui.separator();
                    for p in Placing::ALL {
                        let wave = p == Placing::Wave;
                        let mark = icon(if wave { self.wave_ours } else { self.ours }, placing_kind(p));
                        let on = self.armed == Some(p);
                        let tip = if wave { "Reinforcements that arrive later in the match. Set when in the list on the left." } else { "Click the map to place it. Drag it to move it." };
                        if button(ui, on, p.label(), mark, wave).on_hover_text(tip).clicked() {
                            self.armed = if on { None } else { Some(p) };
                        }
                    }
                });
            });
        });
    }
}

fn texture_options() -> egui::TextureOptions {
    egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2 km map with a flag that two lanes list, shown at one point a metre.
    fn shown() -> (ScenarioMap, Scenario) {
        let meta = serde_json::from_value(serde_json::json!({"id": "t", "mapId": "t", "mapName": "Test", "width": 2000.0, "height": 2000.0})).unwrap();
        let point = |n: &str, x: f32| serde_json::json!([{"name": n, "x": x, "y": 1000.0, "r": 60.0}]);
        let layer = serde_json::from_value(serde_json::json!({
            "rawName": "T", "name": "Test", "variant": "t", "gamemode": "RAAS",
            "slots": [
                {"id": "M1", "name": "M1", "x": 100.0, "y": 1000.0, "team": 1, "points": point("Main 1", 100.0)},
                {"id": "A", "name": "A", "x": 1000.0, "y": 1000.0, "points": point("Mill", 1000.0)},
                {"id": "B", "name": "B", "x": 1000.0, "y": 1000.0, "points": point("Mill", 1000.0)},
                {"id": "M2", "name": "M2", "x": 1900.0, "y": 1000.0, "team": 2, "points": point("Main 2", 1900.0)}
            ],
            "edges": [["M1", "A"], ["M1", "B"], ["A", "M2"], ["B", "M2"]]
        }))
        .unwrap();
        let map = Map { layer, meta, picture: None, tex: None, shown: None, graded: (1.0, 1.0), topo: None, zones: Vec::new(), flags: BTreeMap::new(), zones_for: None };
        let mut m = ScenarioMap { raw: "T".into(), map: Some(map), rect: Rect::from_min_size(Pos2::ZERO, Vec2::splat(2000.0)), ..Default::default() };
        m.view = MapView { center: (1000.0, 1000.0), zoom: 1.0, fitted: true };
        let mut sc = Scenario::new("s".into(), "S", 0);
        sc.layer = "T".into();
        (m, sc)
    }

    #[test]
    fn clicking_places_what_is_armed_for_the_chosen_side() {
        let (mut m, mut sc) = shown();
        m.click(&mut sc, Pos2::new(300.0, 300.0));
        assert!(sc.items().is_empty(), "nothing is armed");
        m.armed = Some(Placing::Squad);
        m.click(&mut sc, Pos2::new(300.0, 400.0));
        *m.side() = false;
        m.armed = Some(Placing::Hab);
        m.click(&mut sc, Pos2::new(500.0, 500.0));
        // waves are the enemy's from the start, and keep their own side
        m.ours = true;
        m.armed = Some(Placing::Wave);
        m.click(&mut sc, Pos2::new(700.0, 700.0));
        assert_eq!((sc.start_positions[0].team, sc.start_positions[0].x, sc.start_positions[0].y), (1, 300.0, 400.0));
        assert_eq!((sc.spawns[0].team, sc.reinforcements[0].team), (2, 2));
        assert_eq!(m.selected, Some(ScenarioItem::Wave(0)));
        // a click on something there takes it, armed or not, and one off the map does nothing
        m.click(&mut sc, Pos2::new(305.0, 400.0));
        assert_eq!((m.selected, sc.items().len()), (Some(ScenarioItem::Unit(0)), 3));
        m.click(&mut sc, Pos2::new(-50.0, 400.0));
        assert_eq!(sc.items().len(), 3);
        m.armed = None;
        m.click(&mut sc, Pos2::new(1500.0, 400.0));
        assert_eq!(m.selected, None);
    }

    #[test]
    fn dragging_moves_an_item_by_where_it_was_held_and_stops_at_the_edge() {
        let (mut m, mut sc) = shown();
        let i = sc.place(Placing::Rally, 1, 300.0, 300.0);
        m.start_drag(&sc, Pos2::new(500.0, 500.0));
        assert!(m.drag.is_none(), "empty ground");
        m.start_drag(&sc, Pos2::new(305.0, 300.0));
        m.drag_to(&mut sc, Pos2::new(805.0, 900.0));
        assert_eq!(sc.item_pos(i), Some((800.0, 900.0)));
        m.drag_to(&mut sc, Pos2::new(2600.0, -40.0));
        assert_eq!(sc.item_pos(i), Some((2000.0, 0.0)));
        m.remove(&mut sc, i);
        assert!(m.drag.is_none() && m.selected.is_none() && sc.items().is_empty());
    }

    #[test]
    fn a_flag_in_two_lanes_is_listed_once_and_lights_up_when_ticked() {
        let (mut m, mut sc) = shown();
        let ctx = egui::Context::default();
        let remote = Arc::new(RwLock::new(Remote::new("", Default::default(), None, &crate::store::Paths { root: std::env::temp_dir().join("squadprob-scenario-map") })));
        // the game picture, so nothing is drawn in the background
        let settings = Settings { map_look: 0, ..Default::default() };
        m.update(&ctx, &settings, &remote, &sc);
        let (layer, zones) = m.zones().unwrap();
        assert_eq!(zones.len(), 1);
        let keys = zone_keys(layer, &zones[0]);
        assert_eq!(keys, ["A/Mill", "B/Mill"]);
        // stored under either lane's name
        sc.success_flags = vec!["B/Mill".into()];
        m.update(&ctx, &settings, &remote, &sc);
        assert_eq!(m.zones().unwrap().1[0].state, FlagState::Active);
        // a click on the flag does the same, unless something is being placed there
        m.click(&mut sc, Pos2::new(1005.0, 1000.0));
        assert!(sc.success_flags.is_empty());
        m.armed = Some(Placing::Squad);
        m.click(&mut sc, Pos2::new(1005.0, 1000.0));
        assert!(sc.success_flags.is_empty() && sc.start_positions.len() == 1);
        m.update(&ctx, &settings, &remote, &sc);
        assert_eq!(m.zones().unwrap().1[0].state, FlagState::Neutral);
    }
}
