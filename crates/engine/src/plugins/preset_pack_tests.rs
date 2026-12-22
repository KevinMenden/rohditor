//! Preset packs through real plugin discovery: data-only folders, validation, enabling.

use std::fs;
use std::path::Path;

use rohditor_edit::{EditRecipe, RecipeSection};
use rohditor_plugin::MANIFEST_FILE;

use super::*;
use crate::named_files::NamedFile;
use crate::presets::{ApplyOptions, Preset};

fn preset_json(name: &str, exposure_ev: f32) -> Vec<u8> {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = exposure_ev;
    Preset::new(name, &recipe, &[RecipeSection::Tone])
        .expect("valid preset")
        .to_json()
        .expect("serialize")
}

/// `<plugins>/looks.pack` with presets in `presets/` and one `single.json` beside the manifest,
/// and no component.
fn install_pack(plugins: &Path) {
    let dir = plugins.join("looks.pack");
    fs::create_dir_all(dir.join("presets")).expect("create the plugin folder");
    fs::write(
        dir.join(MANIFEST_FILE),
        r#"
id = "looks.pack"
name = "Looks"
version = "1.0.0"
api_version = "0.1"
[[presets]]
id = "folder"
path = "presets"
[[presets]]
id = "one"
path = "single.json"
"#,
    )
    .expect("manifest");
    fs::write(dir.join("presets/bright.json"), preset_json("Bright", 1.0)).expect("preset");
    fs::write(dir.join("presets/dark.json"), preset_json("Dark", -1.0)).expect("preset");
    fs::write(dir.join("single.json"), preset_json("Single", 0.5)).expect("preset");
    // Not presets, or not valid ones: skipped without hiding the rest.
    fs::write(dir.join("presets/notes.txt"), "read me").expect("note");
    fs::write(dir.join("presets/broken.json"), "{ nope").expect("broken");
    let mut invalid = String::from_utf8(preset_json("Invalid", 0.0)).expect("utf-8");
    invalid = invalid.replace("\"exposure_ev\": 0.0", "\"exposure_ev\": 99.0");
    fs::write(dir.join("presets/invalid.json"), invalid).expect("invalid");
}

fn names(registry: &PluginRegistry) -> Vec<String> {
    registry
        .preset_packs()
        .presets
        .iter()
        .map(|pack| pack.preset.name().to_owned())
        .collect()
}

#[test]
fn a_data_only_pack_lists_its_valid_presets_with_their_source() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install_pack(plugins.path());
    let registry = PluginRegistry::discover(Some(plugins.path()), None, &AppSettings::default());

    let installed = registry.get("looks.pack").expect("listed");
    assert_eq!(installed.status(), PluginStatus::Enabled);
    assert!(!installed.dir.join("plugin.wasm").exists());
    // No component, so no Wasm host was started.
    assert!(registry.host.is_none());

    let listing = registry.preset_packs();
    assert_eq!(names(&registry), ["Bright", "Dark", "Single"]);
    let keys: Vec<&str> = listing.presets.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "plugin:looks.pack:folder:bright",
            "plugin:looks.pack:folder:dark",
            "plugin:looks.pack:one",
        ]
    );
    assert!(listing.presets.iter().all(|p| p.plugin_name == "Looks"));

    // The two bad files are reported by name; the notes file is not a preset file at all.
    assert_eq!(listing.warnings.len(), 2, "{:?}", listing.warnings);
    assert!(listing.warnings.iter().any(|w| w.contains("broken.json")));
    assert!(listing.warnings.iter().any(|w| w.contains("invalid.json")));
    assert!(listing.warnings.iter().all(|w| w.contains("Looks")));
}

#[test]
fn a_pack_preset_applies_with_a_strength_like_any_preset() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install_pack(plugins.path());
    let registry = PluginRegistry::discover(Some(plugins.path()), None, &AppSettings::default());
    let listing = registry.preset_packs();
    let bright = &listing.presets[0].preset;

    let mut photo = EditRecipe::default();
    photo.color.saturation = 0.3;
    let half = bright.apply(
        &photo,
        &ApplyOptions {
            amount: 0.5,
            ..ApplyOptions::default()
        },
    );
    assert!((half.light.exposure_ev - 0.5).abs() < 1e-6);
    assert_eq!(half.color.saturation, 0.3);
}

