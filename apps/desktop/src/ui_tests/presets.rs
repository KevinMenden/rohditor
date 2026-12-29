//! Presets and the photo's information.

use super::*;

pub(super) fn type_text(harness: &mut Harness, text: &str) {
    for letter in text.chars() {
        harness.keys(&letter.to_string());
    }
    harness.draw();
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn presets_are_saved_applied_and_managed() {
    let Some((mut harness, ..)) = opened_in(size(px(1440.0), px(1900.0)), "presets-saved") else {
        return;
    };
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(40.0), px(0.0)));
    harness.release(start + point(px(40.0), px(0.0)));
    let brighter = harness.exposure();
    assert!(brighter > 0.0);

    // The edited section is included from the start.
    harness.click("button:save-preset");
    harness.keys("enter");
    harness.find("preset-error");
    type_text(&mut harness, "bright");
    harness.capture("preset-form");
    harness.keys("enter");
    harness.draw();
    harness.click("section:Presets");
    harness.find("preset:bright");

    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), 0.0);
    harness.click("preset:bright");
    assert_eq!(harness.exposure(), brighter);
    let amount = harness.find("adjustment:preset-amount").center();
    harness.press(amount, 1);
    harness.drag_to(amount - point(px(60.0), px(0.0)));
    harness.drag_to(amount - point(px(100.0), px(0.0)));
    harness.release(amount - point(px(100.0), px(0.0)));
    let less = harness.exposure();
    assert!(less > 0.0 && less < brighter, "{less}");
    harness.wait_until("the preview", settled);
    harness.capture("presets");
    // The press gave the slider the focus.
    harness.keys("right");
    assert!(harness.exposure() > less);
    harness.keys("secondary-z secondary-z");
    assert_eq!(harness.exposure(), brighter, "a drag is one undo step");
    harness.keys("secondary-z");
    assert_eq!(harness.exposure(), 0.0);
    assert_eq!(harness.lookup("adjustment:preset-amount"), None);

    // By key.
    harness.keys("escape shift-p");
    type_text(&mut harness, "bri");
    harness.keys("enter");
    harness.draw();
    assert_eq!(harness.exposure(), brighter);

    harness.right_click("preset:bright");
    harness.click("menu:Rename…");
    type_text(&mut harness, "lighter");
    harness.keys("enter");
    harness.draw();
    harness.find("preset:lighter");
    harness.right_click("preset:lighter");
    harness.click("menu:Delete…");
    harness.click("button:accept");
    assert_eq!(harness.lookup("preset:lighter"), None);
    assert_eq!(harness.exposure(), brighter);
}

fn saved_recipe(photo: &Path) -> Option<rohditor_edit::EditRecipe> {
    rohditor_sidecar::load_recipe(&rohditor_sidecar::PhotoId::original(photo))
        .ok()
        .flatten()
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_preset_with_auto_tone_first_is_applied_to_the_open_and_the_selected_photos() {
    let Some((mut harness, first, second)) =
        opened_in(size(px(1440.0), px(1900.0)), "preset-auto-tone")
    else {
        return;
    };
    // The look: more contrast, and an exposure that no photo should get.
    harness.with_session(|session, cx| {
        session.change_recipe(
            |recipe, _| {
                let mut look = recipe.clone();
                look.light.exposure_ev = 3.0;
                look.light.contrast = 0.25;
                look
            },
            cx,
        );
    });
    harness.click("button:save-preset");
    type_text(&mut harness, "look");
    harness.click("toggle:auto-tone-first");
    harness.capture("preset-form-auto-tone");
    harness.keys("enter");
    harness.draw();
    harness.keys("secondary-z");
    harness.click("section:Presets");

    let done = |session: &Session| session.preset_batch().is_none();
    harness.click("preset:look");
    harness.wait_until("the preset on the open photo", done);
    let light = |harness: &mut Harness| {
        harness.with_session(|session, _| {
            let document = session.document().expect("a photo is open");
            document.edits.recipe().light.clone()
        })
    };
    let toned = light(&mut harness);
    assert_eq!(toned.contrast, 0.25);
    assert!(toned.exposure_ev < 3.0, "{}", toned.exposure_ev);
    harness.keys("secondary-z");
    assert_eq!(light(&mut harness).contrast, 0.0, "one undo step");

    // Onto the selection: the open photo and one that is not open.
    harness.open_folder(first.parent().expect("a folder"));
    harness.click_secondary("file:B.ARW");
    harness.right_click("file:B.ARW");
    harness.capture("photo-menu-apply-preset");
    harness.click("menu:Apply Preset…");
    harness.capture("choose-preset-for-selection");
    harness.keys("enter");
    harness.wait_until("the preset on the selection", done);
    harness.draw();
    harness.find("preset-summary");
    harness.capture("preset-summary");
    harness.click("button:close");
    assert_eq!(light(&mut harness), toned);
    // The same picture, so the same tone.
    let second = saved_recipe(&second).expect("a sidecar").light;
    assert_eq!(second.contrast, 0.25);
    assert!((second.exposure_ev - toned.exposure_ev).abs() < 0.1);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn lightroom_presets_are_imported_and_what_they_lost_is_listed() {
    let Some((mut harness, first, _)) =
        opened_in(size(px(1440.0), px(1900.0)), "lightroom-presets")
    else {
        return;
    };
    let folder = first.parent().expect("a folder").to_owned();
    let import = |harness: &mut Harness, files: &[(&str, &str)]| {
        let paths = files.iter().map(|(title, settings)| {
            let path = folder.join(format!("{title}.lrtemplate"));
            let text = format!(
                "s = {{ title = \"{title}\", type = \"Develop\", \
                 value = {{ settings = {{ {settings} }} }} }}"
            );
            std::fs::write(&path, text).expect("the preset is written");
            path
        });
        let paths = paths.collect();
        let before = harness.with_session(|session, _| session.presets().len());
        harness.with_session(|session, cx| session.import_lightroom_presets(paths, cx));
        harness.wait_until("the import", |session| session.presets().len() > before);
        harness.draw();
    };
    harness.click("section:Presets");
    harness.find("button:import-presets");

    import(
        &mut harness,
        &[
            ("Soft contrast", "Contrast2012 = -20"),
            (
                "Faded film",
                "Contrast2012 = 20, RedHue = 9, Temperature = 5200, \
                 Sharpness = 80, LuminanceSmoothing = 30, \
                 ToneCurvePV2012 = { 0, 40, 128, 128, 255, 230 }",
            ),
            (
                "Only a mask",
                "PaintBasedCorrections = { { What = \"x\" } }",
            ),
        ],
    );
    harness.find("import-summary");
    harness.capture("lightroom-import");
    harness.click("button:close");
    harness.find("preset:Soft contrast");

    // Only the contrast is the preset's.
    let light = |harness: &mut Harness| {
        harness.with_session(|session, _| {
            let document = session.document().expect("a photo is open");
            document.edits.recipe().light.clone()
        })
    };
    let start = harness.find(EXPOSURE).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(40.0), px(0.0)));
    harness.release(start + point(px(40.0), px(0.0)));
    let exposure = harness.exposure();
    assert!(exposure > 0.0);
    harness.click("preset:Soft contrast");
    assert!((light(&mut harness).contrast + 0.1).abs() < 1.0e-6);
    assert_eq!(harness.exposure(), exposure);

    // Nothing is lost, so there is no list. The name is taken.
    import(&mut harness, &[("Soft contrast", "Contrast2012 = -40")]);
    assert_eq!(harness.lookup("import-summary"), None);
    harness.find("preset:Soft contrast 2");
    harness.capture("lightroom-import-toast");
}

