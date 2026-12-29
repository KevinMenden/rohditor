// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rohditor_edit::{EditRecipe, RecipeSection, WhiteBalance};

use super::*;
use crate::named_files::{NamedFile as _, NamedFileError};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

pub(super) struct TestDirectory(PathBuf);

impl TestDirectory {
    pub(super) fn new() -> Self {
        let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("rohditor-presets-{}-{id}", std::process::id()));
        fs::create_dir(&path).expect("create test directory");
        Self(path)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }

    pub(super) fn preset_directory(&self) -> PathBuf {
        self.0.join("presets")
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A recipe with asymmetric values in Tone, Presence and White balance.
fn edited() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 1.0;
    recipe.light.contrast = 0.2;
    recipe.presence.clarity = 0.4;
    recipe.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 4800.0,
        tint: 0.12,
    };
    recipe
}

fn warm_look() -> Preset {
    Preset::new(
        "Warm look",
        &edited(),
        &[RecipeSection::Tone, RecipeSection::Presence],
    )
    .expect("valid preset")
}

#[test]
fn a_preset_keeps_only_the_chosen_sections() {
    let preset = warm_look();
    assert_eq!(
        preset.sections(),
        [RecipeSection::Tone, RecipeSection::Presence]
    );

    let applied = preset.apply(&EditRecipe::default(), &ApplyOptions::default());
    assert_eq!(applied.light.exposure_ev, 1.0);
    assert_eq!(applied.presence.clarity, 0.4);
    // White balance was in the source recipe but not in the preset.
    assert_eq!(applied.color.white_balance, WhiteBalance::default());
}

#[test]
fn sections_are_ordered_and_deduplicated_and_must_not_be_empty() {
    let preset = Preset::new(
        "x",
        &edited(),
        &[
            RecipeSection::Presence,
            RecipeSection::Tone,
            RecipeSection::Presence,
        ],
    )
    .unwrap();
    assert_eq!(
        preset.sections(),
        [RecipeSection::Tone, RecipeSection::Presence]
    );
    assert!(matches!(
        Preset::new("x", &edited(), &[]),
        Err(PresetError::NoSections)
    ));
}

#[test]
fn applying_leaves_other_sections_of_the_photo_alone() {
    let mut photo = EditRecipe::default();
    photo.color.saturation = 0.3;
    photo.light.exposure_ev = -0.5;

    let applied = warm_look().apply(&photo, &ApplyOptions::default());
    assert_eq!(applied.light.exposure_ev, 1.0);
    assert_eq!(applied.color.saturation, 0.3);
}

#[test]
fn applying_twice_at_full_amount_changes_nothing_more() {
    let preset = warm_look();
    let mut photo = EditRecipe::default();
    photo.light.exposure_ev = -0.5;
    photo.color.saturation = 0.3;

    let once = preset.apply(&photo, &ApplyOptions::default());
    let twice = preset.apply(&once, &ApplyOptions::default());
    assert_eq!(once, twice);
}

#[test]
fn amount_blends_towards_the_preset() {
    let preset = warm_look();
    let options = |amount| ApplyOptions {
        amount,
        ..ApplyOptions::default()
    };
    let photo = EditRecipe::default();

    assert_eq!(preset.apply(&photo, &options(0.0)), photo);
    let half = preset.apply(&photo, &options(0.5));
    assert!((half.light.exposure_ev - 0.5).abs() < 1e-6);
    assert!((half.presence.clarity - 0.2).abs() < 1e-6);
}

#[test]
fn an_out_of_range_or_nan_amount_is_clamped() {
    let preset = warm_look();
    let photo = EditRecipe::default();
    let at = |amount| {
        preset.apply(
            &photo,
            &ApplyOptions {
                amount,
                ..ApplyOptions::default()
            },
        )
    };

    assert_eq!(at(7.0), at(1.0));
    assert_eq!(at(-3.0), photo);
    assert_eq!(at(f32::NAN), photo);
    assert_eq!(at(f32::INFINITY), at(1.0));
}

#[test]
fn chosen_sections_narrow_what_is_applied() {
    let preset = warm_look();
    let applied = preset.apply(
        &EditRecipe::default(),
        &ApplyOptions {
            // Presence is covered; Saturation is not and must be ignored.
            sections: Some(vec![RecipeSection::Presence, RecipeSection::Saturation]),
            ..ApplyOptions::default()
        },
    );
    assert_eq!(applied.presence.clarity, 0.4);
    assert_eq!(applied.light.exposure_ev, 0.0);
    assert_eq!(
        applied.color.saturation,
        EditRecipe::default().color.saturation
    );
}

