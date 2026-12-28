//! The tool that makes a **Style skill** from a few edited photos.
//!
//! The look is the average of the photos' edits; the agent writes the description and the
//! instructions, and the before/after examples are renders of the same photos.

use std::path::Path;
use std::sync::Arc;

use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{tool, tool_router};
use rohditor_core::CancellationToken;
use rohditor_edit::{RecipeSection, average_sections, changed_sections};
use rohditor_engine::presets::Preset;
use rohditor_engine::style_skills::{MAX_EXAMPLES, NewStyleSkill, check_new};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::host::{HostError, PhotoEdits, PhotoHost, PreviewVariant};
use crate::jpeg::encode_jpeg;
use crate::server::{MAX_PREVIEW_LONG_EDGE, PhotoServer, blocking};
use crate::style_skills::StyleSkillSummary;

/// Each photo gives a before and an after image.
const MAX_PHOTOS: usize = MAX_EXAMPLES / 2;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SaveStyleSkillRequest {
    /// The new style's name: lowercase letters, digits and single hyphens, such as
    /// `warm-film`. It must not exist yet.
    pub name: String,
    /// What the look is and when to use it, in one or two sentences: agents choose a style by
    /// it. At most 1024 characters.
    pub description: String,
    /// Markdown for the agent that applies the style: what makes the look, what to keep per
    /// photo and what to correct after applying it.
    pub instructions: String,
    /// One to four photos edited in this look, as `list_photos` returns them, the most typical
    /// first.
    pub paths: Vec<String>,
    /// The sections that make the look. Defaults to those that more than half of the photos
    /// changed, except the `photo_specific` ones.
    #[serde(default)]
    #[schemars(with = "Option<Vec<String>>")]
    pub sections: Option<Vec<RecipeSection>>,
}

#[tool_router(router = save_style_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// Make a new style skill from one to four photos edited in the same look. Its values are
    /// the average of the photos' edits; what has no average (switches, choices, curves with
    /// different points) comes from the first photo. Each photo is rendered before and after
    /// its edits as example images, which are stored with the style. Read the photos' edits
    /// with `get_edits` first, to describe the look and to choose its sections. An existing
    /// style skill is never replaced.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn save_style_skill(
        &self,
        Parameters(request): Parameters<SaveStyleSkillRequest>,
    ) -> Result<Json<StyleSkillSummary>, String> {
        let host = Arc::clone(&self.host);
        let skill = blocking(move |cancel| {
            check(host.as_ref(), &request)
                .map_err(|reason| HostError::style_not_saved(&request.name, reason))?;
            let skill = NewStyleSkill {
                preset: averaged_preset(host.as_ref(), &request, cancel)?,
                examples: render_examples(host.as_ref(), &request.paths, cancel)?,
                name: request.name,
                description: request.description,
                instructions: request.instructions,
            };
            host.save_style_skill(&skill)
        })
        .await?;
        Ok(Json(StyleSkillSummary::new(&skill)))
    }
}

/// Refuse what can be refused before any photo is rendered.
fn check(host: &dyn PhotoHost, request: &SaveStyleSkillRequest) -> Result<(), String> {
    check_new(&request.name, &request.description, &request.instructions)?;
    if host.style_skills().find(&request.name).is_some() {
        return Err("a style skill of this name exists".to_owned());
    }
    for (field, text) in [
        ("description", &request.description),
        ("instructions", &request.instructions),
    ] {
        if text.trim().is_empty() {
            return Err(format!("{field} is empty"));
        }
    }
    if !(1..=MAX_PHOTOS).contains(&request.paths.len()) {
        return Err(format!(
            "it takes 1 to {MAX_PHOTOS} photos, not {}",
            request.paths.len()
        ));
    }
    Ok(())
}

/// The look the photos share, as a preset.
fn averaged_preset(
    host: &dyn PhotoHost,
    request: &SaveStyleSkillRequest,
    cancel: &CancellationToken,
) -> Result<Preset, HostError> {
    let refused = |reason: String| HostError::style_not_saved(&request.name, reason);
    let mut photos = Vec::new();
    for path in &request.paths {
        let edits = host.edits(Path::new(path), cancel)?;
        if edits.saved.is_none() {
            return Err(refused(format!("{path} has no edits")));
        }
        photos.push(edits);
    }
    let sections = (request.sections.clone()).unwrap_or_else(|| shared_sections(&photos));
    if sections.is_empty() {
        return Err(refused(
            "the photos share no edited section outside the photo-specific ones; name the \
             sections that make the look"
                .to_owned(),
        ));
    }
    let recipes: Vec<_> = photos.iter().map(|edits| edits.recipe().clone()).collect();
    let average = average_sections(&recipes, &sections)
        .ok_or_else(|| refused("there are no photos".to_owned()))?;
    Preset::new(&request.name, &average, &sections).map_err(|error| refused(error.to_string()))
}

/// The sections more than half of the photos changed, without those that describe one photo.
fn shared_sections(photos: &[PhotoEdits]) -> Vec<RecipeSection> {
    let changed: Vec<_> = (photos.iter())
        .map(|edits| changed_sections(edits.recipe(), &edits.defaults))
        .collect();
    RecipeSection::ALL
        .into_iter()
        .filter(|section| !section.is_photo_specific())
        .filter(|section| {
            let count = changed.iter().filter(|list| list.contains(section)).count();
            2 * count > photos.len()
        })
        .collect()
}

/// `1-before.jpg` and `1-after.jpg` for the first photo, and so on. The names say nothing of
/// the photos' own.
fn render_examples(
    host: &dyn PhotoHost,
    paths: &[String],
    cancel: &CancellationToken,
) -> Result<Vec<(String, Vec<u8>)>, HostError> {
    let mut examples = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let path = Path::new(path);
        for (variant, when) in [
            (PreviewVariant::Unedited, "before"),
            (PreviewVariant::Edited, "after"),
        ] {
            let image = host
                .render(path, variant, MAX_PREVIEW_LONG_EDGE as usize, cancel)?
                .image;
            let jpeg = encode_jpeg(&image)
                .map_err(|error| HostError::failed("could not encode a preview of", path, error))?;
            examples.push((format!("{}-{when}.jpg", index + 1), jpeg));
        }
    }
    Ok(examples)
}
