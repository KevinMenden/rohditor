//! Every bound a GPU stage test holds its result to, against the CPU reference.
//!
//! Each entry names the [`Measure`] a comparison uses and the bounds on its statistics, says
//! whether the bound is [`Parity::Rounding`] (the GPU repeats the CPU's arithmetic and only
//! float rounding differs) or [`Parity::Bounded`] (a known, wider divergence that could be
//! tightened later), why it has its value, and the issue or PR that set it. Tests refer to
//! entries by name and check them with [`Comparison::assert_within`], so loosening a bound is a
//! one-line diff here, next to its reason.
//!
//! Units: f32 stages use a [`Measure`] whose per-sample tolerance makes "within it" mean at
//! most 1; display and export entries are in output codes (0-255 for 8-bit, 0-65535 for
//! 16-bit); optics coordinates are in source pixels.
//!
//! Exact parity is asserted with `assert_eq!`, not with an entry here: GPU histogram counts
//! (`histogram.rs`), Opposed's accept and fallback decisions and their diagnostics
//! (`sensor/opposed_tests.rs`), and the detail stage's no-op passes (`capture/detail_tests.rs`).
//!
//! Effect checks ("the stage must visibly act") are not parity bounds and stay in their tests.

use std::fmt;

use rohditor_core::OutputBitDepth;

use super::{Comparison, Measure};

/// How close an entry's bound is to what the arithmetic allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Parity {
    /// The GPU repeats the CPU arithmetic; only f32 or output rounding differs.
    Rounding,
    /// Bounded divergence: the GPU can take a different discrete decision or a different
    /// precision path, so the bound is wider than rounding. A candidate for tightening.
    Bounded,
}

/// How many samples may exceed a tolerance's outlier threshold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum OutlierBudget {
    /// At most this fraction of all compared samples.
    Fraction(f64),
    /// At most this many samples.
    Samples(usize),
}

/// Samples over `over` are outliers; at most `budget` of them are allowed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Outliers {
    pub(crate) over: f64,
    pub(crate) budget: OutlierBudget,
}

/// One named bound on a [`Comparison`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Tolerance {
    pub(crate) name: &'static str,
    /// The measure the comparison must use.
    pub(crate) measure: Measure,
    /// Largest allowed difference, in measure units. With [`Self::outliers`] it is the cap
    /// on the outliers.
    pub(crate) max: f64,
    /// Largest allowed mean difference.
    pub(crate) mean: Option<f64>,
    /// Largest allowed `|GPU - CPU|`, whatever the measure.
    pub(crate) max_absolute: Option<f64>,
    pub(crate) outliers: Option<Outliers>,
    pub(crate) parity: Parity,
    pub(crate) reason: &'static str,
    /// The issue or PR that set or last changed the bound.
    pub(crate) source: &'static str,
}

impl Tolerance {
    /// The fields most entries leave at their default.
    const BASE: Self = Self {
        name: "",
        measure: Measure::Absolute,
        max: 0.0,
        mean: None,
        max_absolute: None,
        outliers: None,
        parity: Parity::Rounding,
        reason: "",
        source: "",
    };

    /// Whether `comparison` meets every bound.
    pub(crate) fn holds(&self, comparison: &Comparison) -> bool {
        comparison.max() <= self.max
            && self.mean.is_none_or(|mean| comparison.mean() <= mean)
            && self
                .max_absolute
                .is_none_or(|max| comparison.max_absolute() <= max)
            && self.outliers.is_none_or(|outliers| {
                let over = comparison.count_over(outliers.over);
                match outliers.budget {
                    OutlierBudget::Fraction(fraction) => {
                        over as f64 <= fraction * comparison.samples() as f64
                    }
                    OutlierBudget::Samples(samples) => over <= samples,
                }
            })
    }

