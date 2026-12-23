//! Embedded lens corrections as the DNG opcodes [`super::dng`] reads.
//!
//! The opcodes are polynomials around the optical centre, in a radius that is 1 at the farthest
//! corner of the active area. The curves of an [`EmbeddedLensCorrection`] are knots over the
//! radius of their own [`RadialFrame`], so each is fitted by least squares over the developed
//! image, where the correction shows.

use super::dng::{
    FIX_VIGNETTE_RADIAL, FixVignetteRadial, WARP_RECTILINEAR, WarpPlane, WarpRectilinear,
};
use super::{EmbeddedLensCorrection, RadialCurve, RadialFrame};
use crate::ImageRect;

/// The specification version that introduced both opcodes, 1.3.0.0.
const OPCODE_VERSION: u32 = 0x0103_0000;
/// Readers that do not know an opcode may leave it out.
const OPTIONAL: u32 = 1;

/// Radii the curves are sampled at for a fit.
const FIT_SAMPLES: usize = 512;

/// The opcode lists of a correction, each as the value of its tag.
#[derive(Debug, Default)]
pub(crate) struct DngOpcodes {
    /// Runs on the mosaic: the vignetting.
    pub(crate) list_2: Option<Vec<u8>>,
    /// Runs on the demosaiced image: distortion and chromatic aberration.
    pub(crate) list_3: Option<Vec<u8>>,
}

/// The opcodes for `correction` of a photo with this active area, of which `developed` is shown.
pub(crate) fn dng_opcodes(
    correction: &EmbeddedLensCorrection,
    active: ImageRect,
    developed: ImageRect,
) -> DngOpcodes {
    let frame = OpcodeFrame::new(correction.frame, active, developed);
    DngOpcodes {
        list_2: correction
            .vignetting
            .as_ref()
            .map(|curve| vignette_list(&frame.fit_vignette(curve))),
        list_3: frame.fit_warp(correction).map(|warp| warp_list(&warp)),
    }
}

/// How the opcodes' radius relates to the radius of the curves.
struct OpcodeFrame {
    center: [f64; 2],
    /// The curves' radius where the opcodes' is 1.
    curve_reach: f64,
    /// The opcodes' radius at the farthest corner of the developed image.
    developed_radius: f64,
}

impl OpcodeFrame {
    fn new(frame: RadialFrame, active: ImageRect, developed: ImageRect) -> Self {
        let position = |rect: ImageRect, [x, y]: [f64; 2]| {
            [
                rect.x as f64 + x * rect.width as f64,
                rect.y as f64 + y * rect.height as f64,
            ]
        };
        let axis = match frame {
            RadialFrame::FrameCenter => position(developed, [0.5, 0.5]),
            RadialFrame::ActiveArea { center_x, center_y } => {
                position(active, [center_x, center_y])
            }
        };
        let farthest_corner = |rect: ImageRect| {
            [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]]
                .map(|corner| position(rect, corner))
                .into_iter()
                .map(|[x, y]| (x - axis[0]).hypot(y - axis[1]))
                .fold(0.0, f64::max)
        };
        let reach = farthest_corner(active);
        Self {
            center: [
                (axis[0] - active.x as f64) / active.width as f64,
                (axis[1] - active.y as f64) / active.height as f64,
            ],
            curve_reach: match frame {
                RadialFrame::FrameCenter => reach / farthest_corner(developed),
                RadialFrame::ActiveArea { .. } => 1.0,
            },
            developed_radius: farthest_corner(developed) / reach,
        }
    }

    fn fit_warp(&self, correction: &EmbeddedLensCorrection) -> Option<WarpRectilinear> {
        let distortion = |radius| {
            correction
                .distortion
                .as_ref()
                .map_or(1.0, |curve| curve.at(radius))
        };
        let plane = |chromatic: Option<&RadialCurve>| WarpPlane {
            radial: self
                .fit(|radius| distortion(radius) * chromatic.map_or(1.0, |curve| curve.at(radius))),
            tangential: [0.0; 2],
        };
        let planes = match &correction.chromatic_aberration {
            Some(curves) => vec![
                plane(Some(&curves.red)),
                plane(None),
                plane(Some(&curves.blue)),
            ],
            None if correction.distortion.is_some() => vec![plane(None)],
            None => return None,
        };
        Some(WarpRectilinear {
            planes,
            center: self.center,
        })
    }

    /// The opcode's gain is 1 at the centre, so the rest is fitted as `radius²` times a
    /// polynomial.
    fn fit_vignette(&self, curve: &RadialCurve) -> FixVignetteRadial {
        FixVignetteRadial {
            coefficients: self.fit_scaled(|radius| curve.at(radius) - 1.0, 2),
            center: self.center,
        }
    }

    fn fit<const N: usize>(&self, value: impl Fn(f64) -> f64) -> [f64; N] {
        self.fit_scaled(value, 0)
    }

    /// The `c` for which `radius^lowest * (c0 + c1 radius² + c2 radius⁴ + …)` is closest to
    /// `value`, a function of the curves' radius. A sample counts by its radius, as that many
    /// pixels lie there.
    fn fit_scaled<const N: usize>(&self, value: impl Fn(f64) -> f64, lowest: i32) -> [f64; N] {
        let mut normal = [[0.0; N]; N];
        let mut right = [0.0; N];
        for index in 1..=FIT_SAMPLES {
            let radius = self.developed_radius * index as f64 / FIT_SAMPLES as f64;
            let target = value(radius * self.curve_reach);
            let basis: [f64; N] =
                std::array::from_fn(|power| radius.powi(lowest + 2 * power as i32));
            for row in 0..N {
                for column in 0..N {
                    normal[row][column] += radius * basis[row] * basis[column];
                }
                right[row] += radius * basis[row] * target;
            }
        }
        solve(normal, right)
    }
}

