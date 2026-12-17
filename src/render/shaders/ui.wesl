// The interface's quads (`render/ui.rs`).
// `linear_target`: 1 when the pass can't draw through the target's plain
// view (`UiRenderer::new`): results are converted to linear at the end.
struct Screen { size: vec2<f32>, linear_target: f32, pad: f32 };
// Everything here is in sRGB, as the bytes of the textures are.
fn result(c: vec4<f32>) -> vec4<f32> {
    if (screen.linear_target > 0.0) {
        return vec4<f32>(srgb_to_linear(c.rgb), c.a);
    }
    return c;
}
@group(0) @binding(0) var<uniform> screen: Screen;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32> };
@vertex fn vs(@location(0) p: vec2<f32>, @location(1) uv: vec2<f32>, @location(2) color: vec4<f32>) -> VOut {
    var o: VOut;
    o.pos = vec4<f32>(p.x / screen.size.x * 2.0 - 1.0, 1.0 - p.y / screen.size.y * 2.0, 0.0, 1.0);
    o.uv = uv;
    o.color = color;
    return o;
}
// A quad: texel x colour, both sRGB.
@fragment fn fs(i: VOut) -> @location(0) vec4<f32> {
    return result(textureSample(atlas, samp, i.uv) * i.color);
}

// A strategic icon (`icons.wesl`), moho's `primbatcher.fx`
// `StrategicIconPS`: the texel under the pixel (`PointSampler`); one within
// 0.5 of mid-grey (its fill and bevel) becomes the vertex colour (the army's,
// or the contacts' grey), any other (the black outline, the glyph, the white
// tech pip) stays; texels with no alpha are dropped (`AlphaRef 0`). In sRGB
// as moho's (the colour comes unconverted), at full brightness: the real
// game's running frame shows army 2's (144, 20, 39) as is (FAF probe
// `probe_re6_icons`); paused, FAF's pause overlay darkens it with the world.
fn strategic_icon(i: VOut) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(atlas));
    let texel = textureLoad(atlas, vec2<i32>(floor(i.uv * size)), 0);
    if (texel.a <= 0.0) {
        discard;
    }
    let c = texel.rgb;
    let d = (c - vec3<f32>(0.5)) * (c - vec3<f32>(0.5));
    let rgb = select(c, i.color.rgb, dot(d, vec3<f32>(1.0)) < 0.25);
    return result(vec4<f32>(rgb, texel.a * i.color.a));
}

// A strategic icon the CPU places as a quad (`ui::IconQuad`: the formation
// preview's icons).
@fragment fn fs_strategic(i: VOut) -> @location(0) vec4<f32> {
    return strategic_icon(i);
}

// The strategic icons' fragment stage: their quads come from the entity
// table (`icons.wesl` `vs_icon`, an instance per icon of a view's visible
// list), the projectiles' among them.
struct IconIn { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32>, @location(2) @interpolate(flat) mode: u32 };
@fragment fn fs_icon(i: IconIn) -> @location(0) vec4<f32> {
    // A projectile's icon: its texture as it is, or a plain square.
    if (i.mode == 2u) {
        return result(i.color);
    }
    if (i.mode == 1u) {
        return result(textureSampleLevel(atlas, samp, i.uv, 0.0) * i.color);
    }
    var v: VOut;
    v.pos = i.pos;
    v.uv = i.uv;
    v.color = i.color;
    return strategic_icon(v);
}

// The icons' occluders (`icons.wesl`): depth only, where `fs_icon` would
// draw a texel that replaces what is under it (alpha 1).
@fragment fn fs_icon_occluder(i: IconIn) -> @location(0) vec4<f32> {
    var alpha = i.color.a;
    if (i.mode == 1u) {
        alpha = textureSampleLevel(atlas, samp, i.uv, 0.0).a * i.color.a;
    } else if (i.mode == 0u) {
        let size = vec2<f32>(textureDimensions(atlas));
        alpha = textureLoad(atlas, vec2<i32>(floor(i.uv * size)), 0).a * i.color.a;
    }
    if (alpha < 1.0) {
        discard;
    }
    return vec4<f32>(0.0);
}

// Movies (`DrawItem::Movie`): MPEG-1's YCbCr 4:2:0 planes, BT.601 studio
// range (pl_mpeg's `plm_frame_to_rgb` coefficients), to sRGB.
@group(0) @binding(3) var plane_y: texture_2d<f32>;
@group(0) @binding(4) var plane_cb: texture_2d<f32>;
@group(0) @binding(5) var plane_cr: texture_2d<f32>;
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}
@fragment fn fs_movie(i: VOut) -> @location(0) vec4<f32> {
    let y = (textureSample(plane_y, samp, i.uv).r - 16.0 / 255.0) * 1.164;
    let cb = textureSample(plane_cb, samp, i.uv).r - 128.0 / 255.0;
    let cr = textureSample(plane_cr, samp, i.uv).r - 128.0 / 255.0;
    let rgb = clamp(vec3<f32>(y + 1.596 * cr, y - 0.391 * cb - 0.813 * cr, y + 2.018 * cb), vec3<f32>(0.0), vec3<f32>(1.0));
    return result(vec4<f32>(rgb, 1.0) * i.color);
}
