// Native titles (ADR 0021 § 4): one instanced pass of quads into a premultiplied Rgba16Float
// layer, blended `src + (1 - src.a) * dst`. Kinds: rounded rectangle (distance in the
// fragment, gradient, outline), glyph (coverage atlas × colour), image (RGBA atlas), clock
// digit (the digit chosen here from the clock's value: nothing is prepared per picture).
// Each instance belongs to a group whose animation (opacity, offset, wipe) the uniforms give.
// A glyph of a ticker (ids.z = ticker + 1) is moved left by its ticker's shift and clipped
// to its box.

struct Group {
    // opacity, offset x, offset y (pixels), wipe progress (1: whole)
    a: vec4<f32>,
    // wipe from: 0 left, 1 right, 2 top, 3 bottom
    b: vec4<f32>,
    // the group's box (x, y, w, h), where the wipe runs
    bbox: vec4<f32>,
}

struct Frame {
    // width, height of the layer
    layer_size: vec4<f32>,
    groups: array<Group, 16>,
    // 48 clocks, milliseconds: 32 of the title, 16 of the show (Phase 8B)
    clocks: array<vec4<u32>, 12>,
    // 4 sets × 12 glyphs (0–9, ':', '.'): atlas x, y, w, h
    digit_uv: array<vec4<f32>, 48>,
    // left, top bearing (pixels), advance, unused
    digit_bearing: array<vec4<f32>, 48>,
    // 4 tickers: the box their glyphs show in
    ticker_box: array<vec4<f32>, 4>,
    // how far left each ticker's glyphs go (pixels)
    ticker_shift: vec4<f32>,
}

struct Instance {
    rect: vec4<f32>,
    // glyph / image: atlas x, y, w, h; rectangle: outline colour
    uv: vec4<f32>,
    // R'G'B' and alpha, straight
    colour: vec4<f32>,
    // gradient end colour
    colour2: vec4<f32>,
    // rectangle: radius, outline width, gradient (0 none, 1 down, 2 right), unused
    params: vec4<f32>,
    // kind (0 rect, 1 glyph, 2 image, 3 clock digit), group, clock (a glyph: its ticker + 1),
    // digit (set << 8 | flags)
    ids: vec4<u32>,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(0) @binding(2) var glyphs: texture_2d<f32>;
@group(0) @binding(3) var images: texture_2d<f32>;
@group(0) @binding(4) var samp: sampler;

const ATLAS: f32 = 2048.0;
const BLANK_LEADING: u32 = 0x40u;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    // pixels inside the quad
    @location(0) local: vec2<f32>,
    // atlas texels
    @location(1) uv: vec2<f32>,
    // position on the layer before the group's offset (the wipe's frame)
    @location(2) still: vec2<f32>,
    @location(3) size: vec2<f32>,
    @location(4) @interpolate(flat) index: u32,
}

