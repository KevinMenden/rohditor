//! Parses written gain-map JPEGs back: marker segments, MPF offsets and both metadata forms.

use image::{DynamicImage, ImageFormat};
use rohditor_gainmap::ChannelMetadata;
use rohditor_image::DisplayColorSpace;

use super::*;

/// The APPn segments (marker, body after the length field) at the start of one JPEG.
fn app_segments(jpeg: &[u8]) -> Vec<(u8, &[u8])> {
    assert_eq!(jpeg[..2], segments::SOI);
    let mut found = Vec::new();
    let mut position = 2;
    while (0xE0..=0xEF).contains(&jpeg[position + 1]) {
        let length = usize::from(u16::from_be_bytes([jpeg[position + 2], jpeg[position + 3]]));
        found.push((
            jpeg[position + 1],
            &jpeg[position + 4..position + 2 + length],
        ));
        position += 2 + length;
    }
    found
}

/// The body of the one APPn segment with `marker` whose body starts with `signature`.
fn payload<'a>(jpeg: &'a [u8], marker: u8, signature: &[u8]) -> &'a [u8] {
    let matches: Vec<_> = app_segments(jpeg)
        .into_iter()
        .filter(|(m, body)| *m == marker && body.starts_with(signature))
        .map(|(_, body)| &body[signature.len()..])
        .collect();
    assert_eq!(matches.len(), 1, "expected one {signature:?} segment");
    matches[0]
}

/// A 13x9 base with a horizontal ramp and a 7x5 map with a vertical one: odd, asymmetric sizes.
fn sample() -> GainMapExportImage {
    let (width, height) = (13, 9);
    let base: Vec<u8> = (0..height)
        .flat_map(|_| (0..width).flat_map(|x| [(x * 19) as u8, 90, 200]))
        .collect();
    let map: Vec<u8> = (0..5).flat_map(|y| [(y * 60) as u8; 7]).collect();
    GainMapExportImage {
        base: DisplayRgbImage::new(
            width,
            height,
            width * 3,
            DisplayColorSpace::DISPLAY_P3,
            base,
        )
        .unwrap(),
        gain_map: GainMapImage::new(7, 5, 1, map).unwrap(),
        metadata: GainMapMetadata::single_channel(ChannelMetadata::new(0.0, 3.0), 3.0),
    }
}

fn encode(image: &GainMapExportImage) -> Vec<u8> {
    encode_described(image, None)
}

fn encode_described(
    image: &GainMapExportImage,
    descriptive: Option<&DescriptiveMetadata>,
) -> Vec<u8> {
    let base = &image.base;
    let primary = encode_jpeg(
        base.data(),
        13,
        9,
        ExtendedColorType::Rgb8,
        90,
        Some(icc_profile(base.color_space())),
        None,
    )
    .unwrap();
    let gain_map = gain_map_jpeg(&image.gain_map, &image.metadata, 90).unwrap();
    assemble(&primary, &gain_map, descriptive).unwrap()
}

#[test]
fn mpf_index_points_at_the_appended_gain_map() {
    let file = encode(&sample());
    let mpf_body = payload(&file, APP2, b"MPF\0");
    let mpf_start = file
        .windows(8)
        .position(|window| window[..2] == [0xFF, 0xE2] && window[4..] == *b"MPF\0")
        .unwrap();
    let segment = &file[mpf_start..mpf_start + mpf::SEGMENT_LEN];
    assert_eq!(&segment[mpf::HEADER_LEN..], mpf_body);
    let [
        (primary_size, primary_offset),
        (secondary_size, secondary_offset),
    ] = mpf::read_entries(segment);
    let tiff_header = mpf_start + mpf::HEADER_LEN;
    let secondary_start = tiff_header + secondary_offset as usize;
    assert_eq!(primary_offset, 0);
    assert_eq!(primary_size as usize, secondary_start);
    assert_eq!(secondary_start + secondary_size as usize, file.len());
    // The primary ends with EOI right before the gain map's SOI.
    assert_eq!(
        file[secondary_start - 2..secondary_start + 2],
        [0xFF, 0xD9, 0xFF, 0xD8]
    );
    assert_eq!(file[file.len() - 2..], [0xFF, 0xD9]);
}

