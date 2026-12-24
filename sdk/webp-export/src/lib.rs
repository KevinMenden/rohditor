//! Reference plugin: **WebP Export**, a lossless WebP export format.
//!
//! It embeds the ICC profile and whatever metadata the user lets the file have. WebP holds 8 bits
//! per channel, so the manifest offers no other depth, and at most 16384 pixels per side; a
//! larger photo is declined with an error, which leaves the plugin enabled.

use image_webp::{ColorType, EncoderParams, WebPEncoder};
use rohditor_plugin_sdk::{Image, Metadata, Params, Samples, export_formats};

/// Longest side of a WebP image, in pixels.
const MAX_SIDE: u32 = 16_384;

/// The `webp` export format.
fn webp(image: &Image, metadata: &Metadata, params: &Params) -> Result<Vec<u8>, String> {
    let Samples::Rgb8(samples) = &image.samples else {
        return Err("WebP holds 8 bits per channel".to_owned());
    };
    if image.width.max(image.height) > MAX_SIDE {
        return Err(format!(
            "WebP images have at most {MAX_SIDE} pixels per side; choose a smaller size"
        ));
    }
    let mut encoder_params = EncoderParams::default();
    encoder_params.use_predictor_transform = params.toggle("smaller")?;

    let mut file = Vec::new();
    let mut encoder = WebPEncoder::new(&mut file);
    encoder.set_params(encoder_params);
    encoder.set_icc_profile(image.icc_profile.clone());
    encoder.set_exif_metadata(metadata.exif.clone().unwrap_or_default());
    encoder.set_xmp_metadata(metadata.xmp.clone().unwrap_or_default());
    encoder
        .encode(samples, image.width, image.height, ColorType::Rgb8)
        .map_err(|error| error.to_string())?;
    Ok(file)
}

export_formats!("webp" => webp);

#[cfg(test)]
mod tests {
    use rohditor_plugin_sdk::{ColorSpace, Param, ParamValue};

    use super::*;

    fn image(width: u32, height: u32, samples: Samples) -> Image {
        Image {
            width,
            height,
            color_space: ColorSpace::Srgb,
            icc_profile: b"profile".to_vec(),
            samples,
        }
    }

    fn encode(image: &Image, smaller: bool) -> Result<Vec<u8>, String> {
        let metadata = Metadata {
            exif: Some(b"exif".to_vec()),
            xmp: None,
        };
        let params = [Param {
            id: "smaller".to_owned(),
            value: ParamValue::Toggle(smaller),
        }];
        webp(image, &metadata, &Params::new(&params))
    }

    #[test]
    fn pixels_profile_and_metadata_survive_with_and_without_the_predictor() {
        let samples: Vec<u8> = (0..5 * 3 * 3).map(|value| value * 5).collect();
        for smaller in [true, false] {
            let file = encode(&image(5, 3, Samples::Rgb8(samples.clone())), smaller).unwrap();
            let mut decoder =
                image_webp::WebPDecoder::new(std::io::Cursor::new(file.as_slice())).unwrap();
            assert_eq!(decoder.dimensions(), (5, 3));
            let mut decoded = vec![0; samples.len()];
            decoder.read_image(&mut decoded).unwrap();
            assert_eq!(decoded, samples);
            assert_eq!(decoder.icc_profile().unwrap().unwrap(), b"profile");
            assert_eq!(decoder.exif_metadata().unwrap().unwrap(), b"exif");
            assert_eq!(decoder.xmp_metadata().unwrap(), None);
        }
    }

    #[test]
    fn what_webp_cannot_hold_is_declined() {
        let too_wide = image(MAX_SIDE + 1, 1, Samples::Rgb8(Vec::new()));
        assert!(encode(&too_wide, true).unwrap_err().contains("16384"));
        assert!(encode(&image(1, 1, Samples::Rgb16(vec![0; 3])), true).is_err());
    }
}
