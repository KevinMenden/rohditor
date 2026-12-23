//! DNG lens correction opcodes, as the DNG specification (1.4, chapter 7)
//! defines them: `WarpRectilinear` in OpcodeList3 and `FixVignetteRadial` in
//! OpcodeList2. Both are polynomials in the radius from an optical centre,
//! normalized so the farthest corner of the image is at 1.

use rawler::formats::tiff::reader::GenericTiffReader;
use tracing::warn;

use super::{
    ChromaticCurves, EmbeddedCorrectionSource, EmbeddedLensCorrection, RadialCurve, RadialFrame,
    byte_values,
};

const OPCODE_LIST_2: u16 = 51009;
const OPCODE_LIST_3: u16 = 51022;

pub(super) const WARP_RECTILINEAR: u32 = 1;
pub(super) const FIX_VIGNETTE_RADIAL: u32 = 3;

/// Knots the polynomials are sampled at, from radius 0 to 1.
const SAMPLED_KNOTS: usize = 65;

/// Centres closer than this (as fractions of the image) count as the same.
const SAME_CENTER: f64 = 1e-6;

/// One `WarpRectilinear` plane: `kr0 + kr1 r² + kr2 r⁴ + kr3 r⁶` is the
/// radial scale; `kt0`, `kt1` are tangential terms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WarpPlane {
    pub(super) radial: [f64; 4],
    pub(super) tangential: [f64; 2],
}

