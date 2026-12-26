//! Plugin commands, from the command palette to one undo step.

use super::color::recipe;
use super::presets::type_text;
use super::*;

/// A photo, with the command plugin of the plugin host's tests installed.
fn opened_with_commands(name: &str) -> Option<Harness> {
    let (photo, _) = scratch_photos(name)?;
    let config = scratch_config();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/plugin/tests/fixtures/command-plugin");
    let dir = config.join("data/plugins/test.command");
    std::fs::create_dir_all(&dir).expect("create the plugin folder");
    for file in ["rohditor-plugin.toml", "plugin.wasm"] {
        std::fs::copy(fixture.join(file), dir.join(file)).expect("copy the plugin");
    }
    let mut harness = Harness::start_in(config, WINDOW, || None, None, None);
    harness.open(photo);
    Some(harness)
}

fn run(harness: &mut Harness, label: &str) {
    harness.keys("secondary-shift-p");
    type_text(harness, &format!("plugin: {label}"));
    harness.draw();
    harness.capture(&format!("plugin-command-palette-{label}"));
    harness.keys("enter");
}

fn wait_for_command(harness: &mut Harness) {
    harness.wait_until("the plugin command", |session| {
        session
            .document()
            .is_some_and(|document| document.running_command().is_none())
    });
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_plugin_command_runs_from_the_palette_as_one_undo_step() {
    let Some(mut harness) = opened_with_commands("plugin-command") else {
        return;
    };
    let before = harness.exposure();
    run(&mut harness, "Brighten");
    wait_for_command(&mut harness);
    assert_eq!(harness.exposure(), before + 1.0);
    harness.capture("plugin-command-applied");
    let contrast = recipe(&mut harness).light.contrast;
    assert!(contrast > 0.0);

    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), before);
    assert_eq!(recipe(&mut harness).light.contrast, 0.0);
    harness.keys("secondary-shift-z");
    assert_eq!(harness.exposure(), before + 1.0);
    assert_eq!(recipe(&mut harness).light.contrast, contrast);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_running_command_can_be_cancelled_and_a_failed_one_says_why() {
    let Some(mut harness) = opened_with_commands("plugin-command-failed") else {
        return;
    };
    let before = harness.exposure();
    run(&mut harness, "Spin");
    harness.find("plugin-command-status");
    harness.capture("plugin-command-running");
    harness.click("button:cancel-plugin-command");
    assert_eq!(harness.lookup("plugin-command-status"), None);

    run(&mut harness, "Refuse");
    wait_for_command(&mut harness);
    harness.find("toast");
    harness.capture("plugin-command-refused");

    // A crash turns the plugin off, so its commands are gone.
    run(&mut harness, "Trap");
    wait_for_command(&mut harness);
    assert!(harness.with_session(|session, _| session.plugin_commands().is_empty()));
    assert_eq!(harness.exposure(), before);
}
