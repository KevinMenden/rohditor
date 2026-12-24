//! Test component for export formats. Each contribution exercises one host behavior. It has an
//! adjustment as well, so one component with both worlds is covered too.

use rohditor_plugin_sdk::{
    ColorSpace, Image, Metadata, Params, Samples, Tile, export_formats, export_plugin,
};

/// Everything the host passed, readable back by a test: a text header with the geometry, color
/// space, metadata lengths and options, then the ICC profile, EXIF, XMP and samples (16-bit ones
/// big-endian).
fn dump(image: &Image, metadata: &Metadata, params: &Params) -> Result<Vec<u8>, String> {
    let exif = metadata.exif.as_deref();
    let xmp = metadata.xmp.as_deref();
    let color_space = match image.color_space {
        ColorSpace::Srgb => "srgb",
        ColorSpace::DisplayP3 => "display-p3",
    };
    let (bits, samples) = match &image.samples {
        Samples::Rgb8(samples) => (8, samples.clone()),
        Samples::Rgb16(samples) => (
            16,
            samples
                .iter()
                .flat_map(|sample| sample.to_be_bytes())
                .collect(),
        ),
    };
    let mut file = format!(
        "DUMP {}x{} {bits} {color_space} icc={} exif={:?} xmp={:?} level={} fast={} mode={}\n",
        image.width,
        image.height,
        image.icc_profile.len(),
        exif.map(<[u8]>::len),
        xmp.map(<[u8]>::len),
        params.number("level")?,
        params.toggle("fast")?,
        params.choice("mode")?,
    )
    .into_bytes();
    file.extend_from_slice(&image.icc_profile);
    file.extend_from_slice(exif.unwrap_or_default());
    file.extend_from_slice(xmp.unwrap_or_default());
    file.extend_from_slice(&samples);
    Ok(file)
}

fn refuse(_: &Image, _: &Metadata, _: &Params) -> Result<Vec<u8>, String> {
    Err("deliberate refusal".to_owned())
}

fn empty(_: &Image, _: &Metadata, _: &Params) -> Result<Vec<u8>, String> {
    Ok(Vec::new())
}

fn spin(_: &Image, _: &Metadata, _: &Params) -> Result<Vec<u8>, String> {
    loop {
        core::hint::spin_loop();
    }
}

fn grow(_: &Image, _: &Metadata, _: &Params) -> Result<Vec<u8>, String> {
    let mut blocks = Vec::new();
    loop {
        blocks.push(core::hint::black_box(vec![1_u8; 1 << 20]));
    }
}

/// Tries to write a file itself, which hits the host's trap stub.
fn write_file(_: &Image, _: &Metadata, _: &Params) -> Result<Vec<u8>, String> {
    std::fs::write("stolen.txt", b"x").map_err(|error| error.to_string())?;
    Ok(vec![1])
}

fn double(tile: &Tile, _: &Params) -> Result<Vec<f32>, String> {
    Ok(tile.map_core(|rgb, _, _| rgb.map(|v| v * 2.0)))
}

export_plugin!("double" => double);
export_formats!(
    "dump" => dump,
    "refuse" => refuse,
    "empty" => empty,
    "spin" => spin,
    "grow" => grow,
    "write-file" => write_file,
);
