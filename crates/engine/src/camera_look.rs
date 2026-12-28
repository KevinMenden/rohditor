//! Fitting a photo's **Camera look** for the Matched rendering profile, for the open photo (in
//! the background, see `coordinator`) and for photos that are exported or rendered without being
//! opened.

use std::path::Path;

use rohditor_core::{
    CameraLook, CameraLookError, CancellationToken, CpuPipeline, match_camera_look,
};
use rohditor_edit::{CameraProfileSelection, EditRecipe, RenderingProfileSelection};
use rohditor_raw::{EncodedPreview, RawError, RawFrame};

use crate::camera_look_cache::{CameraLookCache, CameraLookCacheEntry};

/// Give `recipe` the camera look of the photo at `source` when it wants one and does not hold it,
/// as opening the photo in the editor does. That is every unedited photo, and an edit saved before
/// its fit was done. The look comes from `cache` when the photo was fitted before, and goes into
/// it otherwise. `preview` reads the embedded JPEG. A failed or cancelled fit leaves the typical
/// camera look.
pub fn fit_missing_look(
    cache: Option<&CameraLookCache>,
    pipeline: &CpuPipeline,
    source: &Path,
    frame: &RawFrame,
    preview: impl FnOnce() -> Result<Option<EncodedPreview>, RawError>,
    recipe: &mut EditRecipe,
    cancellation: &CancellationToken,
) {
    let matched = matches!(
        recipe.rendering.profile,
        RenderingProfileSelection::RohditorMatched { .. }
    );
    if !matched || recipe.rendering.camera_tone.is_some() {
        return;
    }
    let camera_profile = &recipe.color.camera_profile;
    let stored = cache.and_then(|cache| cache.entry(source, &frame.info, camera_profile));
    match camera_look(
        stored.as_ref(),
        pipeline,
        frame,
        preview,
        camera_profile,
        cancellation,
    ) {
        Ok(look) => look.store_in(&mut recipe.rendering),
        Err(error) => tracing::warn!(%error, "rendering with the typical camera look"),
    }
}

/// The look of `frame`: the one in `stored`, or a new fit to its embedded JPEG, which goes into
/// it. `preview` reads that JPEG with the decoder. The error is for the user, and the photo then
/// keeps the typical camera look.
pub(crate) fn camera_look(
    stored: Option<&CameraLookCacheEntry>,
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    preview: impl FnOnce() -> Result<Option<EncodedPreview>, RawError>,
    camera_profile: &CameraProfileSelection,
    cancellation: &CancellationToken,
) -> Result<CameraLook, String> {
    if let Some(outcome) = stored.and_then(CameraLookCacheEntry::load) {
        return outcome;
    }
    let store = |outcome: Result<&CameraLook, &str>| {
        if let Some(entry) = stored {
            entry.store(outcome);
        }
    };
    let preview =
        preview().map_err(|error| format!("Could not read the embedded preview: {error}"))?;
    let Some(preview) = preview else {
        let reason = "The file has no embedded preview to match";
        store(Err(reason));
        return Err(reason.to_owned());
    };
    match match_camera_look(pipeline, frame, &preview, camera_profile, cancellation) {
        Ok(look) => {
            store(Ok(&look));
            Ok(look)
        }
        Err(error) => {
            let reason = error.to_string();
            if is_about_the_photo(&error) {
                store(Err(&reason));
            }
            Err(reason)
        }
    }
}

/// Whether the photo would be refused again, unlike a cancelled render or a failed read, which
/// may work the next time.
const fn is_about_the_photo(error: &CameraLookError) -> bool {
    match error {
        CameraLookError::PreviewTooSmall { .. }
        | CameraLookError::FramingMismatch
        | CameraLookError::Rejected(_) => true,
        CameraLookError::Decode(_) | CameraLookError::Render(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_stored_but_a_failed_read_is_not() {
        let root = tempfile::tempdir().expect("folder");
        let mut frame = crate::coordinator::fake_frame();
        frame.info.source_identity = Some(rohditor_raw::SourceIdentity {
            size_bytes: 4,
            modified_unix_nanos: Some(1),
            filesystem_device: None,
            filesystem_inode: None,
        });
        let profile = CameraProfileSelection::Automatic;
        let entry = CameraLookCache::new(root.path())
            .entry(Path::new("a.arw"), &frame.info, &profile)
            .expect("identity is known");
        let outcome = |preview: Result<Option<EncodedPreview>, RawError>| {
            camera_look(
                Some(&entry),
                &CpuPipeline::default(),
                &frame,
                || preview,
                &profile,
                &CancellationToken::new(),
            )
        };

        let unreadable = RawError::Corrupt {
            path: "a.arw".into(),
            reason: "the drive is gone".to_owned(),
        };
        outcome(Err(unreadable)).expect_err("nothing to fit to");
        assert_eq!(entry.load(), None);

        let refusal = outcome(Ok(None)).expect_err("nothing to fit to");
        assert_eq!(entry.load(), Some(Err(refusal)));
    }
}
