//! The agent panel against the in-process fake agent of `rohditor-agent`: setup, a turn with a
//! permission request, the plan, stopping, and the thread list. No photo is needed.

use gpui::Focusable as _;
use rohditor_agent::{AgentState, ThreadStatus};

use super::*;
use crate::panels::agent::AgentPanel;

impl Harness {
    pub(super) fn agent_panel(&mut self) -> Entity<AgentPanel> {
        let window = self.window;
        self.cx
            .update(|cx| {
                window
                    .read(cx)
                    .map(|workspace| workspace.agent_panel().clone())
            })
            .expect("window is open")
    }

    pub(super) fn agent_state<R>(&mut self, read: impl FnOnce(&AgentState) -> R) -> Option<R> {
        let panel = self.agent_panel();
        self.cx.update(|cx| panel.read(cx).read_state(read))
    }

    /// Let the fake agent answer until `done` holds for the panel's state.
    pub(super) fn wait_for_agent(&mut self, what: &str, done: impl Fn(&AgentState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.cx.run_until_parked();
            if self.agent_state(&done) == Some(true) {
                self.draw();
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(super) fn type_message(&mut self, text: &str) {
        let panel = self.agent_panel();
        self.cx.update(|cx| {
            let composer = panel.read(cx).composer().clone();
            composer.update(cx, |input, cx| input.set_text(text.to_owned(), cx));
        });
        self.draw();
    }

    /// Whether the keys go to the message box.
    fn message_box_focused(&mut self) -> bool {
        let panel = self.agent_panel();
        self.cx
            .update_window(self.window.into(), |_, window, cx| {
                let composer = panel.read(cx).composer().read(cx);
                composer.focus_handle(cx).is_focused(window)
            })
            .expect("window is open")
    }

    /// The agent panel with the fake agent, picked and allowed, but not opened yet.
    fn with_fake_agent() -> Self {
        let mut harness = Self::new();
        harness.use_fake_agent();
        harness
    }

    /// Pick and allow the fake agent.
    pub(super) fn use_fake_agent(&mut self) {
        let panel = self.agent_panel();
        self.cx
            .update(|cx| panel.update(cx, |panel, _| panel.use_fake_agent()));
        self.with_session(|session, cx| {
            session.change_settings(
                |settings| {
                    settings.set_allow_agent_edits(true);
                    settings.set_agent(Some("claude".into()));
                },
                cx,
            );
        });
    }

    /// Open the panel, send `message` and wait until the fake agent asks for permission.
    pub(super) fn ask_fake_agent(&mut self, message: &str) {
        self.keys("secondary-?");
        self.wait_for_agent("the first thread", |state| {
            first_status(state) == Some(ThreadStatus::Idle)
        });
        self.type_message(message);
        self.keys("enter");
        self.wait_for_agent("the permission request", |state| {
            state
                .threads
                .first()
                .is_some_and(|thread| thread.pending_permissions().next().is_some())
        });
    }
}

fn first_status(state: &AgentState) -> Option<ThreadStatus> {
    state.threads.first().map(|thread| thread.status)
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_panel_asks_to_allow_agent_edits_and_then_for_an_agent() {
    let mut harness = Harness::new();
    assert!(harness.lookup("agent-title").is_none());
    harness.click("button:toggle-agent");
    harness.find("agent-title");
    // The agent dock opens beside the files, not in their place.
    harness.find("tab:Files");
    harness.capture("agent-allow-edits");
    harness.click("button:allow-agent-edits");
    assert!(harness.with_session(|session, _| session.settings().allow_agent_edits()));

    harness.find("agent-choice:claude");
    harness.find("agent-choice:opencode");
    harness.find("agent-choice:hermes");
    harness.capture("agent-choose");
    let panel = harness.agent_panel();
    harness
        .cx
        .update(|cx| panel.update(cx, |panel, _| panel.use_fake_agent()));
    harness.click("agent-choice:codex");
    assert_eq!(
        harness.with_session(|session, _| session.settings().agent().map(str::to_owned)),
        Some("codex".to_owned())
    );
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });

    // The two toggles are independent: hiding the files keeps the agent, and the other way.
    harness.click("button:toggle-files");
    assert!(harness.lookup("tab:Files").is_none());
    harness.find("agent-title");
    harness.click("button:toggle-files");
    harness.click("button:toggle-agent");
    assert!(harness.lookup("agent-title").is_none());
    harness.find("tab:Files");
    harness.keys("secondary-?");
    harness.find("agent-title");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_turn_shows_the_plan_and_asks_before_a_tool_runs() {
    let mut harness = Harness::with_fake_agent();
    harness.keys("secondary-?");
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });
    harness.capture("agent-new-thread");

    harness.type_message("make this warmer and lift the shadows");
    harness.keys("enter");
    harness.wait_for_agent("the permission request", |state| {
        state
            .threads
            .first()
            .is_some_and(|thread| thread.pending_permissions().next().is_some())
    });
    harness.find("agent-user:0");
    harness.find("agent-plan");
    harness.find("button:agent-stop");
    harness.capture("agent-permission");

    harness.click("button:permission:allow");
    harness.wait_for_agent("the end of the turn", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });
    assert_eq!(
        harness.agent_state(|state| state.threads[0].title.clone()),
        Some(Some("Warmer photo".to_owned()))
    );
    // The finished run of two calls folds to one line, which unfolds to the calls.
    harness.find("agent-tools:call-1");
    assert!(harness.lookup("agent-tool:call-1").is_none());
    harness.capture("agent-tools-folded");
    harness.click("agent-tools:call-1");
    harness.find("agent-tool:call-2");
    harness.click("agent-tool:call-1");
    harness.click("agent-plan");
    harness.capture("agent-turn-done");