#[test]
fn disabling_a_pack_hides_its_presets_and_enabling_brings_them_back() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install_pack(plugins.path());
    let mut settings = AppSettings::default();
    let mut registry = PluginRegistry::discover(Some(plugins.path()), None, &settings);
    let applied = registry.preset_packs().presets[0]
        .preset
        .apply(&EditRecipe::default(), &ApplyOptions::default());

    settings.set_plugin_enabled("looks.pack", false);
    registry.apply(&settings);
    assert!(registry.preset_packs().presets.is_empty());
    assert!(registry.preset_packs().warnings.is_empty());
    // The photo's recipe holds plain values, not a reference to the pack.
    assert_eq!(applied.light.exposure_ev, 1.0);
    assert!(applied.validate().is_ok());

    settings.set_plugin_enabled("looks.pack", true);
    registry.apply(&settings);
    assert_eq!(names(&registry), ["Bright", "Dark", "Single"]);
}

#[test]
fn a_pack_cannot_reach_outside_its_folder() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install_pack(plugins.path());
    let dir = plugins.path().join("looks.pack");
    fs::write(
        plugins.path().join("outside.json"),
        preset_json("Outside", 1.0),
    )
    .expect("outside");
    fs::write(
        dir.join(MANIFEST_FILE),
        fs::read_to_string(dir.join(MANIFEST_FILE))
            .expect("manifest")
            .replace("single.json", "missing.json"),
    )
    .expect("manifest");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        plugins.path().join("outside.json"),
        dir.join("presets/linked.json"),
    )
    .expect("symlink");

    let registry = PluginRegistry::discover(Some(plugins.path()), None, &AppSettings::default());
    // The symlink and the missing file add nothing; the pack's other presets stay.
    assert_eq!(names(&registry), ["Bright", "Dark"]);
    assert!(
        registry
            .preset_packs()
            .warnings
            .iter()
            .any(|warning| warning.contains("one") && warning.contains("missing.json"))
    );
}

/// Write the style skill `name` to `folder`, with one example image.
fn write_style(folder: &Path, name: &str) {
    fs::create_dir_all(folder.join("examples")).expect("create the skill folder");
    fs::write(
        folder.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: A look\n---\nKeep white balance.\n"),
    )
    .expect("skill");
    fs::write(folder.join("preset.json"), preset_json(name, 0.5)).expect("preset");
    fs::write(folder.join("examples/a.jpg"), b"image").expect("example");
}

fn style_names(listing: &PackListing) -> Vec<&str> {
    listing.styles.iter().map(|s| s.name.as_str()).collect()
}

#[test]
fn a_pack_shares_style_skills_beside_its_presets() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install_pack(plugins.path());
    let dir = plugins.path().join("looks.pack");
    write_style(&dir.join("presets/warm-film"), "warm-film");
    write_style(&dir.join("presets/misnamed"), "other");
    // A `path` that is itself a skill.
    write_style(&dir.join("cold-film"), "cold-film");
    let mut manifest = fs::read_to_string(dir.join(MANIFEST_FILE)).expect("manifest");
    manifest.push_str("[[presets]]\nid = \"cold\"\npath = \"cold-film\"\n");
    fs::write(dir.join(MANIFEST_FILE), manifest).expect("manifest");

    let mut settings = AppSettings::default();
    let mut registry = PluginRegistry::discover(Some(plugins.path()), None, &settings);
    let listing = registry.preset_packs();
    assert_eq!(style_names(&listing), ["warm-film", "cold-film"]);
    assert_eq!(listing.styles[0].plugin.as_deref(), Some("Looks"));
    assert_eq!(listing.styles[0].examples(), ["a.jpg"]);
    // The skills' own presets are not listed a second time.
    assert_eq!(names(&registry), ["Bright", "Dark", "Single"]);
    assert!(listing.warnings.iter().any(|w| w.contains("misnamed")));

    settings.set_plugin_enabled("looks.pack", false);
    registry.apply(&settings);
    assert!(registry.preset_packs().styles.is_empty());
}

#[cfg(unix)]
#[test]
fn a_packed_style_skill_cannot_link_to_files_outside_its_plugin() {
    use std::os::unix::fs::symlink;
    let plugins = tempfile::tempdir().expect("temporary directory");
    install_pack(plugins.path());
    let secret = plugins.path().join("secret");
    write_style(&secret, "linked");
    let presets = plugins.path().join("looks.pack/presets");
    symlink(&secret, presets.join("linked")).expect("symlink");
    write_style(&presets.join("text"), "text");
    fs::remove_file(presets.join("text/SKILL.md")).expect("remove");
    symlink(secret.join("SKILL.md"), presets.join("text/SKILL.md")).expect("symlink");
    write_style(&presets.join("image"), "image");
    symlink(
        secret.join("examples/a.jpg"),
        presets.join("image/examples/b.jpg"),
    )
    .expect("symlink");

    let registry = PluginRegistry::discover(Some(plugins.path()), None, &AppSettings::default());
    let listing = registry.preset_packs();
    assert_eq!(style_names(&listing), ["image"]);
    assert_eq!(listing.styles[0].examples(), ["a.jpg"]);
}
