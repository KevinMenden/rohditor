//! The tool that exports photos to image files, after the user has confirmed.
//!
//! The agent passes the export settings; what it leaves out is what a new export dialog
//! starts with. The photos, folder and settings are checked before the user is asked
//! ([`crate::confirm`]), and the export runs through the engine's batch export. Existing files
//! are never replaced: a photo whose file exists is skipped, or written under the next free
//! name.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use rmcp::handler::server::tool::{InputResponses, RequestState, schema_for_output};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResponse, CallToolResult};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, tool, tool_router};
use rohditor_core::{CollisionPolicy, ExportColorSpace, ExportFormat, OutputSize};
use rohditor_engine::batch_export::{BatchNaming, BatchSummary, DEFAULT_TEMPLATE, FileOutcome};
use rohditor_engine::export_options::{BitDepth, ExportKind, ExportOptions, SizeMode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::confirm::{Confirmation, Retry, confirm};
use crate::host::ExportRequest;
use crate::server::{PhotoServer, blocking};

/// How many photos the confirmation lists by name.
const LISTED_PHOTOS: usize = 10;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExportPhotosRequest {
    /// The photos to export, as `list_photos` returns them. Each is exported with its edits.
    pub paths: Vec<String>,
    /// `jpeg` (the default), `png` or `tiff`.
    #[serde(default)]
    pub format: Format,
    /// JPEG quality, 1 to 100. Defaults to 92.
    #[serde(default)]
    pub quality: Option<u8>,
    /// Bits per channel of a PNG or TIFF: 8 (the default) or 16.
    #[serde(default)]
    pub bit_depth: Option<u8>,
    /// Size in pixels of the long edge. Full size when left out.
    #[serde(default)]
    pub long_edge: Option<u32>,
    /// `srgb` (the default) or `display_p3`.
    #[serde(default)]
    pub color_space: ColorSpace,
    /// The folder to write to, inside the server's folders; it must exist. Defaults to each
    /// photo's own folder.
    #[serde(default)]
    pub folder: Option<String>,
    /// The file name without extension. Tokens: `{name}` the photo's file name, `{seq}` or
    /// `{seq:4}` its position, `{date}` its capture date, `{camera}` the camera model.
    /// Defaults to `{name}-edited`.
    #[serde(default)]
    pub file_name: Option<String>,
    /// Where the file already exists: `skip` (the default) leaves it and exports nothing for
    /// that photo; `rename` writes `name-1`, `name-2`, and so on. Files are never replaced.
    #[serde(default)]
    pub if_exists: IfExists,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[default]
    Jpeg,
    Png,
    Tiff,
}

#[derive(Debug, Default, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    #[default]
    Srgb,
    DisplayP3,
}

#[derive(Debug, Default, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IfExists {
    #[default]
    Skip,
    Rename,
}

impl ExportPhotosRequest {
    /// The export the host is asked for. Fails on a choice the format does not have.
    fn export_request(&self) -> Result<ExportRequest, String> {
        let mut options = ExportOptions {
            kind: match self.format {
                Format::Jpeg => ExportKind::Jpeg,
                Format::Png => ExportKind::Png,
                Format::Tiff => ExportKind::Tiff,
            },
            ..ExportOptions::default()
        };
        if let Some(quality) = self.quality {
            if self.format != Format::Jpeg {
                return Err("quality is for JPEG only".to_owned());
            }
            options.jpeg_quality = quality;
        }
        if let Some(bits) = self.bit_depth {
            options.bit_depth = match (self.format, bits) {
                (Format::Jpeg, _) => {
                    return Err("a JPEG has 8 bits; bit_depth is for PNG and TIFF".to_owned());
                }
                (_, 8) => BitDepth::Eight,
                (_, 16) => BitDepth::Sixteen,
                _ => return Err(format!("bit_depth must be 8 or 16, not {bits}")),
            };
        }
        if let Some(pixels) = self.long_edge {
            options.size_mode = SizeMode::LongEdge;
            options.long_edge = pixels;
        }
        options.color_space = match self.color_space {
            ColorSpace::Srgb => ExportColorSpace::Srgb,
            ColorSpace::DisplayP3 => ExportColorSpace::DisplayP3,
        };
        let naming = BatchNaming {
            template: (self.file_name.clone()).unwrap_or_else(|| DEFAULT_TEMPLATE.to_owned()),
            folder: self.folder.as_ref().map(PathBuf::from),
            collision: match self.if_exists {
                IfExists::Skip => CollisionPolicy::Skip,
                IfExists::Rename => CollisionPolicy::AutoRename,
            },
        };
        Ok(ExportRequest {
            photos: self.paths.iter().map(PathBuf::from).collect(),
            settings: options.core(),
            naming,
        })
    }
}