    /// This tolerance with its per-sample tolerance widened by `factor`. Demosaicing runs on
    /// the white-balanced mosaic, so f32 differences grow by the largest inverse balance gain
    /// when the result is scaled back to camera values.
    pub(crate) fn scaled(self, factor: f32) -> Self {
        let factor = f64::from(factor);
        let measure = match self.measure {
            Measure::Tolerance { absolute, relative } => Measure::Tolerance {
                absolute: absolute * factor,
                relative: relative * factor,
            },
            Measure::MagnitudeTolerance(tolerance) => {
                Measure::MagnitudeTolerance(tolerance * factor)
            }
            measure => panic!("{measure:?} has no per-sample tolerance to scale"),
        };
        Self { measure, ..self }
    }
}

impl fmt::Display for Tolerance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (max {}", self.name, self.max)?;
        if let Some(mean) = self.mean {
            write!(f, ", mean {mean}")?;
        }
        if let Some(max) = self.max_absolute {
            write!(f, ", max |GPU - CPU| {max}")?;
        }
        if let Some(outliers) = self.outliers {
            match outliers.budget {
                OutlierBudget::Fraction(fraction) => {
                    write!(
                        f,
                        ", at most {fraction:e} of samples over {}",
                        outliers.over
                    )?;
                }
                OutlierBudget::Samples(samples) => {
                    write!(f, ", at most {samples} samples over {}", outliers.over)?;
                }
            }
        }
        write!(f, "; {:?}, {})", self.parity, self.source)
    }
}

/// The f32 parity tolerance of the reconstruction and detail stages,
/// `2e-5 + 2e-5 * |expected|`.
pub(crate) const F32_PARITY: Measure = Measure::Tolerance {
    absolute: 2e-5,
    relative: 2e-5,
};

// ---- Sensor: normalization, highlights, demosaic -------------------------------------------

/// Raw normalization, Clip and highlight Off on the GPU.
pub(crate) const NORMALIZATION: Tolerance = Tolerance {
    name: "NORMALIZATION",
    measure: Measure::MagnitudeTolerance(1.0e-6),
    max: 1.0,
    reason: "Normalized samples can exceed 1.0 (e.g. 72.48), where one f32 ULP is already \
             ~7.6e-6, so the bound is relative above 1.0 and absolute below it.",
    source: "initial GPU normalization port",
    ..Tolerance::BASE
};

/// Opposed highlight reconstruction on synthetic mosaics.
pub(crate) const OPPOSED: Tolerance = Tolerance {
    name: "OPPOSED",
    measure: Measure::MagnitudeTolerance(1.0e-6),
    max: 1.0,
    reason: "The estimate uses cbrt, log2 and a division, which WGSL computes to a few ULP \
             rather than correctly rounded; lavapipe lands within 2e-7.",
    source: "#34",
    ..Tolerance::BASE
};

/// MHC, RCD and AMaZE on synthetic mosaics without near-ties (flat, gradient, clipped and
/// RCD's noisy patterns), and the reconstruction probes.
pub(crate) const DEMOSAIC: Tolerance = Tolerance {
    name: "DEMOSAIC",
    measure: F32_PARITY,
    max: 1.0,
    reason: "Same arithmetic as the CPU; fused multiply-adds and division differ by a few ULP. \
             Scaled by the inverse balance gain when the mosaic is white-balanced.",
    source: "initial MHC/RCD port, #56 (AMaZE)",
    ..Tolerance::BASE
};

/// RCD on the extreme `[0, 65535]` pattern, normalized values up to about 64.
pub(crate) const RCD_EXTREME_VALUES: Tolerance = Tolerance {
    name: "RCD_EXTREME_VALUES",
    max: 5.0,
    parity: Parity::Bounded,
    reason: "Fused multiply-add differences grow with the values: on Apple Metal 162 of 4.4M \
             samples exceed 1, all in this pattern, worst 3.7x the tolerance.",
    source: "#303, #342",
    ..DEMOSAIC
};

/// AMaZE on noisy synthetic mosaics.
pub(crate) const AMAZE_NOISY: Tolerance = Tolerance {
    name: "AMAZE_NOISY",
    max: f64::INFINITY,
    max_absolute: Some(4e-3),
    outliers: Some(Outliers {
        over: 1.0,
        budget: OutlierBudget::Fraction(1.0 / 200.0),
    }),
    parity: Parity::Bounded,
    reason: "AMaZE takes threshold decisions on cancelling f32 variances; on noise a few ULP can \
             flip one. Isolated flipped samples are allowed, each within 4e-3.",
    source: "#56",
    ..DEMOSAIC
};

