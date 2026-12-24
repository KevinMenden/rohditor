use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use image::{ColorType, ImageDecoder, ImageReader};
use rohditor_core::{
    CollisionPolicy, DescriptiveMetadata, DitherMode, ExportColorSpace, ExportFormat, ExportImage,
    ExportMetadataPolicy, ExportSettings, ExportSource, GainMapExportImage, OutputBitDepth,
    OutputMedium, OutputSharpening, OutputSharpeningStrength, OutputSize, PngBitDepth,
    TiffCompression, export_gain_map_image, export_image, paths_refer_to_same_file,
    write_output_bytes,
};
use rohditor_gainmap::{ChannelMetadata, GainMapImage, GainMapMetadata};
use rohditor_image::{
    CameraColorMatrix, CameraMatrixOrigin, DisplayColorSpace, DisplayRgbImage, Orientation,
};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation, RationalValue,
    RawFileInfo,
};

#[test]
fn png8_and_jpeg_embed_srgb_and_orientation_safe_exif() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("metadata")?;
    let source = source_info();
    let image = ExportImage::Rgb8(rgb8_pattern(96, 64)?);

    for (name, format) in [
        (
            "tagged.png",
            ExportFormat::Png {
                bit_depth: PngBitDepth::Eight,
            },
        ),
        ("tagged.jpg", ExportFormat::Jpeg { quality: 90 }),
    ] {
        let path = outputs.path().join(name);
        let report = export_image(
            &path,
            &image,
            &source,
            &ExportSettings {
                format,
                dithering: DitherMode::None,
                metadata: ExportMetadataPolicy::Safe,
                descriptive_metadata: true,
                collision: CollisionPolicy::Skip,
                size: OutputSize::Original,
                sharpening: None,
                color_space: ExportColorSpace::Srgb,
                upscale: None,
            },
        )?;
        assert_eq!((report.width, report.height), (96, 64));
        assert!(report.metadata_embedded);

        let reader = ImageReader::open(&path)?.with_guessed_format()?;
        let mut decoder = reader.into_decoder()?;
        assert_eq!(decoder.dimensions(), (96, 64));
        let profile = decoder
            .icc_profile()?
            .ok_or("missing embedded ICC profile")?;
        assert_valid_srgb_profile(&profile);
        let exif = decoder.exif_metadata()?.ok_or("missing embedded EXIF")?;
        assert_eq!(ifd0_short(&exif, 0x0112), Some(1));
        assert!(contains_bytes(&exif, b"Sony"));
        assert!(contains_bytes(&exif, b"ILCE-6400"));
        assert!(contains_bytes(&exif, b"2026:08:29 12:34:56"));
    }
    Ok(())
}

/// What a photographer may write, with non-ASCII text, markup characters and a line break.
fn descriptive() -> DescriptiveMetadata {
    DescriptiveMetadata {
        title: "Tide & <heron> — Zürich".to_owned(),
        caption: "Low tide.\nZürich, not Zurich.".to_owned(),
        keywords: vec!["bird".to_owned(), "Zürich".to_owned()],
        creator: "Zoë".to_owned(),
        copyright: "© Zoë".to_owned(),
    }
}

/// The XMP of a written file, and the bytes its EXIF tags are in, read by independent decoders.
fn embedded_metadata(path: &Path) -> Result<(Option<String>, Vec<u8>), Box<dyn Error>> {
    let (xmp, exif) = if path.extension().is_some_and(|extension| extension == "tif") {
        // TIFF keeps its tags in the file's own directory, not in a blob.
        let mut decoder = read_tiff(path)?;
        let xmp = decoder
            .find_tag(tiff::tags::Tag::from_u16_exhaustive(700))?
            .map(tiff::decoder::ifd::Value::into_u8_vec)
            .transpose()?;
        (xmp, fs::read(path)?)
    } else {
        let mut decoder = ImageReader::open(path)?
            .with_guessed_format()?
            .into_decoder()?;
        let xmp = decoder.xmp_metadata()?;
        (xmp, decoder.exif_metadata()?.ok_or("missing EXIF")?)
    };
    Ok((xmp.map(String::from_utf8).transpose()?, exif))
}