#[test]
fn primary_carries_the_container_directory_and_iso_version() {
    let file = encode(&sample());
    let xmp = std::str::from_utf8(payload(&file, APP1, XMP_SIGNATURE)).unwrap();
    let [_, (secondary_size, _)] = {
        let start = file
            .windows(8)
            .position(|w| w[..2] == [0xFF, 0xE2] && w[4..] == *b"MPF\0")
            .unwrap();
        mpf::read_entries(&file[start..start + mpf::SEGMENT_LEN])
    };
    assert!(xmp.contains("Item:Semantic=\"Primary\""), "{xmp}");
    assert!(
        xmp.contains(&format!(
            "Item:Semantic=\"GainMap\" Item:Mime=\"image/jpeg\" Item:Length=\"{secondary_size}\""
        )),
        "{xmp}"
    );
    assert!(xmp.contains("hdrgm:Version=\"1.0\""));
    assert_eq!(payload(&file, APP2, ISO_SIGNATURE), [0, 0, 0, 0]);
    // The encoder's ICC profile is still there.
    assert_eq!(payload(&file, APP2, b"ICC_PROFILE\0")[..2], [1, 1]);
}

#[test]
fn the_photos_metadata_shares_the_one_xmp_packet_with_the_container() {
    let descriptive = DescriptiveMetadata {
        title: "Dawn".to_owned(),
        keywords: vec!["sea".to_owned()],
        ..DescriptiveMetadata::default()
    };
    let file = encode_described(&sample(), Some(&descriptive));
    // `payload` checks that there is only one.
    let xmp = std::str::from_utf8(payload(&file, APP1, XMP_SIGNATURE)).unwrap();
    assert!(xmp.contains("Item:Semantic=\"GainMap\""), "{xmp}");
    assert!(
        xmp.contains("<rdf:Bag><rdf:li>sea</rdf:li></rdf:Bag>"),
        "{xmp}"
    );
    // The longer packet moves the gain map, and the MPF index with it.
    let start = file
        .windows(8)
        .position(|w| w[..2] == [0xFF, 0xE2] && w[4..] == *b"MPF\0")
        .unwrap();
    let [(primary_size, _), _] = mpf::read_entries(&file[start..start + mpf::SEGMENT_LEN]);
    assert_eq!(file[primary_size as usize..][..2], segments::SOI);
}

#[test]
fn gain_map_image_carries_both_metadata_forms() {
    let image = sample();
    let file = encode(&image);
    let start = file.len()
        - file
            .windows(4)
            .rev()
            .position(|w| w == [0xFF, 0xD9, 0xFF, 0xD8])
            .unwrap()
        - 2;
    let gain_map = &file[start..];
    let iso = payload(gain_map, APP2, ISO_SIGNATURE);
    assert_eq!(iso21496::from_bytes(iso).unwrap(), image.metadata);
    let xmp = std::str::from_utf8(payload(gain_map, APP1, XMP_SIGNATURE)).unwrap();
    assert!(xmp.contains("hdrgm:GainMapMax=\"3\""), "{xmp}");
    assert!(xmp.contains("hdrgm:HDRCapacityMax=\"3\""), "{xmp}");

    // Both images decode, at their own sizes, with the right content.
    let DynamicImage::ImageLuma8(map) =
        image::load_from_memory_with_format(gain_map, ImageFormat::Jpeg).unwrap()
    else {
        panic!("gain map is not grayscale");
    };
    assert_eq!(map.dimensions(), (7, 5));
    assert!(map.get_pixel(3, 0)[0] < 20 && map.get_pixel(3, 4)[0] > 220);
    let base = image::load_from_memory_with_format(&file, ImageFormat::Jpeg)
        .unwrap()
        .to_rgb8();
    assert_eq!(base.dimensions(), (13, 9));
    assert!(base.get_pixel(0, 4)[0] < base.get_pixel(12, 4)[0]);
}

#[test]
fn rejects_multichannel_maps() {
    let mut image = sample();
    image.gain_map = GainMapImage::new(7, 5, 3, vec![0; 7 * 5 * 3]).unwrap();
    assert!(gain_map_jpeg(&image.gain_map, &image.metadata, 90).is_err());
}
