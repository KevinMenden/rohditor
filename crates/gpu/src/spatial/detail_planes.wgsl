// The samples of the resident planes for spatial.wgsl, with those of the local detail copies
// (masks/local_detail.wgsl): plane 3 * image + channel, where image 0 is the base and 1 and 2 are
// the copies. All have the same layout and go through the same optics. More copies would not fit
// the 16 sampled textures a shader stage is guaranteed.
@group(2) @binding(5) var detail_0_red: texture_2d_array<f32>;
@group(2) @binding(6) var detail_0_green: texture_2d_array<f32>;
@group(2) @binding(7) var detail_0_blue: texture_2d_array<f32>;
@group(2) @binding(8) var detail_1_red: texture_2d_array<f32>;
@group(2) @binding(9) var detail_1_green: texture_2d_array<f32>;
@group(2) @binding(10) var detail_1_blue: texture_2d_array<f32>;

fn camera_plane_value(coordinate: vec2<u32>, plane: u32) -> f32 {
    let texel = plane_texel(coordinate);
    switch plane {
        case 0u: { return textureLoad(camera_red, texel.xy, texel.z, 0).r; }
        case 1u: { return textureLoad(camera_green, texel.xy, texel.z, 0).r; }
        case 2u: { return textureLoad(camera_blue, texel.xy, texel.z, 0).r; }
        case 3u: { return textureLoad(detail_0_red, texel.xy, texel.z, 0).r; }
        case 4u: { return textureLoad(detail_0_green, texel.xy, texel.z, 0).r; }
        case 5u: { return textureLoad(detail_0_blue, texel.xy, texel.z, 0).r; }
        case 6u: { return textureLoad(detail_1_red, texel.xy, texel.z, 0).r; }
        case 7u: { return textureLoad(detail_1_green, texel.xy, texel.z, 0).r; }
        default: { return textureLoad(detail_1_blue, texel.xy, texel.z, 0).r; }
    }
}

fn detail_texel(copy: u32, pixel: vec2<u32>) -> vec3<f32> {
    let first = 3u * (copy + 1u);
    return vec3<f32>(
        corrected_channel(pixel, first),
        corrected_channel(pixel, first + 1u),
        corrected_channel(pixel, first + 2u),
    );
}
