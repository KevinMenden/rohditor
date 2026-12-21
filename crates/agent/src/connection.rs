//! The handle a frontend holds: it starts the agent, opens threads, sends the user's messages
//! and answers, and reads the resulting [`AgentState`].
//!
//! The agent runs on a background thread (see `worker`). Every method here returns at once;
//! the agent's answers arrive in the state, and the frontend is woken through its [`WakeFn`]
//! after each change.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use agent_client_protocol::v1::schema as acp;
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Client, ConnectTo};
use futures::channel::mpsc;

use crate::WakeFn;
use crate::content::{Content, Mention};
use crate::servers::{AgentCommand, AgentServer};
use crate::state::{AgentState, AuthStatus};
use crate::thread::{AgentThread, PermissionId, ThreadError, ThreadId, ThreadStatus};
use crate::worker::{self, Command};

/// What every session of a connection gets.
#[derive(Debug, Clone, Default)]
pub struct SessionSettings {
    /// The MCP servers the agent connects to: Rohditor's own, so the agent can see and edit
    /// photos.
    pub mcp_servers: Vec<McpServerCommand>,
    /// Instructions for the agent, sent only to agents that take a system prompt.
    pub system_prompt: Option<String>,
}

/// An MCP server the agent starts and talks to over stdio, such as `rohditor-cli mcp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerCommand {
    /// The name the agent shows for the server and prefixes its tools with.
    pub name: String,
    pub command: AgentCommand,
}

/// Why a request was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestError {
    UnknownThread,
    /// The thread is starting, already working on a message, or unavailable.
    ThreadBusy,
    /// The permission request was already answered, or the option is not one of its own.
    InvalidAnswer,
    /// The agent does not support what was asked (for example resuming a session).
    Unsupported,
    /// The agent's process has ended.
    Closed,
}

/// A running agent and its threads.
///
/// Dropping it closes the command channel, which ends the background thread and stops the
/// agent's process. The thread is not joined: stopping an agent that ignores its closed stdin
/// takes the SDK a few seconds.
pub struct AgentConnection {
    shared: Arc<Shared>,
    commands: mpsc::UnboundedSender<Command>,
}

impl AgentConnection {
    /// Start `server`'s agent as a subprocess and connect to it.
    pub fn launch(
        server: &AgentServer,
        settings: SessionSettings,
        wake: WakeFn,
    ) -> io::Result<Self> {
        let command = &server.command;
        let config = AcpAgentConfig::new(command.program.clone())
            .args(command.args.iter().cloned())
            .envs(command.env.clone());
        Self::start(AcpAgent::new(config), settings, wake)
    }

