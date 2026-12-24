//! Running an export format: one finished **Display RGB** image in, the bytes of a file out.
//!
//! Unlike an adjustment, an encoder gets the whole image in one call, on an instance of its own
//! that is dropped afterwards, so its memory (hundreds of megabytes for a large photo) is not
//! kept. The plugin never sees a path: the caller writes the returned bytes.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rohditor_image::{DisplayColorSpace, DisplayRgbImage};

use crate::bindings::export_types;
use crate::error::RunError;
use crate::manifest::SampleDepth;
use crate::param::{ParamValue, resolve_params};
use crate::plugin::{EPOCH_TICK, MAX_REPORTED_BYTES, Plugin, interrupted, truncated, wit_params};
use crate::store::Limits;

/// The quantized pixels of an [`ExportInput`], tightly packed.
#[derive(Debug, Clone, Copy)]
pub enum ExportSamples<'a> {
    Rgb8(&'a DisplayRgbImage<u8>),
    Rgb16(&'a DisplayRgbImage<u16>),
}

/// Everything an export format encodes into a file.
#[derive(Debug, Clone, Copy)]
pub struct ExportInput<'a> {
    pub samples: ExportSamples<'a>,
    /// ICC profile of the image's color space.
    pub icc_profile: &'a [u8],
    /// A TIFF-structured EXIF blob, when capture metadata is exported.
    pub exif: Option<&'a [u8]>,
    /// An XMP packet, when the photo's words are exported.
    pub xmp: Option<&'a [u8]>,
}

/// The layout of an image, checked against what the contract promises the plugin.
struct Layout {
    width: u32,
    height: u32,
    depth: SampleDepth,
    color_space: export_types::ColorSpace,
    bytes: usize,
}

impl ExportSamples<'_> {
    fn layout(&self) -> Result<Layout, RunError> {
        let (width, height, stride, samples, color_space, depth) = match self {
            Self::Rgb8(image) => (
                image.width(),
                image.height(),
                image.row_stride(),
                image.data().len(),
                image.color_space(),
                SampleDepth::Eight,
            ),
            Self::Rgb16(image) => (
                image.width(),
                image.height(),
                image.row_stride(),
                image.data().len(),
                image.color_space(),
                SampleDepth::Sixteen,
            ),
        };
        let frame = |reason: &str| RunError::Frame(reason.to_owned());
        let packed = width
            .checked_mul(3)
            .filter(|&row| row == stride)
            .and_then(|row| row.checked_mul(height));
        if packed != Some(samples) {
            return Err(frame("the image is not tightly packed RGB"));
        }
        let color_space = if color_space == DisplayColorSpace::SRGB {
            export_types::ColorSpace::Srgb
        } else if color_space == DisplayColorSpace::DISPLAY_P3 {
            export_types::ColorSpace::DisplayP3
        } else {
            return Err(frame("plugins export only sRGB and Display P3"));
        };
        let bytes_per_sample = match depth {
            SampleDepth::Eight => 1,
            SampleDepth::Sixteen => 2,
        };
        Ok(Layout {
            width: u32::try_from(width).map_err(|_| frame("the image is too large"))?,
            height: u32::try_from(height).map_err(|_| frame("the image is too large"))?,
            depth,
            color_space,
            bytes: samples.saturating_mul(bytes_per_sample),
        })
    }
}

impl Plugin {
    /// Encode `input` as the export format `contribution` with `params` (missing ones take
    /// their declared defaults) and return the bytes of the file. `limits` defaults to
    /// [`Limits::for_export`] for the size of the image.
    ///
    /// `cancelled` is polled while the plugin runs. Cancelling interrupts the call and keeps the
    /// plugin enabled, and so does an `err` result, which declines this one photo
    /// ([`RunError::Refused`]). A trap, timeout or memory overrun disables the plugin.
    pub fn encode(
        &self,
        contribution: &str,
        input: &ExportInput<'_>,
        params: &BTreeMap<String, ParamValue>,
        limits: Option<Limits>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<u8>, RunError> {
        if let Some(fault) = self.fault() {
            return Err(RunError::Disabled(fault));
        }
        let unknown = || RunError::UnknownContribution(contribution.to_owned());
        let format = self.manifest().export(contribution).ok_or_else(unknown)?;
        let params = resolve_params(contribution, &format.params, params)?;
        let params = wit_params(&params);
        let layout = input.samples.layout()?;
        if !format.bit_depths.contains(&layout.depth) {
            return Err(RunError::Frame(format!(
                "{} does not take images of this bit depth",
                format.label
            )));
        }
        if cancelled() {
            return Err(RunError::Cancelled);
        }
        let image = export_types::Image {
            width: layout.width,
            height: layout.height,
            color_space: layout.color_space,
            icc_profile: input.icc_profile,
            samples: match input.samples {
                ExportSamples::Rgb8(image) => export_types::Samples::Rgb8(image.data()),
                ExportSamples::Rgb16(image) => export_types::Samples::Rgb16(image.data()),
            },
        };
        let metadata = export_types::Metadata {
            exif: input.exif,
            xmp: input.xmp,
        };
        let limits = limits.unwrap_or_else(|| Limits::for_export(layout.bytes));

        let result = self.call_interruptibly(cancelled, |stop| {
            let pre = self.export_format.as_ref().ok_or_else(unknown)?;
            let mut store = self.store(limits, stop);
            // Wasmtime caps what one call may copy out of the sandbox, by default at less than
            // a large file; the instance's memory limit already bounds it.
            store.set_hostcall_fuel(limits.memory_bytes);
            let trap = |error: wasmtime::Error| interrupted(&error, limits);
            let bindings = pre.instantiate(&mut store).map_err(trap)?;
            store.data_mut().begin_call();
            bindings
                .call_encode(&mut store, contribution, image, metadata, &params)
                .map_err(trap)?
                .map_err(|message| RunError::Refused(truncated(message, MAX_REPORTED_BYTES)))
        });
        match result {
            Ok(file) if file.is_empty() => {
                Err(RunError::Refused("it returned an empty file".to_owned()))
            }
            Err(RunError::Fault(fault)) => {
                self.disable(&fault);
                Err(RunError::Fault(fault))
            }
            result => result,
        }
    }

    /// Run `call` on its own thread while this one lets it notice timeouts and polls
    /// `cancelled`, which sets the flag `call` is given.
    fn call_interruptibly<T: Send>(
        &self,
        cancelled: &(dyn Fn() -> bool + Sync),
        call: impl FnOnce(Arc<AtomicBool>) -> Result<T, RunError> + Send,
    ) -> Result<T, RunError> {
        let stop = Arc::new(AtomicBool::new(false));
        let coordinator = std::thread::current();
        std::thread::scope(|scope| {
            let flag = Arc::clone(&stop);
            let worker = scope.spawn(move || {
                let result = call(flag);
                coordinator.unpark();
                result
            });
            while !worker.is_finished() {
                std::thread::park_timeout(EPOCH_TICK);
                if cancelled() {
                    stop.store(true, Ordering::Relaxed);
                }
                self.tick();
            }
            worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    }
}
