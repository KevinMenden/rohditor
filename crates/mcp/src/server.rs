//! The MCP server: the tools an agent calls, written against a [`PhotoHost`].
//!
//! The tools that look at photos are here; those that read and change their edits are in
//! `edit_tools.rs`, those that make and change masks in `mask_tools.rs`, the tone match in
//! `match_tool.rs`, those that copy settings and use presets in `preset_tools.rs`, the export
//! in `export_tool.rs`, the prompts in `prompts.rs`, and the skills with the editing guide in
//! `skills.rs`. Host calls block, so they run on
//! tokio's blocking threads; a failure comes back to the agent as a tool error with the
//! reason, not as a protocol error.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use rmcp::handler::server::prompt::PromptContext;
use rmcp::handler::server::router::prompt::PromptRouter;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{
    CallToolResult, ContentBlock, ErrorData, GetPromptRequestParams, GetPromptResponse,
    GetSkillRequestParams, GetSkillResult, Implementation, ListPromptsResult, ListResourcesResult,
    ListSkillsResult, PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse,
    ReadResourceResult, Resource, ResourceContents, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, tool, tool_handler, tool_router};
use rohditor_core::{CancellationToken, Histogram};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::host::{HostError, PhotoHost, PreviewVariant};
use crate::info::{PhotoInfo, PhotoList};
use crate::jpeg::encode_jpeg;
use crate::parameters::{PARAMETERS_URI, ParameterCatalogue};
use crate::stats::PhotoStats;
use crate::{skills, style_skills};

/// The largest preview, in pixels on the long edge: enough to judge an edit, small enough for
/// an agent's context.
pub const MAX_PREVIEW_LONG_EDGE: u32 = 1024;
/// The smallest preview an agent may ask for.
const MIN_PREVIEW_LONG_EDGE: u32 = 64;
/// The size of the render statistics and auto tone are taken from. Coarse statistics hardly
/// change with size.
pub(crate) const STATS_LONG_EDGE: usize = 1024;

/// What the server tells an agent about itself when it connects.
const INSTRUCTIONS: &str = "Rohditor is a RAW photo editor. These tools look at RAW photos and \
    change their Rohditor edits. Before your first edit, call get_editing_guide, unless you have \
    loaded this server's skill edit-photos (the same text): it explains how to approach an \
    edit. list_photos finds them, photo_info reads their metadata, \
    render_preview shows them and photo_stats measures their tones. get_edits reads a photo's \
    edits by named parameter (describe_parameters lists the names), and set_parameters, reset \
    and auto_adjust change them. add_mask adds a Subject or Sky AI mask as a mask layer, \
    set_mask_inverted inverts or un-inverts a mask layer component (for example to select the \
    background around a subject), set_mask_parameters adjusts the photo where that mask covers \
    it, remove_mask removes a whole layer the agent added or the user asked to remove, and \
    render_preview with mask_layer shows what it covers. copy_settings copies a look from one \
    photo to others, \
    match_tone fits their tone curves to a reference photo's tones, and \
    list_presets, apply_preset and save_preset use the user's presets; the prompt \
    edit_like_reference describes how to edit photos like a reference. list_style_skills, \
    get_style_skill and apply_style give photos one of the user's named looks (style skills; \
    each is also a prompt and its files are resources), and save_style_skill makes a new one \
    from edited photos, as the prompt create_style_skill describes. export writes image \
    files once the user has confirmed. Edits are saved beside each photo; the RAW files are \
    never changed. Paths outside the folders the server was started with are refused.";