    /// Connect to an agent over `transport` (a subprocess, or an in-process fake in tests).
    pub(crate) fn start(
        transport: impl ConnectTo<Client> + 'static,
        settings: SessionSettings,
        wake: WakeFn,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(AgentState::default()),
            permissions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            wake,
        });
        let (commands, receiver) = mpsc::unbounded();
        std::thread::Builder::new()
            .name("rohditor-agent".to_owned())
            .spawn({
                let shared = Arc::clone(&shared);
                move || {
                    futures::executor::block_on(worker::run(transport, shared, settings, receiver))
                }
            })?;
        Ok(Self { shared, commands })
    }

    /// Read the current state. Keep `read` short: the agent's updates wait while it runs.
    pub fn read<R>(&self, read: impl FnOnce(&AgentState) -> R) -> R {
        read(&self.shared.state())
    }

    /// Open a new thread in `cwd` (an absolute path). It starts as [`ThreadStatus::Starting`].
    pub fn new_thread(&self, cwd: PathBuf) -> ThreadId {
        let thread = self.shared.open_thread(cwd.clone(), ThreadStatus::Starting);
        self.send(Command::NewThread { thread, cwd });
        thread
    }

    /// Open a thread that resumes the agent's session `session_id`; the agent replays it into
    /// the thread. It fails with [`RequestError::Unsupported`] when the agent cannot resume
    /// sessions (see [`crate::AgentFeatures::load_session`]), which is only known once the
    /// connection is [`crate::ConnectionStatus::Ready`].
    pub fn load_thread(&self, session_id: String, cwd: PathBuf) -> Result<ThreadId, RequestError> {
        if !self.read(|state| state.features.load_session) {
            return Err(RequestError::Unsupported);
        }
        let thread = self.shared.open_thread(cwd.clone(), ThreadStatus::Loading);
        // The session id is known before the replay starts, so its updates find the thread.
        self.shared.update(|state| {
            if let Some(opened) = state.thread_mut(thread) {
                opened.session_id = Some(session_id.clone());
            }
        });
        self.send(Command::LoadThread {
            thread,
            session_id,
            cwd,
        });
        Ok(thread)
    }

    /// Ask the agent for its earlier sessions, below `cwd` if given; they arrive in
    /// [`AgentState::sessions`].
    pub fn list_sessions(&self, cwd: Option<PathBuf>) -> Result<(), RequestError> {
        if !self.read(|state| state.features.list_sessions) {
            return Err(RequestError::Unsupported);
        }
        self.send_checked(Command::ListSessions { cwd })
    }

    /// Send the user's message to an idle thread.
    pub fn prompt(&self, thread: ThreadId, text: &str) -> Result<(), RequestError> {
        self.prompt_with_mentions(thread, text, &[])
    }

    /// Send the user's message and any mentioned photos to an idle thread. Each mention is sent
    /// as an ACP resource link (`file://` URI) so the agent's MCP tools can use its path directly.
    pub fn prompt_with_mentions(
        &self,
        thread: ThreadId,
        text: &str,
        mentions: &[Mention],
    ) -> Result<(), RequestError> {
        let mut blocks = Vec::with_capacity(mentions.len() + usize::from(!text.is_empty()));
        let mut content = Vec::with_capacity(mentions.len() + usize::from(!text.is_empty()));
        for mention in mentions {
            let uri = mention.uri();
            blocks.push(acp::ContentBlock::ResourceLink(acp::ResourceLink::new(
                mention.name.clone(),
                uri.clone(),
            )));
            content.push(Content::Link {
                uri,
                name: mention.name.clone(),
            });
        }
        if !text.is_empty() {
            blocks.push(acp::ContentBlock::Text(acp::TextContent::new(text)));
            content.push(Content::Text(text.to_owned()));
        }
        let session_id = self.shared.update(|state| {
            let thread = state
                .thread_mut(thread)
                .ok_or(RequestError::UnknownThread)?;
            let session_id = thread
                .session_id
                .clone()
                .filter(|_| thread.status == ThreadStatus::Idle)
                .ok_or(RequestError::ThreadBusy)?;
            thread.push_user_message(content);
            Ok(session_id)
        })?;
        let sent = self.send_checked(Command::Prompt {
            thread,
            session_id,
            blocks,
        });
        if sent.is_err() {
            // The agent is gone: the message was never sent, and the thread cannot go on.
            self.shared.update(|state| {
                if let Some(thread) = state.thread_mut(thread) {
                    thread.status = ThreadStatus::Unavailable;
                    thread.error = Some(ThreadError::Disconnected);
                }
            });
        }
        sent
    }

    /// Stop the thread's current turn: unanswered permission requests are cancelled at once,
    /// and the agent is asked to stop.
    pub fn cancel(&self, thread: ThreadId) -> Result<(), RequestError> {
        let (session_id, cancelled) = self.shared.update(|state| {
            let thread = state
                .thread_mut(thread)
                .ok_or(RequestError::UnknownThread)?;
            let session_id = thread.session_id.clone().ok_or(RequestError::ThreadBusy)?;
            Ok((session_id, thread.cancel_turn()))
        })?;
        for permission in cancelled {
            self.shared.respond_permission(permission, None);
        }
        self.send_checked(Command::Cancel { session_id })
    }

    /// Answer permission request `permission` with the option `option_id`.
    pub fn answer_permission(
        &self,
        permission: PermissionId,
        option_id: &str,
    ) -> Result<(), RequestError> {
        let answered = self.shared.update(|state| {
            state
                .threads
                .iter_mut()
                .any(|thread| thread.answer_permission(permission, option_id))
        });
        if !answered {
            return Err(RequestError::InvalidAnswer);
        }
        self.shared
            .respond_permission(permission, Some(option_id.to_owned()));
        Ok(())
    }

    /// Sign in with one of [`AgentState::auth_methods`]. Threads that failed with
    /// [`crate::ThreadError::AuthRequired`] stay failed; open a new one afterwards.
    pub fn authenticate(&self, method_id: &str) -> Result<(), RequestError> {
        // In progress before the request goes out, so a fast answer is not overwritten.
        let previous = self
            .shared
            .update(|state| std::mem::replace(&mut state.auth, AuthStatus::InProgress));
        let sent = self.send_checked(Command::Authenticate {
            method_id: method_id.to_owned(),
        });
        if sent.is_err() {
            self.shared.update(|state| state.auth = previous);
        }
        sent
    }

    /// Ask the agent to switch `thread` to `mode_id` (`session/set_mode`).
    pub fn set_mode(&self, thread: ThreadId, mode_id: &str) -> Result<(), RequestError> {
        let session_id = self.read(|state| {
            let thread = state.thread(thread).ok_or(RequestError::UnknownThread)?;
            if thread.modes.is_none() {
                return Err(RequestError::Unsupported);
            }
            thread
                .session_id
                .clone()
                .filter(|_| thread.status != ThreadStatus::Unavailable)
                .ok_or(RequestError::ThreadBusy)
        })?;
        self.send_checked(Command::SetMode {
            thread,
            session_id,
            mode_id: mode_id.to_owned(),
        })
    }

    /// Ask the agent to set a select configuration option (such as the model) on `thread`
    /// (`session/set_config_option`).
    pub fn set_config_option(
        &self,
        thread: ThreadId,
        config_id: &str,
        value: &str,
    ) -> Result<(), RequestError> {
        let session_id = self.read(|state| {
            let thread = state.thread(thread).ok_or(RequestError::UnknownThread)?;
            if !thread
                .config_options
                .iter()
                .any(|option| option.id == config_id)
            {
                return Err(RequestError::Unsupported);
            }
            thread
                .session_id
                .clone()
                .filter(|_| thread.status != ThreadStatus::Unavailable)
                .ok_or(RequestError::ThreadBusy)
        })?;
        self.send_checked(Command::SetConfigOption {
            thread,
            session_id,
            config_id: config_id.to_owned(),
            value: value.to_owned(),
        })
    }

    fn send(&self, command: Command) {
        if self.send_checked(command).is_err() {
            // The worker has stopped; it already marked the threads unavailable, and marks
            // this new one too.
            self.shared.update(|state| state.on_closed(None));
        }
    }

    fn send_checked(&self, command: Command) -> Result<(), RequestError> {
        self.commands
            .unbounded_send(command)
            .map_err(|_| RequestError::Closed)
    }
}

