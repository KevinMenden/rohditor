// The samples of the resident planes for spatial.wgsl: 0 red, 1 green, 2 blue. A pipeline that
// develops color uses `detail_planes.wgsl` instead.
fn camera_plane_value(coordinate: vec2<u32>, plane: u32) -> f32 {
    let texel = plane_texel(coordinate);
    switch plane {
        case 0u: { return textureLoad(camera_red, texel.xy, texel.z, 0).r; }
        case 1u: { return textureLoad(camera_green, texel.xy, texel.z, 0).r; }
        default: { return textureLoad(camera_blue, texel.xy, texel.z, 0).r; }
    }
}