/// RCD and MHC on a 24 MP photograph (DSC00851) after Clip.
pub(crate) const DEMOSAIC_PHOTO: Tolerance = Tolerance {
    name: "DEMOSAIC_PHOTO",
    max: f64::INFINITY,
    max_absolute: Some(5e-3),
    outliers: Some(Outliers {
        over: 1.0,
        budget: OutlierBudget::Fraction(1e-5),
    }),
    parity: Parity::Bounded,
    reason: "Directional decisions can flip on f32 rounding; measured on DSC00851, RCD has a \
             cluster of 84 samples with max error 1.8e-3.",
    source: "#16, #144",
    ..DEMOSAIC
};

/// AMaZE on a 24 MP photograph (DSC00851) after Clip.
pub(crate) const AMAZE_PHOTO: Tolerance = Tolerance {
    name: "AMAZE_PHOTO",
    outliers: Some(Outliers {
        over: 1.0,
        budget: OutlierBudget::Fraction(5e-5),
    }),
    reason: "AMaZE takes many more threshold decisions than RCD: about 1.2k isolated samples \
             (1.6e-5 of all) with max error 3.2e-3 on DSC00851.",
    source: "#56",
    ..DEMOSAIC_PHOTO
};

/// Bilinear, MHC and RCD, with highlights Off and Clip, across the private qualification corpus.
pub(crate) const SENSOR_QUALIFICATION: Tolerance = Tolerance {
    name: "SENSOR_QUALIFICATION",
    reason: "The corpus-wide gate of the sensor pipeline: as DEMOSAIC_PHOTO.",
    source: "#144",
    ..DEMOSAIC_PHOTO
};

// ---- Detail: capture sharpening, false color, noise reduction ------------------------------

/// Capture sharpening, alone and through the capture bridge.
pub(crate) const CAPTURE: Tolerance = Tolerance {
    name: "CAPTURE",
    measure: F32_PARITY,
    max: 1.0,
    reason: "Same arithmetic as the CPU in f32.",
    source: "initial capture sharpening port",
    ..Tolerance::BASE
};

/// The detail stage (false color, chroma and luma noise reduction) on a fixture image.
pub(crate) const DETAIL: Tolerance = Tolerance {
    name: "DETAIL",
    measure: Measure::Relative,
    max: 1e-4,
    reason: "Long f32 window sums; the GPU's summation order differs from the CPU's.",
    source: "#98",
    ..Tolerance::BASE
};

/// The detail stage fed by the resident GPU demosaic.
pub(crate) const DETAIL_AFTER_DEMOSAIC: Tolerance = Tolerance {
    name: "DETAIL_AFTER_DEMOSAIC",
    max: 1e-3,
    parity: Parity::Bounded,
    reason: "The input is the GPU's own demosaic, whose f32 differences pass through the \
             stage's nonlinear weights.",
    ..DETAIL
};

// ---- Spatial: reduction, optics, defringe --------------------------------------------------

/// Preview reduction of the resident camera source without capture sharpening.
pub(crate) const SPATIAL_REDUCTION: Tolerance = Tolerance {
    name: "SPATIAL_REDUCTION",
    measure: Measure::Tolerance {
        absolute: 2.0e-6,
        relative: 2.0e-6,
    },
    max: 1.0,
    reason: "Box reduction in f32; only summation order differs.",
    source: "initial optics port",
    ..Tolerance::BASE
};

/// Preview reduction after capture sharpening, and the optics materialization without
/// reduction.
pub(crate) const SPATIAL_CAPTURE: Tolerance = Tolerance {
    name: "SPATIAL_CAPTURE",
    measure: Measure::Tolerance {
        absolute: 4.0e-5,
        relative: 4.0e-5,
    },
    reason: "Capture sharpening's own f32 differences (CAPTURE) carried through the reduction.",
    ..SPATIAL_REDUCTION
};

