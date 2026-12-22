// The image `retouch.wgsl` works on as the tiled R32F planes of a full-resolution source
// (`ResidentCameraPlanes`).
@group(1) @binding(0) var red_in: texture_2d_array<f32>;
@group(1) @binding(1) var green_in: texture_2d_array<f32>;
@group(1) @binding(2) var blue_in: texture_2d_array<f32>;
@group(1) @binding(3) var red_out: texture_storage_2d_array<r32float, write>;
@group(1) @binding(4) var green_out: texture_storage_2d_array<r32float, write>;
@group(1) @binding(5) var blue_out: texture_storage_2d_array<r32float, write>;

// The texel of its tile (`xy`) and the layer (`z`) that hold image pixel `at`.
fn plane_texel(at: vec2<u32>) -> vec3<i32> {
    let edge = vec2<u32>(parameters.tile_width, parameters.tile_height);
    let tile = at / edge;
    return vec3<i32>(vec2<i32>(at % edge), i32(tile.y * parameters.tile_columns + tile.x));
}

fn load_image(at: vec2<u32>) -> vec4<f32> {
    let texel = plane_texel(at);
    return vec4<f32>(
        textureLoad(red_in, texel.xy, texel.z, 0).r,
        textureLoad(green_in, texel.xy, texel.z, 0).r,
        textureLoad(blue_in, texel.xy, texel.z, 0).r,
        1.0,
    );
}

fn store_image(at: vec2<u32>, value: vec4<f32>) {
    let texel = plane_texel(at);
    textureStore(red_out, texel.xy, texel.z, vec4<f32>(value.r, 0.0, 0.0, 0.0));
    textureStore(green_out, texel.xy, texel.z, vec4<f32>(value.g, 0.0, 0.0, 0.0));
    textureStore(blue_out, texel.xy, texel.z, vec4<f32>(value.b, 0.0, 0.0, 0.0));
}
