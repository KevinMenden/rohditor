//! Headless tests of [`AgentConnection`] against a fake ACP agent that runs in-process.
//!
//! The fake agent answers `initialize`, `session/new`, `session/load` and `session/list`, and
//! plays a scripted turn for each prompt: reasoning, a plan, streamed text, and a tool call
//! that asks for permission before it completes.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{ConnectionTo, schema as acp};
use agent_client_protocol::{Agent, Channel, Client};

use crate::{
    AgentChunk, AgentCommand, AgentConnection, AgentState, AuthStatus, Content, McpServerCommand,
    PermissionAnswer, PermissionKind, PlanStatus, RequestError, SessionSettings, StopReason,
    ThreadEntry, ThreadError, ThreadId, ThreadStatus, ToolCallStatus,
};

const WAIT: Duration = Duration::from_secs(10);
const FAKE_SESSION: &str = "fake-session-1";
const NEEDS_LOGIN: &str = "/needs-login";

/// What the fake agent received.
#[derive(Default)]
struct Received {
    initialize: Option<acp::InitializeRequest>,
    new_sessions: Vec<acp::NewSessionRequest>,
    prompts: Vec<String>,
    cancels: Vec<String>,
}

type Log = Arc<Mutex<Received>>;

/// Start the fake agent on its own thread, and connect a client to it.
fn connect(settings: SessionSettings) -> (AgentConnection, std_mpsc::Receiver<()>, Log) {
    let (client_end, agent_end) = Channel::duplex();
    let log = Log::default();
    std::thread::spawn({
        let log = Arc::clone(&log);
        move || futures::executor::block_on(run_fake_agent(agent_end, log))
    });
    let (wake_tx, wake_rx) = std_mpsc::channel();
    let wake = Arc::new(move || {
        let _ = wake_tx.send(());
    });
    let connection = AgentConnection::start(client_end, settings, wake).unwrap();
    (connection, wake_rx, log)
}

/// Wait until `ready` holds for the connection's state, failing the test after [`WAIT`].
fn wait_for<R>(
    connection: &AgentConnection,
    wakes: &std_mpsc::Receiver<()>,
    mut ready: impl FnMut(&AgentState) -> Option<R>,
) -> R {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        if let Some(result) = connection.read(&mut ready) {
            return result;
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            wakes.recv_timeout(left).is_ok(),
            "timed out; state: {:#?}",
            connection.read(Clone::clone)
        );
    }
}

fn wait_for_status(
    connection: &AgentConnection,
    wakes: &std_mpsc::Receiver<()>,
    thread: ThreadId,
    status: ThreadStatus,
) {
    wait_for(connection, wakes, |state| {
        (state.thread(thread)?.status == status).then_some(())
    });
}

fn settings() -> SessionSettings {
    SessionSettings {
        mcp_servers: vec![McpServerCommand {
            name: "rohditor".into(),
            command: AgentCommand::new("/usr/bin/rohditor-cli", &["mcp"]),
        }],
        system_prompt: Some("Edit photos with Rohditor.".into()),
    }
}

fn cwd() -> PathBuf {
    PathBuf::from("/photos")
}

