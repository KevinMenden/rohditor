// The local detail copies of a source that is one texture (masks/local_detail.wgsl).
@group(0) @binding(12) var detail_copy_0: texture_2d<f32>;
@group(0) @binding(13) var detail_copy_1: texture_2d<f32>;
@group(0) @binding(14) var detail_copy_2: texture_2d<f32>;

fn detail_texel(copy: u32, pixel: vec2<u32>) -> vec3<f32> {
    switch copy {
        case 0u: { return textureLoad(detail_copy_0, vec2<i32>(pixel), 0).rgb; }
        case 1u: { return textureLoad(detail_copy_1, vec2<i32>(pixel), 0).rgb; }
        default: { return textureLoad(detail_copy_2, vec2<i32>(pixel), 0).rgb; }
    }
}
