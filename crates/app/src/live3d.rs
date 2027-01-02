//! The Live map in 3D (#6): terrain from `view3d`, with flags, marks, the playable border and
//! mortar shots drawn over it. Shots are full arcs from firing point to target, with the impact
//! ellipse, damage rings and max range draped on the ground, as in SquadCalc's 3D mode.

use super::*;
use crate::scshapes::{classify_vehicle, UnitModel};
use crate::view3d::{trajectory, Scene, UnitInstance, View3d};

impl Live {
    pub(super) fn map3d(&mut self, ui: &mut egui::Ui, settings: &mut Settings, rs: &eframe::egui_wgpu::RenderState) {
        let ctx = ui.ctx().clone();
        self.marker_size = settings.marker_size;
        let rect = ui.available_rect_before_wrap();
        self.map_rect = rect;
        let resp = ui.interact(rect, ui.scope_id().with("map3d"), Sense::click_and_drag());
        let mut v3 = match self.view3d.take() {
            Some(v) => v,
            None => {
                let hs = self.data.heights.as_ref().map(|(v, w, h)| (v.as_slice(), *w, *h));
                let mut v = View3d::new(self.data.meta.width, self.data.meta.height, hs);
                // start over the shot if there is one, else over the whole map
                if let Some(b) = self.mortar_to {
                    v.look_at(b.0, b.1, 1400.0);
                }
                v
            }
        };
        if self.entering_3d {
            self.entering_3d = false;
            // straight down over what the flat map showed, at the same scale, then tilt up
            let frame = self.view.fitted.then(|| (self.view.center, rect.height() / self.view.zoom));
            v3.enter_from_top_down(frame, settings.tilt_pitch);
        }
        if self.tilt_flat {
            self.tilt_flat = false;
            if !v3.is_top_down() {
                settings.tilt_pitch = v3.cam.pitch.clamp(0.2, 1.3);
            }
            v3.tilt_to_flat();
        }
        if self.tilt_snap {
            self.tilt_snap = false;
            if v3.is_top_down() {
                v3.tilt_to(settings.tilt_pitch);
            } else {
                settings.tilt_pitch = v3.cam.pitch.clamp(0.2, 1.3);
                v3.tilt_to(crate::view3d::TOP_DOWN_PITCH);
            }
        }
        if v3.step_tilt(ctx.input(|i| i.stable_dt).min(0.1)) {
            ctx.request_repaint();
        }
        if self.leaving_3d && !v3.tilting() {
            // arrived straight down: the flat map continues from the same place and scale
            // (a drag that took the view over cancels the switch instead)
            self.leaving_3d = false;
            if let Some((c, h)) = v3.flat_frame().filter(|_| v3.is_top_down()) {
                self.view.center = c;
                self.view.zoom = (rect.height() / h).clamp(0.01, 4.0);
                self.view.fitted = true;
                self.show_3d = false;
                ctx.request_repaint();
            }
        }
        v3.exag = self.exag3d;
        v3.brightness = settings.ground_brightness;
        v3.contrast = settings.map_contrast;
        v3.collide = settings.cam_collide;
        self.poll_scenery(&ctx, &mut v3);
        self.update_heat(&ctx, settings);
        self.grade_minimap(&ctx, settings);
        // WASD always fly the camera here, unless a text field or an open radial menu has the keys
        let keys = !ctx.egui_wants_keyboard_input() && self.radial.is_none();
        let allow_pan = !matches!(self.drag, Drag::Exposure { .. } | Drag::Mortar { .. });
        // the locked pointer is given back on Esc, lost window focus, or when a ring, text field or panel needs it
        let release = ctx.input(|i| i.key_pressed(egui::Key::Escape) || !i.focused) || !keys || !resp.hovered();
        if release {
            v3.set_lock(&ctx, false);
        }
        let flying = v3.input(ui, &resp, keys, allow_pan, settings.show_buildings);
        self.hover_world = v3.hover_surface.map(|(x, y, _)| (x, y)).or(v3.hover);
        self.hover_elev = v3.hover_surface.map(|(_, _, e)| e).unwrap_or(0.0);
        self.update_exposure(&ctx);
        self.sync_reach(&ctx, settings.show_emplacement_reach);
        self.update_route(&ctx, settings);
        self.update_cones3d(&ctx);

        let topo = self.topo_image(settings);
        let overlay = topo.as_ref().map(|(i, key)| (&**i, *key));
        let g = &self.data.grid;
        let heat = (self.heat_dims.0 > 0).then(|| (self.heat_scalar.as_slice(), self.heat_dims.0, self.heat_dims.1, self.heat_rev, (g.w as f32 * g.cell, g.h as f32 * g.cell), self.heat_lut.as_slice()));
        let e = &self.exposure;
        // the exposure tool's shading, else the defilade map (#420), else where the route is seen from (#121),
        // else the opening rollout (#419); blended with emplacement reach (#303)
        let base_expo = e
            .has_image()
            .then(|| (e.img.as_slice(), e.img_w, e.img_h, e.rev, e.img_rect))
            .or(self.exp.defilade.picture())
            .or(self.route.image())
            .or(self.exp.rollout.picture());
        let blended = self.reach_blend.update(base_expo, &self.reach);
        let exposure = if blended { Some(self.reach_blend.image()) } else { base_expo };
        let zones = if settings.show3d_zones { self.zone_volumes(&v3) } else { Vec::new() };
        let units = self.units3d(settings.show3d_marks);
        let contours = self.contour_style(settings, &v3);
        let scene = Scene { minimap: self.data.minimap.as_deref(), overlay, heat, contours, exposure, grid: settings.show_grid, buildings: settings.show_buildings, trees: settings.show_trees, fx: settings.show3d_fx, zones: &zones, units: &units };
        v3.paint(ui, rect, rs, &scene);

        let painter = ui.painter_at(rect);
        if settings.show_grid {
            Self::draw3d_grid_labels(&v3, &painter);
        }
        if let Some((lines, col)) = self.contour_labels(settings) {
            // labels sit on the ground at their line's height; drop any that would crowd one already placed
            let mut placed: Vec<egui::Pos2> = Vec::new();
            for l in &lines.index_labels {
                let Some(p) = v3.project(v3.on_ground(l.x, l.y, 2.0)) else { continue };
                if !rect.expand(20.0).contains(p) || placed.iter().any(|q| q.distance(p) < 90.0) {
                    continue;
                }
                placed.push(p);
                style::label(&painter, p, Align2::CENTER_CENTER, &topomap::spot_label(l.elev_m), 10.5, col);
            }
        }
        if let Some((lines, col)) = self.spot_heights(settings) {
            for s in &lines.peaks {
                if let Some(p) = v3.project(v3.on_ground(s.x, s.y, 6.0)) {
                    painter.circle_filled(p, 2.0, col);
                    style::label(&painter, p + egui::vec2(0.0, -8.0), Align2::CENTER_BOTTOM, &topomap::spot_label(s.h), 11.0, col);
                }
            }
            for s in &lines.saddles {
                if let Some(p) = v3.project(v3.on_ground(s.x, s.y, 6.0)) {
                    painter.circle_filled(p, 1.5, col);
                    style::label(&painter, p + egui::vec2(0.0, -8.0), Align2::CENTER_BOTTOM, &topomap::saddle_label(s.h), 10.5, col);
                }
            }
        }
        self.draw3d_layer(&v3, &painter, settings.show3d_flag_order);
        self.draw3d_exposure(&v3, &painter);
        self.draw3d_cones(&v3, &painter);
        let at = |x: f32, y: f32| v3.project(v3.on_ground(x, y, 1.5));
        let ring = |c: (f32, f32), r: f32| {
            let mut pts = Self::ground_ring(&v3, c, r);
            pts.extend(pts.first().copied());
            Self::draped(&v3, &pts, false, 2.0)
        };
        self.draw_supply(&painter, |l| Self::draped(&v3, l, false, 1.5), ring);
        self.draw_ambush(&painter, at, |l| Self::draped(&v3, l, false, 1.5), ring);
        self.draw_fob_supply(&painter, at);
        self.draw_fobs(&painter, at, ring);
        self.draw_hunts(&painter, at, ring);
        self.draw_route(&painter, at, |l| Self::draped(&v3, l, false, 1.5));
        self.draw_plan_overlay(&painter, at, |l| Self::draped(&v3, l, false, 1.5));
        self.draw_exp_overlays_3d(&v3, &painter, rect, settings);
        self.draw_bearings(&painter, settings.show3d_marks, at, |l| Self::draped(&v3, l, false, 1.5));
        if settings.show3d_marks {
            self.draw3d_marks(&v3, &painter);
        }
        if settings.show3d_arcs {
            self.draw3d_mortar(&v3, &painter, settings);
        }

        // dragging an existing exposure point or mortar handle in 3D (onto ground or building surfaces, #199, #396)
        if resp.drag_started_by(PointerButton::Primary) && matches!(self.tool, Tool::Exposure | Tool::Select) {
            if let Some(start) = ui.input(|i| i.pointer.press_origin()) {
                if self.tool == Tool::Select {
                    if let Some(is_from) = self.mortar_hit(start, settings.show3d_arcs, |x, y| v3.project(v3.on_ground(x, y, 0.0))) {
                        self.radial = None;
                        self.drag = Drag::Mortar { is_from };
                    }
                }
                if !matches!(self.drag, Drag::Mortar { .. }) {
                    if let Some(idx) = self.exposure_hit(start, |i, x, y| v3.project(v3.on_ground(x, y, self.session.state.exposure_elev(i) + super::exposure::EYE_M))) {
                        self.radial = None;
                        let pt = self.session.state.exposure_points[idx];
                        let elev = self.session.state.exposure_elev(idx);
                        self.drag = Drag::Exposure { idx, to: pt, elev };
                    }
                }
            }
        }
        if resp.dragged_by(PointerButton::Primary) {
            if let Some(pp) = resp.interact_pointer_pos() {
                if let Some((x, y, e)) = v3.pick_surface(pp, settings.show_buildings) {
                    match &mut self.drag {
                        Drag::Exposure { to, elev, .. } => {
                            *to = (x, y);
                            *elev = e;
                        }
                        Drag::Mortar { is_from } => {
                            let is_from = *is_from;
                            self.set_mortar_point(is_from, (x, y));
                        }
                        _ => {}
                    }
                }
            }
        }
        if resp.drag_stopped() {
            if let Drag::Exposure { idx, to, elev } = std::mem::replace(&mut self.drag, Drag::None) {
                self.edit(|st, _| st.move_exposure(idx, to.0, to.1, elev));
            }
        }

        // double click flies to the point (and drops the ring its first click opened)
        // while a plan or a bearing takes clicks, two quick ones are two points
        let double = resp.double_clicked_by(PointerButton::Primary) && !self.plan_armed() && !self.bearing_armed();
        if double {
            self.radial = None;
            if let Some(w) = resp.interact_pointer_pos().and_then(|p| v3.pick(p)) {
                let d = (v3.on_ground(w.0, w.1, 0.0) - v3.cam.eye()).length() * 0.6;
                v3.look_at(w.0, w.1, d);
            }
        }
        // the radial rings turn with the camera so their compass points match the ground
        let turn = v3.cam.yaw.to_degrees();
        // left click: aim the mortar, place a pending outcome or an armed mark, or (as in 2D) open
        // the ring for a flag or the ground, or select a mark
        if resp.clicked_by(PointerButton::Primary) && !double {
            let pp = resp.interact_pointer_pos();
            let hit_surf = pp.and_then(|p| v3.pick_surface(p, settings.show_buildings));
            let hit = hit_surf.map(|(x, y, _)| (x, y));
            let hit_elev = hit_surf.map(|(_, _, e)| e).unwrap_or(0.0);
            let mods = ui.input(|i| i.modifiers);
            if let (Some(mut menu), Some(p)) = (self.radial.take(), pp) {
                match menu.click(p) {
                    ROut::Stay => self.radial = Some(menu),
                    ROut::Close => {}
                    ROut::Act(op) => self.apply_rop(op, settings),
                }
            } else if let (Some(w), Some(p)) = (hit, pp) {
                if self.exp_strike_click(w) {
                    // Commander strike logged on 3D map
                } else if self.own_fob_click(w) {
                    // our FOB for a HAB waiting on it (#157)
                } else if let Some(is_from) = self.mortar_pick.take() {
                    if is_from {
                        self.mortar_from = Some(w);
                        if self.mortar_to.is_none() {
                            self.mortar_pick = Some(false);
                        }
                    } else {
                        self.mortar_to = Some(w);
                    }
                } else if let Some(kind) = self.pending_outcome.take() {
                    let t = self.stamp_t();
                    let units = self.encounter_units(w, t);
                    self.add_outcome(kind, t, Some(w), units);
                } else if let Some(id) = self.pending_move.take() {
                    let hit = self.mark_hit3d(&v3, p, settings.show3d_marks);
                    self.moved_to(id, w, hit);
                } else if self.bearing_click(w, self.mark_hit3d(&v3, p, settings.show3d_marks)) {
                    // the caller, or the direction they called (#365)
                } else if self.plan_click(w) {
                    // a planned unit or way-point, as in 2D (#241)
                } else if self.tool == Tool::Exposure {
                    let hit = self.exposure_hit(p, |i, x, y| v3.project(v3.on_ground(x, y, self.session.state.exposure_elev(i) + super::exposure::EYE_M)));
                    self.exposure_click(w, hit_elev, hit);
                } else if self.tool == Tool::Route {
                    let hit = self.route_hit(p, |x, y| v3.project(v3.on_ground(x, y, 1.5)));
                    self.route_click(w, hit);
                } else if let Tool::Place(kind) = self.tool {
                    // an armed mark tool places on the ground under the click (areas get a radius)
                    let r = (kind == MarkKind::Cleared).then_some(75.0);
                    self.place(kind, w.0, w.1, None, r);
                } else if self.mortar_open && !mods.alt {
                    // with the mortar window open a click aims (Alt+click still opens the ring)
                    if mods.ctrl || mods.shift { self.mortar_from = Some(w) } else { self.mortar_to = Some(w) }
                } else if self.model_viewer_click(w, mods.alt) {
                    // with the Model viewer open a click pins Explain to that spot (#469)
                } else if mods.alt {
                    // Alt+click goes straight through marks and flags to the ground
                    self.selected = None;
                    self.radial = Some(Menu::new(p, self.empty_menu(w)).turned(turn));
                } else if let Some(id) = self.mark_hit3d(&v3, p, settings.show3d_marks) {
                    self.selected = Some(id);
                } else if let Some(i) = self.exposure_hit(p, |i, x, y| v3.project(v3.on_ground(x, y, self.session.state.exposure_elev(i) + super::exposure::EYE_M))) {
                    self.radial = Some(Menu::new(p, self.exposure_menu(i)).turned(turn));
                } else if let Some(i) = self.route_hit(p, |x, y| v3.project(v3.on_ground(x, y, 1.5))) {
                    self.radial = Some(Menu::new(p, self.route_menu(i)).turned(turn));
                } else if let Some((si, pi)) = self.flag_hit3d(&v3, p) {
                    self.radial = Some(Menu::new(p, self.flag_menu(si, pi)).turned(turn));
                } else {
                    self.selected = None;
                    self.radial = Some(Menu::new(p, self.empty_menu(w)).turned(turn));
                }
            } else {
                // off the terrain (the sky): nothing to place on
                self.selected = None;
            }
        }
        // right click (without orbiting): a mark's ring, a flag's, or the ground's, as in 2D
        if resp.secondary_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let through = ui.input(|i| i.modifiers.alt);
                let mark = if through { None } else { self.mark_hit3d(&v3, p, settings.show3d_marks) };
                let expo = if through || mark.is_some() { None } else { self.exposure_hit(p, |i, x, y| v3.project(v3.on_ground(x, y, self.session.state.exposure_elev(i) + super::exposure::EYE_M))) };
                let way = if through || mark.is_some() || expo.is_some() { None } else { self.route_hit(p, |x, y| v3.project(v3.on_ground(x, y, 1.5))) };
                let flag = if through || mark.is_some() || expo.is_some() || way.is_some() { None } else { self.flag_hit3d(&v3, p) };
                let ring = if self.radial.take().is_some() {
                    None
                } else if let Some(id) = mark {
                    self.selected = Some(id);
                    self.mark_menu(id)
                } else if let Some(i) = expo {
                    Some(self.exposure_menu(i))
                } else if let Some(i) = way {
                    Some(self.route_menu(i))
                } else if let Some((si, pi)) = flag {
                    Some(self.flag_menu(si, pi))
                } else {
                    v3.pick(p).map(|w| self.empty_menu(w))
                };
                self.radial = ring.map(|r| Menu::new(p, r).turned(turn));
            }
        }
        self.hud3d(&v3, &painter, rect, settings, !settings.show_coord_tip);
        let elev = self.hover_world.filter(|_| self.data.has_heights).map(|(x, y)| v3.ground.at(x, y) + v3.ground.base + self.hover_elev);
        self.draw_c2_telemetry_strip(&painter, rect, settings, elev);
        // the data for the point under the cursor (#106)
        if let (Some(h), Some((x, y))) = (resp.hover_pos(), self.hover_world) {
            if !flying && self.coord_tip_allowed(ui, settings) {
                let height = self.data.heights.is_some().then(|| v3.ground.at(x, y) + v3.ground.base);
                let rows = self.coord_rows(x, y, height, settings);
                Self::draw_coord_tip(&painter, h, rect, &rows);
            }
        }
        // side view of the current shot
        if let (Some(a), Some(b)) = (self.mortar_from, self.mortar_to) {
            let at = Rect::from_min_size(Pos2::new(rect.left() + 10.0, rect.top() + 48.0), Vec2::new(150.0, 24.0));
            if ui.put(at, egui::Button::new("Side view of shot")).on_hover_text("Look across the line of fire so the whole arc is in view").clicked() {
                let v = self.settings_mortar_speed();
                let (ha, hb) = (v3.ground.at(a.0, a.1), v3.ground.at(b.0, b.1));
                let d = (b.0 - a.0).hypot(b.1 - a.1);
                let apex = self
                    .mils(v, d, hb - ha)
                    .map(|m| trajectory((a.0, a.1, ha), (b.0, b.1, hb), &squadprob_core::mortar::weapon(&self.mortar_weapon_name), v, m, 64).0.iter().map(|p| p.2).fold(0.0, f32::max) - ha)
                    .unwrap_or(100.0);
                v3.frame_shot(a, b, apex);
            }
        }
        if let Some(mut menu) = self.radial.take() {
            match ctx.input(|i| menu.keys(i)) {
                ROut::Stay => {
                    menu.draw(&painter, ctx.pointer_hover_pos());
                    self.radial = Some(menu);
                }
                ROut::Close => {}
                ROut::Act(op) => self.apply_rop(op, settings),
            }
        }
        if flying {
            ctx.request_repaint();
        }
        self.view3d = Some(v3);
    }

    /// Hand the buildings and trees to the 3D view once they are loaded (the first time it opens).
    fn poll_scenery(&mut self, ctx: &egui::Context, v3: &mut View3d) {
        if v3.has_scenery() {
            return;
        }
        self.start_scenery(ctx);
        self.poll_scenery_job();
        if let Some(b) = self.scenery_wait.take() {
            v3.set_scenery(b);
        }
    }

    /// Start loading the map's buildings and trees, for the 3D view and the exposure tool (#120),
    /// unless that has been done.
    pub(super) fn start_scenery(&mut self, ctx: &egui::Context) {
        if self.scenery_job.is_some() || self.scenery_note.is_some() {
            return;
        }
        let meta = &self.data.meta;
        let (Some(corners), Some(remote)) = (meta.world_corners, self.intel.remote().cloned()) else {
            self.scenery_note = Some("no buildings or trees for this map".into());
            return;
        };
        let (map, w, h) = (meta.map_id.clone(), meta.width, meta.height);
        let hs = self.data.heights.clone();
        let frame = meta.squadcalc3d.clone();
        let border = self.data.layer.border.clone();
        self.scenery_note = Some("loading buildings and trees…".into());
        self.scenery_job = Some(crate::assets::Job::spawn("scenery", ctx, move || {
            let own = hs.clone();
            let b = crate::scenery::load(&remote, &map, w, h, corners, hs, frame, &border)?;
            // the same ground the 3D view will draw: SquadCalc's when it came, else our heightmap
            let mut s = match &b.ground {
                Some(g) => super::exposure::surface_of(g),
                None => super::exposure::surface_3d(w, h, own.as_ref().map(|(v, a, c)| (v.as_slice(), *a, *c))),
            };
            crate::scenery::raise_obstacles(&b, &mut s);
            Ok((b, s))
        }));
    }

    /// Take the loaded scenery: the surface goes to the exposure tool, the meshes wait for the 3D view.
    pub(super) fn poll_scenery_job(&mut self) {
        if let Some(r) = self.scenery_job.as_mut().and_then(|j| j.take()) {
            self.scenery_job = None;
            match r {
                Ok((b, surface)) => {
                    let ground = if b.ground.is_some() { ", SquadCalc ground" } else { "" };
                    let mut note = format!("{} buildings, {} trees{ground}", b.buildings, b.trees);
                    if let Some(n) = &b.note {
                        note += &format!(" ({n})");
                    }
                    self.scenery_note = Some(note);
                    self.exposure.set_surface(surface);
                    self.topo.set_plan(b.plan.clone());
                    self.scenery_wait = Some(b);
                }
                Err(e) => self.scenery_note = Some(format!("no buildings or trees: {e}")),
            }
        }
    }

    /// Grid letters along the top edge and numbers down the left edge, on the ground.
    fn draw3d_grid_labels(v3: &View3d, painter: &egui::Painter) {
        let (w, h) = (v3.ground.w, v3.ground.h);
        let mut i = 0usize;
        while (i as f32) * 300.0 + 150.0 <= w + 150.0 {
            if let Some(p) = v3.project(v3.on_ground(i as f32 * 300.0 + 150.0, 20.0, 4.0)) {
                style::label(painter, p, Align2::CENTER_CENTER, &style::grid_letter(i), 13.0, style::TEXT);
            }
            i += 1;
        }
        let mut j = 0usize;
        while (j as f32) * 300.0 + 150.0 <= h + 150.0 {
            if let Some(p) = v3.project(v3.on_ground(20.0, j as f32 * 300.0 + 150.0, 4.0)) {
                style::label(painter, p, Align2::CENTER_CENTER, &(j + 1).to_string(), 13.0, style::TEXT);
            }
            j += 1;
        }
    }

    /// A polyline that follows the ground, `up` metres above it, split every `step` metres.
    pub(super) fn draped(v3: &View3d, pts: &[(f32, f32)], closed: bool, up: f32) -> Vec<Vec<Pos2>> {
        let mut runs: Vec<Vec<Pos2>> = vec![Vec::new()];
        let n = pts.len();
        let segs = if closed { n } else { n.saturating_sub(1) };
        let step = (v3.ground.w.max(v3.ground.h) / 400.0).max(4.0);
        let mut push = |p: Option<Pos2>| match p {
            Some(p) => runs.last_mut().unwrap().push(p),
            None => {
                if !runs.last().unwrap().is_empty() {
                    runs.push(Vec::new());
                }
            }
        };
        for i in 0..segs {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            let k = ((a.0 - b.0).hypot(a.1 - b.1) / step).ceil().max(1.0) as usize;
            for s in 0..k {
                let f = s as f32 / k as f32;
                let (x, y) = (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f);
                push(v3.project(v3.on_ground(x, y, up)));
            }
        }
        if let Some(&last) = if closed { pts.first() } else { pts.last() } {
            push(v3.project(v3.on_ground(last.0, last.1, up)));
        }
        runs.into_iter().filter(|r| r.len() >= 2).collect()
    }

    fn ground_ring(v3: &View3d, c: (f32, f32), r: f32) -> Vec<(f32, f32)> {
        let k = ((r * 0.25) as usize).clamp(24, 160);
        (0..k).map(|i| {
            let t = i as f32 / k as f32 * std::f32::consts::TAU;
            (c.0 + r * t.cos(), c.1 + r * t.sin())
        }).filter(|p| p.0 >= 0.0 && p.1 >= 0.0 && p.0 <= v3.ground.w && p.1 <= v3.ground.h).collect()
    }

    /// One closed ground outline per piece of a capture point's zone (a circle of `r` without shapes).
    fn zone_rings(v3: &View3d, pt: &squadprob_core::data::Point) -> Vec<Vec<(f32, f32)>> {
        if pt.shapes.is_empty() {
            vec![Self::ground_ring(v3, (pt.x, pt.y), pt.r.max(10.0))]
        } else {
            pt.shapes.iter().map(|s| s.ring()).collect()
        }
    }

    /// Capture zone volumes for the GPU (#119): every piece of each point still in play, as the
    /// game's shape at its real height, coloured by flag state like the outlines.
    fn zone_volumes(&self, v3: &View3d) -> Vec<crate::scenery::SVertex> {
        if !self.layer_on[0] {
            return Vec::new();
        }
        let layer = &self.data.layer;
        let flags = self.flags_at(self.view_t);
        // one datum for the whole layer, from every capture point's pieces
        let all: Vec<&squadprob_core::data::Shape> = layer.slots.iter().filter(|s| s.team.is_none()).flat_map(|s| s.points.iter().flat_map(|p| p.shapes.iter())).collect();
        let datum = crate::zones3d::datum(&v3.ground, &all);
        let mut out = Vec::new();
        for z in self.zones(&flags).iter().filter(|z| z.open) {
            let (pt, st) = (&layer.slots[z.slot].points[z.point], z.state);
            let (col, alpha) = match z.implied {
                Some(imp) => (style::flag_color(imp), 0.12),
                None if st == FlagState::Active => (style::flag_color(st), 0.30),
                None => (style::flag_color(st), 0.18),
            };
            let color = [col.r(), col.g(), col.b(), (alpha * 255.0) as u8];
            if pt.shapes.is_empty() {
                let s = squadprob_core::data::Shape::Circle { x: pt.x, y: pt.y, r: pt.r.max(10.0), z: None };
                crate::zones3d::piece(&v3.ground, &s, datum, color, &mut out);
            }
            for s in &pt.shapes {
                crate::zones3d::piece(&v3.ground, s, datum, color, &mut out);
            }
        }
        out
    }

    fn draw3d_layer(&self, v3: &View3d, painter: &egui::Painter, flag_order: bool) {
        let layer = &self.data.layer;
        if self.layer_on[2] && layer.border.len() >= 3 {
            for run in Self::draped(v3, &layer.border, true, 2.0) {
                painter.add(Shape::line(run, Stroke::new(2.0, Color32::from_rgba_unmultiplied(255, 80, 60, 170))));
            }
        }
        for z in layer.protection_zones.iter().filter(|_| self.layer_on[1]) {
            let c = if z.team == self.session.my_team { style::FRIEND } else { style::ENEMY };
            let rings: Vec<Vec<(f32, f32)>> = if z.shapes.is_empty() {
                vec![Self::ground_ring(v3, (z.x, z.y), z.r)]
            } else {
                z.shapes.iter().flat_map(|s| s.outlines()).collect()
            };
            for ring in rings {
                for run in Self::draped(v3, &ring, true, 2.0) {
                    painter.add(Shape::line(run, Stroke::new(1.5, c.gamma_multiply(0.7))));
                }
            }
        }
        // no-deploy zones (#30, #123), same colour as the 2D map
        if self.no_deploy_on {
            for z in &layer.no_deploy_zones {
                for ring in z.shapes.iter().flat_map(|s| s.outlines()) {
                    for run in Self::draped(v3, &ring, true, 2.0) {
                        painter.add(Shape::line(run, Stroke::new(1.5, Color32::from_rgba_unmultiplied(255, 200, 40, 170))));
                    }
                }
            }
        }
        let flags = self.flags_at(self.view_t);
        // the mains, then each zone in play once, however many lanes list it (#155)
        let mains = layer.slots.iter().filter(|s| s.team.is_some() && self.layer_on[1]).flat_map(|s| s.points.iter().map(|p| (p, FlagState::Neutral, None, None)));
        let zones = self.zones(&flags);
        let open = zones.iter().filter(|z| z.open && self.layer_on[0]).map(|z| (&layer.slots[z.slot].points[z.point], z.state, z.implied, z.number));
        for (pt, st, implied, number) in mains.chain(open) {
            let col = match implied {
                Some(imp) => style::flag_color(imp).gamma_multiply(0.7),
                None => style::flag_color(st),
            };
            let width = if st == FlagState::Active { 3.5 } else { 2.0 };
            for ring in Self::zone_rings(v3, pt) {
                for run in Self::draped(v3, &ring, true, 1.5) {
                    painter.add(Shape::line(run, Stroke::new(width, col)));
                }
            }
            // a pole with the name on top
            let foot = v3.on_ground(pt.x, pt.y, 0.0);
            let top = foot + glam::Vec3::new(0.0, 40.0, 0.0);
            if let (Some(a), Some(b)) = (v3.project(foot), v3.project(top)) {
                painter.line_segment([a, b], Stroke::new(2.0, col));
                // the flag's number in the capture sequence from our main, as on the 2D map (#118)
                let name = match number.filter(|_| flag_order) {
                    Some(n) => format!("{n}  {}", pt.name),
                    None => pt.name.clone(),
                };
                style::label(painter, b + Vec2::new(0.0, -2.0), Align2::CENTER_BOTTOM, &name, 12.0, style::TEXT);
            }
        }
    }

    fn mark3d_pos(&self, v3: &View3d, m: &Mark) -> Option<(Pos2, Pos2)> {
        let (x, y) = bearings::icon_spot(m);
        let foot = v3.on_ground(x, y, 0.0);
        let head = foot + glam::Vec3::new(0.0, 14.0, 0.0);
        Some((v3.project(foot)?, v3.project(head)?))
    }

    fn visible_marks3d(&self) -> Vec<&Mark> {
        let t = self.view_t;
        self.session.state.marks.iter().filter(|m| {
            if m.t > t + 0.5 {
                return false;
            }
            let ended = m.end.is_some_and(|e| e <= t);
            !(ended && (m.kind == MarkKind::Friendly || t - m.end.unwrap() > 180.0))
        }).collect()
    }

    /// The mark under the pointer; hidden marks (`show` false) take no clicks (#495).
    fn mark_hit3d(&self, v3: &View3d, p: Pos2, show: bool) -> Option<MarkId> {
        if !show {
            return None;
        }
        let mut best: Option<(f32, MarkId)> = None;
        for m in self.visible_marks3d() {
            if let Some((_, head)) = self.mark3d_pos(v3, m) {
                let (x, y) = bearings::icon_spot(m);
                if v3.occluded(v3.on_ground(x, y, 14.0)) {
                    continue;
                }
                let d = head.distance(p);
                if d < style::hit_px(16.0, self.marker_size) && best.is_none_or(|b| d < b.0) {
                    best = Some((d, m.id));
                }
            }
        }
        best.map(|b| b.1)
    }

    /// The flag under the pointer: its pole and name label, for flags still in play.
    fn flag_hit3d(&self, v3: &View3d, p: Pos2) -> Option<(usize, usize)> {
        if !self.layer_on[0] {
            return None;
        }
        let layer = &self.data.layer;
        let flags = self.flags_at(self.view_t);
        let mut best: Option<(f32, (usize, usize))> = None;
        for z in self.zones(&flags).iter().filter(|z| z.open) {
            let pt = &layer.slots[z.slot].points[z.point];
            let foot = v3.on_ground(pt.x, pt.y, 0.0);
            if v3.occluded(foot + glam::Vec3::new(0.0, 40.0, 0.0)) {
                continue;
            }
            let (Some(a), Some(b)) = (v3.project(foot), v3.project(foot + glam::Vec3::new(0.0, 40.0, 0.0))) else { continue };
            // distance to the pole, or to the name above it
            let ab = b - a;
            let t = ((p - a).dot(ab) / ab.length_sq().max(1.0)).clamp(0.0, 1.0);
            let pole = p.distance(a + ab * t);
            let label = p.distance(b + Vec2::new(0.0, -9.0)) - pt.name.chars().count() as f32 * 3.5;
            let d = pole.min(label.max(0.0));
            if d < 10.0 && best.is_none_or(|q| d < q.0) {
                best = Some((d, (z.slot, z.point)));
            }
        }
        best.map(|b| b.1)
    }

    fn draw3d_marks(&self, v3: &View3d, painter: &egui::Painter) {
        let t = self.view_t;
        for m in self.visible_marks3d() {
            let age = t - m.t;
            let ended = m.end.is_some_and(|e| e <= t);
            let fade = match m.kind {
                MarkKind::Seen | MarkKind::Vehicle | MarkKind::Bearing => (-age / 240.0).exp().max(0.3),
                MarkKind::Sound | MarkKind::Death => (-age / 180.0).exp().max(0.25),
                MarkKind::Cleared => (-age / 90.0).exp().max(0.15),
                _ => 1.0,
            } * if ended { 0.4 } else { 1.0 };
            if m.kind == MarkKind::Cleared {
                let ring = if m.poly.len() >= 3 { m.poly.clone() } else { Self::ground_ring(v3, (m.x, m.y), m.r.unwrap_or(75.0)) };
                for run in Self::draped(v3, &ring, true, 1.5) {
                    painter.add(Shape::line(run, Stroke::new(2.0, style::CLEARED.gamma_multiply(fade))));
                }
                continue;
            }
            let Some((foot, head)) = self.mark3d_pos(v3, m) else { continue };
            // a dashed line along the ground back to where it moved from, as in 2D (#354)
            if let Some(from) = m.prev.and_then(|id| self.session.mark(id)).filter(|q| q.t <= t) {
                for run in Self::draped(v3, &[(from.x, from.y), (m.x, m.y)], false, 2.0) {
                    draw_link(painter, &run);
                }
            }
            // origin -> destination of a dragged mark (#473), draped on the ground
            if let Some((from, to)) = m.displacement() {
                for run in Self::draped(v3, &[from, to], false, 2.0) {
                    painter.add(Shape::line(run, Stroke::new(1.0, style::ACCENT.gamma_multiply(0.6 * fade))));
                }
            }
            let sel = self.selected == Some(m.id);
            // dim marks the ground hides from the camera
            let hidden = !v3.ground.clear_line(v3.cam.eye(), v3.on_ground(m.x, m.y, 14.0), v3.exag);
            let fade = if hidden { fade * 0.45 } else { fade };
            let col = if m.friendly.is_some() { style::FRIEND } else { style::ENEMY };
            painter.line_segment([foot, head], Stroke::new(1.5, col.gamma_multiply(fade)));
            painter.circle_filled(foot, 2.5, col.gamma_multiply(fade));
            let s = style::msize(11.0, self.marker_size);
            // a bearing's arrowhead points along its line as the camera sees it
            let ahead = m.bearing.and_then(|_| {
                let (x, y) = bearings::icon_spot(m);
                // level, so that a slope right there doesn't turn it
                let p = v3.project(v3.on_ground(x, y, 0.0) + glam::Vec3::new(x - m.x, 0.0, y - m.y))?;
                Some((p - foot).normalized())
            });
            match ahead {
                Some(dir) => style::draw_bearing(painter, head, dir, s, fade, sel),
                None => style::draw_mark_of(painter, head, m, s, fade, sel),
            }
            if let Some(c) = m.callsign.as_deref().filter(|c| m.kind == MarkKind::Friendly && !c.is_empty()) {
                style::callsign_pill(painter, head, s, c, fade);
            }
        }
    }

    fn draw3d_mortar(&self, v3: &View3d, painter: &egui::Painter, settings: &Settings) {
        let wpn = squadprob_core::mortar::weapon(&self.mortar_weapon_name);
        let arc =|a: (f32, f32), b: (f32, f32), v: f32, dh_manual: f32, stroke: Stroke| -> Option<(f32, f32, f32)> {
            let (ha, hb) = (v3.ground.at(a.0, a.1), v3.ground.at(b.0, b.1));
            let dh = if self.mortar_auto && self.data.heights.is_some() { hb - ha } else { dh_manual };
            let d = (b.0 - a.0).hypot(b.1 - a.1);
            let mils = self.mils(v, d, dh)?;
            let (pts, tof) = trajectory((a.0, a.1, ha), (b.0, b.1, ha + dh), &wpn, v, mils, 96);
            let apex = pts.iter().map(|p| p.2).fold(f32::MIN, f32::max) - ha;
            let scr: Vec<Pos2> = pts.iter().filter_map(|p| v3.project(glam::Vec3::new(p.0, p.2 * v3.exag, p.1))).collect();
            let block = self.shot_obstruction(a, b, v, dh).filter(|_| d > 0.0).map(|(od, _)| (od / d * 96.0).ceil() as usize);
            match block {
                Some(k) if k < pts.len() => {
                    let red = Color32::from_rgb(235, 50, 40);
                    let proj = |s: &[(f32, f32, f32)]| -> Vec<Pos2> { s.iter().filter_map(|p| v3.project(glam::Vec3::new(p.0, p.2 * v3.exag, p.1))).collect() };
                    let (ok, bad) = (proj(&pts[..=k]), proj(&pts[k..]));
                    if ok.len() >= 2 {
                        painter.add(Shape::line(ok, stroke));
                    }
                    if bad.len() >= 2 {
                        painter.add(Shape::line(bad, Stroke::new(stroke.width, red)));
                    }
                }
                _ if scr.len() >= 2 => {
                    painter.add(Shape::line(scr, stroke));
                }
                _ => {}
            }
            Some((mils, tof, apex))
        };
        // queued fire missions, dimmer
        let v = self.settings_mortar_speed();
        for (a, b, dh) in &self.mortar_missions {
            arc(*a, *b, v, *dh, Stroke::new(2.0, Color32::from_rgba_unmultiplied(255, 190, 40, 120)));
        }
        // the close and far circles round the firing point (#429), and the shells' spread on the way (#430)
        self.draw_mortar_ranges(painter, settings, |x, y| v3.project(v3.on_ground(x, y, 2.0)), |l| Self::draped(v3, l, false, 2.0));
        self.draw_mortar_cone_3d(v3, painter);
        if let Some(a) = self.mortar_from {
            if let Some(p) = v3.project(v3.on_ground(a.0, a.1, 0.0)) {
                painter.circle(p, 6.0, style::FRIEND, Stroke::new(1.5, Color32::BLACK));
                let h = v3.ground.at(a.0, a.1) + v3.ground.base;
                style::label(painter, p + Vec2::new(0.0, 10.0), Align2::CENTER_TOP, &format!("{}  ·  {h:.0} m", style::grid_ref_sub(a.0, a.1)), 12.0, style::TEXT);
            }
        }
        let Some(b) = self.mortar_to else { return };
        let tp = v3.project(v3.on_ground(b.0, b.1, 0.0));
        if let Some(a) = self.mortar_from {
            let d = (b.0 - a.0).hypot(b.1 - a.1);
            let shot = arc(a, b, v, self.mortar_dh, Stroke::new(3.0, Color32::from_rgb(255, 196, 30)));
            match shot {
                Some((mils, tof, apex)) => {
                    // impact ellipse (depth along the line of fire, width across) and damage rings
                    let rad = mils / squadprob_core::mortar::MILS_PER_RAD;
                    let deep = squadprob_core::mortar::spread_vertical_moa(&wpn, v, rad, wpn.moa) / 2.0;
                    let wide = squadprob_core::mortar::spread_horizontal_moa(&wpn, v, rad, wpn.moa) / 2.0;
                    if d > 1.0 {
                        let (ux, uy) = ((b.0 - a.0) / d, (b.1 - a.1) / d);
                        let ellipse = |deep: f32, wide: f32| -> Vec<(f32, f32)> {
                            (0..48).map(|k| {
                                let t = k as f32 / 48.0 * std::f32::consts::TAU;
                                let (c, s) = (t.cos() * deep, t.sin() * wide);
                                (b.0 + ux * c - uy * s, b.1 + uy * c + ux * s)
                            }).collect()
                        };
                        let (show_grid, show_spread, show_damage) = self.mortar_show;
                        if show_grid {
                            let w = squadprob_core::mortar::weapon(&self.mortar_weapon_name);
                            let g = crate::mortargrid::grid(&w, v, a, b, self.mortar_dh);
                            for (lines, alpha) in [(&g.other, 70u8), (&g.lines, 190u8)] {
                                for l in lines {
                                    let col = if l.middle { Color32::from_rgba_unmultiplied(255, 200, 40, alpha) } else { Color32::from_rgba_unmultiplied(235, 235, 235, alpha / 2) };
                                    for run in Self::draped(v3, &l.pts, false, 1.0) {
                                        painter.add(Shape::line(run, Stroke::new(if l.middle { 1.5 } else { 1.0 }, col)));
                                    }
                                }
                            }
                        }
                        if show_spread {
                            for run in Self::draped(v3, &ellipse(deep, wide), true, 1.0) {
                                painter.add(Shape::line(run, Stroke::new(2.0, style::ACCENT)));
                            }
                        }
                        if show_damage {
                            // the spread grown by the damage radius
                            let dm = squadprob_core::mortar::weapon(&self.mortar_weapon_name).damage;
                            for (hp, alpha) in [(100.0, 200u8), (25.0, 110u8)] {
                                let r = dm.distance_for(hp);
                                if r > 0.5 {
                                    for run in Self::draped(v3, &ellipse(deep + r, wide + r), true, 1.0) {
                                        painter.add(Shape::line(run, Stroke::new(1.5, Color32::from_rgba_unmultiplied(255, 60, 50, alpha))));
                                    }
                                }
                            }
                        }
                    }
                    if let Some(p) = tp {
                        let dh_t = if self.mortar_auto && self.data.heights.is_some() { v3.ground.at(b.0, b.1) - v3.ground.at(a.0, a.1) } else { self.mortar_dh };
                        let bearing = super::coordtip::bearing_text(b.0 - a.0, b.1 - a.1);
                        let txt = format!("{}\nTOF {tof:.1} s · {d:.0} m · {dh_t:+.0} m\nbearing {bearing}\napex {apex:.0} m", self.arcs_text(v, d, dh_t, mils));
                        let anchor = p + Vec2::new(0.0, -14.0);
                        let galley = painter.layout(txt, egui::FontId::proportional(13.0), style::TEXT, 200.0);
                        let r = Rect::from_center_size(anchor - Vec2::new(0.0, galley.size().y * 0.5), galley.size() + Vec2::new(12.0, 8.0));
                        painter.rect_filled(r, 4.0, Color32::from_rgba_unmultiplied(20, 23, 28, 230));
                        painter.galley(r.min + Vec2::new(6.0, 4.0), galley, style::TEXT);
                    }
                }
                None => {
                    if let Some(p) = tp {
                        style::label(painter, p + Vec2::new(0.0, -12.0), Align2::CENTER_BOTTOM, &format!("out of range · {d:.0} m"), 13.0, style::ENEMY);
                    }
                }
            }
        }
        if let Some(p) = tp {
            painter.circle(p, 6.0, style::ENEMY, Stroke::new(1.5, Color32::BLACK));
            let h = v3.ground.at(b.0, b.1) + v3.ground.base;
            style::label(painter, p + Vec2::new(0.0, 10.0), Align2::CENTER_TOP, &format!("{}  ·  {h:.0} m", style::grid_ref_sub(b.0, b.1)), 12.0, style::TEXT);
        }
    }

    fn hud3d(&self, v3: &View3d, painter: &egui::Painter, rect: Rect, settings: &Settings, corner_readout: bool) {
        let readout = self.hover_world.filter(|_| corner_readout).map(|(x, y)| {
            let h = v3.ground.at(x, y) + v3.ground.base + self.hover_elev;
            if self.hover_elev > 0.5 {
                format!("{}  ·  {h:.0} m (+{:.0} m)", style::grid_ref_sub(x, y), self.hover_elev)
            } else {
                format!("{}  ·  {h:.0} m", style::grid_ref_sub(x, y))
            }
        });
        self.draw_hint(painter, rect, readout);
        if v3.locked {
            let (c, s) = (rect.center(), Stroke::new(1.5, Color32::from_white_alpha(220)));
            painter.line_segment([c - Vec2::new(7.0, 0.0), c + Vec2::new(7.0, 0.0)], s);
            painter.line_segment([c - Vec2::new(0.0, 7.0), c + Vec2::new(0.0, 7.0)], s);
        }
        // controls, bottom left (SquadCalc's 3D mode lists its keys the same way)
        let help = [
            "WASD  fly where you look  ·  Shift faster",
            "Q/E  turn left/right  ·  R/F  look up/down",
            "Z/X  zoom in/out  ·  C  lock pointer (Esc frees it)",
            "Right drag  look around",
            "Drag  slide",
            "Wheel  move to pointer",
            "Double click  fly to",
        ];
        for (i, h) in help.iter().rev().enumerate() {
            style::label(painter, Pos2::new(rect.left() + 10.0, rect.bottom() - 10.0 - i as f32 * 16.0), Align2::LEFT_BOTTOM, h, 11.5, style::TEXT_DIM);
        }
        // compass: which way north is on screen
        let c = Pos2::new(rect.right() - 36.0 - if rect.width() < 1100.0 { 42.0 } else { 0.0 }, self.legend_at(rect, 0.0).y + 26.0);
        {
            // north relative to the heading: screen up is straight ahead
            let (sy, cy) = v3.cam.yaw.sin_cos();
            let d = Vec2::new(sy, -cy);
            painter.circle(c, 18.0, Color32::from_rgba_unmultiplied(20, 23, 28, 200), Stroke::new(1.0, style::TEXT_DIM));
            painter.arrow(c - d * 12.0, d * 24.0, Stroke::new(2.0, style::ENEMY));
            style::label(painter, c + d * 26.0, Align2::CENTER_CENTER, "N", 11.0, style::TEXT);
        }
        if settings.show3d_crosshair {
            let c = rect.center();
            let st = Stroke::new(1.5, Color32::from_white_alpha(200));
            painter.line_segment([c - Vec2::new(8.0, 0.0), c + Vec2::new(8.0, 0.0)], st);
            painter.line_segment([c - Vec2::new(0.0, 8.0), c + Vec2::new(0.0, 8.0)], st);
        }
        if settings.show3d_fps {
            let dt = painter.ctx().input(|i| i.stable_dt).max(1e-4);
            style::label(painter, rect.left_top() + Vec2::new(10.0, 10.0), Align2::LEFT_TOP, &format!("{:.0} FPS", 1.0 / dt), 12.0, style::TEXT);
        }
        // respawn screen camera (#271): the camera at its height, a line down to the ground under it, and
        // the way it faces as a wedge there
        if let Some(cam) = self.data.layer.camera.filter(|_| settings.show_respawn_cam) {
            let (x, y, h) = (cam.x, cam.y, cam.heading());
            let all: Vec<&squadprob_core::data::Shape> = self.data.layer.slots.iter().filter(|s| s.team.is_none()).flat_map(|s| &s.points).flat_map(|p| &p.shapes).collect();
            let up = respawn_cam_up(cam.z, v3.ground.at(x, y), crate::zones3d::datum(&v3.ground, &all));
            let ground = |a: f32, len: f32| v3.project(v3.on_ground(x + len * a.cos(), y + len * a.sin(), 1.5));
            let foot = ground(0.0, 0.0);
            if let (Some(foot), Some(l), Some(r)) = (foot, ground(h - RESPAWN_CAM_HALF_FOV, RESPAWN_CAM_WORLD_LEN), ground(h + RESPAWN_CAM_HALF_FOV, RESPAWN_CAM_WORLD_LEN)) {
                let eye = v3.project(v3.on_ground(x, y, up * v3.exag)).unwrap_or(foot);
                painter.line_segment([foot, eye], Stroke::new(1.0, style::ACCENT.gamma_multiply(0.8)));
                draw_respawn_cam(painter, foot, l, r, eye);
            }
        }
        // minimap inset, bottom right, with the camera position and heading
        if let Some(t) = self.base_texture(settings).filter(|_| settings.show3d_minimap) {
            let side = (rect.width().min(rect.height()) * 0.22).clamp(110.0, 220.0);
            let (mw, mh) = (self.data.meta.width, self.data.meta.height);
            let sz = if mw >= mh { Vec2::new(side, side * mh / mw) } else { Vec2::new(side * mw / mh, side) };
            // in a low window the tool column comes down this far, so sit beside it
            let beside = if rect.height() < 2.0 * side + 410.0 { 42.0 } else { 0.0 };
            let r = Rect::from_min_size(rect.right_bottom() - sz - Vec2::new(12.0 + beside, 12.0), sz);
            painter.rect_filled(r.expand(2.0), 2.0, Color32::from_black_alpha(200));
            painter.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            let to = |x: f32, y: f32| Pos2::new(r.left() + x / mw * r.width(), r.top() + y / mh * r.height());
            let eye = v3.cam.eye();
            let pe = to(eye.x.clamp(0.0, mw), eye.z.clamp(0.0, mh));
            let a = v3.cam.ahead();
            painter.line_segment([pe, pe + Vec2::new(a.x, a.z) * 14.0], Stroke::new(1.5, style::ACCENT));
            painter.circle_filled(pe, 3.0, style::ACCENT);
            if let (Some(a), Some(b)) = (self.mortar_from, self.mortar_to) {
                painter.line_segment([to(a.0, a.1), to(b.0, b.1)], Stroke::new(1.5, Color32::from_rgb(255, 196, 30)));
            }
        }
    }

    /// Collect 3D vehicle, infantry, and spawn models for live marks, plans, and recent outcomes (#200).
    pub(super) fn units3d(&self, show_marks: bool) -> Vec<UnitInstance> {
        let mut out = Vec::new();
        let t = self.view_t;
        let to_tint = |c: Color32, k: f32| -> [f32; 3] {
            let lin = |u: u8| crate::scshapes::srgb_to_linear(u as f32 / 255.0) * k;
            [lin(c.r()), lin(c.g()), lin(c.b())]
        };

        // 1. Live / timeline marks (skipped when the 3D marks are switched off, #511)
        let marks = if show_marks { self.visible_marks3d() } else { Vec::new() };
        for m in marks {
            let age = t - m.t;
            let ended = m.end.is_some_and(|e| e <= t);
            let fade = match m.kind {
                MarkKind::Seen | MarkKind::Vehicle => (-age / 240.0).exp().max(0.45),
                MarkKind::Sound | MarkKind::Death => (-age / 180.0).exp().max(0.35),
                _ => 1.0,
            } * if ended { 0.45 } else { 1.0 };
            let col = if m.friendly.is_some() { style::FRIEND } else { style::ENEMY };
            let tint = to_tint(col, fade);
            let heading = m.heading.unwrap_or(0.0);
            match m.kind {
                MarkKind::Vehicle => {
                    let model = classify_vehicle(m.vclass.as_deref(), m.vehicle.as_deref());
                    let elev = if model == UnitModel::Heli { 8.0 } else { 0.0 };
                    out.push(UnitInstance { model, deployable: None, x: m.x, y: m.y, elev, heading, scale: 1.8, tint });
                }
                MarkKind::Seen | MarkKind::Sound | MarkKind::Death => {
                    push_infantry_cluster(&mut out, m.x, m.y, m.count, heading, tint, 2.5);
                }
                MarkKind::Friendly => match m.friendly.unwrap_or_default() {
                    FriendlyKind::Vehicle => {
                        let model = classify_vehicle(m.vclass.as_deref(), m.vehicle.as_deref());
                        let elev = if model == UnitModel::Heli { 8.0 } else { 0.0 };
                        out.push(UnitInstance { model, deployable: None, x: m.x, y: m.y, elev, heading, scale: 1.8, tint });
                    }
                    FriendlyKind::Squad | FriendlyKind::Fireteam | FriendlyKind::Player => {
                        push_infantry_cluster(&mut out, m.x, m.y, m.count, heading, tint, 2.5);
                    }
                    FriendlyKind::Fob => out.push(UnitInstance { model: UnitModel::Fob, deployable: None, x: m.x, y: m.y, elev: 0.0, heading, scale: 1.6, tint }),
                    FriendlyKind::Hab => out.push(UnitInstance { model: UnitModel::Hab, deployable: None, x: m.x, y: m.y, elev: 0.0, heading, scale: 1.6, tint }),
                    FriendlyKind::Rally => out.push(UnitInstance { model: UnitModel::Rally, deployable: None, x: m.x, y: m.y, elev: 0.0, heading, scale: 1.6, tint }),
                    FriendlyKind::Deployable => out.push(UnitInstance { model: UnitModel::Deployable, deployable: m.deployable, x: m.x, y: m.y, elev: 0.0, heading, scale: 1.6, tint }),
                },
                MarkKind::Weapon if m.deployable.is_some() => out.push(UnitInstance { model: UnitModel::Deployable, deployable: m.deployable, x: m.x, y: m.y, elev: 0.0, heading, scale: 1.6, tint }),
                MarkKind::Fob => out.push(UnitInstance { model: UnitModel::Fob, deployable: None, x: m.x, y: m.y, elev: 0.0, heading, scale: 1.6, tint }),
                MarkKind::Hab => out.push(UnitInstance { model: UnitModel::Hab, deployable: None, x: m.x, y: m.y, elev: 0.0, heading, scale: 1.6, tint }),
                MarkKind::Rally => out.push(UnitInstance { model: UnitModel::Rally, deployable: None, x: m.x, y: m.y, elev: 0.0, heading, scale: 1.6, tint }),
                _ => {}
            }
        }

        // 2. Plan mode units & vehicles (#167, #200)
        let plan_tint = to_tint(Color32::from_rgb(90, 220, 255), 0.95);
        // the plan being viewed, as in 2D; none in Live (#241)
        if let Some(plan) = self.plan_view.and_then(|id| self.session.plans.get(id)) {
            for item in &plan.items {
                let (x, y, heading) = plan_item_pose(item, t);
                match item.kind {
                    squadprob_core::plan::PlanKind::Squad => push_infantry_cluster(&mut out, x, y, 3, heading, plan_tint, 2.5),
                    squadprob_core::plan::PlanKind::Vehicle => {
                        let model = classify_vehicle(None, Some(&item.label));
                        out.push(UnitInstance { model, deployable: None, x, y, elev: 0.0, heading, scale: 1.8, tint: plan_tint });
                    }
                    squadprob_core::plan::PlanKind::Fob => out.push(UnitInstance { model: UnitModel::Fob, deployable: None, x, y, elev: 0.0, heading, scale: 1.6, tint: plan_tint }),
                    squadprob_core::plan::PlanKind::Hab => out.push(UnitInstance { model: UnitModel::Hab, deployable: None, x, y, elev: 0.0, heading, scale: 1.6, tint: plan_tint }),
                    squadprob_core::plan::PlanKind::Rally => out.push(UnitInstance { model: UnitModel::Rally, deployable: None, x, y, elev: 0.0, heading, scale: 1.6, tint: plan_tint }),
                }
            }
        }

        // 3. Recent resolved outcomes / engagements (#170, #171, #200)
        for o in &self.session.state.outcomes {
            if o.t > t || t - o.t > 180.0 {
                continue;
            }
            let Some((x, y)) = o.at else { continue };
            let wreck_tint = [0.28, 0.26, 0.26];
            match &o.kind {
                OutcomeKind::VehicleLost { vehicle, vclass, .. } => {
                    let model = classify_vehicle(vclass.as_deref(), vehicle.as_deref());
                    out.push(UnitInstance { model, deployable: None, x, y, elev: 0.0, heading: 0.4, scale: 1.8, tint: wreck_tint });
                }
                OutcomeKind::SquadLost { .. } => {
                    push_infantry_cluster(&mut out, x, y, 2, 0.0, wreck_tint, 2.2);
                }
                OutcomeKind::FobLost { .. } => {
                    out.push(UnitInstance { model: UnitModel::Fob, deployable: None, x, y, elev: 0.0, heading: 0.0, scale: 1.6, tint: wreck_tint });
                }
                OutcomeKind::MatchResult { .. } => {}
            }
        }
        out
    }
}