/// Lens correction (distortion, vignetting, chromatic aberration) on the synthetic fixture.
pub(crate) const OPTICS: Tolerance = Tolerance {
    name: "OPTICS",
    measure: Measure::Tolerance {
        absolute: 2.0e-4,
        relative: 2.0e-4,
    },
    max: 1.0,
    parity: Parity::Bounded,
    reason: "Lensfun resolves the model in f64 and WGSL runs the same Newton path in f32, so \
             resample positions differ (see OPTICS_COORDINATES).",
    source: "initial optics port",
    ..Tolerance::BASE
};

/// Lens correction source coordinates of the synthetic fixture, in source pixels.
pub(crate) const OPTICS_COORDINATES: Tolerance = Tolerance {
    name: "OPTICS_COORDINATES",
    measure: Measure::Absolute,
    max: 2.0e-4,
    parity: Parity::Bounded,
    reason: "f64 Lensfun coordinates against the f32 WGSL Newton solve.",
    source: "initial optics port",
    ..Tolerance::BASE
};

/// Lens correction source coordinates of a real profile on a 24 MP photograph.
pub(crate) const OPTICS_COORDINATES_PHOTO: Tolerance = Tolerance {
    name: "OPTICS_COORDINATES_PHOTO",
    max: 1.0e-3,
    reason: "As OPTICS_COORDINATES, with a real profile's larger coordinates and stronger \
             distortion; paired with OPTICS_PHOTO on the output.",
    ..OPTICS_COORDINATES
};

/// The fractional preview of a lens-corrected 24 MP photograph.
pub(crate) const OPTICS_PHOTO: Tolerance = Tolerance {
    name: "OPTICS_PHOTO",
    measure: Measure::Tolerance {
        absolute: 2.0e-3,
        relative: 2.0e-4,
    },
    max: 1.0,
    parity: Parity::Bounded,
    reason: "OPTICS_COORDINATES_PHOTO's position differences resample real texture.",
    source: "initial optics port",
    ..Tolerance::BASE
};

/// Defringe without lens correction.
pub(crate) const DEFRINGE: Tolerance = Tolerance {
    name: "DEFRINGE",
    measure: Measure::Relative,
    max: 1.0e-5,
    reason: "The port itself in f32: 4.1e-7 on Apple Metal.",
    source: "#350",
    ..Tolerance::BASE
};

/// Defringe after lens correction.
pub(crate) const DEFRINGE_WITH_OPTICS: Tolerance = Tolerance {
    name: "DEFRINGE_WITH_OPTICS",
    max: 5.0e-4,
    parity: Parity::Bounded,
    reason: "The optics resample's drift (OPTICS), 2.3e-4 on Apple Metal and 2.4e-4 on \
             lavapipe, passed on with some gain where the green coverage fades the correction: \
             3.42e-4 on Apple Metal.",
    source: "#303, #314, #342",
    ..DEFRINGE
};

/// Spot heal and clone (`retouch/`) on a working-space image.
pub(crate) const RETOUCH: Tolerance = Tolerance {
    name: "RETOUCH",
    measure: Measure::Relative,
    max: 1.0e-5,
    reason: "The port itself in f32, with the GPU's own exp and log in the heal: 1.0e-7 on \
             lavapipe.",
    source: "#441",
    ..Tolerance::BASE
};

/// The retouched working base of a preview: reduction, camera color conversion and spots.
pub(crate) const RETOUCHED_PREVIEW: Tolerance = Tolerance {
    name: "RETOUCHED_PREVIEW",
    measure: Measure::Tolerance {
        absolute: 2.0e-5,
        relative: 2.0e-5,
    },
    reason: "SPATIAL_REDUCTION, then the camera matrix and, at most, sRGB-encoded profile tables \
             with the GPU's own pow: 8.0e-6 on lavapipe.",
    source: "#441",
    ..SPATIAL_REDUCTION
};