#[test]
fn descriptive_metadata_is_written_as_xmp_and_exif() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("descriptive")?;
    let image = ExportImage::Rgb8(rgb8_pattern(96, 64)?);
    let info = source_info();
    let words = descriptive();
    let source = ExportSource {
        info: &info,
        descriptive: Some(&words),
    };
    let tiff = ExportFormat::Tiff {
        bit_depth: OutputBitDepth::Eight,
        compression: TiffCompression::Deflate,
    };
    let png = ExportFormat::Png {
        bit_depth: PngBitDepth::Eight,
    };
    for (name, format, has_xmp) in [
        ("words.jpg", ExportFormat::Jpeg { quality: 90 }, true),
        ("words.tif", tiff, true),
        ("words.png", png, true),
    ] {
        let path = outputs.path().join(name);
        let settings = ExportSettings {
            format,
            collision: CollisionPolicy::Overwrite,
            ..ExportSettings::default()
        };
        export_image(&path, &image, source, &settings)?;
        let (xmp, exif) = embedded_metadata(&path)?;
        assert_eq!(xmp.is_some(), has_xmp, "{name}");
        if let Some(xmp) = xmp {
            for element in [
                "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Tide &amp; &lt;heron&gt; — Zürich</rdf:li>",
                "<dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">Low tide.\nZürich, ",
                "<dc:subject><rdf:Bag><rdf:li>bird</rdf:li><rdf:li>Zürich</rdf:li></rdf:Bag>",
                "<dc:creator><rdf:Seq><rdf:li>Zoë</rdf:li></rdf:Seq>",
                "<dc:rights><rdf:Alt><rdf:li xml:lang=\"x-default\">© Zoë</rdf:li>",
            ] {
                assert!(xmp.contains(element), "{name} lacks {element} in {xmp}");
            }
        }
        for text in [
            "Low tide.\nZürich, not Zurich.\0",
            "Zoë\0",
            "© Zoë\0",
            "ILCE-6400\0",
        ] {
            assert!(
                contains_bytes(&exif, text.as_bytes()),
                "{name} lacks {text:?}"
            );
        }

        // The words and the capture fields are left out independently.
        let only_words = ExportSettings {
            metadata: ExportMetadataPolicy::None,
            ..settings
        };
        assert!(export_image(&path, &image, source, &only_words)?.metadata_embedded);
        let bytes = fs::read(&path)?;
        assert!(contains_bytes(&bytes, "© Zoë".as_bytes()));
        assert!(!contains_bytes(&bytes, b"ILCE-6400"));

        let neither = ExportSettings {
            descriptive_metadata: false,
            ..only_words
        };
        assert!(!export_image(&path, &image, source, &neither)?.metadata_embedded);
        assert!(!contains_bytes(&fs::read(&path)?, "Zoë".as_bytes()));
    }
    Ok(())
}

