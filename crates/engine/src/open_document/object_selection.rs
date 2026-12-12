//! Object selection on an open document: clicks on the photo select an object as an AI mask
//! ([`AiMaskKind::Object`]), found by the interactive segmentation model.
//!
//! ```text
//! start_object_selection -> worker renders the proxy        (WorkerEvent::MaskProxyReady)
//! (the proxy arrives)    -> MaskService encodes the photo   (MaskEvent::Selected, no mask)
//! click_object           -> MaskService decodes the clicks  (MaskEvent::Selected)
//! (the answer arrives)   -> the raster joins the recipe     (one undo step per click)
//! ```
//!
//! The frontend routes the worker's and the service's events through the same calls as for the
//! Subject and Sky masks ([`OpenDocument::ai_mask_proxy_ready`], [`OpenDocument::ai_mask_event`]),
//! which hand object selection what is its own.
//!
//! The first answer adds a layer named "Object" and every later one replaces its raster, so the
//! Masks tool's tint shows the selection as it grows, and the selection is in the recipe at every
//! step: ending it needs no commit. Each click is one undo step. The selection remembers what it
//! put into the recipe, so before a click it can tell where the user undid back to and continue
//! from those clicks; when its raster is gone or was changed otherwise, the next click starts a
//! new mask.

use std::sync::Arc;

use rohditor_core::{MaskProxy, OutputGeometry, PreviewOptions, is_effectively_empty};
use rohditor_edit::{AiMaskKind, EditRecipe, MaskShape, RasterMask};
use rohditor_neural::{LowResMask, PromptLabel, PromptPoint};

use super::OpenDocument;
use super::ai_masks::AiMaskFailure;
use crate::coordinator::RenderCoordinator;
use crate::document::PreviewTicket;
use crate::mask_inference::{
    MaskEvent, MaskFailure, MaskService, MaskStage, MaskTicket, Prompt, SelectRequest, Selection,
};
use crate::tools::{MaskToolSession, add_ai_mask, ai_mask_room, replace_ai_mask};

/// What the frontend shows about object selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectSelectionStatus {
    /// Rendering the image the model looks at.
    Preparing,
    /// Loading the model, which takes seconds the first time.
    LoadingModel,
    /// The model looks at the photo, once per photo; clicks wait for it.
    Analyzing,
    /// Waiting for a click; `clicks` is how many the selection has.
    Ready { clicks: usize },
    /// The model is answering a click.
    Selecting,
    /// The last click selected (almost) nothing, so it was taken back.
    NothingFound,
    /// Object selection cannot go on. Starting it again is "Try again".
    Failed(AiMaskFailure),
}

impl ObjectSelectionStatus {
    /// The model is working.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(
            self,
            Self::Preparing | Self::LoadingModel | Self::Analyzing | Self::Selecting
        )
    }
}

/// One click: where on the developed frame (`0..1`), and whether it selects or leaves out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectClick {
    pub at: (f64, f64),
    pub label: PromptLabel,
}

/// The selection of one object, from its start until it ends.
#[derive(Default)]
pub(super) struct ObjectSelection {
    /// The interactive model chosen in the settings.
    model: Option<String>,
    proxy: ProxyState,
    job: Option<Job>,
    /// Every click of the selection, also those still being answered.
    clicks: Vec<ObjectClick>,
    /// What the selection put into the recipe, oldest first.
    steps: Vec<Step>,
    /// The layer and component of the mask being made, once its first answer is in the recipe.
    target: Option<(u32, usize)>,
    /// An answer waiting for a slider gesture to end, so that the gesture stays one undo step.
    pending: Option<Step>,
    nothing_found: bool,
    failure: Option<AiMaskFailure>,
}

#[derive(Default)]
enum ProxyState {
    /// Before the proxy was asked for, or after asking failed.
    #[default]
    None,
    Rendering(PreviewTicket),
    Ready(Arc<MaskProxy>),
}

/// The request the selection waits for.
struct Job {
    ticket: MaskTicket,
    /// How many clicks it answers; 0 only prepares the photo.
    clicks: usize,
    stage: Option<MaskStage>,
}

