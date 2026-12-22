//! Rohditor's side of the Agent Client Protocol (ACP): start the user's AI agent (Claude,
//! Codex, Gemini CLI or a command of their own), hold threads with it, and give it Rohditor's
//! **MCP server** so it can look at and edit photos.
//!
//! [`AgentConnection`] starts the agent and owns its threads; a frontend reads them as
//! [`AgentState`] and is woken through a plain callback ([`WakeFn`]) whenever they change. A
//! thread ([`AgentThread`]) follows the shape of Zed's agent threads: the user's messages, the
//! agent's streamed replies and reasoning, its tool calls with their status and permission
//! requests, and its plan.
//!
//! The agent gets no file system or terminal from Rohditor; the MCP servers in
//! [`SessionSettings`] are its only tools here.
//!
//! This crate is part of the app runtime, beside `rohditor-engine`. The ACP SDK and its futures
//! stay inside it (on the connection's own thread), and it depends on no other Rohditor crate
//! and no UI toolkit.

mod connection;
mod content;
#[cfg(any(test, feature = "fake-agent"))]
pub mod fake;
mod options;
mod servers;
mod state;
mod thread;
mod worker;

use std::sync::Arc;

pub use connection::{AgentConnection, McpServerCommand, RequestError, SessionSettings};
pub use content::{Content, Image, Mention};
pub use options::{ConfigCategory, ConfigChoice, ConfigOption, SessionMode, SessionModes};
pub use servers::{AgentCommand, AgentServer, CUSTOM_AGENT_ID, find_agent, known_agents};
pub use state::{
    AgentFeatures, AgentInfo, AgentState, AuthMethod, AuthStatus, ConnectionStatus, SessionSummary,
};
pub use thread::{
    AgentChunk, AgentMessage, AgentThread, PermissionAnswer, PermissionId, PermissionKind,
    PermissionOption, PermissionRequest, PlanEntry, PlanPriority, PlanStatus, StopReason,
    ThreadEntry, ThreadError, ThreadId, ThreadStatus, ToolCall, ToolCallStatus, ToolKind,
    UserMessage,
};

/// Wakes the frontend after the state changed. The same shape as `rohditor-engine`'s
/// `WakeFn`, so a frontend passes the one it already has.
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// Instructions for agents that take a system prompt: what Rohditor is and how to work with
/// its tools.
pub const SYSTEM_PROMPT: &str = "You are working inside Rohditor, a RAW photo editor. \
The user asks you to look at and edit their photos. Use Rohditor's MCP tools: \
list the photos, read their edits, render previews to see them, and change edits by \
named parameter. Before your first edit, call get_editing_guide and follow it, unless you have \
already loaded the skill edit-photos, which is the same text. Every change to the open photo is \
an undo step the user can take back. Look at a preview before and after a change, keep edits \
natural unless asked otherwise, and export only when the user asks for it.";

#[cfg(test)]
mod tests;
