//! AI masks (subject, sky) of an open document: from a request to a new mask layer.
//!
//! A request goes through three steps, each answered later and from another thread:
//!
//! ```text
//! request_ai_mask      -> worker renders the proxy        (WorkerEvent::MaskProxyReady)
//! ai_mask_proxy_ready  -> MaskService runs the model      (MaskEvent::Ready)
//! ai_mask_event        -> the raster joins the recipe     (one undo step)
//! ```
//!
//! The frontend routes the two events here and shows [`OpenDocument::ai_mask_status`]. Object
//! selection (`object_selection`) uses the same two events, and takes those that are its own. Nothing
//! enters the recipe until the mask exists, so undo history never holds a half-made layer, and
//! the result is stored as a raster shape: reopening the photo, undo and redo never run a model.
//!
//! An event is accepted only when its ticket is the one the document waits for. A newer request,
//! a cancel or a closed document therefore make every older answer harmless. The proxy does not
//! depend on the edits, so edits made while it is being prepared do not stale it.

use std::sync::Arc;

use rohditor_core::{MaskProxy, PreviewOptions, is_effectively_empty};
use rohditor_edit::{AiMaskKind, MaskShape, RasterMask};
use thiserror::Error;

use super::OpenDocument;
use crate::coordinator::RenderCoordinator;
use crate::document::PreviewTicket;
use crate::mask_inference::{
    MaskEvent, MaskFailure, MaskRequest, MaskService, MaskStage, MaskTicket,
};
use crate::tools::{MaskLimit, MaskToolSession, add_ai_mask, ai_mask_room, replace_ai_mask};

/// What a finished mask is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiMaskTarget {
    /// A new mask layer.
    NewLayer,
    /// Detect again: swap the map of a raster component, keeping the layer's sliders.
    Replace { layer: u32, component: usize },
}

/// Why no mask was made.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AiMaskFailure {
    /// The model of the kind is not installed. `path` is where it is expected.
    #[error("the model is not installed (expected at {path})")]
    ModelMissing { path: String },
    /// The recipe has no room for another AI mask.
    #[error("{0}")]
    Limit(MaskLimit),
    #[error("{0}")]
    Other(String),
}

/// What the frontend shows about the AI mask being made, or the one that just failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiMaskStatus {
    /// Rendering the image the model looks at.
    Preparing(AiMaskKind),
    /// Loading the model, which takes seconds the first time.
    LoadingModel(AiMaskKind),
    /// The model is running (or its map is about to be added).
    Finding(AiMaskKind),
    /// No mask was made. [`OpenDocument::request_ai_mask`] again with `kind` and `target` is
    /// "Try again"; [`OpenDocument::dismiss_ai_mask_status`] closes the message.
    Failed {
        kind: AiMaskKind,
        target: AiMaskTarget,
        reason: AiMaskFailure,
    },
    /// The model ran but selected (almost) nothing, so no layer was added.
    NotFound(AiMaskKind),
}

impl AiMaskStatus {
    /// Work is going on, which [`OpenDocument::cancel_ai_mask`] can stop.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(
            self,
            Self::Preparing(_) | Self::LoadingModel(_) | Self::Finding(_)
        )
    }
}

/// Where the document is with its AI mask request. At most one request is tracked: a new one
/// replaces the old.
#[derive(Default)]
pub(super) enum AiMaskState {
    #[default]
    Idle,
    /// The worker renders the proxy.
    Proxy {
        kind: AiMaskKind,
        target: AiMaskTarget,
        ticket: PreviewTicket,
    },
    /// The service runs the model on the proxy.
    Inference {
        kind: AiMaskKind,
        target: AiMaskTarget,
        ticket: MaskTicket,
        /// Maps the answer back into the developed frame.
        proxy: Arc<MaskProxy>,
        stage: MaskStage,
    },
    /// The mask is made but a slider gesture is going on: it joins the recipe when that ends, so
    /// the gesture stays one undo step.
    Done {
        kind: AiMaskKind,
        target: AiMaskTarget,
        raster: RasterMask,
    },
    Failed {
        kind: AiMaskKind,
        target: AiMaskTarget,
        reason: AiMaskFailure,
    },
    NotFound(AiMaskKind),
}

/// How installing a finished mask ended, short of a failure.
enum Installed {
    /// The recipe now holds the mask in this layer.
    Layer(u32),
    /// The layer or component to replace is gone.
    TargetGone,
    /// The recipe already had exactly this mask.
    Unchanged,
}