/// Solve a symmetric positive definite system by Gaussian elimination.
fn solve<const N: usize>(mut matrix: [[f64; N]; N], mut right: [f64; N]) -> [f64; N] {
    for pivot in 0..N {
        let pivot_row = matrix[pivot];
        for row in pivot + 1..N {
            let factor = matrix[row][pivot] / pivot_row[pivot];
            for (value, above) in matrix[row].iter_mut().zip(pivot_row) {
                *value -= factor * above;
            }
            right[row] -= factor * right[pivot];
        }
    }
    for row in (0..N).rev() {
        let known: f64 = (row + 1..N)
            .map(|column| matrix[row][column] * right[column])
            .sum();
        right[row] = (right[row] - known) / matrix[row][row];
    }
    right
}

fn warp_list(warp: &WarpRectilinear) -> Vec<u8> {
    let mut parameters = (warp.planes.len() as u32).to_be_bytes().to_vec();
    for plane in &warp.planes {
        push_doubles(&mut parameters, &plane.radial);
        push_doubles(&mut parameters, &plane.tangential);
    }
    push_doubles(&mut parameters, &warp.center);
    opcode_list(WARP_RECTILINEAR, &parameters)
}

fn vignette_list(vignette: &FixVignetteRadial) -> Vec<u8> {
    let mut parameters = Vec::new();
    push_doubles(&mut parameters, &vignette.coefficients);
    push_doubles(&mut parameters, &vignette.center);
    opcode_list(FIX_VIGNETTE_RADIAL, &parameters)
}

/// A list of one opcode. Opcode lists are big-endian whatever the byte order of the file.
fn opcode_list(id: u32, parameters: &[u8]) -> Vec<u8> {
    let header = [1, id, OPCODE_VERSION, OPTIONAL, parameters.len() as u32];
    let mut list = header.map(u32::to_be_bytes).concat();
    list.extend(parameters);
    list
}

fn push_doubles(bytes: &mut Vec<u8>, values: &[f64]) {
    bytes.extend(values.iter().flat_map(|value| value.to_be_bytes()));
}

#[cfg(test)]
mod tests {
    use super::super::dng::{correction, opcodes, parse_vignette, parse_warp};
    use super::super::{ChromaticCurves, EmbeddedCorrectionSource};
    use super::*;

    /// A sensor whose crop is off-centre in its active area.
    const ACTIVE: ImageRect = ImageRect {
        x: 12,
        y: 20,
        width: 6048,
        height: 4024,
    };
    const CROP: ImageRect = ImageRect {
        x: 24,
        y: 28,
        width: 6000,
        height: 4000,
    };

