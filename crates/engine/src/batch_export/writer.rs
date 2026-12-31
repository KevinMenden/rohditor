//! Encodes and writes one developed photo while the next one develops.

use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, Scope, ScopedJoinHandle};
use std::time::Instant;

use rohditor_core::{
    CPU_WORKING_SET_LIMIT_BYTES, CollisionPolicy, DemosaicWarning, DescriptiveMetadata,
    ExportError, ExportFormat, ExportImage, ExportReport, ExportSettings, ExportSource,
    GainMapExportImage, PluginSet, PngBitDepth, export_gain_map_image, export_image_with_plugins,
};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFileInfo;

use super::reporter::Reporter;
use super::runner::{Stop, panic_message};
use super::{BatchEvent, FileGuard, FileOutcome, FileReport, Processor, RecipeOrigin};
use crate::luts::LutWarning;

/// A photo that only has to be encoded and written. The RAW it came from is already freed.
pub(super) struct DevelopedPhoto {
    pub(super) image: DevelopedImage,
    pub(super) info: RawFileInfo,
    pub(super) descriptive: Option<DescriptiveMetadata>,
    pub(super) destination: PathBuf,
    /// Replace the file there, whatever the collision policy of the batch.
    pub(super) replace: bool,
    pub(super) recipe: RecipeOrigin,
    pub(super) edit_recipe: EditRecipe,
    pub(super) processor: Processor,
    pub(super) lut_warning: Option<LutWarning>,
    pub(super) demosaic_warning: Option<DemosaicWarning>,
    pub(super) started: Instant,
}

pub(super) enum DevelopedImage {
    Display(ExportImage),
    GainMap(GainMapExportImage),
}

impl DevelopedImage {
    fn buffer_bytes(&self) -> usize {
        match self {
            Self::Display(image) => image.buffer_bytes(),
            Self::GainMap(image) => image.base.data().len() + image.gain_map.data().len(),
        }
    }
}

/// What every photo of the batch is written with.
pub(super) struct WriteContext<'a, 'emit> {
    pub(super) settings: &'a ExportSettings,
    pub(super) plugins: &'a PluginSet,
    pub(super) cancel: &'a AtomicBool,
    pub(super) reporter: &'a Reporter<'emit>,
    pub(super) guard: Option<&'a dyn FileGuard>,
}

impl WriteContext<'_, '_> {
    /// Encode and write `photo`, the one at `index`. A panic is a failure of this photo only.
    fn write(&self, index: usize, photo: DevelopedPhoto) -> FileOutcome {
        let result = catch_unwind(AssertUnwindSafe(|| {
            let destination = &photo.destination;
            if let Some(guard) = self.guard
                && photo.replace
            {
                (guard.before_replacing(index, destination)).map_err(Stop::Failed)?;
            }
            let encode_started = Instant::now();
            let report = self.encode(&photo)?;
            tracing::info!(
                file = %destination.display(),
                encode_ms = encode_started.elapsed().as_millis(),
                "batch photo encoded"
            );
            if let Some(guard) = self.guard {
                (guard.written(index, destination)).map_err(Stop::Failed)?;
            }
            Ok(report)
        }))
        .unwrap_or_else(|payload| Err(Stop::failed("export panicked", panic_message(&*payload))));
        match result {
            Ok(report) => FileOutcome::Exported {
                destination: photo.destination,
                report,
                recipe: photo.recipe,
                edit_recipe: Box::new(photo.edit_recipe),
                processor: photo.processor,
                elapsed: photo.started.elapsed(),
                lut_warning: photo.lut_warning,
                demosaic_warning: photo.demosaic_warning,
            },
            Err(stop) => stop.into(),
        }
    }

    fn encode(&self, photo: &DevelopedPhoto) -> Result<ExportReport, Stop> {
        let source = ExportSource {
            info: &photo.info,
            descriptive: photo.descriptive.as_ref(),
        };
        let mut settings = Cow::Borrowed(self.settings);
        if photo.replace {
            settings.to_mut().collision = CollisionPolicy::Overwrite;
        }
        match &photo.image {
            DevelopedImage::Display(image) => export_image_with_plugins(
                &photo.destination,
                image,
                source,
                &settings,
                self.plugins,
                &|| self.cancel.load(Ordering::Relaxed),
            ),
            DevelopedImage::GainMap(image) => {
                export_gain_map_image(&photo.destination, image, source, &settings)
            }
        }
        .map_err(|error| match error {
            ExportError::Cancelled => Stop::Cancelled,
            error => Stop::failed("could not write the file", error),
        })
    }
}

/// The write in progress. There is at most one, so at most one developed photo is held next to
/// the one being developed.
pub(super) struct Writer<'scope, 'env, 'emit> {
    scope: &'scope Scope<'scope, 'env>,
    context: &'env WriteContext<'env, 'emit>,
    running: Option<Running<'scope>>,
}

struct Running<'scope> {
    thread: ScopedJoinHandle<'scope, ()>,
    held_bytes: usize,
}

impl<'scope, 'env, 'emit> Writer<'scope, 'env, 'emit> {
    pub(super) fn new(
        scope: &'scope Scope<'scope, 'env>,
        context: &'env WriteContext<'env, 'emit>,
    ) -> Self {
        Self {
            scope,
            context,
            running: None,
        }
    }

    /// Wait for the photo being written, if any.
    pub(super) fn wait(&mut self) {
        if let Some(running) = self.running.take()
            && let Err(payload) = running.thread.join()
        {
            resume_unwind(payload);
        }
    }

    /// Wait for the photo being written if its image and `needed_bytes` for developing the next
    /// one do not fit within the working-set limit together.
    pub(super) fn make_room(&mut self, needed_bytes: usize) {
        if (self.running.as_ref()).is_some_and(|running| !fits(running.held_bytes, needed_bytes)) {
            self.wait();
        }
    }

