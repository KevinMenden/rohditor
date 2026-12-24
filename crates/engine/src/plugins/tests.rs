use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use rohditor_edit::{EditRecipe, PluginEdit};
use rohditor_image::{LinearRgbImage, LinearRgbSpace};
use rohditor_plugin::{COMPONENT_FILE, MANIFEST_FILE, RunOptions};

use super::*;

/// The test component of `rohditor-plugin`, whose id is `test.fixture`.
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/test-plugin")
}

/// Install the test component as `<plugins>/<folder>`, with its manifest passed through `edit`.
fn install(plugins: &Path, folder: &str, edit: impl FnOnce(String) -> String) {
    let dir = plugins.join(folder);
    fs::create_dir_all(&dir).expect("create the plugin folder");
    fs::copy(fixture().join(COMPONENT_FILE), dir.join(COMPONENT_FILE)).expect("copy component");
    let manifest = fs::read_to_string(fixture().join(MANIFEST_FILE)).expect("read manifest");
    // Consent has dedicated tests below; the older discovery tests do not depend on it.
    let manifest = edit(manifest).replace("capabilities = [\"bundle-read\"]\n", "");
    fs::write(dir.join(MANIFEST_FILE), manifest).expect("write manifest");
}

fn discover(plugins: &Path, settings: &AppSettings) -> PluginRegistry {
    PluginRegistry::discover(Some(plugins), None, settings)
}

#[test]
fn no_plugins_directory_means_no_plugins_and_no_host() {
    let registry = PluginRegistry::discover(None, None, &AppSettings::default());
    assert!(registry.plugins().is_empty());
    assert!(registry.host.is_none());

    let missing = tempfile::tempdir().expect("temporary directory");
    let registry = discover(&missing.path().join("plugins"), &AppSettings::default());
    assert!(registry.plugins().is_empty());
    assert!(registry.host.is_none());
}

#[test]
fn installed_plugins_are_listed_by_id_with_their_status() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    // Not plugins: a file, a hidden folder.
    fs::write(plugins.path().join("README.txt"), "notes").expect("write file");
    fs::create_dir(plugins.path().join(".trash")).expect("create hidden folder");
    // Broken ones: an empty folder, a wrong folder name, bad TOML, an invalid component.
    fs::create_dir(plugins.path().join("a.empty")).expect("create empty folder");
    install(plugins.path(), "b.renamed", |manifest| manifest);
    install(plugins.path(), "c.syntax", |_| "id = [".to_owned());
    install(plugins.path(), "d.component", |manifest| {
        manifest.replace("test.fixture", "d.component")
    });
    fs::write(
        plugins.path().join("d.component").join(COMPONENT_FILE),
        b"not wasm",
    )
    .expect("break the component");

    let registry = discover(plugins.path(), &AppSettings::default());
    let ids: Vec<&str> = registry.plugins().iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "a.empty",
            "b.renamed",
            "c.syntax",
            "d.component",
            "test.fixture"
        ]
    );

    let error = |id: &str| match registry.get(id).expect("listed").status() {
        PluginStatus::LoadError(reason) => reason,
        other => panic!("{id}: expected a load error, got {other:?}"),
    };
    assert!(
        error("a.empty").contains(MANIFEST_FILE),
        "{}",
        error("a.empty")
    );
    assert!(error("b.renamed").contains("\"test.fixture\""));
    assert!(error("c.syntax").contains("invalid plugin manifest"));
    assert!(error("d.component").contains("cannot be compiled"));
    // A broken manifest leaves nothing to show; a broken component keeps its manifest.
    assert!(
        registry
            .get("c.syntax")
            .expect("listed")
            .manifest()
            .is_none()
    );
    assert!(
        registry
            .get("d.component")
            .expect("listed")
            .manifest()
            .is_some()
    );

    let fixture = registry.get("test.fixture").expect("listed");
    assert_eq!(fixture.status(), PluginStatus::Enabled);
    assert!(fixture.enabled_plugin().is_some());
    let manifest = fixture.manifest().expect("valid manifest");
    assert_eq!(manifest.name, "Test fixture");
    assert_eq!(manifest.adjustments.len(), 11);
}

