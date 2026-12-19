//! 3D map view (#6), drawn natively with wgpu: the layer heightmap as a lit mesh draped with the
//! minimap, the Terrain or Topo overlay and the heat. The scene is rendered to an offscreen
//! texture that egui shows as an image, so marks, shots and labels go on top with the egui painter,
//! placed with `project`. Look and controls follow SquadCalc's 3D mode (sh4rkman/SquadCalc, credited).
//!
//! Ground queries (`ground`, `pick`) answer from the same heights the mesh is built from, so later
//! sightline work (#95) can share them.

use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use egui::{Pos2, Rect, Response};
use glam::{Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;
use crate::scenery::{Built, IVertex, Inst, SVertex};

/// Mesh vertices per side at most: the heightmap is resampled to this.
const MESH_MAX: usize = 512;
const SAMPLES: u32 = 4;
/// Depth of the walls under the map edges (m below the lowest point).
const SKIRT_M: f32 = 40.0;
const COLOR_FMT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FMT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    pos: [f32; 3],
    grad: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    cam: [f32; 4],
    sun: [f32; 4],
    fog: [f32; 4],
    map: [f32; 4],
    flags: [f32; 4],
    /// Exposure image extent (#120): x0, y0, x1, y1 in map metres; x1 <= x0 for none.
    expo: [f32; 4],
}

/// Heights resampled for the mesh and for ground queries, in metres above the lowest point.
pub struct Ground {
    pub w: f32,
    pub h: f32,
    n: usize,
    m: usize,
    hs: Vec<f32>,
    /// Lowest height of the source heightmap (m); heights here are relative to it.
    pub base: f32,
}

impl Ground {
    pub fn new(width: f32, height: f32, heights: Option<(&[f32], usize, usize)>) -> Ground {
        match heights {
            Some((src, sw, sh)) if sw >= 2 && sh >= 2 && src.len() >= sw * sh => {
                let lo = src.iter().take(sw * sh).copied().filter(|v| v.is_finite()).fold(f32::MAX, f32::min);
                let lo = if lo.is_finite() { lo } else { 0.0 };
                // keep the map's aspect: the long side gets MESH_MAX vertices
                let (n, m) = if width >= height {
                    (MESH_MAX, ((MESH_MAX as f32 * height / width).round() as usize).max(2))
                } else {
                    (((MESH_MAX as f32 * width / height).round() as usize).max(2), MESH_MAX)
                };
                let n = n.min(sw.max(2) * 2);
                let m = m.min(sh.max(2) * 2);
                let at = |x: usize, y: usize| {
                    let v = src[y.min(sh - 1) * sw + x.min(sw - 1)];
                    if v.is_finite() { v - lo } else { 0.0 }
                };
                let mut hs = vec![0f32; n * m];
                for j in 0..m {
                    let fy = j as f32 / (m - 1) as f32 * (sh - 1) as f32;
                    let (y0, ty) = (fy.floor() as usize, fy.fract());
                    for i in 0..n {
                        let fx = i as f32 / (n - 1) as f32 * (sw - 1) as f32;
                        let (x0, tx) = (fx.floor() as usize, fx.fract());
                        let a = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
                        let b = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
                        hs[j * n + i] = a * (1.0 - ty) + b * ty;
                    }
                }
                Ground { w: width, h: height, n, m, hs, base: lo }
            }
            _ => Ground { w: width, h: height, n: 2, m: 2, hs: vec![0.0; 4], base: 0.0 },
        }
    }

    /// Height (m above the lowest point) at a map point, bilinear.
    pub fn at(&self, x: f32, y: f32) -> f32 {
        let fx = (x / self.w).clamp(0.0, 1.0) * (self.n - 1) as f32;
        let fy = (y / self.h).clamp(0.0, 1.0) * (self.m - 1) as f32;
        let (x0, y0) = ((fx.floor() as usize).min(self.n - 2), (fy.floor() as usize).min(self.m - 2));
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let g = |i: usize, j: usize| self.hs[j * self.n + i];
        let a = g(x0, y0) * (1.0 - tx) + g(x0 + 1, y0) * tx;
        let b = g(x0, y0 + 1) * (1.0 - tx) + g(x0 + 1, y0 + 1) * tx;
        a * (1.0 - ty) + b * ty
    }

    /// Whether the straight line between two world points (x, height, y; heights above the lowest point)
    /// clears the ground, with `exag` applied to the terrain. A first sightline query (#95).
    pub fn clear_line(&self, a: Vec3, b: Vec3, exag: f32) -> bool {
        let d = (b - a).length();
        let step = (self.w / self.n as f32).max(2.0);
        let k = (d / step).ceil().max(1.0) as usize;
        for s in 1..k {
            let p = a + (b - a) * (s as f32 / k as f32);
            if self.at(p.x, p.z) * exag > p.y + 0.5 {
                return false;
            }
        }
        true
    }

