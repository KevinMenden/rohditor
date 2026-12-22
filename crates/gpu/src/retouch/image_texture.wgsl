// The image `retouch.wgsl` works on as one RGBA32F texture, whose alpha channel is kept.
@group(1) @binding(0) var image_in: texture_2d<f32>;
@group(1) @binding(1) var image_out: texture_storage_2d<rgba32float, write>;

fn load_image(at: vec2<u32>) -> vec4<f32> {
    return textureLoad(image_in, at, 0);
}

fn store_image(at: vec2<u32>, texel: vec4<f32>) {
    textureStore(image_out, at, texel);
}