/// What the handle and the worker share.
pub(crate) struct Shared {
    state: Mutex<AgentState>,
    /// The agent's permission requests that wait for an answer, with how to answer them.
    permissions: Mutex<HashMap<PermissionId, worker::PermissionResponder>>,
    next_id: AtomicU64,
    wake: WakeFn,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, AgentState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn permissions(&self) -> MutexGuard<'_, HashMap<PermissionId, worker::PermissionResponder>> {
        self.permissions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Change the state, count the change, and wake the frontend.
    pub(crate) fn update<R>(&self, change: impl FnOnce(&mut AgentState) -> R) -> R {
        let result = {
            let mut state = self.state();
            let result = change(&mut state);
            state.revision += 1;
            result
        };
        (self.wake)();
        result
    }

    fn open_thread(&self, cwd: PathBuf, status: ThreadStatus) -> ThreadId {
        let id = ThreadId(self.next_id());
        self.update(|state| state.threads.push(AgentThread::new(id, cwd, status)));
        id
    }

    /// Record a permission request of the agent's on the thread of its session. Returns
    /// `None` when no thread has that session (the caller then refuses the request).
    pub(crate) fn request_permission(
        &self,
        request: acp::RequestPermissionRequest,
        responder: worker::PermissionResponder,
    ) -> Option<worker::PermissionResponder> {
        let id = PermissionId(self.next_id());
        let session_id = request.session_id.to_string();
        // The responder is in place before the frontend can see the request and answer it.
        self.permissions().insert(id, responder);
        let known = self.update(|state| {
            let thread = state.thread_by_session_mut(&session_id)?;
            thread.request_permission(id, request.tool_call, request.options);
            Some(())
        });
        match known {
            Some(()) => None,
            None => self.permissions().remove(&id),
        }
    }

    /// Tell the agent the answer to `permission`: the option the user picked, or `None` for a
    /// cancelled turn.
    fn respond_permission(&self, permission: PermissionId, option_id: Option<String>) {
        if let Some(responder) = self.permissions().remove(&permission) {
            worker::respond_permission(responder, option_id);
        }
    }

    /// The connection ended: drop the unanswered permission requests and close every thread.
    pub(crate) fn close(&self, message: Option<String>) {
        self.permissions().clear();
        self.update(|state| state.on_closed(message));
    }
}