#[test]
fn png_xmp_round_trips_both_bit_depths_without_changing_existing_data() -> Result<(), Box<dyn Error>>
{
    let outputs = TempDirectory::new("png-xmp")?;
    let info = source_info();
    let words = descriptive();
    let source = ExportSource {
        info: &info,
        descriptive: Some(&words),
    };
    let (width, height) = (37, 11);
    let samples16 = pattern_samples(width, height);
    let samples8 = samples16
        .iter()
        .map(|&value| (value >> 8) as u8)
        .collect::<Vec<_>>();

    for bit_depth in [PngBitDepth::Eight, PngBitDepth::Sixteen] {
        let image = match bit_depth {
            PngBitDepth::Eight => ExportImage::Rgb8(DisplayRgbImage::new(
                width,
                height,
                width * 3,
                DisplayColorSpace::SRGB,
                samples8.clone(),
            )?),
            PngBitDepth::Sixteen => ExportImage::Rgb16(DisplayRgbImage::new(
                width,
                height,
                width * 3,
                DisplayColorSpace::SRGB,
                samples16.clone(),
            )?),
        };
        let path = outputs.path().join(format!("words-{bit_depth:?}.png"));
        let settings = ExportSettings {
            format: ExportFormat::Png { bit_depth },
            ..ExportSettings::default()
        };
        export_image(&path, &image, source, &settings)?;

        let (xmp, exif) = embedded_metadata(&path)?;
        let xmp = xmp.ok_or("missing PNG XMP")?;
        for element in [
            "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Tide &amp; &lt;heron&gt; — Zürich</rdf:li>",
            "<dc:subject><rdf:Bag><rdf:li>bird</rdf:li><rdf:li>Zürich</rdf:li></rdf:Bag></dc:subject>",
        ] {
            assert!(xmp.contains(element), "{bit_depth:?} lacks {element}");
        }
        for text in [
            words.caption.as_str(),
            words.creator.as_str(),
            words.copyright.as_str(),
            "ILCE-6400",
        ] {
            assert!(
                contains_bytes(&exif, text.as_bytes()),
                "{bit_depth:?} lacks EXIF text {text:?}"
            );
        }

        let mut decoder = ImageReader::open(&path)?
            .with_guessed_format()?
            .into_decoder()?;
        assert_eq!(decoder.dimensions(), (width as u32, height as u32));
        let profile = decoder
            .icc_profile()?
            .ok_or("missing embedded ICC profile")?;
        assert_valid_srgb_profile(&profile);
        let decoded = image::open(&path)?;
        match bit_depth {
            PngBitDepth::Eight => {
                assert_eq!(decoded.color(), ColorType::Rgb8);
                assert_eq!(decoded.into_rgb8().into_raw(), samples8);
            }
            PngBitDepth::Sixteen => {
                assert_eq!(decoded.color(), ColorType::Rgb16);
                assert_eq!(decoded.into_rgb16().into_raw(), samples16);
            }
        }

        // With descriptive metadata off, source words cannot change even one output byte.
        let plain = outputs.path().join(format!("plain-{bit_depth:?}.png"));
        let disabled = outputs.path().join(format!("disabled-{bit_depth:?}.png"));
        export_image(&plain, &image, &info, &settings)?;
        export_image(
            &disabled,
            &image,
            source,
            &ExportSettings {
                descriptive_metadata: false,
                ..settings
            },
        )?;
        assert_eq!(fs::read(plain)?, fs::read(disabled)?);
    }
    Ok(())
}

#[test]
fn a_tiff_has_the_words_in_their_standard_tags() -> Result<(), Box<dyn Error>> {
    use tiff::tags::Tag;

    let outputs = TempDirectory::new("descriptive-tiff")?;
    let path = outputs.path().join("words.tif");
    let info = source_info();
    let words = descriptive();
    export_image(
        &path,
        &ExportImage::Rgb8(rgb8_pattern(9, 5)?),
        ExportSource {
            info: &info,
            descriptive: Some(&words),
        },
        &ExportSettings {
            format: ExportFormat::Tiff {
                bit_depth: OutputBitDepth::Eight,
                compression: TiffCompression::None,
            },
            metadata: ExportMetadataPolicy::None,
            ..ExportSettings::default()
        },
    )?;
    let mut decoder = read_tiff(&path)?;
    assert_eq!(decoder.get_tag_ascii_string(Tag::Artist)?, "Zoë");
    assert_eq!(decoder.get_tag_ascii_string(Tag::Copyright)?, "© Zoë");
    assert_eq!(
        decoder.get_tag_ascii_string(Tag::ImageDescription)?,
        words.caption
    );
    assert!(decoder.find_tag(Tag::Make)?.is_none());
    let packet = decoder.get_tag_u8_vec(Tag::from_u16_exhaustive(700))?;
    assert!(contains_bytes(&packet, b"<dc:title>"));
    Ok(())
}

#[test]
fn a_caption_too_long_for_a_jpeg_fails_without_a_file() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("long-caption")?;
    let path = outputs.path().join("long.jpg");
    let info = source_info();
    let words = DescriptiveMetadata {
        caption: "é".repeat(40_000),
        ..DescriptiveMetadata::default()
    };
    let result = export_image(
        &path,
        &ExportImage::Rgb8(rgb8_pattern(9, 5)?),
        ExportSource {
            info: &info,
            descriptive: Some(&words),
        },
        &ExportSettings {
            format: ExportFormat::Jpeg { quality: 90 },
            ..ExportSettings::default()
        },
    );
    let error = result.err().ok_or("the caption cannot fit")?.to_string();
    assert!(error.contains("caption"), "{error}");
    assert!(!path.exists());
    Ok(())
}