/// Fit-to-view display of lens-corrected photographs in the private spatial qualification.
pub(crate) const SPATIAL_QUALIFICATION_FIT: Tolerance = Tolerance {
    name: "SPATIAL_QUALIFICATION_FIT",
    measure: Measure::Absolute,
    max: 3.0,
    parity: Parity::Bounded,
    reason: "OPTICS_PHOTO's differences after reduction, tone and 8-bit display rounding.",
    source: "initial optics port",
    ..Tolerance::BASE
};

/// Source 1:1 display of lens-corrected photographs in the private spatial qualification.
pub(crate) const SPATIAL_QUALIFICATION_SOURCE: Tolerance = Tolerance {
    name: "SPATIAL_QUALIFICATION_SOURCE",
    max: 32.0,
    outliers: Some(Outliers {
        over: 3.0,
        budget: OutlierBudget::Samples(256),
    }),
    reason: "Source 1:1 exposes the f64 Lensfun against f32 WGSL coordinate rounding at \
             isolated high-contrast cubic samples. The gate keeps a maximum and a population \
             bound, and the test writes the worst crop for visual review.",
    ..SPATIAL_QUALIFICATION_FIT
};

// ---- Preview: color, masks, geometry, display ----------------------------------------------

/// The 8-bit display readback of a preview against the CPU display image, in sRGB codes.
pub(crate) const DISPLAY: Tolerance = Tolerance {
    name: "DISPLAY",
    measure: Measure::Absolute,
    max: 2.0,
    reason: "f32 differences from the stages before can round an 8-bit code either way, on \
             either side.",
    source: "initial preview port",
    ..Tolerance::BASE
};

/// The working-linear RGBA16F frame of the color stages against the CPU.
pub(crate) const COLOR_WORKING_LINEAR: Tolerance = Tolerance {
    name: "COLOR_WORKING_LINEAR",
    measure: Measure::Tolerance {
        absolute: 2.0e-5,
        relative: 0.0015,
    },
    max: 1.0,
    reason: "The upload is lossless, so this isolates the shader math; RGBA16F storage rounds \
             by up to about 0.1% (including device truncation).",
    source: "initial color port",
    ..Tolerance::BASE
};

/// The working-linear RGBA16F frame of the mask stages against the CPU.
pub(crate) const MASK_WORKING_LINEAR: Tolerance = Tolerance {
    name: "MASK_WORKING_LINEAR",
    measure: Measure::Tolerance {
        absolute: 2.0e-4,
        relative: 0.003,
    },
    reason: "COLOR_WORKING_LINEAR's RGBA16F rounding plus 16-bit mask coverage, 1/131070 of a \
             mask.",
    source: "#130",
    ..COLOR_WORKING_LINEAR
};

/// The shaders' fractional resampling at homography seams against the CPU sampler.
pub(crate) const GEOMETRY_RESAMPLE: Tolerance = Tolerance {
    name: "GEOMETRY_RESAMPLE",
    measure: Measure::Absolute,
    max: 2e-5,
    reason: "Bilinear weights in f32 on both sides.",
    source: "#320",
    ..Tolerance::BASE
};

// ---- Export --------------------------------------------------------------------------------

/// 8-bit exports of synthetic frames.
pub(crate) const EXPORT_8_BIT: Tolerance = Tolerance {
    name: "EXPORT_8_BIT",
    measure: Measure::Absolute,
    max: 2.0,
    mean: Some(0.1),
    reason: "As DISPLAY, and almost every sample is exact.",
    source: "initial export port",
    ..Tolerance::BASE
};

/// 16-bit exports of synthetic frames.
pub(crate) const EXPORT_16_BIT: Tolerance = Tolerance {
    name: "EXPORT_16_BIT",
    max: 16.0,
    mean: Some(1.0),
    reason: "f32 differences reach 16-bit codes: 16 codes is 1/16 of an 8-bit code.",
    source: "#31",
    ..EXPORT_8_BIT
};