/// One answer as it went into the recipe.
struct Step {
    /// How many clicks it answers.
    clicks: usize,
    /// What the model refines on the next click.
    low_res: Arc<LowResMask>,
    raster: RasterMask,
}

impl ObjectSelection {
    fn fail(&mut self, reason: AiMaskFailure) {
        self.failure = Some(reason);
        self.job = None;
        self.pending = None;
    }

    /// Before a click: continue from the answer the recipe still holds. That is the last one
    /// unless the user undid some, in which case the clicks after it are dropped too. When the
    /// recipe holds none of them, the next answer starts a new mask.
    fn follow_recipe(&mut self, recipe: &EditRecipe) {
        let Some((layer, component)) = self.target else {
            return;
        };
        let shown = recipe
            .local
            .layer(layer)
            .and_then(|layer| layer.components.get(component))
            .and_then(|component| match &component.shape {
                MaskShape::Raster(raster) => Some(raster),
                _ => None,
            });
        match shown.and_then(|raster| self.steps.iter().rposition(|step| step.raster == *raster)) {
            Some(last) if last + 1 == self.steps.len() => {}
            Some(index) => {
                self.steps.truncate(index + 1);
                self.clicks.truncate(self.steps[index].clicks);
                // An answer to the dropped clicks would be stale.
                self.job = None;
                self.pending = None;
            }
            None => {
                self.target = None;
                self.steps.clear();
                self.clicks.clear();
                self.job = None;
                self.pending = None;
            }
        }
    }

    /// The prompt of all clicks, over `proxy`, refining the last answer.
    fn prompt(&self, proxy: &MaskProxy) -> Option<Prompt> {
        if self.clicks.is_empty() {
            return None;
        }
        let points = self
            .clicks
            .iter()
            .map(|click| {
                let (x, y) = proxy.prompt_point(click.at);
                PromptPoint {
                    x: x.clamp(0.0, 1.0) as f32,
                    y: y.clamp(0.0, 1.0) as f32,
                    label: click.label,
                }
            })
            .collect();
        let previous = self.steps.last().map(|step| Arc::clone(&step.low_res));
        Some(Prompt { points, previous })
    }
}

impl OpenDocument {
    /// Start selecting an object by clicks, with the interactive model `model` chosen in the
    /// settings (`None`: the default one). Ends a selection in progress. The photo is prepared
    /// right away, so that the first click is answered quickly; follow it with
    /// [`Self::object_selection_status`].
    pub fn start_object_selection(
        &mut self,
        coordinator: &RenderCoordinator,
        service: &MaskService,
        model: Option<String>,
        options: PreviewOptions,
    ) {
        self.end_object_selection(service);
        let mut selection = ObjectSelection {
            model,
            ..ObjectSelection::default()
        };
        match self.frame.clone() {
            None => selection.fail(AiMaskFailure::Other(
                "The photo is still opening".to_owned(),
            )),
            Some(frame) => match ai_mask_room(self.edits.recipe()) {
                Err(limit) => selection.fail(AiMaskFailure::Limit(limit)),
                Ok(()) => {
                    let ticket = self.ticket();
                    let recipe = self.edits.recipe().clone();
                    match coordinator.render_mask_proxy(ticket, frame, recipe, options) {
                        Ok(()) => selection.proxy = ProxyState::Rendering(ticket),
                        Err(message) => selection.fail(AiMaskFailure::Other(message)),
                    }
                }
            },
        }
        self.object_selection = Some(selection);
    }

    /// Stop selecting: the running request stops, and what was selected stays in the recipe.
    /// Call it when the frontend leaves object selection, and before dropping the document.
    pub fn end_object_selection(&mut self, service: &MaskService) {
        if let Some(selection) = self.object_selection.take()
            && selection.job.is_some()
        {
            service.cancel();
        }
    }

    /// Whether object selection is going on (or failed and says why).
    #[must_use]
    pub const fn is_selecting_object(&self) -> bool {
        self.object_selection.is_some()
    }