#[test]
fn sections_the_photo_cannot_take_are_skipped() {
    // For example white balance on a photo that is already demosaiced.
    let preset = Preset::new(
        "Cool",
        &edited(),
        &[RecipeSection::Tone, RecipeSection::WhiteBalance],
    )
    .unwrap();
    let photo = EditRecipe::default();
    let applied = preset.apply(
        &photo,
        &ApplyOptions {
            unavailable: vec![RecipeSection::WhiteBalance],
            ..ApplyOptions::default()
        },
    );
    assert_eq!(applied.light.exposure_ev, 1.0);
    assert_eq!(applied.color.white_balance, photo.color.white_balance);
    assert!(applied.validate().is_ok());
}

#[test]
fn names_are_trimmed_and_checked() {
    let recipe = edited();
    let section = [RecipeSection::Tone];
    assert_eq!(
        Preset::new("  Moody  ", &recipe, &section).unwrap().name(),
        "Moody"
    );
    // 64 characters of 4 bytes each: within the character limit, but too long
    // for a file name.
    let wide = "𝒜".repeat(64);
    for bad in ["", "   ", "---", "a\nb", &"x".repeat(65), wide.as_str()] {
        assert!(
            matches!(
                Preset::new(bad, &recipe, &section),
                Err(PresetError::File(NamedFileError::InvalidName(_)))
            ),
            "{bad:?} should be rejected"
        );
    }
}

#[test]
fn an_invalid_recipe_cannot_become_a_preset() {
    let mut recipe = edited();
    recipe.light.exposure_ev = f32::NAN;
    assert!(matches!(
        Preset::new("x", &recipe, &[RecipeSection::Tone]),
        Err(PresetError::InvalidRecipe(_))
    ));
}

#[test]
fn saved_presets_survive_a_reload() {
    let directory = TestDirectory::new();
    let mut store = PresetStore::load(Some(directory.path()));
    assert!(store.presets().is_empty());

    store.save(warm_look()).unwrap();
    store
        .save(Preset::new("another", &edited(), &[RecipeSection::Saturation]).unwrap())
        .unwrap();

    let reloaded = PresetStore::load(Some(directory.path()));
    assert!(reloaded.warnings().is_empty());
    let names: Vec<_> = reloaded.presets().iter().map(Preset::name).collect();
    assert_eq!(names, ["another", "Warm look"]);
    assert_eq!(reloaded.get("warm LOOK"), Some(&warm_look()));
}

#[test]
fn a_preset_carries_plugin_adjustments_and_blends_them() {
    use rohditor_edit::{PluginEdit, PluginParamValue};

    let edit = |gain: f32, invert: bool| PluginEdit {
        instance_id: "mixer-1".to_owned(),
        plugin_id: "bw.mixer".to_owned(),
        contribution: "mixer".to_owned(),
        plugin_version: "1.0".to_owned(),
        enabled: true,
        params: [
            ("gain".to_owned(), PluginParamValue::Number(gain)),
            ("invert".to_owned(), PluginParamValue::Toggle(invert)),
        ]
        .into(),
    };
    let look = EditRecipe {
        plugins: vec![edit(0.8, true)],
        ..EditRecipe::default()
    };
    let directory = TestDirectory::new();
    let mut store = PresetStore::load(Some(directory.path()));
    store
        .save(Preset::new("Mono", &look, &[RecipeSection::Plugins]).unwrap())
        .unwrap();
    let preset = PresetStore::load(Some(directory.path()))
        .get("Mono")
        .unwrap()
        .clone();

    let photo = EditRecipe {
        plugins: vec![edit(0.2, false)],
        ..EditRecipe::default()
    };
    let quarter = preset.apply(
        &photo,
        &ApplyOptions {
            amount: 0.25,
            ..ApplyOptions::default()
        },
    );
    assert_eq!(
        quarter.plugins[0].params["invert"],
        PluginParamValue::Toggle(false)
    );
    let PluginParamValue::Number(gain) = quarter.plugins[0].params["gain"] else {
        panic!("gain is a number");
    };
    assert!((gain - 0.35).abs() < 1.0e-6, "{gain}");
    assert_eq!(
        preset.apply(&photo, &ApplyOptions::default()).plugins,
        look.plugins
    );
}

#[test]
fn a_duplicate_name_is_refused_and_leaves_the_first_preset() {
    let directory = TestDirectory::new();
    let mut store = PresetStore::load(Some(directory.path()));
    store.save(warm_look()).unwrap();

    let other = Preset::new("warm-look", &EditRecipe::default(), &[RecipeSection::Tone]).unwrap();
    assert!(matches!(
        store.save(other),
        Err(NamedFileError::NameTaken(_))
    ));
    assert_eq!(store.presets().len(), 1);
    assert_eq!(store.get("Warm look"), Some(&warm_look()));
}

