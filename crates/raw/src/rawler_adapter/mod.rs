//! The `rawler` implementation of the decoder boundary ([`RawDecoder`], [`RawSession`]).
//!
//! A session opens the file once (refusing one larger than [`DecoderLimits::max_source_bytes`])
//! and keeps `rawler`'s decoder for it. `probe` reads the metadata and caches it; `decode`
//! probes first, so the width, height and sample limits of [`DecoderLimits`] reject a file
//! before `rawler` allocates its sensor buffer, then checks the decoded sample count against
//! them again. Every call runs under `catch_decoder_panic`, so a decoder panic becomes a
//! [`RawError::DecoderPanic`] instead of taking the app down.
//!
//! `source` reads what `rawler` leaves out of the file itself, `preview` extracts and
//! validates the embedded JPEG, and `mapping` translates `rawler`'s types into this crate's.
//! No `rawler` type leaves this module.

mod mapping;
mod preview;
mod source;

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rawler::RawlerError;
use rawler::cfa::CFA;
use rawler::decoders::{Decoder, FormatHint, RawDecodeParams};
use rawler::rawimage::{RawImage, RawImageData, RawPhotometricInterpretation};
use rawler::rawsource::RawSource;
use tracing::{info_span, warn};

use crate::panasonic::{self, Rw2Tags};
use crate::{
    DecoderLimits, EmbeddedPreviewInfo, EncodedPreview, ImageRect, LevelPattern, RawDecoder,
    RawError, RawFileInfo, RawFrame, RawSession, SourceIdentity,
};
use crate::{dng_encoding, dng_levels, dng_writer, layout, white_level};
use mapping::{map_file_info, map_rect};
use preview::encoded_preview;
use source::{
    SourceLensMetadata, baseline_exposure, embedded_lens_correction, map_source_identity,
    open_source, source_encoding, source_lens_metadata, source_metadata,
};

/// `rawler` implementation of Rohditor's private decoder boundary.
#[derive(Debug, Clone, Copy, Default)]
pub struct RawlerDecoder {
    limits: DecoderLimits,
}

impl RawlerDecoder {
    #[must_use]
    pub const fn new(limits: DecoderLimits) -> Self {
        Self { limits }
    }

    fn open_impl(&self, path: &Path) -> Result<RawlerSession, RawError> {
        let metadata = source_metadata(path)?;
        let source_identity = map_source_identity(&metadata);
        if source_identity.size_bytes > self.limits.max_source_bytes {
            return Err(RawError::SourceTooLarge {
                path: path.to_path_buf(),
                actual_bytes: source_identity.size_bytes,
                max_bytes: self.limits.max_source_bytes,
            });
        }
        let source = open_source(path)?;
        let decoder =
            rawler::get_decoder(&source).map_err(|error| map_rawler_error(path, error))?;
        let rw2 = (decoder.format_hint() == FormatHint::RW2)
            .then(|| Rw2Tags::read(&source))
            .flatten();
        Ok(RawlerSession {
            limits: self.limits,
            path: path.to_path_buf(),
            source,
            decoder,
            params: RawDecodeParams::default(),
            rw2,
            source_identity,
            info: None,
            preview: PreviewState::default(),
        })
    }
}

struct RawlerSession {
    limits: DecoderLimits,
    path: PathBuf,
    source: RawSource,
    decoder: Box<dyn Decoder>,
    params: RawDecodeParams,
    /// The tags of a Panasonic file.
    rw2: Option<Rw2Tags>,
    source_identity: SourceIdentity,
    info: Option<RawFileInfo>,
    preview: PreviewState,
}

#[derive(Debug, Default)]
enum PreviewState {
    #[default]
    Unloaded,
    Missing,
    Present(EncodedPreview),
}

impl RawlerSession {
    fn probe_impl(&mut self) -> Result<RawFileInfo, RawError> {
        if let Some(info) = &self.info {
            return Ok(info.clone());
        }

        let raw_image = self
            .decoder
            .raw_image(&self.source, &self.params, true)
            .map_err(|error| map_rawler_error(&self.path, error))?;
        self.validate_dimensions(&raw_image)?;
        layout::refuse_unsupported(&raw_image, self.decoder.format_hint(), &self.path)?;
        if let Some(reason) =
            dng_encoding::unsupported_encoding(self.decoder.as_ref(), &self.source)
        {
            return Err(RawError::Unsupported {
                path: self.path.clone(),
                reason: format!(
                    "{} {} {reason}",
                    raw_image.clean_make, raw_image.clean_model
                ),
            });
        }
        let metadata = self
            .decoder
            .raw_metadata(&self.source, &self.params)
            .map_err(|error| map_rawler_error(&self.path, error))?;
        let format_hint = self.decoder.format_hint();
        let source_lens = if metadata.exif.lens_make.is_none() || metadata.exif.lens_model.is_none()
        {
            source_lens_metadata(&self.source).or_else(|| self.maker_note_lens())
        } else {
            None
        };
        let mut encoding = source_encoding(&self.source, format_hint, &self.path)?;
        if let Some(tags) = &self.rw2 {
            encoding.bits_per_sample = tags.bits_per_sample;
        }
        let preview = match self.preview_impl() {
            Ok(preview) => preview.map(|preview| EmbeddedPreviewInfo {
                width: preview.width,
                height: preview.height,
                color_type: preview.color_type,
            }),
            Err(error) => {
                warn!(error = %error, "ignoring unusable optional embedded preview");
                None
            }
        };

        let mut info = map_file_info(
            &raw_image,
            &metadata,
            self.source_identity,
            preview,
            encoding,
            format_hint,
            source_lens.as_ref(),
        );
        (info.black_levels, info.white_levels) = self.levels(&raw_image);
        info.embedded_lens_correction = embedded_lens_correction(&self.source);
        info.baseline_exposure = baseline_exposure(self.decoder.as_ref());
        self.info = Some(info.clone());
        Ok(info)
    }