    /// What to show about object selection, while it goes on.
    #[must_use]
    pub fn object_selection_status(&self) -> Option<ObjectSelectionStatus> {
        let selection = self.object_selection.as_ref()?;
        Some(if let Some(reason) = &selection.failure {
            ObjectSelectionStatus::Failed(reason.clone())
        } else if matches!(selection.proxy, ProxyState::Rendering(_)) {
            ObjectSelectionStatus::Preparing
        } else if let Some(job) = &selection.job {
            match job.stage {
                Some(MaskStage::LoadingModel) => ObjectSelectionStatus::LoadingModel,
                Some(MaskStage::Encoding) => ObjectSelectionStatus::Analyzing,
                _ if job.clicks == 0 => ObjectSelectionStatus::Analyzing,
                _ => ObjectSelectionStatus::Selecting,
            }
        } else if selection.pending.is_some() {
            ObjectSelectionStatus::Selecting
        } else if selection.nothing_found {
            ObjectSelectionStatus::NothingFound
        } else {
            ObjectSelectionStatus::Ready {
                clicks: selection.clicks.len(),
            }
        })
    }

    /// The clicks of the selection, for drawing them on the photo.
    #[must_use]
    pub fn object_clicks(&self) -> &[ObjectClick] {
        self.object_selection
            .as_ref()
            .map_or(&[], |selection| &selection.clicks)
    }

    /// A click on the photo at `position`, `0..1` over the image shown with `geometry`:
    /// [`PromptLabel::Foreground`] adds what is there to the selection, `Background` leaves it
    /// out. Ignored when no selection goes on or it failed.
    pub fn click_object(
        &mut self,
        service: &MaskService,
        geometry: &OutputGeometry,
        position: (f64, f64),
        label: PromptLabel,
    ) {
        let recipe = self.edits.recipe();
        let Some(selection) = self
            .object_selection
            .as_mut()
            .filter(|selection| selection.failure.is_none())
        else {
            return;
        };
        selection.follow_recipe(recipe);
        selection.nothing_found = false;
        let at = geometry.display_to_developed(position);
        selection.clicks.push(ObjectClick { at, label });
        // Before the proxy is there, the clicks wait for it.
        if matches!(selection.proxy, ProxyState::Ready(_)) {
            self.send_object_request(service);
        }
    }

    /// Ask the service about the clicks so far, or only to prepare the photo without any.
    fn send_object_request(&mut self, service: &MaskService) {
        let Some(selection) = self.object_selection.as_mut() else {
            return;
        };
        let ProxyState::Ready(proxy) = &selection.proxy else {
            return;
        };
        let request = SelectRequest {
            photo: self.path.clone(),
            proxy: Arc::clone(&proxy.image),
            model: selection.model.clone(),
            prompt: selection.prompt(proxy),
        };
        selection.job = Some(Job {
            ticket: service.select(request),
            clicks: selection.clicks.len(),
            stage: None,
        });
    }

    /// The worker rendered a proxy. Returns whether it was object selection's; then the photo is
    /// prepared, or the clicks made meanwhile are answered.
    pub(super) fn object_proxy_ready(
        &mut self,
        ticket: PreviewTicket,
        proxy: &Arc<MaskProxy>,
        service: &MaskService,
    ) -> bool {
        let Some(selection) = self.object_selection.as_mut() else {
            return false;
        };
        if !matches!(selection.proxy, ProxyState::Rendering(awaited) if awaited == ticket) {
            return false;
        }
        selection.proxy = ProxyState::Ready(Arc::clone(proxy));
        self.send_object_request(service);
        true
    }

    /// The worker could not render the proxy. Returns whether it was object selection's.
    pub(super) fn object_proxy_failed(&mut self, ticket: PreviewTicket, message: &str) -> bool {
        let Some(selection) = self.object_selection.as_mut() else {
            return false;
        };
        if !matches!(selection.proxy, ProxyState::Rendering(awaited) if awaited == ticket) {
            return false;
        }
        selection.proxy = ProxyState::None;
        selection.fail(AiMaskFailure::Other(message.to_owned()));
        true
    }

