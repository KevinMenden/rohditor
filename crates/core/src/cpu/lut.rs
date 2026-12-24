//! The 3D LUT: the last per-pixel adjustment.

use rohditor_color::{
    LINEAR_REC2020_TO_XYZ_D65, Matrix3, XYZ_D65_TO_LINEAR_SRGB, linear_srgb_to_srgb,
    srgb_to_linear_srgb,
};
use rohditor_lut::CubeLut;

use super::Rendition;
use crate::PipelineError;

/// A LUT prepared for one frame.
///
/// The table is taken to map sRGB-encoded sRGB to sRGB-encoded sRGB, which is what looks for
/// photos expect. A `.cube` file does not say what it is made for, so one for camera log footage
/// gives wrong colors.
pub(super) struct LutStage<'a> {
    lut: &'a CubeLut,
    amount: f32,
    rendition: Rendition,
    to_srgb: Matrix3,
    from_srgb: Matrix3,
}

impl<'a> LutStage<'a> {
    pub(super) fn new(
        lut: &'a CubeLut,
        amount: f32,
        rendition: Rendition,
    ) -> Result<Self, PipelineError> {
        let to_srgb = LINEAR_REC2020_TO_XYZ_D65.then(XYZ_D65_TO_LINEAR_SRGB);
        Ok(Self {
            lut,
            amount,
            rendition,
            to_srgb,
            from_srgb: to_srgb.inverse()?,
        })
    }

    /// Mix the LUT's color for a **Working space** pixel into it, in linear light.
    ///
    /// A LUT only knows colors from 0 to 1 in sRGB. Channels below 0 (colors outside the sRGB
    /// gamut) are clipped in both renditions. Channels above 1.0 depend on the rendition:
    ///
    /// - **SDR** clips them, so a look that ends below white, such as a matte one, holds there.
    /// - **Extended** divides the pixel by its largest channel, which puts it on the edge of the
    ///   LUT's range with its hue kept, and multiplies the LUT's color by the same factor. As a
    ///   color gets brighter, its result grows in proportion and starts from the LUT's value at
    ///   the edge, so highlights stay monotonic and continuous, and a pixel within the range is
    ///   the same in both renditions.
    #[inline]
    pub(super) fn apply(&self, pixel: &mut [f32; 3]) {
        let linear = self.to_srgb.transform(*pixel);
        if linear.iter().any(|value| !value.is_finite()) {
            return;
        }
        let scale = match self.rendition {
            Rendition::Sdr => 1.0,
            Rendition::Extended { .. } => linear.into_iter().fold(1.0, f32::max),
        };
        let encoded = linear.map(|value| linear_srgb_to_srgb((value / scale).clamp(0.0, 1.0)));
        // A table may hold values outside the range it stands for.
        let looked_up = (self.lut.sample(encoded))
            .map(|value| srgb_to_linear_srgb(value.clamp(0.0, 1.0)) * scale);
        let target = self.from_srgb.transform(looked_up);
        for (value, target) in pixel.iter_mut().zip(target) {
            *value += self.amount * (target - *value);
        }
    }
}

/// The display color, in 8-bit sRGB codes, that a LUT makes of each gray from black to white.
pub(crate) fn looks_of_grays(lut: &CubeLut, amount: f32) -> Option<[[u8; 3]; 256]> {
    let stage = LutStage::new(lut, amount, Rendition::Sdr).ok()?;
    Some(std::array::from_fn(|code| {
        // Every channel of a gray is the same in the working space and in sRGB.
        let mut pixel = [srgb_to_linear_srgb(code as f32 / 255.0); 3];
        stage.apply(&mut pixel);
        (stage.to_srgb.transform(pixel))
            .map(|value| (linear_srgb_to_srgb(value.clamp(0.0, 1.0)) * 255.0).round() as u8)
    }))
}
