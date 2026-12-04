//! Components resolved to pixel space for a renderer that evaluates the maths itself.
//!
//! [`PreparedMask`](crate::PreparedMask) evaluates a layer on the CPU. The GPU colour pass runs
//! the same formulas in a shader, so it takes the same resolved numbers from here instead of
//! deriving them a second time. Brushes and raster masks are the exception: they stay on the CPU
//! and reach the shader as coverage planes, rasterized with [`PlaneCoverage`](crate::PlaneCoverage).

use rohditor_edit::{MaskComponent, MaskMode, MaskShape};

use crate::color_range::{LIGHTNESS_WEIGHT, PreparedColor};
use crate::linear::PreparedLinear;
use crate::luminance::PreparedLuminance;
use crate::radial::PreparedRadial;
use crate::{MaskError, MaskFrame};

/// One component's combine mode, inversion and resolved shape.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedComponent {
    pub mode: MaskMode,
    pub invert: bool,
    pub shape: ResolvedShape,
}

/// The parameters of each shape, with the meaning documented on its CPU evaluator.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedShape {
    Linear {
        start: [f32; 2],
        direction: [f32; 2],
    },
    Radial {
        center: [f32; 2],
        cos: f32,
        sin: f32,
        inv_radius_x: f32,
        inv_radius_y: f32,
        feather: f32,
    },
    /// Read from a coverage plane (a brush or a raster mask) instead of being evaluated from
    /// parameters.
    Plane,
    Luminance {
        low: f32,
        high: f32,
        feather_low: f32,
        feather_high: f32,
    },
    Color {
        samples: Vec<[f32; 3]>,
        lightness_weight: f32,
        inner: f32,
        outer: f32,
    },
}

/// Resolves one component for `frame`. Brush strokes and raster maps are not touched, so this stays
/// cheap enough to run for every render; [`PlaneCoverage::prepare`](crate::PlaneCoverage::prepare)
/// reports a degenerate one.
///
/// # Errors
/// [`MaskError`] for values that would produce NaN alpha.
pub fn resolve_component(
    component: &MaskComponent,
    frame: MaskFrame,
) -> Result<ResolvedComponent, MaskError> {
    let shape = match &component.shape {
        MaskShape::Linear(gradient) => {
            let linear = PreparedLinear::prepare(gradient, frame)?;
            ResolvedShape::Linear {
                start: linear.start,
                direction: linear.direction,
            }
        }
        MaskShape::Radial(radial) => {
            let radial = PreparedRadial::prepare(radial, frame)?;
            ResolvedShape::Radial {
                center: radial.center,
                cos: radial.cos,
                sin: radial.sin,
                inv_radius_x: radial.inv_radius_x,
                inv_radius_y: radial.inv_radius_y,
                feather: radial.feather,
            }
        }
        MaskShape::Brush(_) | MaskShape::Raster(_) => ResolvedShape::Plane,
        MaskShape::Luminance(range) => {
            let range = PreparedLuminance::prepare(range)?;
            ResolvedShape::Luminance {
                low: range.low,
                high: range.high,
                feather_low: range.feather_low,
                feather_high: range.feather_high,
            }
        }
        MaskShape::Color(range) => {
            let range = PreparedColor::prepare(range)?;
            ResolvedShape::Color {
                lightness_weight: LIGHTNESS_WEIGHT,
                inner: range.inner,
                outer: range.outer,
                samples: range.samples,
            }
        }
    };
    Ok(ResolvedComponent {
        mode: component.mode,
        invert: component.invert,
        shape,
    })
}
