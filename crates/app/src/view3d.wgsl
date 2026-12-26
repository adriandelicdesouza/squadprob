// 3D terrain view (#6): the heightmap as a mesh, draped with the minimap, the Terrain or Topo
// overlay and the enemy heat, lit by a low sun and faded into haze with distance.

struct U {
    view_proj: mat4x4<f32>,
    // xyz: camera position, w: vertical exaggeration
    cam: vec4<f32>,
    // xyz: direction towards the sun, w: map picture contrast
    sun: vec4<f32>,
    // rgb: haze colour, a: haze density per metre
    fog: vec4<f32>,
    // map width and height (m), heat grid extent width and height (m)
    map: vec4<f32>,
    // has base texture, has overlay, has heat, grid lines
    flags: vec4<f32>,
    // exposure image extent (#120): x0, y0, x1, y1 (m); none when x1 <= x0
    expo: vec4<f32>,
    // contour lines drawn from the height texture (#444): step (m), on, lowest point's absolute height (m), sharper lighting effects on (#445)
    cont: vec4<f32>,
    // contour line colour
    cont_col: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var base_tex: texture_2d<f32>;
@group(0) @binding(3) var overlay_tex: texture_2d<f32>;
@group(0) @binding(4) var heat_tex: texture_2d<f32>;
@group(0) @binding(5) var expo_tex: texture_2d<f32>;

// terrain heights (m above the lowest point), one texel per grid point, and the xz of its normals
@group(0) @binding(6) var height_tex: texture_2d<f32>;
@group(0) @binding(7) var normal_tex: texture_2d<f32>;
// heat palette (#444): 256 colours, looked up by the scalar heat grid in heat_tex (R8)
@group(0) @binding(8) var lut_tex: texture_2d<f32>;

// ground height (m above the lowest point), bilinear from the texels. w: steepest rise across the texel, m per m
fn ground_height(uv: vec2<f32>) -> vec4<f32> {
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
    return vec4<f32>(h, 0.0, 0.0, span / (u.map.x / (dim.x - 1.0)));
}

// coverage (0..1) of an anti-aliased line `width` px wide where h / step crosses a whole number
fn iso_line(h: f32, step: f32, fw: f32, width: f32) -> f32 {
    let d = abs(fract(h / step + 0.5) - 0.5) * step / max(fw, 1e-6);
    let line = 1.0 - smoothstep(width * 0.5 - 0.5, width * 0.5 + 0.5, d);
    // fade out when the lines would be closer than a few pixels: only a haze
    return line * clamp(2.0 - 5.0 * fw / step, 0.0, 1.0);
}

// ground height (m, exaggerated) at a world xz position
fn ground_y(p: vec2<f32>) -> f32 {
    return ground_height(p / u.map.xy).x * u.cam.w;
}

// sharper terrain lighting (#445): soft shadow cast along the sun's direction by the terrain itself
// (1 lit .. 0 in shadow) and ambient occlusion in hollows, from the height texture
fn terrain_fx(p: vec2<f32>) -> vec2<f32> {
    let h0 = ground_y(p) + 0.5;
    let sd = normalize(SC_SUN.xz);
    let tan_e = SC_SUN.y / max(length(SC_SUN.xz), 0.01);
    var sh = 1.0;
    for (var k = 1; k <= 6; k = k + 1) {
        let d = f32(k) * f32(k) * 3.0;
        let over = ground_y(p + sd * d) - (h0 + d * tan_e);
        sh = min(sh, 1.0 - smoothstep(0.0, 4.0 + 0.1 * d, over));
    }
    var occ = 0.0;
    for (var k = 0; k < 4; k = k + 1) {
        let a = 1.5708 * f32(k);
        let o = vec2<f32>(cos(a), sin(a));
        occ = occ + clamp((ground_y(p + o * 8.0) - h0) / 8.0, 0.0, 1.0) + clamp((ground_y(p + o * 24.0) - h0) / 24.0, 0.0, 1.0) * 0.7;
    }
    return vec2<f32>(sh, 1.0 - clamp(occ * 0.22, 0.0, 0.45));
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
};

// One terrain patch (#156): a 64 x 64 square grid laid over the heights from texel node.xy, a quad
// every node.z texels. g.z marks the hanging edge that hides cracks between patches of different detail.
@vertex
fn vs_patch(@location(0) g: vec4<u32>, @location(1) node: vec3<u32>, @location(2) drop: f32) -> VOut {
    let last = textureDimensions(height_tex) - vec2<u32>(1u);
    let t = min(node.xy + g.xy * node.z, last);
    var y = textureLoad(height_tex, vec2<i32>(t), 0).r * u.cam.w;
    if (g.z > 0u) {
        y = max(y - drop * u.cam.w, 0.0);
    }
    let p = vec2<f32>(t) / vec2<f32>(last) * u.map.xy;
    var o: VOut;
    o.world = vec3<f32>(p.x, y, p.y);
    o.clip = u.view_proj * vec4<f32>(o.world, 1.0);
    return o;
}

// walls under the map edges
@vertex
fn vs_wall(@location(0) pos: vec3<f32>) -> VOut {
    var o: VOut;
    o.world = vec3<f32>(pos.x, pos.y * u.cam.w, pos.z);
    o.clip = u.view_proj * vec4<f32>(o.world, 1.0);
    return o;
}

// contrast (pivot: middle brightness 130/255, in display space) and brightness of the map picture (#276)
fn grade(c: vec3<f32>) -> vec3<f32> {
    let pivot = 130.0 / 255.0;
    let g = pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    let k = clamp((g - pivot) * u.sun.w + pivot, vec3<f32>(0.0), vec3<f32>(1.0));
    return pow(k, vec3<f32>(2.2)) * u.fog.w;
}

@fragment
fn fs_terrain(i: VOut) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(i.world.x / u.map.x, i.world.z / u.map.y);
    var col = vec3<f32>(0.22, 0.26, 0.20);
    if (u.flags.x > 0.5) {
        col = grade(textureSample(base_tex, samp, uv).rgb);
    }
    if (u.flags.y > 0.5) {
        // the redrawn map (#174) in place of the picture
        col = grade(textureSample(overlay_tex, samp, uv).rgb);
    }
    if (u.cont.y > 0.5) {
        // contour lines (#444): crisp at any distance, from the heights, 1 px ordinary lines and heavier every fifth
        let g = ground_height(uv);
        let hh = g.x + u.cont.z;
        let fw = fwidth(hh);
        let slope = g.w;
        if (slope >= 0.01 && slope <= 5.0 && uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0) {
            let minor = iso_line(hh, u.cont.x, fw, 1.0) * 0.55;
            let major = iso_line(hh, u.cont.x * 5.0, fw, 1.8) * 0.85;
            col = mix(col, u.cont_col.rgb, max(minor, major));
        }
    }
    if (u.flags.z > 0.5) {
        let huv = vec2<f32>(i.world.x / u.map.z, i.world.z / u.map.w);
        if (huv.x >= 0.0 && huv.x <= 1.0 && huv.y >= 0.0 && huv.y <= 1.0) {
            // scalar grid through the palette (#444): smooth at any zoom, nothing rebuilt on the CPU
            let v = textureSampleLevel(heat_tex, samp, huv, 0.0).r;
            let h = textureSampleLevel(lut_tex, samp, vec2<f32>(v * (255.0 / 256.0) + 0.5 / 256.0, 0.5), 0.0);
            col = mix(col, h.rgb, h.a);
        }
    }
    if (u.expo.z > u.expo.x) {
        let euv = (i.world.xz - u.expo.xy) / (u.expo.zw - u.expo.xy);
        if (euv.x >= 0.0 && euv.x <= 1.0 && euv.y >= 0.0 && euv.y <= 1.0) {
            let e = textureSample(expo_tex, samp, euv);
            col = mix(col, e.rgb, e.a * 0.75);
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
        let sub = abs(fract(p / (100.0 / 3.0) + 0.5) - 0.5) * (100.0 / 3.0) / fwidth(p);
        let sfade = clamp(1.0 - fwidth(p.x) / 1.5, 0.0, 1.0);
        let ls = (1.0 - clamp(min(sub.x, sub.y) - 0.3, 0.0, 1.0)) * sfade;
        col = mix(col, vec3<f32>(0.0), max(max(lm * 0.55, lk * 0.25), ls * 0.12));
    }
    // the ground's normal at full height detail, steepened by the exaggeration. Level ground keeps the
    // picture's own brightness (#174), slopes are shaded against it by SquadCalc's lights
    let dim = vec2<f32>(textureDimensions(normal_tex));
    let nt = textureSample(normal_tex, samp, (uv * (dim - 1.0) + 0.5) / dim).xy;
    let ny = sqrt(max(1.0 - dot(nt, nt), 0.01));
    let n = normalize(vec3<f32>(nt.x * u.cam.w, ny, nt.y * u.cam.w));
    var lit = clamp(sc_light(n) / sc_light(vec3<f32>(0.0, 1.0, 0.0)), vec3<f32>(0.0), vec3<f32>(1.35));
    if (u.flags.y > 0.5) {
        // the redrawn map has its relief drawn in already
        lit = mix(vec3<f32>(1.0), lit, 0.4);
    }
    if (u.cont.w > 0.5 && uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 && i.world.y >= -0.5) {
        // fade the effects with distance, where the texels are smaller than a pixel anyway
        let near = 1.0 - smoothstep(1500.0, 4000.0, distance(u.cam.xyz, i.world));
        let fx = terrain_fx(i.world.xz);
        lit = lit * mix(vec3<f32>(1.0), vec3<f32>(mix(0.62, 1.0, fx.x)) * fx.y, near);
    }
    col = min(col * lit, vec3<f32>(1.0));
    // outside the map: darken
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        col = col * 0.4;
    }
    // skirt walls under the map edges: dark earth
    if (i.world.y < -0.5) {
        col = mix(vec3<f32>(0.10, 0.09, 0.07), col * 0.5, clamp(1.0 + i.world.y / 40.0, 0.0, 1.0));
    }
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

// ---- lighting as in SquadCalc's 3D mode (three.js MeshStandardMaterial, roughness 1): an ambient
// light (0.5), a sun (1.6) at 35 degrees elevation and 130 degrees azimuth, and the Poly Haven
// "Kloofendal 43d Clear (Pure Sky)" sky (CC0) as image-based light at 0.5, then NeutralToneMapping
// at exposure 0.85. The sky's diffuse light is its irradiance as 9 spherical-harmonic terms
// (irradiance / pi, linear RGB), computed from the HDR.

const SC_SUN: vec3<f32> = vec3<f32>(0.62755, 0.57358, -0.52657);
const SC_SH: array<vec3<f32>, 9> = array<vec3<f32>, 9>(
    vec3<f32>(2.88252, 3.07437, 3.43113),
    vec3<f32>(1.60925, 1.58878, 1.58567),
    vec3<f32>(1.25975, 1.24678, 1.21301),
    vec3<f32>(1.70747, 1.69035, 1.64842),
    vec3<f32>(0.76851, 0.73949, 0.69725),
    vec3<f32>(0.56214, 0.54107, 0.51039),
    vec3<f32>(0.09398, 0.06624, 0.02999),
    vec3<f32>(0.58526, 0.57551, 0.55582),
    vec3<f32>(0.18260, 0.17859, 0.17093),
);

fn sky_irradiance(n: vec3<f32>) -> vec3<f32> {
    var e = SC_SH[0] * 0.282095;
    e += SC_SH[1] * (0.488603 * n.y);
    e += SC_SH[2] * (0.488603 * n.z);
    e += SC_SH[3] * (0.488603 * n.x);
    e += SC_SH[4] * (1.092548 * n.x * n.y);
    e += SC_SH[5] * (1.092548 * n.y * n.z);
    e += SC_SH[6] * (0.315392 * (3.0 * n.y * n.y - 1.0));
    e += SC_SH[7] * (1.092548 * n.x * n.z);
    e += SC_SH[8] * (0.546274 * (n.x * n.x - n.z * n.z));
    return max(e, vec3<f32>(0.0));
}

// Khronos PBR Neutral, as three.js's NeutralToneMapping
fn neutral(c_in: vec3<f32>) -> vec3<f32> {
    let start = 0.8 - 0.04;
    let desat = 0.15;
    var c = c_in * 0.85;
    let x = min(c.r, min(c.g, c.b));
    let offset = select(0.04, x - 6.25 * x * x, x < 0.08);
    c -= offset;
    let peak = max(c.r, max(c.g, c.b));
    if (peak < start) {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    c *= new_peak / peak;
    let g = 1.0 - 1.0 / (desat * (peak - new_peak) + 1.0);
    return mix(c, vec3<f32>(new_peak), g);
}

// a lit, tone-mapped colour from a linear albedo and a world normal
fn sc_shade(albedo: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    return neutral(albedo * sc_light(n));
}

// the light falling on a surface: SquadCalc's sun, ambient and sky
fn sc_light(n: vec3<f32>) -> vec3<f32> {
    let direct = (0.5 + 1.6 * max(dot(n, SC_SUN), 0.0)) * 0.3183099;
    return vec3<f32>(direct) + 0.5 * sky_irradiance(n);
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow(c * 0.9478672986 + vec3<f32>(0.0521327014), vec3<f32>(2.4)), c * 0.0773993808, c < vec3<f32>(0.04045));
}

// ---- scenery (#102): buildings and trees, flat shaded like SquadCalc's flatShading materials

struct SIn {
    @location(0) pos: vec3<f32>,
    @location(1) anchor: f32,
    @location(2) color: vec4<f32>,
};

struct IIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec3<f32>,
    @location(2) r0: vec4<f32>,
    @location(3) r1: vec4<f32>,
    @location(4) r2: vec4<f32>,
    @location(5) anchor: f32,
    @location(6) tint: vec3<f32>,
};

