// 2D Live map heat and contour lines (#444): one full-screen pass inside egui's own pass. The heat is a
// scalar grid coloured through a 256-colour palette, the contour lines come from the heights with fwidth,
// so both stay crisp at any zoom and a pan or zoom only changes the uniforms.

struct U {
    // map point at the middle of the rect (m), pixels per metre, 1 when the target takes linear colour
    view: vec4<f32>,
    // the rect's middle in framebuffer pixels, pixels per egui point
    rect: vec4<f32>,
    // map width and height (m), heat grid extent width and height (m)
    map: vec4<f32>,
    // has heat, has contours, contour step (m), 0
    flags: vec4<f32>,
    cont_col: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var heat_tex: texture_2d<f32>;
@group(0) @binding(3) var lut_tex: texture_2d<f32>;
@group(0) @binding(4) var height_tex: texture_2d<f32>;

struct VOut {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VOut {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: VOut;
    o.clip = vec4<f32>(p[vi], 0.0, 1.0);
    return o;
}

// ground height (m), bilinear from the texels. w: steepest rise across the texel, m per m
fn ground_height(uv: vec2<f32>) -> vec2<f32> {
    let dim = vec2<f32>(textureDimensions(height_tex));
    let t = clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)) * (dim - 1.0);
    let i0 = vec2<i32>(floor(min(t, dim - 2.0)));
    let f = t - vec2<f32>(i0);
    let a = textureLoad(height_tex, i0, 0).r;
    let b = textureLoad(height_tex, i0 + vec2<i32>(1, 0), 0).r;
    let c = textureLoad(height_tex, i0 + vec2<i32>(0, 1), 0).r;
    let d = textureLoad(height_tex, i0 + vec2<i32>(1, 1), 0).r;
    let h = mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
    let span = max(max(a, max(b, max(c, d))) - min(a, min(b, min(c, d))), 0.0);
    return vec2<f32>(h, span / (u.map.x / (dim.x - 1.0)));
}

// coverage (0..1) of an anti-aliased line `width` px wide where h / step crosses a whole number
fn iso_line(h: f32, step: f32, fw: f32, width: f32) -> f32 {
    let d = abs(fract(h / step + 0.5) - 0.5) * step / max(fw, 1e-6);
    let line = 1.0 - smoothstep(width * 0.5 - 0.5, width * 0.5 + 0.5, d);
    return line * clamp(2.0 - 5.0 * fw / step, 0.0, 1.0);
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow(c * 0.9478672986 + vec3<f32>(0.0521327014), vec3<f32>(2.4)), c * 0.0773993808, c < vec3<f32>(0.04045));
}

@fragment
fn fs_main(i: VOut) -> @location(0) vec4<f32> {
    let w = u.view.xy + (i.clip.xy - u.rect.xy) / u.view.z;
    let uv = w / u.map.xy;
    let inside = uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0;
    // contour lines: derivatives are taken in uniform control flow, the rest is masked
    var cov = 0.0;
    if (u.flags.y > 0.5) {
        let g = ground_height(uv);
        let fw = fwidth(g.x);
        let k = u.rect.z;
        let minor = iso_line(g.x, u.flags.z, fw, 1.0 * k) * 0.55;
        let major = iso_line(g.x, u.flags.z * 5.0, fw, 1.8 * k) * 0.85;
        if (g.y >= 0.01 && g.y <= 5.0 && inside) {
            cov = max(minor, major);
        }
    }
    var rgb = u.cont_col.rgb;
    if (u.view.w > 0.5) {
        rgb = srgb_to_linear(rgb);
    }
    var pre = rgb * cov;
    var a = cov;
    if (u.flags.x > 0.5) {
        let huv = w / u.map.zw;
        let v = textureSampleLevel(heat_tex, samp, huv, 0.0).r;
        var h = textureSampleLevel(lut_tex, samp, vec2<f32>(v * (255.0 / 256.0) + 0.5 / 256.0, 0.5), 0.0);
        if (huv.x < 0.0 || huv.x > 1.0 || huv.y < 0.0 || huv.y > 1.0) {
            h.a = 0.0;
        }
        pre = h.rgb * h.a + pre * (1.0 - h.a);
        a = h.a + a * (1.0 - h.a);
    }
    return vec4<f32>(pre, a);
}