    // Clicking inside the thread text focuses it so Select All + Copy copies the conversation.
    harness.click("agent-user:0");
    harness.keys("secondary-a");
    harness.capture("agent-selected");
    harness.keys("secondary-c");
    let copied = harness
        .cx
        .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert!(
        copied.contains("make this warmer and lift the shadows"),
        "{copied}"
    );
    assert!(copied.contains("I'll warm it up."), "{copied}");
    assert!(copied.contains("Temperature +400"), "{copied}");
    assert!(copied.contains("Done."), "{copied}");

    // Right-clicking with a selection also offers Copy via the context menu.
    harness
        .cx
        .update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new())));
    harness.right_click("agent-user:0");
    harness.click("menu:Copy");
    let copied = harness
        .cx
        .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap_or_default();
    assert!(copied.contains("Done."), "{copied}");

    // The thread list has it, and a new thread is another entry.
    harness.click("button:new-agent-thread");
    harness.wait_for_agent("the second thread", |state| {
        state.threads.len() == 2 && state.threads[1].status == ThreadStatus::Idle
    });
    harness.click("button:agent-threads");
    harness.capture("agent-threads");
    let rows = harness
        .visible()
        .into_iter()
        .filter(|(name, _)| name.starts_with("agent-thread:"))
        .count();
    assert_eq!(rows, 2);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn stop_cancels_the_turn_and_its_open_permission_request() {
    let mut harness = Harness::with_fake_agent();
    harness.keys("secondary-?");
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });
    harness.type_message("make it warmer");
    harness.click("button:agent-send");
    harness.wait_for_agent("the permission request", |state| {
        state
            .threads
            .first()
            .is_some_and(|thread| thread.pending_permissions().next().is_some())
    });
    harness.click("button:agent-stop");
    harness.wait_for_agent("the stopped turn", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });
    assert_eq!(
        harness.agent_state(|state| state.threads[0].stop_reason),
        Some(Some(rohditor_agent::StopReason::Cancelled))
    );
    // The message box is empty and takes the next message.
    let panel = harness.agent_panel();
    let text = harness
        .cx
        .update(|cx| panel.read(cx).composer().read(cx).text().to_owned());
    assert_eq!(text, "");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_message_box_grows_with_its_lines_and_enter_still_sends() {
    let mut harness = Harness::with_fake_agent();
    harness.keys("secondary-?");
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });
    let composer_text = |harness: &mut Harness| {
        let panel = harness.agent_panel();
        harness
            .cx
            .update(|cx| panel.read(cx).composer().read(cx).text().to_owned())
    };
    let empty = harness.find("agent-composer").size.height;

    // Shift+Enter starts a line; the arrows move between lines instead of leaving the box.
    super::presets::type_text(&mut harness, "warmer");
    harness.keys("shift-enter");
    super::presets::type_text(&mut harness, "brighter");
    harness.keys("up end");
    super::presets::type_text(&mut harness, "!");
    harness.keys("down end shift-enter");
    super::presets::type_text(&mut harness, "shadows");
    assert_eq!(composer_text(&mut harness), "warmer!\nbrighter\nshadows");
    let three_lines = harness.find("agent-composer").size.height;
    assert!(three_lines > empty, "{three_lines:?} > {empty:?}");
    harness.capture("agent-multiline");

    // It stops growing at its last row and scrolls instead.
    for _ in 0..12 {
        harness.keys("shift-enter");
    }
    super::presets::type_text(&mut harness, "x");
    let tallest = harness.find("agent-composer").size.height;
    harness.keys("shift-enter");
    assert_eq!(harness.find("agent-composer").size.height, tallest);

    harness.keys("enter");
    harness.wait_for_agent("the sent message", |state| {
        state
            .threads
            .first()
            .is_some_and(|thread| !thread.entries.is_empty())
    });
    assert_eq!(composer_text(&mut harness), "");

    // A long line wraps, and a selection covers each of its rows.
    harness.type_message(
        "Make this one warmer, lift the shadows a little and bring the highlights down until \
         the sky keeps its color.\nThen do the same to the other photos.",
    );
    harness.capture("agent-multiline-wrapped");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn mode_and_model_pickers_update_the_session() {
    let mut harness = Harness::with_fake_agent();
    harness.keys("secondary-?");
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });

    harness.find("dropdown:agent-mode");
    harness.find("dropdown:agent-option:model");

    harness.click("dropdown:agent-mode");
    harness.find("menu:Plan");
    harness.capture("agent-mode-menu");
    harness.click("menu:Plan");
    harness.wait_for_agent("mode switched to plan", |state| {
        state
            .threads
            .first()
            .and_then(|thread| thread.modes.as_ref())
            .is_some_and(|modes| modes.current == "plan")
    });

    harness.click("dropdown:agent-option:model");
    harness.find("menu:Opus");
    harness.click("menu:Opus");
    harness.wait_for_agent("model switched to opus", |state| {
        state
            .threads
            .first()
            .and_then(|thread| thread.config_options.first())
            .is_some_and(|option| option.current == "opus")
    });
    harness.capture("agent-mode-model-picked");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_agent_panel_width_can_be_dragged_and_reset() {
    use crate::theme::{AGENT_MIN_WIDTH, AGENT_WIDTH};

    let mut harness = Harness::with_fake_agent();
    harness.click("button:toggle-agent");
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });

    // The test_id overlay sits inside the dock's 1px right border.
    let border = px(1.0);
    let initial = harness.find("agent-dock");
    assert_eq!(initial.size.width, AGENT_WIDTH - border);
    let handle = harness.find("agent-resize-handle").center();

    // Widen the panel by dragging the handle right.
    harness.press(handle, 1);
    let wider = point(handle.x + px(120.0), handle.y);
    harness.drag_to(wider);
    harness.capture("agent-resize-dragging");
    assert_eq!(
        harness.find("agent-dock").size.width,
        AGENT_WIDTH + px(120.0) - border
    );
    harness.release(wider);
    harness.capture("agent-resize-wider");

    // Dragging past the left clamps at the minimum width.
    let handle = harness.find("agent-resize-handle").center();
    harness.press(handle, 1);
    let too_narrow = point(handle.x - px(400.0), handle.y);
    harness.drag_to(too_narrow);
    assert_eq!(
        harness.find("agent-dock").size.width,
        AGENT_MIN_WIDTH - border
    );
    harness.release(too_narrow);

    // Double-clicking the handle restores the default width.
    let handle = harness.find("agent-resize-handle").center();
    harness.press(handle, 2);
    harness.release(handle);
    assert_eq!(harness.find("agent-dock").size.width, AGENT_WIDTH - border);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn typing_the_custom_agents_command_does_not_start_it() {
    let mut harness = Harness::with_fake_agent();
    harness.with_session(|session, cx| {
        session.change_settings(|settings| settings.set_agent(Some("custom".into())), cx);
    });
    harness.keys("secondary-?");
    // It has no command yet.
    harness.find("agent-choice:claude");

    harness.keys("secondary-,");
    harness.click("settings-section:Editing");
    harness.click("custom-agent:Program");
    harness.keys("m y - a g e n t");
    assert!(harness.agent_state(|_| ()).is_none());
    harness.keys("escape");
    harness.draw();
    harness.click("button:restart-agent");
    harness.wait_for_agent("the custom agent's thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });
}

fn scratch_photos(name: &str, files: &[&str]) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("rohditor-desktop-agent-{name}"));
    drop(std::fs::remove_dir_all(&folder));
    std::fs::create_dir_all(&folder).expect("scratch folder");
    for file in files {
        std::fs::write(folder.join(file), b"not a photo").expect("stub raw file");
    }
    folder
}