    fn mesh(&self) -> (Vec<Vertex>, Vec<u32>) {
        let (n, m) = (self.n, self.m);
        let dx = self.w / (n - 1) as f32;
        let dz = self.h / (m - 1) as f32;
        let g = |i: usize, j: usize| self.hs[j.min(m - 1) * n + i.min(n - 1)];
        let mut v = Vec::with_capacity(n * m);
        for j in 0..m {
            for i in 0..n {
                let gx = (g(i + 1, j) - g(i.saturating_sub(1), j)) / (dx * ((i + 1).min(n - 1) - i.saturating_sub(1)) as f32);
                let gz = (g(i, j + 1) - g(i, j.saturating_sub(1))) / (dz * ((j + 1).min(m - 1) - j.saturating_sub(1)) as f32);
                v.push(Vertex { pos: [i as f32 * dx, g(i, j), j as f32 * dz], grad: [gx, gz] });
            }
        }
        let mut idx = Vec::with_capacity((n - 1) * (m - 1) * 6);
        for j in 0..m - 1 {
            for i in 0..n - 1 {
                let a = (j * n + i) as u32;
                let b = a + 1;
                let c = a + n as u32;
                let d = c + 1;
                idx.extend_from_slice(&[a, c, b, b, c, d]);
            }
        }
        // skirts: walls down from each edge, so the map reads as a solid block from low angles
        let bottom = -SKIRT_M;
        let wall = |edge: Vec<usize>, v: &mut Vec<Vertex>, idx: &mut Vec<u32>| {
            let start = v.len() as u32;
            for &k in &edge {
                let p = v[k].pos;
                v.push(Vertex { pos: [p[0], bottom, p[2]], grad: [0.0, 0.0] });
            }
            for s in 0..edge.len() - 1 {
                let (a, b) = (edge[s] as u32, edge[s + 1] as u32);
                let (c, d) = (start + s as u32, start + s as u32 + 1);
                idx.extend_from_slice(&[a, c, b, b, c, d]);
            }
        };
        wall((0..n).collect(), &mut v, &mut idx);
        wall((0..n).map(|i| (m - 1) * n + i).collect(), &mut v, &mut idx);
        wall((0..m).map(|j| j * n).collect(), &mut v, &mut idx);
        wall((0..m).map(|j| j * n + n - 1).collect(), &mut v, &mut idx);
        (v, idx)
    }
}

/// Free camera (#138): its own position and heading, never pinned to the terrain.
/// `yaw` 0 looks north (towards -z) and grows turning left; `pitch` > 0 looks down.
#[derive(Clone, Copy)]
pub struct Camera {
    pub pos: Vec3,
    pub yaw: f32,
    pub pitch: f32,
}

impl Camera {
    pub fn eye(&self) -> Vec3 {
        self.pos
    }

    /// Unit view direction.
    pub fn forward(&self) -> Vec3 {
        let (cp, sp) = (self.pitch.cos(), self.pitch.sin());
        Vec3::new(-cp * self.yaw.sin(), -sp, -cp * self.yaw.cos())
    }

    /// Unit screen-right direction (always level).
    pub fn right(&self) -> Vec3 {
        let (s, c) = self.yaw.sin_cos();
        Vec3::new(c, 0.0, -s)
    }

    /// Unit level direction the camera faces.
    pub fn ahead(&self) -> Vec3 {
        let (s, c) = self.yaw.sin_cos();
        Vec3::new(-s, 0.0, -c)
    }

    /// Put the eye `dist` metres back from `target` along the current heading.
    pub fn aim(&mut self, target: Vec3, dist: f32) {
        self.pos = target - self.forward() * dist;
    }
}

struct Gpu {
    pipeline: wgpu::RenderPipeline,
    sky: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    ubuf: wgpu::Buffer,
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    n_idx: u32,
    base: wgpu::Texture,
    overlay: wgpu::Texture,
    heat: wgpu::Texture,
    expo: wgpu::Texture,
    bind: wgpu::BindGroup,
    target: Option<Target>,
    rs: RenderState,
    solid_pipe: wgpu::RenderPipeline,
    zone_pipe: wgpu::RenderPipeline,
    inst_pipe: wgpu::RenderPipeline,
    scenery: Option<SceneryGpu>,
}

/// Buildings and trees on the GPU (#102).
struct SceneryGpu {
    solid: Option<(wgpu::Buffer, wgpu::Buffer, u32)>,
    groups: Vec<GroupGpu>,
}

/// One instanced stand-in: its triangles and where it stands.
struct GroupGpu {
    verts: wgpu::Buffer,
    n_verts: u32,
    inst: wgpu::Buffer,
    n_inst: u32,
    building: bool,
}

struct Target {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    resolve: wgpu::TextureView,
    depth: wgpu::TextureView,
    id: egui::TextureId,
}

/// Heat as unmultiplied RGBA, its size in cells, a key that changes with the content, and its
/// extent in metres.
pub type HeatImage<'a> = (&'a [u8], usize, usize, u64, (f32, f32));

/// Exposure shading (#120) as unmultiplied RGBA, its size, a key that changes with the content, and
/// its extent on the map (x0, y0, x1, y1 metres).
pub type ExposureImage<'a> = (&'a [u8], usize, usize, u64, [f32; 4]);

