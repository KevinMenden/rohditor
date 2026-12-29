//! **Style skills** for agents: the looks of the user and of enabled **Preset packs** in the open Agent Skills layout, served as
//! tools, MCP prompts and MCP resources.
//!
//! The folders are read by `rohditor_engine::style_skills` each time they are asked for, so a
//! skill added or edited while the server runs shows up at once. A skill's look is its preset;
//! `apply_style` applies it with the same machinery as `apply_preset`, so each photo is
//! validated and saved on its own and a live host makes one undo step per photo.
//!
//! Each skill appears as
//! - the prompt `style-<name>`, which tells the agent how to apply it to some photos;
//! - the resources `rohditor://style-skills/<name>/SKILL.md`, `.../preset.json` and
//!   `.../examples/<image>`;
//! - a skill of MCP's Skills extension made of those resources (`skills.rs`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use rmcp::ErrorData;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{
    GetPromptResult, Prompt, PromptArgument, PromptMessage, ReadResourceResult, Resource,
    ResourceContents, Role,
};
use rmcp::{tool, tool_router};
use rohditor_edit::RecipeSection;
use rohditor_engine::style_skills::{
    EXAMPLES_DIRECTORY, PRESET_FILE, SKILL_FILE, StyleSkill, StyleSkills,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::host::AGENT_LABEL_PREFIX;
use crate::preset_tools::{SettingsApplied, apply_to_photos};
use crate::server::{PhotoServer, blocking};

/// What every style skill's URI starts with.
const URI_PREFIX: &str = "rohditor://style-skills/";
/// What a style skill's prompt name starts with.
const PROMPT_PREFIX: &str = "style-";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StyleSkillRequest {
    /// The style skill's `name`, as `list_style_skills` returns it.
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ApplyStyleRequest {
    /// The photos to apply the style to, as `list_photos` returns them.
    pub paths: Vec<String>,
    /// The style skill's `name`, as `list_style_skills` returns it.
    pub style: String,
    /// How much of the look to apply, 0 to 1 (the default), blended from each photo's current
    /// values like `apply_preset`.
    #[serde(default)]
    pub amount: Option<f32>,
    /// Only these of the style's sections. Defaults to all it covers.
    #[serde(default)]
    #[schemars(with = "Option<Vec<String>>")]
    pub sections: Option<Vec<RecipeSection>>,
}

/// The style skills, as `list_style_skills` returns them.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct StyleSkillList {
    pub styles: Vec<StyleSkillSummary>,
    /// Style skill folders that could not be read, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct StyleSkillSummary {
    /// What `apply_style` and `get_style_skill` take.
    pub name: String,
    /// When to use this look.
    pub description: String,
    /// The sections the look sets; it leaves the others alone.
    #[schemars(with = "Vec<String>")]
    pub sections: Vec<RecipeSection>,
    /// The plugin whose preset pack it is from; absent for the user's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// The resource URIs of the before/after example images, where the client reads resources.
    pub examples: Vec<String>,
}

/// One style skill in full, as `get_style_skill` returns it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct StyleSkillDetails {
    #[serde(flatten)]
    pub summary: StyleSkillSummary,
    /// The skill's instructions: when to use the look and what to keep per photo.
    pub instructions: String,
}

impl StyleSkillSummary {
    pub(crate) fn new(skill: &StyleSkill) -> Self {
        Self {
            name: skill.name.clone(),
            description: skill.description.clone(),
            sections: skill.preset.sections().to_vec(),
            plugin: skill.plugin.clone(),
            examples: (skill.examples().iter())
                .map(|example| uri(skill, &format!("{EXAMPLES_DIRECTORY}/{example}")))
                .collect(),
        }
    }
}

