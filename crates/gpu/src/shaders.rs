//! The WGSL that every pipeline developing color starts from.

/// The color chain from camera-native pixels to output codes, followed by the shader files of
/// one pipeline (paths from `src/`), of which one has to define `detail_texel`
/// (`masks/reduced_detail.wgsl` or `spatial/detail_planes.wgsl`).
macro_rules! color_shader {
    ($($file:literal),* $(,)?) => {
        concat!(
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/preview.wgsl")),
            "\n",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/color_adjustments.wgsl")),
            "\n",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lut/lut.wgsl")),
            "\n",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/effects.wgsl")),
            "\n",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/masks/masks.wgsl")),
            "\n",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/masks/local_detail.wgsl")),
            "\n",
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/presence/presence.wgsl")),
            $(
                "\n",
                include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/", $file)),
            )*
        )
    };
}

pub(crate) use color_shader;