/// What the 3D view draws this frame.
pub struct Scene<'a> {
    pub minimap: Option<&'a egui::ColorImage>,
    /// Terrain or Topo overlay (premultiplied), its key (changes when the style changes) and opacity.
    pub overlay: Option<(&'a egui::ColorImage, u8, f32)>,
    pub heat: Option<HeatImage<'a>>,
    pub exposure: Option<ExposureImage<'a>>,
    /// Draw the 300 m grid and 100 m keypads on the ground.
    pub grid: bool,
    /// Draw the buildings and the trees (#102), when the scenery is loaded.
    pub buildings: bool,
    pub trees: bool,
    /// Capture zone volumes (#119), see-through triangles from `zones3d`.
    pub zones: &'a [SVertex],
}

pub struct View3d {
    pub ground: Ground,
    pub cam: Camera,
    pub exag: f32,
    gpu: Option<Gpu>,
    overlay_key: Option<u8>,
    heat_key: Option<u64>,
    expo_key: Option<u64>,
    view_proj: Mat4,
    rect: Rect,
    /// Ground point under the pointer (map x, y), if any.
    pub hover: Option<(f32, f32)>,
    /// Keep the camera above the terrain (#138). Off lets it fly through the ground.
    pub collide: bool,
    /// Buildings and trees (#102), and whether they still need uploading.
    scenery: Option<Built>,
    scenery_new: bool,
    /// SquadCalc's full-size ground picture (#116), used in place of the minimap when loaded.
    ground_tex: Option<egui::ColorImage>,
    /// Multiplies the ground picture's brightness (1 = as SquadCalc draws it).
    pub brightness: f32,
}

/// Keys that move the 3D camera (WASD, Q/E down/up). In 3D they are not mark hotkeys.
pub const FLY_KEYS: [egui::Key; 6] = [egui::Key::W, egui::Key::A, egui::Key::S, egui::Key::D, egui::Key::Q, egui::Key::E];

impl View3d {
    pub fn new(width: f32, height: f32, heights: Option<(&[f32], usize, usize)>) -> View3d {
        let ground = Ground::new(width, height, heights);
        let size = width.max(height);
        let target = Vec3::new(width * 0.5, ground.at(width * 0.5, height * 0.5), height * 0.5);
        let mut cam = Camera { pos: Vec3::ZERO, yaw: 0.0, pitch: 0.75 };
        cam.aim(target, size * 0.75);
        View3d {
            cam,
            ground,
            exag: 1.0,
            gpu: None,
            overlay_key: None,
            heat_key: None,
            expo_key: None,
            view_proj: Mat4::IDENTITY,
            rect: Rect::NOTHING,
            hover: None,
            collide: true,
            scenery: None,
            scenery_new: false,
            ground_tex: None,
            brightness: 1.0,
        }
    }

    /// Buildings and trees to draw from the next frame on.
    pub fn set_scenery(&mut self, mut b: Built) {
        // SquadCalc's own ground came with it: rebuild the terrain and its picture from that
        let ground = b.ground.take();
        let tex = b.texture.take();
        if ground.is_some() || tex.is_some() {
            if let Some(hs) = ground {
                let n = crate::scenery::GROUND_N;
                self.ground = Ground::new(self.ground.w, self.ground.h, Some((hs.as_slice(), n, n)));
            }
            if tex.is_some() {
                self.ground_tex = tex;
            }
            self.gpu = None;
            self.overlay_key = None;
            self.heat_key = None;
            self.expo_key = None;
        }
        self.scenery = Some(b);
        self.scenery_new = true;
    }

    pub fn has_scenery(&self) -> bool {
        self.scenery.is_some()
    }

    /// World point on the ground (scaled by the exaggeration), lifted by `up` metres.
    pub fn on_ground(&self, x: f32, y: f32, up: f32) -> Vec3 {
        Vec3::new(x, self.ground.at(x, y) * self.exag + up, y)
    }

    /// Screen position of a world point in the last drawn frame. None behind the camera.
    pub fn project(&self, p: Vec3) -> Option<Pos2> {
        let c = self.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
        if c.w <= 1e-3 {
            return None;
        }
        let (nx, ny) = (c.x / c.w, c.y / c.w);
        Some(Pos2::new(self.rect.left() + (nx + 1.0) * 0.5 * self.rect.width(), self.rect.top() + (1.0 - ny) * 0.5 * self.rect.height()))
    }

    /// The ground point (map x, y) under a screen position, by marching the view ray over the heights.
    pub fn pick(&self, p: Pos2) -> Option<(f32, f32)> {
        let inv = self.view_proj.inverse();
        let nx = (p.x - self.rect.left()) / self.rect.width() * 2.0 - 1.0;
        let ny = 1.0 - (p.y - self.rect.top()) / self.rect.height() * 2.0;
        let a = inv.project_point3(Vec3::new(nx, ny, 0.0));
        let b = inv.project_point3(Vec3::new(nx, ny, 1.0));
        let dir = (b - a).normalize_or_zero();
        let above = |q: Vec3| q.y - self.ground.at(q.x, q.z) * self.exag;
        let span = self.ground.w.max(self.ground.h);
        let step = (self.ground.w / self.ground.n as f32).max(1.0);
        let mut prev = self.cam.eye();
        let mut t = 0.0;
        while t < span * 4.0 {
            let ds = step * (1.0 + t / span * 6.0);
            t += ds;
            let q = self.cam.eye() + dir * t;
            if above(q) < 0.0 {
                // refine between prev and q
                let (mut lo, mut hi) = (prev, q);
                for _ in 0..20 {
                    let mid = (lo + hi) * 0.5;
                    if above(mid) < 0.0 { hi = mid } else { lo = mid }
                }
                let x = hi.x;
                let z = hi.z;
                if x < -1.0 || z < -1.0 || x > self.ground.w + 1.0 || z > self.ground.h + 1.0 {
                    return None;
                }
                return Some((x, z));
            }
            prev = q;
        }
        None
    }