#[tool_router(router = style_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// List the style skills of the user and of the enabled plugins' preset packs: named looks with a description of when to use each, the
    /// sections it sets and example images. `get_style_skill` gives the instructions of one
    /// and `apply_style` applies it.
    #[tool(annotations(read_only_hint = true))]
    async fn list_style_skills(&self) -> Result<Json<StyleSkillList>, String> {
        let skills = self.style_skills().await?;
        Ok(Json(StyleSkillList {
            styles: skills.skills.iter().map(StyleSkillSummary::new).collect(),
            warnings: skills.warnings,
        }))
    }

    /// Read one style skill: its description, the sections it sets and its instructions (what
    /// to keep per photo and what to correct after applying it).
    #[tool(annotations(read_only_hint = true))]
    async fn get_style_skill(
        &self,
        Parameters(request): Parameters<StyleSkillRequest>,
    ) -> Result<Json<StyleSkillDetails>, String> {
        let skills = self.style_skills().await?;
        let skill = find_skill(&skills, &request.name)?;
        Ok(Json(StyleSkillDetails {
            summary: StyleSkillSummary::new(skill),
            instructions: skill.instructions.clone(),
        }))
    }

    /// Apply a style skill (see `list_style_skills`) to one or more photos and save the edits.
    /// Only the style's sections change, and what the style leaves to each photo (usually
    /// white balance and exposure) still needs correcting afterwards: read its instructions
    /// with `get_style_skill` first. A style whose preset has Auto tone first also sets
    /// exposure, shadows, highlights and blacks from the photo itself, even when `sections` leaves
    /// out Tone.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn apply_style(
        &self,
        Parameters(request): Parameters<ApplyStyleRequest>,
    ) -> Result<Json<SettingsApplied>, String> {
        let skills = self.style_skills().await?;
        let skill = find_skill(&skills, &request.style)?;
        let label = format!("{AGENT_LABEL_PREFIX}apply style {}", skill.name);
        let applied = apply_to_photos(
            &self.host,
            skill.preset.clone(),
            label,
            request.paths,
            request.amount,
            request.sections,
        )
        .await?;
        Ok(Json(applied))
    }
}

impl PhotoServer {
    /// The style skills as they are on disk now.
    pub(crate) async fn style_skills(&self) -> Result<StyleSkills, String> {
        let host = Arc::clone(&self.host);
        blocking(move |_| Ok(host.style_skills())).await
    }
}

fn find_skill<'a>(skills: &'a StyleSkills, name: &str) -> Result<&'a StyleSkill, String> {
    skills
        .find(name)
        .ok_or_else(|| format!("there is no style skill \"{name}\"; list_style_skills lists them"))
}

/// The resource URI of `relative` (a path inside the skill's folder).
fn uri(skill: &StyleSkill, relative: &str) -> String {
    format!("{URI_PREFIX}{}/{relative}", skill.name)
}

// --- Prompts ---

/// The prompt of each style skill.
pub(crate) fn prompts(skills: &StyleSkills) -> Vec<Prompt> {
    let photos = PromptArgument::new("photos")
        .with_description("The photos to give this look, one path per line or separated by commas.")
        .with_required(true);
    skills
        .skills
        .iter()
        .map(|skill| {
            Prompt::new(
                format!("{PROMPT_PREFIX}{}", skill.name),
                Some(skill.description.clone()),
                Some(vec![photos.clone()]),
            )
        })
        .collect()
}

/// The prompt called `name`, if it is a style skill's.
pub(crate) fn get_prompt(
    skills: &StyleSkills,
    name: &str,
    photos: &str,
) -> Option<GetPromptResult> {
    let skill = skills.find(name.strip_prefix(PROMPT_PREFIX)?)?;
    Some(
        GetPromptResult::new(vec![PromptMessage::new_text(
            Role::User,
            style_text(skill, photos),
        )])
        .with_description(skill.description.clone()),
    )
}

/// The instructions of a style prompt: apply the look, then do what the skill leaves to each
/// photo.
fn style_text(skill: &StyleSkill, photos: &str) -> String {
    let sections: Vec<_> = (skill.preset.sections().iter())
        .map(|section| section_name(*section))
        .collect();
    let examples = if skill.examples().is_empty() {
        String::new()
    } else {
        let list: Vec<_> = (skill.examples().iter())
            .map(|example| uri(skill, &format!("{EXAMPLES_DIRECTORY}/{example}")))
            .collect();
        format!(
            "Example before/after images are the resources {}; look at them to see what the \
             style does.\n",
            list.join(", ")
        )
    };
    format!(
        "Give these photos the Rohditor style \"{name}\".\n\
         \n\
         Photos: {photos}\n\
         \n\
         The style: {description}\n\
         {examples}\n\
         Its instructions:\n\
         \n\
         {instructions}\n\
         \n\
         Steps:\n\
         1. Look at each photo first: photo_info, photo_stats and the unedited render_preview.\n\
         2. Apply the style with apply_style (style \"{name}\"); it sets these sections: \
         {sections}.\n\
         3. Correct what the instructions leave to each photo, usually exposure and white \
         balance, with set_parameters or auto_adjust. The photos may be lit differently, so \
         match how they look, not the numbers.\n\
         4. Check each photo's edited render_preview against the style's examples and adjust, a \
         few times at most.\n\
         \n\
         Change only what the style needs. reset restores a section if a change goes wrong. At \
         the end, say in a few lines what you changed on each photo.",
        name = skill.name,
        description = skill.description,
        instructions = skill.instructions,
        sections = sections.join(", "),
    )
}