#[test]
fn a_prompt_streams_a_reply_a_plan_and_a_tool_call_that_asks_for_permission() {
    let (connection, wakes, log) = connect(settings());
    let thread = connection.new_thread(cwd());
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);
    connection.prompt(thread, "make it warmer").unwrap();
    // A second message while the agent works is refused.
    assert_eq!(
        connection.prompt(thread, "again"),
        Err(RequestError::ThreadBusy)
    );

    let (permission, allow) = wait_for(&connection, &wakes, |state| {
        let (call, request) = state.thread(thread)?.pending_permissions().next()?;
        assert_eq!(call.title, "set_parameters");
        assert_eq!(
            call.raw_input,
            Some(serde_json::json!({ "temperature": { "add": 400 } }))
        );
        let allow = request
            .options
            .iter()
            .find(|option| option.kind == PermissionKind::AllowOnce)?;
        Some((request.id, allow.id.clone()))
    });
    assert_eq!(
        connection.answer_permission(permission, "not-an-option"),
        Err(RequestError::InvalidAnswer)
    );
    connection.answer_permission(permission, &allow).unwrap();
    assert_eq!(
        connection.answer_permission(permission, &allow),
        Err(RequestError::InvalidAnswer),
        "a request is answered once"
    );
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);

    let state = connection.read(Clone::clone);
    let thread = state.thread(thread).unwrap();
    assert_eq!(thread.session_id.as_deref(), Some(FAKE_SESSION));
    assert_eq!(thread.stop_reason, Some(StopReason::EndTurn));
    assert_eq!(thread.title.as_deref(), Some("Warmer photo"));
    assert_eq!(thread.plan.len(), 2);
    assert_eq!(thread.plan[0].status, PlanStatus::Completed);
    let [
        ThreadEntry::User(user),
        ThreadEntry::Agent(before),
        ThreadEntry::ToolCall(call),
        ThreadEntry::Agent(after),
    ] = thread.entries.as_slice()
    else {
        panic!("unexpected entries: {:#?}", thread.entries);
    };
    assert_eq!(user.content, vec![Content::Text("make it warmer".into())]);
    // Streamed chunks of the same kind join into one.
    assert_eq!(
        before.chunks,
        vec![
            AgentChunk::Thought(Content::Text("The photo looks cool.".into())),
            AgentChunk::Message(Content::Text("I'll warm it up.".into())),
        ]
    );
    assert_eq!(call.status, ToolCallStatus::Completed);
    assert_eq!(call.content, vec![Content::Text("Temperature +400".into())]);
    assert_eq!(
        call.permission.as_ref().unwrap().answer,
        Some(PermissionAnswer::Selected(allow))
    );
    assert_eq!(
        after.chunks,
        vec![AgentChunk::Message(Content::Text("Done.".into()))]
    );

    let log = log.lock().unwrap();
    assert_eq!(log.prompts, ["make it warmer"]);
}

#[test]
fn the_agent_gets_the_mcp_server_and_system_prompt_but_no_files_or_terminal() {
    let (connection, wakes, log) = connect(settings());
    let thread = connection.new_thread(cwd());
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);

    let state = connection.read(Clone::clone);
    assert_eq!(
        state.agent.as_ref().map(|agent| agent.name.as_str()),
        Some("fake-agent")
    );
    assert!(state.features.load_session && state.features.system_prompt);
    assert!(state.features.list_sessions && !state.features.images);

    let log = log.lock().unwrap();
    let initialize = log.initialize.as_ref().unwrap();
    let capabilities = &initialize.client_capabilities;
    assert!(!capabilities.fs.read_text_file && !capabilities.fs.write_text_file);
    assert!(!capabilities.terminal);
    let [session] = log.new_sessions.as_slice() else {
        panic!("expected one session/new");
    };
    assert_eq!(session.cwd, cwd());
    let [acp::McpServer::Stdio(server)] = session.mcp_servers.as_slice() else {
        panic!("expected one stdio MCP server: {:?}", session.mcp_servers);
    };
    assert_eq!(server.name, "rohditor");
    assert_eq!(server.command, Path::new("/usr/bin/rohditor-cli"));
    assert_eq!(server.args, ["mcp"]);
    let prompt = session.system_prompt.as_ref().unwrap();
    assert_eq!(prompt.mode, acp::SystemPromptMode::Append);
    assert_eq!(
        prompt.content,
        [acp::ContentBlock::Text(acp::TextContent::new(
            "Edit photos with Rohditor."
        ))]
    );
}

