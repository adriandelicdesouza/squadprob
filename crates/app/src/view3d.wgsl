// 3D terrain view (#6): the heightmap as a mesh, draped with the minimap, the Terrain or Topo
// overlay and the enemy heat, lit by a low sun and faded into haze with distance.

struct U {
    view_proj: mat4x4<f32>,
    // xyz: camera position, w: vertical exaggeration
    cam: vec4<f32>,
    // xyz: direction towards the sun, w: overlay opacity
    sun: vec4<f32>,
    // rgb: haze colour, a: haze density per metre
    fog: vec4<f32>,
    // map width and height (m), heat grid extent width and height (m)
    map: vec4<f32>,
    // has base texture, has overlay, has heat, grid lines
    flags: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var base_tex: texture_2d<f32>;
@group(0) @binding(3) var overlay_tex: texture_2d<f32>;
@group(0) @binding(4) var heat_tex: texture_2d<f32>;

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) grad: vec2<f32>,
};

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) grad: vec2<f32>,
};

@vertex
fn vs_terrain(v: VIn) -> VOut {
    var o: VOut;
    let w = vec3<f32>(v.pos.x, v.pos.y * u.cam.w, v.pos.z);
    o.clip = u.view_proj * vec4<f32>(w, 1.0);
    o.world = w;
    o.grad = v.grad;
    return o;
}

@fragment
fn fs_terrain(i: VOut) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(i.world.x / u.map.x, i.world.z / u.map.y);
    var col = vec3<f32>(0.22, 0.26, 0.20);
    if (u.flags.x > 0.5) {
        col = textureSample(base_tex, samp, uv).rgb;
    }
    if (u.flags.y > 0.5) {
        // premultiplied overlay
        let ov = textureSample(overlay_tex, samp, uv) * u.sun.w;
        col = col * (1.0 - ov.a) + ov.rgb;
    }
    if (u.flags.z > 0.5) {
        let huv = vec2<f32>(i.world.x / u.map.z, i.world.z / u.map.w);
        if (huv.x >= 0.0 && huv.x <= 1.0 && huv.y >= 0.0 && huv.y <= 1.0) {
            let h = textureSample(heat_tex, samp, huv);
            col = mix(col, h.rgb, h.a);
        }
    }
    // Squad grid: 300 m squares, 100 m keypads (fade the keypads out with distance)
    if (u.flags.w > 0.5) {
        let p = i.world.xz;
        let major = abs(fract(p / 300.0 + 0.5) - 0.5) * 300.0 / fwidth(p);
        let minor = abs(fract(p / 100.0 + 0.5) - 0.5) * 100.0 / fwidth(p);
        let lm = 1.0 - clamp(min(major.x, major.y) - 0.5, 0.0, 1.0);
        let fade = clamp(1.0 - fwidth(p.x) / 4.0, 0.0, 1.0);
        let lk = (1.0 - clamp(min(minor.x, minor.y) - 0.3, 0.0, 1.0)) * fade;
        col = mix(col, vec3<f32>(0.0), max(lm * 0.55, lk * 0.25));
    }
    // slope normal from the height gradient, scaled by the exaggeration
    let n = normalize(vec3<f32>(-i.grad.x * u.cam.w, 1.0, -i.grad.y * u.cam.w));
    let diffuse = max(dot(n, normalize(u.sun.xyz)), 0.0);
    col = col * (0.62 + 0.55 * diffuse);
    // outside the map: darken
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        col = col * 0.4;
    }
    // skirt walls under the map edges: dark earth
    if (i.world.y < -0.5) {
        col = mix(vec3<f32>(0.10, 0.09, 0.07), col * 0.5, clamp(1.0 + i.world.y / 40.0, 0.0, 1.0));
    }
    let d = distance(i.world, u.cam.xyz);
    let f = 1.0 - exp(-d * u.fog.a);
    col = mix(col, u.fog.rgb, clamp(f, 0.0, 0.85));
    return vec4<f32>(col, 1.0);
}

// sky: one triangle over the whole target, a vertical gradient
struct SOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) y: f32,
};

@vertex
fn vs_sky(@builtin(vertex_index) vi: u32) -> SOut {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: SOut;
    o.clip = vec4<f32>(p[vi], 0.0, 1.0);
    o.y = p[vi].y;
    return o;
}

@fragment
fn fs_sky(i: SOut) -> @location(0) vec4<f32> {
    let t = clamp(i.y * 0.5 + 0.5, 0.0, 1.0);
    let top = vec3<f32>(0.20, 0.34, 0.55);
    return vec4<f32>(mix(u.fog.rgb, top, pow(t, 0.8)), 1.0);
}

// ---- scenery (#102): buildings and trees, flat shaded from screen-space derivatives

struct SIn {
    @location(0) pos: vec3<f32>,
    @location(1) anchor: f32,
    @location(2) color: vec4<f32>,
};

struct IIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) r0: vec4<f32>,
    @location(3) r1: vec4<f32>,
    @location(4) r2: vec4<f32>,
    @location(5) anchor: f32,
    @location(6) tint: vec4<f32>,
};

struct OOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) color: vec3<f32>,
};

// the files' sRGB bytes to linear (the target is sRGB)
fn lin(c: vec3<f32>) -> vec3<f32> {
    return pow(c, vec3<f32>(2.2));
}

@vertex
fn vs_solid(v: SIn) -> OOut {
    var o: OOut;
    // lift with the terrain's exaggeration, keep the object's own height
    let w = vec3<f32>(v.pos.x, v.pos.y + v.anchor * (u.cam.w - 1.0), v.pos.z);
    o.clip = u.view_proj * vec4<f32>(w, 1.0);
    o.world = w;
    o.color = lin(v.color.rgb);
    return o;
}

@vertex
fn vs_inst(v: IIn) -> OOut {
    var o: OOut;
    let p = vec4<f32>(v.pos, 1.0);
    var w = vec3<f32>(dot(v.r0, p), dot(v.r1, p), dot(v.r2, p));
    w.y = w.y + v.anchor * (u.cam.w - 1.0);
    o.clip = u.view_proj * vec4<f32>(w, 1.0);
    o.world = w;
    o.color = lin(v.color.rgb * v.tint.rgb);
    return o;
}

@fragment
fn fs_obj(i: OOut) -> @location(0) vec4<f32> {
    var n = normalize(cross(dpdx(i.world), dpdy(i.world)));
    if (dot(n, u.cam.xyz - i.world) < 0.0) {
        n = -n;
    }
    let diffuse = max(dot(n, normalize(u.sun.xyz)), 0.0);
    let sky = 0.5 + 0.5 * n.y;
    var col = i.color * (0.42 + 0.18 * sky + 0.6 * diffuse);
    let d = distance(i.world, u.cam.xyz);
    let f = 1.0 - exp(-d * u.fog.a);
    col = mix(col, u.fog.rgb, clamp(f, 0.0, 0.85));
    return vec4<f32>(col, 1.0);
}