/// What the export did, photo by photo.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ExportResults {
    pub exported: usize,
    /// Photos whose file already existed, left as it was.
    pub skipped: usize,
    pub failed: usize,
    /// Whether the export was cancelled; the photos after the one it stopped at are left out.
    pub cancelled: bool,
    pub photos: Vec<ExportedPhoto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ExportedPhoto {
    pub path: String,
    /// `exported`, `skipped` (the file existed), `failed` or `cancelled`.
    pub outcome: &'static str,
    /// The file written, or the existing file a skipped photo would have written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Why the photo was not exported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ExportResults {
    fn new(summary: &BatchSummary) -> Self {
        let photos = (summary.files.iter())
            .map(|report| {
                let (outcome, file, error) = match &report.outcome {
                    FileOutcome::Exported { destination, .. } => {
                        ("exported", Some(destination), None)
                    }
                    FileOutcome::SkippedExisting { destination } => {
                        ("skipped", Some(destination), None)
                    }
                    FileOutcome::Failed { reason } => ("failed", None, Some(reason.clone())),
                    FileOutcome::Cancelled => ("cancelled", None, None),
                };
                ExportedPhoto {
                    path: report.source.display().to_string(),
                    outcome,
                    file: file.map(|file| file.display().to_string()),
                    error,
                }
            })
            .collect();
        Self {
            exported: summary.exported(),
            skipped: summary.skipped(),
            failed: summary.failed(),
            cancelled: summary.cancelled,
            photos,
        }
    }
}

#[tool_router(router = export_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// Export photos with their edits to JPEG, PNG or TIFF files. The user is asked to confirm
    /// first; nothing is written when they decline. Existing files are never replaced. A
    /// full-size export takes a few seconds per photo.
    #[tool(
        annotations(destructive_hint = true, idempotent_hint = false, open_world_hint = false),
        output_schema = schema_for_output::<ExportResults>()
    )]
    async fn export(
        &self,
        Parameters(request): Parameters<ExportPhotosRequest>,
        context: RequestContext<RoleServer>,
        RequestState(state): RequestState,
        InputResponses(responses): InputResponses,
    ) -> Result<CallToolResponse, String> {
        let export = request.export_request()?;
        // Checked before the user is asked, so they never confirm an export that cannot run.
        let host = Arc::clone(&self.host);
        let export = blocking(move |_| host.check_export(&export)).await?;
        let retry = Retry { state, responses };
        let message = describe(&export);
        // Every photo and setting, also those the message leaves out.
        let key = format!("{export:?}");
        if let Confirmation::Ask(question) =
            confirm(&context, &retry, message, &key, self.allow_export).await?
        {
            return Ok(question.into());
        }
        let host = Arc::clone(&self.host);
        let summary = blocking(move |cancel| host.export(&export, cancel)).await?;
        let results = serde_json::to_value(ExportResults::new(&summary))
            .map_err(|error| error.to_string())?;
        Ok(CallToolResult::structured(results).into())
    }
}

/// The question the user confirms: every setting, and the photos.
fn describe(export: &ExportRequest) -> String {
    let count = export.photos.len();
    let photos = if count == 1 {
        "1 photo".to_owned()
    } else {
        format!("{count} photos")
    };
    let bits = export.settings.format.bit_depth().bits();
    let format = match export.settings.format {
        ExportFormat::Jpeg { quality } => format!("JPEG, quality {quality}"),
        ExportFormat::GainMapJpeg { quality, .. } => format!("HDR JPEG, quality {quality}"),
        ExportFormat::Png { .. } => format!("{bits}-bit PNG"),
        ExportFormat::Tiff { .. } => format!("{bits}-bit TIFF"),
    };
    let size = match export.settings.size {
        OutputSize::Original => "full size".to_owned(),
        OutputSize::LongEdge { pixels } => format!("{pixels} pixels on the long edge"),
        OutputSize::Fit { width, height } => format!("fit in {width}x{height} pixels"),
    };
    let color_space = match export.settings.color_space {
        ExportColorSpace::Srgb => "sRGB",
        ExportColorSpace::DisplayP3 => "Display P3",
    };
    let folder = match &export.naming.folder {
        Some(folder) => format!("into {}", folder.display()),
        None => "next to each photo".to_owned(),
    };
    let extension = export.settings.format.file_extension();
    let existing = match export.naming.collision {
        CollisionPolicy::Skip => "Photos whose file exists are skipped.",
        CollisionPolicy::AutoRename => "Where a file exists, the next free name is used.",
        CollisionPolicy::Overwrite => "Existing files are replaced.",
    };
    let mut message = format!(
        "Export {photos} as {format}, {size}, {color_space}, {folder}, named {}.{extension}? \
         {existing}\n",
        export.naming.template
    );
    for photo in export.photos.iter().take(LISTED_PHOTOS) {
        let _ = write!(message, "\n{}", photo.display());
    }
    if count > LISTED_PHOTOS {
        let _ = write!(message, "\nand {} more", count - LISTED_PHOTOS);
    }
    message
}