/// The synthetic export tolerance of `depth`.
pub(crate) fn export(depth: OutputBitDepth) -> &'static Tolerance {
    match depth {
        OutputBitDepth::Eight => &EXPORT_8_BIT,
        OutputBitDepth::Sixteen => &EXPORT_16_BIT,
    }
}

/// 8-bit exports of the band, precision and geometry matrix (every orientation, the control
/// recipes, with and without dithering).
pub(crate) const EXPORT_MATRIX_8_BIT: Tolerance = Tolerance {
    name: "EXPORT_MATRIX_8_BIT",
    mean: None,
    reason: "As EXPORT_8_BIT; the matrix bounds only the maximum.",
    ..EXPORT_8_BIT
};

/// 16-bit exports of the band, precision and geometry matrix.
pub(crate) const EXPORT_MATRIX_16_BIT: Tolerance = Tolerance {
    name: "EXPORT_MATRIX_16_BIT",
    mean: None,
    reason: "As EXPORT_16_BIT; the matrix bounds only the maximum.",
    ..EXPORT_16_BIT
};

/// The matrix export tolerance of `depth`.
pub(crate) fn export_matrix(depth: OutputBitDepth) -> &'static Tolerance {
    match depth {
        OutputBitDepth::Eight => &EXPORT_MATRIX_8_BIT,
        OutputBitDepth::Sixteen => &EXPORT_MATRIX_16_BIT,
    }
}

/// 8-bit straightened exports with local detail.
pub(crate) const EXPORT_STRAIGHTENED_8_BIT: Tolerance = Tolerance {
    name: "EXPORT_STRAIGHTENED_8_BIT",
    max: 16.0,
    parity: Parity::Bounded,
    reason: "Straightening resamples the camera color on the GPU and the finished image on the \
             CPU, which differ at strong detail: at most 7 codes, mean 0.022, on lavapipe.",
    source: "#312",
    ..EXPORT_8_BIT
};

/// A 16-bit GPU export with a detail setting in a mask over the whole photo, against the GPU
/// export with the same setting for the photo.
pub(crate) const LOCAL_MATCHES_GLOBAL_DETAIL: Tolerance = Tolerance {
    name: "LOCAL_MATCHES_GLOBAL_DETAIL",
    max: 2.0,
    mean: None,
    reason: "The copy is the same developed image, sampled at the same positions; only the \
             blend's rounding differs.",
    source: "#312",
    ..EXPORT_16_BIT
};

/// The GPU preview display against the GPU 8-bit export of the same frame.
pub(crate) const PREVIEW_MATCHES_EXPORT: Tolerance = Tolerance {
    name: "PREVIEW_MATCHES_EXPORT",
    measure: Measure::Absolute,
    max: 1.0,
    reason: "Both are the same GPU stages; only the final 8-bit rounding may differ.",
    source: "initial export port",
    ..Tolerance::BASE
};

/// 8-bit resized and output-sharpened exports.
pub(crate) const EXPORT_RESIZED_8_BIT: Tolerance = Tolerance {
    name: "EXPORT_RESIZED_8_BIT",
    measure: Measure::Absolute,
    max: 1.0,
    mean: Some(0.01),
    reason: "Resize and sharpening are linear f32 filters; a sample can round one code off.",
    source: "initial resize and output sharpening port",
    ..Tolerance::BASE
};

/// The resized export tolerance of `depth` (16-bit as EXPORT_16_BIT).
pub(crate) fn export_resized(depth: OutputBitDepth) -> &'static Tolerance {
    match depth {
        OutputBitDepth::Eight => &EXPORT_RESIZED_8_BIT,
        OutputBitDepth::Sixteen => &EXPORT_16_BIT,
    }
}

/// The extended-range (HDR) rendition of a gain-map export, read back as linear f32.
pub(crate) const EXPORT_EXTENDED_LINEAR: Tolerance = Tolerance {
    name: "EXPORT_EXTENDED_LINEAR",
    measure: Measure::Tolerance {
        absolute: 1.0e-4,
        relative: 1.0e-3,
    },
    max: 1.0,
    reason: "The same f32 stages as the 8-bit export, without its quantization to hide \
             rounding. On Metal the worst sample is 0.38 of this bound: values near zero \
             after chroma compression (|GPU - CPU| up to 9e-5 absolute on values up to the \
             headroom).",
    source: "#109",
    ..Tolerance::BASE
};

