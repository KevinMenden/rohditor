//! Live MCP socket and undo-step tests in the desktop app.

// Used only by the socket test below, which is Unix-only.
#[cfg(unix)]
use std::sync::mpsc;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use rmcp::ServiceExt as _;
#[cfg(unix)]
use rmcp::model::CallToolRequestParams;
#[cfg(unix)]
use serde_json::json;

use rohditor_engine::tools::{CropAspect, ToolKind};

use super::*;

#[test]
#[ignore = "requires a wgpu adapter"]
fn allow_agent_edits_toggle_starts_and_stops_the_mcp_socket() {
    let mut harness = Harness::new();
    let socket = harness
        .with_session(|session, _| session.mcp_socket().map(Path::to_path_buf))
        .expect("harness configures mcp_socket");
    assert!(!socket.exists());

    harness.keys("secondary-,");
    harness.click("settings-section:Editing");
    harness.find("setting:Allow agents to edit photos");

    harness.click("toggle:allow-agent-edits");
    assert!(harness.with_session(|session, _| session.settings().allow_agent_edits()));
    let saved = std::fs::read_to_string(harness.config.join("settings.json")).unwrap_or_default();
    assert!(saved.contains("\"allow_agent_edits\": true"), "{saved}");
    assert!(socket.exists(), "MCP socket should be created when enabled");

    harness.click("toggle:allow-agent-edits");
    assert!(!harness.with_session(|session, _| session.settings().allow_agent_edits()));
    assert!(
        !socket.exists(),
        "MCP socket should be removed when disabled"
    );
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_custom_agent_is_typed_in_the_settings() {
    let mut harness = Harness::new();
    let custom = |harness: &mut Harness| {
        harness.with_session(|session, _| session.settings().custom_agent().cloned())
    };
    harness.keys("secondary-,");
    harness.click("settings-subsection:Agents");
    assert!(harness.lookup("custom-agent-problem").is_none());

    // A program that does not exist is saved, but the dialog says so.
    harness.click("custom-agent:Program");
    harness.keys("n o t - h e r e");
    harness.find("custom-agent-problem");
    harness.click("custom-agent:Arguments");
    harness.keys("- - a c p");
    // Enter starts the next variable.
    harness.click("custom-agent:Environment");
    harness.keys("a = 1 enter b = 2");
    let command = custom(&mut harness).expect("a command is saved");
    assert_eq!(command.program, "not-here");
    assert_eq!(command.args, ["--acp"]);
    assert_eq!(
        command.env,
        [("a", "1"), ("b", "2")]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into()
    );
    harness.capture("settings-custom-agent");

    // A mistake keeps the last good command.
    harness.keys("enter c");
    harness.find("custom-agent-problem");
    harness.capture("settings-custom-agent-mistake");
    assert_eq!(custom(&mut harness), Some(command));

    // The saved command fills the fields again, and no program means no custom agent.
    harness.keys("escape");
    harness.keys("secondary-,");
    harness.click("settings-subsection:Agents");
    harness.click("custom-agent:Program");
    harness.keys("x");
    let program = custom(&mut harness).map(|command| command.program);
    assert!(program.is_some_and(|program| program.len() == "not-herex".len()));
    harness.keys("secondary-a backspace");
    assert_eq!(custom(&mut harness), None);
    assert!(harness.lookup("custom-agent-problem").is_none());
}

#[cfg(unix)]
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn agent_edit_over_socket_updates_preview_and_undoes_in_one_step() {
    let Some((mut harness, photo, ..)) = opened("agent") else {
        return;
    };
    let initial_exposure = harness.exposure();

    harness.with_session(|session, cx| {
        session.change_settings(|settings| settings.set_allow_agent_edits(true), cx);
    });
    harness.draw();

    let socket = harness
        .with_session(|session, _| session.mcp_socket().map(Path::to_path_buf))
        .expect("mcp_socket");
    assert!(socket.exists());

    let (tx, rx) = mpsc::channel();
    let photo_str = photo.display().to_string();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let result = rt.block_on(async move {
            let stream = tokio::net::UnixStream::connect(&socket)
                .await
                .expect("connect to MCP socket");
            let client = ().serve(stream).await.expect("MCP handshake");
            let args = json!({
                "paths": [photo_str],
                "parameters": { "light.exposure": 1.25 }
            });
            let serde_json::Value::Object(map) = args else {
                unreachable!();
            };
            let request = CallToolRequestParams::new("set_parameters").with_arguments(map);
            let response = client.call_tool(request).await.expect("set_parameters");
            drop(client);
            response
        });
        let _ = tx.send(result);
    });

    // Pump GPUI's executor so AgentBridge services the background MCP request.
    let deadline = Instant::now() + Duration::from_secs(15);
    let response = loop {
        harness.cx.run_until_parked();
        if let Ok(res) = rx.try_recv() {
            break res;
        }
        assert!(Instant::now() < deadline, "timed out waiting for MCP call");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_ne!(response.is_error, Some(true), "{response:?}");

    harness.wait_until("the agent-edited preview", settled);
    assert!((harness.exposure() - 1.25).abs() < 1e-4);
    let label = harness.with_session(|session, _| {
        session
            .document()
            .and_then(|doc| doc.edits.undo_label().map(str::to_owned))
    });
    assert_eq!(label.as_deref(), Some("Agent: set exposure"));

    harness.keys("secondary-z");
    harness.wait_until("the undone preview", settled);
    assert!(
        (harness.exposure() - initial_exposure).abs() < 1e-4,
        "Ctrl+Z should undo the agent edit in one step"
    );
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn agent_history_refuses_an_unfinished_tool_modification() {
    let Some((mut harness, ..)) = opened("agent-history-tool") else {
        return;
    };
    harness.with_session(|session, cx| {
        session.select_tool(ToolKind::Crop, cx);
        session.edit_crop(|crop| crop.set_aspect(CropAspect::Square), cx);
    });
    assert!(harness.with_session(|session, _| session.tool().is_modified()));
    let before = harness.with_session(|session, _| {
        let document = session.document().expect("a photo is open");
        (
            document.edits.revision(),
            document.edits.recipe().clone(),
            document.edits.can_undo(),
            document.edits.can_redo(),
        )
    });

    let error = harness
        .with_session(|session, cx| session.agent_undo(None, cx))
        .expect_err("agent history should refuse the tool modification");
    assert_eq!(
        error.to_string(),
        "finish or cancel the tool modification in Rohditor first"
    );
    assert!(harness.with_session(|session, _| session.tool().is_modified()));

    let error = harness
        .with_session(|session, cx| session.agent_redo(None, cx))
        .expect_err("agent history should refuse the tool modification");
    assert_eq!(
        error.to_string(),
        "finish or cancel the tool modification in Rohditor first"
    );
    assert!(harness.with_session(|session, _| session.tool().is_modified()));

    let after = harness.with_session(|session, _| {
        let document = session.document().expect("a photo is open");
        (
            document.edits.revision(),
            document.edits.recipe().clone(),
            document.edits.can_undo(),
            document.edits.can_redo(),
        )
    });
    assert_eq!(after, before, "agent history changed the user's work");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn an_agent_edit_of_the_original_leaves_its_open_virtual_copy_alone() {
    let Some((first, _)) = scratch_photos("agent-copy") else {
        return;
    };
    let original = rohditor_sidecar::PhotoId::original(first);
    let copy = rohditor_sidecar::create_copy(&original).expect("copy");
    let mut harness = Harness::new();
    harness.with_session(|session, cx| session.open_photo(copy.clone(), cx));
    harness.wait_until("the copy", |session| session.document().is_some());

    let mut apply = |photo: &rohditor_sidecar::PhotoId| {
        harness.with_session(|session, cx| {
            let edits = &session.document().expect("open").edits;
            let mut recipe = edits.recipe().clone();
            recipe.light.exposure_ev = 1.25;
            let revision = edits.revision();
            session.apply_agent_recipe(photo, revision, recipe, "Agent: test", cx)
        })
    };
    assert!(matches!(
        apply(&original),
        rohditor_mcp::LiveApplyOutcome::NotOpen
    ));
    let rohditor_mcp::LiveApplyOutcome::Applied { changed, edits } = apply(&copy) else {
        panic!("the copy is open");
    };
    assert!(changed);
    assert_eq!(edits.id, copy);

    harness
        .with_session(|session, cx| session.agent_undo(Some(&original), cx))
        .expect_err("the original is not open");
    let undone = harness
        .with_session(|session, cx| session.agent_undo(Some(&copy), cx))
        .expect("the copy is open");
    assert!(undone.changed);
    assert!(undone.path.ends_with(".copy-2"), "{}", undone.path);
}