fn push_infantry_cluster(out: &mut Vec<UnitInstance>, x: f32, y: f32, count: u32, heading: f32, tint: [f32; 3], scale: f32) {
    let n = count.clamp(1, 5) as usize;
    let (sn, c) = heading.sin_cos();
    let offsets: [(f32, f32); 5] = [(0.0, 0.0), (-2.0, -1.8), (-2.0, 1.8), (-4.0, -3.2), (-4.0, 3.2)];
    for &(ox, oz) in offsets.iter().take(n) {
        out.push(UnitInstance {
            model: UnitModel::Infantry,
            deployable: None,
            x: x + ox * c - oz * sn,
            y: y + ox * sn + oz * c,
            elev: 0.0,
            heading,
            scale,
            tint,
        });
    }
}

/// Position and heading of a planned unit along its timed route at match time `t`.
fn plan_item_pose(item: &squadprob_core::plan::PlanItem, t: f32) -> (f32, f32, f32) {
    let r = &item.route;
    if r.is_empty() {
        return (item.x, item.y, 0.0);
    }
    if t <= r[0].t || r.len() == 1 {
        let h = if r.len() >= 2 { (r[1].y - r[0].y).atan2(r[1].x - r[0].x) } else { (r[0].y - item.y).atan2(r[0].x - item.x) };
        return (r[0].x, r[0].y, h);
    }
    for w in r.windows(2) {
        if t <= w[1].t {
            let dt = (w[1].t - w[0].t).max(1e-3);
            let f = ((t - w[0].t) / dt).clamp(0.0, 1.0);
            let h = (w[1].y - w[0].y).atan2(w[1].x - w[0].x);
            return (w[0].x + (w[1].x - w[0].x) * f, w[0].y + (w[1].y - w[0].y) * f, h);
        }
    }
    let last = r[r.len() - 1];
    let prev = r[r.len() - 2];
    (last.x, last.y, (last.y - prev.y).atan2(last.x - prev.x))
}

