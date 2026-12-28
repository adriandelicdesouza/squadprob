//! 3D map view (#6), drawn natively with wgpu: the layer heightmap as a lit surface, detailed near the
//! camera and coarser far off (terrain3d.rs, #156), draped with the map picture or the redrawn map (#174) and the heat. The scene is rendered to an offscreen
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
pub use crate::terrain3d::Ground;
use crate::terrain3d::{Patch, PatchVertex, WallVertex};

const SAMPLES: u32 = 4;
const COLOR_FMT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// How egui reads the finished picture. It takes texels as they are, so an sRGB view would hand it
/// linear light and the whole 3D map would come out far too dark (#174).
const SHOWN_FMT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FMT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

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
    /// Contour lines (#444): step (m), on, lowest point's absolute height (m), sharper lighting on (#445).
    cont: [f32; 4],
    cont_col: [f32; 4],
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
    /// The walls under the map edges.
    walls: wgpu::Buffer,
    n_walls: u32,
    wall_pipe: wgpu::RenderPipeline,
    /// One terrain patch's grid, drawn once per patch in view (#156).
    patch: wgpu::Buffer,
    patch_idx: wgpu::Buffer,
    n_patch_idx: u32,
    heights: wgpu::Texture,
    normals: wgpu::Texture,
    base: wgpu::Texture,
    overlay: wgpu::Texture,
    heat: wgpu::Texture,
    lut: wgpu::Texture,
    expo: wgpu::Texture,
    bind: wgpu::BindGroup,
    target: Option<Target>,
    rs: RenderState,
    solid_pipe: wgpu::RenderPipeline,
    zone_pipe: wgpu::RenderPipeline,
    inst_pipe: wgpu::RenderPipeline,
    scenery: Option<SceneryGpu>,
    unit_meshes: Vec<(wgpu::Buffer, u32)>,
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

/// Heat as a scalar grid (0..255, one byte per cell, #444), its size in cells, a key that changes
/// with the content or the palette, its extent in metres, and the palette as 256 unmultiplied RGBA
/// colours that the shader looks the scalar up in.
pub type HeatImage<'a> = (&'a [u8], usize, usize, u64, (f32, f32), &'a [u8]);

/// Contour lines the shader draws from the heights (#444): the level step in metres and the colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContourStyle {
    pub step: f32,
    pub rgb: [u8; 3],
}

/// Exposure shading (#120) as unmultiplied RGBA, its size, a key that changes with the content, and
/// its extent on the map (x0, y0, x1, y1 metres).
pub type ExposureImage<'a> = (&'a [u8], usize, usize, u64, [f32; 4]);

/// One unit or vehicle 3D model instance to draw in the 3D scene (#200).
#[derive(Clone, Copy, Debug)]
pub struct UnitInstance {
    pub model: crate::scshapes::UnitModel,
    pub deployable: Option<squadprob_core::session::DeployableKind>,
    pub x: f32,
    pub y: f32,
    pub elev: f32,
    pub heading: f32,
    pub scale: f32,
    pub tint: [f32; 3],
}

/// What the 3D view draws this frame.
pub struct Scene<'a> {
    pub minimap: Option<&'a egui::ColorImage>,
    /// Terrain or Topo overlay (premultiplied), its key (changes when the style changes) and opacity.
    pub overlay: Option<(&'a egui::ColorImage, u32)>,
    pub heat: Option<HeatImage<'a>>,
    /// Contour lines drawn by the ground shader, when switched on (#444).
    pub contours: Option<ContourStyle>,
    pub exposure: Option<ExposureImage<'a>>,
    /// Draw the 300 m grid and 100 m keypads on the ground.
    pub grid: bool,
    /// Draw the buildings and the trees (#102), when the scenery is loaded.
    pub buildings: bool,
    pub trees: bool,
    /// Terrain shadows, ambient occlusion and building and tree silhouettes (#445).
    pub fx: bool,
    /// Capture zone volumes (#119), see-through triangles from `zones3d`.
    pub zones: &'a [SVertex],
    /// 3D vehicle and infantry unit models (#200).
    pub units: &'a [UnitInstance],
}

/// Bounding box for a chunk of `Built::solid` triangles, for fast 3D surface picking (#199).
struct SolidChunk {
    tri_start: usize,
    tri_end: usize,
    lo_xz: [f32; 2],
    hi_xz: [f32; 2],
    min_y: f32,
    max_y: f32,
    min_a: f32,
    max_a: f32,
}

pub struct View3d {
    pub ground: Ground,
    contour_step: f32,
    pub cam: Camera,
    pub exag: f32,
    gpu: Option<Gpu>,
    overlay_key: Option<u32>,
    heat_key: Option<u64>,
    expo_key: Option<u64>,
    view_proj: Mat4,
    rect: Rect,
    /// Ground point under the pointer (map x, y), if any.
    pub hover: Option<(f32, f32)>,
    /// Surface point under the pointer (map x, y, height above bare ground m), including buildings (#199).
    pub hover_surface: Option<(f32, f32, f32)>,
    /// Keep the camera above the terrain (#138). Off lets it fly through the ground.
    pub collide: bool,
    /// Buildings and trees (#102), and whether they still need uploading.
    scenery: Option<Built>,
    scenery_new: bool,
    solid_chunks: Vec<SolidChunk>,
    group_bounds: Vec<(Vec3, Vec3)>,
    /// SquadCalc's full-size ground picture (#116), used in place of the minimap when loaded.
    ground_tex: Option<egui::ColorImage>,
    /// Multiplies the ground picture's brightness (1 = unchanged).
    pub brightness: f32,
    /// Contrast of the ground picture (1 = unchanged).
    pub contrast: f32,
    /// The pointer is locked to the view and mouse motion looks around (C toggles).
    pub locked: bool,
    tilt: Option<Tilt>,
}

/// Keys that drive the 3D camera (WASD move, Q/E yaw, R/F pitch, Z/X zoom, C pointer lock). In 3D they are not mark hotkeys.
pub const FLY_KEYS: [egui::Key; 11] = [
    egui::Key::W, egui::Key::A, egui::Key::S, egui::Key::D, egui::Key::Q, egui::Key::E,
    egui::Key::R, egui::Key::F, egui::Key::Z, egui::Key::X, egui::Key::C,
];
const PITCH_LIMIT: f32 = 1.55;
/// Straight-down camera pitch (the 2D-equivalent view), and the default angled one.
pub const TOP_DOWN_PITCH: f32 = PITCH_LIMIT;
pub const ANGLED_PITCH: f32 = 0.75;
const TILT_SECS: f32 = 0.45;

/// A running pitch tween about a fixed ground pivot.
#[derive(Clone, Copy)]
struct Tilt {
    from: f32,
    to: f32,
    t: f32,
    pivot: Vec3,
    /// Eye distance for the base lens.
    dist: f32,
    from_yaw: f32,
    to_yaw: f32,
}

const BASE_FOV: f32 = 50.0 * std::f32::consts::PI / 180.0;
const FLAT_FOV: f32 = 20.0 * std::f32::consts::PI / 180.0;

