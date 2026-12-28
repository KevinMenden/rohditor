//! Applying one preset to many photos in the background.
//!
//! A preset with Auto tone first ([`Preset::auto_tone`]) needs a small render of each photo,
//! which takes a second or so. The photos are done one after another on a thread of their own:
//!
//! - One that is not open gets its sidecar written, as a paste does.
//! - The open one is only measured. Its document takes the result with
//!   [`crate::open_document::OpenDocument::apply_toned_preset`], as one undo step.
//!
//! One photo that fails does not stop the others, and a photo whose edits change while it is
//! being measured is left alone.

#[cfg(test)]
mod tests;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::{io, thread};

use rohditor_core::{CancellationToken, PipelineError};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;
use rohditor_sidecar::{PhotoId, save_recipe};

use super::{ApplyOptions, Preset};
use crate::auto_tone::{MeasuredTone, ToneMeter};
use crate::batch_export::runner::panic_message;
use crate::copy_paste::closed_photo_recipe;
use crate::luts::LutLibrary;
use crate::wake::WakeFn;

/// Why a photo was left alone, for the user.
pub(crate) const EDITS_CHANGED: &str =
    "its edits changed while its tone was being measured, try again";

/// Which preset to apply to what.
pub struct PresetBatchRequest {
    pub preset: Preset,
    /// The photos, in the order they are done.
    pub photos: Vec<PresetTarget>,
    pub meter: ToneMeter,
    /// The installed LUTs, which recipes refer to.
    pub luts: LutLibrary,
}

pub enum PresetTarget {
    /// A photo that is not open, whose edits are in its sidecar.
    Closed(PhotoId),
    /// The open photo, whose edits are those of its document.
    Open {
        path: PathBuf,
        frame: Arc<RawFrame>,
        recipe: Box<EditRecipe>,
    },
}

/// What happened to one photo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetOutcome {
    Applied,
    /// The photo has nothing to measure (it is black), so it got the look and kept its own tone.
    AppliedWithoutAutoTone,
    /// The photo already had these settings.
    Unchanged,
    /// The photo was left as it was, with the reason.
    Failed(String),
}

impl PresetOutcome {
    pub(crate) fn of(changed: bool, measured: &MeasuredTone) -> Self {
        match (changed, measured.found_nothing()) {
            (false, _) => Self::Unchanged,
            (true, true) => Self::AppliedWithoutAutoTone,
            (true, false) => Self::Applied,
        }
    }
}

/// Progress of a batch, in order. `index` is the photo's position in the request.
#[derive(Debug)]
pub enum PresetEvent {
    Started {
        index: usize,
    },
    /// A closed photo is done.
    Finished {
        index: usize,
        outcome: PresetOutcome,
    },
    /// The open photo's tone, which its document has to take, or why there is none.
    Measured {
        index: usize,
        tone: Result<Box<MeasuredTone>, String>,
    },
    /// Always the last event. Photos without an earlier event were not reached before a cancel.
    Ended,
}

/// A running batch. Dropping it cancels the rest.
pub struct PresetBatch {
    events: mpsc::Receiver<PresetEvent>,
    cancel: CancellationToken,
}

impl PresetBatch {
    /// # Errors
    ///
    /// When the thread cannot be started.
    pub fn start(request: PresetBatchRequest, wake: WakeFn) -> io::Result<Self> {
        let (sender, events) = mpsc::channel();
        let cancel = CancellationToken::new();
        let cancelled = cancel.clone();
        thread::Builder::new()
            .name("rohditor-preset-batch".to_owned())
            .spawn(move || {
                run(&request, &cancelled, &mut |event| {
                    // The receiver is gone when the handle was dropped.
                    if sender.send(event).is_ok() {
                        wake();
                    }
                });
            })?;
        Ok(Self { events, cancel })
    }

    /// Stop after the step of the current photo, which is then left alone. The batch still ends
    /// with [`PresetEvent::Ended`].
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub fn try_events(&self) -> impl Iterator<Item = PresetEvent> + '_ {
        self.events.try_iter()
    }
}