#[test]
fn disabled_plugins_are_not_loaded_until_turned_on() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    let mut settings = AppSettings::default();
    settings.set_plugin_enabled("test.fixture", false);

    let mut registry = discover(plugins.path(), &settings);
    let plugin = registry.get("test.fixture").expect("listed");
    assert_eq!(plugin.status(), PluginStatus::Disabled);
    assert!(!plugin.is_enabled());
    assert!(matches!(plugin.loaded, LoadState::NotYet));
    assert!(plugin.enabled_plugin().is_none());
    // Its manifest is shown all the same.
    assert_eq!(plugin.manifest().expect("manifest").version, "0.1.0");

    settings.set_plugin_enabled("test.fixture", true);
    registry.apply(&settings);
    let plugin = registry.get("test.fixture").expect("listed");
    assert_eq!(plugin.status(), PluginStatus::Enabled);
    let loaded = Arc::clone(plugin.enabled_plugin().expect("loaded"));

    // Turning it off again keeps the compiled plugin for the next time it is turned on.
    settings.set_plugin_enabled("test.fixture", false);
    registry.apply(&settings);
    assert_eq!(
        registry.get("test.fixture").expect("listed").status(),
        PluginStatus::Disabled
    );
    settings.set_plugin_enabled("test.fixture", true);
    registry.apply(&settings);
    let again = registry
        .get("test.fixture")
        .expect("listed")
        .enabled_plugin();
    assert!(again.is_some_and(|again| Arc::ptr_eq(again, &loaded)));
}

#[test]
fn enabling_a_replaced_plugin_checks_its_new_capabilities() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    let mut settings = AppSettings::default();
    settings.set_plugin_enabled("test.fixture", false);
    let mut registry = discover(plugins.path(), &settings);

    let manifest_path = plugins.path().join("test.fixture").join(MANIFEST_FILE);
    let manifest = fs::read_to_string(&manifest_path)
        .expect("read manifest")
        .replace(
            "api_version = \"0.1\"",
            "api_version = \"0.1\"\ncapabilities = [\"bundle-read\"]",
        )
        .replace("version = \"0.1.0\"", "version = \"0.2.0\"");
    fs::write(&manifest_path, manifest).expect("replace manifest while disabled");
    settings.set_plugin_enabled("test.fixture", true);
    registry.apply(&settings);

    let plugin = registry.get("test.fixture").expect("listed");
    assert!(
        matches!(
            plugin.status(),
            PluginStatus::ConsentRequired(reason) if reason.contains("bundle-read")
        ),
        "the new manifest must be checked before loading: {:?}",
        plugin.status()
    );
    assert!(plugin.enabled_plugin().is_none());
    assert_eq!(plugin.manifest().expect("new manifest").version, "0.2.0");

    settings.set_accepted_plugin_capabilities(
        "test.fixture",
        BTreeSet::from(["bundle-read".to_owned()]),
    );
    registry.apply(&settings);
    assert_eq!(
        registry.get("test.fixture").expect("listed").status(),
        PluginStatus::Enabled
    );
}

#[test]
fn capabilities_are_enforced_until_accepted() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    // `install` removes the fixture capability for older tests; restore it for this one.
    let manifest_path = plugins.path().join("test.fixture").join(MANIFEST_FILE);
    let manifest = fs::read_to_string(&manifest_path)
        .expect("read manifest")
        .replace(
            "api_version = \"0.1\"",
            "api_version = \"0.1\"\ncapabilities = [\"bundle-read\"]",
        );
    fs::write(&manifest_path, manifest).expect("declare capability");

    let mut settings = AppSettings::default();
    let mut registry = discover(plugins.path(), &settings);
    let installed = registry.get("test.fixture").expect("listed");
    assert!(matches!(
        installed.status(),
        PluginStatus::ConsentRequired(reason) if reason.contains("bundle-read")
    ));
    assert!(installed.enabled_plugin().is_none());

    settings.set_accepted_plugin_capabilities(
        "test.fixture",
        BTreeSet::from(["bundle-read".to_owned()]),
    );
    registry.apply(&settings);
    let installed = registry.get("test.fixture").expect("listed");
    assert_eq!(installed.status(), PluginStatus::Enabled);
    assert!(installed.enabled_plugin().is_some());

    settings.set_accepted_plugin_capabilities("test.fixture", BTreeSet::new());
    registry.apply(&settings);
    let installed = registry.get("test.fixture").expect("listed");
    assert!(matches!(
        installed.status(),
        PluginStatus::ConsentRequired(_)
    ));
    assert!(installed.enabled_plugin().is_none());
}

