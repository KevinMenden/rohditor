// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

use std::fs;

use rohditor_core::{ExportColorSpace, UpscaleFactor};

use super::*;
use crate::export_options::{BitDepth, ExportKind, SizeMode};

/// Choices that differ from the defaults in every part: options and naming.
fn unusual_choices() -> ExportChoices {
    let mut choices = ExportChoices::default();
    choices.options.kind = ExportKind::Tiff;
    choices.options.bit_depth = BitDepth::Sixteen;
    choices.options.size_mode = SizeMode::Fit;
    choices.options.fit_width = 1600;
    choices.options.fit_height = 900;
    choices.options.color_space = ExportColorSpace::DisplayP3;
    choices.options.upscale = Some(UpscaleFactor::X2);
    choices.naming.template = "{date}-{name}-{seq:3}".to_owned();
    choices.naming.folder = Some(PathBuf::from("/exports/web"));
    choices.naming.collision = CollisionPolicy::AutoRename;
    choices
}

#[test]
fn last_choices_survive_a_restart() {
    let config = tempfile::tempdir().unwrap();
    assert_eq!(
        load_last(Some(config.path())).choices,
        ExportChoices::default()
    );

    save_last(Some(config.path()), &unusual_choices()).unwrap();
    let loaded = load_last(Some(config.path()));
    assert_eq!(loaded.choices, unusual_choices());
    assert_eq!(loaded.warning, None);
}

#[test]
fn without_a_configuration_directory_nothing_is_kept() {
    save_last(None, &unusual_choices()).unwrap();
    assert_eq!(load_last(None).choices, ExportChoices::default());
}

#[test]
fn a_file_with_missing_and_unknown_fields_still_loads() {
    let config = tempfile::tempdir().unwrap();
    fs::write(
        config.path().join(LAST_CHOICES_FILE_NAME),
        r#"{"format_version":1,"options":{"kind":"png","from_the_future":1},"extra":true}"#,
    )
    .unwrap();
    let loaded = load_last(Some(config.path()));
    assert_eq!(loaded.warning, None);
    assert_eq!(loaded.choices.options.kind, ExportKind::Png);
    assert_eq!(loaded.choices.naming, BatchNaming::default());
}

#[test]
fn an_unusable_file_gives_the_defaults_with_a_warning_and_stays_in_place() {
    let config = tempfile::tempdir().unwrap();
    let path = config.path().join(LAST_CHOICES_FILE_NAME);
    for bad in [
        "not json".to_owned(),
        r#"{"format_version":2}"#.to_owned(),
        // A quality outside 1..=100.
        r#"{"format_version":1,"options":{"jpeg_quality":0}}"#.to_owned(),
        r#"{"format_version":1,"naming":{"template":"{nope}"}}"#.to_owned(),
    ] {
        fs::write(&path, &bad).unwrap();
        let loaded = load_last(Some(config.path()));
        assert_eq!(loaded.choices, ExportChoices::default(), "{bad}");
        assert!(loaded.warning.is_some(), "{bad}");
        assert_eq!(fs::read_to_string(&path).unwrap(), bad);
    }
}

#[test]
fn a_preset_is_the_starting_point_and_without_one_the_last_choices_are() {
    let config = tempfile::tempdir().unwrap();
    let directory = Some(config.path());
    save_last(directory, &unusual_choices()).unwrap();
    let mut store = ExportPresetStore::load(directory);
    let mut web = ExportChoices::default();
    web.options.jpeg_quality = 70;
    store
        .save(crate::export_presets::ExportPreset::new("Web", web.clone()).unwrap())
        .unwrap();

    assert_eq!(
        ExportChoices::starting_point(directory, None).unwrap(),
        unusual_choices()
    );
    assert_eq!(
        ExportChoices::starting_point(directory, Some("web")).unwrap(),
        web
    );
    let error = ExportChoices::starting_point(directory, Some("Print")).unwrap_err();
    assert!(error.contains("Print") && error.contains("Web"), "{error}");
    let error = ExportChoices::starting_point(None, Some("Print")).unwrap_err();
    assert!(error.contains("none are saved"), "{error}");
}

#[test]
fn never_replacing_files_turns_overwrite_into_skip() {
    let mut choices = ExportChoices::default();
    choices.options.overwrite = true;
    choices.naming.collision = CollisionPolicy::Overwrite;
    let safe = choices.without_overwriting();
    assert!(!safe.options.overwrite);
    assert_eq!(safe.naming.collision, CollisionPolicy::Skip);

    let mut renaming = ExportChoices::default();
    renaming.naming.collision = CollisionPolicy::AutoRename;
    assert_eq!(
        renaming.clone().without_overwriting().naming.collision,
        CollisionPolicy::AutoRename
    );
}
