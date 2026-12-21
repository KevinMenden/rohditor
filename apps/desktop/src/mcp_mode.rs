//! `rohditor-desktop mcp`: the **MCP server** for an agent, served by the running app.
//!
//! The agent panel gives its agent this binary with `mcp` as its MCP server, so no separate
//! `rohditor-cli` has to be installed. This mode opens no window: it forwards stdin and stdout
//! to the app's live socket, where the tools act on photos in its current and library folders
//! and the folders of open tabs.

use std::process::ExitCode;

use rohditor_app_dirs::AppDirs;
use rohditor_mcp::{ForwardOutcome, forward_stdio_to_socket};

/// Forward stdio to the running app until either side closes. Messages go to stderr, which
/// agents show in their logs; stdout carries only the protocol.
pub fn run() -> ExitCode {
    let Some(socket) = AppDirs::locate().mcp_socket() else {
        eprintln!("rohditor mcp: there is no runtime folder for the app's socket");
        return ExitCode::FAILURE;
    };
    match forward_stdio_to_socket(&socket) {
        Ok(ForwardOutcome::Served) => ExitCode::SUCCESS,
        Ok(ForwardOutcome::NotRunning) => {
            eprintln!(
                "rohditor mcp: Rohditor is not running, or \"Allow agents to edit photos\" \
                 is off in its settings"
            );
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("rohditor mcp: lost the connection to Rohditor: {error}");
            ExitCode::FAILURE
        }
    }
}
