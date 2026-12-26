//! The noise of a developed photo, kept between developments that differ in their detail settings.
use std::cell::OnceCell;

use rohditor_core::SensorCameraMetadata;
use rohditor_detail::NoiseProfiles;

use crate::GpuPreviewError;

/// Filled when noise reduction first needs the noise; `None` inside for an image too small to
/// profile.
pub(crate) type NoiseSlot = OnceCell<Option<NoiseProfiles>>;

/// Keeps what noise reduction measured on the last photo that
/// [`GpuSensorProcessor::develop`](super::GpuSensorProcessor::develop) got this for.
///
/// The noise is measured on the demosaiced image, before the detail stage writes over it. A detail
/// slider develops the photo again on every step, and local detail once per copy, always with the
/// same noise. Measuring it reads a quarter of the image back and profiles it on the CPU.
///
/// This holds on to the decoded RAW, so drop it with the photo.
#[derive(Default)]
pub struct GpuSensorNoise {
    source: Option<SensorCameraMetadata>,
    slot: NoiseSlot,
}

impl GpuSensorNoise {
    /// The slot for the camera image of `source`, empty if it is another image than before.
    pub(super) fn slot(&mut self, source: &SensorCameraMetadata) -> &NoiseSlot {
        if !self
            .source
            .as_ref()
            .is_some_and(|kept| kept.has_same_camera_image(source))
        {
            *self = Self {
                source: Some(source.clone()),
                slot: NoiseSlot::new(),
            };
        }
        &self.slot
    }

    /// Run `develop` with the slot for `source`. What a failed or cancelled run measured is dropped,
    /// because the camera image is only validated at its end; an earlier measurement stays.
    pub(super) fn develop_with<T>(
        &mut self,
        source: &SensorCameraMetadata,
        develop: impl FnOnce(&NoiseSlot) -> Result<T, GpuPreviewError>,
    ) -> Result<T, GpuPreviewError> {
        let slot = self.slot(source);
        let measured_before = slot.get().is_some();
        let result = develop(slot);
        if result.is_err() && !measured_before {
            self.slot = NoiseSlot::new();
        }
        result
    }

    /// Whether the noise of a photo has been measured.
    #[must_use]
    pub fn is_measured(&self) -> bool {
        self.slot.get().is_some()
    }
}