/// The extended-range (HDR) rendition of the preview, in half floats.
pub(crate) const PREVIEW_EXTENDED_LINEAR: Tolerance = Tolerance {
    name: "PREVIEW_EXTENDED_LINEAR",
    measure: Measure::Tolerance {
        absolute: 1.0e-4,
        relative: 2.0e-3,
    },
    reason: "EXPORT_EXTENDED_LINEAR, plus RGBA16F storage, which rounds by up to about 0.1% \
             (including device truncation).",
    source: "#359",
    ..EXPORT_EXTENDED_LINEAR
};

/// The gain map of a gain-map export, in 8-bit map codes.
pub(crate) const GAIN_MAP: Tolerance = Tolerance {
    name: "GAIN_MAP",
    measure: Measure::Absolute,
    max: 2.0,
    mean: Some(0.05),
    reason: "One implementation (rohditor-gainmap) on both sides, from the 8-bit base and the \
             f32 rendition, so only their rounding reaches the map: on Metal at most one code \
             (on 0.3% of the samples) for the parity fixture, two at 24 MP.",
    source: "#109",
    ..Tolerance::BASE
};

/// 16-bit exports with a LUT.
pub(crate) const EXPORT_LUT_16_BIT: Tolerance = Tolerance {
    name: "EXPORT_LUT_16_BIT",
    mean: Some(0.5),
    reason: "The same tetrahedral lookup in the same f32 table; the sRGB curve before and after \
             it uses the GPU's own pow. The LUT passes on the differences of EXPORT_16_BIT, \
             scaled by its slope. On lavapipe at most 1 code, mean 6e-3; trilinear filtering \
             would be off by hundreds.",
    source: "#563",
    ..EXPORT_16_BIT
};

/// The extended-range (HDR) rendition with a LUT, read back as linear f32.
pub(crate) const EXPORT_LUT_EXTENDED: Tolerance = Tolerance {
    name: "EXPORT_LUT_EXTENDED",
    reason: "As EXPORT_LUT_16_BIT, without its quantization, and scaled into the table's range and \
             back above 1.0. On lavapipe the worst sample is 0.005 of this bound (|GPU - CPU| \
             2.4e-6); it stays as wide as EXPORT_EXTENDED_LINEAR for the stages before the LUT.",
    source: "#563",
    ..EXPORT_EXTENDED_LINEAR
};

/// 8-bit full-resolution exports of the private photographs.
pub(crate) const EXPORT_PHOTO_8_BIT: Tolerance = Tolerance {
    name: "EXPORT_PHOTO_8_BIT",
    max: 64.0,
    outliers: Some(Outliers {
        over: 2.0,
        budget: OutlierBudget::Fraction(1e-5),
    }),
    parity: Parity::Bounded,
    reason: "A 1-ULP difference can flip a discrete decision (RCD direction, the chroma \
             compression clamp) at edges and gamut boundaries. Next to the sRGB black clip the \
             curve's steep toe moves such a pixel by about 40 codes (RCD on DSC01166 and \
             DSC03687, RX 9070 XT); the cap only guards against gross errors.",
    source: "#16, #17, #147",
    ..EXPORT_8_BIT
};

/// 16-bit full-resolution exports of the private photographs.
pub(crate) const EXPORT_PHOTO_16_BIT: Tolerance = Tolerance {
    name: "EXPORT_PHOTO_16_BIT",
    max: 16384.0,
    outliers: Some(Outliers {
        over: 16.0,
        budget: OutlierBudget::Fraction(1e-5),
    }),
    reason: "As EXPORT_PHOTO_8_BIT, in 16-bit codes.",
    ..EXPORT_PHOTO_8_BIT
};