impl OpenDocument {
    /// What to show about the AI mask in progress or just failed, if anything.
    #[must_use]
    pub fn ai_mask_status(&self) -> Option<AiMaskStatus> {
        match &self.ai_mask {
            AiMaskState::Idle => None,
            AiMaskState::Proxy { kind, .. } => Some(AiMaskStatus::Preparing(*kind)),
            AiMaskState::Inference {
                kind,
                stage: MaskStage::LoadingModel,
                ..
            } => Some(AiMaskStatus::LoadingModel(*kind)),
            AiMaskState::Inference { kind, .. } | AiMaskState::Done { kind, .. } => {
                Some(AiMaskStatus::Finding(*kind))
            }
            AiMaskState::Failed {
                kind,
                target,
                reason,
            } => Some(AiMaskStatus::Failed {
                kind: *kind,
                target: *target,
                reason: reason.clone(),
            }),
            AiMaskState::NotFound(kind) => Some(AiMaskStatus::NotFound(*kind)),
        }
    }

    /// Start making an AI mask of `kind`, replacing any request in progress. Nothing changes in
    /// the recipe until the mask is ready; follow the progress with [`Self::ai_mask_status`].
    pub fn request_ai_mask(
        &mut self,
        coordinator: &RenderCoordinator,
        kind: AiMaskKind,
        target: AiMaskTarget,
        options: PreviewOptions,
    ) {
        let Some(frame) = self.frame.clone() else {
            let reason = AiMaskFailure::Other("The photo is still opening".to_owned());
            self.ai_mask = AiMaskState::Failed {
                kind,
                target,
                reason,
            };
            return;
        };
        let Some(ticket) = self.begin_ai_mask(kind, target) else {
            return;
        };
        let recipe = self.edits.recipe().clone();
        if let Err(message) = coordinator.render_mask_proxy(ticket, frame, recipe, options) {
            let reason = AiMaskFailure::Other(message);
            self.ai_mask = AiMaskState::Failed {
                kind,
                target,
                reason,
            };
        }
    }

    /// Checks that the mask can be added and starts waiting for its proxy. `None` (and a
    /// [`AiMaskStatus::Failed`]) when it cannot, so no job is started for a mask that would
    /// not fit.
    fn begin_ai_mask(&mut self, kind: AiMaskKind, target: AiMaskTarget) -> Option<PreviewTicket> {
        let recipe = self.edits.recipe();
        let refusal = match target {
            AiMaskTarget::NewLayer => ai_mask_room(recipe).err().map(AiMaskFailure::Limit),
            AiMaskTarget::Replace { layer, component } => {
                let is_raster = recipe
                    .local
                    .layer(layer)
                    .and_then(|layer| layer.components.get(component))
                    .is_some_and(|component| matches!(component.shape, MaskShape::Raster(_)));
                (!is_raster).then(|| AiMaskFailure::Other("That mask no longer exists".to_owned()))
            }
        };
        if let Some(reason) = refusal {
            self.ai_mask = AiMaskState::Failed {
                kind,
                target,
                reason,
            };
            return None;
        }
        let ticket = self.ticket();
        self.ai_mask = AiMaskState::Proxy {
            kind,
            target,
            ticket,
        };
        Some(ticket)
    }

    /// The worker rendered a proxy. If it is the one awaited, the model starts on it.
    pub fn ai_mask_proxy_ready(
        &mut self,
        ticket: PreviewTicket,
        proxy: Arc<MaskProxy>,
        service: &MaskService,
    ) {
        if self.object_proxy_ready(ticket, &proxy, service) {
            return;
        }
        let AiMaskState::Proxy {
            kind,
            target,
            ticket: awaited,
        } = self.ai_mask
        else {
            return;
        };
        if awaited != ticket {
            return;
        }
        let job = service.request(MaskRequest {
            photo: self.path.clone(),
            kind,
            proxy: Arc::clone(&proxy.image),
        });
        self.ai_mask = AiMaskState::Inference {
            kind,
            target,
            ticket: job,
            proxy,
            stage: MaskStage::LoadingModel,
        };
    }

    /// The worker could not render the proxy.
    pub(super) fn ai_mask_proxy_failed(&mut self, ticket: PreviewTicket, message: String) {
        if self.object_proxy_failed(ticket, &message) {
            return;
        }
        if let AiMaskState::Proxy {
            kind,
            target,
            ticket: awaited,
        } = self.ai_mask
            && awaited == ticket
        {
            let reason = AiMaskFailure::Other(message);
            self.ai_mask = AiMaskState::Failed {
                kind,
                target,
                reason,
            };
        }
    }

