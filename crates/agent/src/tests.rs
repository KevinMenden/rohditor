//! Headless tests of [`AgentConnection`] against the fake ACP agent of [`crate::fake`], which
//! runs in-process.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use agent_client_protocol::Channel;
use agent_client_protocol::v1::schema as acp;

use crate::fake::{FAKE_SESSION, Log, NEEDS_LOGIN};

use crate::{
    AgentChunk, AgentCommand, AgentConnection, AgentState, AuthStatus, Content, McpServerCommand,
    PermissionAnswer, PermissionKind, PlanStatus, RequestError, SessionSettings, StopReason,
    ThreadEntry, ThreadError, ThreadId, ThreadStatus, ToolCallStatus,
};

const WAIT: Duration = Duration::from_secs(10);

/// Start the fake agent on its own thread, and connect a client to it.
fn connect(settings: SessionSettings) -> (AgentConnection, std_mpsc::Receiver<()>, Log) {
    let log = Log::default();
    let (wake_tx, wake_rx) = std_mpsc::channel();
    let wake = Arc::new(move || {
        let _ = wake_tx.send(());
    });
    let connection =
        AgentConnection::connect_fake_logged(settings, wake, Arc::clone(&log)).unwrap();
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
        ThreadEntry::ToolCall(preview),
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
    assert_eq!(preview.status, ToolCallStatus::Completed);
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
    // The answered permission request can end the turn before the agent reads the cancel
    // notification, and the agent's log wakes nobody, so poll it.
    let deadline = std::time::Instant::now() + WAIT;
    while log.lock().unwrap().cancels.is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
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

#[test]
fn modes_and_config_options_can_be_changed_on_new_and_loaded_threads() {
    let (connection, wakes, log) = connect(settings());
    let thread = connection.new_thread(cwd());
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);

    // Unknown thread returns UnknownThread.
    assert_eq!(
        connection.set_mode(ThreadId(999), "plan"),
        Err(RequestError::UnknownThread)
    );
    assert_eq!(
        connection.set_config_option(ThreadId(999), "model", "opus"),
        Err(RequestError::UnknownThread)
    );
    // Unknown config option id returns Unsupported.
    assert_eq!(
        connection.set_config_option(thread, "nonexistent", "x"),
        Err(RequestError::Unsupported)
    );

    let (modes, options) = connection.read(|state| {
        let t = state.thread(thread).unwrap();
        (t.modes.clone(), t.config_options.clone())
    });
    assert_eq!(modes.unwrap().current, "ask");
    assert_eq!(options[0].id, "model");
    assert_eq!(options[0].current, "sonnet");

    connection.set_mode(thread, "plan").unwrap();
    wait_for(&connection, &wakes, |state| {
        (state.thread(thread)?.modes.as_ref()?.current == "plan").then_some(())
    });

    connection
        .set_config_option(thread, "model", "opus")
        .unwrap();
    wait_for(&connection, &wakes, |state| {
        (state.thread(thread)?.config_options.first()?.current == "opus").then_some(())
    });

    let loaded = connection
        .load_thread("earlier-session".into(), cwd())
        .unwrap();
    wait_for_status(&connection, &wakes, loaded, ThreadStatus::Idle);
    let (loaded_mode, loaded_model) = connection.read(|state| {
        let t = state.thread(loaded).unwrap();
        (
            t.modes.as_ref().map(|m| m.current.clone()),
            t.config_options.first().map(|o| o.current.clone()),
        )
    });
    assert_eq!(loaded_mode.as_deref(), Some("ask"));
    assert_eq!(loaded_model.as_deref(), Some("sonnet"));

    let log = log.lock().unwrap();
    assert_eq!(
        log.set_modes,
        [(FAKE_SESSION.to_owned(), "plan".to_owned())]
    );
    assert_eq!(
        log.set_config_options,
        [(
            FAKE_SESSION.to_owned(),
            "model".to_owned(),
            "opus".to_owned()
        )]
    );
}