// --- Resources ---

/// The URI of the skill's `SKILL.md`.
pub(crate) fn skill_uri(skill: &StyleSkill) -> String {
    uri(skill, SKILL_FILE)
}

/// Every file of the skill that is served, with its URI.
pub(crate) fn files(skill: &StyleSkill) -> Vec<(String, PathBuf)> {
    let examples = (skill.examples().iter()).map(|name| format!("{EXAMPLES_DIRECTORY}/{name}"));
    [SKILL_FILE.to_owned(), PRESET_FILE.to_owned()]
        .into_iter()
        .chain(examples)
        .filter_map(|relative| Some((uri(skill, &relative), skill.file(&relative)?)))
        .collect()
}

/// The resources of every style skill: its `SKILL.md`, preset and example images.
pub(crate) fn resources(skills: &StyleSkills) -> Vec<Resource> {
    let mut resources = Vec::new();
    for skill in &skills.skills {
        let mut add = |relative: &str, title: &str, mime: &str| {
            let resource = Resource::new(uri(skill, relative), relative_name(skill, relative))
                .with_title(format!("{} ({title})", skill.name))
                .with_description(skill.description.clone())
                .with_mime_type(mime);
            resources.push(resource);
        };
        add(SKILL_FILE, "instructions", "text/markdown");
        add(PRESET_FILE, "preset", "application/json");
        for example in skill.examples() {
            let relative = format!("{EXAMPLES_DIRECTORY}/{example}");
            add(&relative, "example", mime_of(example));
        }
    }
    resources
}

fn relative_name(skill: &StyleSkill, relative: &str) -> String {
    format!("{}/{relative}", skill.name)
}

/// Read the resource at `uri` if it is a style skill's: `None` when it is not one, an error
/// when it is but names no file of a skill.
pub(crate) fn read_resource(
    skills: &StyleSkills,
    uri: &str,
) -> Option<Result<ReadResourceResult, ErrorData>> {
    let rest = uri.strip_prefix(URI_PREFIX)?;
    let not_found = || ErrorData::resource_not_found(format!("no resource {uri}"), None);
    Some((|| {
        let (name, relative) = rest.split_once('/').ok_or_else(not_found)?;
        let path = skills
            .find(name)
            .and_then(|skill| skill.file(relative))
            .ok_or_else(not_found)?;
        let bytes = std::fs::read(&path)
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        Ok(ReadResourceResult::new(vec![contents(&path, bytes, uri)?]))
    })())
}

/// Text for the Markdown and JSON files, a base64 blob for the images.
fn contents(path: &Path, bytes: Vec<u8>, uri: &str) -> Result<ResourceContents, ErrorData> {
    let mime = path
        .file_name()
        .and_then(|name| name.to_str())
        .map_or("application/octet-stream", mime_of);
    let contents = if mime.starts_with("image/") {
        let blob = base64::engine::general_purpose::STANDARD.encode(bytes);
        ResourceContents::blob(blob, uri)
    } else {
        let text = String::from_utf8(bytes)
            .map_err(|_| ErrorData::internal_error(format!("{uri} is not UTF-8"), None))?;
        ResourceContents::text(text, uri)
    };
    Ok(contents.with_mime_type(mime))
}

/// The name an agent uses for `section`, as `describe_parameters` lists it.
fn section_name(section: RecipeSection) -> String {
    serde_json::to_string(&section).map_or_else(
        |_| format!("{section:?}"),
        |name| name.trim_matches('"').to_owned(),
    )
}

/// The media type of a skill file by its extension.
fn mime_of(file_name: &str) -> &'static str {
    let extension = Path::new(file_name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("md") => "text/markdown",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    }
}