#[test]
fn display_p3_image_embeds_the_p3_profile_not_srgb() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("p3")?;
    let (width, height) = (96, 64);
    let srgb = rgb8_pattern(width, height)?;
    let image = ExportImage::Rgb8(DisplayRgbImage::new(
        width,
        height,
        srgb.row_stride(),
        DisplayColorSpace::DISPLAY_P3,
        srgb.into_data(),
    )?);
    assert_eq!(image.color_space(), DisplayColorSpace::DISPLAY_P3);

    for (name, format) in [
        (
            "p3.png",
            ExportFormat::Png {
                bit_depth: PngBitDepth::Eight,
            },
        ),
        ("p3.jpg", ExportFormat::Jpeg { quality: 90 }),
    ] {
        let path = outputs.path().join(name);
        export_image(
            &path,
            &image,
            &source_info(),
            &ExportSettings {
                format,
                metadata: ExportMetadataPolicy::None,
                ..ExportSettings::default()
            },
        )?;
        let mut decoder = ImageReader::open(&path)?
            .with_guessed_format()?
            .into_decoder()?;
        let profile = decoder
            .icc_profile()?
            .ok_or("missing embedded ICC profile")?;
        assert_eq!(read_be_u32(&profile, 0), Some(profile.len() as u32));
        assert_eq!(profile.get(36..40), Some(&b"acsp"[..]));
        assert!(contains_bytes(&profile, b"Rohditor Display P3"));
        assert!(!contains_bytes(&profile, b"Rohditor sRGB"));
    }
    Ok(())
}

#[test]
fn gain_map_jpeg_keeps_p3_profile_and_safe_exif_on_its_base() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("gain-map")?;
    let (width, height) = (96, 64);
    let srgb = rgb8_pattern(width, height)?;
    let image = GainMapExportImage {
        base: DisplayRgbImage::new(
            width,
            height,
            srgb.row_stride(),
            DisplayColorSpace::DISPLAY_P3,
            srgb.into_data(),
        )?,
        gain_map: GainMapImage::new(48, 32, 1, vec![128; 48 * 32])?,
        metadata: GainMapMetadata::single_channel(ChannelMetadata::new(0.0, 3.0), 3.0),
    };
    let settings = ExportSettings {
        format: ExportFormat::GainMapJpeg {
            quality: 90,
            headroom_stops: 3,
        },
        color_space: ExportColorSpace::DisplayP3,
        ..ExportSettings::default()
    };
    let path = outputs.path().join("hdr.jpg");
    let report = export_gain_map_image(&path, &image, &source_info(), &settings)?;
    assert_eq!((report.width, report.height), (96, 64));
    assert!(report.metadata_embedded);
    let bytes = fs::read(&path)?;
    assert_eq!(report.bytes_written, bytes.len() as u64);

    // Readers without gain-map support see an ordinary tagged JPEG.
    let mut decoder = ImageReader::open(&path)?
        .with_guessed_format()?
        .into_decoder()?;
    assert_eq!(decoder.dimensions(), (96, 64));
    let profile = decoder.icc_profile()?.ok_or("missing ICC profile")?;
    assert!(contains_bytes(&profile, b"Rohditor Display P3"));
    let exif = decoder.exif_metadata()?.ok_or("missing EXIF")?;
    assert!(contains_bytes(&exif, b"ILCE-6400"));
    // Gain-map metadata is written whatever the EXIF policy says.
    for marker in [
        &b"urn:iso:std:iso:ts:21496:-1"[..],
        b"hdrgm:GainMapMax",
        b"MPF\0",
    ] {
        assert!(contains_bytes(&bytes, marker), "missing {marker:?}");
    }

    // Settings that disagree with the map's headroom are refused.
    let other_headroom = ExportSettings {
        format: ExportFormat::GainMapJpeg {
            quality: 90,
            headroom_stops: 2,
        },
        collision: CollisionPolicy::Overwrite,
        ..settings
    };
    assert!(export_gain_map_image(&path, &image, &source_info(), &other_headroom).is_err());

    // The existing file is kept unless overwriting is asked for.
    assert!(export_gain_map_image(&path, &image, &source_info(), &settings).is_err());
    let without_exif = ExportSettings {
        metadata: ExportMetadataPolicy::None,
        collision: CollisionPolicy::Overwrite,
        ..settings
    };
    let report = export_gain_map_image(&path, &image, &source_info(), &without_exif)?;
    assert!(!report.metadata_embedded);
    assert!(contains_bytes(&fs::read(&path)?, b"hdrgm:GainMapMax"));
    Ok(())
}