// The digit a clock shows in a cell, -1 for a blank leading zero.
// Roles: 0–2 total minutes (hundreds, tens, units), 3–4 minutes of the hour, 5–6 hours,
// 7–8 seconds, 9 tenths, 10 hundredths.
fn clock_digit(slot: u32, code: u32) -> i32 {
    let ms = frame.clocks[slot / 4u][slot % 4u];
    let role = code & 0x3Fu;
    let total_s = ms / 1000u;
    let total_m = total_s / 60u;
    let hours = total_m / 60u;
    var value = 0u;
    var higher = 0u;
    switch role {
        case 0u: { value = (total_m / 100u) % 10u; higher = total_m / 100u; }
        case 1u: { value = (total_m / 10u) % 10u; higher = total_m / 10u; }
        case 2u: { value = total_m % 10u; higher = total_m; }
        case 3u: { value = (total_m % 60u) / 10u; higher = total_m / 10u; }
        case 4u: { value = total_m % 10u; higher = total_m; }
        case 5u: { value = (hours / 10u) % 10u; higher = hours / 10u; }
        case 6u: { value = hours % 10u; higher = hours; }
        case 7u: { value = (total_s % 60u) / 10u; higher = total_s / 10u; }
        case 8u: { value = total_s % 10u; higher = total_s; }
        case 9u: { value = (ms / 100u) % 10u; higher = ms / 100u; }
        default: { value = (ms / 10u) % 10u; higher = ms / 10u; }
    }
    if (code & BLANK_LEADING) != 0u && higher == 0u {
        return -1;
    }
    return i32(value);
}

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VOut {
    let inst = instances[ii];
    let g = frame.groups[min(inst.ids.y, 15u)];
    var rect = inst.rect;
    var uv = inst.uv;
    if inst.ids.x == 3u {
        // rect: the cell's left, the baseline, the cell's width.
        let d = clock_digit(min(inst.ids.z, 47u), inst.ids.w & 0xFFu);
        if d < 0 {
            rect = vec4<f32>(0.0);
        } else {
            let k = min((inst.ids.w >> 8u) * 12u + u32(d), 47u);
            uv = frame.digit_uv[k];
            let bearing = frame.digit_bearing[k];
            rect = vec4<f32>(rect.x + floor((rect.z - uv.z) * 0.5), rect.y - bearing.y, uv.z, uv.w);
        }
    }
    if inst.ids.x == 1u && inst.ids.z > 0u {
        rect.x = rect.x - frame.ticker_shift[min(inst.ids.z - 1u, 3u)];
    }
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let c = corners[vi % 6u];
    let still = rect.xy + c * rect.zw;
    let px = still + g.a.yz;
    var out: VOut;
    out.pos = vec4<f32>(px.x / frame.layer_size.x * 2.0 - 1.0, 1.0 - px.y / frame.layer_size.y * 2.0, 0.0, 1.0);
    out.local = c * rect.zw;
    out.uv = uv.xy + c * uv.zw;
    out.still = still;
    out.size = rect.zw;
    out.index = ii;
    return out;
}

// Signed distance to a rounded box of half size `half` and radius `r`, from its centre.
fn rounded_box(p: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - (half - vec2<f32>(r));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    let inst = instances[in.index];
    let g = frame.groups[min(inst.ids.y, 15u)];
    // Wipe: only the part of the group's box already uncovered.
    let progress = g.a.w;
    if progress < 1.0 {
        let bb = g.bbox;
        var t = 0.0;
        switch u32(g.b.x) {
            case 0u: { t = (in.still.x - bb.x) / max(bb.z, 1.0); }
            case 1u: { t = 1.0 - (in.still.x - bb.x) / max(bb.z, 1.0); }
            case 2u: { t = (in.still.y - bb.y) / max(bb.w, 1.0); }
            default: { t = 1.0 - (in.still.y - bb.y) / max(bb.w, 1.0); }
        }
        if t > progress {
            discard;
        }
    }
    if inst.ids.x == 1u && inst.ids.z > 0u {
        let tb = frame.ticker_box[min(inst.ids.z - 1u, 3u)];
        if in.still.x < tb.x || in.still.x > tb.x + tb.z || in.still.y < tb.y || in.still.y > tb.y + tb.w {
            discard;
        }
    }
    var out = vec4<f32>(0.0);
    switch inst.ids.x {
        case 0u: {
            let half = in.size * 0.5;
            let r = min(inst.params.x, min(half.x, half.y));
            let d = rounded_box(in.local - half, half, r);
            let coverage = clamp(0.5 - d, 0.0, 1.0);
            var fill = inst.colour;
            if inst.params.z == 1.0 {
                fill = mix(inst.colour, inst.colour2, clamp(in.local.y / max(in.size.y, 1.0), 0.0, 1.0));
            } else if inst.params.z == 2.0 {
                fill = mix(inst.colour, inst.colour2, clamp(in.local.x / max(in.size.x, 1.0), 0.0, 1.0));
            }
            var colour = fill;
            if inst.params.y > 0.0 {
                let inner = clamp(0.5 - (d + inst.params.y), 0.0, 1.0);
                colour = mix(inst.uv, fill, inner);
            }
            out = vec4<f32>(colour.rgb * colour.a, colour.a) * coverage;
        }
        case 1u, 3u: {
            let coverage = textureSampleLevel(glyphs, samp, in.uv / ATLAS, 0.0).r;
            let a = inst.colour.a * coverage;
            out = vec4<f32>(inst.colour.rgb * a, a);
        }
        default: {
            let texel = textureSampleLevel(images, samp, in.uv / ATLAS, 0.0);
            let a = texel.a * inst.colour.a;
            out = vec4<f32>(texel.rgb * a, a);
        }
    }
    return out * clamp(g.a.x, 0.0, 1.0);
}
