//! The connection's background side: it speaks ACP with the agent through the SDK, applies the
//! agent's updates to the shared state, and sends the requests the handle queues.
//!
//! Requests are sent with `on_receiving_result`, whose callback runs before the SDK dispatches
//! the agent's next message. So a new session's id is recorded before its first update arrives.

use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{ConnectionTo, Responder, schema as acp};
use agent_client_protocol::{Agent, Client, ConnectTo, ErrorCode};
use futures::StreamExt as _;
use futures::channel::mpsc;
use futures::future::{self, Either};
use tracing::warn;

use crate::connection::{SessionSettings, Shared};
use crate::options::ConfigOption;
use crate::state::{AuthStatus, SessionSummary};
use crate::thread::{AgentThread, PermissionId, StopReason, ThreadError, ThreadId, ThreadStatus};

pub(crate) type PermissionResponder = Responder<acp::RequestPermissionResponse>;

/// A request the handle queued for the agent.
pub(crate) enum Command {
    NewThread {
        thread: ThreadId,
        cwd: PathBuf,
    },
    LoadThread {
        thread: ThreadId,
        session_id: String,
        cwd: PathBuf,
    },
    Prompt {
        thread: ThreadId,
        session_id: String,
        blocks: Vec<acp::ContentBlock>,
    },
    Cancel {
        session_id: String,
        /// The turn's unanswered permission requests.
        permissions: Vec<PermissionId>,
    },
    Authenticate {
        method_id: String,
    },
    ListSessions {
        cwd: Option<PathBuf>,
    },
    SetMode {
        thread: ThreadId,
        session_id: String,
        mode_id: String,
    },
    SetConfigOption {
        thread: ThreadId,
        session_id: String,
        config_id: String,
        value: String,
    },
}

