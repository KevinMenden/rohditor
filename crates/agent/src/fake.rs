//! A fake ACP agent that runs in-process, for tests of this crate and of frontends.
//!
//! It answers `initialize`, `session/new`, `session/load` and `session/list`, and plays a
//! scripted turn for each prompt: reasoning, a plan, streamed text, and a tool call that asks for
//! permission before it completes. A session opened in [`NEEDS_LOGIN`] asks the user to sign
//! in first.
#![allow(clippy::unwrap_used)]

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{ConnectionTo, schema as acp};
use agent_client_protocol::{Agent, Channel, Client};

use crate::{AgentConnection, SessionSettings, WakeFn};

/// The session id the fake agent gives every new session.
pub(crate) const FAKE_SESSION: &str = "fake-session-1";
/// A session opened in this folder needs the user to sign in.
pub const NEEDS_LOGIN: &str = "/needs-login";

/// What the fake agent received.
#[derive(Default)]
pub(crate) struct Received {
    pub initialize: Option<acp::InitializeRequest>,
    pub new_sessions: Vec<acp::NewSessionRequest>,
    pub prompts: Vec<String>,
    pub prompt_links: Vec<Vec<(String, String)>>,
    pub cancels: Vec<String>,
    pub set_modes: Vec<(String, String)>,
    pub set_config_options: Vec<(String, String, String)>,
}

pub(crate) type Log = Arc<Mutex<Received>>;

impl AgentConnection {
    /// Connect to the fake agent, which runs on a thread of its own, instead of starting an
    /// agent's process. For frontends' tests.
    pub fn connect_fake(settings: SessionSettings, wake: WakeFn) -> io::Result<Self> {
        Self::connect_fake_logged(settings, wake, Log::default())
    }

    pub(crate) fn connect_fake_logged(
        settings: SessionSettings,
        wake: WakeFn,
        log: Log,
    ) -> io::Result<Self> {
        let (client_end, agent_end) = Channel::duplex();
        std::thread::Builder::new()
            .name("rohditor-fake-agent".to_owned())
            .spawn(move || futures::executor::block_on(run_fake_agent(agent_end, log)))?;
        Self::start(client_end, settings, wake)
    }
}

/// Serve ACP as the fake agent on `channel` until the client goes away.
pub(crate) async fn run_fake_agent(
    channel: Channel,
    log: Log,
) -> agent_client_protocol::Result<()> {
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
                    responder.respond(
                        acp::NewSessionResponse::new(FAKE_SESSION)
                            .modes(fake_modes("ask"))
                            .config_options(fake_config_options("sonnet")),
                    )
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let log = Arc::clone(&log);
                async move |request: acp::SetSessionModeRequest,
                            responder,
                            connection: ConnectionTo<Client>| {
                    let mode_id = request.mode_id.to_string();
                    log.lock()
                        .unwrap()
                        .set_modes
                        .push((request.session_id.to_string(), mode_id.clone()));
                    if !matches!(mode_id.as_str(), "ask" | "plan") {
                        return responder.respond_with_error(agent_client_protocol::Error::new(
                            agent_client_protocol::ErrorCode::INVALID_PARAMS,
                            "unknown mode",
                        ));
                    }
                    connection.send_notification(acp::SessionNotification::new(
                        request.session_id,
                        acp::SessionUpdate::CurrentModeUpdate(acp::CurrentModeUpdate::new(
                            request.mode_id,
                        )),
                    ))?;
                    responder.respond(acp::SetSessionModeResponse::new())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let log = Arc::clone(&log);
                async move |request: acp::SetSessionConfigOptionRequest, responder, _connection| {
                    let config_id = request.config_id.to_string();
                    let value = request
                        .value
                        .as_value_id()
                        .map(ToString::to_string)
                        .unwrap_or_default();
                    log.lock().unwrap().set_config_options.push((
                        request.session_id.to_string(),
                        config_id.clone(),
                        value.clone(),
                    ));
                    if config_id != "model" || !matches!(value.as_str(), "sonnet" | "opus") {
                        return responder.respond_with_error(agent_client_protocol::Error::new(
                            agent_client_protocol::ErrorCode::INVALID_PARAMS,
                            "unknown config option or value",
                        ));
                    }
                    responder.respond(acp::SetSessionConfigOptionResponse::new(
                        fake_config_options(&value),
                    ))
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
                responder.respond(
                    acp::LoadSessionResponse::new()
                        .modes(fake_modes("ask"))
                        .config_options(fake_config_options("sonnet")),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            {
                let log = Arc::clone(&log);
                async move |request: acp::PromptRequest,
                            responder,
                            connection: ConnectionTo<Client>| {
                    let mut text = String::new();
                    let mut links = Vec::new();
                    for block in &request.prompt {
                        match block {
                            acp::ContentBlock::Text(chunk) => text.push_str(&chunk.text),
                            acp::ContentBlock::ResourceLink(link) => {
                                links.push((link.name.clone(), link.uri.clone()));
                            }
                            _ => {}
                        }
                    }
                    let mut received = log.lock().unwrap();
                    received.prompts.push(text);
                    received.prompt_links.push(links);
                    drop(received);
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

fn fake_modes(current: &str) -> acp::SessionModeState {
    acp::SessionModeState::new(
        current.to_owned(),
        vec![
            acp::SessionMode::new("ask", "Ask"),
            acp::SessionMode::new("plan", "Plan"),
        ],
    )
}

fn fake_config_options(current_model: &str) -> Vec<acp::SessionConfigOption> {
    vec![
        acp::SessionConfigOption::select(
            "model",
            "Model",
            current_model.to_owned(),
            vec![
                acp::SessionConfigSelectOption::new("sonnet", "Sonnet"),
                acp::SessionConfigSelectOption::new("opus", "Opus"),
            ],
        )
        .category(acp::SessionConfigOptionCategory::Model),
    ]
}

/// One scripted turn: think, plan, reply, call a tool after asking for permission, call another,
/// reply.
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
    send(acp::SessionUpdate::ToolCall(
        acp::ToolCall::new("call-2", "render_preview")
            .kind(acp::ToolKind::Read)
            .status(acp::ToolCallStatus::Completed),
    ))?;
    send(acp::SessionUpdate::AgentMessageChunk(text("Done.")))?;
    Ok(acp::StopReason::EndTurn)
}
