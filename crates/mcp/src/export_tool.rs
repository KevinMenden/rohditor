//! The tool that exports photos to image files, after the user has confirmed.
//!
//! The agent passes the export settings; what it leaves out comes from the user's export preset
//! it names, or else from their last export ([`PhotoHost::export_choices`]), except that AI
//! upscaling is never used and files are never replaced. The photos, folder and settings are checked before the user is asked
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
use rohditor_core::{CollisionPolicy, DemosaicWarning, ExportColorSpace, ExportFormat, OutputSize};
use rohditor_engine::batch_export::{BatchSummary, FileOutcome};
use rohditor_engine::export_choices::ExportChoices;
use rohditor_engine::export_options::{BitDepth, ExportKind, SizeMode};
use rohditor_engine::luts::LutWarning;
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
    /// The name of one of the user's export presets, which sets everything the fields below
    /// leave out. Without one, what the user chose in their last export is used. Photos are
    /// never upscaled with AI, whatever the preset says.
    #[serde(default)]
    pub preset: Option<String>,
    /// `jpeg`, `png` or `tiff`.
    #[serde(default)]
    pub format: Option<Format>,
    /// JPEG quality, 1 to 100.
    #[serde(default)]
    pub quality: Option<u8>,
    /// Bits per channel of a PNG or TIFF: 8 or 16.
    #[serde(default)]
    pub bit_depth: Option<u8>,
    /// Size in pixels of the long edge. Replaces the size of the preset or last export.
    #[serde(default)]
    pub long_edge: Option<u32>,
    /// `srgb` or `display_p3`.
    #[serde(default)]
    pub color_space: Option<ColorSpace>,
    /// The folder to write to, inside the server's folders; it must exist. Defaults to the
    /// preset's folder, or else each photo's own folder.
    #[serde(default)]
    pub folder: Option<String>,
    /// The file name without extension. Tokens: `{name}` the photo's file name, `{seq}` or
    /// `{seq:4}` its position, `{date}` its capture date, `{camera}` the camera model.
    /// Defaults to the preset's, or else `{name}-edited`.
    #[serde(default)]
    pub file_name: Option<String>,
    /// Where the file already exists: `skip` leaves it and exports nothing for that photo;
    /// `rename` writes `name-1`, `name-2`, and so on. Files are never replaced. Defaults to
    /// the preset's choice, or else `skip`.
    #[serde(default)]
    pub if_exists: Option<IfExists>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Jpeg,
    Png,
    Tiff,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    Srgb,
    DisplayP3,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IfExists {
    Skip,
    Rename,
}

impl ExportPhotosRequest {
    /// The export the host is asked for: what the request names, on top of `start`. Fails on
    /// a choice the format does not have.
    fn export_request(&self, start: ExportChoices) -> Result<ExportRequest, String> {
        // An agent never replaces a file, and the host loads no upscale model for it.
        let ExportChoices {
            mut options,
            mut naming,
        } = start.without_overwriting();
        options.upscale = None;
        // The tool offers no HDR export, so a gain-map start becomes the plain JPEG it is based on.
        if options.kind == ExportKind::GainMapJpeg {
            options.kind = ExportKind::Jpeg;
        }
        if let Some(format) = self.format {
            options.kind = match format {
                Format::Jpeg => ExportKind::Jpeg,
                Format::Png => ExportKind::Png,
                Format::Tiff => ExportKind::Tiff,
            };
        }
        if let Some(quality) = self.quality {
            if options.kind != ExportKind::Jpeg {
                return Err("quality is for JPEG only".to_owned());
            }
            options.jpeg_quality = quality;
        }
        if let Some(bits) = self.bit_depth {
            if options.kind == ExportKind::Jpeg {
                return Err("a JPEG has 8 bits; bit_depth is for PNG and TIFF".to_owned());
            }
            if matches!(options.kind, ExportKind::Plugin(_)) {
                return Err("bit_depth is for PNG and TIFF, not for a plugin's format".to_owned());
            }
            options.bit_depth = match bits {
                8 => BitDepth::Eight,
                16 => BitDepth::Sixteen,
                _ => return Err(format!("bit_depth must be 8 or 16, not {bits}")),
            };
        }
        if let Some(pixels) = self.long_edge {
            options.size_mode = SizeMode::LongEdge;
            options.long_edge = pixels;
        }
        if let Some(color_space) = self.color_space {
            options.color_space = match color_space {
                ColorSpace::Srgb => ExportColorSpace::Srgb,
                ColorSpace::DisplayP3 => ExportColorSpace::DisplayP3,
            };
        }
        if let Some(template) = &self.file_name {
            naming.template.clone_from(template);
        }
        if let Some(folder) = &self.folder {
            naming.folder = Some(PathBuf::from(folder));
        }
        if let Some(if_exists) = self.if_exists {
            naming.collision = match if_exists {
                IfExists::Skip => CollisionPolicy::Skip,
                IfExists::Rename => CollisionPolicy::AutoRename,
            };
        }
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
    /// What the file lacks: the photo was exported without a LUT that is not installed, or with
    /// another demosaic because no neural model is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

impl ExportResults {
    /// `photos` are the paths of the exported request, which the summary follows in order. A
    /// report names only the RAW file, not which virtual copy of it.
    fn new(photos: &[PathBuf], summary: &BatchSummary) -> Self {
        let photos = (photos.iter().zip(&summary.files))
            .map(|(photo, report)| {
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
                let warning = match &report.outcome {
                    FileOutcome::Exported {
                        lut_warning,
                        demosaic_warning,
                        ..
                    } => join_warnings(lut_warning.as_ref(), demosaic_warning.clone()),
                    _ => None,
                };
                ExportedPhoto {
                    path: photo.display().to_string(),
                    outcome,
                    file: file.map(|file| file.display().to_string()),
                    error,
                    warning,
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

fn join_warnings(lut: Option<&LutWarning>, demosaic: Option<DemosaicWarning>) -> Option<String> {
    let texts: Vec<_> = (lut.map(ToString::to_string).into_iter())
        .chain(demosaic.map(|warning| format!("{warning}.")))
        .collect();
    (!texts.is_empty()).then(|| texts.join(" "))
}

#[tool_router(router = export_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// Export photos with their edits to JPEG, PNG or TIFF files, or to a plugin's format that
    /// the preset or the last export chose. The user is asked to confirm
    /// first; nothing is written when they decline. Existing files are never replaced. What
    /// you leave out is taken from the user's export preset `preset`, or else from their last
    /// export. A full-size export takes a few seconds per photo.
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
        let host = Arc::clone(&self.host);
        let preset = request.preset.clone();
        let start = blocking(move |_| host.export_choices(preset.as_deref())).await?;
        let export = request.export_request(start)?;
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
        let photos = export.photos.clone();
        let summary = blocking(move |cancel| host.export(&export, cancel)).await?;
        let results = serde_json::to_value(ExportResults::new(&photos, &summary))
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
    let format = match &export.settings.format {
        ExportFormat::Jpeg { quality } => format!("JPEG, quality {quality}"),
        ExportFormat::GainMapJpeg { quality, .. } => format!("HDR JPEG, quality {quality}"),
        ExportFormat::Png { .. } => format!("{bits}-bit PNG"),
        ExportFormat::Tiff { .. } => format!("{bits}-bit TIFF"),
        ExportFormat::Plugin(format) => format!(
            "{bits}-bit {}, encoded by the plugin {}",
            format.label, format.plugin_id
        ),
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