    /// The mask service reported on a request. `None` when it is not one object selection waits
    /// for; otherwise whether the recipe changed, so the caller must queue a preview.
    pub(super) fn object_selection_event(
        &mut self,
        event: &MaskEvent,
        tool: Option<&mut MaskToolSession>,
    ) -> Option<bool> {
        let selection = self.object_selection.as_mut()?;
        let job = selection.job.as_mut()?;
        match event {
            MaskEvent::Progress { ticket, stage } if *ticket == job.ticket => {
                job.stage = Some(*stage);
                Some(false)
            }
            MaskEvent::Selected { ticket, result } if *ticket == job.ticket => {
                let clicks = job.clicks;
                selection.job = None;
                selection.take_answer(result, clicks);
                Some(self.sync_object_selection(tool))
            }
            MaskEvent::Cancelled { ticket } if *ticket == job.ticket => {
                // Stopped from outside, by a Subject or Sky request say: the clicks wait for the
                // next one.
                selection.job = None;
                Some(false)
            }
            MaskEvent::Failed { ticket, failure } if *ticket == job.ticket => {
                selection.fail(match failure {
                    MaskFailure::ModelMissing { path, .. } => {
                        AiMaskFailure::ModelMissing { path: path.clone() }
                    }
                    other => AiMaskFailure::Other(other.to_string()),
                });
                Some(false)
            }
            _ => None,
        }
    }

    /// Puts a waiting answer into the recipe once no slider gesture is going on: installing it
    /// would end the gesture, which would split its undo step. Cheap enough to run every frame.
    /// The first answer of a selection selects its new layer in `tool`. Returns whether the
    /// recipe changed, so the caller must queue a preview.
    pub fn sync_object_selection(&mut self, tool: Option<&mut MaskToolSession>) -> bool {
        if self.edits.gesture_active() {
            return false;
        }
        let Some(selection) = self.object_selection.as_mut() else {
            return false;
        };
        let Some(step) = selection.pending.take() else {
            return false;
        };
        let recipe = self.edits.recipe();
        let replaced = selection.target.and_then(|(layer, component)| {
            replace_ai_mask(recipe, layer, component, step.raster.clone())
        });
        let (next, added) = match replaced {
            Some(next) => (next, None),
            // The first answer, or the mask was removed meanwhile.
            None => match add_ai_mask(recipe, step.raster.clone()) {
                Ok((next, layer)) => (next, Some(layer)),
                Err(limit) => {
                    selection.fail(AiMaskFailure::Limit(limit));
                    return false;
                }
            },
        };
        if let Err(error) = next.validate() {
            selection.fail(AiMaskFailure::Other(error.to_string()));
            return false;
        }
        let changed = self.edits.set_discrete(next);
        if let Some(layer) = added {
            selection.target = Some((layer, 0));
            selection.steps.clear();
            if let Some(tool) = tool {
                tool.select_layer(self.edits.recipe(), layer);
            }
        }
        selection.steps.push(step);
        changed
    }
}

impl ObjectSelection {
    /// The service answered `clicks` clicks (none: the photo is prepared).
    fn take_answer(&mut self, result: &Selection, clicks: usize) {
        let ProxyState::Ready(proxy) = &self.proxy else {
            return;
        };
        let Some(answer) = &result.mask else {
            // Prepared. Clicks made since then were not part of it.
            return;
        };
        match proxy.raster_mask(&answer.mask, AiMaskKind::Object) {
            Ok(raster) if is_effectively_empty(&raster) => {
                // Take the clicks back, so that the next one starts from the last answer.
                let kept = self.steps.last().map_or(0, |step| step.clicks);
                self.clicks.truncate(kept);
                self.nothing_found = true;
            }
            Ok(raster) => {
                self.pending = Some(Step {
                    clicks,
                    low_res: Arc::new(answer.low_res_mask.clone()),
                    raster,
                });
            }
            Err(error) => self.fail(AiMaskFailure::Other(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests;
