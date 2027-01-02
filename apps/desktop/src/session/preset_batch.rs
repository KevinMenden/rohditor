//! Applying a preset in the background: to several photos, or to the open one when the preset
//! wants Auto tone first, which has to be measured.
//!
//! The open photo takes the preset through its document, which makes it one undo step. The
//! sidecars of the others are written by the engine's [`PresetBatch`]. Only one batch runs at a
//! time.

use std::sync::Arc;

use gpui::{Context, EventEmitter};
use rohditor_engine::auto_tone::{MeasuredTone, ToneMeter};
use rohditor_engine::pipeline::session_pipeline;
use rohditor_engine::presets::Preset;
use rohditor_engine::presets::batch::{
    PresetBatch, PresetBatchRequest, PresetEvent, PresetOutcome, PresetTarget,
};
use rohditor_raw::RawlerDecoder;
use rohditor_sidecar::PhotoId;

use super::Session;

/// Why a photo with unsaved work did not get the preset.
const BEING_EDITED: &str = "it was being edited, try again";

/// One photo and what happened to it; `None` when a cancel came first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoPreset {
    pub photo: PhotoId,
    pub outcome: Option<PresetOutcome>,
}

/// A preset was applied: what happened to each photo, in the order they were asked for, or why
/// it did not start.
pub struct PresetApplied(pub Result<Vec<PhotoPreset>, String>);

impl EventEmitter<PresetApplied> for Session {}

/// How far the running batch is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetProgress {
    pub preset: String,
    pub total: usize,
    /// The photo in work, counted from 1.
    pub current: usize,
    pub cancelling: bool,
}

pub struct ActivePresetBatch {
    preset: Preset,
    batch: PresetBatch,
    photos: Vec<PhotoPreset>,
    /// Where each photo of the engine's request is in `photos`.
    slots: Vec<usize>,
    progress: PresetProgress,
}

impl Session {
    pub fn preset_batch(&self) -> Option<&PresetProgress> {
        self.preset_batch.as_ref().map(|active| &active.progress)
    }

    /// Apply the preset listed under `key` ([`super::PresetEntry::key`]) to `photos`, and announce
    /// what happened to each with [`PresetApplied`].
    pub fn apply_preset_to(&mut self, photos: Vec<PhotoId>, key: &str, cx: &mut Context<Self>) {
        if let Some(preset) = self.presets.find(key).cloned() {
            self.start_preset_batch(preset, photos, cx);
        }
    }

    pub(super) fn start_preset_batch(
        &mut self,
        preset: Preset,
        photos: Vec<PhotoId>,
        cx: &mut Context<Self>,
    ) {
        if self.preset_batch.is_some() {
            let problem = "Wait until the preset before is applied.".to_owned();
            return cx.emit(PresetApplied(Err(problem)));
        }
        self.apply_tool(cx);
        let mut targets = Vec::new();
        let mut slots = Vec::new();
        let photos: Vec<_> = (photos.into_iter().enumerate())
            .map(|(slot, photo)| {
                let outcome = match self.preset_target(&preset, &photo) {
                    Ok(target) => {
                        targets.push(target);
                        slots.push(slot);
                        None
                    }
                    Err(outcome) => Some(outcome),
                };
                PhotoPreset { photo, outcome }
            })
            .collect();
        open_photo_first(&mut targets, &mut slots);
        // Trying again works once what kept the edits from being saved is gone.
        self.saves.retry();
        if targets.is_empty() {
            cx.emit(PresetApplied(Ok(photos)));
            return self.tick(cx);
        }
        let progress = PresetProgress {
            preset: preset.name().to_owned(),
            total: targets.len(),
            current: 1,
            cancelling: false,
        };
        let coordinator = &self.renderer.coordinator;
        let request = PresetBatchRequest {
            preset: preset.clone(),
            photos: targets,
            meter: ToneMeter {
                decoder: Arc::new(RawlerDecoder::default()),
                pipeline: session_pipeline(None)
                    .with_neural_models(self.demosaic_models().current())
                    .with_plugins(self.renderer.plugins().clone()),
                render_options: self.renderer.settings.render_options(),
                camera_look_cache: coordinator.camera_look_cache().cloned(),
            },
            luts: coordinator.luts().clone(),
        };
        match PresetBatch::start(request, self.wake.clone()) {
            Ok(batch) => {
                self.preset_batch = Some(ActivePresetBatch {
                    preset,
                    batch,
                    photos,
                    slots,
                    progress,
                });
            }
            Err(error) => cx.emit(PresetApplied(Err(format!(
                "Could not apply the preset: {error}"
            )))),
        }
        self.tick(cx);
        cx.notify();
    }