/// The full-resolution photo export tolerance of `depth`.
pub(crate) fn export_photo(depth: OutputBitDepth) -> &'static Tolerance {
    match depth {
        OutputBitDepth::Eight => &EXPORT_PHOTO_8_BIT,
        OutputBitDepth::Sixteen => &EXPORT_PHOTO_16_BIT,
    }
}

/// 8-bit exports with masks across orientations, sizes and crops.
pub(crate) const EXPORT_MASKS_8_BIT: Tolerance = Tolerance {
    name: "EXPORT_MASKS_8_BIT",
    mean: Some(0.05),
    reason: "As EXPORT_8_BIT.",
    source: "#130",
    ..EXPORT_8_BIT
};

/// 16-bit exports with masks across orientations, sizes and crops.
pub(crate) const EXPORT_MASKS_16_BIT: Tolerance = Tolerance {
    name: "EXPORT_MASKS_16_BIT",
    max: 512.0,
    mean: Some(1.0),
    outliers: Some(Outliers {
        over: 160.0,
        budget: OutlierBudget::Fraction(1e-4),
    }),
    parity: Parity::Bounded,
    reason: "The unmasked pipeline already differs by up to 26 codes on the near-zero channel \
             of saturated pixels, and a mask's gain amplifies that. Metal's fused multiply-adds \
             put 4 of 177,891 sharpened samples over 160 (max 264), unsharpened max 148; \
             lavapipe's max is 175. The mask maths is pinned by EXPORT_MASKS_AFTER_SENSOR.",
    source: "#130, #303, #342",
    ..EXPORT_8_BIT
};

/// The mask export tolerance of `depth`.
pub(crate) fn export_masks(depth: OutputBitDepth) -> &'static Tolerance {
    match depth {
        OutputBitDepth::Eight => &EXPORT_MASKS_8_BIT,
        OutputBitDepth::Sixteen => &EXPORT_MASKS_16_BIT,
    }
}

/// 8-bit masked exports from a CPU-demosaiced source, which isolates the mask maths.
pub(crate) const EXPORT_MASKS_AFTER_SENSOR_8_BIT: Tolerance = Tolerance {
    name: "EXPORT_MASKS_AFTER_SENSOR_8_BIT",
    measure: Measure::Absolute,
    max: 1.0,
    reason: "Mask coverage and blending in f32; one 8-bit rounding.",
    source: "#130",
    ..Tolerance::BASE
};

/// 16-bit masked exports from a CPU-demosaiced source.
pub(crate) const EXPORT_MASKS_AFTER_SENSOR_16_BIT: Tolerance = Tolerance {
    name: "EXPORT_MASKS_AFTER_SENSOR_16_BIT",
    max: 16.0,
    reason: "As EXPORT_16_BIT.",
    ..EXPORT_MASKS_AFTER_SENSOR_8_BIT
};

/// The mask export tolerance without sensor differences of `depth`.
pub(crate) fn export_masks_after_sensor(depth: OutputBitDepth) -> &'static Tolerance {
    match depth {
        OutputBitDepth::Eight => &EXPORT_MASKS_AFTER_SENSOR_8_BIT,
        OutputBitDepth::Sixteen => &EXPORT_MASKS_AFTER_SENSOR_16_BIT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlier_budgets_and_scaling() {
        let expected = [0.0_f32; 10];
        let mut actual = expected;
        actual[3] = 3.0;
        let comparison = Comparison::new(&actual, &expected, Measure::Absolute);
        let budget = |budget| Tolerance {
            max: 4.0,
            outliers: Some(Outliers { over: 2.0, budget }),
            ..Tolerance::BASE
        };
        assert!(budget(OutlierBudget::Samples(1)).holds(&comparison));
        assert!(!budget(OutlierBudget::Samples(0)).holds(&comparison));
        assert!(budget(OutlierBudget::Fraction(0.1)).holds(&comparison));
        assert!(!budget(OutlierBudget::Fraction(0.09)).holds(&comparison));
        assert_eq!(
            DEMOSAIC.scaled(2.0).measure,
            Measure::Tolerance {
                absolute: 4e-5,
                relative: 4e-5
            }
        );
    }
}
