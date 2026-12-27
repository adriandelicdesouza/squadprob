//! The 2D Live map's heat and contour lines on the GPU (#444). One `egui_wgpu::Callback` draws a
//! full-screen pass over the map rect: the heat grid (one byte per cell) goes through a 256-colour palette
//! and the contour lines come from the heights with `fwidth`. Panning and zooming only change a uniform;
//! the grids are uploaded again only when the heat or the heights change. Used when the app has a GPU;
//! without one (headless tests, the Scenario Builder) the CPU/egui drawing in `topomap.rs` stays.

use eframe::egui_wgpu::{self, CallbackResources, ScreenDescriptor};
use eframe::wgpu;
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    view: [f32; 4],
    rect: [f32; 4],
    map: [f32; 4],
    flags: [f32; 4],
    cont_col: [f32; 4],
}

/// The heat as a scalar grid with its palette; `rev` changes with the content.
#[derive(Clone)]
pub struct HeatGrid {
    pub scalar: Arc<Vec<u8>>,
    pub lut: Arc<Vec<u8>>,
    pub w: usize,
    pub h: usize,
    pub rev: u64,
    /// Extent of the grid on the map (m).
    pub ext: (f32, f32),
}

/// Ground heights (m, row by row) shared with the callback, with a revision from `next_rev` that says when they are new.
pub type Heights = (Arc<Vec<f32>>, usize, usize, u64);

/// A process-wide, never-zero revision. The callback resources outlive a match, so revisions must not repeat
/// across `Live` instances (and a freed `Arc`'s address can be reused, so pointers do not do) (#474).
pub fn next_rev() -> u64 {
    static REV: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    REV.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// What one frame of the 2D map's heat and contours needs.
pub struct Map2d {
    pub heat: Option<HeatGrid>,
    /// Contour lines: the heights and the line colour; none when switched off.
    pub contours: Option<(Heights, [u8; 3])>,
    pub map: (f32, f32),
    /// The map point in the middle of the rect, and screen points per metre.
    pub center: (f32, f32),
    pub zoom: f32,
    pub rect_center: (f32, f32),
    pub srgb: bool,
    pub format: wgpu::TextureFormat,
}

struct Resources {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    ubuf: wgpu::Buffer,
    format: wgpu::TextureFormat,
    heat: wgpu::Texture,
    lut: wgpu::Texture,
    heights: wgpu::Texture,
    heat_rev: Option<u64>,
    heights_rev: Option<u64>,
    step: f32,
    bind: wgpu::BindGroup,
}

/// The contour step for some heights, from the span of most of them (as the 2D lines choose it).
pub fn contour_step_of(heights: &[f32]) -> f32 {
    let mut v: Vec<f32> = heights.iter().step_by(7).copied().filter(|v| v.is_finite()).collect();
    if v.len() < 2 {
        return 1.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let (lo, hi) = (v[(v.len() - 1) / 100], v[(v.len() - 1) * 99 / 100]);
    squadprob_core::topo::contour_step(hi.max(lo + 1.0) - lo)
}

fn tex(dev: &wgpu::Device, label: &str, w: u32, h: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
    dev.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn write(queue: &wgpu::Queue, t: &wgpu::Texture, w: u32, h: u32, data: &[u8]) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(data.len() as u32 / h), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

fn bind_group_layout_entries() -> [wgpu::BindGroupLayoutEntry; 5] {
    let tex_entry = |b: u32, filterable: bool| wgpu::BindGroupLayoutEntry {
        binding: b,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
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
        tex_entry(2, true),
        tex_entry(3, true),
        tex_entry(4, false),
    ]
}

impl Resources {
    fn new(dev: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Resources {
        let shader = dev.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("map2d"), source: wgpu::ShaderSource::Wgsl(include_str!("map2d.wgsl").into()) });
        let entries = bind_group_layout_entries();
        let layout = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("map2d"), entries: &entries });
        let pl = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("map2d"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        // premultiplied output over what egui has drawn
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        };
        let pipeline = dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("map2d"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = dev.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("map2d"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let ubuf = dev.create_buffer(&wgpu::BufferDescriptor { label: Some("map2d"), size: std::mem::size_of::<Uniforms>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let heat = tex(dev, "map2d heat", 1, 1, wgpu::TextureFormat::R8Unorm);
        write(queue, &heat, 1, 1, &[0]);
        let lut = tex(dev, "map2d palette", 256, 1, lut_format(format));
        write(queue, &lut, 256, 1, &[0u8; 256 * 4]);
        let heights = tex(dev, "map2d heights", 2, 2, wgpu::TextureFormat::R32Float);
        write(queue, &heights, 2, 2, bytemuck::cast_slice(&[0.0f32; 4]));
        let bind = Self::bind(dev, &layout, &sampler, &ubuf, &heat, &lut, &heights);
        Resources { pipeline, layout, sampler, ubuf, format, heat, lut, heights, heat_rev: None, heights_rev: None, step: 1.0, bind }
    }

    fn bind(dev: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, ubuf: &wgpu::Buffer, heat: &wgpu::Texture, lut: &wgpu::Texture, heights: &wgpu::Texture) -> wgpu::BindGroup {
        let (h, l, g) = (heat.create_view(&Default::default()), lut.create_view(&Default::default()), heights.create_view(&Default::default()));
        dev.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("map2d"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&h) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&l) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&g) },
            ],
        })
    }
}