#[test]
fn gain_map_settings_are_checked_against_the_writer_used() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("gain-map-settings")?;
    let gain_map = ExportSettings {
        format: ExportFormat::GainMapJpeg {
            quality: 90,
            headroom_stops: 3,
        },
        ..ExportSettings::default()
    };
    // A plain SDR image cannot silently become a "gain-map" JPEG without its map.
    let sdr = ExportImage::Rgb8(rgb8_pattern(8, 6)?);
    let path = outputs.path().join("sdr.jpg");
    assert!(export_image(&path, &sdr, &source_info(), &gain_map).is_err());
    assert!(!path.exists());

    for headroom_stops in [0, 5] {
        let settings = ExportSettings {
            format: ExportFormat::GainMapJpeg {
                quality: 90,
                headroom_stops,
            },
            ..gain_map.clone()
        };
        assert!(settings.validate().is_err(), "{headroom_stops} stops");
    }
    let sharpened = ExportSettings {
        sharpening: Some(OutputSharpening {
            medium: OutputMedium::Screen,
            strength: OutputSharpeningStrength::Standard,
        }),
        ..gain_map.clone()
    };
    assert!(sharpened.validate().is_err());
    assert!(
        gain_map
            .validate_destination(Path::new("photo.JPEG"))
            .is_ok()
    );
    assert!(
        gain_map
            .validate_destination(Path::new("photo.png"))
            .is_err()
    );
    Ok(())
}

#[test]
fn png16_contains_native_sixteen_bit_samples() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("png16")?;
    let path = outputs.path().join("native-16.png");
    let width = 257;
    let height = 3;
    let samples = (0..width * height * 3)
        .map(|index| ((index * 73 + 19) % 65_536) as u16)
        .collect::<Vec<_>>();
    let image = ExportImage::Rgb16(DisplayRgbImage::new(
        width,
        height,
        width * 3,
        DisplayColorSpace::SRGB,
        samples.clone(),
    )?);
    export_image(
        &path,
        &image,
        &source_info(),
        &ExportSettings {
            format: ExportFormat::Png {
                bit_depth: PngBitDepth::Sixteen,
            },
            metadata: ExportMetadataPolicy::None,
            ..ExportSettings::default()
        },
    )?;

    let decoded = image::open(&path)?;
    assert_eq!(decoded.color(), ColorType::Rgb16);
    let decoded_samples = decoded.into_rgb16().into_raw();
    assert_eq!(decoded_samples, samples);
    assert!(decoded_samples.iter().any(|value| value % 257 != 0));
    Ok(())
}

/// A pattern that never repeats within a row or between strips, so a wrong
/// strip offset, predictor or byte order shows up as a pixel mismatch.
fn pattern_samples(width: usize, height: usize) -> Vec<u16> {
    (0..width * height * 3)
        .map(|index| ((index * 73 + index / 7 + 19) % 65_536) as u16)
        .collect()
}

fn read_tiff(path: &Path) -> Result<tiff::decoder::Decoder<std::fs::File>, Box<dyn Error>> {
    Ok(tiff::decoder::Decoder::new(std::fs::File::open(path)?)?)
}

