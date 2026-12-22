// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rohditor_edit::{EditRecipe, RecipeSection as Section, WhiteBalance};

use super::*;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

/// A scratch folder with empty stand-ins for RAW files, which is all the paste
/// needs of them.
struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("rohditor-copy-paste-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn photo(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        File::create(&path).unwrap();
        path
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Asymmetric values in Tone, Presence, Saturation and White balance.
fn edited() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 1.0;
    recipe.light.contrast = 0.2;
    recipe.presence.clarity = 0.4;
    recipe.color.saturation = 0.3;
    recipe.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 4800.0,
        tint: 0.12,
    };
    recipe
}

fn copied() -> CopiedSettings {
    CopiedSettings::new(
        Path::new("source.arw"),
        &edited(),
        &[Section::Tone, Section::Presence],
    )
    .unwrap()
}

fn saved(photo: &Path) -> EditRecipe {
    rohditor_sidecar::load_recipe(&rohditor_sidecar::PhotoId::original(photo))
        .unwrap()
        .unwrap()
}

fn outcomes(results: &[PhotoPaste]) -> Vec<&PasteOutcome> {
    results.iter().map(|paste| &paste.outcome).collect()
}

#[test]
fn a_copy_needs_a_section_and_a_valid_recipe() {
    assert!(CopiedSettings::new(Path::new("a.arw"), &edited(), &[]).is_err());
    let mut invalid = edited();
    invalid.light.exposure_ev = f32::NAN;
    assert!(CopiedSettings::new(Path::new("a.arw"), &invalid, &[Section::Tone]).is_err());
}

#[test]
fn a_copy_starts_without_the_sections_of_one_photo() {
    let sections = CopiedSettings::default_sections();
    assert!(sections.contains(&Section::Tone));
    assert!(sections.contains(&Section::ToneCurve));
    assert!(sections.iter().all(|section| !section.is_photo_specific()));
}

#[test]
fn plugin_adjustments_are_copied_and_pasted_in_their_order() {
    use rohditor_edit::{PluginEdit, PluginParamValue};

    let edit = |instance_id: &str, gain: f32| PluginEdit {
        instance_id: instance_id.to_owned(),
        plugin_id: "not.installed".to_owned(),
        contribution: "mixer".to_owned(),
        plugin_version: "2.1".to_owned(),
        enabled: true,
        params: [("gain".to_owned(), PluginParamValue::Number(gain))].into(),
    };
    let mut source = edited();
    source.plugins = vec![edit("second", 0.25), edit("first", 0.75)];
    assert!(CopiedSettings::default_sections().contains(&Section::Plugins));
    let copied = CopiedSettings::new(
        Path::new("source.arw"),
        &source,
        &CopiedSettings::default_sections(),
    )
    .unwrap();

    let directory = TestDirectory::new();
    let photo = directory.photo("target.arw");
    let own = EditRecipe {
        plugins: vec![edit("own", 0.5)],
        ..EditRecipe::default()
    };
    rohditor_sidecar::save_recipe(&rohditor_sidecar::PhotoId::original(&photo), &own).unwrap();
    let id = rohditor_sidecar::PhotoId::original(&photo);
    paste_to_sidecars(&copied, std::slice::from_ref(&id), None);
    assert_eq!(saved(&photo).plugins, source.plugins);
}