#[test]
fn cancelling_answers_the_waiting_permission_request_and_stops_the_turn() {
    let (connection, wakes, log) = connect(settings());
    let thread = connection.new_thread(cwd());
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);
    connection.prompt(thread, "make it warmer").unwrap();
    let permission = wait_for(&connection, &wakes, |state| {
        Some(state.thread(thread)?.pending_permissions().next()?.1.id)
    });

    connection.cancel(thread).unwrap();
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);
    let state = connection.read(Clone::clone);
    let thread = state.thread(thread).unwrap();
    assert_eq!(thread.stop_reason, Some(StopReason::Cancelled));
    let call = thread
        .entries
        .iter()
        .find_map(|entry| match entry {
            ThreadEntry::ToolCall(call) => Some(call),
            _ => None,
        })
        .unwrap();
    assert_eq!(call.status, ToolCallStatus::Canceled);
    let request = call.permission.as_ref().unwrap();
    assert_eq!(request.id, permission);
    assert_eq!(request.answer, Some(PermissionAnswer::Cancelled));
    assert_eq!(log.lock().unwrap().cancels, [FAKE_SESSION]);
}

#[test]
fn a_loaded_thread_replays_the_session_and_takes_new_prompts() {
    let (connection, wakes, _log) = connect(settings());
    // Resuming needs the agent's capabilities, which arrive with `initialize`.
    wait_for(&connection, &wakes, |state| {
        state.features.load_session.then_some(())
    });
    connection.list_sessions(None).unwrap();
    let session_id = wait_for(&connection, &wakes, |state| {
        let session = state.sessions.first()?;
        assert_eq!(session.title.as_deref(), Some("Earlier edit"));
        Some(session.session_id.clone())
    });

    let thread = connection.load_thread(session_id, cwd()).unwrap();
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);
    let entries = connection.read(|state| state.thread(thread).unwrap().entries.clone());
    let [ThreadEntry::User(user), ThreadEntry::Agent(agent)] = entries.as_slice() else {
        panic!("unexpected entries: {entries:#?}");
    };
    assert_eq!(user.content, vec![Content::Text("lift the shadows".into())]);
    assert_eq!(
        agent.chunks,
        vec![AgentChunk::Message(Content::Text("Lifted.".into()))]
    );

    connection.prompt(thread, "make it warmer").unwrap();
    let permission = wait_for(&connection, &wakes, |state| {
        Some(state.thread(thread)?.pending_permissions().next()?.1.id)
    });
    connection.answer_permission(permission, "reject").unwrap();
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);
    let status = connection.read(|state| {
        state
            .thread(thread)
            .unwrap()
            .entries
            .iter()
            .find_map(|entry| match entry {
                ThreadEntry::ToolCall(call) => Some(call.status),
                _ => None,
            })
    });
    assert_eq!(status, Some(ToolCallStatus::Failed));
}

#[test]
fn a_session_that_needs_sign_in_reports_it() {
    let (connection, wakes, _log) = connect(settings());
    let thread = connection.new_thread(PathBuf::from(NEEDS_LOGIN));
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Unavailable);
    let (error, methods) = connection.read(|state| {
        (
            state.thread(thread).unwrap().error.clone(),
            state.auth_methods.clone(),
        )
    });
    assert_eq!(error, Some(ThreadError::AuthRequired));
    assert_eq!(methods.len(), 1);
    assert_eq!(methods[0].id, "fake-login");
    assert_eq!(
        connection.prompt(thread, "hello"),
        Err(RequestError::ThreadBusy)
    );

    connection.authenticate("wrong-login").unwrap();
    let refused = wait_for(&connection, &wakes, |state| match &state.auth {
        AuthStatus::Failed(message) => Some(message.clone()),
        _ => None,
    });
    assert_eq!(refused, "unknown sign-in method");
    connection.authenticate("fake-login").unwrap();
    wait_for(&connection, &wakes, |state| {
        (state.auth == AuthStatus::SignedIn).then_some(())
    });
}