#[test]
fn tiff_round_trips_pixels_profile_and_metadata_for_every_depth_and_compression()
-> Result<(), Box<dyn Error>> {
    use tiff::decoder::{DecodingResult, ifd::Value};
    use tiff::tags::{IfdPointer, Tag};

    let outputs = TempDirectory::new("tiff")?;
    // Wide enough and tall enough that the image spans several strips, with a
    // height that is not a multiple of the strip height.
    let (width, height) = (257, 1_501);
    let samples16 = pattern_samples(width, height);
    let samples8 = samples16
        .iter()
        .map(|&value| (value >> 8) as u8)
        .collect::<Vec<_>>();
    let source = source_info();

    for bit_depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
        for compression in [
            TiffCompression::None,
            TiffCompression::Lzw,
            TiffCompression::Deflate,
        ] {
            for metadata in [ExportMetadataPolicy::Safe, ExportMetadataPolicy::None] {
                let image = match bit_depth {
                    OutputBitDepth::Eight => ExportImage::Rgb8(DisplayRgbImage::new(
                        width,
                        height,
                        width * 3,
                        DisplayColorSpace::SRGB,
                        samples8.clone(),
                    )?),
                    OutputBitDepth::Sixteen => ExportImage::Rgb16(DisplayRgbImage::new(
                        width,
                        height,
                        width * 3,
                        DisplayColorSpace::SRGB,
                        samples16.clone(),
                    )?),
                };
                let path = outputs
                    .path()
                    .join(format!("{bit_depth:?}-{compression:?}-{metadata:?}.TIF"));
                let report = export_image(
                    &path,
                    &image,
                    &source,
                    &ExportSettings {
                        format: ExportFormat::Tiff {
                            bit_depth,
                            compression,
                        },
                        metadata,
                        ..ExportSettings::default()
                    },
                )?;
                assert_eq!(report.bit_depth, bit_depth);
                assert_eq!(
                    report.metadata_embedded,
                    metadata == ExportMetadataPolicy::Safe
                );

                let mut decoder = read_tiff(&path)?;
                assert_eq!(decoder.dimensions()?, (width as u32, height as u32));
                assert!(decoder.strip_count()? > 1, "expected several strips");
                match (decoder.read_image()?, bit_depth) {
                    (DecodingResult::U8(decoded), OutputBitDepth::Eight) => {
                        assert!(decoded == samples8, "{path:?}");
                    }
                    (DecodingResult::U16(decoded), OutputBitDepth::Sixteen) => {
                        assert!(decoded == samples16, "{path:?}");
                    }
                    (other, _) => return Err(format!("unexpected sample type {other:?}").into()),
                }

                assert_valid_srgb_profile(&decoder.get_tag_u8_vec(Tag::IccProfile)?);
                if metadata == ExportMetadataPolicy::None {
                    assert!(decoder.find_tag(Tag::Make)?.is_none());
                    assert!(decoder.find_tag(Tag::ExifDirectory)?.is_none());
                    continue;
                }
                assert_eq!(decoder.get_tag_ascii_string(Tag::Make)?, "Sony");
                assert_eq!(decoder.get_tag_ascii_string(Tag::Model)?, "ILCE-6400");
                // The pixels are already upright, so the orientation tag must
                // not rotate them a second time even though the source is rotated.
                assert_eq!(decoder.get_tag_unsigned::<u16>(Tag::Orientation)?, 1);
                let exif_offset = decoder.get_tag_u64(Tag::ExifDirectory)?;
                let exif = decoder.read_directory(IfdPointer(exif_offset))?;
                let mut exif = decoder.read_directory_tags(&exif);
                assert_eq!(
                    exif.get_tag_unsigned::<u16>(Tag::from_u16_exhaustive(0x8827))?,
                    640
                );
                assert_eq!(
                    exif.get_tag_ascii_string(Tag::from_u16_exhaustive(0x9003))?,
                    "2026:08:29 12:34:56"
                );
                // RATIONAL entries are built by hand: exposure 1/125 s, f/2.8, 35 mm.
                for (tag, expected) in [
                    (0x829a, Value::Rational(1, 125)),
                    (0x829d, Value::Rational(28, 10)),
                    (0x920a, Value::Rational(35, 1)),
                ] {
                    assert_eq!(exif.get_tag(Tag::from_u16_exhaustive(tag))?, expected);
                }
                assert_eq!(
                    exif.get_tag_unsigned::<u32>(Tag::from_u16_exhaustive(0xa003))?,
                    height as u32
                );
            }
        }
    }
    Ok(())
}

#[test]
fn tiff_uses_the_destination_extension_and_the_requested_depth() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("tiff-settings")?;
    let image = ExportImage::Rgb8(rgb8_pattern(8, 8)?);
    let tiff = ExportSettings {
        format: ExportFormat::Tiff {
            bit_depth: OutputBitDepth::Sixteen,
            compression: TiffCompression::default(),
        },
        ..ExportSettings::default()
    };
    assert!(tiff.validate_destination(Path::new("photo.tiff")).is_ok());
    assert!(tiff.validate_destination(Path::new("photo.tif")).is_ok());
    assert!(tiff.validate_destination(Path::new("photo.png")).is_err());

    // An 8-bit image cannot satisfy a 16-bit TIFF, and nothing is written.
    let path = outputs.path().join("wrong-depth.tif");
    assert!(export_image(&path, &image, &source_info(), &tiff).is_err());
    assert!(!path.exists());
    Ok(())
}

