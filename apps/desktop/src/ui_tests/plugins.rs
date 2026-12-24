//! The plugin adjustments in the Develop panel.

use rohditor_edit::{PluginEdit, PluginParamValue};

use super::color::{drag, recipe};
use super::comparison::quarters;
use super::settings::install_test_plugin;
use super::*;

const ADD: &str = "dropdown:add-plugin-adjustment";
const GAIN: &str = "adjustment:plugin:gain:gain";

/// The test plugin with only its `gain` adjustment, which also declares a switch and a choice.
fn install_gain(plugins: &Path) {
    install_test_plugin(plugins, "test.fixture", |manifest| {
        let second = manifest.match_indices("[[adjustment]]").nth(1);
        let (end, _) = second.expect("the fixture has several adjustments");
        let gain = manifest[..end].replace("capabilities = [\"bundle-read\"]\n", "");
        gain + r#"
[[adjustment.param]]
id = "protect"
label = "Protect highlights and other bright areas of the photo from clipping"
kind = "toggle"
default = true

[[adjustment.param]]
id = "mode"
label = "How the highlight protection rolls off in bright areas"
kind = "choice"
options = ["Linear", "Film"]
"#
    });
}

/// A photo in a window high enough for the whole panel. The CPU renders it, as it does every
/// photo with a plugin adjustment.
fn opened_with_gain(name: &str) -> Option<(Harness, PathBuf)> {
    let (first, second) = scratch_photos(name)?;
    let config = scratch_config();
    install_gain(&config.join("data/plugins"));
    let window = size(px(1440.0), px(2000.0));
    let mut harness = Harness::start_in(config, window, || None, None, None);
    harness.open(first);
    Some((harness, second))
}

fn plugins(harness: &mut Harness) -> Vec<PluginEdit> {
    recipe(harness).plugins
}

fn order(harness: &mut Harness) -> Vec<String> {
    let edits = plugins(harness).into_iter();
    edits.map(|edit| edit.instance_id).collect()
}

fn gain(harness: &mut Harness) -> PluginParamValue {
    plugins(harness)[0].params["gain"]
}

fn add_gain(harness: &mut Harness) {
    harness.click(ADD);
    harness.click("menu:Gain");
    harness.draw();
}

