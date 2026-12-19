//! A conversation with an agent, as a frontend shows it: the user's and the agent's messages,
//! the agent's tool calls with their status and permission requests, and the agent's plan.
//!
//! The model follows the shape of Zed's agent threads (user message, agent message, tool call
//! entries; a plan beside them). It is pure state: the connection applies the agent's session
//! updates to it with [`AgentThread::apply_update`] and the user's actions with the other
//! methods, and a frontend only reads it.

use std::path::PathBuf;

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v1::schema as acp;
use tracing::debug;

use crate::content::Content;
use crate::options::{ConfigOption, SessionModes};

/// A thread's handle in this process. It exists before the agent has given the thread a
/// session id, so a frontend can show a thread that is still starting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ThreadId(pub(crate) u64);

/// A permission request's handle, to answer it with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PermissionId(pub(crate) u64);

#[derive(Debug, Clone, PartialEq)]
pub struct AgentThread {
    pub id: ThreadId,
    /// The agent's id for the session, once it has started; what resuming the thread needs.
    pub session_id: Option<String>,
    /// The folder the session runs in.
    pub cwd: PathBuf,
    /// The title the agent gave the session, if it gives one.
    pub title: Option<String>,
    pub entries: Vec<ThreadEntry>,
    /// The agent's current plan; each plan the agent sends replaces the one before.
    pub plan: Vec<PlanEntry>,
    /// Legacy session modes reported by the agent (`session/new`, `session/load`,
    /// `current_mode_update`).
    pub modes: Option<SessionModes>,
    /// Single-value selector configuration options (such as the model picker) reported by the
    /// agent.
    pub config_options: Vec<ConfigOption>,
    pub status: ThreadStatus,
    /// Why the last request failed, until the next one succeeds.
    pub error: Option<ThreadError>,
    /// Why the agent ended its last turn.
    pub stop_reason: Option<StopReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadStatus {
    /// The agent is starting the session (`session/new`).
    Starting,
    /// The agent is replaying a session the thread resumes (`session/load`).
    Loading,
    /// Ready for the user's next message.
    Idle,
    /// The agent is working on the user's message.
    Generating,
    /// The session could not start, or the agent has gone; `error` says why.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadError {
    /// The agent needs the user to sign in first (see `AgentConnection::authenticate`).
    AuthRequired,
    /// The agent's process ended or its connection broke.
    Disconnected,
    /// Any other failure, with the agent's message.
    Agent(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ThreadEntry {
    User(UserMessage),
    Agent(AgentMessage),
    /// Boxed: a tool call is much larger than a message.
    ToolCall(Box<ToolCall>),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UserMessage {
    pub content: Vec<Content>,
}

/// The agent's reply between two tool calls, streamed in chunks of its answer and of its
/// reasoning.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentMessage {
    pub chunks: Vec<AgentChunk>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentChunk {
    /// Part of the answer.
    Message(Content),
    /// Part of the agent's reasoning, which frontends usually show folded.
    Thought(Content),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub title: String,
    pub kind: ToolKind,
    pub status: ToolCallStatus,
    pub content: Vec<Content>,
    /// The arguments the agent passed (for an MCP tool, its JSON arguments).
    pub raw_input: Option<serde_json::Value>,
    pub raw_output: Option<serde_json::Value>,
    /// The agent's request for the user's permission to run this call, if it asked.
    pub permission: Option<PermissionRequest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    /// The user stopped the turn before the call finished.
    Canceled,
}

impl ToolCallStatus {
    const fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Canceled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequest {
    pub id: PermissionId,
    pub options: Vec<PermissionOption>,
    /// `None` while the agent waits for the user.
    pub answer: Option<PermissionAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionOption {
    pub id: String,
    pub name: String,
    pub kind: PermissionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    /// An option of a kind this version of the protocol does not know.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionAnswer {
    /// The user picked the option with this id.
    Selected(String),
    /// The turn was stopped before the user answered.
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanEntry {
    pub content: String,
    pub priority: PlanPriority,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanPriority {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

impl AgentThread {
    pub(crate) fn new(id: ThreadId, cwd: PathBuf, status: ThreadStatus) -> Self {
        Self {
            id,
            session_id: None,
            cwd,
            title: None,
            entries: Vec::new(),
            plan: Vec::new(),
            modes: None,
            config_options: Vec::new(),
            status,
            error: None,
            stop_reason: None,
        }
    }

    /// Store modes and configuration options returned by `session/new` or `session/load`.
    /// Omitted (`None`) fields leave existing state untouched so replayed updates received
    /// before `LoadSessionResponse` are not wiped.
    pub(crate) fn set_session_options(
        &mut self,
        modes: Option<acp::SessionModeState>,
        config_options: Option<Vec<acp::SessionConfigOption>>,
    ) {
        if let Some(modes) = modes {
            self.modes = Some(SessionModes::from_acp(modes));
        }
        if let Some(options) = config_options {
            self.config_options = ConfigOption::list_from_acp(options);
        }
    }

    /// The tool calls waiting for the user's permission.
    pub fn pending_permissions(&self) -> impl Iterator<Item = (&ToolCall, &PermissionRequest)> {
        self.tool_calls().filter_map(|call| {
            call.permission
                .as_ref()
                .filter(|permission| permission.answer.is_none())
                .map(|permission| (call, permission))
        })
    }

    fn tool_calls(&self) -> impl Iterator<Item = &ToolCall> {
        self.entries.iter().filter_map(|entry| match entry {
            ThreadEntry::ToolCall(call) => Some(&**call),
            _ => None,
        })
    }

    fn tool_call_mut(&mut self, id: &str) -> Option<&mut ToolCall> {
        self.entries.iter_mut().find_map(|entry| match entry {
            ThreadEntry::ToolCall(call) if call.id == id => Some(&mut **call),
            _ => None,
        })
    }

    /// Start a turn with the user's message.
    pub(crate) fn push_user_message(&mut self, content: Vec<Content>) {
        self.entries
            .push(ThreadEntry::User(UserMessage { content }));
        self.status = ThreadStatus::Generating;
        self.error = None;
        self.stop_reason = None;
    }

    /// Apply one of the agent's session updates. Updates the thread does not show (available
    /// commands, usage and the like) are ignored.
    pub(crate) fn apply_update(&mut self, update: acp::SessionUpdate) {
        match update {
            acp::SessionUpdate::UserMessageChunk(chunk) => {
                if let Some(content) = Content::from_block(chunk.content) {
                    self.push_user_chunk(content);
                }
            }
            acp::SessionUpdate::AgentMessageChunk(chunk) => {
                if let Some(content) = Content::from_block(chunk.content) {
                    self.push_agent_chunk(AgentChunk::Message(content));
                }
            }
            acp::SessionUpdate::AgentThoughtChunk(chunk) => {
                if let Some(content) = Content::from_block(chunk.content) {
                    self.push_agent_chunk(AgentChunk::Thought(content));
                }
            }
            acp::SessionUpdate::ToolCall(call) => self.upsert_tool_call(call),
            acp::SessionUpdate::ToolCallUpdate(update) => self.update_tool_call(update),
            acp::SessionUpdate::Plan(plan) => {
                self.plan = plan.entries.into_iter().map(PlanEntry::from_acp).collect();
            }
            acp::SessionUpdate::CurrentModeUpdate(update) => {
                if let Some(modes) = &mut self.modes {
                    modes.current = update.current_mode_id.to_string();
                }
            }
            acp::SessionUpdate::ConfigOptionUpdate(update) => {
                self.config_options = ConfigOption::list_from_acp(update.config_options);
            }
            acp::SessionUpdate::SessionInfoUpdate(info) => {
                if let MaybeUndefined::Value(title) = info.title {
                    self.title = Some(title);
                } else if let MaybeUndefined::Null = info.title {
                    self.title = None;
                }
            }
            other => debug!(?other, "ignored a session update the thread does not show"),
        }
    }

    /// Mark the tool call that `update` names as waiting for the user's answer to `id`,
    /// creating it if the agent had not announced it.
    pub(crate) fn request_permission(
        &mut self,
        id: PermissionId,
        update: acp::ToolCallUpdate,
        options: Vec<acp::PermissionOption>,
    ) {
        let call_id = update.tool_call_id.to_string();
        self.update_tool_call(update);
        if let Some(call) = self.tool_call_mut(&call_id) {
            call.permission = Some(PermissionRequest {
                id,
                options: options
                    .into_iter()
                    .map(PermissionOption::from_acp)
                    .collect(),
                answer: None,
            });
        }
    }

    /// Record the user's answer to permission request `id`. Returns `false` when no request
    /// with that id is waiting, or `option_id` is not one of its options.
    pub(crate) fn answer_permission(&mut self, id: PermissionId, option_id: &str) -> bool {
        let request = self.entries.iter_mut().find_map(|entry| match entry {
            ThreadEntry::ToolCall(call) => call
                .permission
                .as_mut()
                .filter(|permission| permission.id == id && permission.answer.is_none()),
            _ => None,
        });
        match request {
            Some(request) if request.options.iter().any(|option| option.id == option_id) => {
                request.answer = Some(PermissionAnswer::Selected(option_id.to_owned()));
                true
            }
            _ => false,
        }
    }

    /// The user stopped the turn: unanswered permission requests are cancelled and unfinished
    /// tool calls marked canceled. Returns the permission requests that were waiting, which the
    /// agent must be told about.
    pub(crate) fn cancel_turn(&mut self) -> Vec<PermissionId> {
        let mut cancelled = Vec::new();
        for entry in &mut self.entries {
            let ThreadEntry::ToolCall(call) = entry else {
                continue;
            };
            if let Some(permission) = call.permission.as_mut().filter(|p| p.answer.is_none()) {
                permission.answer = Some(PermissionAnswer::Cancelled);
                cancelled.push(permission.id);
            }
            if !call.status.is_finished() {
                call.status = ToolCallStatus::Canceled;
            }
        }
        cancelled
    }

    /// The agent answered the user's message: the turn is over.
    pub(crate) fn finish_turn(&mut self, result: Result<StopReason, ThreadError>) {
        match result {
            Ok(reason) => {
                if reason == StopReason::Cancelled {
                    self.cancel_turn();
                }
                self.stop_reason = Some(reason);
            }
            Err(error) => self.error = Some(error),
        }
        if self.status == ThreadStatus::Generating {
            self.status = ThreadStatus::Idle;
        }
    }

    fn push_user_chunk(&mut self, content: Content) {
        if let Some(ThreadEntry::User(message)) = self.entries.last_mut() {
            push_merging_text(&mut message.content, content);
        } else {
            self.entries.push(ThreadEntry::User(UserMessage {
                content: vec![content],
            }));
        }
    }

    fn push_agent_chunk(&mut self, chunk: AgentChunk) {
        let Some(ThreadEntry::Agent(message)) = self.entries.last_mut() else {
            self.entries.push(ThreadEntry::Agent(AgentMessage {
                chunks: vec![chunk],
            }));
            return;
        };
        match (message.chunks.last_mut(), chunk) {
            (
                Some(AgentChunk::Message(Content::Text(text))),
                AgentChunk::Message(Content::Text(more)),
            )
            | (
                Some(AgentChunk::Thought(Content::Text(text))),
                AgentChunk::Thought(Content::Text(more)),
            ) => {
                text.push_str(&more);
            }
            (_, chunk) => message.chunks.push(chunk),
        }
    }

    fn upsert_tool_call(&mut self, call: acp::ToolCall) {
        let call = ToolCall::from_acp(call);
        if let Some(existing) = self.tool_call_mut(&call.id) {
            existing.title = call.title;
            if call.kind != ToolKind::Other {
                existing.kind = call.kind;
            }
            // Keep a finished or canceled status when a repeated announcement omits one (defaults
            // to Pending).
            if existing.status != ToolCallStatus::Canceled
                && (call.status != ToolCallStatus::Pending || !existing.status.is_finished())
            {
                existing.status = call.status;
            }
            if !call.content.is_empty() {
                existing.content = call.content;
            }
            if call.raw_input.is_some() {
                existing.raw_input = call.raw_input;
            }
            if call.raw_output.is_some() {
                existing.raw_output = call.raw_output;
            }
        } else {
            self.entries.push(ThreadEntry::ToolCall(Box::new(call)));
        }
    }

    /// Apply the fields that `update` sets. An update for a call the agent never announced
    /// creates it, so its output is not lost.
    fn update_tool_call(&mut self, update: acp::ToolCallUpdate) {
        let id = update.tool_call_id.to_string();
        if self.tool_call_mut(&id).is_none() {
            self.entries.push(ThreadEntry::ToolCall(Box::new(ToolCall {
                id: id.clone(),
                title: "Tool call".to_owned(),
                kind: ToolKind::Other,
                status: ToolCallStatus::Pending,
                content: Vec::new(),
                raw_input: None,
                raw_output: None,
                permission: None,
            })));
        }
        if let Some(call) = self.tool_call_mut(&id) {
            call.apply_fields(update.fields);
        }
    }
}

/// Append `content` to `contents`, joining it to the last piece when both are text.
fn push_merging_text(contents: &mut Vec<Content>, content: Content) {
    match (contents.last_mut(), content) {
        (Some(Content::Text(text)), Content::Text(more)) => text.push_str(&more),
        (_, content) => contents.push(content),
    }
}

impl ToolCall {
    fn from_acp(call: acp::ToolCall) -> Self {
        Self {
            id: call.tool_call_id.to_string(),
            title: call.title,
            kind: ToolKind::from_acp(call.kind),
            status: ToolCallStatus::from_acp(call.status),
            content: call
                .content
                .into_iter()
                .filter_map(Content::from_tool_call_content)
                .collect(),
            raw_input: call.raw_input,
            raw_output: call.raw_output,
            permission: None,
        }
    }

    fn apply_fields(&mut self, fields: acp::ToolCallUpdateFields) {
        if let Some(title) = fields.title {
            self.title = title;
        }
        if let Some(kind) = fields.kind {
            self.kind = ToolKind::from_acp(kind);
        }
        // A call the user stopped stays stopped, whatever the agent reports afterwards.
        if let Some(status) = fields.status
            && self.status != ToolCallStatus::Canceled
        {
            self.status = ToolCallStatus::from_acp(status);
        }
        if let Some(content) = fields.content {
            self.content = content
                .into_iter()
                .filter_map(Content::from_tool_call_content)
                .collect();
        }
        if fields.raw_input.is_some() {
            self.raw_input = fields.raw_input;
        }
        if fields.raw_output.is_some() {
            self.raw_output = fields.raw_output;
        }
    }
}

impl ToolKind {
    fn from_acp(kind: acp::ToolKind) -> Self {
        match kind {
            acp::ToolKind::Read => Self::Read,
            acp::ToolKind::Edit => Self::Edit,
            acp::ToolKind::Delete => Self::Delete,
            acp::ToolKind::Move => Self::Move,
            acp::ToolKind::Search => Self::Search,
            acp::ToolKind::Execute => Self::Execute,
            acp::ToolKind::Think => Self::Think,
            acp::ToolKind::Fetch => Self::Fetch,
            _ => Self::Other,
        }
    }
}

impl ToolCallStatus {
    fn from_acp(status: acp::ToolCallStatus) -> Self {
        match status {
            acp::ToolCallStatus::InProgress => Self::InProgress,
            acp::ToolCallStatus::Completed => Self::Completed,
            acp::ToolCallStatus::Failed => Self::Failed,
            _ => Self::Pending,
        }
    }
}

impl PermissionOption {
    fn from_acp(option: acp::PermissionOption) -> Self {
        Self {
            id: option.option_id.to_string(),
            name: option.name,
            kind: match option.kind {
                acp::PermissionOptionKind::AllowOnce => PermissionKind::AllowOnce,
                acp::PermissionOptionKind::AllowAlways => PermissionKind::AllowAlways,
                acp::PermissionOptionKind::RejectOnce => PermissionKind::RejectOnce,
                acp::PermissionOptionKind::RejectAlways => PermissionKind::RejectAlways,
                _ => PermissionKind::Other,
            },
        }
    }
}

impl PlanEntry {
    fn from_acp(entry: acp::PlanEntry) -> Self {
        Self {
            content: entry.content,
            priority: match entry.priority {
                acp::PlanEntryPriority::High => PlanPriority::High,
                acp::PlanEntryPriority::Low => PlanPriority::Low,
                _ => PlanPriority::Medium,
            },
            status: match entry.status {
                acp::PlanEntryStatus::InProgress => PlanStatus::InProgress,
                acp::PlanEntryStatus::Completed => PlanStatus::Completed,
                _ => PlanStatus::Pending,
            },
        }
    }
}

impl StopReason {
    pub(crate) fn from_acp(reason: acp::StopReason) -> Self {
        match reason {
            acp::StopReason::MaxTokens => Self::MaxTokens,
            acp::StopReason::MaxTurnRequests => Self::MaxTurnRequests,
            acp::StopReason::Refusal => Self::Refusal,
            acp::StopReason::Cancelled => Self::Cancelled,
            _ => Self::EndTurn,
        }
    }
}

#[cfg(test)]
mod tests;