    fn decode_impl(&mut self) -> Result<RawFrame, RawError> {
        // Probe first so dimensions are rejected before rawler allocates the
        // complete sensor buffer. The resulting metadata is cached in this
        // session and describes the same mapped source as the decoded pixels.
        let mut info = self.probe_impl()?;
        let packed = self.packed_mosaic(&info)?;
        let raw_image = self
            .decoder
            .raw_image(&self.source, &self.params, packed.is_some())
            .map_err(|error| map_rawler_error(&self.path, error))?;
        let expected_samples = self.validate_dimensions(&raw_image)?;
        // Levels measured on the masked border exist only now (see
        // `layout::levels`); keep the session's metadata in step with them.
        (info.black_levels, info.white_levels) = self.levels(&raw_image);
        let measured_cfa = match &raw_image.photometric {
            RawPhotometricInterpretation::Cfa(config)
                if self.measures_white() || self.rw2.is_some() =>
            {
                Some(config.cfa.clone())
            }
            _ => None,
        };
        let row_stride = raw_image
            .width
            .checked_mul(raw_image.cpp)
            .ok_or_else(|| invalid_dimensions(&self.path, &raw_image, self.limits))?;

        let samples = match (packed, raw_image.data) {
            (Some(samples), _) | (None, RawImageData::Integer(samples)) => samples,
            (None, RawImageData::Float(_)) => {
                return Err(RawError::UnsupportedPixelData {
                    path: self.path.clone(),
                });
            }
        };
        if samples.len() != expected_samples {
            return Err(RawError::InvalidSampleCount {
                path: self.path.clone(),
                expected: expected_samples,
                actual: samples.len(),
            });
        }
        let mosaic: Arc<[u16]> = Arc::from(samples);

        if let Some(cfa) = measured_cfa {
            let measure = |metadata_white: &[f32]| {
                measured_white_levels(&info, &cfa, row_stride, &mosaic, metadata_white)
            };
            info.white_levels = match &self.rw2 {
                Some(tags) => tags.white_levels(&info.white_levels, measure),
                None => measure(&info.white_levels),
            };
        }
        self.info = Some(info.clone());
        Ok(RawFrame {
            info,
            row_stride,
            mosaic,
        })
    }

    /// Whether the white level is measured on the data. A DNG that Rohditor wrote states its own.
    fn measures_white(&self) -> bool {
        white_level::is_measured(self.decoder.format_hint())
            && !dng_writer::is_own_dng(self.decoder.as_ref())
    }

    /// Black and white levels, with the true black level of a Panasonic file and of a DNG.
    fn levels(&self, image: &RawImage) -> (LevelPattern, Vec<f32>) {
        let (mut black, white) = layout::levels(image);
        if let Some(tags) = &self.rw2
            && let RawPhotometricInterpretation::Cfa(config) = &image.photometric
            && let Some(values) = tags.black_levels(&config.cfa)
        {
            black = LevelPattern {
                values,
                repeat_width: 2,
                repeat_height: 2,
                components_per_pixel: 1,
            };
        }
        let active = image.active_area.map(map_rect);
        if let Some(stated) = dng_levels::black_levels(self.decoder.as_ref(), image, active) {
            black = stated;
        }
        (black, white)
    }

    /// The sensor data of a Panasonic file `rawler` would misread.
    fn packed_mosaic(&self, info: &RawFileInfo) -> Result<Option<Vec<u16>>, RawError> {
        let Some(tags) = &self.rw2 else {
            return Ok(None);
        };
        tags.packed_mosaic(&self.source, info.width, info.height, info.active_area)
            .map_err(|error| RawError::Corrupt {
                path: self.path.clone(),
                reason: error.to_string(),
            })
    }

    /// The lens of a Panasonic file that only its maker notes name.
    fn maker_note_lens(&self) -> Option<SourceLensMetadata> {
        self.rw2.as_ref()?;
        Some(SourceLensMetadata {
            lens_make: None,
            lens_model: Some(panasonic::lens_model(&self.source)?),
        })
    }

