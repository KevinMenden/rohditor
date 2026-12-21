//! Undo and redo tools, exposed only on a live host with edit history.

use std::path::PathBuf;
use std::sync::Arc;

use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::host::HistoryOutcome;
use crate::server::{PhotoServer, blocking};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct HistoryRequest {
    /// The photo to undo or redo on, as `list_photos` returns it. Defaults to the photo
    /// currently active in the desktop app.
    #[serde(default)]
    pub path: Option<String>,
}

#[tool_router(router = history_tools, vis = "pub(crate)")]
impl PhotoServer {
    /// Undo the latest agent edit on the active photo (or on `path`). Returns `changed: false`
    /// without moving history when the next step is the user's own edit. Refuses while a tool
    /// modification is unfinished.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn undo(
        &self,
        Parameters(request): Parameters<HistoryRequest>,
    ) -> Result<Json<HistoryOutcome>, String> {
        let host = Arc::clone(&self.host);
        let path = request.path.map(PathBuf::from);
        let outcome = blocking(move |_| host.undo(path.as_deref())).await?;
        Ok(Json(outcome))
    }

    /// Redo the latest undone agent edit on the active photo (or on `path`). Returns
    /// `changed: false` without moving history when the next step is the user's own edit.
    /// Refuses while a tool modification is unfinished.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn redo(
        &self,
        Parameters(request): Parameters<HistoryRequest>,
    ) -> Result<Json<HistoryOutcome>, String> {
        let host = Arc::clone(&self.host);
        let path = request.path.map(PathBuf::from);
        let outcome = blocking(move |_| host.redo(path.as_deref())).await?;
        Ok(Json(outcome))
    }
}