impl WarpPlane {
    fn scale(&self, radius: f64) -> f64 {
        let squared = radius * radius;
        let [k0, k1, k2, k3] = self.radial;
        k0 + squared * (k1 + squared * (k2 + squared * k3))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct WarpRectilinear {
    pub(super) planes: Vec<WarpPlane>,
    pub(super) center: [f64; 2],
}

/// `1 + k0 r² + k1 r⁴ + k2 r⁶ + k3 r⁸ + k4 r¹⁰`, the gain a pixel is
/// multiplied by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct FixVignetteRadial {
    pub(super) coefficients: [f64; 5],
    pub(super) center: [f64; 2],
}

impl FixVignetteRadial {
    fn gain(&self, radius: f64) -> f64 {
        let squared = radius * radius;
        let polynomial = self
            .coefficients
            .iter()
            .rev()
            .fold(0.0, |sum, coefficient| sum * squared + coefficient);
        1.0 + squared * polynomial
    }
}

pub(super) fn read(tiff: &GenericTiffReader) -> Option<EmbeddedLensCorrection> {
    let warp = byte_values(tiff, OPCODE_LIST_3).and_then(|list| {
        opcodes(list)
            .into_iter()
            .find(|(id, _)| *id == WARP_RECTILINEAR)
            .and_then(|(_, parameters)| parse_warp(parameters))
    });
    let vignette = byte_values(tiff, OPCODE_LIST_2).and_then(|list| {
        opcodes(list)
            .into_iter()
            .find(|(id, _)| *id == FIX_VIGNETTE_RADIAL)
            .and_then(|(_, parameters)| parse_vignette(parameters))
    });
    correction(warp.as_ref(), vignette.as_ref())
}

/// Combine the two opcodes into one description around one optical centre.
pub(super) fn correction(
    warp: Option<&WarpRectilinear>,
    vignette: Option<&FixVignetteRadial>,
) -> Option<EmbeddedLensCorrection> {
    let warp = warp.filter(|warp| {
        let radial_only = warp
            .planes
            .iter()
            .all(|plane| plane.tangential == [0.0, 0.0]);
        if !radial_only {
            warn!("ignoring a DNG WarpRectilinear opcode with tangential terms");
        }
        radial_only && matches!(warp.planes.len(), 1 | 3)
    });
    let center = warp
        .map(|warp| warp.center)
        .or(vignette.map(|v| v.center))?;
    let vignette = vignette.filter(|vignette| {
        let same = (vignette.center[0] - center[0]).abs() < SAME_CENTER
            && (vignette.center[1] - center[1]).abs() < SAME_CENTER;
        if !same {
            warn!("ignoring a DNG FixVignetteRadial opcode centred away from the warp");
        }
        same
    });

    let (distortion, chromatic_aberration) = match warp.map(|warp| warp.planes.as_slice()) {
        Some([plane]) => (
            Some(RadialCurve::sampled(SAMPLED_KNOTS, |r| plane.scale(r))),
            None,
        ),
        Some([red, green, blue]) => {
            let ratio = |plane: &WarpPlane| {
                RadialCurve::sampled(SAMPLED_KNOTS, |r| plane.scale(r) / green.scale(r))
            };
            let chromatic = (red != green || blue != green).then(|| ChromaticCurves {
                red: ratio(red),
                blue: ratio(blue),
            });
            (
                Some(RadialCurve::sampled(SAMPLED_KNOTS, |r| green.scale(r))),
                chromatic,
            )
        }
        _ => (None, None),
    };
    Some(EmbeddedLensCorrection {
        source: EmbeddedCorrectionSource::Dng,
        frame: RadialFrame::ActiveArea {
            center_x: center[0],
            center_y: center[1],
        },
        distortion,
        chromatic_aberration,
        vignetting: vignette
            .map(|vignette| RadialCurve::sampled(SAMPLED_KNOTS, |r| vignette.gain(r))),
    })
}

/// The `(id, parameters)` of each opcode in a list. A list that is cut short
/// yields the opcodes before the cut.
pub(super) fn opcodes(list: &[u8]) -> Vec<(u32, &[u8])> {
    let mut reader = BigEndian(list);
    let Some(count) = reader.u32() else {
        return Vec::new();
    };
    let mut opcodes = Vec::new();
    for _ in 0..count {
        let (Some(id), Some(_version), Some(_flags), Some(length)) =
            (reader.u32(), reader.u32(), reader.u32(), reader.u32())
        else {
            break;
        };
        let Some(parameters) = usize::try_from(length).ok().and_then(|n| reader.bytes(n)) else {
            break;
        };
        opcodes.push((id, parameters));
    }
    opcodes
}

pub(super) fn parse_warp(parameters: &[u8]) -> Option<WarpRectilinear> {
    let mut reader = BigEndian(parameters);
    let count = usize::try_from(reader.u32()?).ok()?;
    if count == 0 || count > 4 {
        return None;
    }
    let planes = (0..count)
        .map(|_| {
            Some(WarpPlane {
                radial: [reader.f64()?, reader.f64()?, reader.f64()?, reader.f64()?],
                tangential: [reader.f64()?, reader.f64()?],
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let center = [reader.f64()?, reader.f64()?];
    (reader.0.is_empty() && finite(&center)).then_some(WarpRectilinear { planes, center })
}

pub(super) fn parse_vignette(parameters: &[u8]) -> Option<FixVignetteRadial> {
    let mut reader = BigEndian(parameters);
    let mut coefficients = [0.0; 5];
    for coefficient in &mut coefficients {
        *coefficient = reader.f64()?;
    }
    let center = [reader.f64()?, reader.f64()?];
    (reader.0.is_empty() && finite(&coefficients) && finite(&center)).then_some(FixVignetteRadial {
        coefficients,
        center,
    })
}

fn finite(values: &[f64]) -> bool {
    values.iter().all(|value| value.is_finite())
}

/// Opcode lists are big-endian whatever the byte order of the file.
struct BigEndian<'a>(&'a [u8]);

impl<'a> BigEndian<'a> {
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        if count > self.0.len() {
            return None;
        }
        let (head, tail) = self.0.split_at(count);
        self.0 = tail;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.bytes(4)?.try_into().ok()?))
    }

    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_be_bytes(self.bytes(8)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opcode(id: u32, parameters: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for word in [id, 0x0104_0000, 0, parameters.len() as u32] {
            bytes.extend(word.to_be_bytes());
        }
        bytes.extend(parameters);
        bytes
    }

    fn list(opcodes: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = (opcodes.len() as u32).to_be_bytes().to_vec();
        for opcode in opcodes {
            bytes.extend(opcode);
        }
        bytes
    }

    fn doubles(values: &[f64]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }

    fn warp_parameters(planes: &[[f64; 6]], center: [f64; 2]) -> Vec<u8> {
        let mut bytes = (planes.len() as u32).to_be_bytes().to_vec();
        for plane in planes {
            bytes.extend(doubles(plane));
        }
        bytes.extend(doubles(&center));
        bytes
    }

    #[test]
    fn opcodes_are_listed_in_order_and_a_cut_list_keeps_the_whole_ones() {
        let bytes = list(&[opcode(9, &[1, 2, 3]), opcode(WARP_RECTILINEAR, &[4; 8])]);
        let listed = opcodes(&bytes);
        assert_eq!(
            listed,
            vec![(9, &[1, 2, 3][..]), (WARP_RECTILINEAR, &[4; 8][..])]
        );
        assert_eq!(opcodes(&bytes[..bytes.len() - 1]).len(), 1);
        assert!(opcodes(&[]).is_empty());
    }

    #[test]
    fn a_one_plane_warp_is_a_distortion_curve() {
        let parameters = warp_parameters(&[[1.0, -0.02, 0.004, 0.0, 0.0, 0.0]], [0.5, 0.5]);
        let warp = parse_warp(&parameters).expect("valid warp");
        assert_eq!(warp.center, [0.5, 0.5]);
        let correction = correction(Some(&warp), None).expect("correction");
        let curve = correction.distortion.expect("distortion");
        assert_eq!(curve.knots.len(), SAMPLED_KNOTS);
        assert_eq!(curve.knots[0], [0.0, 1.0]);
        assert_eq!(
            curve.knots[SAMPLED_KNOTS - 1],
            [1.0, (1.0 - 0.02 + 0.004) as f32]
        );
        let half = curve.knots[(SAMPLED_KNOTS - 1) / 2];
        assert_eq!(half, [0.5, (1.0 - 0.02 * 0.25 + 0.004 * 0.0625) as f32]);
        assert!(correction.chromatic_aberration.is_none());
        assert!(correction.vignetting.is_none());
        assert_eq!(
            correction.frame,
            RadialFrame::ActiveArea {
                center_x: 0.5,
                center_y: 0.5
            }
        );
    }

    #[test]
    fn three_planes_split_into_distortion_and_chromatic_ratios() {
        let red = [1.001, 0.0, 0.0, 0.0, 0.0, 0.0];
        let green = [1.0, 0.01, 0.0, 0.0, 0.0, 0.0];
        let blue = [0.999, 0.0, 0.0, 0.0, 0.0, 0.0];
        let warp = parse_warp(&warp_parameters(&[red, green, blue], [0.48, 0.51])).expect("warp");
        let correction = correction(Some(&warp), None).expect("correction");
        let distortion = correction.distortion.expect("distortion");
        assert_eq!(distortion.knots[SAMPLED_KNOTS - 1][1], 1.01);
        let chromatic = correction
            .chromatic_aberration
            .expect("chromatic aberration");
        assert_eq!(chromatic.red.knots[0][1], 1.001);
        assert_eq!(
            chromatic.red.knots[SAMPLED_KNOTS - 1][1],
            (1.001 / 1.01) as f32
        );
        assert_eq!(chromatic.blue.knots[0][1], 0.999);
    }

    #[test]
    fn tangential_warps_and_odd_plane_counts_are_ignored() {
        let tangential = parse_warp(&warp_parameters(
            &[[1.0, 0.0, 0.0, 0.0, 1e-3, 0.0]],
            [0.5, 0.5],
        ))
        .expect("parses");
        assert!(correction(Some(&tangential), None).is_none());
        let two = parse_warp(&warp_parameters(
            &[[1.0, 0.0, 0.0, 0.0, 0.0, 0.0]; 2],
            [0.5, 0.5],
        ))
        .expect("parses");
        assert!(correction(Some(&two), None).is_none());
        // Trailing bytes are a malformed opcode.
        let mut long = warp_parameters(&[[1.0, 0.0, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]);
        long.push(0);
        assert!(parse_warp(&long).is_none());
    }

    #[test]
    fn the_vignette_gain_is_sampled_and_must_share_the_warp_centre() {
        let parameters = doubles(&[0.5, 0.25, 0.0, 0.0, 0.0, 0.5, 0.5]);
        let vignette = parse_vignette(&parameters).expect("vignette");
        assert_eq!(vignette.gain(1.0), 1.75);
        let alone = correction(None, Some(&vignette)).expect("correction");
        let curve = alone.vignetting.expect("vignetting");
        assert_eq!(curve.knots[0], [0.0, 1.0]);
        assert_eq!(curve.knots[SAMPLED_KNOTS - 1], [1.0, 1.75]);
        assert!(alone.distortion.is_none());

        let warp = parse_warp(&warp_parameters(
            &[[1.0, 0.0, 0.0, 0.0, 0.0, 0.0]],
            [0.4, 0.5],
        ))
        .expect("warp");
        let both = correction(Some(&warp), Some(&vignette)).expect("correction");
        assert!(both.vignetting.is_none());
        assert!(both.distortion.is_some());
    }
}