#[test]
fn rejected_mode_and_config_option_requests_set_thread_error() {
    let (connection, wakes, _log) = connect(settings());
    let thread = connection.new_thread(cwd());
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);

    // Rejected mode leaves current mode unchanged and sets thread.error.
    connection.set_mode(thread, "invalid-mode").unwrap();
    let error = wait_for(&connection, &wakes, |state| {
        state.thread(thread)?.error.clone()
    });
    assert_eq!(error, ThreadError::Agent("unknown mode".into()));
    let current_mode = connection.read(|state| {
        state
            .thread(thread)
            .unwrap()
            .modes
            .as_ref()
            .unwrap()
            .current
            .clone()
    });
    assert_eq!(current_mode, "ask");

    // A successful mode change clears the error.
    connection.set_mode(thread, "plan").unwrap();
    wait_for(&connection, &wakes, |state| {
        let t = state.thread(thread)?;
        (t.modes.as_ref()?.current == "plan" && t.error.is_none()).then_some(())
    });

    // Rejected config option value leaves current value unchanged and sets thread.error.
    connection
        .set_config_option(thread, "model", "invalid-model")
        .unwrap();
    let error = wait_for(&connection, &wakes, |state| {
        state.thread(thread)?.error.clone()
    });
    assert_eq!(
        error,
        ThreadError::Agent("unknown config option or value".into())
    );
    let current_model = connection.read(|state| {
        state
            .thread(thread)
            .unwrap()
            .config_options
            .first()
            .unwrap()
            .current
            .clone()
    });
    assert_eq!(current_model, "sonnet");

    // A successful config option change clears the error.
    connection
        .set_config_option(thread, "model", "opus")
        .unwrap();
    wait_for(&connection, &wakes, |state| {
        let t = state.thread(thread)?;
        (t.config_options.first()?.current == "opus" && t.error.is_none()).then_some(())
    });
}

#[test]
fn prompt_with_mentions_sends_resource_links() {
    let (connection, wakes, log) = connect(settings());
    let thread = connection.new_thread(cwd());
    wait_for_status(&connection, &wakes, thread, ThreadStatus::Idle);

    let mentions = [
        crate::Mention {
            name: "A.ARW".into(),
            path: PathBuf::from("/photos/A.ARW"),
        },
        crate::Mention {
            name: "my B #2.ARW".into(),
            path: PathBuf::from("/photos/my B #2.ARW"),
        },
    ];
    connection
        .prompt_with_mentions(thread, "Edit @A.ARW like @my B #2.ARW", &mentions)
        .unwrap();

    // Wait until the fake agent receives the prompt and records its links.
    wait_for(&connection, &wakes, |state| {
        state
            .thread(thread)?
            .pending_permissions()
            .next()
            .map(|_| ())
    });

    {
        let received = log.lock().unwrap();
        assert_eq!(received.prompts, vec!["Edit @A.ARW like @my B #2.ARW"]);
        assert_eq!(
            received.prompt_links,
            vec![vec![
                ("A.ARW".into(), "file:///photos/A.ARW".into()),
                (
                    "my B #2.ARW".into(),
                    "file:///photos/my%20B%20%232.ARW".into(),
                ),
            ]]
        );
    }

    let entries = connection.read(|state| state.thread(thread).unwrap().entries.clone());
    let ThreadEntry::User(user) = &entries[0] else {
        panic!("expected user message");
    };
    assert_eq!(
        user.content,
        vec![
            Content::Link {
                uri: "file:///photos/A.ARW".into(),
                name: "A.ARW".into(),
            },
            Content::Link {
                uri: "file:///photos/my%20B%20%232.ARW".into(),
                name: "my B #2.ARW".into(),
            },
            Content::Text("Edit @A.ARW like @my B #2.ARW".into()),
        ]
    );
}
