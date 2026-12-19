//! What a frontend reads about a connection: the agent, what it supports, and its threads.

use std::path::PathBuf;

use agent_client_protocol::v1::schema as acp;

use crate::thread::{AgentThread, ThreadError, ThreadId, ThreadStatus};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentState {
    pub status: ConnectionStatus,
    /// The agent's name and version, as it introduced itself.
    pub agent: Option<AgentInfo>,
    pub features: AgentFeatures,
    /// The ways the agent offers to sign in, for a thread that failed with
    /// [`ThreadError::AuthRequired`].
    pub auth_methods: Vec<AuthMethod>,
    /// How the last sign-in (`AgentConnection::authenticate`) went.
    pub auth: AuthStatus,
    /// The threads of this connection, in the order they were opened.
    pub threads: Vec<AgentThread>,
    /// The agent's earlier sessions, from the last `AgentConnection::list_sessions`.
    pub sessions: Vec<SessionSummary>,
    /// Counts the changes, so a frontend can tell whether anything changed since it last looked.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionStatus {
    /// The agent is starting or has not answered `initialize` yet.
    #[default]
    Starting,
    Ready,
    /// The agent's process ended, or never started; the message says why, if known.
    Closed(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentInfo {
    pub name: String,
    pub title: Option<String>,
    pub version: String,
}

/// The optional parts of ACP the agent supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AgentFeatures {
    /// Threads can be resumed (`session/load`).
    pub load_session: bool,
    /// The agent can list its earlier sessions (`session/list`).
    pub list_sessions: bool,
    /// The user's messages may include images.
    pub images: bool,
    /// The agent takes Rohditor's instructions as a system prompt.
    pub system_prompt: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AuthStatus {
    /// No sign-in was asked for.
    #[default]
    NotAsked,
    InProgress,
    SignedIn,
    /// The agent refused the sign-in, with its message.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

/// One of the agent's earlier sessions, which a thread can resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub session_id: String,
    pub cwd: PathBuf,
    pub title: Option<String>,
    /// When the session last changed, as the agent wrote it (ISO 8601).
    pub updated_at: Option<String>,
}

impl AgentState {
    pub fn thread(&self, id: ThreadId) -> Option<&AgentThread> {
        self.threads.iter().find(|thread| thread.id == id)
    }

    pub(crate) fn thread_mut(&mut self, id: ThreadId) -> Option<&mut AgentThread> {
        self.threads.iter_mut().find(|thread| thread.id == id)
    }

    pub(crate) fn thread_by_session_mut(&mut self, session_id: &str) -> Option<&mut AgentThread> {
        self.threads
            .iter_mut()
            .find(|thread| thread.session_id.as_deref() == Some(session_id))
    }

    pub(crate) fn on_initialized(&mut self, response: &acp::InitializeResponse) {
        let capabilities = &response.agent_capabilities;
        self.status = ConnectionStatus::Ready;
        self.agent = response.agent_info.as_ref().map(|info| AgentInfo {
            name: info.name.clone(),
            title: info.title.clone(),
            version: info.version.clone(),
        });
        self.features = AgentFeatures {
            load_session: capabilities.load_session,
            list_sessions: capabilities.session_capabilities.list.is_some(),
            images: capabilities.prompt_capabilities.image,
            system_prompt: capabilities.session_capabilities.system_prompt.is_some(),
        };
        // Only methods the agent runs itself; a terminal sign-in needs a terminal, which
        // Rohditor does not offer.
        self.auth_methods = response
            .auth_methods
            .iter()
            .filter_map(|method| match method {
                acp::AuthMethod::Agent(method) => Some(AuthMethod {
                    id: method.id.to_string(),
                    name: method.name.clone(),
                    description: method.description.clone(),
                }),
                _ => None,
            })
            .collect();
    }

    /// The connection ended: no thread can go on.
    pub(crate) fn on_closed(&mut self, message: Option<String>) {
        // A later close (a command sent after the end) keeps the first reason.
        if !matches!(self.status, ConnectionStatus::Closed(Some(_))) {
            self.status = ConnectionStatus::Closed(message);
        }
        for thread in &mut self.threads {
            thread.cancel_turn();
            if thread.status != ThreadStatus::Unavailable {
                thread.status = ThreadStatus::Unavailable;
                thread.error = Some(ThreadError::Disconnected);
            }
        }
    }
}
