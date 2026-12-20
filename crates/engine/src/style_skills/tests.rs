// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use rohditor_edit::{EditRecipe, RecipeSection};

use super::*;

/// A preset that sets exposure, in the format the editor saves.
fn preset_json(name: &str) -> Vec<u8> {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 0.5;
    Preset::new(name, &recipe, &[RecipeSection::Tone])
        .unwrap()
        .to_json()
        .unwrap()
}

/// Write a complete skill folder `name` below `config`'s style skills.
fn write_skill(config: &Path, name: &str) -> std::path::PathBuf {
    let folder = config.join(DIRECTORY).join(name);
    fs::create_dir_all(folder.join("examples")).unwrap();
    fs::write(
        folder.join(SKILL_FILE),
        format!("---\nname: {name}\ndescription: A look called {name}\n---\nKeep white balance.\n"),
    )
    .unwrap();
    fs::write(folder.join(PRESET_FILE), preset_json(name)).unwrap();
    folder
}

#[test]
fn no_configuration_directory_or_folder_means_no_skills() {
    assert_eq!(StyleSkills::load(None), StyleSkills::default());
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(
        StyleSkills::load(Some(empty.path())),
        StyleSkills::default()
    );
}

#[test]
fn reads_a_skill_with_its_preset_and_examples() {
    let config = tempfile::tempdir().unwrap();
    let folder = write_skill(config.path(), "warm-film");
    for name in ["b-after.jpg", "a-before.PNG", "notes.txt"] {
        fs::write(folder.join(EXAMPLES_DIRECTORY).join(name), b"x").unwrap();
    }

    let listing = StyleSkills::load(Some(config.path()));
    assert!(listing.warnings.is_empty(), "{:?}", listing.warnings);
    let skill = listing.find("warm-film").unwrap();
    assert_eq!(skill.description, "A look called warm-film");
    assert_eq!(skill.instructions, "Keep white balance.");
    assert_eq!(skill.preset.sections(), [RecipeSection::Tone]);
    // Only images, sorted by name, whatever the case of the extension.
    assert_eq!(skill.examples(), ["a-before.PNG", "b-after.jpg"]);
}

#[test]
fn skills_come_in_name_order_and_one_bad_skill_hides_none() {
    let config = tempfile::tempdir().unwrap();
    write_skill(config.path(), "b-look");
    write_skill(config.path(), "a-look");
    let broken = write_skill(config.path(), "c-broken");
    fs::write(broken.join(PRESET_FILE), b"{ not json").unwrap();

    let listing = StyleSkills::load(Some(config.path()));
    let names: Vec<_> = listing.skills.iter().map(|skill| &*skill.name).collect();
    assert_eq!(names, ["a-look", "b-look"]);
    assert_eq!(listing.warnings.len(), 1);
    assert!(listing.warnings[0].contains("c-broken"), "{listing:?}");
    assert!(listing.warnings[0].contains(PRESET_FILE), "{listing:?}");
}

#[test]
fn the_front_matter_name_must_be_the_folders() {
    let config = tempfile::tempdir().unwrap();
    let folder = write_skill(config.path(), "mine");
    fs::write(
        folder.join(SKILL_FILE),
        "---\nname: other\ndescription: d\n---\n",
    )
    .unwrap();
    let listing = StyleSkills::load(Some(config.path()));
    assert!(listing.skills.is_empty());
    assert!(listing.warnings[0].contains("\"other\""), "{listing:?}");
}

#[test]
fn folder_names_must_follow_the_skill_layout() {
    let config = tempfile::tempdir().unwrap();
    for name in ["Upper", "has space", "-lead", "trail-", "double--hyphen"] {
        write_skill(config.path(), name);
    }
    // A dot folder is tooling state, not a skill, so it is not even reported.
    write_skill(config.path(), ".cache");
    let listing = StyleSkills::load(Some(config.path()));
    assert!(listing.skills.is_empty());
    assert_eq!(listing.warnings.len(), 5, "{:?}", listing.warnings);
}

#[test]
fn a_missing_file_or_an_oversized_one_skips_the_skill() {
    let config = tempfile::tempdir().unwrap();
    let no_preset = write_skill(config.path(), "no-preset");
    fs::remove_file(no_preset.join(PRESET_FILE)).unwrap();
    let huge = write_skill(config.path(), "huge");
    fs::write(huge.join(SKILL_FILE), vec![b'a'; 70 * 1024]).unwrap();
    let listing = StyleSkills::load(Some(config.path()));
    assert!(listing.skills.is_empty());
    assert_eq!(listing.warnings.len(), 2, "{:?}", listing.warnings);
}

#[test]
fn only_the_skills_own_files_have_a_path() {
    let config = tempfile::tempdir().unwrap();
    let folder = write_skill(config.path(), "look");
    fs::write(folder.join(EXAMPLES_DIRECTORY).join("a.jpg"), b"x").unwrap();
    fs::write(folder.join("secret.txt"), b"x").unwrap();
    let listing = StyleSkills::load(Some(config.path()));
    let skill = listing.find("look").unwrap();

    assert_eq!(skill.file("SKILL.md"), Some(folder.join("SKILL.md")));
    assert_eq!(skill.file("preset.json"), Some(folder.join("preset.json")));
    assert_eq!(
        skill.file("examples/a.jpg"),
        Some(folder.join("examples/a.jpg"))
    );
    for refused in [
        "secret.txt",
        "examples/b.jpg",
        "examples/../secret.txt",
        "../look/SKILL.md",
        "examples",
        "",
    ] {
        assert_eq!(skill.file(refused), None, "{refused}");
    }
}