#[test]
fn delete_removes_the_file() {
    let directory = TestDirectory::new();
    let mut store = PresetStore::load(Some(directory.path()));
    store.save(warm_look()).unwrap();

    store.delete("Warm look").unwrap();
    assert!(store.presets().is_empty());
    assert!(
        PresetStore::load(Some(directory.path()))
            .presets()
            .is_empty()
    );
    assert!(matches!(
        store.delete("Warm look"),
        Err(NamedFileError::NotFound(_))
    ));
}

#[test]
fn rename_moves_the_file_and_refuses_taken_names() {
    let directory = TestDirectory::new();
    let mut store = PresetStore::load(Some(directory.path()));
    store.save(warm_look()).unwrap();
    store
        .save(Preset::new("Other", &edited(), &[RecipeSection::Tone]).unwrap())
        .unwrap();

    assert!(matches!(
        store.rename("Warm look", "other"),
        Err(NamedFileError::NameTaken(_))
    ));

    store.rename("Warm look", "Golden hour").unwrap();
    // Changing only the case keeps the same file.
    store.rename("Golden hour", "golden HOUR").unwrap();

    let reloaded = PresetStore::load(Some(directory.path()));
    assert!(reloaded.warnings().is_empty());
    let names: Vec<_> = reloaded.presets().iter().map(Preset::name).collect();
    assert_eq!(names, ["golden HOUR", "Other"]);
    assert_eq!(
        fs::read_dir(directory.preset_directory()).unwrap().count(),
        2
    );
}

#[test]
fn corrupt_files_are_reported_and_skipped() {
    let directory = TestDirectory::new();
    let mut store = PresetStore::load(Some(directory.path()));
    store.save(warm_look()).unwrap();
    let folder = directory.preset_directory();

    fs::write(folder.join("garbage.json"), b"{ not json").unwrap();
    // Valid JSON, but the file name does not follow from the name.
    let good = fs::read(folder.join("warm-look.json")).unwrap();
    fs::write(folder.join("copy.json"), &good).unwrap();
    // A recipe value outside its range.
    let invalid = String::from_utf8(good.clone())
        .unwrap()
        .replace("\"exposure_ev\": 1.0", "\"exposure_ev\": 99.0");
    assert_ne!(invalid.as_bytes(), good.as_slice());
    fs::write(folder.join("bad-value.json"), invalid).unwrap();
    // A format version this build does not know.
    let future = String::from_utf8(good)
        .unwrap()
        .replace("\"format_version\": 1", "\"format_version\": 99");
    fs::write(folder.join("future.json"), future).unwrap();
    // Not a preset file at all.
    fs::write(folder.join("notes.txt"), b"hello").unwrap();

    let reloaded = PresetStore::load(Some(directory.path()));
    let names: Vec<_> = reloaded.presets().iter().map(Preset::name).collect();
    assert_eq!(names, ["Warm look"]);
    assert_eq!(reloaded.warnings().len(), 4, "{:?}", reloaded.warnings());
}

#[test]
fn without_a_config_directory_the_store_is_empty_and_cannot_save() {
    let mut store = PresetStore::load(None);
    assert!(store.presets().is_empty());
    assert!(matches!(
        store.save(warm_look()),
        Err(NamedFileError::NoDirectory)
    ));
    assert!(store.presets().is_empty());
}

#[test]
fn a_failed_rename_keeps_the_old_name_and_leaves_one_file() {
    let directory = TestDirectory::new();
    let mut store = PresetStore::load(Some(directory.path()));
    store.save(warm_look()).unwrap();
    let folder = directory.preset_directory();

    // Make removing the old file fail: a non-empty directory cannot be
    // removed with `remove_file`, whoever runs the test.
    let old = folder.join("warm-look.json");
    fs::remove_file(&old).unwrap();
    fs::create_dir(&old).unwrap();
    fs::write(old.join("keep"), b"x").unwrap();

    assert!(matches!(
        store.rename("Warm look", "Golden hour"),
        Err(NamedFileError::Remove { .. })
    ));
    assert!(store.get("Warm look").is_some());
    assert!(store.get("Golden hour").is_none());
    assert!(!folder.join("golden-hour.json").exists());
}