/// Run the connection until the handle is dropped or the agent goes away.
pub(crate) async fn run(
    transport: impl ConnectTo<Client> + 'static,
    shared: Arc<Shared>,
    settings: SessionSettings,
    commands: mpsc::UnboundedReceiver<Command>,
) {
    let result = Client
        .v1()
        .name("rohditor")
        .on_receive_notification(
            {
                let shared = Arc::clone(&shared);
                async move |notification: acp::SessionNotification, _connection| {
                    apply_notification(&shared, notification);
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            {
                let shared = Arc::clone(&shared);
                async move |request: acp::RequestPermissionRequest, responder, _connection| {
                    // A request for a session no thread has: nobody can answer it.
                    if let Some(responder) = shared.request_permission(request, responder) {
                        respond_permission(responder, None);
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(transport, {
            let shared = Arc::clone(&shared);
            async move |connection: ConnectionTo<Agent>| {
                serve(&connection, &shared, &settings, commands).await
            }
        })
        .await;
    shared.close(result.err().map(|error| error.to_string()));
}

/// Initialize the connection, then send the handle's commands until it is dropped or the agent
/// closes the connection.
async fn serve(
    connection: &ConnectionTo<Agent>,
    shared: &Arc<Shared>,
    settings: &SessionSettings,
    mut commands: mpsc::UnboundedReceiver<Command>,
) -> agent_client_protocol::Result<()> {
    let response = connection
        .send_request(initialize_request())
        .block_task()
        .await?;
    let system_prompt = response
        .agent_capabilities
        .session_capabilities
        .system_prompt
        .is_some();
    shared.update(|state| state.on_initialized(&response));
    let session = SessionRequests {
        mcp_servers: settings.mcp_servers.iter().map(mcp_server).collect(),
        system_prompt: settings
            .system_prompt
            .clone()
            .filter(|prompt| system_prompt && !prompt.is_empty()),
    };

    let mut closed = pin!(connection.incoming_closed());
    loop {
        match future::select(commands.next(), closed.as_mut()).await {
            Either::Left((Some(command), _)) => {
                if let Err(error) = send_command(connection, shared, &session, command) {
                    warn!(%error, "could not send a request to the agent");
                }
            }
            // The handle was dropped, or the agent closed its end.
            Either::Left((None, _)) | Either::Right(_) => return Ok(()),
        }
    }
}

/// What every `session/new` and `session/load` sends.
struct SessionRequests {
    mcp_servers: Vec<acp::McpServer>,
    system_prompt: Option<String>,
}

impl SessionRequests {
    fn system_prompt(&self) -> Option<acp::SystemPrompt> {
        self.system_prompt.as_ref().map(|text| {
            acp::SystemPrompt::new(vec![acp::ContentBlock::Text(acp::TextContent::new(
                text.clone(),
            ))])
        })
    }
}

/// Rohditor's side of `initialize`: no file system or terminal for the agent, whose only way
/// to touch photos is the MCP server it is given.
fn initialize_request() -> acp::InitializeRequest {
    acp::InitializeRequest::new(ProtocolVersion::V1)
        .client_capabilities(acp::ClientCapabilities::new())
        .client_info(
            acp::Implementation::new("rohditor", env!("CARGO_PKG_VERSION")).title("Rohditor"),
        )
}

fn mcp_server(server: &crate::McpServerCommand) -> acp::McpServer {
    let command = &server.command;
    acp::McpServer::Stdio(
        acp::McpServerStdio::new(server.name.clone(), command.program.clone())
            .args(command.args.clone())
            .env(
                command
                    .env
                    .iter()
                    .map(|(name, value)| acp::EnvVariable::new(name.clone(), value.clone()))
                    .collect::<Vec<_>>(),
            ),
    )
}

/// Send one queued command. Each request records the agent's answer in the shared state when
/// it arrives.
fn send_command(
    connection: &ConnectionTo<Agent>,
    shared: &Arc<Shared>,
    session: &SessionRequests,
    command: Command,
) -> agent_client_protocol::Result<()> {
    let shared = Arc::clone(shared);
    match command {
        Command::NewThread { thread, cwd } => new_thread(connection, shared, session, thread, cwd),
        Command::LoadThread {
            thread,
            session_id,
            cwd,
        } => load_thread(connection, shared, session, thread, session_id, cwd),
        Command::Prompt {
            thread,
            session_id,
            blocks,
        } => prompt(connection, shared, thread, session_id, blocks),
        Command::Cancel {
            session_id,
            permissions,
        } => {
            // The agent learns that the turn is over before it gets the answers it waits for.
            // Otherwise it could go on with the turn, as after a rejected request.
            let sent = connection.send_notification(acp::CancelNotification::new(session_id));
            for permission in permissions {
                shared.respond_permission(permission, None);
            }
            sent
        }
        Command::Authenticate { method_id } => authenticate(connection, shared, method_id),
        Command::ListSessions { cwd } => list_sessions(connection, shared, cwd),
        Command::SetMode {
            thread,
            session_id,
            mode_id,
        } => set_mode(connection, shared, thread, session_id, mode_id),
        Command::SetConfigOption {
            thread,
            session_id,
            config_id,
            value,
        } => set_config_option(connection, shared, thread, session_id, config_id, value),
    }
}

/// Start a session for `thread`; the thread is idle once the agent has created it.
fn new_thread(
    connection: &ConnectionTo<Agent>,
    shared: Arc<Shared>,
    session: &SessionRequests,
    thread: ThreadId,
    cwd: PathBuf,
) -> agent_client_protocol::Result<()> {
    let request = acp::NewSessionRequest::new(cwd)
        .mcp_servers(session.mcp_servers.clone())
        .system_prompt(session.system_prompt());
    connection
        .send_request(request)
        .on_receiving_result(move |result| {
            update_thread(&shared, thread, |thread| match result {
                Ok(response) => {
                    thread.session_id = Some(response.session_id.to_string());
                    thread.set_session_options(response.modes, response.config_options);
                    thread.status = ThreadStatus::Idle;
                }
                Err(error) => fail_session(thread, &error),
            });
            future::ready(Ok(()))
        })
}

/// Resume the agent's session `session_id` in `thread`; its history arrives as updates.
fn load_thread(
    connection: &ConnectionTo<Agent>,
    shared: Arc<Shared>,
    session: &SessionRequests,
    thread: ThreadId,
    session_id: String,
    cwd: PathBuf,
) -> agent_client_protocol::Result<()> {
    let request = acp::LoadSessionRequest::new(session_id, cwd)
        .mcp_servers(session.mcp_servers.clone())
        .system_prompt(session.system_prompt());
    connection
        .send_request(request)
        .on_receiving_result(move |result| {
            update_thread(&shared, thread, |thread| match result {
                Ok(response) => {
                    thread.set_session_options(response.modes, response.config_options);
                    thread.status = ThreadStatus::Idle;
                }
                Err(error) => fail_session(thread, &error),
            });
            future::ready(Ok(()))
        })
}

/// Send the user's message; the turn ends when the agent answers the request.
fn prompt(
    connection: &ConnectionTo<Agent>,
    shared: Arc<Shared>,
    thread: ThreadId,
    session_id: String,
    blocks: Vec<acp::ContentBlock>,
) -> agent_client_protocol::Result<()> {
    connection
        .send_request(acp::PromptRequest::new(session_id, blocks))
        .on_receiving_result(move |result| {
            let result = result
                .map(|response| StopReason::from_acp(response.stop_reason))
                .map_err(|error| thread_error(&error));
            update_thread(&shared, thread, |thread| thread.finish_turn(result));
            future::ready(Ok(()))
        })
}

fn authenticate(
    connection: &ConnectionTo<Agent>,
    shared: Arc<Shared>,
    method_id: String,
) -> agent_client_protocol::Result<()> {
    connection
        .send_request(acp::AuthenticateRequest::new(method_id))
        .on_receiving_result(move |result| {
            shared.update(|state| {
                state.auth = match result {
                    Ok(_) => AuthStatus::SignedIn,
                    Err(error) => AuthStatus::Failed(error.message),
                };
            });
            future::ready(Ok(()))
        })
}

/// Ask for the agent's earlier sessions, in `cwd` when given.
fn list_sessions(
    connection: &ConnectionTo<Agent>,
    shared: Arc<Shared>,
    cwd: Option<PathBuf>,
) -> agent_client_protocol::Result<()> {
    connection
        .send_request(acp::ListSessionsRequest::new().cwd(cwd))
        .on_receiving_result(move |result| {
            match result {
                Ok(response) => shared.update(|state| {
                    state.sessions = response
                        .sessions
                        .into_iter()
                        .map(|session| SessionSummary {
                            session_id: session.session_id.to_string(),
                            cwd: session.cwd,
                            title: session.title,
                            updated_at: session.updated_at,
                        })
                        .collect();
                }),
                Err(error) => warn!(%error, "the agent could not list its sessions"),
            }
            future::ready(Ok(()))
        })
}

fn set_mode(
    connection: &ConnectionTo<Agent>,
    shared: Arc<Shared>,
    thread: ThreadId,
    session_id: String,
    mode_id: String,
) -> agent_client_protocol::Result<()> {
    connection
        .send_request(acp::SetSessionModeRequest::new(session_id, mode_id.clone()))
        .on_receiving_result(move |result| {
            update_thread(&shared, thread, |thread| match result {
                Ok(_) => {
                    thread.error = None;
                    if let Some(modes) = &mut thread.modes {
                        modes.current = mode_id;
                    }
                }
                Err(error) => fail_setting(thread, &error, "session mode"),
            });
            future::ready(Ok(()))
        })
}

fn set_config_option(
    connection: &ConnectionTo<Agent>,
    shared: Arc<Shared>,
    thread: ThreadId,
    session_id: String,
    config_id: String,
    value: String,
) -> agent_client_protocol::Result<()> {
    let value = acp::SessionConfigOptionValue::value_id(value);
    connection
        .send_request(acp::SetSessionConfigOptionRequest::new(
            session_id, config_id, value,
        ))
        .on_receiving_result(move |result| {
            update_thread(&shared, thread, |thread| match result {
                Ok(response) => {
                    thread.error = None;
                    thread.config_options = ConfigOption::list_from_acp(response.config_options);
                }
                Err(error) => fail_setting(thread, &error, "a session config option"),
            });
            future::ready(Ok(()))
        })
}

/// Apply `change` to `thread`, unless it was closed while its request was out.
fn update_thread(shared: &Shared, thread: ThreadId, change: impl FnOnce(&mut AgentThread)) {
    shared.update(|state| {
        if let Some(thread) = state.thread_mut(thread) {
            change(thread);
        }
    });
}

/// A session could not be created or loaded: the thread cannot take prompts.
fn fail_session(thread: &mut AgentThread, error: &agent_client_protocol::Error) {
    thread.status = ThreadStatus::Unavailable;
    thread.error = Some(thread_error(error));
}

/// The agent refused to change `setting`: the thread keeps working and shows why.
fn fail_setting(thread: &mut AgentThread, error: &agent_client_protocol::Error, setting: &str) {
    warn!(%error, "the agent could not change {setting}");
    thread.error = Some(thread_error(error));
}

fn apply_notification(shared: &Shared, notification: acp::SessionNotification) {
    let session_id = notification.session_id.to_string();
    shared.update(|state| match state.thread_by_session_mut(&session_id) {
        Some(thread) => thread.apply_update(notification.update),
        None => warn!(session_id, "an update for a session no thread has"),
    });
}

/// Answer one of the agent's permission requests: with the option the user picked, or as
/// cancelled.
pub(crate) fn respond_permission(responder: PermissionResponder, option_id: Option<String>) {
    let outcome = match option_id {
        Some(option_id) => {
            acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(option_id))
        }
        None => acp::RequestPermissionOutcome::Cancelled,
    };
    if let Err(error) = responder.respond(acp::RequestPermissionResponse::new(outcome)) {
        warn!(%error, "could not answer the agent's permission request");
    }
}

fn thread_error(error: &agent_client_protocol::Error) -> ThreadError {
    if error.code == ErrorCode::AUTH_REQUIRED {
        ThreadError::AuthRequired
    } else if agent_client_protocol::is_incoming_transport_closed(error)
        || agent_client_protocol::is_connection_terminated(error)
    {
        ThreadError::Disconnected
    } else {
        ThreadError::Agent(error.message.clone())
    }
}
