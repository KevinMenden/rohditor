//! The tool that fits photos' tone curves to the tones of a reference photo.
//!
//! The fit is [`match_tone_curve`] of `rohditor-look`; like auto tone it is worked out from a
//! render of the photo's current edits and kept through [`PhotoHost::change_recipe`].

use std::path::Path;
use std::sync::Arc;

use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{tool, tool_router};
use rohditor_core::CancellationToken;
use rohditor_edit::ToneCurve;
use rohditor_look::{
    CropRect, LuminanceHistogram, ToneFitError, luminance_histogram, match_tone_curve,
    tone_difference,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::edit_tools::{PhotoResults, check_paths, display, each_photo};
use crate::host::{AGENT_LABEL_PREFIX, HostError, PhotoEdits, PhotoHost, PreviewVariant};
use crate::parameters::rounded;
use crate::server::{PhotoServer, STATS_LONG_EDGE, blocking};

const EDITS_CHANGED: &str =
    "its edits changed while it was measured, so it was left as it was; run match_tone again";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MatchToneRequest {
    /// The photos to change, as `list_photos` returns them.
    pub paths: Vec<String>,
    /// The photo whose tones to match, with its edits.
    pub reference: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct MatchToneOutcome {
    /// Whether the edits changed and were saved.
    pub changed: bool,
    /// How far the photo's tones were from the reference's before the match: the mean
    /// distance in display levels (0 to 255) between equally ranked pixels, darkest with
    /// darkest up to brightest with brightest.
    pub difference_before: f64,
    /// The same, measured on the photo with its new tone curve. What is left a tone curve
    /// cannot give, as when only one of the photos has a clipped sky.
    pub difference_after: f64,
    /// The new tone curve's `[input, output]` points, 0 (black) to 1 (white).
    pub curve: Vec<[f64; 2]>,
}

#[tool_router(router = match_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// Fit the tone curve of one or more photos so that their tones are spread like those of
    /// a reference photo with its edits, and save the edits. A measured starting point for
    /// making photos look alike: run it after `copy_settings` and after correcting exposure
    /// and white balance. It starts from each photo's current edits and changes only the tone
    /// curve, not color. It matches how much of the picture is dark or bright, not the
    /// subject, so check the preview when the scenes differ, and `reset` the section
    /// `tone_curve` if it does not suit the photo. A photo that would need an extreme curve is left
    /// as it was, with the reason. Each photo is developed twice, a few seconds each.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn match_tone(
        &self,
        Parameters(request): Parameters<MatchToneRequest>,
    ) -> Result<Json<PhotoResults<MatchToneOutcome>>, String> {
        check_paths(&request.paths)?;
        let host = Arc::clone(&self.host);
        let results = blocking(move |cancel| {
            let host = host.as_ref();
            let reference = Path::new(&request.reference);
            let reference = Reference {
                edits: host.edits(reference, cancel)?,
                tones: tones(host, reference, cancel)?,
            };
            each_photo(&request.paths, cancel, |path| {
                match_photo(host, path, &reference, cancel)
            })
        })
        .await?;
        Ok(Json(results))
    }
}

/// The photo to match, measured once for all photos of a call.
struct Reference {
    edits: PhotoEdits,
    tones: LuminanceHistogram,
}

fn match_photo(
    host: &dyn PhotoHost,
    path: &Path,
    reference: &Reference,
    cancel: &CancellationToken,
) -> Result<(String, MatchToneOutcome), HostError> {
    let refused =
        |reason: &dyn std::fmt::Display| HostError::failed("could not match", path, reason);
    // As for auto tone, the curve belongs to the recipe it was measured with.
    let measured = host.edits(path, cancel)?;
    if measured.id == reference.edits.id {
        return Err(refused(&"it is the reference"));
    }
    let before = tones(host, path, cancel)?;
    let curve = match_tone_curve(
        &measured.recipe().light.tone_curve,
        &before,
        &reference.tones,
    )
    .map_err(|error| refused(&advice(error)))?;

    let mut edits_changed = false;
    let mut change = |edits: &PhotoEdits| {
        let mut next = edits.recipe().clone();
        edits_changed = edits.recipe() != measured.recipe();
        if !edits_changed {
            next.light.tone_curve = curve.clone();
        }
        next
    };
    let label = format!("{AGENT_LABEL_PREFIX}match tone");
    let result = host.change_recipe(path, &label, &mut change, cancel)?;
    if edits_changed {
        return Err(refused(&EDITS_CHANGED));
    }
    let after = tones(host, path, cancel)?;
    let difference = |photo: &LuminanceHistogram| {
        f64::from(tone_difference(photo, &reference.tones).unwrap_or_default())
    };
    let outcome = MatchToneOutcome {
        changed: result.changed,
        difference_before: one_decimal(difference(&before)),
        difference_after: one_decimal(difference(&after)),
        curve: shown_points(&result.edits.recipe().light.tone_curve),
    };
    Ok((display(&result.edits), outcome))
}

/// The tones of the edited photo.
fn tones(
    host: &dyn PhotoHost,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<LuminanceHistogram, HostError> {
    let image = host
        .render(path, PreviewVariant::Edited, STATS_LONG_EDGE, cancel)?
        .image;
    Ok(luminance_histogram(&image, CropRect::full(&image)))
}

/// Why a fit was refused, with what the agent can do about it.
fn advice(error: ToneFitError) -> String {
    match error {
        ToneFitError::CurveTooSteep { .. } => {
            format!("{error}; bring its exposure closer to the reference's first")
        }
        other => other.to_string(),
    }
}

fn one_decimal(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn shown_points(curve: &ToneCurve) -> Vec<[f64; 2]> {
    (curve.points.iter())
        .map(|point| point.map(rounded))
        .collect()
}