    fn read_back(opcode_lists: &DngOpcodes) -> EmbeddedLensCorrection {
        let parameters = |list: &Option<Vec<u8>>, id| {
            let list = list.as_deref()?;
            let listed = opcodes(list);
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].0, id);
            Some(listed[0].1.to_vec())
        };
        let warp = parameters(&opcode_lists.list_3, WARP_RECTILINEAR)
            .map(|bytes| parse_warp(&bytes).expect("warp"));
        let vignette = parameters(&opcode_lists.list_2, FIX_VIGNETTE_RADIAL)
            .map(|bytes| parse_vignette(&bytes).expect("vignette"));
        correction(warp.as_ref(), vignette.as_ref()).expect("correction")
    }

    /// 16 knots placed like Sony's.
    fn sony_curve(value: impl Fn(f64) -> f64) -> RadialCurve {
        RadialCurve {
            knots: (0..16)
                .map(|index| {
                    let radius = (f64::from(index) + 0.5) / 15.0;
                    [radius as f32, value(radius) as f32]
                })
                .collect(),
        }
    }

    #[test]
    fn sony_curves_survive_as_opcodes_around_the_crop_centre() {
        // A wide-angle zoom: strong barrel distortion that bends back, 2 stops of vignetting.
        let source = EmbeddedLensCorrection {
            source: EmbeddedCorrectionSource::SonyArw,
            frame: RadialFrame::FrameCenter,
            distortion: Some(sony_curve(|r| 1.0 - 0.09 * r * r + 0.03 * r.powi(4))),
            chromatic_aberration: Some(ChromaticCurves {
                red: sony_curve(|r| 1.0 + 4e-4 * r),
                blue: sony_curve(|r| 1.0 - 3e-4 * r * r),
            }),
            vignetting: Some(sony_curve(|r| 1.0 + 0.8 * r * r + 2.2 * r.powi(6))),
        };
        let read = read_back(&dng_opcodes(&source, ACTIVE, CROP));

        let RadialFrame::ActiveArea { center_x, center_y } = read.frame else {
            panic!("DNG corrections lie in the active area");
        };
        // The crop's centre, 3024 and 2028 pixels from the sensor's corner.
        assert!((center_x * 6048.0 + 12.0 - 3024.0).abs() < 1e-9);
        assert!((center_y * 4024.0 + 20.0 - 2028.0).abs() < 1e-9);

        let half_diagonal = 3000.0_f64.hypot(2000.0);
        let reach = (3024.0_f64 - 12.0)
            .max(6060.0 - 3024.0)
            .hypot((4044.0_f64 - 2028.0).max(2008.0));
        let largest = |difference: &dyn Fn(f64, f64) -> f64| {
            (0..=1000)
                .map(|index| f64::from(index) / 1000.0)
                .map(|radius| difference(radius, radius * half_diagonal / reach).abs())
                .fold(0.0, f64::max)
        };
        let pair = |curves: &EmbeddedLensCorrection| {
            let chromatic = curves.chromatic_aberration.clone().expect("chromatic");
            (curves.distortion.clone().expect("distortion"), chromatic)
        };
        let ((warp, chromatic), (read_warp, read_chromatic)) = (pair(&source), pair(&read));
        let pixels = |from: &RadialCurve, to: &RadialCurve| {
            largest(&|own, dng| (from.at(own) - to.at(dng)) * own * half_diagonal)
        };
        // Pixels of a 24 MP photo.
        assert!(pixels(&warp, &read_warp) < 0.3);
        assert!(pixels(&chromatic.red, &read_chromatic.red) < 0.2);
        assert!(pixels(&chromatic.blue, &read_chromatic.blue) < 0.2);
        let (gain, read_gain) = (
            source.vignetting.expect("vignetting"),
            read.vignetting.expect("vignetting"),
        );
        assert!(largest(&|own, dng| gain.at(own) / read_gain.at(dng) - 1.0) < 0.01);
    }

    #[test]
    fn dng_corrections_are_written_back_as_they_were() {
        let polynomial = |r: f64| 1.0 - 0.05 * r * r + 0.01 * r.powi(4);
        let frame = RadialFrame::ActiveArea {
            center_x: 0.48,
            center_y: 0.51,
        };
        let source = EmbeddedLensCorrection {
            source: EmbeddedCorrectionSource::Dng,
            frame,
            distortion: Some(RadialCurve::sampled(65, polynomial)),
            chromatic_aberration: None,
            vignetting: None,
        };
        let opcodes = dng_opcodes(&source, ACTIVE, CROP);
        assert!(opcodes.list_2.is_none());
        let read = read_back(&opcodes);
        assert_eq!(read.frame, frame);
        assert!(read.chromatic_aberration.is_none());
        for (read, own) in read
            .distortion
            .expect("distortion")
            .knots
            .iter()
            .zip(source.distortion.expect("distortion").knots)
        {
            assert!((read[1] - own[1]).abs() < 2e-5, "{read:?} {own:?}");
        }
    }
}