#[test]
fn pasting_onto_five_photos_writes_only_the_copied_sections() {
    let directory = TestDirectory::new();
    let photos: Vec<PathBuf> = (0..5)
        .map(|index| directory.photo(&format!("photo{index}.arw")))
        .collect();
    let ids: Vec<rohditor_sidecar::PhotoId> = photos
        .iter()
        .map(rohditor_sidecar::PhotoId::original)
        .collect();
    // The first photo has edits of its own, in and outside the copied sections.
    let mut own = EditRecipe::default();
    own.light.exposure_ev = -0.5;
    own.light.highlights = -0.3;
    own.color.saturation = 1.5;
    rohditor_sidecar::save_recipe(&ids[0], &own).unwrap();

    let results = paste_to_sidecars(&copied(), &ids, None);

    assert_eq!(results.len(), 5);
    assert!(
        results
            .iter()
            .all(|paste| paste.outcome == PasteOutcome::Pasted)
    );
    assert_eq!(
        results.iter().map(|paste| &paste.photo).collect::<Vec<_>>(),
        ids.iter().collect::<Vec<_>>()
    );
    for photo in &photos {
        let recipe = saved(photo);
        assert_eq!(recipe.light, edited().light, "tone is pasted");
        assert_eq!(recipe.presence, edited().presence, "presence is pasted");
        assert_ne!(
            recipe.color.white_balance,
            edited().color.white_balance,
            "white balance was not copied"
        );
    }
    // Sections that were not copied stay as they were.
    let first = saved(&photos[0]);
    assert_eq!(first.color.saturation, 1.5);
    assert_eq!(
        saved(&photos[1]).color.saturation,
        EditRecipe::default().color.saturation
    );
}

#[test]
fn a_photo_without_a_sidecar_keeps_the_cameras_white_balance() {
    let directory = TestDirectory::new();
    let photo = directory.photo("new.arw");
    let id = rohditor_sidecar::PhotoId::original(&photo);
    assert!(rohditor_sidecar::load_recipe(&id).unwrap().is_none());

    let results = paste_to_sidecars(&copied(), std::slice::from_ref(&id), None);

    assert_eq!(outcomes(&results), [&PasteOutcome::Pasted]);
    assert_eq!(saved(&photo).color.white_balance, WhiteBalance::AsShot);
}

#[test]
fn a_chosen_subset_of_the_copied_sections_is_pasted() {
    let directory = TestDirectory::new();
    let photo = directory.photo("subset.arw");
    let id = rohditor_sidecar::PhotoId::original(&photo);

    paste_to_sidecars(
        &copied(),
        std::slice::from_ref(&id),
        Some(&[Section::Presence]),
    );

    let recipe = saved(&photo);
    assert_eq!(recipe.presence, edited().presence);
    assert_eq!(recipe.light, EditRecipe::default().light);
}

#[test]
fn one_failing_photo_does_not_stop_the_others() {
    let directory = TestDirectory::new();
    let missing = rohditor_sidecar::PhotoId::original(directory.0.join("missing.arw"));
    let broken = directory.photo("broken.arw");
    let broken_id = rohditor_sidecar::PhotoId::original(&broken);
    let broken_sidecar = rohditor_sidecar::sidecar_path(&broken_id).unwrap();
    fs::write(&broken_sidecar, b"not a sidecar").unwrap();
    let fine = directory.photo("fine.arw");
    let photos = [
        missing,
        broken_id,
        rohditor_sidecar::PhotoId::original(&fine),
    ];

    let results = paste_to_sidecars(&copied(), &photos, None);

    assert!(matches!(results[0].outcome, PasteOutcome::Failed(_)));
    assert!(matches!(results[1].outcome, PasteOutcome::Failed(_)));
    assert_eq!(results[2].outcome, PasteOutcome::Pasted);
    assert_eq!(saved(&fine).light, edited().light);
    assert_eq!(
        fs::read(&broken_sidecar).unwrap(),
        b"not a sidecar",
        "a sidecar that cannot be read is not replaced"
    );
}

#[test]
fn pasting_what_a_photo_already_has_writes_nothing() {
    let directory = TestDirectory::new();
    let photo = directory.photo("same.arw");
    let id = rohditor_sidecar::PhotoId::original(&photo);
    paste_to_sidecars(&copied(), std::slice::from_ref(&id), None);
    let sidecar = rohditor_sidecar::sidecar_path(&id).unwrap();
    let written = fs::metadata(&sidecar).unwrap().modified().unwrap();

    let results = paste_to_sidecars(&copied(), std::slice::from_ref(&id), None);

    assert_eq!(outcomes(&results), [&PasteOutcome::Unchanged]);
    assert_eq!(fs::metadata(&sidecar).unwrap().modified().unwrap(), written);
}