/// The palette is plain gamma-space colour, so an sRGB target needs it decoded on read.
fn lut_format(target: wgpu::TextureFormat) -> wgpu::TextureFormat {
    if target.is_srgb() {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    }
}

impl egui_wgpu::CallbackTrait for Map2d {
    fn prepare(&self, dev: &wgpu::Device, queue: &wgpu::Queue, screen: &ScreenDescriptor, _enc: &mut wgpu::CommandEncoder, res: &mut CallbackResources) -> Vec<wgpu::CommandBuffer> {
        if res.get::<Resources>().is_none_or(|r| r.format != self.format) {
            res.insert(Resources::new(dev, queue, self.format));
        }
        let r = res.get_mut::<Resources>().unwrap();
        let mut rebind = false;
        if let Some(h) = &self.heat {
            if r.heat_rev != Some(h.rev) && h.w > 0 && h.h > 0 && h.scalar.len() >= h.w * h.h && h.lut.len() >= 256 * 4 {
                if r.heat.width() != h.w as u32 || r.heat.height() != h.h as u32 {
                    r.heat = tex(dev, "map2d heat", h.w as u32, h.h as u32, wgpu::TextureFormat::R8Unorm);
                    rebind = true;
                }
                write(queue, &r.heat, h.w as u32, h.h as u32, &h.scalar[..h.w * h.h]);
                write(queue, &r.lut, 256, 1, &h.lut[..256 * 4]);
                r.heat_rev = Some(h.rev);
            }
        }
        if let Some(((hs, w, h, rev), _)) = &self.contours {
            if r.heights_rev != Some(*rev) && *w >= 2 && *h >= 2 && hs.len() >= w * h {
                r.heights = tex(dev, "map2d heights", *w as u32, *h as u32, wgpu::TextureFormat::R32Float);
                write(queue, &r.heights, *w as u32, *h as u32, bytemuck::cast_slice(&hs[..w * h]));
                r.step = contour_step_of(&hs[..w * h]);
                r.heights_rev = Some(*rev);
                rebind = true;
            }
        }
        if rebind {
            r.bind = Resources::bind(dev, &r.layout, &r.sampler, &r.ubuf, &r.heat, &r.lut, &r.heights);
        }
        let ppp = screen.pixels_per_point;
        let ext = self.heat.as_ref().map_or((1.0, 1.0), |h| h.ext);
        let rgb = self.contours.as_ref().map_or([0.0; 3], |c| c.1.map(|v| v as f32 / 255.0));
        let has_c = self.contours.is_some() && r.heights_rev.is_some();
        let u = Uniforms {
            view: [self.center.0, self.center.1, self.zoom * ppp, self.srgb as u32 as f32],
            rect: [self.rect_center.0 * ppp, self.rect_center.1 * ppp, ppp, 0.0],
            map: [self.map.0, self.map.1, ext.0, ext.1],
            flags: [(self.heat.is_some() && r.heat_rev.is_some()) as u32 as f32, has_c as u32 as f32, r.step, 0.0],
            cont_col: [rgb[0], rgb[1], rgb[2], 1.0],
        };
        queue.write_buffer(&r.ubuf, 0, bytemuck::bytes_of(&u));
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, res: &CallbackResources) {
        let Some(r) = res.get::<Resources>() else { return };
        pass.set_pipeline(&r.pipeline);
        pass.set_bind_group(0, &r.bind, &[]);
        pass.draw(0..3, 0..1);
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    /// Revisions are non-zero and never repeat, so a new match cannot collide with a stale texture (#474).
    #[test]
    fn revisions_are_unique_and_nonzero() {
        let a: Vec<u64> = (0..100).map(|_| next_rev()).collect();
        assert!(a.iter().all(|&r| r != 0));
        let set: std::collections::HashSet<_> = a.iter().collect();
        assert_eq!(set.len(), a.len());
    }

    /// Two heights built from equal data still get distinct revisions.
    #[test]
    fn heights_revisions_differ_for_equal_data() {
        let v = Arc::new(vec![0.0f32; 4]);
        let x: Heights = (v.clone(), 2, 2, next_rev());
        let y: Heights = (v, 2, 2, next_rev());
        assert_ne!(x.3, y.3);
    }

    /// The 2D shader (heat palette lookup and contour lines, #444) parses, validates, and matches
    /// the Rust bind group layout without a GPU (#468).
    #[test]
    fn map2d_wgsl_validates_and_matches_layout() {
        let module = naga::front::wgsl::parse_str(include_str!("map2d.wgsl")).expect("wgsl parses");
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
                assert_eq!(rb.group, 0);
                let layout_entry = entries.iter().find(|e| e.binding == rb.binding).unwrap_or_else(|| panic!("{} uses binding {} missing from layout", ep.name, rb.binding));
                assert!(layout_entry.visibility.contains(need), "{} uses binding {} without {:?}", ep.name, rb.binding, need);
            }
        }
    }

    #[test]
    fn contour_step_follows_the_height_span() {
        let flat: Vec<f32> = (0..1000).map(|i| (i % 50) as f32 * 0.1).collect();
        let hill: Vec<f32> = (0..1000).map(|i| (i % 500) as f32).collect();
        assert!(super::contour_step_of(&hill) > super::contour_step_of(&flat));
    }
}
