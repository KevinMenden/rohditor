//! Unit tests of the thread model, without a connection.
#![allow(clippy::unwrap_used)]

use super::*;

fn thread() -> AgentThread {
    AgentThread::new(ThreadId(1), PathBuf::from("/photos"), ThreadStatus::Idle)
}

fn text(text: &str) -> acp::ContentChunk {
    acp::ContentChunk::new(acp::ContentBlock::Text(acp::TextContent::new(text)))
}

#[test]
fn chunks_join_by_kind_and_a_tool_call_starts_a_new_agent_message() {
    let mut thread = thread();
    thread.push_user_message(vec![Content::Text("hi".into())]);
    thread.apply_update(acp::SessionUpdate::AgentThoughtChunk(text("a")));
    thread.apply_update(acp::SessionUpdate::AgentThoughtChunk(text("b")));
    thread.apply_update(acp::SessionUpdate::AgentMessageChunk(text("c")));
    thread.apply_update(acp::SessionUpdate::AgentMessageChunk(text("d")));
    thread.apply_update(acp::SessionUpdate::ToolCall(acp::ToolCall::new(
        "1",
        "get_edits",
    )));
    thread.apply_update(acp::SessionUpdate::AgentMessageChunk(text("e")));
    let chunks: Vec<_> = thread
        .entries
        .iter()
        .filter_map(|entry| match entry {
            ThreadEntry::Agent(message) => Some(message.chunks.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        chunks,
        vec![
            vec![
                AgentChunk::Thought(Content::Text("ab".into())),
                AgentChunk::Message(Content::Text("cd".into())),
            ],
            vec![AgentChunk::Message(Content::Text("e".into()))],
        ]
    );
}

#[test]
fn an_update_for_an_unknown_tool_call_creates_it() {
    let mut thread = thread();
    thread.apply_update(acp::SessionUpdate::ToolCallUpdate(
        acp::ToolCallUpdate::new(
            "7",
            acp::ToolCallUpdateFields::new()
                .title("render_preview")
                .status(acp::ToolCallStatus::InProgress),
        ),
    ));
    let [ThreadEntry::ToolCall(call)] = thread.entries.as_slice() else {
        panic!("expected one tool call");
    };
    assert_eq!(
        (call.id.as_str(), call.title.as_str()),
        ("7", "render_preview")
    );
    assert_eq!(call.status, ToolCallStatus::InProgress);
}

#[test]
fn a_repeated_tool_call_keeps_its_permission_request_and_a_canceled_call_stays_canceled() {
    let mut thread = thread();
    thread.push_user_message(Vec::new());
    thread.apply_update(acp::SessionUpdate::ToolCall(acp::ToolCall::new(
        "1", "export",
    )));
    let options = vec![acp::PermissionOption::new(
        "ok",
        "Allow",
        acp::PermissionOptionKind::AllowOnce,
    )];
    thread.request_permission(
        PermissionId(9),
        acp::ToolCallUpdate::new("1", acp::ToolCallUpdateFields::new()),
        options,
    );
    // The agent announces the same call again with a new title.
    thread.apply_update(acp::SessionUpdate::ToolCall(acp::ToolCall::new(
        "1",
        "export 3 photos",
    )));
    assert_eq!(thread.pending_permissions().count(), 1);

    assert_eq!(thread.cancel_turn(), vec![PermissionId(9)]);
    assert!(!thread.answer_permission(PermissionId(9), "ok"));
    thread.apply_update(acp::SessionUpdate::ToolCallUpdate(
        acp::ToolCallUpdate::new(
            "1",
            acp::ToolCallUpdateFields::new().status(acp::ToolCallStatus::Completed),
        ),
    ));
    let ThreadEntry::ToolCall(call) = &thread.entries[1] else {
        panic!("expected the tool call");
    };
    assert_eq!(call.title, "export 3 photos");
    assert_eq!(call.status, ToolCallStatus::Canceled);
    assert_eq!(
        call.permission.as_ref().unwrap().answer,
        Some(PermissionAnswer::Cancelled)
    );
}

#[test]
fn a_repeated_tool_call_preserves_existing_details_and_finished_status() {
    let mut thread = thread();
    thread.apply_update(acp::SessionUpdate::ToolCall(
        acp::ToolCall::new("1", "set_parameters")
            .kind(acp::ToolKind::Edit)
            .status(acp::ToolCallStatus::Completed)
            .raw_input(serde_json::json!({"light.exposure": 1.0}))
            .raw_output(serde_json::json!({"changed": true}))
            .content(vec![acp::ToolCallContent::Content(acp::Content::new(
                acp::ContentBlock::Text(acp::TextContent::new("Done")),
            ))]),
    ));
    // A repeated ToolCall with defaults must not wipe input, output, content, kind or status.
    thread.apply_update(acp::SessionUpdate::ToolCall(acp::ToolCall::new(
        "1",
        "Set exposure",
    )));
    let [ThreadEntry::ToolCall(call)] = thread.entries.as_slice() else {
        panic!("expected one tool call");
    };
    assert_eq!(call.title, "Set exposure");
    assert_eq!(call.kind, ToolKind::Edit);
    assert_eq!(call.status, ToolCallStatus::Completed);
    assert_eq!(
        call.raw_input,
        Some(serde_json::json!({"light.exposure": 1.0}))
    );
    assert_eq!(call.raw_output, Some(serde_json::json!({"changed": true})));
    assert_eq!(call.content, vec![Content::Text("Done".into())]);
}

#[test]
fn a_new_plan_replaces_the_old_one_and_the_title_can_be_cleared() {
    let mut thread = thread();
    let entry = |content: &str| {
        acp::PlanEntry::new(
            content,
            acp::PlanEntryPriority::Low,
            acp::PlanEntryStatus::Pending,
        )
    };
    thread.apply_update(acp::SessionUpdate::Plan(acp::Plan::new(vec![
        entry("a"),
        entry("b"),
    ])));
    thread.apply_update(acp::SessionUpdate::Plan(acp::Plan::new(vec![entry("c")])));
    assert_eq!(
        thread.plan,
        vec![PlanEntry {
            content: "c".into(),
            priority: PlanPriority::Low,
            status: PlanStatus::Pending
        }]
    );

    thread.apply_update(acp::SessionUpdate::SessionInfoUpdate(
        acp::SessionInfoUpdate::new().title("Sunset"),
    ));
    assert_eq!(thread.title.as_deref(), Some("Sunset"));
    // An update without a title leaves it; an explicit null clears it.
    thread.apply_update(acp::SessionUpdate::SessionInfoUpdate(
        acp::SessionInfoUpdate::new(),
    ));
    assert_eq!(thread.title.as_deref(), Some("Sunset"));
    let cleared: acp::SessionInfoUpdate =
        serde_json::from_value(serde_json::json!({ "title": null })).unwrap();
    thread.apply_update(acp::SessionUpdate::SessionInfoUpdate(cleared));
    assert_eq!(thread.title, None);
}

#[test]
fn a_failed_turn_keeps_the_error_and_returns_to_idle() {
    let mut thread = thread();
    thread.push_user_message(Vec::new());
    assert_eq!(thread.status, ThreadStatus::Generating);
    thread.finish_turn(Err(ThreadError::Agent("model overloaded".into())));
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_eq!(
        thread.error,
        Some(ThreadError::Agent("model overloaded".into()))
    );
    thread.push_user_message(Vec::new());
    assert_eq!(thread.error, None);
}

#[test]
fn mode_and_config_option_updates_preserve_and_filter_values() {
    let mut thread = thread();
    let modes = acp::SessionModeState::new(
        "ask",
        vec![
            acp::SessionMode::new("ask", "Ask"),
            acp::SessionMode::new("plan", "Plan"),
        ],
    );
    let grouped = acp::SessionConfigSelectOptions::Grouped(vec![
        acp::SessionConfigSelectGroup::new(
            "fast",
            "Fast",
            vec![acp::SessionConfigSelectOption::new("haiku", "Haiku")],
        ),
        acp::SessionConfigSelectGroup::new(
            "capable",
            "Capable",
            vec![acp::SessionConfigSelectOption::new("opus", "Opus")],
        ),
    ]);
    let options = vec![
        acp::SessionConfigOption::select("model", "Model", "opus", grouped)
            .category(acp::SessionConfigOptionCategory::Model),
        acp::SessionConfigOption::boolean("verbose", "Verbose", true),
    ];

    thread.set_session_options(Some(modes), Some(options));
    assert_eq!(thread.modes.as_ref().unwrap().current_name(), "Ask");
    assert_eq!(thread.config_options.len(), 1);
    let model = &thread.config_options[0];
    assert_eq!(model.id, "model");
    assert_eq!(model.current_name(), "Opus");
    assert_eq!(model.choices.len(), 2);
    assert_eq!(model.choices[0].group.as_deref(), Some("Fast"));
    assert_eq!(model.choices[1].group.as_deref(), Some("Capable"));

    // Omitted fields in a subsequent response keep existing values.
    thread.set_session_options(None, None);
    assert_eq!(thread.modes.as_ref().unwrap().current, "ask");
    assert_eq!(thread.config_options.len(), 1);

    // Server-pushed updates change current mode and replace config options.
    thread.apply_update(acp::SessionUpdate::CurrentModeUpdate(
        acp::CurrentModeUpdate::new("plan"),
    ));
    assert_eq!(thread.modes.as_ref().unwrap().current_name(), "Plan");
    thread.apply_update(acp::SessionUpdate::ConfigOptionUpdate(
        acp::ConfigOptionUpdate::new(vec![
            acp::SessionConfigOption::boolean("flag", "Flag", false),
            acp::SessionConfigOption::select(
                "effort",
                "Effort",
                "high",
                vec![
                    acp::SessionConfigSelectOption::new("low", "Low"),
                    acp::SessionConfigSelectOption::new("high", "High"),
                ],
            )
            .category(acp::SessionConfigOptionCategory::ThoughtLevel),
        ]),
    ));
    assert_eq!(thread.config_options.len(), 1);
    assert_eq!(thread.config_options[0].id, "effort");
    assert_eq!(
        thread.config_options[0].category,
        Some(crate::ConfigCategory::ThoughtLevel)
    );
}