#[test]
fn reload_replaces_only_the_changed_runtime() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    install(plugins.path(), "other.fixture", |manifest| {
        manifest.replace("test.fixture", "other.fixture")
    });
    let settings = AppSettings::default();
    let mut registry = discover(plugins.path(), &settings);
    let old = Arc::clone(
        registry
            .get("test.fixture")
            .and_then(InstalledPlugin::enabled_plugin)
            .expect("loaded"),
    );
    let other = Arc::clone(
        registry
            .get("other.fixture")
            .and_then(InstalledPlugin::enabled_plugin)
            .expect("loaded"),
    );

    let manifest_path = plugins.path().join("test.fixture").join(MANIFEST_FILE);
    let manifest = fs::read_to_string(&manifest_path)
        .expect("read manifest")
        .replace("version = \"0.1.0\"", "version = \"0.2.0\"");
    fs::write(manifest_path, manifest).expect("update manifest");
    registry.reload(&settings, "test.fixture");

    let installed = registry.get("test.fixture").expect("listed");
    assert_eq!(installed.manifest().expect("manifest").version, "0.2.0");
    let new = installed.enabled_plugin().expect("reloaded");
    assert!(!Arc::ptr_eq(&old, new));
    let other_now = registry
        .get("other.fixture")
        .and_then(InstalledPlugin::enabled_plugin)
        .expect("unchanged runtime");
    assert!(Arc::ptr_eq(&other, other_now));
}

#[cfg(unix)]
#[test]
fn discovery_does_not_follow_a_symlinked_plugin_folder() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    let linked = plugins.path().join("linked.fixture");
    std::os::unix::fs::symlink(plugins.path().join("test.fixture"), &linked)
        .expect("link plugin folder");

    let registry = discover(plugins.path(), &AppSettings::default());
    assert!(registry.get("linked.fixture").is_none());
    assert!(registry.get("test.fixture").is_some());
}

#[cfg(unix)]
#[test]
fn discovery_rejects_symlinked_manifest_and_component_files() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "manifest.fixture", |manifest| {
        manifest.replace("test.fixture", "manifest.fixture")
    });
    install(plugins.path(), "component.fixture", |manifest| {
        manifest.replace("test.fixture", "component.fixture")
    });
    let manifest_dir = plugins.path().join("manifest.fixture");
    fs::remove_file(manifest_dir.join(MANIFEST_FILE)).expect("remove regular manifest");
    std::os::unix::fs::symlink(
        fixture().join(MANIFEST_FILE),
        manifest_dir.join(MANIFEST_FILE),
    )
    .expect("link manifest");
    let component_dir = plugins.path().join("component.fixture");
    fs::remove_file(component_dir.join(COMPONENT_FILE)).expect("remove regular component");
    std::os::unix::fs::symlink(
        fixture().join(COMPONENT_FILE),
        component_dir.join(COMPONENT_FILE),
    )
    .expect("link component");

    let registry = discover(plugins.path(), &AppSettings::default());
    for id in ["manifest.fixture", "component.fixture"] {
        assert!(
            matches!(
                registry.get(id).expect("listed").status(),
                PluginStatus::LoadError(reason) if reason.contains("links are not allowed")
            ),
            "{id}"
        );
    }
}

#[test]
fn a_fault_disables_the_plugin_for_the_session() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    let registry = discover(plugins.path(), &AppSettings::default());
    let installed = registry.get("test.fixture").expect("listed");
    let plugin = installed.enabled_plugin().expect("loaded");

    let frame =
        LinearRgbImage::new(4, 2, 12, LinearRgbSpace::Rec2020D65, vec![0.5; 24]).expect("frame");
    let options = RunOptions {
        threads: 1,
        ..RunOptions::default()
    };
    plugin
        .run("trap", &frame, &BTreeMap::new(), &options, &|| false)
        .expect_err("the trap adjustment traps");

    let PluginStatus::RuntimeDisabled(reason) = installed.status() else {
        panic!("expected a runtime fault, got {:?}", installed.status());
    };
    assert!(reason.contains("crashed"), "{reason}");
    assert!(installed.enabled_plugin().is_none());
}

fn plugin_edit(instance_id: &str, plugin_id: &str, version: &str) -> PluginEdit {
    PluginEdit {
        instance_id: instance_id.to_owned(),
        plugin_id: plugin_id.to_owned(),
        contribution: "gain".to_owned(),
        plugin_version: version.to_owned(),
        enabled: true,
        params: BTreeMap::new(),
    }
}