    fn preview_impl(&mut self) -> Result<Option<EncodedPreview>, RawError> {
        match &self.preview {
            PreviewState::Missing => return Ok(None),
            PreviewState::Present(preview) => return Ok(Some(preview.clone())),
            PreviewState::Unloaded => {}
        }
        let preview = encoded_preview(
            self.decoder.as_ref(),
            &self.source,
            &self.params,
            self.decoder.format_hint(),
            &self.path,
            self.limits,
        )?;
        self.preview = preview.as_ref().map_or(PreviewState::Missing, |preview| {
            PreviewState::Present(preview.clone())
        });
        Ok(preview)
    }

    fn validate_dimensions(&self, image: &RawImage) -> Result<usize, RawError> {
        let samples = image
            .width
            .checked_mul(image.height)
            .and_then(|pixels| pixels.checked_mul(image.cpp));
        match samples {
            Some(sample_count)
                if image.width > 0
                    && image.height > 0
                    && image.cpp > 0
                    && image.width <= self.limits.max_width
                    && image.height <= self.limits.max_height
                    && sample_count <= self.limits.max_samples =>
            {
                Ok(sample_count)
            }
            _ => Err(invalid_dimensions(&self.path, image, self.limits)),
        }
    }
}

impl RawDecoder for RawlerDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        let span = info_span!("raw.open", file = %file_name(path));
        let _guard = span.enter();
        catch_decoder_panic(path, "opening", || {
            self.open_impl(path)
                .map(|session| Box::new(session) as Box<dyn RawSession>)
        })
    }
}

impl RawSession for RawlerSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        let path = self.path.clone();
        let span = info_span!("raw.probe", file = %file_name(&path));
        let _guard = span.enter();
        catch_decoder_panic(&path, "probing", || self.probe_impl())
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        let path = self.path.clone();
        let span = info_span!("raw.decode", file = %file_name(&path));
        let _guard = span.enter();
        catch_decoder_panic(&path, "decoding", || self.decode_impl())
    }

    fn embedded_preview(&mut self) -> Result<Option<EncodedPreview>, RawError> {
        let path = self.path.clone();
        let span = info_span!("raw.embedded_preview", file = %file_name(&path));
        let _guard = span.enter();
        catch_decoder_panic(&path, "extracting the preview from", || self.preview_impl())
    }
}

/// The red, green and blue white levels measured on the active area (see
/// `white_level::measured`).
fn measured_white_levels(
    info: &RawFileInfo,
    cfa: &CFA,
    row_stride: usize,
    mosaic: &[u16],
    metadata_white: &[f32],
) -> Vec<f32> {
    let area = info.active_area.unwrap_or(ImageRect {
        x: 0,
        y: 0,
        width: info.width,
        height: info.height,
    });
    white_level::measured(
        mosaic,
        row_stride,
        area,
        cfa_color(cfa),
        &info.black_levels.values,
        metadata_white,
    )
}

/// The color (0 red, 1 green, 2 blue) of the photosite at (`x`, `y`); `rawler`
/// takes the row first.
fn cfa_color(cfa: &CFA) -> impl Fn(usize, usize) -> usize + '_ {
    move |x, y| cfa.color_at(y, x)
}

fn invalid_dimensions(path: &Path, image: &RawImage, limits: DecoderLimits) -> RawError {
    RawError::InvalidDimensions {
        path: path.to_path_buf(),
        width: image.width,
        height: image.height,
        components: image.cpp,
        max_width: limits.max_width,
        max_height: limits.max_height,
        max_samples: limits.max_samples,
    }
}

fn map_rawler_error(path: &Path, error: RawlerError) -> RawError {
    match error {
        RawlerError::Unsupported {
            what,
            model,
            make,
            mode,
        } => RawError::Unsupported {
            path: path.to_path_buf(),
            reason: format!("{what}; make={make}, model={model}, mode={mode}"),
        },
        RawlerError::DecoderFailed(reason) => match layout::unsupported_variant(&reason) {
            Some(reason) => RawError::Unsupported {
                path: path.to_path_buf(),
                reason,
            },
            None => RawError::Corrupt {
                path: path.to_path_buf(),
                reason,
            },
        },
    }
}

fn catch_decoder_panic<T>(
    path: &Path,
    operation: &'static str,
    action: impl FnOnce() -> Result<T, RawError>,
) -> Result<T, RawError> {
    match catch_unwind(AssertUnwindSafe(action)) {
        Ok(result) => result,
        Err(payload) => Err(RawError::DecoderPanic {
            path: path.to_path_buf(),
            operation,
            reason: panic_message(payload.as_ref()),
        }),
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || "<unknown>".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use rawler::cfa::CFA;

    use super::cfa_color;

    #[test]
    fn cfa_colors_are_looked_up_by_column_then_row() {
        let cfa = CFA::new("GRBG");
        let color_at = cfa_color(&cfa);

        assert_eq!(
            [
                color_at(0, 0),
                color_at(1, 0),
                color_at(0, 1),
                color_at(1, 1)
            ],
            [1, 0, 2, 1]
        );
        // The pattern repeats past the first 2x2 tile.
        assert_eq!(color_at(3, 2), 0);
    }
}