#[cfg(test)]
mod hidden_marks_tests {
    use super::super::testlive;
    use super::*;

    /// Marks switched off in the 3D view cannot be picked (#495).
    #[test]
    fn hidden_marks_take_no_clicks() {
        let (mut l, _ctx) = testlive::live();
        let id = l.place(MarkKind::Weapon, 1000.0, 1000.0, None, None);
        l.view_t = l.session.state.marks.iter().map(|m| m.t).fold(0.0, f32::max) + 1.0;
        let mut v3 = View3d::new(2000.0, 2000.0, None);
        v3.look_at(1000.0, 1000.0, 300.0);
        v3.frame_for_test(Rect::from_min_size(Pos2::ZERO, egui::Vec2::new(800.0, 600.0)));
        let m = l.session.state.marks.iter().find(|m| m.id == id).unwrap();
        let Some((_, head)) = l.mark3d_pos(&v3, m) else { panic!("mark not on screen") };
        assert_eq!(l.mark_hit3d(&v3, head, true), Some(id));
        assert_eq!(l.mark_hit3d(&v3, head, false), None);
    }

    /// Marks switched off in the 3D view emit no live mesh instances (#511).
    #[test]
    fn hidden_marks_emit_no_meshes() {
        let (mut l, _ctx) = testlive::live();
        l.place(MarkKind::Vehicle, 1000.0, 1000.0, None, None);
        l.view_t = l.session.state.marks.iter().map(|m| m.t).fold(0.0, f32::max) + 1.0;
        assert!(!l.units3d(true).is_empty());
        assert!(l.units3d(false).is_empty());
        // plan units are unaffected by hiding marks
        l.fork_plan_now();
        l.plan_placing = Some(squadprob_core::plan::PlanKind::Hab);
        assert!(l.plan_click((400.0, 500.0)));
        let (with, without) = (l.units3d(true), l.units3d(false));
        assert_eq!(without.len(), 1);
        assert_eq!(without[0].x, 400.0);
        assert_eq!(with.len(), without.len() + 1);
    }

    /// Flags switched off (`layer_on[0]`) take no clicks in 2D or 3D and draw no volumes (#496).
    #[test]
    fn hidden_flags_take_no_clicks() {
        let (mut l, _ctx) = testlive::live();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::Vec2::new(800.0, 600.0));
        let mut v3 = View3d::new(2000.0, 2000.0, None);
        v3.look_at(1000.0, 1000.0, 300.0);
        v3.frame_for_test(rect);
        let foot = v3.on_ground(1000.0, 1000.0, 0.0);
        let mid = v3.project(foot + glam::Vec3::new(0.0, 20.0, 0.0)).expect("flag on screen");
        let p2 = l.to_screen(rect, 1000.0, 1000.0);

        l.layer_on[0] = true;
        assert!(l.flag_hit(rect, p2).is_some());
        assert!(l.flag_hit3d(&v3, mid).is_some());
        assert!(!l.zone_volumes(&v3).is_empty());

        l.layer_on[0] = false;
        assert_eq!(l.flag_hit(rect, p2), None);
        assert_eq!(l.flag_hit3d(&v3, mid), None);
        assert!(l.zone_volumes(&v3).is_empty());
    }
}