/// The lens narrows as the camera nears straight down, so the top-down view flattens towards an
/// orthographic one and sits at the same scale as the 2D map.
fn fov_for(pitch: f32) -> f32 {
    let k = ((pitch - 0.9) / (TOP_DOWN_PITCH - 0.9)).clamp(0.0, 1.0);
    BASE_FOV + (FLAT_FOV - BASE_FOV) * k * k * (3.0 - 2.0 * k)
}

/// The contour step for a ground, from the span of most of its heights as the 2D lines choose it (#444).
fn contour_step_of(g: &Ground) -> f32 {
    crate::map2d_gpu::contour_step_of(g.heights())
}

impl View3d {
    /// The level step of the ground's contour lines (m).
    pub fn contour_step(&self) -> f32 {
        self.contour_step
    }

    pub fn new(width: f32, height: f32, heights: Option<(&[f32], usize, usize)>) -> View3d {
        let ground = Ground::new(width, height, heights);
        let contour_step = contour_step_of(&ground);
        let size = width.max(height);
        let target = Vec3::new(width * 0.5, ground.at(width * 0.5, height * 0.5), height * 0.5);
        let mut cam = Camera { pos: Vec3::ZERO, yaw: 0.0, pitch: 0.75 };
        cam.aim(target, size * 0.75);
        View3d {
            cam,
            ground,
            exag: 1.0,
            gpu: None,
            contour_step,
            overlay_key: None,
            heat_key: None,
            expo_key: None,
            view_proj: Mat4::IDENTITY,
            rect: Rect::NOTHING,
            hover: None,
            hover_surface: None,
            collide: true,
            scenery: None,
            scenery_new: false,
            solid_chunks: Vec::new(),
            group_bounds: Vec::new(),
            ground_tex: None,
            brightness: 1.0,
            contrast: 1.0,
            locked: false,
            tilt: None,
        }
    }

