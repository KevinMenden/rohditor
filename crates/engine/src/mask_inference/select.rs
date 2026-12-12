//! What object selection asks of the [`MaskService`](super::MaskService) and what it gets back.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rohditor_image::DisplayRgbImage;
use rohditor_neural::{InteractiveMask, LowResMask, ModelId, PromptPoint};

/// Clicks on one photo for the interactive model, or none to only prepare the photo.
#[derive(Debug, Clone)]
pub struct SelectRequest {
    /// Identifies the photo in the cache of encodings, as in a
    /// [`MaskRequest`](super::MaskRequest).
    pub photo: PathBuf,
    /// Neutral proxy render of the photo. The mask has this size, and the points are given
    /// over it.
    pub proxy: Arc<DisplayRgbImage<u8>>,
    /// The id of the interactive model chosen in the settings; `None` takes the default one.
    pub model: Option<String>,
    /// `None` only encodes the photo, so that the first click is answered quickly.
    pub prompt: Option<Prompt>,
}

/// All clicks of a selection so far, with the answer to the earlier ones.
#[derive(Debug, Clone)]
pub struct Prompt {
    /// At least one, over the proxy.
    pub points: Vec<PromptPoint>,
    /// The low-resolution answer to the earlier clicks, which the model refines.
    pub previous: Option<Arc<LowResMask>>,
}

/// The answer to a [`SelectRequest`].
#[derive(Debug)]
pub struct Selection {
    pub photo: PathBuf,
    pub model: ModelId,
    /// What the clicks select; `None` for a request without clicks.
    pub mask: Option<InteractiveMask>,
    /// Which execution provider ran the model, such as "GPU (WebGPU)".
    pub execution_provider: String,
    /// The encoding came from the cache.
    pub from_cache: bool,
    /// Time the model took for this request.
    pub elapsed: Duration,
}
