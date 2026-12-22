//! The pixel data of a smart preview file: half floats, predicted, split into byte planes and
//! compressed. The crate documentation explains the encoding.

use std::io::{self, Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use half::f16;
use rohditor_image::{LinearRgbImage, LinearRgbSpace, allocate_zeroed_f32, allocate_zeroed_u8};

use crate::SmartPreviewError;

const CHANNELS: usize = 3;

/// Compress the visible samples of `image`; row padding is left out.
pub(crate) fn compress(image: &LinearRgbImage<f32>) -> Result<Vec<u8>, SmartPreviewError> {
    let row_samples = image.width() * CHANNELS;
    let samples = row_samples * image.height();
    // The low bytes of all residuals, then the high bytes.
    let mut planes = allocate_zeroed_u8(samples * 2)?;
    let (low, high) = planes.split_at_mut(samples);

    let mut above = vec![0_u16; row_samples];
    let mut row = vec![0_u16; row_samples];
    for y in 0..image.height() {
        let source = &image.data()[y * image.row_stride()..][..row_samples];
        for (code, sample) in row.iter_mut().zip(source) {
            *code = to_ordered(f16::from_f32(*sample));
        }
        for x in 0..row_samples {
            let residual = row[x].wrapping_sub(predict(&row, &above, x, y));
            let [low_byte, high_byte] = zigzag(residual).to_le_bytes();
            low[y * row_samples + x] = low_byte;
            high[y * row_samples + x] = high_byte;
        }
        std::mem::swap(&mut row, &mut above);
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&planes)
        .and_then(|()| encoder.finish())
        .map_err(|error| damaged(&error))
}

/// Restore a tightly packed `width` x `height` image. The caller has checked the dimensions
/// against the limit; `compressed` must hold exactly one stream of exactly that many samples.
pub(crate) fn decompress(
    compressed: &[u8],
    width: usize,
    height: usize,
) -> Result<LinearRgbImage<f32>, SmartPreviewError> {
    let row_samples = width * CHANNELS;
    let samples = row_samples * height;
    let mut planes = allocate_zeroed_u8(samples * 2)?;
    let mut decoder = ZlibDecoder::new(compressed);
    decoder
        .read_exact(&mut planes)
        .map_err(|error| damaged(&error))?;
    // Reading on to the end of the stream also verifies its checksum.
    let extra = decoder.read(&mut [0]).map_err(|error| damaged(&error))?;
    if extra != 0 || decoder.total_in() != compressed.len() as u64 {
        return Err(SmartPreviewError::Damaged {
            reason: "more pixel data than the dimensions allow".to_owned(),
        });
    }
    let (low, high) = planes.split_at(samples);

    let mut data = allocate_zeroed_f32(samples)?;
    let mut above = vec![0_u16; row_samples];
    let mut row = vec![0_u16; row_samples];
    for y in 0..height {
        let output = &mut data[y * row_samples..][..row_samples];
        for x in 0..row_samples {
            let index = y * row_samples + x;
            let residual = unzigzag(u16::from_le_bytes([low[index], high[index]]));
            row[x] = predict(&row, &above, x, y).wrapping_add(residual);
            output[x] = from_ordered(row[x]).to_f32();
        }
        std::mem::swap(&mut row, &mut above);
    }
    Ok(LinearRgbImage::new(
        width,
        height,
        row_samples,
        LinearRgbSpace::CameraNative,
        data,
    )?)
}

/// Predict sample `x` of row `y` from the same channel of its left, upper and upper-left
/// neighbors (the median edge detector of JPEG-LS). Reads only samples the decoder already has.
fn predict(row: &[u16], above: &[u16], x: usize, y: usize) -> u16 {
    match (x >= CHANNELS, y > 0) {
        (false, false) => 0,
        (true, false) => row[x - CHANNELS],
        (false, true) => above[x],
        (true, true) => {
            let (left, up) = (row[x - CHANNELS], above[x]);
            let corner = above[x - CHANNELS];
            let (smaller, larger) = (left.min(up), left.max(up));
            if corner >= larger {
                smaller
            } else if corner <= smaller {
                larger
            } else {
                // `corner` lies between the two, so the result does as well.
                larger - (corner - smaller)
            }
        }
    }
}

/// Map a half float to an integer that sorts like its value, so that close values get close codes
/// across the sign change too.
const fn to_ordered(value: f16) -> u16 {
    let bits = value.to_bits();
    if bits & 0x8000 == 0 {
        bits | 0x8000
    } else {
        !bits
    }
}

const fn from_ordered(code: u16) -> f16 {
    f16::from_bits(if code & 0x8000 == 0 {
        !code
    } else {
        code & 0x7fff
    })
}

/// Interleave positive and negative differences (0, -1, 1, -2, ...), so that a small one of either
/// sign has a high byte of zero.
const fn zigzag(residual: u16) -> u16 {
    let signed = residual.cast_signed();
    ((signed << 1) ^ (signed >> 15)).cast_unsigned()
}

const fn unzigzag(code: u16) -> u16 {
    (code >> 1) ^ (code & 1).wrapping_neg()
}

fn damaged(error: &io::Error) -> SmartPreviewError {
    SmartPreviewError::Damaged {
        reason: format!("pixel data: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use half::f16;
    use rohditor_image::{LinearRgbImage, LinearRgbSpace};

    use super::{compress, decompress, from_ordered, to_ordered, unzigzag, zigzag};
    use crate::test_support::synthetic_photo;

    #[test]
    fn the_integer_mappings_are_invertible_and_ordered() {
        for bits in 0..=u16::MAX {
            assert_eq!(
                from_ordered(to_ordered(f16::from_bits(bits))).to_bits(),
                bits
            );
            assert_eq!(unzigzag(zigzag(bits)), bits);
        }
        let ascending = [-2.0, -1.0e-5, -0.0, 0.0, 1.0e-5, 0.5, 4.0].map(f16::from_f32);
        assert!(ascending.map(to_ordered).is_sorted_by(|a, b| a < b));
        assert_eq!([0, u16::MAX, 1].map(zigzag), [0, 1, 2]);
    }

    #[test]
    fn every_half_float_survives_and_row_padding_is_dropped() {
        // All finite bit patterns, in an order that makes large jumps in both directions.
        let mut samples = (0..=u16::MAX)
            .map(|index| f16::from_bits(index.wrapping_mul(40_503)))
            .filter(|value| value.is_finite())
            .map(f16::to_f32)
            .collect::<Vec<_>>();
        let (width, row) = (85, 85 * 3);
        samples.truncate(samples.len() / row * row);
        let height = samples.len() / row;
        let padded = samples
            .chunks(row)
            .flat_map(|row| row.iter().copied().chain([9.0, 9.0]))
            .collect();
        let image =
            LinearRgbImage::new(width, height, row + 2, LinearRgbSpace::CameraNative, padded)
                .unwrap();

        let restored = decompress(&compress(&image).unwrap(), width, height).unwrap();

        assert_eq!(restored.row_stride(), row);
        let bits = |values: &[f32]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(restored.data()), bits(&samples));
    }

    #[test]
    fn the_relative_error_stays_small_in_deep_shadows() {
        // Fourteen stops below white, where linear 16-bit integers have four steps left.
        for sample in [0.9_f32, 0.01, 1.03e-3, 6.7e-5] {
            let image = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::CameraNative, vec![sample; 3])
                .unwrap();
            let restored = decompress(&compress(&image).unwrap(), 1, 1).unwrap();
            assert!((restored.data()[0] / sample - 1.0).abs() <= 1.0 / 2048.0);
        }
    }

    #[test]
    fn a_stream_of_another_size_is_rejected() {
        let compressed = compress(&synthetic_photo(5, 3)).unwrap();
        assert!(decompress(&compressed, 5, 3).is_ok());
        assert!(decompress(&compressed, 5, 2).is_err());
        assert!(decompress(&compressed, 5, 4).is_err());
        let mut trailing = compressed;
        trailing.push(0);
        assert!(decompress(&trailing, 5, 3).is_err());
    }
}