    /// The mask service reported on a request. Events of requests this document does not wait
    /// for (superseded, cancelled, or another document's) are ignored, so the frontend can hand
    /// every event to every document.
    ///
    /// A finished mask is installed through [`Self::sync_ai_mask`] (or, for object selection,
    /// `sync_object_selection`), with `tool` to select the new layer when the Masks tool is open.
    /// Returns whether the recipe changed, so the caller must queue a preview.
    pub fn ai_mask_event(
        &mut self,
        event: MaskEvent,
        mut tool: Option<&mut MaskToolSession>,
    ) -> bool {
        if let Some(changed) = self.object_selection_event(&event, tool.as_deref_mut()) {
            return changed;
        }
        let AiMaskState::Inference {
            kind,
            target,
            ticket: awaited,
            proxy,
            stage,
        } = &mut self.ai_mask
        else {
            return false;
        };
        let (kind, target) = (*kind, *target);
        match event {
            MaskEvent::Progress { ticket, stage: now } if ticket == *awaited => {
                *stage = now;
                false
            }
            MaskEvent::Ready { ticket, result } if ticket == *awaited => {
                self.ai_mask = match proxy.raster_mask(&result.map, kind) {
                    Ok(raster) if is_effectively_empty(&raster) => AiMaskState::NotFound(kind),
                    Ok(raster) => AiMaskState::Done {
                        kind,
                        target,
                        raster,
                    },
                    Err(error) => AiMaskState::Failed {
                        kind,
                        target,
                        reason: AiMaskFailure::Other(error.to_string()),
                    },
                };
                self.sync_ai_mask(tool)
            }
            MaskEvent::Cancelled { ticket } if ticket == *awaited => {
                // Cancelled from outside (the service was told to stop): nothing is coming.
                self.ai_mask = AiMaskState::Idle;
                false
            }
            MaskEvent::Failed { ticket, failure } if ticket == *awaited => {
                let reason = match failure {
                    MaskFailure::ModelMissing { path, .. } => AiMaskFailure::ModelMissing { path },
                    other => AiMaskFailure::Other(other.to_string()),
                };
                self.ai_mask = AiMaskState::Failed {
                    kind,
                    target,
                    reason,
                };
                false
            }
            _ => false,
        }
    }

    /// Adds a finished mask to the recipe once no slider gesture is going on: installing it
    /// would end the gesture, which would split its undo step. Cheap enough to run every frame.
    /// Returns whether the recipe changed, so the caller must queue a preview.
    pub fn sync_ai_mask(&mut self, tool: Option<&mut MaskToolSession>) -> bool {
        if self.edits.gesture_active() || !matches!(self.ai_mask, AiMaskState::Done { .. }) {
            return false;
        }
        let AiMaskState::Done {
            kind,
            target,
            raster,
        } = std::mem::take(&mut self.ai_mask)
        else {
            return false;
        };
        match self.install_ai_mask(target, raster) {
            Ok(Installed::Layer(layer)) => {
                if matches!(target, AiMaskTarget::NewLayer)
                    && let Some(tool) = tool
                {
                    tool.select_layer(self.edits.recipe(), layer);
                }
                true
            }
            Ok(Installed::TargetGone) => {
                self.notice = Some("The mask was removed before the new one was ready".to_owned());
                false
            }
            Ok(Installed::Unchanged) => false,
            Err(reason) => {
                self.ai_mask = AiMaskState::Failed {
                    kind,
                    target,
                    reason,
                };
                false
            }
        }
    }

    /// Puts `raster` into the recipe as one undo step.
    fn install_ai_mask(
        &mut self,
        target: AiMaskTarget,
        raster: RasterMask,
    ) -> Result<Installed, AiMaskFailure> {
        let recipe = self.edits.recipe();
        let (next, layer) = match target {
            AiMaskTarget::NewLayer => add_ai_mask(recipe, raster).map_err(AiMaskFailure::Limit)?,
            AiMaskTarget::Replace { layer, component } => {
                match replace_ai_mask(recipe, layer, component, raster) {
                    Some(next) => (next, layer),
                    None => return Ok(Installed::TargetGone),
                }
            }
        };
        next.validate()
            .map_err(|error| AiMaskFailure::Other(error.to_string()))?;
        Ok(if self.edits.set_discrete(next) {
            Installed::Layer(layer)
        } else {
            Installed::Unchanged
        })
    }

    /// Stops the request in progress, if any, and forgets a finished or failed one. Call it
    /// before dropping a document that may be waiting for a mask, so the model stops.
    pub fn cancel_ai_mask(&mut self, service: &MaskService) {
        if matches!(self.ai_mask, AiMaskState::Inference { .. }) {
            service.cancel();
        }
        self.ai_mask = AiMaskState::Idle;
    }

    /// Closes a failure or "not found" message.
    pub fn dismiss_ai_mask_status(&mut self) {
        if matches!(
            self.ai_mask,
            AiMaskState::Failed { .. } | AiMaskState::NotFound(_)
        ) {
            self.ai_mask = AiMaskState::Idle;
        }
    }
}

#[cfg(test)]
mod tests;