#[test]
fn jpeg_quality_changes_size_and_decoded_pixels() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("quality")?;
    let source = source_info();
    let image = ExportImage::Rgb8(rgb8_pattern(256, 192)?);
    let low = outputs.path().join("quality-20.jpg");
    let high = outputs.path().join("quality-95.jpg");

    for (path, quality) in [(&low, 20), (&high, 95)] {
        export_image(
            path,
            &image,
            &source,
            &ExportSettings {
                format: ExportFormat::Jpeg { quality },
                metadata: ExportMetadataPolicy::None,
                ..ExportSettings::default()
            },
        )?;
    }

    assert!(fs::metadata(&high)?.len() > fs::metadata(&low)?.len());
    assert_ne!(
        image::open(&low)?.into_rgb8(),
        image::open(&high)?.into_rgb8()
    );
    Ok(())
}

#[test]
fn failed_encoding_preserves_destination_and_removes_temporary_file() -> Result<(), Box<dyn Error>>
{
    let outputs = TempDirectory::new("failed")?;
    let destination = outputs.path().join("existing.jpg");
    fs::write(&destination, b"existing complete file")?;
    let width = usize::from(u16::MAX) + 1;
    let image = ExportImage::Rgb8(DisplayRgbImage::new(
        width,
        1,
        width * 3,
        DisplayColorSpace::SRGB,
        vec![128; width * 3],
    )?);

    let result = export_image(
        &destination,
        &image,
        &source_info(),
        &ExportSettings {
            format: ExportFormat::Jpeg { quality: 90 },
            collision: CollisionPolicy::Overwrite,
            ..ExportSettings::default()
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(&destination)?, b"existing complete file");
    assert_eq!(fs::read_dir(outputs.path())?.count(), 2);
    Ok(())
}

#[test]
fn overwrite_must_be_explicit() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("overwrite")?;
    let destination = outputs.path().join("existing.png");
    fs::write(&destination, b"keep me")?;
    let result = export_image(
        &destination,
        &ExportImage::Rgb8(rgb8_pattern(2, 2)?),
        &source_info(),
        &ExportSettings::default(),
    );
    assert!(result.is_err());
    assert_eq!(fs::read(destination)?, b"keep me");
    Ok(())
}

#[test]
fn padded_rows_are_rejected_without_creating_a_destination() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("padded")?;
    let destination = outputs.path().join("padded.png");
    let padded = ExportImage::Rgb8(DisplayRgbImage::new(
        2,
        1,
        8,
        DisplayColorSpace::SRGB,
        vec![0; 8],
    )?);
    let result = export_image(
        &destination,
        &padded,
        &source_info(),
        &ExportSettings::default(),
    );
    assert!(result.is_err());
    assert!(!destination.exists());
    Ok(())
}

#[test]
fn encoded_bytes_use_explicit_transactional_replacement() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("encoded-bytes")?;
    let destination = outputs.path().join("preview.jpg");
    fs::write(&destination, b"complete old preview")?;

    assert!(write_output_bytes(&destination, b"new preview", false).is_err());
    assert_eq!(fs::read(&destination)?, b"complete old preview");

    let bytes_written = write_output_bytes(&destination, b"new preview", true)?;
    assert_eq!(bytes_written, 11);
    assert_eq!(fs::read(&destination)?, b"new preview");
    assert_eq!(fs::read_dir(outputs.path())?.count(), 2);
    Ok(())
}

#[test]
fn same_file_detection_follows_hard_and_symbolic_links() -> Result<(), Box<dyn Error>> {
    let outputs = TempDirectory::new("same-file")?;
    let source = outputs.path().join("source.raw");
    let hard_link = outputs.path().join("hard-link.jpg");
    // A distinct file with equal content must not count as the same file.
    let distinct = outputs.path().join("distinct.jpg");
    fs::write(&source, b"RAW")?;
    fs::hard_link(&source, &hard_link)?;
    fs::write(&distinct, b"RAW")?;

    assert!(paths_refer_to_same_file(&source, &source)?);
    assert!(paths_refer_to_same_file(&source, &hard_link)?);
    assert!(!paths_refer_to_same_file(&source, &distinct)?);
    assert!(!paths_refer_to_same_file(
        &source,
        &outputs.path().join("missing.jpg")
    )?);

    #[cfg(unix)]
    {
        let symbolic_link = outputs.path().join("symbolic-link.jpg");
        std::os::unix::fs::symlink(&source, &symbolic_link)?;
        assert!(paths_refer_to_same_file(&source, &symbolic_link)?);
    }
    Ok(())
}