    /// What the engine has to do for `photo`, or what became of it when it is settled already.
    fn preset_target(
        &mut self,
        preset: &Preset,
        photo: &PhotoId,
    ) -> Result<PresetTarget, PresetOutcome> {
        let failed = |reason: &str| Err(PresetOutcome::Failed(reason.to_owned()));
        let open = (self.document.as_mut()).filter(|document| document.photo_id() == *photo);
        let Some(document) = open else {
            if self.saves.failure(photo).is_some() {
                return failed("its edits could not be saved");
            }
            if self.saves.queued_recipe(photo).is_some() {
                // The sidecar on disk is older than the photo's edits, and the save would
                // overwrite the preset.
                return failed("its edits are still being saved, try again");
            }
            return Ok(PresetTarget::Closed(photo.clone()));
        };
        if document.read_only {
            return failed("it was edited in a newer Rohditor");
        }
        if !preset.auto_tone() {
            if !document.apply_preset(preset, 1.0) {
                return Err(PresetOutcome::Unchanged);
            }
            self.queue_preview();
            return Err(PresetOutcome::Applied);
        }
        let Some(frame) = document.frame.clone() else {
            return failed("it is still being opened, try again");
        };
        Ok(PresetTarget::Open {
            path: document.path.clone(),
            frame,
            recipe: Box::new(document.edits.recipe().clone()),
        })
    }

    /// Stop after the step of the current photo; the batch then ends with what was done.
    pub fn cancel_preset_batch(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.preset_batch.as_mut() {
            active.progress.cancelling = true;
            active.batch.cancel();
            cx.notify();
        }
    }

    /// Take over what the batch did since the last call.
    pub(super) fn process_preset_events(&mut self, cx: &mut Context<Self>) {
        let Some(mut active) = self.preset_batch.take() else {
            return;
        };
        let events: Vec<_> = active.batch.try_events().collect();
        for event in events {
            match event {
                PresetEvent::Started { index } => active.progress.current = index + 1,
                PresetEvent::Finished { index, outcome } => {
                    let entry = &mut active.photos[active.slots[index]];
                    entry.outcome = Some(self.written_outcome(&entry.photo, outcome));
                }
                PresetEvent::Measured { index, tone } => {
                    let entry = &mut active.photos[active.slots[index]];
                    entry.outcome = Some(match tone {
                        Ok(tone) => self.apply_measured(&entry.photo, &active.preset, &tone),
                        Err(reason) => PresetOutcome::Failed(reason),
                    });
                }
                PresetEvent::Ended => {
                    cx.emit(PresetApplied(Ok(active.photos)));
                    return cx.notify();
                }
            }
        }
        self.preset_batch = Some(active);
    }

    /// What became of a photo whose sidecar the engine wrote. The photo can have been opened
    /// since the batch started: unless it has unsaved work, it loads the new sidecar by itself.
    /// That work is saved over the preset, so the photo does not have it.
    fn written_outcome(&self, photo: &PhotoId, outcome: PresetOutcome) -> PresetOutcome {
        let open = (self.document.as_ref()).filter(|document| document.photo_id() == *photo);
        let unsaved = open.is_some_and(|document| document.has_unsaved_work(&self.tool))
            || self.saves.queued_recipe(photo).is_some();
        match outcome {
            PresetOutcome::Applied | PresetOutcome::AppliedWithoutAutoTone if unsaved => {
                PresetOutcome::Failed(BEING_EDITED.to_owned())
            }
            outcome => outcome,
        }
    }

    fn apply_measured(
        &mut self,
        photo: &PhotoId,
        preset: &Preset,
        tone: &MeasuredTone,
    ) -> PresetOutcome {
        let open = (self.document.as_mut()).filter(|document| document.photo_id() == *photo);
        let Some(document) = open.filter(|document| !document.read_only) else {
            return PresetOutcome::Failed(
                "it was closed while its tone was being measured".to_owned(),
            );
        };
        // A slider or tool in use has changes that the recipe does not hold yet.
        if document.edits.gesture_active() || self.tool.is_modified() {
            return PresetOutcome::Failed(BEING_EDITED.to_owned());
        }
        let outcome = document.apply_toned_preset(preset, tone);
        self.queue_preview();
        outcome
    }
}

/// Move the open photo to the front of the batch. Its edits were copied into the request and must
/// not change until it is measured, so it should not wait for the others.
fn open_photo_first(targets: &mut [PresetTarget], slots: &mut [usize]) {
    let open = (targets.iter()).position(|target| matches!(target, PresetTarget::Open { .. }));
    if let Some(index) = open {
        targets[..=index].rotate_right(1);
        slots[..=index].rotate_right(1);
    }
}