    /// Write `photo`, the one at `index`, in the background and report how it ended. Nothing else
    /// may be in the middle of being written: [`Self::wait`] first.
    pub(super) fn start(&mut self, index: usize, source: PathBuf, photo: DevelopedPhoto) {
        debug_assert!(self.running.is_none(), "one photo is written at a time");
        let context = self.context;
        let held_bytes = write_bytes(&context.settings.format, photo.image.buffer_bytes());
        let finished = move |source, outcome| BatchEvent::FileFinished {
            index,
            report: FileReport { source, outcome },
        };
        context.reporter.writing();
        let written_source = source.clone();
        let thread = thread::Builder::new()
            .name("rohditor-batch-write".to_owned())
            .spawn_scoped(self.scope, move || {
                let outcome = context.write(index, photo);
                context.reporter.written(finished(written_source, outcome));
            });
        match thread {
            Ok(thread) => self.running = Some(Running { thread, held_bytes }),
            Err(error) => {
                let stop = Stop::failed("could not start writing the file", error);
                context.reporter.written(finished(source, stop.into()));
            }
        }
    }
}

/// Memory of encoding and writing an image of `image_bytes`, with the image itself.
fn write_bytes(format: &ExportFormat, image_bytes: usize) -> usize {
    match format {
        // What a plugin holds while it encodes is not known up front.
        ExportFormat::Plugin(_) => usize::MAX,
        // The file may be about as large as the image. It is made in memory from compressed data
        // of its own size, then copied to add its metadata.
        ExportFormat::Png {
            bit_depth: PngBitDepth::Eight,
        } => image_bytes.saturating_mul(3),
        // Also swaps the bytes of the samples in a copy.
        ExportFormat::Png {
            bit_depth: PngBitDepth::Sixteen,
        } => image_bytes.saturating_mul(4),
        // The same, but a JPEG is far smaller: a quarter of the image is a high estimate.
        ExportFormat::Jpeg { .. } | ExportFormat::GainMapJpeg { .. } => {
            image_bytes.saturating_add(image_bytes / 2)
        }
        // Written strip by strip.
        ExportFormat::Tiff { .. } => image_bytes,
    }
}

/// Whether an image being written and the buffers of developing the next photo stay
/// within the limit of one render.
fn fits(held_bytes: usize, needed_bytes: usize) -> bool {
    held_bytes.saturating_add(needed_bytes) <= CPU_WORKING_SET_LIMIT_BYTES
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rohditor_core::{OutputBitDepth, TiffCompression};
    use rohditor_image::{DisplayColorSpace, DisplayRgbImage};

    use super::*;
    use crate::batch_export::tests::{TestDirectory, fake_frame};
    use crate::coordinator::test_support::fixture_export_format;

    #[test]
    fn a_held_image_counts_towards_the_working_set_limit() {
        let held = 61_000_000 * 6;
        assert!(fits(held, CPU_WORKING_SET_LIMIT_BYTES - held));
        assert!(!fits(held, CPU_WORKING_SET_LIMIT_BYTES - held + 1));
        assert!(!fits(held, usize::MAX));
    }

    #[test]
    fn encoding_counts_towards_the_memory_of_a_write() {
        let bytes = |format| write_bytes(&format, 1000);
        let tiff = ExportFormat::Tiff {
            bit_depth: OutputBitDepth::Sixteen,
            compression: TiffCompression::Deflate,
        };
        let png = |bit_depth| ExportFormat::Png { bit_depth };
        assert_eq!(bytes(tiff), 1000);
        assert_eq!(bytes(ExportFormat::Jpeg { quality: 90 }), 1500);
        assert_eq!(bytes(png(PngBitDepth::Eight)), 3000);
        assert_eq!(bytes(png(PngBitDepth::Sixteen)), 4000);
        let (_, plugin) = fixture_export_format("dump");
        let held = bytes(ExportFormat::Plugin(plugin));
        assert!(!fits(held, 0), "the next photo always waits");
    }

    #[test]
    fn the_next_photo_waits_for_the_file_only_when_it_needs_the_memory() {
        let directory = TestDirectory::new();
        let destination = directory.output("a.png");
        let photo = DevelopedPhoto {
            image: DevelopedImage::Display(ExportImage::Rgb8(
                DisplayRgbImage::new(2, 1, 6, DisplayColorSpace::SRGB, vec![9, 8, 7, 6, 5, 4])
                    .unwrap(),
            )),
            info: fake_frame().info,
            descriptive: None,
            destination: destination.clone(),
            replace: false,
            recipe: RecipeOrigin::Default,
            edit_recipe: EditRecipe::default(),
            processor: Processor::Cpu { gpu_error: None },
            lut_warning: None,
            demosaic_warning: None,
            started: Instant::now(),
        };
        let cancel = AtomicBool::new(false);
        let mut emit = |_| {};
        let reporter = Reporter::new(&mut emit, &cancel);
        let context = WriteContext {
            settings: &ExportSettings::default(),
            plugins: &PluginSet::default(),
            cancel: &cancel,
            reporter: &reporter,
            guard: None,
        };
        thread::scope(|scope| {
            let mut writer = Writer::new(scope, &context);
            writer.start(0, "a.arw".into(), photo);
            writer.make_room(CPU_WORKING_SET_LIMIT_BYTES - 3 * 6);
            assert!(writer.running.is_some(), "both fit, so nothing waits");
            writer.make_room(CPU_WORKING_SET_LIMIT_BYTES);
            assert!(writer.running.is_none());
            assert!(destination.exists(), "the file is done");
        });
        let files = reporter.into_files();
        assert!(matches!(files[0].outcome, FileOutcome::Exported { .. }));
    }
}
