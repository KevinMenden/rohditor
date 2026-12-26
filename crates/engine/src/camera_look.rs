//! Fitting a photo's **Camera look** for the Matched rendering profile, for the open photo (in
//! the background, see `coordinator`) and for photos that are exported without being opened.

use rohditor_core::{CameraLook, CancellationToken, CpuPipeline, match_camera_look};
use rohditor_edit::CameraProfileSelection;
use rohditor_raw::{EncodedPreview, RawError, RawFrame};

/// Fit the look of `frame` to its embedded JPEG, given as the decoder returned it. The error is
/// for the user, and the photo then keeps the typical camera look.
pub(crate) fn fit_camera_look(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    preview: Result<Option<EncodedPreview>, RawError>,
    camera_profile: &CameraProfileSelection,
    cancellation: &CancellationToken,
) -> Result<CameraLook, String> {
    let preview = preview
        .map_err(|error| format!("Could not read the embedded preview: {error}"))?
        .ok_or_else(|| "The file has no embedded preview to match".to_owned())?;
    match_camera_look(pipeline, frame, &preview, camera_profile, cancellation)
        .map_err(|error| error.to_string())
}