#[test]
fn a_file_that_was_skipped_on_load_is_never_overwritten() {
    let directory = TestDirectory::new();
    let mut store = PresetStore::load(Some(directory.path()));
    store.save(warm_look()).unwrap();
    let folder = directory.preset_directory();
    fs::write(folder.join("moody.json"), b"{ half a file").unwrap();

    let mut store = PresetStore::load(Some(directory.path()));
    assert_eq!(store.warnings().len(), 1);
    let moody = Preset::new("Moody", &edited(), &[RecipeSection::Tone]).unwrap();
    assert!(matches!(
        store.save(moody),
        Err(NamedFileError::FileExists(_))
    ));
    assert!(matches!(
        store.rename("Warm look", "MOODY"),
        Err(NamedFileError::FileExists(_))
    ));
    assert_eq!(
        fs::read(folder.join("moody.json")).unwrap(),
        b"{ half a file"
    );
    assert!(store.get("Warm look").is_some());
}

#[test]
fn the_store_holds_a_bounded_number_of_presets() {
    let directory = TestDirectory::new();
    let mut store = PresetStore::load(Some(directory.path()));
    let recipe = edited();
    let numbered = |index| {
        let name = format!("preset {index}");
        Preset::new(&name, &recipe, &[RecipeSection::Tone]).unwrap()
    };
    store.save(numbered(0)).unwrap();
    // Written directly, because saving waits for the disk each time.
    for index in 1..Preset::MAX_FILES {
        let path = (directory.preset_directory()).join(format!("preset-{index}.json"));
        fs::write(path, numbered(index).to_json().unwrap()).unwrap();
    }
    store.reload();
    assert_eq!(store.presets().len(), Preset::MAX_FILES);
    let one_more = Preset::new("one more", &recipe, &[RecipeSection::Tone]).unwrap();
    assert!(matches!(
        store.save(one_more),
        Err(NamedFileError::TooMany(Preset::MAX_FILES))
    ));
}

#[test]
fn auto_tone_decides_four_values_and_the_amount_leaves_them_alone() {
    let mut look = edited();
    look.light.whites = 0.3;
    let sections = [RecipeSection::Tone, RecipeSection::Presence];
    let preset = (Preset::new("Look", &look, &sections).unwrap()).with_auto_tone(true);
    // What Auto tone made of the photo.
    let mut toned = EditRecipe::default();
    toned.light.exposure_ev = -0.4;
    toned.light.shadows = 0.2;
    toned.light.highlights = -0.3;
    toned.light.blacks = -0.1;

    for amount in [0.0, 0.5, 1.0] {
        let options = ApplyOptions {
            amount,
            ..ApplyOptions::default()
        };
        let mut expected = toned.clone();
        expected.light.contrast = 0.2 * amount;
        expected.light.whites = 0.3 * amount;
        expected.presence.clarity = 0.4 * amount;
        assert_eq!(preset.apply(&toned, &options), expected, "{amount}");
    }
}

#[test]
fn auto_tone_measures_the_photo_without_the_look() {
    let preset = warm_look().with_auto_tone(true);
    let mut base = edited();
    base.color.vibrance = 0.3;
    let options = ApplyOptions::default();
    let measured = preset.without_look(&base, &options);
    assert_eq!(measured.light, EditRecipe::default().light);
    assert_eq!(measured.presence, EditRecipe::default().presence);
    // What the preset does not cover is part of the photo.
    assert_eq!(measured.color, base.color);
    let applied = preset.apply(&base, &options);
    assert_eq!(preset.without_look(&applied, &options), measured);
}

#[test]
fn auto_tone_measures_sections_that_are_not_applied_but_never_its_own_values() {
    let preset = warm_look().with_auto_tone(true);
    let mut base = edited();
    base.light.exposure_ev = 3.0;
    let options = ApplyOptions {
        sections: Some(vec![RecipeSection::Presence]),
        ..ApplyOptions::default()
    };
    let measured = preset.without_look(&base, &options);
    // The photo keeps its own contrast, so it is part of what is measured.
    assert_eq!(measured.light.contrast, base.light.contrast);
    assert_eq!(measured.light.exposure_ev, 0.0);
    assert_eq!(measured.presence, EditRecipe::default().presence);
}

#[test]
fn the_auto_tone_option_is_stored_and_old_files_load_without_it() {
    let on = warm_look().with_auto_tone(true);
    assert_eq!(Preset::from_json(&on.to_json().unwrap()).unwrap(), on);

    let old = warm_look().to_json().unwrap();
    assert!(
        !String::from_utf8(old.clone())
            .unwrap()
            .contains("auto_tone")
    );
    assert!(!Preset::from_json(&old).unwrap().auto_tone());
}
