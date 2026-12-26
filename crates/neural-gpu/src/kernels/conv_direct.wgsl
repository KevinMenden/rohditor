// Direct convolution for layers with very few output channels (U²-Net's 1-channel side
// outputs), where a tile of output channels would mostly idle: one thread per output pixel
// and channel, reading input and weights straight from memory. Prepended by conv_common.wgsl.

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = id.x;
    let channel = id.y;
    if pixel >= p.out_height * p.out_width {
        return;
    }
    let oy = i32(pixel / p.out_width);
    let ox = i32(pixel % p.out_width);
    let in_plane = p.in_height * p.in_width;
    var sum = 0.0;
    for (var tap = 0u; tap < p.kernel_height * p.kernel_width; tap++) {
        let iy = oy + i32((tap / p.kernel_width) * p.dilation_y) - i32(p.pad_top);
        let ix = ox + i32((tap % p.kernel_width) * p.dilation_x) - i32(p.pad_left);
        if iy < 0 || iy >= i32(p.in_height) || ix < 0 || ix >= i32(p.in_width) {
            continue;
        }
        let base = p.in_offset + u32(iy) * p.in_width + u32(ix);
        for (var c = 0u; c < p.in_channels; c++) {
            let weight = weights[(tap * p.in_channels + c) * p.out_channels + channel];
            sum = fma(src[base + c * in_plane], weight, sum);
        }
    }
    store(pixel, channel, sum);
}
