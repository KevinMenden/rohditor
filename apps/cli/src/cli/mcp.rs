//! The `mcp` subcommand: Rohditor's MCP server over stdio, on the photos below the root folders.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use rohditor_engine::pipeline::session_pipeline;
use rohditor_mcp::{HeadlessHost, Roots, serve_stdio};
use rohditor_raw::RawlerDecoder;

pub(super) fn mcp(roots: Vec<PathBuf>) -> Result<()> {
    let roots = if roots.is_empty() {
        vec![std::env::current_dir().context("could not read the current folder")?]
    } else {
        roots
    };
    let roots = Roots::new(roots).context("invalid --root")?;
    let host = HeadlessHost::new(
        roots,
        Arc::new(RawlerDecoder::default()),
        session_pipeline(None),
    );
    serve_stdio(Arc::new(host)).context("the MCP server stopped")
}