    /// Buildings and trees to draw from the next frame on.
    pub fn set_scenery(&mut self, mut b: Built) {
        // SquadCalc's own ground came with it: rebuild the terrain and its picture from that
        let ground = b.ground.take();
        let tex = b.texture.take();
        if ground.is_some() || tex.is_some() {
            if let Some(g) = ground {
                self.contour_step = contour_step_of(&g);
                self.ground = g;
            }
            if tex.is_some() {
                self.ground_tex = tex;
            }
            self.gpu = None;
            self.overlay_key = None;
            self.heat_key = None;
            self.expo_key = None;
        }
        self.solid_chunks = build_solid_chunks(&b);
        self.group_bounds = b
            .groups
            .iter()
            .map(|g| {
                let mut lo = Vec3::splat(f32::MAX);
                let mut hi = Vec3::splat(f32::MIN);
                for v in &g.verts {
                    let p = Vec3::from(v.pos);
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
                (lo, hi)
            })
            .collect();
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

    fn pick_ray(&self, p: Pos2) -> (Vec3, Vec3) {
        let inv = self.view_proj.inverse();
        let nx = (p.x - self.rect.left()) / self.rect.width() * 2.0 - 1.0;
        let ny = 1.0 - (p.y - self.rect.top()) / self.rect.height() * 2.0;
        let a = inv.project_point3(Vec3::new(nx, ny, 0.0));
        let b = inv.project_point3(Vec3::new(nx, ny, 1.0));
        (self.cam.eye(), (b - a).normalize_or_zero())
    }

    fn pick_ground_ray(&self, eye: Vec3, dir: Vec3) -> Option<(f32, f32, f32)> {
        let above = |q: Vec3| q.y - self.ground.at(q.x, q.z) * self.exag;
        let span = self.ground.w.max(self.ground.h);
        let step = self.ground.spacing().max(2.0);
        let mut prev = eye;
        let mut t = 0.0;
        while t < span * 4.0 {
            let ds = step * (1.0 + t / span * 6.0);
            t += ds;
            let q = eye + dir * t;
            if above(q) < 0.0 {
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
                let dist = (hi - eye).dot(dir).max(0.0);
                return Some((x, z, dist));
            }
            prev = q;
        }
        None
    }

    /// The ground point (map x, y) under a screen position, by marching the view ray over the heights.
    pub fn pick(&self, p: Pos2) -> Option<(f32, f32)> {
        let (eye, dir) = self.pick_ray(p);
        self.pick_ground_ray(eye, dir).map(|(x, z, _)| (x, z))
    }

    /// Pick a 3D surface point under `p`: `(map_x, map_y, elev_above_ground_m)`.
    /// When `include_buildings` is true and scenery is loaded, building roofs, walls, towers, and
    /// placed structures are tested alongside the terrain (#199).
    pub fn pick_surface(&self, p: Pos2, include_buildings: bool) -> Option<(f32, f32, f32)> {
        let (eye, dir) = self.pick_ray(p);
        let ground_hit = self.pick_ground_ray(eye, dir);
        let mut best_t = ground_hit.map(|(_, _, t)| t).unwrap_or(self.ground.w.max(self.ground.h) * 4.0);
        let mut best_bldg: Option<Vec3> = None;

        if include_buildings {
            if let Some(sc) = &self.scenery {
                let inv_dir = Vec3::new(
                    if dir.x.abs() > 1e-8 { 1.0 / dir.x } else { f32::INFINITY },
                    if dir.y.abs() > 1e-8 { 1.0 / dir.y } else { f32::INFINITY },
                    if dir.z.abs() > 1e-8 { 1.0 / dir.z } else { f32::INFINITY },
                );
                let ex_off = self.exag - 1.0;
                for ch in &self.solid_chunks {
                    let lo = Vec3::new(ch.lo_xz[0], ch.min_y + ch.min_a * ex_off, ch.lo_xz[1]);
                    let hi = Vec3::new(ch.hi_xz[0], ch.max_y + ch.max_a * ex_off, ch.hi_xz[1]);
                    if !ray_aabb(eye, inv_dir, lo, hi, best_t) {
                        continue;
                    }
                    for tri in ch.tri_start..ch.tri_end {
                        let i0 = sc.solid_idx[tri * 3] as usize;
                        let i1 = sc.solid_idx[tri * 3 + 1] as usize;
                        let i2 = sc.solid_idx[tri * 3 + 2] as usize;
                        let vtx = |idx: usize| {
                            let v = &sc.solid[idx];
                            Vec3::new(v.pos[0], v.pos[1] + v.anchor * ex_off, v.pos[2])
                        };
                        if let Some(t) = ray_tri(eye, dir, vtx(i0), vtx(i1), vtx(i2)) {
                            if t > 0.1 && t < best_t {
                                best_t = t;
                                best_bldg = Some(eye + dir * t);
                            }
                        }
                    }
                }
                for (gi, g) in sc.groups.iter().enumerate() {
                    if !g.building || g.verts.len() < 3 {
                        continue;
                    }
                    let Some(&(l_lo, l_hi)) = self.group_bounds.get(gi) else { continue };
                    for inst in &g.inst {
                        let xform = |p: Vec3| -> Vec3 {
                            let r = &inst.rows;
                            Vec3::new(
                                r[0][0] * p.x + r[0][1] * p.y + r[0][2] * p.z + r[0][3],
                                r[1][0] * p.x + r[1][1] * p.y + r[1][2] * p.z + r[1][3] + inst.anchor * ex_off,
                                r[2][0] * p.x + r[2][1] * p.y + r[2][2] * p.z + r[2][3],
                            )
                        };
                        let mut w_lo = Vec3::splat(f32::MAX);
                        let mut w_hi = Vec3::splat(f32::MIN);
                        for k in 0..8 {
                            let c = Vec3::new(
                                if k & 1 == 0 { l_lo.x } else { l_hi.x },
                                if k & 2 == 0 { l_lo.y } else { l_hi.y },
                                if k & 4 == 0 { l_lo.z } else { l_hi.z },
                            );
                            let wc = xform(c);
                            w_lo = w_lo.min(wc);
                            w_hi = w_hi.max(wc);
                        }
                        if !ray_aabb(eye, inv_dir, w_lo, w_hi, best_t) {
                            continue;
                        }
                        for tri in g.verts.chunks_exact(3) {
                            let a = xform(Vec3::from(tri[0].pos));
                            let b = xform(Vec3::from(tri[1].pos));
                            let c = xform(Vec3::from(tri[2].pos));
                            if let Some(t) = ray_tri(eye, dir, a, b, c) {
                                if t > 0.1 && t < best_t {
                                    best_t = t;
                                    best_bldg = Some(eye + dir * t);
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(hit) = best_bldg {
            if hit.x >= -1.0 && hit.z >= -1.0 && hit.x <= self.ground.w + 1.0 && hit.z <= self.ground.h + 1.0 {
                let elev = (hit.y - self.ground.at(hit.x, hit.z) * self.exag).max(0.0);
                return Some((hit.x, hit.z, elev));
            }
        }
        ground_hit.map(|(x, z, _)| (x, z, 0.0))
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

    /// Ground point at the middle of the view, if the centre ray meets the ground.
    fn centre_pivot(&self) -> Option<Vec3> {
        self.pick_ground_ray(self.cam.eye(), self.cam.forward()).map(|(x, z, _)| self.on_ground(x, z, 0.0))
    }

    /// Ease the pitch to `to` about the point at the middle of the view (smooth tilt, #443).
    pub fn tilt_to(&mut self, to: f32) {
        self.start_tilt(to, None);
    }

    /// Ease to straight down with north up, ready to hand over to the flat 2D map.
    pub fn tilt_to_flat(&mut self) {
        let turns = (self.cam.yaw / std::f32::consts::TAU).round();
        self.start_tilt(TOP_DOWN_PITCH, Some(turns * std::f32::consts::TAU));
    }

    fn start_tilt(&mut self, to: f32, to_yaw: Option<f32>) {
        let to = to.clamp(0.05, PITCH_LIMIT);
        let pivot = self.centre_pivot().unwrap_or_else(|| self.cam.eye() + self.cam.forward() * self.altitude().max(50.0));
        let dist = (pivot - self.cam.eye()).length().max(5.0);
        // the distance as it would be with the base lens: the lens narrows near top-down, the framing stays
        let base = dist * (fov_for(self.cam.pitch) * 0.5).tan() / (BASE_FOV * 0.5).tan();
        self.tilt = Some(Tilt { from: self.cam.pitch, to, t: 0.0, pivot, dist: base, from_yaw: self.cam.yaw, to_yaw: to_yaw.unwrap_or(self.cam.yaw) });
    }

    /// Start a 2D-to-3D switch: straight down over map point `at`, showing `height_m` of the map
    /// top to bottom (what the flat map showed), then ease out to pitch `to`. Without a frame the
    /// camera keeps its place and only starts from straight down.
    pub fn enter_from_top_down(&mut self, frame: Option<((f32, f32), f32)>, to: f32) {
        self.tilt = None;
        self.cam.yaw = 0.0;
        let (pivot, dist) = match frame {
            Some((at, h)) => (self.on_ground(at.0, at.1, 0.0), h * 0.5 / (fov_for(TOP_DOWN_PITCH) * 0.5).tan()),
            None => {
                let p = self.centre_pivot().unwrap_or(Vec3::new(self.ground.w * 0.5, 0.0, self.ground.h * 0.5));
                (p, (p - self.cam.eye()).length())
            }
        };
        self.cam.pitch = TOP_DOWN_PITCH;
        self.cam.aim(pivot, dist);
        self.tilt_to(to);
    }

    /// While straight down: the map point at the middle of the view and the map height (m) in
    /// view, for the flat map to continue from.
    pub fn flat_frame(&self) -> Option<((f32, f32), f32)> {
        let eye = self.cam.eye();
        let fwd = self.cam.forward();
        let p = match self.centre_pivot() {
            Some(p) => p,
            // the centre is past the map edge: meet the ground plane under the eye instead (#475)
            None if fwd.y < -1e-3 => eye + fwd * ((self.ground_under_eye() - eye.y) / fwd.y).max(5.0),
            None => return None,
        };
        let d = (p - eye).length();
        Some(((p.x, p.z), 2.0 * d * (fov_for(self.cam.pitch) * 0.5).tan()))
    }

    /// Whether a tween is running.
    pub fn tilting(&self) -> bool {
        self.tilt.is_some()
    }

    /// Set the screen rect and projection as `paint` would, without rendering (tests only).
    #[cfg(test)]
    pub fn frame_for_test(&mut self, rect: Rect) {
        self.rect = rect;
        let eye = self.cam.eye();
        let proj = Mat4::perspective_rh(self.fov(), rect.width() / rect.height(), 0.5, 20000.0);
        self.view_proj = proj * Mat4::look_at_rh(eye, eye + self.cam.forward(), Vec3::Y);
    }

    /// The lens opening (radians) for the current pitch.
    pub fn fov(&self) -> f32 {
        fov_for(self.cam.pitch)
    }

    /// The camera looks (or is easing to look) straight down.
    pub fn is_top_down(&self) -> bool {
        self.tilt.map_or(self.cam.pitch, |t| t.to) >= TOP_DOWN_PITCH - 0.05
    }

    /// Advance the tilt tween by `dt` seconds. True while it still runs.
    pub fn step_tilt(&mut self, dt: f32) -> bool {
        let Some(mut t) = self.tilt else { return false };
        t.t = (t.t + dt / TILT_SECS).min(1.0);
        let e = t.t * t.t * (3.0 - 2.0 * t.t);
        self.cam.pitch = t.from + (t.to - t.from) * e;
        self.cam.yaw = t.from_yaw + (t.to_yaw - t.from_yaw) * e;
        let dist = t.dist * (BASE_FOV * 0.5).tan() / (fov_for(self.cam.pitch) * 0.5).tan();
        self.cam.aim(t.pivot, dist);
        self.keep_in_bounds();
        self.tilt = (t.t < 1.0).then_some(t);
        self.tilt.is_some()
    }

    /// True when terrain lies between the eye and `p`: it cannot be seen, so it takes no click.
    pub fn occluded(&self, p: Vec3) -> bool {
        let eye = self.cam.eye();
        let d = p - eye;
        let len = d.length();
        if len < 1.0 {
            return false;
        }
        let dir = d / len;
        let step = self.ground.spacing().clamp(4.0, 25.0);
        let mut t = step;
        while t < len - 3.0 {
            let q = eye + dir * t;
            if q.y < self.ground.at(q.x, q.z) * self.exag - 1.0 {
                return true;
            }
            t += step;
        }
        false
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

    /// Lock or release the pointer. Locked, the cursor is hidden and mouse motion turns the view.
    pub fn set_lock(&mut self, ctx: &egui::Context, on: bool) {
        if self.locked == on {
            return;
        }
        self.locked = on;
        let grab = if !on {
            egui::CursorGrab::None
        } else if cfg!(any(target_os = "macos", target_os = "linux")) {
            egui::CursorGrab::Locked
        } else {
            egui::CursorGrab::Confined
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(grab));
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(!on));
    }

    /// Free-cam input over the 3D view (#138). The camera never follows the terrain:
    /// - WASD fly along the view direction (W goes where you look), A/D strafe, Q/E yaw, R/F pitch
    ///   (same limits as mouse look), Z/X zoom along the view, C locks the pointer, Shift 4x faster; speed grows with height above the ground.
    /// - Right or middle drag turns the view in place (mouse look).
    /// - Left drag slides the camera sideways/ahead at its height, like grabbing the map.
    /// - The wheel moves towards (or away from) the point under the pointer.
    /// `keys` is false while something else owns the keyboard (a text field, an open radial menu).
    /// Returns true while a movement key is held.
    pub fn input(&mut self, ui: &egui::Ui, resp: &Response, keys: bool, allow_pan: bool, pick_buildings: bool) -> bool {
        let alt = self.altitude();
        // the player taking the view over ends any running tilt
        if self.tilt.is_some() && (resp.dragged() || self.locked || ui.input(|i| i.key_down(egui::Key::R) || i.key_down(egui::Key::F))) {
            self.tilt = None;
        }
        if allow_pan && resp.dragged_by(egui::PointerButton::Primary) {
            let d = resp.drag_delta();
            let k = alt.max(20.0) / self.rect.height().max(1.0) * 1.6;
            self.cam.pos += (-self.cam.right() * d.x + self.cam.ahead() * d.y) * k;
        }
        if resp.dragged_by(egui::PointerButton::Secondary) || resp.dragged_by(egui::PointerButton::Middle) {
            let d = resp.drag_delta();
            self.cam.yaw -= d.x * 0.004;
            self.cam.pitch = (self.cam.pitch + d.y * 0.004).clamp(-PITCH_LIMIT, PITCH_LIMIT);
        }
        if self.locked {
            let d: egui::Vec2 = ui.input(|i| i.events.iter().map(|e| if let egui::Event::MouseMoved(v) = e { *v } else { egui::Vec2::ZERO }).fold(egui::Vec2::ZERO, |a, b| a + b));
            self.cam.yaw -= d.x * 0.003;
            self.cam.pitch = (self.cam.pitch + d.y * 0.003).clamp(-PITCH_LIMIT, PITCH_LIMIT);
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
            let (mut mv, mut fast, mut toggle) = (Vec3::ZERO, false, false);
            let (mut zoom, mut turn, mut tilt) = (0.0f32, 0.0f32, 0.0f32);
            ui.input(|i| {
                if i.modifiers.command || i.modifiers.alt {
                    return;
                }
                if i.key_down(egui::Key::W) { mv += fwd; }
                if i.key_down(egui::Key::S) { mv -= fwd; }
                if i.key_down(egui::Key::D) { mv += right; }
                if i.key_down(egui::Key::A) { mv -= right; }
                if i.key_down(egui::Key::Z) { zoom += 1.0; }
                if i.key_down(egui::Key::X) { zoom -= 1.0; }
                if i.key_down(egui::Key::Q) { turn += 1.0; }
                if i.key_down(egui::Key::E) { turn -= 1.0; }
                if i.key_down(egui::Key::R) { tilt -= 1.0; }
                if i.key_down(egui::Key::F) { tilt += 1.0; }
                toggle = i.key_pressed(egui::Key::C);
                fast = i.modifiers.shift;
            });
            if toggle {
                self.set_lock(ui.ctx(), !self.locked);
            }
            if turn != 0.0 || tilt != 0.0 {
                let k = dt * if fast { 4.0 } else { 1.0 };
                self.cam.yaw += turn * 1.2 * k;
                self.cam.pitch = (self.cam.pitch + tilt * 0.9 * k).clamp(-PITCH_LIMIT, PITCH_LIMIT);
                ui.ctx().request_repaint();
                fly = true;
            }
            mv += fwd * zoom;
            if mv != Vec3::ZERO {
                let speed = (alt * 0.9).clamp(12.0, 2500.0) * dt * if fast { 4.0 } else { 1.0 };
                self.cam.pos += mv.normalize_or_zero() * speed;
                ui.ctx().request_repaint();
                fly = true;
            }
        }
        self.keep_in_bounds();
        self.hover_surface = resp.hover_pos().and_then(|p| self.pick_surface(p, pick_buildings));
        self.hover = self.hover_surface.map(|(x, y, _)| (x, y));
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
        let proj = Mat4::perspective_rh(self.fov(), rect.width().max(1.0) / rect.height().max(1.0), near, far);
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
                Some((img, _)) => upload_image(rs, "overlay", img, true),
                None => blank(rs),
            };
            gpu.rebind(rs);
            self.overlay_key = okey;
        }
        let hkey = scene.heat.map(|h| h.3);
        if hkey != self.heat_key {
            if let Some((px, w, h, _, _, lut)) = scene.heat {
                if px.len() >= w * h && w > 0 && h > 0 && lut.len() >= 256 * 4 {
                    let same = gpu.heat.width() == w as u32 && gpu.heat.height() == h as u32 && gpu.heat.format() == wgpu::TextureFormat::R8Unorm;
                    if !same {
                        gpu.heat = make_tex(rs, "heat", w as u32, h as u32, 1, wgpu::TextureFormat::R8Unorm);
                        gpu.rebind(rs);
                    }
                    write_level(rs, &gpu.heat, 0, w as u32, h as u32, &px[..w * h]);
                    write_level(rs, &gpu.lut, 0, 256, 1, &lut[..256 * 4]);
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
            sun: [-0.45, 0.75, 0.35, self.contrast],
            fog: [0.55, 0.62, 0.70, self.brightness],
            map: [self.ground.w, self.ground.h, heat_ext.0, heat_ext.1],
            flags: [(scene.minimap.is_some() || self.ground_tex.is_some()) as u32 as f32, scene.overlay.is_some() as u32 as f32, scene.heat.is_some() as u32 as f32, scene.grid as u32 as f32],
            expo: scene.exposure.map(|e| e.4).unwrap_or([0.0; 4]),
            cont: scene.contours.map_or([1.0, 0.0, 0.0, scene.fx as u32 as f32], |c| [c.step.max(0.01), 1.0, self.ground.base, scene.fx as u32 as f32]),
            cont_col: scene.contours.map_or([0.0; 4], |c| [c.rgb[0] as f32 / 255.0, c.rgb[1] as f32 / 255.0, c.rgb[2] as f32 / 255.0, 1.0]),
        };
        rs.queue.write_buffer(&gpu.ubuf, 0, bytemuck::bytes_of(&u));
        if self.scenery_new {
            gpu.scenery = self.scenery.as_ref().map(|b| SceneryGpu::new(rs, b));
            self.scenery_new = false;
        }
        gpu.ensure_target(rs, size);
        let t = gpu.target.as_ref().unwrap();
        // the terrain patches this view needs, finer near the camera
        let patches = self.ground.patches(eye, &self.view_proj, self.exag);
        let patch_buf = (!patches.is_empty()).then(|| {
            rs.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("view3d patches"), contents: bytemuck::cast_slice(&patches), usage: wgpu::BufferUsages::VERTEX })
        });
        // rebuilt every frame: flag states and colours change
        let zbuf = (!scene.zones.is_empty()).then(|| {
            rs.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("view3d zones"), contents: bytemuck::cast_slice(scene.zones), usage: wgpu::BufferUsages::VERTEX })
        });
        let unit_batches: Vec<(usize, wgpu::Buffer, u32)> = if scene.units.is_empty() {
            Vec::new()
        } else {
            let base = crate::scshapes::UnitModel::ALL.len();
            let mut by_model: Vec<Vec<Inst>> = (0..gpu.unit_meshes.len()).map(|_| Vec::new()).collect();
            for u in scene.units {
                let g = self.ground.at(u.x, u.y);
                let (sn, c) = u.heading.sin_cos();
                let s = u.scale;
                let y0 = g + u.elev;
                let idx = match u.deployable {
                    Some(d) => squadprob_core::session::DeployableKind::ALL
                        .iter()
                        .position(|&k| k == d)
                        .map_or(u.model as usize, |p| base + p),
                    None => u.model as usize,
                };
                by_model[idx].push(Inst {
                    rows: [
                        [s * c, 0.0, -s * sn, u.x],
                        [0.0, s, 0.0, y0],
                        [s * sn, 0.0, s * c, u.y],
                    ],
                    anchor: g,
                    tint: u.tint,
                });
            }
            by_model
                .into_iter()
                .enumerate()
                .filter(|(_, insts)| !insts.is_empty())
                .map(|(idx, insts)| {
                    let ibuf = rs.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("view3d unit inst"),
                        contents: bytemuck::cast_slice(&insts),
                        usage: wgpu::BufferUsages::VERTEX,
                    });
                    (idx, ibuf, insts.len() as u32)
                })
                .collect()
        };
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
            if let Some(pb) = &patch_buf {
                pass.set_vertex_buffer(0, gpu.patch.slice(..));
                pass.set_vertex_buffer(1, pb.slice(..));
                pass.set_index_buffer(gpu.patch_idx.slice(..), wgpu::IndexFormat::Uint16);
                pass.draw_indexed(0..gpu.n_patch_idx, 0, 0..patches.len() as u32);
            }
            pass.set_pipeline(&gpu.wall_pipe);
            pass.set_vertex_buffer(0, gpu.walls.slice(..));
            pass.draw(0..gpu.n_walls, 0..1);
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
            if !unit_batches.is_empty() {
                pass.set_pipeline(&gpu.inst_pipe);
                for (idx, ibuf, n_inst) in &unit_batches {
                    let (vbuf, n_verts) = &gpu.unit_meshes[*idx];
                    pass.set_vertex_buffer(0, vbuf.slice(..));
                    pass.set_vertex_buffer(1, ibuf.slice(..));
                    pass.draw(0..*n_verts, 0..*n_inst);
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

struct Pipelines {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    wall_pipe: wgpu::RenderPipeline,
    sky: wgpu::RenderPipeline,
    solid_pipe: wgpu::RenderPipeline,
    zone_pipe: wgpu::RenderPipeline,
    inst_pipe: wgpu::RenderPipeline,
}

fn bind_group_layout_entries() -> [wgpu::BindGroupLayoutEntry; 9] {
    let tex_entry = |b: u32| wgpu::BindGroupLayoutEntry {
        binding: b,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
        count: None,
    };
    [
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
        // terrain heights, read per vertex (patches) and per fragment (contours, terrain shadows/AO, contact shadows)
        wgpu::BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        },
        tex_entry(7),
        tex_entry(8),
    ]
}

fn build_pipelines(dev: &wgpu::Device) -> Pipelines {
    let shader = dev.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("view3d"),
        source: wgpu::ShaderSource::Wgsl(include_str!("view3d.wgsl").into()),
    });
    let entries = bind_group_layout_entries();
    let layout = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("view3d"), entries: &entries });
    let pl = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("view3d"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
    let ms = wgpu::MultisampleState { count: SAMPLES, mask: !0, alpha_to_coverage_enabled: false };
    let target = [Some(wgpu::ColorTargetState { format: COLOR_FMT, blend: None, write_mask: wgpu::ColorWrites::ALL })];
    let depth = || {
        Some(wgpu::DepthStencilState {
            format: DEPTH_FMT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: Default::default(),
            bias: Default::default(),
        })
    };
    let ground_pipe = |label: &str, entry: &str, buffers: &[Option<wgpu::VertexBufferLayout>]| {
        dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some(entry), compilation_options: Default::default(), buffers },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: depth(),
            multisample: ms,
            fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fs_terrain"), compilation_options: Default::default(), targets: &target }),
            multiview_mask: None,
            cache: None,
        })
    };
    let pipeline = ground_pipe(
        "view3d terrain",
        "vs_patch",
        &[
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<PatchVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Uint8x4],
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Patch>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![1 => Uint32x3, 2 => Float32],
            }),
        ],
    );
    let wall_pipe = ground_pipe(
        "view3d walls",
        "vs_wall",
        &[Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<WallVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        })],
    );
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
    Pipelines { layout, pipeline, wall_pipe, sky, solid_pipe, zone_pipe, inst_pipe }
}