/// A plugin with one preset pack of two presets, and no code.
fn write_preset_pack(plugins: &Path) {
    use rohditor_edit::{EditRecipe, RecipeSection};
    use rohditor_engine::named_files::NamedFile as _;
    use rohditor_engine::presets::Preset;

    let bundle = plugins.join("looks.pack");
    std::fs::create_dir_all(bundle.join("presets")).expect("bundle");
    std::fs::write(
        bundle.join("rohditor-plugin.toml"),
        "id = \"looks.pack\"\nname = \"Example looks\"\nversion = \"1.0.0\"\n\
         api_version = \"0.1\"\n[[presets]]\nid = \"folder\"\npath = \"presets\"\n",
    )
    .expect("manifest");
    for (file, name, exposure_ev) in [("bright", "Bright", 1.0), ("dark", "Dark", -1.0)] {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        let preset = Preset::new(name, &recipe, &[RecipeSection::Tone]).expect("valid preset");
        let json = preset.to_json().expect("serialized");
        std::fs::write(bundle.join(format!("presets/{file}.json")), json).expect("preset");
    }
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn preset_packs_are_listed_read_only_and_follow_their_plugin() {
    let Some((photo, _)) = scratch_photos("preset-pack") else {
        return;
    };
    let config = scratch_config();
    write_preset_pack(&config.join("data/plugins"));
    let mut harness = Harness::start_in(
        config,
        size(px(1440.0), px(1900.0)),
        device::engine_context,
        None,
        None,
    );
    harness.open(photo);
    harness.click("section:Presets");
    harness.find("preset:plugin:looks.pack:folder:bright");
    harness.find("preset:plugin:looks.pack:folder:dark");
    harness.capture("preset-pack");

    // It applies like any preset, and its menu has nothing to rename or delete.
    harness.click("preset:plugin:looks.pack:folder:bright");
    assert_eq!(harness.exposure(), 1.0);
    harness.right_click("preset:plugin:looks.pack:folder:dark");
    harness.find("menu:Apply");
    assert_eq!(harness.lookup("menu:Rename…"), None);
    assert_eq!(harness.lookup("menu:Delete…"), None);
    harness.keys("escape");

    // Turning the plugin off hides its presets; the photo keeps what it took.
    harness.with_session(|session, cx| {
        session.change_settings(
            |settings| settings.set_plugin_enabled("looks.pack", false),
            cx,
        );
    });
    harness.draw();
    assert_eq!(
        harness.lookup("preset:plugin:looks.pack:folder:bright"),
        None
    );
    assert_eq!(harness.exposure(), 1.0);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_photos_information_is_listed_and_searched() {
    let Some((mut harness, ..)) = opened_in(size(px(1440.0), px(1900.0)), "info") else {
        return;
    };
    harness.find("exposure-summary");
    assert_eq!(harness.lookup("info:Camera"), None, "it starts collapsed");
    harness.click("section:Info");
    harness.find("info:Camera");
    harness.find("info:File size");
    harness.capture("info");
    harness.keys("secondary-f");
    type_text(&mut harness, "shutter");
    harness.find("info:Shutter");
    assert_eq!(harness.lookup("info:Camera"), None);
}
