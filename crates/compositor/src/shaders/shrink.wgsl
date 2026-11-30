// Shrink pass (Phase 7C, ADR 0020 § 5): a picture in R'G'B' (Program, `Rgba8Unorm`) reduced to
// the target by a box filter in linear light (ADR 0005: filtering in linear light), re-encoded
// to R'G'B', opaque. Each target pixel averages every source texel under it, so nothing is
// skipped whatever the ratio (6 × 6 texels for 1080p into 320 × 180, 12 × 12 for 2160p).

@group(0) @binding(0) var source: texture_2d<f32>;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VertexOut {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return VertexOut(vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0));
}

const GAMMA: f32 = 2.4;

// Size of the target, pixels.
override OUT_WIDTH: f32 = 320.0;
override OUT_HEIGHT: f32 = 180.0;

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    let scale = size / vec2<f32>(OUT_WIDTH, OUT_HEIGHT);
    let p = floor(in.position.xy);
    let first = vec2<i32>(floor(p * scale));
    let last = max(vec2<i32>(ceil((p + 1.0) * scale)), first + vec2<i32>(1, 1));
    let limit = vec2<i32>(size) - vec2<i32>(1, 1);
    var sum = vec3<f32>(0.0);
    var count = 0.0;
    for (var y = first.y; y < last.y; y++) {
        for (var x = first.x; x < last.x; x++) {
            let texel = textureLoad(source, min(vec2<i32>(x, y), limit), 0).rgb;
            sum += pow(max(texel, vec3<f32>(0.0)), vec3<f32>(GAMMA));
            count += 1.0;
        }
    }
    return vec4<f32>(pow(sum / count, vec3<f32>(1.0 / GAMMA)), 1.0);
}