impl Gpu {
    fn new(rs: &RenderState, ground: &Ground, minimap: Option<&egui::ColorImage>) -> Gpu {
        let dev = &rs.device;
        let Pipelines { layout, pipeline, wall_pipe, sky, solid_pipe, zone_pipe, inst_pipe } = build_pipelines(dev);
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
        let buf = |label: &str, data: &[u8], usage: wgpu::BufferUsages| dev.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: data, usage });
        let wall_verts = ground.walls();
        let walls = buf("view3d walls", bytemuck::cast_slice(&wall_verts), wgpu::BufferUsages::VERTEX);
        let (pv, pi) = crate::terrain3d::patch_mesh();
        let patch = buf("view3d patch", bytemuck::cast_slice(&pv), wgpu::BufferUsages::VERTEX);
        let patch_idx = buf("view3d patch idx", bytemuck::cast_slice(&pi), wgpu::BufferUsages::INDEX);
        let (gw, gh) = ground.size();
        let heights = make_tex(rs, "heights", gw as u32, gh as u32, 1, wgpu::TextureFormat::R32Float);
        write_level(rs, &heights, 0, gw as u32, gh as u32, bytemuck::cast_slice(ground.heights()));
        let mips = ground.normal_mips();
        let normals = make_tex(rs, "normals", gw as u32, gh as u32, mips.len() as u32, wgpu::TextureFormat::Rg8Snorm);
        for (l, (w, h, px)) in mips.iter().enumerate() {
            write_level(rs, &normals, l as u32, *w as u32, *h as u32, bytemuck::cast_slice(px));
        }
        let base = match minimap {
            Some(img) => upload_image(rs, "minimap", img, false),
            None => blank(rs),
        };
        let overlay = blank(rs);
        let heat = blank(rs);
        let lut = make_tex(rs, "heat palette", 256, 1, 1, wgpu::TextureFormat::Rgba8UnormSrgb);
        write_level(rs, &lut, 0, 256, 1, &[0u8; 256 * 4]);
        let expo = blank(rs);
        let bind = make_bind(rs, &layout, &sampler, &ubuf, &base, &overlay, &heat, &lut, &expo, &heights, &normals);
        let unit_meshes = crate::scshapes::UnitModel::ALL
            .iter()
            .map(|&m| crate::scshapes::unit_mesh(m))
            .chain(squadprob_core::session::DeployableKind::ALL.iter().map(|&k| crate::scshapes::deployable_mesh(k)))
            .map(|geo| {
                let verts: Vec<IVertex> = geo.pos.into_iter().zip(geo.col).map(|(pos, color)| IVertex { pos, color }).collect();
                let n = verts.len() as u32;
                let vbuf = buf("unit mesh", bytemuck::cast_slice(&verts), wgpu::BufferUsages::VERTEX);
                (vbuf, n)
            })
            .collect();
        Gpu { pipeline, sky, layout, sampler, ubuf, walls, n_walls: wall_verts.len() as u32, wall_pipe, patch, patch_idx, n_patch_idx: pi.len() as u32, heights, normals, base, overlay, heat, lut, expo, bind, target: None, rs: rs.clone(), solid_pipe, zone_pipe, inst_pipe, scenery: None, unit_meshes }
    }

    fn rebind(&mut self, rs: &RenderState) {
        self.bind = make_bind(rs, &self.layout, &self.sampler, &self.ubuf, &self.base, &self.overlay, &self.heat, &self.lut, &self.expo, &self.heights, &self.normals);
    }

    fn ensure_target(&mut self, rs: &RenderState, size: [u32; 2]) {
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let dev = &rs.device;
        let mk = |label, format, samples, usage, view_formats: &[wgpu::TextureFormat]| {
            dev.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats,
            })
        };
        let msaa = mk("view3d msaa", COLOR_FMT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT, &[]).create_view(&Default::default());
        let out = mk("view3d out", COLOR_FMT, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING, &[SHOWN_FMT]);
        let resolve = out.create_view(&Default::default());
        let shown = out.create_view(&wgpu::TextureViewDescriptor { format: Some(SHOWN_FMT), usage: Some(wgpu::TextureUsages::TEXTURE_BINDING), ..Default::default() });
        let depth = mk("view3d depth", DEPTH_FMT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT, &[]).create_view(&Default::default());
        let mut r = rs.renderer.write();
        let id = match self.target.take() {
            Some(old) => {
                r.update_egui_texture_from_wgpu_texture(dev, &shown, wgpu::FilterMode::Linear, old.id);
                old.id
            }
            None => r.register_native_texture(dev, &shown, wgpu::FilterMode::Linear),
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

#[allow(clippy::too_many_arguments)]
fn make_bind(rs: &RenderState, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, ubuf: &wgpu::Buffer, base: &wgpu::Texture, overlay: &wgpu::Texture, heat: &wgpu::Texture, lut: &wgpu::Texture, expo: &wgpu::Texture, heights: &wgpu::Texture, normals: &wgpu::Texture) -> wgpu::BindGroup {
    let (b, o, h) = (base.create_view(&Default::default()), overlay.create_view(&Default::default()), heat.create_view(&Default::default()));
    let e = expo.create_view(&Default::default());
    let l = lut.create_view(&Default::default());
    let (hv, nv) = (heights.create_view(&Default::default()), normals.create_view(&Default::default()));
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
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&hv) },
            wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&nv) },
            wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&l) },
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
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(data.len() as u32 / h), rows_per_image: Some(h) },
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