    /// Side view of a shot: look across the line from `a` to `b` so the whole arc is in frame.
    pub fn frame_shot(&mut self, a: (f32, f32), b: (f32, f32), apex: f32) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let d = dx.hypot(dy).max(50.0);
        let mid = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
        let mut target = self.on_ground(mid.0, mid.1, 0.0);
        target.y += apex * 0.45 * self.exag;
        // face the line of fire side on: its normal (-dy, dx) is the direction the eye sits in
        let (px, py) = (-dy / d, dx / d);
        self.cam.yaw = px.atan2(py);
        self.cam.pitch = 0.22;
        let dist = (d.max(apex * 1.6) * 1.25).clamp(80.0, self.ground.w.max(self.ground.h) * 2.5);
        self.cam.aim(target, dist);
        self.keep_in_bounds();
    }

    /// Point the camera at a ground point from `dist` metres, keeping its heading (looking down
    /// at least a little, so the eye ends up above the point).
    pub fn look_at(&mut self, x: f32, y: f32, dist: f32) {
        self.cam.pitch = self.cam.pitch.max(0.35);
        let dist = dist.clamp(30.0, self.ground.w.max(self.ground.h) * 2.5);
        self.cam.aim(self.on_ground(x, y, 0.0), dist);
        self.keep_in_bounds();
    }

    /// Terrain height (with exaggeration) under the camera.
    fn ground_under_eye(&self) -> f32 {
        self.ground.at(self.cam.pos.x, self.cam.pos.z) * self.exag
    }

    /// Height of the camera above the terrain under it (never below 1 m, for speed scaling).
    pub fn altitude(&self) -> f32 {
        (self.cam.pos.y - self.ground_under_eye()).abs().max(1.0)
    }

    /// Keep the camera near the map, and above the ground when collision is on.
    fn keep_in_bounds(&mut self) {
        let size = self.ground.w.max(self.ground.h);
        let p = &mut self.cam.pos;
        p.x = p.x.clamp(-size * 0.5, self.ground.w + size * 0.5);
        p.z = p.z.clamp(-size * 0.5, self.ground.h + size * 0.5);
        p.y = p.y.clamp(-size * 0.5, size * 2.5);
        if self.collide {
            let floor = self.ground_under_eye() + 2.0;
            if self.cam.pos.y < floor {
                self.cam.pos.y = floor;
            }
        }
    }

    /// Free-cam input over the 3D view (#138). The camera never follows the terrain:
    /// - WASD fly along the view direction (W goes where you look), A/D strafe, Q/E straight
    ///   down/up, Shift 4x faster; speed grows with height above the ground.
    /// - Right or middle drag turns the view in place (mouse look).
    /// - Left drag slides the camera sideways/ahead at its height, like grabbing the map.
    /// - The wheel moves towards (or away from) the point under the pointer.
    /// `keys` is false while something else owns the keyboard (a text field, an open radial menu).
    /// Returns true while a movement key is held.
    pub fn input(&mut self, ui: &egui::Ui, resp: &Response, keys: bool) -> bool {
        let alt = self.altitude();
        if resp.dragged_by(egui::PointerButton::Primary) {
            let d = resp.drag_delta();
            let k = alt.max(20.0) / self.rect.height().max(1.0) * 1.6;
            self.cam.pos += (-self.cam.right() * d.x + self.cam.ahead() * d.y) * k;
        }
        if resp.dragged_by(egui::PointerButton::Secondary) || resp.dragged_by(egui::PointerButton::Middle) {
            let d = resp.drag_delta();
            self.cam.yaw -= d.x * 0.004;
            self.cam.pitch = (self.cam.pitch + d.y * 0.004).clamp(-1.55, 1.55);
        }
        if let Some(hp) = resp.hover_pos() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            let f = (-scroll * 0.0018).exp() / ui.input(|i| i.zoom_delta());
            if (f - 1.0).abs() > 1e-4 {
                // move along the pointer's ray: the share (1 - f) of the way to the ground point
                // under it, or of the height above ground when the pointer is on the sky
                let to = self.pick(hp).map(|(x, y)| self.on_ground(x, y, 0.0));
                let (dir, dist) = match to {
                    Some(t) => ((t - self.cam.pos).normalize_or_zero(), (t - self.cam.pos).length()),
                    None => (self.cam.forward(), alt.max(20.0)),
                };
                // never step past (or right onto) the point
                let step = (dist * (1.0 - f)).min(dist - 5.0).max(-self.ground.w.max(self.ground.h));
                self.cam.pos += dir * step;
            }
        }
        // Ctrl/Alt chords are left to hotkeys (Ctrl+S, Ctrl+Z ...)
        let mut fly = false;
        if keys {
            let dt = ui.input(|i| i.stable_dt).min(0.1);
            let (fwd, right) = (self.cam.forward(), self.cam.right());
            let (mut mv, mut fast) = (Vec3::ZERO, false);
            ui.input(|i| {
                if i.modifiers.command || i.modifiers.alt {
                    return;
                }
                if i.key_down(egui::Key::W) { mv += fwd; }
                if i.key_down(egui::Key::S) { mv -= fwd; }
                if i.key_down(egui::Key::D) { mv += right; }
                if i.key_down(egui::Key::A) { mv -= right; }
                if i.key_down(egui::Key::E) { mv += Vec3::Y; }
                if i.key_down(egui::Key::Q) { mv -= Vec3::Y; }
                fast = i.modifiers.shift;
            });
            if mv != Vec3::ZERO {
                let speed = (alt * 0.9).clamp(12.0, 2500.0) * dt * if fast { 4.0 } else { 1.0 };
                self.cam.pos += mv.normalize_or_zero() * speed;
                ui.ctx().request_repaint();
                fly = true;
            }
        }
        self.keep_in_bounds();
        self.hover = resp.hover_pos().and_then(|p| self.pick(p));
        fly
    }

    /// Render the scene into `rect` and show it. Call `input` first and draw overlays after.
    pub fn paint(&mut self, ui: &egui::Ui, rect: Rect, rs: &RenderState, scene: &Scene) {
        self.rect = rect;
        let ppp = ui.ctx().pixels_per_point();
        let size = [((rect.width() * ppp).round() as u32).max(1), ((rect.height() * ppp).round() as u32).max(1)];
        // camera matrices
        let span = self.ground.w.max(self.ground.h);
        let eye = self.cam.eye();
        let alt = self.altitude();
        let near = (alt * 0.01).clamp(0.3, 50.0);
        let far = span * 6.0 + alt * 2.0;
        let proj = Mat4::perspective_rh(50f32.to_radians(), rect.width() / rect.height().max(1.0), near, far);
        let view = Mat4::look_at_rh(eye, eye + self.cam.forward(), Vec3::Y);
        self.view_proj = proj * view;

        if self.gpu.is_none() {
            self.gpu = Some(Gpu::new(rs, &self.ground, self.ground_tex.as_ref().or(scene.minimap)));
        }
        let gpu = self.gpu.as_mut().unwrap();
        // overlay and heat textures follow the 2D view
        let okey = scene.overlay.map(|o| o.1);
        if okey != self.overlay_key {
            gpu.overlay = match scene.overlay {
                Some((img, _, _)) => upload_image(rs, "overlay", img, true),
                None => blank(rs),
            };
            gpu.rebind(rs);
            self.overlay_key = okey;
        }
        let hkey = scene.heat.map(|h| h.3);
        if hkey != self.heat_key {
            if let Some((px, w, h, _, _)) = scene.heat {
                if px.len() >= w * h * 4 && w > 0 && h > 0 {
                    let same = gpu.heat.width() == w as u32 && gpu.heat.height() == h as u32;
                    if !same {
                        gpu.heat = make_tex(rs, "heat", w as u32, h as u32, 1, wgpu::TextureFormat::Rgba8UnormSrgb);
                        gpu.rebind(rs);
                    }
                    write_level(rs, &gpu.heat, 0, w as u32, h as u32, &px[..w * h * 4]);
                }
            }
            self.heat_key = hkey;
        }
        let ekey = scene.exposure.map(|e| e.3);
        if ekey != self.expo_key {
            if let Some((px, w, h, _, _)) = scene.exposure {
                if px.len() >= w * h * 4 && w > 0 && h > 0 {
                    if gpu.expo.width() != w as u32 || gpu.expo.height() != h as u32 {
                        gpu.expo = make_tex(rs, "exposure", w as u32, h as u32, 1, wgpu::TextureFormat::Rgba8UnormSrgb);
                        gpu.rebind(rs);
                    }
                    write_level(rs, &gpu.expo, 0, w as u32, h as u32, &px[..w * h * 4]);
                }
            }
            self.expo_key = ekey;
        }
        let heat_ext = scene.heat.map(|h| h.4).unwrap_or((1.0, 1.0));
        let u = Uniforms {
            view_proj: self.view_proj.to_cols_array_2d(),
            cam: [eye.x, eye.y, eye.z, self.exag],
            sun: [-0.45, 0.75, 0.35, scene.overlay.map(|o| o.2).unwrap_or(0.0)],
            fog: [0.55, 0.62, 0.70, self.brightness],
            map: [self.ground.w, self.ground.h, heat_ext.0, heat_ext.1],
            flags: [(scene.minimap.is_some() || self.ground_tex.is_some()) as u32 as f32, scene.overlay.is_some() as u32 as f32, scene.heat.is_some() as u32 as f32, scene.grid as u32 as f32],
            expo: scene.exposure.map(|e| e.4).unwrap_or([0.0; 4]),
        };
        rs.queue.write_buffer(&gpu.ubuf, 0, bytemuck::bytes_of(&u));
        if self.scenery_new {
            gpu.scenery = self.scenery.as_ref().map(|b| SceneryGpu::new(rs, b));
            self.scenery_new = false;
        }
        gpu.ensure_target(rs, size);
        let t = gpu.target.as_ref().unwrap();
        // rebuilt every frame: flag states and colours change
        let zbuf = (!scene.zones.is_empty()).then(|| {
            rs.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("view3d zones"), contents: bytemuck::cast_slice(scene.zones), usage: wgpu::BufferUsages::VERTEX })
        });
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("view3d") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("view3d"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.msaa,
                    depth_slice: None,
                    resolve_target: Some(&t.resolve),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.3, g: 0.38, b: 0.48, a: 1.0 }), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &gpu.bind, &[]);
            pass.set_pipeline(&gpu.sky);
            pass.draw(0..3, 0..1);
            pass.set_pipeline(&gpu.pipeline);
            pass.set_vertex_buffer(0, gpu.vbuf.slice(..));
            pass.set_index_buffer(gpu.ibuf.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..gpu.n_idx, 0, 0..1);
            if let Some(sg) = &gpu.scenery {
                if scene.buildings {
                    if let Some((vb, ib, n)) = &sg.solid {
                        pass.set_pipeline(&gpu.solid_pipe);
                        pass.set_vertex_buffer(0, vb.slice(..));
                        pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                        pass.draw_indexed(0..*n, 0, 0..1);
                    }
                }
                pass.set_pipeline(&gpu.inst_pipe);
                for g in &sg.groups {
                    if (g.building && scene.buildings) || (!g.building && scene.trees) {
                        pass.set_vertex_buffer(0, g.verts.slice(..));
                        pass.set_vertex_buffer(1, g.inst.slice(..));
                        pass.draw(0..g.n_verts, 0..g.n_inst);
                    }
                }
            }
            if let Some(zb) = &zbuf {
                pass.set_pipeline(&gpu.zone_pipe);
                pass.set_vertex_buffer(0, zb.slice(..));
                pass.draw(0..scene.zones.len() as u32, 0..1);
            }
        }
        rs.queue.submit([enc.finish()]);
        ui.painter_at(rect).image(t.id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), egui::Color32::WHITE);
    }
}

