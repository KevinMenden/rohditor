//! The MCP prompts: ready-made instructions for jobs that take several tools in a loop.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{PromptMessage, Role};
use rmcp::{prompt, prompt_router};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::server::PhotoServer;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EditLikeReferenceRequest {
    /// The photo whose look to follow, as `list_photos` returns it.
    pub reference: String,
    /// The photos to edit, one path per line or separated by commas.
    pub photos: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateStyleSkillRequest {
    /// The edited photos that show the look, one path per line or separated by commas.
    pub photos: String,
    /// What to call the look.
    pub name: String,
}

#[prompt_router(router = "prompts", vis = "pub(crate)")]
impl PhotoServer {
    /// Edit photos so they look like a reference photo: copy its look, then correct each
    /// photo's exposure and white balance and compare previews until they match.
    #[prompt]
    async fn edit_like_reference(
        &self,
        Parameters(request): Parameters<EditLikeReferenceRequest>,
    ) -> Vec<PromptMessage> {
        vec![PromptMessage::new_text(
            Role::User,
            edit_like_reference_text(&request.reference, &request.photos),
        )]
    }

    /// Make a style skill, a named look to apply to other photos later, from a few photos that
    /// were edited in that look.
    #[prompt]
    async fn create_style_skill(
        &self,
        Parameters(request): Parameters<CreateStyleSkillRequest>,
    ) -> Vec<PromptMessage> {
        vec![PromptMessage::new_text(
            Role::User,
            create_style_skill_text(&request.photos, &request.name),
        )]
    }
}

/// The instructions of `edit_like_reference`: the loop of the agent support plan.
fn edit_like_reference_text(reference: &str, photos: &str) -> String {
    format!(
        "Edit these photos with Rohditor so that they look like the reference photo.\n\
         \n\
         Reference: {reference}\n\
         Photos to edit: {photos}\n\
         \n\
         1. Read the reference: get_edits, photo_stats, and render_preview both edited and \
         unedited, so you see what its edit does.\n\
         2. Read each photo to edit: photo_info, photo_stats and the unedited render_preview.\n\
         3. Copy the reference's look with copy_settings from the reference to the photos, \
         leaving out the sections that belong to each photo (the default does). Do not copy \
         white balance, crop, masks or lens corrections.\n\
         4. Correct each photo's exposure and white balance with set_parameters (relative \
         changes such as {{\"light.exposure\": {{\"add\": 0.3}}}} work well) or auto_adjust, \
         until its photo_stats and preview sit where the reference's do. The photos may be lit \
         differently, so match how they look, not the numbers. If the tones still differ, \
         match_tone fits the tone curve to the reference's; keep it only if the preview looks \
         right.\n\
         5. Compare each photo's edited render_preview with the reference's, adjust, and \
         repeat a few times at most. Stop when they look alike.\n\
         \n\
         Change only what the look needs. reset restores a section if a change goes wrong. \
         At the end, say in a few lines what you changed on each photo."
    )
}

/// The instructions of `create_style_skill`.
fn create_style_skill_text(photos: &str, name: &str) -> String {
    format!(
        "Make a Rohditor style skill called \"{name}\" from these edited photos, so that their \
         look can be given to other photos later.\n\
         \n\
         Photos: {photos}\n\
         \n\
         1. Read each photo: get_edits, and render_preview both edited and unedited, so you see \
         what its edit does.\n\
         2. Work out what the edits share. That is the look. What differs from photo to photo, \
         often exposure and white balance, belongs to each photo. If the photos do not share a \
         look, or one does not fit the others, say so and ask before going on.\n\
         3. Choose the sections that make the look. save_style_skill averages their values over \
         the photos.\n\
         4. Write a description of one or two sentences: what the look is, and for which photos \
         and requests to use it. Agents choose a style by it.\n\
         5. Write short instructions in Markdown for an agent that applies the look: what makes \
         it, when it fits and when it does not, what to keep per photo, and what to correct \
         after applying it, with the ranges you saw in these photos.\n\
         6. Save it with save_style_skill, then tell the user in a few lines what the style does \
         and which sections it sets."
    )
}