impl Drop for PresetBatch {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn run(
    request: &PresetBatchRequest,
    cancel: &CancellationToken,
    report: &mut impl FnMut(PresetEvent),
) {
    for (index, target) in request.photos.iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        report(PresetEvent::Started { index });
        // A decoder that panics on a damaged file costs that photo only.
        let result = catch_unwind(AssertUnwindSafe(|| request.photo(index, target, cancel)))
            .unwrap_or_else(|payload| {
                let reason = format!("an internal error: {}", panic_message(payload.as_ref()));
                Err(Stop::Failed(reason))
            });
        match result {
            Ok(event) => report(event),
            Err(Stop::Cancelled) => break,
            Err(Stop::Failed(reason)) => report(match target {
                PresetTarget::Closed(_) => PresetEvent::Finished {
                    index,
                    outcome: PresetOutcome::Failed(reason),
                },
                PresetTarget::Open { .. } => PresetEvent::Measured {
                    index,
                    tone: Err(reason),
                },
            }),
        }
    }
    report(PresetEvent::Ended);
}

/// Why a photo got no result.
enum Stop {
    Cancelled,
    Failed(String),
}

impl From<String> for Stop {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

impl From<PipelineError> for Stop {
    fn from(error: PipelineError) -> Self {
        match error {
            PipelineError::Cancelled => Self::Cancelled,
            error => Self::Failed(error.to_string()),
        }
    }
}

impl PresetBatchRequest {
    fn photo(
        &self,
        index: usize,
        target: &PresetTarget,
        cancel: &CancellationToken,
    ) -> Result<PresetEvent, Stop> {
        Ok(match target {
            PresetTarget::Closed(photo) => PresetEvent::Finished {
                index,
                outcome: self.apply_to_sidecar(photo, cancel)?,
            },
            PresetTarget::Open {
                path,
                frame,
                recipe,
            } => {
                let toned = self.auto_tone(path, frame, recipe, cancel)?;
                PresetEvent::Measured {
                    index,
                    tone: Ok(Box::new(MeasuredTone::new((**recipe).clone(), toned))),
                }
            }
        })
    }

    fn apply_to_sidecar(
        &self,
        photo: &PhotoId,
        cancel: &CancellationToken,
    ) -> Result<PresetOutcome, Stop> {
        let edits = closed_photo_recipe(photo)?;
        if !self.preset.auto_tone() {
            let changed = self.save(photo, &edits, &edits)?;
            return Ok(if changed {
                PresetOutcome::Applied
            } else {
                PresetOutcome::Unchanged
            });
        }
        let frame = (self.meter.decoder)
            .decode(photo.path())
            .map_err(|error| error.to_string())?;
        cancel.checkpoint()?;
        let toned = self.auto_tone(photo.path(), &frame, &edits, cancel)?;
        let measured = MeasuredTone::new(edits, toned);
        // The photo may have been opened and edited, or deleted, while it was measured.
        let current = closed_photo_recipe(photo)?;
        let base = (measured.join(&current)).ok_or_else(|| EDITS_CHANGED.to_owned())?;
        let changed = self.save(photo, &current, &base)?;
        Ok(PresetOutcome::of(changed, &measured))
    }

    /// Auto tone of the photo without the look (see [`Preset::without_look`]).
    fn auto_tone(
        &self,
        path: &std::path::Path,
        frame: &RawFrame,
        edits: &EditRecipe,
        cancel: &CancellationToken,
    ) -> Result<Option<EditRecipe>, PipelineError> {
        let measured = self.preset.without_look(edits, &ApplyOptions::default());
        let (luts, _) = self.luts.load_for(&measured);
        self.meter.auto_tone(path, frame, &measured, &luts, cancel)
    }

    /// Save `base` with the preset, unless that is what the photo has: `current`. Settings that
    /// depend on the photo (a lens profile it lacks) are left to the renderer, as when pasting.
    fn save(
        &self,
        photo: &PhotoId,
        current: &EditRecipe,
        base: &EditRecipe,
    ) -> Result<bool, String> {
        let next = self.preset.apply(base, &ApplyOptions::default());
        if next == *current {
            return Ok(false);
        }
        save_recipe(photo, &next).map_err(|error| error.to_string())?;
        Ok(true)
    }
}