/// The Rohditor tools over one photo host.
#[derive(Clone)]
pub struct PhotoServer {
    pub(crate) host: Arc<dyn PhotoHost>,
    /// Whether `export` runs when the client cannot ask the user to confirm it.
    pub(crate) allow_export: bool,
    tools: ToolRouter<Self>,
    prompts: PromptRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListPhotosRequest {
    /// The folder to list. Defaults to the server's first root folder. Relative paths start
    /// at that folder.
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PhotoRequest {
    /// The photo's path, as `list_photos` returns it.
    pub path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenderPreviewRequest {
    /// The photo's path, as `list_photos` returns it.
    pub path: String,
    /// `edited` (the default): with the photo's edits. `unedited`: with the default edits a
    /// new photo starts from. `camera`: the JPEG the camera embedded in the RAW file.
    #[serde(default)]
    pub variant: Variant,
    /// Size in pixels of the preview's long edge, 64 to 1024 (the default).
    #[serde(default)]
    pub max_long_edge: Option<u32>,
    /// Draw this mask layer (its `id` from `get_edits`) as a red tint over the edited preview,
    /// at full strength, to check what it covers. Only with the `edited` variant.
    #[serde(default)]
    pub mask_layer: Option<u32>,
}

#[derive(Debug, Default, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Variant {
    #[default]
    Edited,
    Unedited,
    Camera,
}

impl Variant {
    const fn preview(self) -> PreviewVariant {
        match self {
            Self::Edited => PreviewVariant::Edited,
            Self::Unedited => PreviewVariant::Unedited,
            Self::Camera => PreviewVariant::Camera,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Edited => "edited",
            Self::Unedited => "unedited",
            Self::Camera => "camera",
        }
    }
}

#[tool_router(router = look_tools, vis = "pub(crate)")]
impl PhotoServer {
    #[must_use]
    pub fn new(host: Arc<dyn PhotoHost>) -> Self {
        let mut tools = Self::look_tools()
            + Self::guide_tools()
            + Self::edit_tools()
            + Self::mask_tools()
            + Self::match_tools()
            + Self::preset_tools()
            + Self::style_tools()
            + Self::save_style_tools()
            + Self::export_tools();
        if host.supports_history() {
            tools += Self::history_tools();
        }
        Self {
            host,
            allow_export: false,
            tools,
            prompts: Self::prompts(),
        }
    }

    /// Let `export` run without confirmation when the client cannot ask the user (it does not
    /// support MCP elicitation). A client that can ask still asks.
    #[must_use]
    pub const fn allow_export(mut self, allow: bool) -> Self {
        self.allow_export = allow;
        self
    }

    /// List the RAW photos and subfolders of a folder. Each photo comes with its path, star
    /// rating (0 to 5), color label, pick flag and whether it has edits. A virtual copy, another
    /// version of a photo with its own edits, is listed as a photo of its own with its own
    /// path; `copy_of` names its original.
    #[tool(annotations(read_only_hint = true))]
    async fn list_photos(
        &self,
        Parameters(request): Parameters<ListPhotosRequest>,
    ) -> Result<Json<PhotoList>, String> {
        let folder = request.folder.map(PathBuf::from);
        let host = Arc::clone(&self.host);
        let listing = blocking(move |_| host.list_photos(folder.as_deref())).await?;
        Ok(Json(PhotoList::new(listing)))
    }

    /// Read a photo's capture metadata (camera, lens, ISO, shutter speed, aperture, focal
    /// length, capture time), its size, the camera profile and rendering profile in use, and
    /// its rating, color label and pick flag.
    #[tool(annotations(read_only_hint = true))]
    async fn photo_info(
        &self,
        Parameters(request): Parameters<PhotoRequest>,
    ) -> Result<Json<PhotoInfo>, String> {
        let host = Arc::clone(&self.host);
        let record = blocking(move |_| host.photo(Path::new(&request.path))).await?;
        PhotoInfo::new(&record)
            .map(Json)
            .map_err(|error| error.to_string())
    }

    /// Look at a photo: a JPEG preview of at most 1024 pixels on the long edge, optionally with
    /// a mask layer tinted red over it. Rendering a RAW takes a few seconds.
    #[tool(annotations(read_only_hint = true))]
    async fn render_preview(
        &self,
        Parameters(request): Parameters<RenderPreviewRequest>,
    ) -> Result<CallToolResult, String> {
        let long_edge = request.max_long_edge.unwrap_or(MAX_PREVIEW_LONG_EDGE);
        if !(MIN_PREVIEW_LONG_EDGE..=MAX_PREVIEW_LONG_EDGE).contains(&long_edge) {
            return Err(format!(
                "max_long_edge must be {MIN_PREVIEW_LONG_EDGE} to {MAX_PREVIEW_LONG_EDGE}, not {long_edge}"
            ));
        }
        let variant = request.variant;
        let preview = match (variant, request.mask_layer) {
            (_, None) => variant.preview(),
            (Variant::Edited, Some(layer)) => PreviewVariant::Mask { layer },
            (_, Some(_)) => {
                return Err("mask_layer only goes with the edited variant".to_owned());
            }
        };
        let host = Arc::clone(&self.host);
        let path = request.path.clone();
        let image = blocking(move |cancel| {
            host.render(Path::new(&path), preview, long_edge as usize, cancel)
                .map(|photo| photo.image)
        })
        .await?;
        let jpeg = encode_jpeg(&image).map_err(|error| error.to_string())?;
        let shown = match request.mask_layer {
            Some(layer) => format!("{} preview with mask layer {layer} in red", variant.name()),
            None => format!("{} preview", variant.name()),
        };
        let description = format!(
            "{shown} of {}, {}x{} pixels",
            request.path,
            image.width(),
            image.height()
        );
        Ok(CallToolResult::success(vec![
            ContentBlock::text(description),
            ContentBlock::image(
                base64::engine::general_purpose::STANDARD.encode(jpeg),
                "image/jpeg",
            ),
        ]))
    }

    /// Measure the edited photo: luminance and RGB histograms in 16 bins (percent of pixels),
    /// clipped shadows and highlights per channel (percent), mean levels and luminance
    /// percentiles. Levels are 8-bit sRGB display values, 0 to 255.
    #[tool(annotations(read_only_hint = true))]
    async fn photo_stats(
        &self,
        Parameters(request): Parameters<PhotoRequest>,
    ) -> Result<Json<PhotoStats>, String> {
        let host = Arc::clone(&self.host);
        let image = blocking(move |cancel| {
            host.render(
                Path::new(&request.path),
                PreviewVariant::Edited,
                STATS_LONG_EDGE,
                cancel,
            )
            .map(|photo| photo.image)
        })
        .await?;
        let histogram = Histogram::from_display_rgb8(&image);
        Ok(Json(PhotoStats::new(
            image.width(),
            image.height(),
            &histogram,
        )))
    }
}

#[tool_handler(router = self.tools)]
impl ServerHandler for PhotoServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_prompts()
            .enable_resources()
            .enable_skills()
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("rohditor", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    /// The built-in prompts and one per style skill.
    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        let mut prompts = self.prompts.list_all();
        prompts.extend(style_skills::prompts(
            &self.style_skills().await.map_err(internal)?,
        ));
        Ok(ListPromptsResult::with_all_items(prompts))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        if !self.prompts.has_route(&request.name) {
            let skills = self.style_skills().await.map_err(internal)?;
            // The arguments of a prompt are strings; the photos are all a style prompt takes.
            let photos = request
                .arguments
                .as_ref()
                .and_then(|arguments| arguments.get("photos"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if let Some(prompt) = style_skills::get_prompt(&skills, &request.name, photos) {
                return Ok(prompt.into());
            }
        }
        let context = PromptContext::new(self, request.name, request.arguments, context);
        self.prompts.get_prompt(context).await
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let catalogue = Resource::new(PARAMETERS_URI, "parameters")
            .with_title("Rohditor edit parameters")
            .with_description(
                "Every named edit parameter and section, as describe_parameters returns them.",
            )
            .with_mime_type("application/json");
        let mut resources = vec![catalogue, skills::resource().map_err(internal)?];
        resources.extend(style_skills::resources(
            &self.style_skills().await.map_err(internal)?,
        ));
        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        if let Some(read) = skills::read_resource(&request.uri) {
            return Ok(read.into());
        }
        if request.uri != PARAMETERS_URI {
            let skills = self.style_skills().await.map_err(internal)?;
            return match style_skills::read_resource(&skills, &request.uri) {
                Some(read) => read.map(Into::into),
                None => {
                    let message = format!("no resource {}", request.uri);
                    Err(ErrorData::resource_not_found(message, None))
                }
            };
        }
        let json = serde_json::to_string(&ParameterCatalogue::new())
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        let contents =
            ResourceContents::text(json, PARAMETERS_URI).with_mime_type("application/json");
        Ok(ReadResourceResult::new(vec![contents]).into())
    }

    /// The skill `edit-photos` and the style skills, each with its files' digests.
    async fn list_skills(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListSkillsResult, ErrorData> {
        let host = Arc::clone(&self.host);
        let skills = blocking(move |_| Ok(skills::list(&host.style_skills())))
            .await
            .flatten()
            .map_err(internal)?;
        Ok(ListSkillsResult::with_all_items(skills))
    }

    async fn get_skill(
        &self,
        request: GetSkillRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetSkillResult, ErrorData> {
        let host = Arc::clone(&self.host);
        let skill = blocking(move |_| Ok(skills::get(&host.style_skills(), &request.uri)))
            .await
            .map_err(internal)?
            .map_err(|reason| ErrorData::invalid_params(reason, None))?;
        Ok(GetSkillResult::new(skill))
    }
}

/// A failure to read the style skills, as a protocol error.
fn internal(message: String) -> ErrorData {
    ErrorData::internal_error(message, None)
}

/// Run host work on a blocking thread; a host error or a panic becomes the tool's error text.
///
/// The work gets a token that is cancelled when the tool call is dropped (the client cancelled
/// it or went away), so queued renders stop instead of developing for nobody.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce(&CancellationToken) -> Result<T, HostError> + Send + 'static,
) -> Result<T, String> {
    let cancel = CancelOnDrop(CancellationToken::new());
    let token = cancel.0.clone();
    match tokio::task::spawn_blocking(move || work(&token)).await {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(error) => Err(format!("the tool failed: {error}")),
    }
}

/// Cancels its token when dropped. Dropped after the work finished too, which does no harm.
struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