#[test]
fn a_recipe_is_warned_about_missing_and_other_version_plugins() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    let registry = discover(plugins.path(), &AppSettings::default());

    let mut recipe = EditRecipe::default();
    assert!(registry.check_recipe(&recipe).is_empty());
    recipe.plugins.extend([
        plugin_edit("same", "test.fixture", "0.1.0"),
        plugin_edit("old", "test.fixture", "0.0.9"),
        plugin_edit("gone", "not.installed", "1.0"),
        // Said once per plugin and version.
        plugin_edit("gone-again", "not.installed", "1.0"),
        plugin_edit("old-again", "test.fixture", "0.0.9"),
    ]);
    let mut off = plugin_edit("off", "also.missing", "1.0");
    off.enabled = false;
    recipe.plugins.push(off.clone());

    let warnings = registry.check_recipe(&recipe);
    assert_eq!(
        warnings,
        [
            PluginEditWarning::VersionMismatch {
                plugin_id: "test.fixture".to_owned(),
                recipe_version: "0.0.9".to_owned(),
                installed_version: "0.1.0".to_owned(),
            },
            PluginEditWarning::Missing {
                plugin_id: "not.installed".to_owned(),
            },
        ]
    );
    assert!(warnings[0].still_applies());
    assert!(!warnings[1].still_applies());
    assert!(warnings[0].to_string().contains("0.0.9"));
    assert!(warnings[1].to_string().contains("not installed"));
    // `check_edit` also answers for a switched-off adjustment.
    assert!(registry.check_edit(&off).is_some());
    assert_eq!(registry.check_edit(&recipe.plugins[0]), None);
}

#[test]
fn a_recipe_is_warned_about_a_plugin_that_is_turned_off() {
    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    let mut settings = AppSettings::default();
    settings.set_plugin_enabled("test.fixture", false);
    let registry = discover(plugins.path(), &settings);

    let recipe = EditRecipe {
        plugins: vec![plugin_edit("same", "test.fixture", "0.1.0")],
        ..EditRecipe::default()
    };
    let warnings = registry.check_recipe(&recipe);
    assert_eq!(
        warnings,
        [PluginEditWarning::Unavailable {
            plugin_id: "test.fixture".to_owned(),
            status: PluginStatus::Disabled,
        }]
    );
    assert!(warnings[0].to_string().contains("turned off"));
}

#[test]
fn the_adjustments_of_running_plugins_are_offered_with_their_defaults() {
    use rohditor_edit::PluginParamValue;

    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    let mut settings = AppSettings::default();
    let mut registry = discover(plugins.path(), &settings);
    let adjustments = registry.adjustments();
    let gain = &adjustments[0];
    assert_eq!(gain.contribution.id, "gain");
    let mut edit = gain.new_edit();
    assert_eq!(edit.params["gain"], PluginParamValue::Number(1.0));
    assert!(!gain.is_changed(&edit));

    // A value of the wrong kind counts as the default; reset puts a real one there.
    let changed = PluginParamValue::Number(2.0);
    edit.params.insert("gain".to_owned(), changed);
    assert!(gain.is_changed(&edit));
    let wrong = PluginParamValue::Toggle(true);
    edit.params.insert("gain".to_owned(), wrong);
    assert!(!gain.is_changed(&edit));
    edit.plugin_version = "0.0.9".to_owned();
    gain.reset(&mut edit);
    assert_eq!(edit, gain.new_edit());

    // Turned off, it is not offered, but the edits that use it still show their controls.
    settings.set_plugin_enabled("test.fixture", false);
    registry.apply(&settings);
    assert!(registry.adjustments().is_empty());
    assert_eq!(registry.adjustment_of(&edit).as_ref(), Some(gain));
    edit.contribution = "gone".to_owned();
    assert_eq!(registry.adjustment_of(&edit), None);
}

#[test]
fn a_recipe_is_warned_about_edits_the_installed_plugin_cannot_use() {
    use rohditor_edit::PluginParamValue;

    let plugins = tempfile::tempdir().expect("temporary directory");
    install(plugins.path(), "test.fixture", |manifest| manifest);
    let registry = discover(plugins.path(), &AppSettings::default());
    let reason = |edit: &PluginEdit| match registry.check_edit(edit) {
        Some(PluginEditWarning::Incompatible { reason, .. }) => reason,
        other => panic!("expected incompatible edits, got {other:?}"),
    };
    // Whatever the version: the host skips such an edit.
    let mut edit = plugin_edit("one", "test.fixture", "0.0.9");
    let outside = PluginParamValue::Number(9.0);
    edit.params.insert("gain".to_owned(), outside);
    assert!(reason(&edit).contains("gain"));
    edit.contribution = "gone".to_owned();
    assert!(reason(&edit).contains("gone"));
}