fn wait_for_photo(harness: &mut Harness) {
    harness.wait_until("the edited preview", |session| {
        session.document().is_some_and(|document| {
            document.preview.status.is_none()
                && document.preview.histogram_revision == Some(document.edits.revision())
                && document
                    .comparison()
                    .is_none_or(|comparison| comparison.is_current())
        })
    });
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_plugin_adjustment_is_edited_like_a_section() {
    let Some((mut harness, _)) = opened_with_gain("plugin-edit") else {
        return;
    };
    let center = harness.find("viewport").center();
    let plain = brightness(&harness.capture("plugin-none"), center);

    add_gain(&mut harness);
    // Not the whole recipe: the noise estimate can still arrive in it.
    let added = plugins(&mut harness);
    assert_eq!(order(&mut harness), ["gain"]);
    assert_eq!(gain(&mut harness), PluginParamValue::Number(1.0));
    assert_eq!(harness.lookup("changed:plugin:gain"), None);

    // A drag is one undo step and changes the photo.
    drag(&mut harness, GAIN, 60.0, 0.0);
    wait_for_photo(&mut harness);
    let PluginParamValue::Number(dragged) = gain(&mut harness) else {
        panic!("gain is a number");
    };
    assert!(dragged > 1.4, "gain is {dragged}");
    harness.find("changed:plugin:gain");
    let bright = brightness(&harness.capture("plugin-gain"), center);
    assert!(bright > plain + 5.0, "{plain} -> {bright}");

    // The before is without it.
    harness.keys("y");
    wait_for_photo(&mut harness);
    let (left, right) = quarters(&mut harness);
    let shot = harness.capture("plugin-comparison");
    let (before, after) = (brightness(&shot, left), brightness(&shot, right));
    assert!(before + 5.0 < after, "{before} -> {after}");
    harness.keys("y");
    harness.keys("secondary-z");
    assert_eq!(plugins(&mut harness), added);
    harness.keys("secondary-z");
    assert!(plugins(&mut harness).is_empty());
    harness.keys("secondary-shift-z secondary-shift-z");
    assert_eq!(gain(&mut harness), PluginParamValue::Number(dragged));

    // A double click resets the slider, the arrow keys step it.
    let slider = harness.find(GAIN).center();
    harness.press(slider, 2);
    harness.release(slider);
    assert_eq!(gain(&mut harness), PluginParamValue::Number(1.0));
    harness.press(slider, 1);
    harness.release(slider);
    harness.keys("right right");
    assert_eq!(gain(&mut harness), PluginParamValue::Number(1.02));

    // Long labels leave room for the controls.
    let mode = harness.find("dropdown:plugin:gain:mode");
    assert!(mode.size.width > px(50.0), "{mode:?}");
    harness.click("toggle:plugin:gain:protect");
    harness.click("dropdown:plugin:gain:mode");
    harness.click("menu:Film");
    let edit = plugins(&mut harness).remove(0);
    assert_eq!(edit.params["protect"], PluginParamValue::Toggle(false));
    assert_eq!(edit.params["mode"], PluginParamValue::Choice(1));
    harness.capture("plugin-edited");

    // Resetting the section keeps the adjustment.
    harness.click("button:reset-plugin:gain");
    assert_eq!(plugins(&mut harness), added);

    harness.click("toggle:plugin-edit:gain");
    assert!(!plugins(&mut harness)[0].enabled);
    harness.capture("plugin-off");
    harness.click("button:remove-plugin-edit:gain");
    assert!(plugins(&mut harness).is_empty());
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn plugin_adjustments_are_ordered_filtered_and_copied() {
    let Some((mut harness, second)) = opened_with_gain("plugin-order") else {
        return;
    };
    add_gain(&mut harness);
    assert_eq!(
        harness.lookup("button:plugin-later:gain"),
        None,
        "there is nothing to change places with"
    );
    add_gain(&mut harness);
    assert_eq!(order(&mut harness), ["gain", "gain-2"]);
    drag(&mut harness, "adjustment:plugin:gain-2:gain", -30.0, 0.0);

    // Its controls and whether it is closed go with an edit.
    harness.click("section:plugin:gain");
    assert_eq!(harness.lookup(GAIN), None);
    harness.click("button:plugin-earlier:gain-2");
    assert_eq!(order(&mut harness), ["gain-2", "gain"]);
    assert_eq!(harness.lookup(GAIN), None);
    let first = harness.find("section:plugin:gain-2").top();
    assert!(first < harness.find("section:plugin:gain").top());
    harness.capture("plugin-order");
    harness.keys("secondary-z");
    assert_eq!(order(&mut harness), ["gain", "gain-2"]);

    // "Edited only" lists every edit, and only the rows with a change.
    harness.click("toggle:edited-only");
    harness.click("section:plugin:gain");
    harness.find("adjustment:plugin:gain-2:gain");
    assert_eq!(harness.lookup(GAIN), None);
    assert_eq!(harness.lookup("toggle:plugin:gain-2:protect"), None);
    harness.capture("plugin-edited-only");
    harness.click("toggle:edited-only");

    harness.keys("secondary-f p r o t e c t");
    harness.find("toggle:plugin:gain:protect");
    assert_eq!(harness.lookup(GAIN), None);
    assert_eq!(harness.lookup(ADD), None);
    harness.capture("plugin-search");
    harness.keys("escape");

    let copied = plugins(&mut harness);
    harness.keys("secondary-shift-c");
    harness.click("button:accept");
    harness.open(second);
    assert!(plugins(&mut harness).is_empty());
    harness.keys("secondary-shift-v");
    assert_eq!(plugins(&mut harness), copied);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn plugin_edits_that_do_not_render_say_why() {
    let Some((mut harness, _)) = opened_with_gain("plugin-warnings") else {
        return;
    };
    add_gain(&mut harness);
    assert_eq!(harness.lookup("plugin-warning:gain"), None);
    let change = |harness: &mut Harness, change: fn(&mut PluginEdit)| {
        harness.with_session(|session, cx| {
            let document = session.document_mut().expect("a photo is open");
            let mut next = document.edits.recipe().clone();
            change(&mut next.plugins[0]);
            assert!(document.edits.set_discrete(next));
            session.tick(cx);
        });
    };

    change(&mut harness, |edit| edit.plugin_version = "0.0.9".into());
    harness.find("plugin-warning:gain");
    harness.capture("plugin-other-version");
    // Resetting it makes it an edit of the installed version.
    harness.click("button:reset-plugin:gain");
    assert_eq!(harness.lookup("plugin-warning:gain"), None);
    assert_eq!(plugins(&mut harness)[0].plugin_version, "0.1.0");

    // Turned off, the values stay in view.
    harness.with_session(|session, cx| session.set_plugin_enabled("test.fixture", false, cx));
    harness.find("plugin-warning:gain");
    harness.find(GAIN);
    assert_eq!(harness.lookup(ADD), None);
    harness.capture("plugin-turned-off");

    change(&mut harness, |edit| edit.plugin_id = "not.installed".into());
    harness.find("plugin-warning:gain");
    assert_eq!(harness.lookup(GAIN), None);
    harness.capture("plugin-missing");
    harness.click("button:remove-plugin-edit:gain");
    assert!(plugins(&mut harness).is_empty());
}