/// Shell path from `a` to `b` (map x, y, ground height in m) for weapon `w`, muzzle speed `v` and
/// barrel elevation `mils`, including the weapon's braking: points along the arc as
/// (x, y, height), and the time of flight in seconds.
pub fn trajectory(a: (f32, f32, f32), b: (f32, f32, f32), w: &squadprob_core::mortar::Weapon, v: f32, mils: f32, n: usize) -> (Vec<(f32, f32, f32)>, f32) {
    let theta = mils / squadprob_core::mortar::MILS_PER_RAD;
    let d = (b.0 - a.0).hypot(b.1 - a.1);
    let tof = squadprob_core::mortar::flight_at(w, v, theta, d).map_or(0.0, |p| p.1);
    let pts = (0..=n)
        .map(|k| {
            let f = k as f32 / n as f32;
            let h = squadprob_core::mortar::flight_at(w, v, theta, d * f).map_or(0.0, |p| p.0);
            (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f, a.2 + h)
        })
        .collect();
    (pts, tof)
}

fn build_solid_chunks(b: &Built) -> Vec<SolidChunk> {
    const CHUNK_TRIS: usize = 64;
    let n_tris = b.solid_idx.len() / 3;
    let mut out = Vec::with_capacity(n_tris.div_ceil(CHUNK_TRIS));
    for start in (0..n_tris).step_by(CHUNK_TRIS) {
        let end = (start + CHUNK_TRIS).min(n_tris);
        let (mut lx, mut lz) = (f32::MAX, f32::MAX);
        let (mut hx, mut hz) = (f32::MIN, f32::MIN);
        let (mut min_y, mut max_y) = (f32::MAX, f32::MIN);
        let (mut min_a, mut max_a) = (f32::MAX, f32::MIN);
        for tri in start..end {
            for k in 0..3 {
                let v = &b.solid[b.solid_idx[tri * 3 + k] as usize];
                lx = lx.min(v.pos[0]);
                hx = hx.max(v.pos[0]);
                lz = lz.min(v.pos[2]);
                hz = hz.max(v.pos[2]);
                min_y = min_y.min(v.pos[1]);
                max_y = max_y.max(v.pos[1]);
                min_a = min_a.min(v.anchor);
                max_a = max_a.max(v.anchor);
            }
        }
        out.push(SolidChunk { tri_start: start, tri_end: end, lo_xz: [lx, lz], hi_xz: [hx, hz], min_y, max_y, min_a, max_a });
    }
    out
}