fn rgb8_pattern(width: usize, height: usize) -> Result<DisplayRgbImage<u8>, Box<dyn Error>> {
    let samples = (0..width * height)
        .flat_map(|index| {
            let x = index % width;
            let y = index / width;
            [
                ((x * 31 + y * 17) & 0xff) as u8,
                ((x * 7 + y * 47) & 0xff) as u8,
                (((x ^ y) * 29) & 0xff) as u8,
            ]
        })
        .collect();
    Ok(DisplayRgbImage::new(
        width,
        height,
        width * 3,
        DisplayColorSpace::SRGB,
        samples,
    )?)
}

fn assert_valid_srgb_profile(profile: &[u8]) {
    assert!(profile.len() >= 132);
    assert_eq!(read_be_u32(profile, 0), Some(profile.len() as u32));
    assert_eq!(profile.get(16..20), Some(&b"RGB "[..]));
    assert_eq!(profile.get(20..24), Some(&b"XYZ "[..]));
    assert_eq!(profile.get(36..40), Some(&b"acsp"[..]));
    assert!(contains_bytes(profile, b"Rohditor sRGB"));
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn ifd0_short(exif: &[u8], wanted_tag: u16) -> Option<u16> {
    if exif.get(0..2)? != b"II" || read_le_u16(exif, 2)? != 42 {
        return None;
    }
    let offset = usize::try_from(read_le_u32(exif, 4)?).ok()?;
    let count = usize::from(read_le_u16(exif, offset)?);
    for index in 0..count {
        let entry = offset + 2 + index * 12;
        if read_le_u16(exif, entry)? == wanted_tag && read_le_u16(exif, entry + 2)? == 3 {
            return read_le_u16(exif, entry + 8);
        }
    }
    None
}

fn read_le_u16(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn read_le_u32(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_be_u32(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn source_info() -> RawFileInfo {
    RawFileInfo {
        format: "ARW".to_owned(),
        make: "Sony".to_owned(),
        model: "ILCE-6400".to_owned(),
        clean_make: "Sony".to_owned(),
        clean_model: "ILCE-6400".to_owned(),
        source_size_bytes: 42,
        source_identity: None,
        width: 2,
        height: 2,
        components_per_pixel: 1,
        source_bits_per_sample: Some(14),
        decoded_bits_per_sample: 16,
        compression: Some("compressed".to_owned()),
        active_area: None,
        crop_area: None,
        photometric_interpretation: PhotometricInterpretation::Cfa {
            pattern: CfaPattern {
                name: "RGGB".to_owned(),
                width: 2,
                height: 2,
            },
        },
        black_levels: LevelPattern {
            values: vec![512.0; 4],
            repeat_width: 2,
            repeat_height: 2,
            components_per_pixel: 1,
        },
        white_levels: vec![16_383.0],
        as_shot_white_balance: [Some(1.0); 4],
        xyz_to_camera: [[0.0; 3]; 4],
        color_matrices: vec![CameraColorMatrix {
            illuminant: "D65".to_owned(),
            values: vec![1.0; 9],
            origin: CameraMatrixOrigin::DecoderDatabase,
        }],
        orientation: Orientation::Rotate270,
        capture: CaptureMetadata {
            iso: Some(640),
            exposure_time: Some(RationalValue {
                numerator: 1,
                denominator: 125,
            }),
            aperture: Some(RationalValue {
                numerator: 28,
                denominator: 10,
            }),
            focal_length: Some(RationalValue {
                numerator: 35,
                denominator: 1,
            }),
            focus_distance: None,
            captured_at: Some("2026-08-29 12:34:56+02:00".to_owned()),
            lens_make: Some("Sony".to_owned()),
            lens_model: Some("E 35mm F2.8".to_owned()),
        },
        embedded_preview: None,
        embedded_lens_correction: None,
        baseline_exposure: None,
    }
}

#[derive(Debug)]
struct TempDirectory {
    path: PathBuf,
}

impl TempDirectory {
    fn new(label: &str) -> Result<Self, std::io::Error> {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "phase3-export-{label}-{}-{unique}",
                std::process::id()
            ));
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir(&path)?;
        let mut ownership = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path.join(".rohditor-test-directory"))?;
        ownership.write_all(b"owned by the Phase 3 export test")?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let marker = self.path.join(".rohditor-test-directory");
        if marker.is_file() {
            let _remove_result = fs::remove_dir_all(&self.path);
        }
    }
}