impl Drop for Gpu {
    /// Free the offscreen image egui's renderer holds for this view.
    fn drop(&mut self) {
        if let Some(t) = self.target.take() {
            self.rs.renderer.write().free_texture(&t.id);
        }
    }
}

impl Gpu {
    fn new(rs: &RenderState, ground: &Ground, minimap: Option<&egui::ColorImage>) -> Gpu {
        let dev = &rs.device;
        let shader = dev.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("view3d"),
            source: wgpu::ShaderSource::Wgsl(include_str!("view3d.wgsl").into()),
        });
        let tex_entry = |b: u32| wgpu::BindGroupLayoutEntry {
            binding: b,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let layout = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("view3d"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                tex_entry(2),
                tex_entry(3),
                tex_entry(4),
                tex_entry(5),
            ],
        });
        let pl = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("view3d"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let ms = wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false };
        let target = [Some(wgpu::ColorTargetState { format: COLOR_FMT, blend: None, write_mask: wgpu::ColorWrites::ALL })];
        let pipeline = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("view3d terrain"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_terrain"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2],
                })],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FMT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_terrain"), compilation_options: Default::default(), targets: &target }),
            multiview_mask: None,
            cache: None,
        });
        let sky = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("view3d sky"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_sky"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FMT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_sky"), compilation_options: Default::default(), targets: &target }),
            multiview_mask: None,
            cache: None,
        });
        let depth = || {
            Some(wgpu::DepthStencilState {
                format: DEPTH_FMT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            })
        };
        let solid_pipe = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("view3d buildings"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_solid"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<SVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Unorm8x4],
                })],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: depth(),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_obj"), compilation_options: Default::default(), targets: &target }),
            multiview_mask: None,
            cache: None,
        });
        // see-through capture zones (#119): hidden by the ground and buildings, not hiding anything
        let zone_target = [Some(wgpu::ColorTargetState { format: COLOR_FMT, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })];
        let zone_pipe = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("view3d zones"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_zone"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<SVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32, 2 => Unorm8x4],
                })],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FMT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_zone"), compilation_options: Default::default(), targets: &zone_target }),
            multiview_mask: None,
            cache: None,
        });
        let inst_pipe = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("view3d trees"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_inst"),
                compilation_options: Default::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<IVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
                    }),
                    Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Inst>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32, 6 => Float32x3],
                    }),
                ],
            },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: depth(),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_obj"), compilation_options: Default::default(), targets: &target }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = dev.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("view3d"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        let ubuf = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("view3d uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (verts, idx) = ground.mesh();
        let vbuf = dev.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("view3d verts"), contents: bytemuck::cast_slice(&verts), usage: wgpu::BufferUsages::VERTEX });
        let ibuf = dev.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("view3d idx"), contents: bytemuck::cast_slice(&idx), usage: wgpu::BufferUsages::INDEX });
        let base = match minimap {
            Some(img) => upload_image(rs, "minimap", img, false),
            None => blank(rs),
        };
        let overlay = blank(rs);
        let heat = blank(rs);
        let expo = blank(rs);
        let bind = make_bind(rs, &layout, &sampler, &ubuf, &base, &overlay, &heat, &expo);
        Gpu { pipeline, sky, layout, sampler, ubuf, vbuf, ibuf, n_idx: idx.len() as u32, base, overlay, heat, expo, bind, target: None, rs: rs.clone(), solid_pipe, zone_pipe, inst_pipe, scenery: None }
    }

    fn rebind(&mut self, rs: &RenderState) {
        self.bind = make_bind(rs, &self.layout, &self.sampler, &self.ubuf, &self.base, &self.overlay, &self.heat, &self.expo);
    }

    fn ensure_target(&mut self, rs: &RenderState, size: [u32; 2]) {
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let dev = &rs.device;
        let mk = |label, format, samples, usage| {
            dev.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
            .create_view(&Default::default())
        };
        let msaa = mk("view3d msaa", COLOR_FMT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let resolve = mk("view3d out", COLOR_FMT, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
        let depth = mk("view3d depth", DEPTH_FMT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let mut r = rs.renderer.write();
        let id = match self.target.take() {
            Some(old) => {
                r.update_egui_texture_from_wgpu_texture(dev, &resolve, wgpu::FilterMode::Linear, old.id);
                old.id
            }
            None => r.register_native_texture(dev, &resolve, wgpu::FilterMode::Linear),
        };
        self.target = Some(Target { size, msaa, resolve, depth, id });
    }
}

impl SceneryGpu {
    fn new(rs: &RenderState, b: &Built) -> SceneryGpu {
        let dev = &rs.device;
        let buf = |label: &str, data: &[u8], usage: wgpu::BufferUsages| dev.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: data, usage });
        let solid = (!b.solid_idx.is_empty()).then(|| {
            (
                buf("buildings verts", bytemuck::cast_slice(&b.solid), wgpu::BufferUsages::VERTEX),
                buf("buildings idx", bytemuck::cast_slice(&b.solid_idx), wgpu::BufferUsages::INDEX),
                b.solid_idx.len() as u32,
            )
        });
        let groups = b
            .groups
            .iter()
            .map(|g| GroupGpu {
                verts: buf(g.name, bytemuck::cast_slice::<IVertex, u8>(&g.verts), wgpu::BufferUsages::VERTEX),
                n_verts: g.verts.len() as u32,
                inst: buf(g.name, bytemuck::cast_slice::<Inst, u8>(&g.inst), wgpu::BufferUsages::VERTEX),
                n_inst: g.inst.len() as u32,
                building: g.building,
            })
            .collect();
        SceneryGpu { solid, groups }
    }
}