#[test]
fn threads_become_unavailable_when_the_agent_goes_away() {
    let (client_end, agent_end) = Channel::duplex();
    let (wake_tx, wakes) = std_mpsc::channel();
    let wake = Arc::new(move || {
        let _ = wake_tx.send(());
    });
    let connection = AgentConnection::start(client_end, settings(), wake).unwrap();
    let thread = connection.new_thread(cwd());
    // The agent's end closes before it answers anything.
    drop(agent_end);
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Unavailable);
    let error = connection.read(|state| state.thread(thread).unwrap().error.clone());
    assert_eq!(error, Some(ThreadError::Disconnected));
    assert!(matches!(
        connection.read(|state| state.status.clone()),
        crate::ConnectionStatus::Closed(_)
    ));
}

// The fake agent.

async fn run_fake_agent(channel: Channel, log: Log) -> agent_client_protocol::Result<()> {
    Agent
        .v1()
        .name("fake-agent")
        .on_receive_request(
            {
                let log = Arc::clone(&log);
                async move |request: acp::InitializeRequest, responder, _connection| {
                    log.lock().unwrap().initialize = Some(request);
                    responder.respond(initialize_response())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let log = Arc::clone(&log);
                async move |request: acp::NewSessionRequest, responder, _connection| {
                    let needs_login = request.cwd == Path::new(NEEDS_LOGIN);
                    log.lock().unwrap().new_sessions.push(request);
                    if needs_login {
                        return responder
                            .respond_with_error(agent_client_protocol::Error::auth_required());
                    }
                    responder.respond(acp::NewSessionResponse::new(FAKE_SESSION))
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: acp::AuthenticateRequest, responder, _connection| {
                if request.method_id.to_string() == "fake-login" {
                    responder.respond(acp::AuthenticateResponse::new())
                } else {
                    responder.respond_with_error(agent_client_protocol::Error::new(
                        agent_client_protocol::ErrorCode::INVALID_PARAMS,
                        "unknown sign-in method",
                    ))
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: acp::ListSessionsRequest, responder, _connection| {
                drop(request);
                responder.respond(acp::ListSessionsResponse::new(vec![
                    acp::SessionInfo::new("earlier-session", "/photos").title("Earlier edit"),
                ]))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: acp::LoadSessionRequest,
                        responder,
                        connection: ConnectionTo<Client>| {
                let session = request.session_id;
                let user = acp::ContentBlock::Text(acp::TextContent::new("lift the shadows"));
                let agent = acp::ContentBlock::Text(acp::TextContent::new("Lifted."));
                connection.send_notification(acp::SessionNotification::new(
                    session.clone(),
                    acp::SessionUpdate::UserMessageChunk(acp::ContentChunk::new(user)),
                ))?;
                connection.send_notification(acp::SessionNotification::new(
                    session,
                    acp::SessionUpdate::AgentMessageChunk(acp::ContentChunk::new(agent)),
                ))?;
                responder.respond(acp::LoadSessionResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let log = Arc::clone(&log);
                async move |request: acp::PromptRequest,
                            responder,
                            connection: ConnectionTo<Client>| {
                    let text = request
                        .prompt
                        .iter()
                        .filter_map(|block| match block {
                            acp::ContentBlock::Text(text) => Some(text.text.clone()),
                            _ => None,
                        })
                        .collect::<String>();
                    log.lock().unwrap().prompts.push(text);
                    // The turn waits for the client's permission answer, so it runs outside
                    // the dispatch loop.
                    connection.spawn({
                        let connection = connection.clone();
                        async move {
                            let stop = play_turn(&connection, request.session_id).await?;
                            responder.respond(acp::PromptResponse::new(stop))
                        }
                    })
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            {
                let log = Arc::clone(&log);
                async move |notification: acp::CancelNotification, _connection| {
                    log.lock()
                        .unwrap()
                        .cancels
                        .push(notification.session_id.to_string());
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_to(channel)
        .await
}

fn initialize_response() -> acp::InitializeResponse {
    acp::InitializeResponse::new(ProtocolVersion::V1)
        .agent_capabilities(
            acp::AgentCapabilities::new()
                .load_session(true)
                .session_capabilities(
                    acp::SessionCapabilities::new()
                        .list(acp::SessionListCapabilities::new())
                        .system_prompt(acp::SessionSystemPromptCapabilities::new()),
                ),
        )
        .auth_methods(vec![acp::AuthMethod::Agent(acp::AuthMethodAgent::new(
            "fake-login",
            "Log in",
        ))])
        .agent_info(acp::Implementation::new("fake-agent", "1.0"))
}

/// One scripted turn: think, plan, reply, call a tool after asking for permission, reply.
async fn play_turn(
    connection: &ConnectionTo<Client>,
    session: acp::SessionId,
) -> agent_client_protocol::Result<acp::StopReason> {
    let send = |update: acp::SessionUpdate| {
        connection.send_notification(acp::SessionNotification::new(session.clone(), update))
    };
    let text =
        |text: &str| acp::ContentChunk::new(acp::ContentBlock::Text(acp::TextContent::new(text)));
    send(acp::SessionUpdate::AgentThoughtChunk(text(
        "The photo looks cool.",
    )))?;
    send(acp::SessionUpdate::Plan(acp::Plan::new(vec![
        acp::PlanEntry::new(
            "Look at the photo",
            acp::PlanEntryPriority::Medium,
            acp::PlanEntryStatus::Completed,
        ),
        acp::PlanEntry::new(
            "Raise the temperature",
            acp::PlanEntryPriority::High,
            acp::PlanEntryStatus::InProgress,
        ),
    ])))?;
    send(acp::SessionUpdate::AgentMessageChunk(text("I'll warm ")))?;
    send(acp::SessionUpdate::AgentMessageChunk(text("it up.")))?;
    send(acp::SessionUpdate::SessionInfoUpdate(
        acp::SessionInfoUpdate::new().title("Warmer photo"),
    ))?;
    send(acp::SessionUpdate::ToolCall(
        acp::ToolCall::new("call-1", "set_parameters")
            .kind(acp::ToolKind::Edit)
            .raw_input(serde_json::json!({ "temperature": { "add": 400 } })),
    ))?;

    let options = vec![
        acp::PermissionOption::new("allow", "Allow", acp::PermissionOptionKind::AllowOnce),
        acp::PermissionOption::new("reject", "Reject", acp::PermissionOptionKind::RejectOnce),
    ];
    let answer = connection
        .send_request(acp::RequestPermissionRequest::new(
            session.clone(),
            acp::ToolCallUpdate::new("call-1", acp::ToolCallUpdateFields::new()),
            options,
        ))
        .block_task()
        .await?;
    let status = match answer.outcome {
        acp::RequestPermissionOutcome::Selected(selected)
            if selected.option_id.to_string() == "allow" =>
        {
            acp::ToolCallStatus::Completed
        }
        acp::RequestPermissionOutcome::Selected(_) => acp::ToolCallStatus::Failed,
        _ => return Ok(acp::StopReason::Cancelled),
    };
    let result = acp::ToolCallContent::Content(acp::Content::new(acp::ContentBlock::Text(
        acp::TextContent::new("Temperature +400"),
    )));
    send(acp::SessionUpdate::ToolCallUpdate(
        acp::ToolCallUpdate::new(
            "call-1",
            acp::ToolCallUpdateFields::new()
                .status(status)
                .content(vec![result]),
        ),
    ))?;
    send(acp::SessionUpdate::AgentMessageChunk(text("Done.")))?;
    Ok(acp::StopReason::EndTurn)
}

#[test]
fn launching_a_missing_program_closes_the_connection() {
    let server = crate::AgentServer::custom(AgentCommand::new("/definitely/not/an/agent", &[]));
    let (wake_tx, wakes) = std_mpsc::channel();
    let wake = Arc::new(move || {
        let _ = wake_tx.send(());
    });
    let connection = AgentConnection::launch(&server, settings(), wake).unwrap();
    let thread = connection.new_thread(cwd());
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Unavailable);
    let status = connection.read(|state| state.status.clone());
    assert!(
        matches!(&status, crate::ConnectionStatus::Closed(Some(message)) if !message.is_empty()),
        "{status:?}"
    );
}