struct OOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) color: vec3<f32>,
};

@vertex
fn vs_solid(v: SIn) -> OOut {
    var o: OOut;
    // lift with the terrain's exaggeration, keep the object's own height
    let w = vec3<f32>(v.pos.x, v.pos.y + v.anchor * (u.cam.w - 1.0), v.pos.z);
    o.clip = u.view_proj * vec4<f32>(w, 1.0);
    o.world = w;
    o.color = srgb_to_linear(v.color.rgb);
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
    o.color = v.color * v.tint;
    return o;
}

@fragment
fn fs_obj(i: OOut) -> @location(0) vec4<f32> {
    // flat face normal, turned towards the camera (double-sided)
    var n = normalize(cross(dpdx(i.world), dpdy(i.world)));
    if (dot(n, u.cam.xyz - i.world) < 0.0) {
        n = -n;
    }
    var c = sc_shade(i.color, n);
    if (u.cont.w > 0.5) {
        // crisp silhouettes (#445): darken towards grazing angles, and contact shadow at the base
        let v = normalize(u.cam.xyz - i.world);
        let rim = pow(1.0 - clamp(abs(dot(n, v)), 0.0, 1.0), 3.0);
        let above = i.world.y - ground_y(i.world.xz);
        let contact = mix(0.6, 1.0, smoothstep(0.0, 5.0, above));
        let fade = 1.0 - smoothstep(1500.0, 4000.0, distance(u.cam.xyz, i.world));
        c = c * mix(1.0, (1.0 - 0.45 * rim) * contact, fade);
    }
    return vec4<f32>(c, 1.0);
}

// ---- capture zones (#119): see-through volumes, brighter where the surface turns away from the eye

struct ZOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_zone(v: SIn) -> ZOut {
    var o: ZOut;
    let w = vec3<f32>(v.pos.x, v.pos.y + v.anchor * (u.cam.w - 1.0), v.pos.z);
    o.clip = u.view_proj * vec4<f32>(w, 1.0);
    o.world = w;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    return o;
}

@fragment
fn fs_zone(i: ZOut) -> @location(0) vec4<f32> {
    let n = normalize(cross(dpdx(i.world), dpdy(i.world)));
    let facing = abs(dot(n, normalize(u.cam.xyz - i.world)));
    // a soft body with a bright rim, like a glass bubble
    let rim = pow(1.0 - facing, 2.0);
    let a = clamp(i.color.a * (0.45 + 1.6 * rim), 0.0, 0.85);
    return vec4<f32>(i.color.rgb * (0.8 + 0.6 * rim), a);
}