fn make_bind(rs: &RenderState, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, ubuf: &wgpu::Buffer, base: &wgpu::Texture, overlay: &wgpu::Texture, heat: &wgpu::Texture, expo: &wgpu::Texture) -> wgpu::BindGroup {
    let (b, o, h) = (base.create_view(&Default::default()), overlay.create_view(&Default::default()), heat.create_view(&Default::default()));
    let e = expo.create_view(&Default::default());
    rs.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("view3d"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&b) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&o) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&h) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&e) },
        ],
    })
}

fn make_tex(rs: &RenderState, label: &str, w: u32, h: u32, mips: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
    rs.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn write_level(rs: &RenderState, tex: &wgpu::Texture, level: u32, w: u32, h: u32, data: &[u8]) {
    rs.queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: level, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

fn blank(rs: &RenderState) -> wgpu::Texture {
    let t = make_tex(rs, "blank", 1, 1, 1, wgpu::TextureFormat::Rgba8UnormSrgb);
    write_level(rs, &t, 0, 1, 1, &[0, 0, 0, 0]);
    t
}

/// Upload an egui image with a full mip chain (box filtered), so the oblique ground doesn't shimmer.
fn upload_image(rs: &RenderState, label: &str, img: &egui::ColorImage, _premultiplied: bool) -> wgpu::Texture {
    let (mut w, mut h) = (img.width() as u32, img.height() as u32);
    let mut px: Vec<u8> = img.as_raw().to_vec();
    let mips = 32 - w.max(h).leading_zeros();
    let tex = make_tex(rs, label, w, h, mips, wgpu::TextureFormat::Rgba8UnormSrgb);
    for level in 0..mips {
        write_level(rs, &tex, level, w, h, &px);
        if level + 1 == mips {
            break;
        }
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        px = downsample(&px, w as usize, h as usize, nw as usize, nh as usize);
        w = nw;
        h = nh;
    }
    tex
}

fn downsample(src: &[u8], w: usize, h: usize, nw: usize, nh: usize) -> Vec<u8> {
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..nh {
        let (y0, y1) = ((y * 2).min(h - 1), (y * 2 + 1).min(h - 1));
        for x in 0..nw {
            let (x0, x1) = ((x * 2).min(w - 1), (x * 2 + 1).min(w - 1));
            for c in 0..4 {
                let s = src[(y0 * w + x0) * 4 + c] as u32 + src[(y0 * w + x1) * 4 + c] as u32 + src[(y1 * w + x0) * 4 + c] as u32 + src[(y1 * w + x1) * 4 + c] as u32;
                out[(y * nw + x) * 4 + c] = ((s + 2) / 4) as u8;
            }
        }
    }
    out
}

/// High-angle shell path from `a` to `b` (map x, y, ground height in m) for muzzle speed `v`,
/// elevation `mils` and gravity scale `gscale`: points along the arc as (x, y, height), and the
/// time of flight in seconds.
pub fn trajectory(a: (f32, f32, f32), b: (f32, f32, f32), v: f32, mils: f32, gscale: f32, n: usize) -> (Vec<(f32, f32, f32)>, f32) {
    let theta = mils / squadprob_core::mortar::MILS_PER_RAD;
    let g = squadprob_core::mortar::GRAVITY * gscale;
    let d = (b.0 - a.0).hypot(b.1 - a.1);
    let (vx, vy) = (v * theta.cos(), v * theta.sin());
    let tof = if vx > 1e-3 { d / vx } else { 0.0 };
    let pts = (0..=n)
        .map(|k| {
            let f = k as f32 / n as f32;
            let t = tof * f;
            (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f, a.2 + vy * t - 0.5 * g * t * t)
        })
        .collect();
    (pts, tof)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ground_interpolates_heights() {
        // 2x2 heightmap over a 100 m square: 10 m rise west to east
        let h = [10.0, 20.0, 10.0, 20.0];
        let g = Ground::new(100.0, 100.0, Some((&h, 2, 2)));
        assert!((g.base - 10.0).abs() < 1e-4);
        assert!(g.at(0.0, 50.0).abs() < 1e-3);
        assert!((g.at(100.0, 50.0) - 10.0).abs() < 1e-3);
        assert!((g.at(50.0, 0.0) - 5.0).abs() < 0.2);
    }

    #[test]
    fn trajectory_lands_on_target() {
        let a = (0.0, 0.0, 0.0);
        let b = (800.0, 0.0, 20.0);
        let v = 110.0;
        let m = squadprob_core::mortar::elevation_mils(v, 800.0, 20.0).unwrap();
        let (pts, tof) = trajectory(a, b, v, m, 1.0, 64);
        let last = pts.last().unwrap();
        assert!((last.2 - 20.0).abs() < 0.5, "lands at {}", last.2);
        assert!(tof > 10.0 && tof < 30.0);
        let apex = pts.iter().map(|p| p.2).fold(f32::MIN, f32::max);
        assert!(apex > 200.0);
    }

    #[test]
    fn sightline_blocked_by_a_ridge() {
        // 3 columns: low, high ridge, low
        let h = [0.0, 50.0, 0.0, 0.0, 50.0, 0.0];
        let g = Ground::new(200.0, 100.0, Some((&h, 3, 2)));
        let a = Vec3::new(5.0, 2.0, 50.0);
        let b = Vec3::new(195.0, 2.0, 50.0);
        assert!(!g.clear_line(a, b, 1.0));
        assert!(g.clear_line(Vec3::new(5.0, 80.0, 50.0), Vec3::new(195.0, 80.0, 50.0), 1.0));
    }
}

#[cfg(test)]
mod cam_tests {
    use super::*;

    #[test]
    fn free_cam_axes_and_aim() {
        let mut c = Camera { pos: Vec3::ZERO, yaw: 0.0, pitch: 0.0 };
        // yaw 0 looks north (-z), right is +x
        assert!((c.forward() - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-5);
        assert!((c.right() - Vec3::X).length() < 1e-5);
        c.yaw = 0.7;
        c.pitch = 0.4;
        assert!(c.forward().dot(c.right()).abs() < 1e-5);
        let t = Vec3::new(100.0, 5.0, 200.0);
        c.aim(t, 50.0);
        assert!(((t - c.eye()).length() - 50.0).abs() < 1e-3);
        assert!(c.eye().y > t.y, "looking down puts the eye above the target");
    }

    #[test]
    fn camera_does_not_follow_terrain_but_collides() {
        // a ramp: height = x / 10
        let n = 64;
        let hs: Vec<f32> = (0..n * n).map(|i| (i % n) as f32 * 1000.0 / (n - 1) as f32 / 10.0).collect();
        let mut v = View3d::new(1000.0, 1000.0, Some((&hs, n, n)));
        v.cam.pos = Vec3::new(100.0, 300.0, 500.0);
        v.cam.pos.x = 900.0; // move over higher ground: height stays put
        v.keep_in_bounds();
        assert_eq!(v.cam.pos.y, 300.0);
        v.cam.pos.y = 0.0; // below the ramp: collision lifts it 2 m over the ground
        v.keep_in_bounds();
        assert!((v.cam.pos.y - (v.ground.at(900.0, 500.0) + 2.0)).abs() < 1e-3);
        v.collide = false;
        v.cam.pos.y = 0.0;
        v.keep_in_bounds();
        assert_eq!(v.cam.pos.y, 0.0);
    }
}
