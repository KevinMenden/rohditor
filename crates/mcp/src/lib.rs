//! Rohditor for AI agents: an MCP server whose tools look at RAW photos, read and change
//! their edits, add, adjust and remove **Mask layers**, copy looks between them with copied
//! settings and **Presets**, and export them once the user has confirmed.
//!
//! The server also teaches agents how to edit: the skill `edit-photos` comes through MCP's
//! Skills extension and the tool `get_editing_guide` (`skills.rs`).
//!
//! The tools ([`PhotoServer`]) are written against the [`PhotoHost`] trait, so they work the
//! same wherever the photos live. [`HeadlessHost`] serves photos and saves edits to their
//! **Sidecars** on disk,
//! below a set of root folders ([`Roots`]); `rohditor-cli mcp` runs it over stdio with
//! [`serve_stdio`].
//!
//! This crate is part of the app runtime, beside `rohditor-engine`. The MCP SDK and its tokio
//! runtime stay inside it: nothing below depends on this crate, and it depends on no app or
//! UI toolkit.

mod confirm;
mod disk;
mod edit_tools;
mod export_tool;
mod headless;
mod history_tools;
mod host;
mod info;
mod jpeg;
mod live;
mod mask_tools;
mod masks;
mod match_tool;
mod parameters;
mod photo_path;
mod preset_tools;
mod prompts;
mod report;
mod roots;
mod save_style;
mod server;
mod skills;
mod socket;
mod stats;
mod style_skills;
#[cfg(test)]
mod tests;

use std::io;

use rmcp::ServiceExt as _;

pub use edit_tools::{
    AutoAdjustOutcome, IgnoredEntry, ParameterChange, PhotoResult, PhotoResults, ResetOutcome,
    SetOutcome,
};
pub use export_tool::{ExportPhotosRequest, ExportResults, ExportedPhoto};
pub use headless::HeadlessHost;
pub use host::{
    AGENT_LABEL_PREFIX, ChangedEdits, ExportRequest, HistoryOutcome, HostError, ListedPreset,
    PhotoEdits, PhotoEntry, PhotoHost, PhotoListing, PhotoRecord, PresetListing, PreviewVariant,
    RenderedPhoto, is_agent_step,
};
pub use info::{Marks, PhotoInfo, PhotoList, PhotoSummary};
pub use live::{LiveApp, LiveAppState, LiveApplyOutcome, LiveDocumentSnapshot, LiveHost};
pub use mask_tools::{
    AddMaskRequest, AddedMask, MaskInverted, MaskKind, MaskParametersSet, RemoveMaskRequest,
    RemovedMask, SetMaskInvertedRequest, SetMaskParametersRequest,
};
pub use match_tool::{MatchToneOutcome, MatchToneRequest};
pub use parameters::{
    MaskParameterDescription, PARAMETERS_URI, ParameterCatalogue, ParameterDescription,
    SectionDescription,
};
pub use photo_path::{photo_path, same_photo};
pub use preset_tools::{Applied, PresetList, PresetSummary, SettingsApplied};
pub use report::{
    CropSummary, EditsReport, GeometrySummary, LensSummary, MaskSummary, OtherEdits,
    ParameterValue, PluginSummary,
};
pub use roots::Roots;
pub use save_style::SaveStyleSkillRequest;
pub use server::{MAX_PREVIEW_LONG_EDGE, PhotoServer};
pub use socket::{ForwardOutcome, SocketServer, forward_stdio_to_socket};
pub use stats::{PhotoStats, STATS_BINS};
pub use style_skills::{
    ApplyStyleRequest, StyleSkillDetails, StyleSkillList, StyleSkillRequest, StyleSkillSummary,
};

/// Serve `server`'s tools over this process's stdin and stdout until the client disconnects.
///
/// Stdout carries the protocol, so nothing else may print to it while this runs.
pub fn serve_stdio(server: PhotoServer) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let service = server
            .serve(rmcp::transport::stdio())
            .await
            .map_err(io::Error::other)?;
        service.waiting().await.map_err(io::Error::other)?;
        Ok(())
    })
}