fn type_with_spaces(harness: &mut Harness, text: &str) {
    let panel = harness.agent_panel();
    harness.cx.update(|cx| {
        let composer = panel.read(cx).composer().clone();
        composer.update(cx, |input, cx| input.insert(text, cx));
    });
    harness.draw();
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn at_mentions_filter_insert_chips_and_send_resource_links() {
    use rohditor_agent::{Content, ThreadEntry};

    let folder = scratch_photos("mentions", &["A.ARW", "B.ARW", "Sunset.ARW"]);
    let mut harness = Harness::with_fake_agent();
    harness.open_folder(&folder);
    harness.keys("secondary-?");
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });

    // Typing `@` opens the picker with all photos in the folder.
    type_with_spaces(&mut harness, "Edit @");
    harness.find("mention-picker");
    harness.find("mention-option:A.ARW");
    harness.find("mention-option:B.ARW");
    harness.find("mention-option:Sunset.ARW");
    harness.capture("agent-mention-picker");

    // Typing filters the list; Enter picks the selected photo and inserts a chip.
    type_with_spaces(&mut harness, "a.");
    harness.find("mention-option:A.ARW");
    assert!(harness.lookup("mention-option:B.ARW").is_none());
    harness.keys("enter");
    assert!(harness.lookup("mention-picker").is_none());
    harness.find("mention-chip:A.ARW");
    let panel = harness.agent_panel();
    let text = harness
        .cx
        .update(|cx| panel.read(cx).composer().read(cx).text().to_owned());
    assert_eq!(text, "Edit @A.ARW ");

    // Escape dismisses the picker without clearing the draft or leaving the box.
    type_with_spaces(&mut harness, "like @");
    harness.find("mention-picker");
    harness.keys("escape");
    assert!(harness.lookup("mention-picker").is_none());

    // Start another mention after a space and pick with Down + Enter.
    type_with_spaces(&mut harness, " @");
    harness.find("mention-picker");
    harness.keys("down");
    harness.keys("enter");
    harness.find("mention-chip:B.ARW");
    harness.capture("agent-mention-chips");

    // Removing a chip removes it; re-adding works.
    harness.click("remove-mention:B.ARW");
    assert!(harness.lookup("mention-chip:B.ARW").is_none());
    type_with_spaces(&mut harness, "@b");
    harness.keys("enter");
    harness.find("mention-chip:B.ARW");

    // Sending delivers ResourceLinks (Content::Link with file:// URIs) and clears the chips.
    harness.keys("enter");
    harness.wait_for_agent("the sent message", |state| {
        state
            .threads
            .first()
            .is_some_and(|thread| !thread.entries.is_empty())
    });
    assert!(harness.lookup("mention-chip:A.ARW").is_none());
    assert!(harness.lookup("mention-chip:B.ARW").is_none());
    let content = harness.agent_state(|state| match &state.threads[0].entries[0] {
        ThreadEntry::User(user) => user.content.clone(),
        other => panic!("expected user message, got {other:?}"),
    });
    let content = content.expect("user message content");
    assert!(content.iter().any(|item| matches!(
        item,
        Content::Link { uri, name }
            if name == "A.ARW" && uri.starts_with("file://") && uri.ends_with("/A.ARW")
    )));
    assert!(content.iter().any(|item| matches!(
        item,
        Content::Link { uri, name }
            if name == "B.ARW" && uri.starts_with("file://") && uri.ends_with("/B.ARW")
    )));
    assert!(content.iter().any(|item| matches!(item, Content::Text(_))));
    harness.capture("agent-mention-sent");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn dragging_thumbnails_from_filmstrip_and_gallery_adds_mention_chips() {
    let folder = scratch_photos("drag-mentions", &["A.ARW", "B.ARW"]);
    let mut harness = Harness::with_fake_agent();
    harness.open_folder(&folder);
    harness.keys("secondary-?");
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });

    // Drag A.ARW from the filmstrip into the composer.
    let from = harness.find("thumbnail:A.ARW").center();
    let to = harness.find("agent-composer").center();
    harness.press(from, 1);
    harness.drag_to(point(from.x + px(10.0), from.y - px(10.0)));
    harness.drag_to(to);
    harness.capture("agent-mention-drag-over");
    harness.release(to);
    harness.find("mention-chip:A.ARW");

    // Switch to the gallery and drag B.ARW into the composer.
    harness.keys("escape g");
    harness.find("gallery");
    let from = harness.find("thumbnail:B.ARW").center();
    let to = harness.find("agent-composer").center();
    harness.press(from, 1);
    harness.drag_to(point(from.x - px(10.0), from.y + px(10.0)));
    harness.drag_to(to);
    harness.release(to);
    harness.find("mention-chip:A.ARW");
    harness.find("mention-chip:B.ARW");
    harness.capture("agent-mention-dragged");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_mentioned_virtual_copy_is_sent_apart_from_its_original() {
    use rohditor_agent::{Content, ThreadEntry};

    let folder = scratch_photos("copy-mentions", &["A.ARW"]);
    let original = rohditor_sidecar::PhotoId::original(folder.join("A.ARW"));
    rohditor_sidecar::create_copy(&original).expect("copy");
    let mut harness = Harness::with_fake_agent();
    harness.open_folder(&folder);
    harness.keys("secondary-?");
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });

    for thumbnail in ["thumbnail:A.ARW", "thumbnail:A.ARW:copy-2"] {
        let from = harness.find(thumbnail).center();
        let to = harness.find("agent-composer").center();
        harness.press(from, 1);
        harness.drag_to(point(from.x + px(10.0), from.y - px(10.0)));
        harness.drag_to(to);
        harness.release(to);
    }
    harness.find("mention-chip:A.ARW");
    harness.find("mention-chip:A.ARW.copy-2");
    type_with_spaces(&mut harness, " @copy");
    harness.find("mention-option:A.ARW.copy-2");
    harness.keys("escape enter");

    harness.wait_for_agent("the sent message", |state| {
        (state.threads.first()).is_some_and(|thread| !thread.entries.is_empty())
    });
    let content = harness.agent_state(|state| match &state.threads[0].entries[0] {
        ThreadEntry::User(user) => user.content.clone(),
        other => panic!("expected user message, got {other:?}"),
    });
    let content = content.expect("user message content");
    for file in ["/A.ARW", "/A.ARW.copy-2"] {
        assert!(
            content
                .iter()
                .any(|item| matches!(item, Content::Link { uri, .. } if uri.ends_with(file))),
            "{file}: {content:?}"
        );
    }
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn clicking_the_message_box_takes_the_focus_back() {
    let mut harness = Harness::with_fake_agent();
    harness.keys("secondary-?");
    harness.wait_for_agent("the first thread", |state| {
        first_status(state) == Some(ThreadStatus::Idle)
    });
    assert!(
        harness.message_box_focused(),
        "opening the panel focuses it"
    );
    // Escape gives the keys to the photo, as Tab would to a develop section.
    harness.keys("escape");
    assert!(!harness.message_box_focused());

    harness.click("agent-message");
    assert!(harness.message_box_focused());
    harness.keys("h i");
    let panel = harness.agent_panel();
    let text = harness
        .cx
        .update(|cx| panel.read(cx).composer().read(cx).text().to_owned());
    assert_eq!(text, "hi");
}