fn ray_aabb(orig: Vec3, inv_dir: Vec3, lo: Vec3, hi: Vec3, max_t: f32) -> bool {
    let t1 = (lo.x - orig.x) * inv_dir.x;
    let t2 = (hi.x - orig.x) * inv_dir.x;
    let t3 = (lo.y - orig.y) * inv_dir.y;
    let t4 = (hi.y - orig.y) * inv_dir.y;
    let t5 = (lo.z - orig.z) * inv_dir.z;
    let t6 = (hi.z - orig.z) * inv_dir.z;
    let tmin = t1.min(t2).max(t3.min(t4)).max(t5.min(t6));
    let tmax = t1.max(t2).min(t3.max(t4)).min(t5.max(t6));
    tmax >= 0.0 && tmin <= tmax && tmin <= max_t
}

/// Two-sided Möller–Trumbore ray-triangle intersection, returning ray distance `t > 0`.
fn ray_tri(orig: Vec3, dir: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-7 {
        return None;
    }
    let inv = 1.0 / det;
    let s = orig - a;
    let u = inv * s.dot(p);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = inv * dir.dot(q);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = inv * e2.dot(q);
    (t > 1e-4).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilt_eases_between_top_down_and_angled_about_a_fixed_point() {
        let mut v = View3d::new(1000.0, 1000.0, None);
        v.enter_from_top_down(None, ANGLED_PITCH);
        assert!((v.cam.pitch - TOP_DOWN_PITCH).abs() < 1e-4);
        let before = v.cam.pos + v.cam.forward() * (v.cam.pos.y.abs() / v.cam.forward().y.abs().max(1e-3));
        let mut last = v.cam.pitch;
        while v.step_tilt(0.05) {
            assert!(v.cam.pitch <= last + 1e-5);
            last = v.cam.pitch;
        }
        assert!((v.cam.pitch - ANGLED_PITCH).abs() < 1e-4);
        assert!(!v.is_top_down());
        let after = v.cam.pos + v.cam.forward() * (v.cam.pos.y / -v.cam.forward().y);
        assert!(before.distance(after) < 5.0, "centre moved {before:?} -> {after:?}");
        v.tilt_to(TOP_DOWN_PITCH);
        assert!(v.is_top_down());
    }

    #[test]
    fn flat_map_and_top_down_camera_share_a_frame() {
        let mut v = View3d::new(1000.0, 1000.0, None);
        v.enter_from_top_down(Some(((300.0, 400.0), 600.0)), ANGLED_PITCH);
        let (c, h) = v.flat_frame().unwrap();
        assert!((c.0 - 300.0).abs() < 1.0 && (c.1 - 400.0).abs() < 1.0 && (h - 600.0).abs() < 2.0, "{c:?} {h}");
        // easing out and back keeps the same frame, so the hand-over to 2D does not jump
        while v.step_tilt(0.05) {}
        v.tilt_to_flat();
        while v.step_tilt(0.05) {}
        assert!(v.is_top_down() && v.cam.yaw.abs() < 1e-3);
        let (c, h) = v.flat_frame().unwrap();
        assert!((c.0 - 300.0).abs() < 2.0 && (c.1 - 400.0).abs() < 2.0 && (h - 600.0).abs() < 6.0, "{c:?} {h}");
        // the lens narrows near top-down
        assert!(v.fov() < 25f32.to_radians());
    }

    #[test]
    fn flat_frame_survives_a_camera_panned_past_the_map_edge() {
        let mut v = View3d::new(1000.0, 1000.0, None);
        v.cam = Camera { pos: Vec3::new(1300.0, 200.0, 500.0), yaw: 0.0, pitch: 0.6 };
        assert!(v.centre_pivot().is_none());
        v.tilt_to_flat();
        while v.step_tilt(0.05) {}
        assert!(v.cam.pos.x > 1000.0);
        let (c, h) = v.flat_frame().expect("flat frame off-map");
        assert!(v.is_top_down());
        // TOP_DOWN_PITCH is a hair short of vertical, so the centre sits a little ahead of the eye
        assert!((c.0 - v.cam.pos.x).abs() < 2.0 && (c.1 - v.cam.pos.z).abs() < 20.0, "{c:?} {:?}", v.cam.pos);
        assert!(h > 0.0);
    }

    #[test]
    fn terrain_hides_points_behind_it() {
        let mut v = View3d::new(1000.0, 1000.0, None);
        v.cam = Camera { pos: Vec3::new(500.0, 100.0, 900.0), yaw: 0.0, pitch: 0.3 };
        assert!(!v.occluded(Vec3::new(500.0, 20.0, 500.0)));
        assert!(v.occluded(Vec3::new(500.0, -50.0, 500.0)));
    }

    #[test]
    fn trajectory_lands_on_target() {
        let a = (0.0, 0.0, 0.0);
        let b = (800.0, 0.0, 20.0);
        let v = 110.0;
        let m = squadprob_core::mortar::elevation_mils(v, 800.0, 20.0).unwrap();
        let w = squadprob_core::mortar::weapon("Mortar");
        let (pts, tof) = trajectory(a, b, &w, v, m, 64);
        let last = pts.last().unwrap();
        assert!((last.2 - 20.0).abs() < 0.5, "lands at {}", last.2);
        assert!(tof > 10.0 && tof < 30.0);
        let apex = pts.iter().map(|p| p.2).fold(f32::MIN, f32::max);
        assert!(apex > 200.0);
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

    #[test]
    fn pick_surface_hits_elevated_building_roof() {
        let mut v = View3d::new(1000.0, 1000.0, None);
        v.rect = Rect::from_min_size(Pos2::ZERO, egui::Vec2::new(800.0, 600.0));
        v.cam = Camera { pos: Vec3::new(500.0, 40.0, 560.0), yaw: 0.0, pitch: 0.4 };
        let proj = Mat4::perspective_rh(50f32.to_radians(), 800.0 / 600.0, 0.5, 2000.0);
        let view = Mat4::look_at_rh(v.cam.eye(), v.cam.eye() + v.cam.forward(), Vec3::Y);
        v.view_proj = proj * view;

        // Place a 20x20 m flat roof at height 15 m centred on (500, 500)
        let mut built = Built {
            solid: vec![
                SVertex { pos: [490.0, 15.0, 490.0], anchor: 0.0, color: [200, 200, 200, 255] },
                SVertex { pos: [510.0, 15.0, 490.0], anchor: 0.0, color: [200, 200, 200, 255] },
                SVertex { pos: [510.0, 15.0, 510.0], anchor: 0.0, color: [200, 200, 200, 255] },
                SVertex { pos: [490.0, 15.0, 510.0], anchor: 0.0, color: [200, 200, 200, 255] },
            ],
            solid_idx: vec![0, 1, 2, 0, 2, 3],
            groups: Vec::new(),
            buildings: 1,
            trees: 0,
            ground: None,
            texture: None,
            plan: Default::default(),
            note: None,
        };
        let _ = &mut built;
        v.set_scenery(built);

        let roof_screen = v.project(Vec3::new(500.0, 15.0, 500.0)).unwrap();
        let (x, y, elev) = v.pick_surface(roof_screen, true).unwrap();
        assert!((x - 500.0).abs() < 0.5 && (y - 500.0).abs() < 0.5, "got ({x}, {y})");
        assert!((elev - 15.0).abs() < 0.5, "expected ~15 m roof, got {elev}");

        // Without buildings, it falls through to bare ground (elev == 0).
        let (_, _, ground_elev) = v.pick_surface(roof_screen, false).unwrap();
        assert_eq!(ground_elev, 0.0);
    }
}

#[cfg(test)]
mod shader_tests {
    use super::*;

    /// Every entry point's global bindings in `view3d.wgsl` must exist in the Rust bind group layout
    /// with visibility covering that shader stage (#468). Runs without a GPU.
    #[test]
    fn view3d_wgsl_validates_and_matches_layout() {
        let module = naga::front::wgsl::parse_str(include_str!("view3d.wgsl")).expect("wgsl parses");
        let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).expect("wgsl validates");
        let entries = bind_group_layout_entries();
        for (idx, ep) in module.entry_points.iter().enumerate() {
            let need = match ep.stage {
                naga::ShaderStage::Vertex => wgpu::ShaderStages::VERTEX,
                naga::ShaderStage::Fragment => wgpu::ShaderStages::FRAGMENT,
                _ => continue,
            };
            let ep_info = info.get_entry_point(idx);
            for (handle, gv) in module.global_variables.iter() {
                if ep_info[handle].is_empty() {
                    continue;
                }
                let Some(rb) = &gv.binding else { continue };
                assert_eq!(rb.group, 0, "{} uses unexpected group {}", ep.name, rb.group);
                let layout_entry = entries.iter().find(|e| e.binding == rb.binding).unwrap_or_else(|| panic!("{} uses binding {} missing from layout", ep.name, rb.binding));
                assert!(
                    layout_entry.visibility.contains(need),
                    "entry {} ({:?}) uses binding {} ({:?}), but layout visibility is {:?}",
                    ep.name,
                    ep.stage,
                    rb.binding,
                    gv.name,
                    layout_entry.visibility,
                );
            }
        }
    }

    /// Block on a single wgpu future in tests without pulling in an async runtime.
    fn block_on<F: std::future::Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        loop {
            match fut.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(v) => return v,
                std::task::Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    /// Build all 3D render pipelines on a real wgpu device when an adapter is available (including
    /// Mesa llvmpipe on Linux), catching any layout, vertex-format or shader compilation errors (#468).
    #[test]
    fn view3d_pipelines_build_on_wgpu() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        })) else {
            return;
        };
        let Ok((dev, queue)) = block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())) else {
            return;
        };
        let pipes = build_pipelines(&dev);
        // also exercise bind-group creation and a full render pass with all 3D pipelines
        let g = Ground::new(1000.0, 1000.0, None);
        let mk = |label: &str, w: u32, h: u32, fmt: wgpu::TextureFormat| {
            dev.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: fmt,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let sampler = dev.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let ubuf = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("u"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let base = mk("base", 1, 1, wgpu::TextureFormat::Rgba8UnormSrgb);
        let overlay = mk("overlay", 1, 1, wgpu::TextureFormat::Rgba8UnormSrgb);
        let heat = mk("heat", 2, 2, wgpu::TextureFormat::R8Unorm);
        let lut = mk("lut", 256, 1, wgpu::TextureFormat::Rgba8UnormSrgb);
        let expo = mk("expo", 1, 1, wgpu::TextureFormat::Rgba8UnormSrgb);
        let (gw, gh) = g.size();
        let heights = mk("heights", gw as u32, gh as u32, wgpu::TextureFormat::R32Float);
        let normals = mk("normals", gw as u32, gh as u32, wgpu::TextureFormat::Rg8Snorm);
        let (bv, ov, hv, lv, ev, htv, nv) = (
            base.create_view(&Default::default()),
            overlay.create_view(&Default::default()),
            heat.create_view(&Default::default()),
            lut.create_view(&Default::default()),
            expo.create_view(&Default::default()),
            heights.create_view(&Default::default()),
            normals.create_view(&Default::default()),
        );
        let bind = dev.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("view3d"),
            layout: &pipes.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&bv) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&ov) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&hv) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&ev) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&htv) },
                wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&nv) },
                wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&lv) },
            ],
        });
        let msaa = dev.create_texture(&wgpu::TextureDescriptor {
            label: Some("msaa"),
            size: wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FMT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        }).create_view(&Default::default());
        let out = dev.create_texture(&wgpu::TextureDescriptor {
            label: Some("out"),
            size: wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FMT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[SHOWN_FMT],
        });
        let resolve = out.create_view(&Default::default());
        let depth = dev.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d { width: 32, height: 32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FMT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        }).create_view(&Default::default());
        let u = Uniforms {
            view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            cam: [500.0, 200.0, 500.0, 1.0],
            sun: [-0.45, 0.75, 0.35, 1.0],
            fog: [0.55, 0.62, 0.70, 1.0],
            map: [1000.0, 1000.0, 1000.0, 1000.0],
            flags: [1.0, 0.0, 1.0, 1.0],
            expo: [0.0; 4],
            cont: [10.0, 1.0, 0.0, 1.0],
            cont_col: [0.2, 0.2, 0.2, 1.0],
        };
        queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&u));
        let (pv, pi) = crate::terrain3d::patch_mesh();
        let patch = dev.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&pv), usage: wgpu::BufferUsages::VERTEX });
        let patch_idx = dev.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&pi), usage: wgpu::BufferUsages::INDEX });
        let patches = [Patch { x: 0, y: 0, step: 1, drop: 1.0 }];
        let pbuf = dev.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&patches), usage: wgpu::BufferUsages::VERTEX });
        let walls = g.walls();
        let wbuf = dev.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&walls), usage: wgpu::BufferUsages::VERTEX });
        let mut enc = dev.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("view3d test"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &msaa,
                    depth_slice: None,
                    resolve_target: Some(&resolve),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &bind, &[]);
            pass.set_pipeline(&pipes.sky);
            pass.draw(0..3, 0..1);
            pass.set_pipeline(&pipes.pipeline);
            pass.set_vertex_buffer(0, patch.slice(..));
            pass.set_vertex_buffer(1, pbuf.slice(..));
            pass.set_index_buffer(patch_idx.slice(..), wgpu::IndexFormat::Uint16);
            pass.draw_indexed(0..pi.len() as u32, 0, 0..1);
            pass.set_pipeline(&pipes.wall_pipe);
            pass.set_vertex_buffer(0, wbuf.slice(..));
            pass.draw(0..walls.len() as u32, 0..1);
        }
        queue.submit([enc.finish()]);
        let _ = dev.poll(wgpu::PollType::wait_indefinitely());
    }
}
