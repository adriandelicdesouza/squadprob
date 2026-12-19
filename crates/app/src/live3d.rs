//! The Live map in 3D (#6): terrain from `view3d`, with flags, marks, the playable border and
//! mortar shots drawn over it. Shots are full arcs from firing point to target, with the impact
//! ellipse, damage rings and max range draped on the ground, as in SquadCalc's 3D mode.

use super::*;
use crate::view3d::{trajectory, Scene, View3d};

impl Live {
    pub(super) fn map3d(&mut self, ui: &mut egui::Ui, settings: &mut Settings, rs: &eframe::egui_wgpu::RenderState) {
        let ctx = ui.ctx().clone();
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
        v3.exag = self.exag3d;
        v3.brightness = settings.ground_brightness;
        self.poll_scenery(&ctx, &mut v3);
        self.update_heat(&ctx, settings);
        // WASD always fly the camera here, unless a text field or an open radial menu has the keys
        let keys = !ctx.egui_wants_keyboard_input() && self.radial.is_none();
        let flying = v3.input(ui, &resp, keys);
        self.hover_world = v3.hover;
        self.update_exposure(&ctx);

        let overlay = if settings.show_elevation {
            let (img, key) = if settings.elevation_topo { (self.data.contours.as_ref(), 2u8) } else { (self.data.elevation.as_ref(), 1u8) };
            img.map(|i| (i, key, settings.elevation_opacity.clamp(0.0, 1.0)))
        } else {
            None
        };
        let g = &self.data.grid;
        let heat = (self.heat_dims.0 > 0).then(|| (self.rgba.as_slice(), self.heat_dims.0, self.heat_dims.1, self.heat_rev, (g.w as f32 * g.cell, g.h as f32 * g.cell)));
        let e = &self.exposure;
        let exposure = e.has_image().then(|| (e.img.as_slice(), e.img_w, e.img_h, e.rev, e.img_rect));
        let scene = Scene { minimap: self.data.minimap.as_ref(), overlay, heat, exposure, grid: settings.show_grid, buildings: settings.show_buildings, trees: settings.show_trees };
        v3.paint(ui, rect, rs, &scene);

        let painter = ui.painter_at(rect);
        if settings.show_grid {
            Self::draw3d_grid_labels(&v3, &painter);
        }
        self.draw3d_layer(&v3, &painter);
        self.draw3d_exposure(&v3, &painter);
        self.draw3d_marks(&v3, &painter);
        self.draw3d_mortar(&v3, &painter);

        // double click flies to the point (and drops the ring its first click opened)
        let double = resp.double_clicked_by(PointerButton::Primary);
        if double {
            self.radial = None;
            if let Some(w) = resp.interact_pointer_pos().and_then(|p| v3.pick(p)) {
                let d = v3.cam.dist * 0.6;
                v3.look_at(w.0, w.1, d);
            }
        }
        // the radial rings turn with the camera so their compass points match the ground
        let turn = v3.cam.yaw.to_degrees();
        // left click: aim the mortar, place a pending outcome or an armed mark, or (as in 2D) open
        // the ring for a flag or the ground, or select a mark
        if resp.clicked_by(PointerButton::Primary) && !double {
            let pp = resp.interact_pointer_pos();
            let hit = pp.and_then(|p| v3.pick(p));
            let mods = ui.input(|i| i.modifiers);
            if let (Some(mut menu), Some(p)) = (self.radial.take(), pp) {
                match menu.click(p) {
                    ROut::Stay => self.radial = Some(menu),
                    ROut::Close => {}
                    ROut::Act(op) => self.apply_rop(op),
                }
            } else if let (Some(w), Some(p)) = (hit, pp) {
                if let Some(is_from) = self.mortar_pick.take() {
                    if is_from { self.mortar_from = Some(w) } else { self.mortar_to = Some(w) }
                } else if let Some(kind) = self.pending_outcome.take() {
                    let t = self.stamp_t();
                    let units = self.encounter_units(w, t);
                    self.add_outcome(kind, t, Some(w), units);
                } else if self.tool == Tool::Exposure {
                    let hit = self.exposure_hit(p, |x, y| v3.project(v3.on_ground(x, y, super::exposure::EYE_M)));
                    self.exposure_click(w, hit);
                } else if let Tool::Place(kind) = self.tool {
                    // an armed mark tool places on the ground under the click (areas get a radius)
                    let r = (kind == MarkKind::Cleared).then_some(75.0);
                    self.place(kind, w.0, w.1, None, r);
                } else if self.mortar_open && !mods.alt {
                    // with the mortar window open a click aims (Alt+click still opens the ring)
                    if mods.ctrl || mods.shift { self.mortar_from = Some(w) } else { self.mortar_to = Some(w) }
                } else if mods.alt {
                    // Alt+click goes straight through marks and flags to the ground
                    self.selected = None;
                    self.radial = Some(Menu::new(p, self.empty_menu(w)).turned(turn));
                } else if let Some(id) = self.mark_hit3d(&v3, p) {
                    self.selected = Some(id);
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
                let mark = if through { None } else { self.mark_hit3d(&v3, p) };
                let flag = if through || mark.is_some() { None } else { self.flag_hit3d(&v3, p) };
                let ring = if self.radial.take().is_some() {
                    None
                } else if let Some(id) = mark {
                    self.selected = Some(id);
                    self.mark_menu(id)
                } else if let Some((si, pi)) = flag {
                    Some(self.flag_menu(si, pi))
                } else {
                    v3.pick(p).map(|w| self.empty_menu(w))
                };
                self.radial = ring.map(|r| Menu::new(p, r).turned(turn));
            }
        }
        self.hud3d(&v3, &painter, rect, !settings.show_coord_tip);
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
                    .map(|m| trajectory((a.0, a.1, ha), (b.0, b.1, hb), v, m, self.mortar_gscale, 64).0.iter().map(|p| p.2).fold(0.0, f32::max) - ha)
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
                ROut::Act(op) => self.apply_rop(op),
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
        self.scenery_note = Some("loading buildings and trees…".into());
        self.scenery_job = Some(crate::assets::Job::spawn("scenery", ctx, move || {
            let own = hs.clone();
            let b = crate::scenery::load(&remote, &map, w, h, corners, hs, frame)?;
            // the same ground the 3D view will draw: SquadCalc's when it came, else our heightmap
            let n = crate::scenery::GROUND_N;
            let mut s = match &b.ground {
                Some(g) => super::exposure::surface_3d(w, h, Some((g.as_slice(), n, n))),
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
    fn draped(v3: &View3d, pts: &[(f32, f32)], closed: bool, up: f32) -> Vec<Vec<Pos2>> {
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

    /// A zone piece as a mesh: its inside draped on the terrain in `fill`, and a wall `height` m
    /// tall standing on the outline, `wall` at the foot fading to clear at the top. The ring must
    /// be star-shaped around `c` (every zone piece is convex).
    fn zone_mesh(v3: &View3d, ring: &[(f32, f32)], c: (f32, f32), fill: Color32, wall: Color32, height: f32) -> egui::Mesh {
        let mut mesh = egui::Mesh::default();
        if ring.len() < 3 {
            return mesh;
        }
        // resample the outline so long box edges follow the ground
        let step = (v3.ground.w.max(v3.ground.h) / 400.0).max(4.0);
        let mut edge: Vec<(f32, f32)> = Vec::new();
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            let k = ((a.0 - b.0).hypot(a.1 - b.1) / step).ceil().clamp(1.0, 64.0) as usize;
            for s in 0..k {
                let f = s as f32 / k as f32;
                edge.push((a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f));
            }
        }
        let n = edge.len();
        let size = edge.iter().map(|p| (p.0 - c.0).hypot(p.1 - c.1)).fold(0.0f32, f32::max);
        let levels = ((size / 12.0).ceil() as usize).clamp(2, 12);
        // vertex index per (level, i); u32::MAX where the point is behind the camera
        let mut idx = vec![u32::MAX; (levels + 1) * n];
        let add = |mesh: &mut egui::Mesh, p: glam::Vec3, col: Color32| -> u32 {
            match v3.project(p) {
                Some(s) => {
                    mesh.colored_vertex(s, col);
                    mesh.vertices.len() as u32 - 1
                }
                None => u32::MAX,
            }
        };
        for l in 0..=levels {
            // level 0 is the outline, level `levels` the centre
            let f = 1.0 - l as f32 / levels as f32;
            for i in 0..n {
                if l == levels && i > 0 {
                    idx[l * n + i] = idx[l * n];
                    continue;
                }
                let (x, y) = (c.0 + (edge[i].0 - c.0) * f, c.1 + (edge[i].1 - c.1) * f);
                idx[l * n + i] = add(&mut mesh, v3.on_ground(x, y, 0.8), fill);
            }
        }
        let tri = |mesh: &mut egui::Mesh, a: u32, b: u32, c: u32| {
            if a != u32::MAX && b != u32::MAX && c != u32::MAX && a != b && b != c && a != c {
                mesh.add_triangle(a, b, c);
            }
        };
        for l in 0..levels {
            for i in 0..n {
                let j = (i + 1) % n;
                let (a, b, cc, d) = (idx[l * n + i], idx[l * n + j], idx[(l + 1) * n + j], idx[(l + 1) * n + i]);
                tri(&mut mesh, a, b, cc);
                tri(&mut mesh, a, cc, d);
            }
        }
        // the wall
        let mut foot = Vec::with_capacity(n);
        let mut top = Vec::with_capacity(n);
        for &(x, y) in &edge {
            foot.push(add(&mut mesh, v3.on_ground(x, y, 0.8), wall));
            top.push(add(&mut mesh, v3.on_ground(x, y, height), Color32::TRANSPARENT));
        }
        for i in 0..n {
            let j = (i + 1) % n;
            tri(&mut mesh, foot[i], foot[j], top[j]);
            tri(&mut mesh, foot[i], top[j], top[i]);
        }
        mesh
    }

    fn draw3d_layer(&self, v3: &View3d, painter: &egui::Painter) {
        let layer = &self.data.layer;
        if layer.border.len() >= 3 {
            for run in Self::draped(v3, &layer.border, true, 2.0) {
                painter.add(Shape::line(run, Stroke::new(2.0, Color32::from_rgba_unmultiplied(255, 80, 60, 170))));
            }
        }
        for z in &layer.protection_zones {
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
        let flags = self.session.state.flags_at(self.view_t);
        let sit = squadprob_core::flags::situation(layer, &flags, self.session.my_team, 1.0, 0.4);
        let sn = squadprob_core::flags::snap(layer, &flags, self.session.my_team);
        // capture zones as volumes (#119): translucent fill on the ground and a wall fading upward,
        // all drawn before any outline, pole or name so those stay on top
        for (slot_ix, slot) in layer.slots.iter().enumerate() {
            if slot.team.is_some() || !sit.candidates.get(slot_ix).copied().unwrap_or(true) {
                continue;
            }
            let decided = squadprob_core::flags::slot_view(slot, &flags).live.is_some();
            let implied = sn.implied.get(&slot_ix).copied().filter(|_| !decided);
            for (pi, pt) in slot.points.iter().enumerate() {
                if point_ruled_out(slot, pi, &flags) {
                    continue;
                }
                let st = flags.get(&point_key(&slot.id, &pt.name)).copied().unwrap_or_default();
                let col = match implied {
                    Some(imp) => style::flag_color(imp).gamma_multiply(0.7),
                    None => style::flag_color(st),
                };
                let active = st == FlagState::Active;
                let fill = col.gamma_multiply(if active { 0.30 } else { 0.16 });
                let wall = col.gamma_multiply(if active { 0.45 } else { 0.25 });
                let centres: Vec<(f32, f32)> = if pt.shapes.is_empty() {
                    vec![(pt.x, pt.y)]
                } else {
                    pt.shapes.iter().map(|s| s.centre()).collect()
                };
                for (ring, c) in Self::zone_rings(v3, pt).iter().zip(centres) {
                    painter.add(Self::zone_mesh(v3, ring, c, fill, wall, if active { 22.0 } else { 15.0 }));
                }
            }
        }
        for (slot_ix, slot) in layer.slots.iter().enumerate() {
            if !sit.candidates.get(slot_ix).copied().unwrap_or(true) {
                continue;
            }
            let decided = squadprob_core::flags::slot_view(slot, &flags).live.is_some();
            let implied = sn.implied.get(&slot_ix).copied().filter(|_| !decided);
            for (pi, pt) in slot.points.iter().enumerate() {
                if point_ruled_out(slot, pi, &flags) {
                    continue;
                }
                let st = flags.get(&point_key(&slot.id, &pt.name)).copied().unwrap_or_default();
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
                    let name = match sn.numbers.get(slot_ix).copied().flatten() {
                        Some(n) => format!("{n}  {}", pt.name),
                        None => pt.name.clone(),
                    };
                    style::label(painter, b + Vec2::new(0.0, -2.0), Align2::CENTER_BOTTOM, &name, 12.0, style::TEXT);
                }
            }
        }
    }

    fn mark3d_pos(&self, v3: &View3d, m: &Mark) -> Option<(Pos2, Pos2)> {
        let foot = v3.on_ground(m.x, m.y, 0.0);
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

    fn mark_hit3d(&self, v3: &View3d, p: Pos2) -> Option<MarkId> {
        let mut best: Option<(f32, MarkId)> = None;
        for m in self.visible_marks3d() {
            if let Some((_, head)) = self.mark3d_pos(v3, m) {
                let d = head.distance(p);
                if d < 16.0 && best.is_none_or(|b| d < b.0) {
                    best = Some((d, m.id));
                }
            }
        }
        best.map(|b| b.1)
    }

    /// The flag under the pointer: its pole and name label, for flags still in play.
    fn flag_hit3d(&self, v3: &View3d, p: Pos2) -> Option<(usize, usize)> {
        let layer = &self.data.layer;
        let flags = self.session.state.flags_at(self.view_t);
        let sit = squadprob_core::flags::situation(layer, &flags, self.session.my_team, 1.0, 0.4);
        let mut best: Option<(f32, (usize, usize))> = None;
        for (si, slot) in layer.slots.iter().enumerate() {
            if slot.team.is_some() || !sit.candidates.get(si).copied().unwrap_or(true) {
                continue;
            }
            for (pi, pt) in slot.points.iter().enumerate() {
                if point_ruled_out(slot, pi, &flags) {
                    continue;
                }
                let foot = v3.on_ground(pt.x, pt.y, 0.0);
                let (Some(a), Some(b)) = (v3.project(foot), v3.project(foot + glam::Vec3::new(0.0, 40.0, 0.0))) else { continue };
                // distance to the pole, or to the name above it
                let ab = b - a;
                let t = ((p - a).dot(ab) / ab.length_sq().max(1.0)).clamp(0.0, 1.0);
                let pole = p.distance(a + ab * t);
                let label = p.distance(b + Vec2::new(0.0, -9.0)) - pt.name.chars().count() as f32 * 3.5;
                let d = pole.min(label.max(0.0));
                if d < 10.0 && best.is_none_or(|q| d < q.0) {
                    best = Some((d, (si, pi)));
                }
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
                MarkKind::Seen | MarkKind::Vehicle => (-age / 240.0).exp().max(0.3),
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
            let sel = self.selected == Some(m.id);
            // dim marks the ground hides from the camera
            let hidden = !v3.ground.clear_line(v3.cam.eye(), v3.on_ground(m.x, m.y, 14.0), v3.exag);
            let fade = if hidden { fade * 0.45 } else { fade };
            let col = if m.friendly.is_some() { style::FRIEND } else { style::ENEMY };
            painter.line_segment([foot, head], Stroke::new(1.5, col.gamma_multiply(fade)));
            painter.circle_filled(foot, 2.5, col.gamma_multiply(fade));
            style::draw_mark(painter, head, m.kind, m.friendly, 11.0, fade, sel);
        }
    }

    fn draw3d_mortar(&self, v3: &View3d, painter: &egui::Painter) {
        let gscale = self.mortar_gscale;
        let arc = |a: (f32, f32), b: (f32, f32), v: f32, dh_manual: f32, stroke: Stroke| -> Option<(f32, f32, f32)> {
            let (ha, hb) = (v3.ground.at(a.0, a.1), v3.ground.at(b.0, b.1));
            let dh = if self.mortar_auto && self.data.heights.is_some() { hb - ha } else { dh_manual };
            let d = (b.0 - a.0).hypot(b.1 - a.1);
            let mils = self.mils(v, d, dh)?;
            let (pts, tof) = trajectory((a.0, a.1, ha), (b.0, b.1, ha + dh), v, mils, gscale, 96);
            let apex = pts.iter().map(|p| p.2).fold(f32::MIN, f32::max) - ha;
            let scr: Vec<Pos2> = pts.iter().filter_map(|p| v3.project(glam::Vec3::new(p.0, p.2 * v3.exag, p.1))).collect();
            if scr.len() >= 2 {
                painter.add(Shape::line(scr, stroke));
            }
            Some((mils, tof, apex))
        };
        // queued fire missions, dimmer
        for (a, b, ci, dh) in &self.mortar_missions {
            let v = self.mortar_speed_cache.get(*ci).copied().unwrap_or(0.0);
            arc(*a, *b, v, *dh, Stroke::new(2.0, Color32::from_rgba_unmultiplied(255, 190, 40, 120)));
        }
        let v = self.settings_mortar_speed();
        if let Some(a) = self.mortar_from {
            // max range around the firing point (flat ground)
            let r = squadprob_core::mortar::max_range(v);
            for run in Self::draped(v3, &Self::ground_ring(v3, a, r), false, 2.0) {
                painter.add(Shape::line(run, Stroke::new(1.5, Color32::from_rgba_unmultiplied(255, 70, 60, 150))));
            }
            if let Some(p) = v3.project(v3.on_ground(a.0, a.1, 0.0)) {
                painter.circle(p, 6.0, style::FRIEND, Stroke::new(1.5, Color32::BLACK));
                let h = v3.ground.at(a.0, a.1) + v3.ground.base;
                style::label(painter, p + Vec2::new(0.0, 10.0), Align2::CENTER_TOP, &format!("{}  ·  {h:.0} m", style::grid_ref(a.0, a.1)), 12.0, style::TEXT);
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
                    let deep = squadprob_core::mortar::spread_vertical_moa(v, rad, self.mortar_moa) / 2.0;
                    let wide = squadprob_core::mortar::spread_horizontal_moa(v, rad, self.mortar_moa) / 2.0;
                    if d > 1.0 {
                        let (ux, uy) = ((b.0 - a.0) / d, (b.1 - a.1) / d);
                        let ell: Vec<(f32, f32)> = (0..48).map(|k| {
                            let t = k as f32 / 48.0 * std::f32::consts::TAU;
                            let (c, s) = (t.cos() * deep, t.sin() * wide);
                            (b.0 + ux * c - uy * s, b.1 + uy * c + ux * s)
                        }).collect();
                        for run in Self::draped(v3, &ell, true, 1.0) {
                            painter.add(Shape::line(run, Stroke::new(2.0, style::ACCENT)));
                        }
                    }
                    let dm = squadprob_core::mortar::weapon(&self.mortar_weapon_name).damage;
                    for (hp, alpha) in [(100.0, 200u8), (25.0, 110u8)] {
                        let r = dm.distance_for(hp);
                        if r > 0.5 {
                            for run in Self::draped(v3, &Self::ground_ring(v3, b, r), true, 1.0) {
                                painter.add(Shape::line(run, Stroke::new(1.5, Color32::from_rgba_unmultiplied(255, 60, 50, alpha))));
                            }
                        }
                    }
                    if let Some(p) = tp {
                        let txt = format!("{mils:.0} mil\n{d:.0} m · {tof:.1} s\napex {apex:.0} m");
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
            style::label(painter, p + Vec2::new(0.0, 10.0), Align2::CENTER_TOP, &format!("{}  ·  {h:.0} m", style::grid_ref(b.0, b.1)), 12.0, style::TEXT);
        }
    }

    fn hud3d(&self, v3: &View3d, painter: &egui::Painter, rect: Rect, corner_readout: bool) {
        let mut y = rect.top() + 8.0;
        let mode = match self.tool {
            Tool::Place(MarkKind::Friendly) => format!("3D  ·  click to place: Friendly {}", self.friendly_kind.label()),
            Tool::Place(k) => format!("3D  ·  click to place: {}", k.label()),
            Tool::Exposure => format!("3D  ·  {}", self.exposure_hud()),
            Tool::Select if self.mortar_open => "3D  ·  click: mortar target  ·  Ctrl+click: firing point  ·  Alt+click: place menu".to_string(),
            Tool::Select => "3D  ·  click the ground to place  ·  click a mark to select it".to_string(),
        };
        style::label(painter, Pos2::new(rect.left() + 10.0, y), Align2::LEFT_TOP, &mode, 13.0, style::TEXT);
        y += 18.0;
        if let (Some((x, yy)), true) = (self.hover_world, corner_readout) {
            let h = v3.ground.at(x, yy) + v3.ground.base;
            style::label(painter, Pos2::new(rect.left() + 10.0, y), Align2::LEFT_TOP, &format!("{}  ·  {h:.0} m", style::grid_ref(x, yy)), 13.0, style::ACCENT);
        }
        // controls, bottom left (SquadCalc's 3D mode lists its keys the same way)
        let help = [
            "WASD  move  ·  Shift faster  ·  Q/E zoom",
            "Drag  pan",
            "Right drag  orbit",
            "Wheel  zoom",
            "Double click  fly to",
        ];
        for (i, h) in help.iter().rev().enumerate() {
            style::label(painter, Pos2::new(rect.left() + 10.0, rect.bottom() - 10.0 - i as f32 * 16.0), Align2::LEFT_BOTTOM, h, 11.5, style::TEXT_DIM);
        }
        // compass: which way north is on screen
        let c = Pos2::new(rect.right() - 36.0, rect.top() + 70.0);
        if let (Some(a), Some(b)) = (v3.project(v3.cam.target), v3.project(v3.cam.target + glam::Vec3::new(0.0, 0.0, -v3.cam.dist * 0.1))) {
            let d = (b - a).normalized();
            painter.circle(c, 18.0, Color32::from_rgba_unmultiplied(20, 23, 28, 200), Stroke::new(1.0, style::TEXT_DIM));
            painter.arrow(c - d * 12.0, d * 24.0, Stroke::new(2.0, style::ENEMY));
            style::label(painter, c + d * 26.0, Align2::CENTER_CENTER, "N", 11.0, style::TEXT);
        }
        // minimap inset, bottom right, with the camera position and heading
        if let Some(t) = &self.minimap_tex {
            let side = (rect.width().min(rect.height()) * 0.22).clamp(110.0, 220.0);
            let (mw, mh) = (self.data.meta.width, self.data.meta.height);
            let sz = if mw >= mh { Vec2::new(side, side * mh / mw) } else { Vec2::new(side * mw / mh, side) };
            let r = Rect::from_min_size(rect.right_bottom() - sz - Vec2::splat(12.0), sz);
            painter.rect_filled(r.expand(2.0), 2.0, Color32::from_black_alpha(200));
            painter.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            let to = |x: f32, y: f32| Pos2::new(r.left() + x / mw * r.width(), r.top() + y / mh * r.height());
            let eye = v3.cam.eye();
            let (pe, pt) = (to(eye.x.clamp(0.0, mw), eye.z.clamp(0.0, mh)), to(v3.cam.target.x, v3.cam.target.z));
            painter.line_segment([pe, pt], Stroke::new(1.5, style::ACCENT));
            painter.circle_filled(pt, 3.0, style::ACCENT);
            if let (Some(a), Some(b)) = (self.mortar_from, self.mortar_to) {
                painter.line_segment([to(a.0, a.1), to(b.0, b.1)], Stroke::new(1.5, Color32::from_rgb(255, 196, 30)));
            }
        }
    }
}
