//! Lifecycle and hostile-input tests for transactional **Plugin** installation.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::GzEncoder;
use rohditor_plugin::{COMPONENT_FILE, Capability, MANIFEST_FILE, Manifest, fingerprint_bundle};
use tar::{Builder as TarBuilder, EntryType, Header};
use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

#[cfg(unix)]
use super::PluginRegistry;
use super::{PluginUpdate, StagedPlugin, remove_plugin, remove_plugin_if_unchanged};
#[cfg(unix)]
use crate::settings::AppSettings;
use crate::staging::Limits;

struct Harness {
    _temp: TempDir,
    root: PathBuf,
    plugins: PathBuf,
    cache: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temporary directory");
        let root = temp.path().to_owned();
        fs::create_dir_all(root.join("sources")).expect("source directory");
        Self {
            plugins: root.join("plugins"),
            cache: root.join("cache"),
            _temp: temp,
            root,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn source(&self, label: &str) -> PathBuf {
        let source = self.root.join("sources").join(label);
        fs::create_dir_all(&source).expect("bundle source");
        source
    }

    /// Copy the real component and manifest fixture, adding nested assets unique to `label`.
    fn fixture_bundle(&self, label: &str, manifest: &str) -> PathBuf {
        let source = self.source(label);
        fs::create_dir_all(source.join("data")).expect("fixture data directory");
        fs::create_dir_all(source.join("assets/nested")).expect("nested assets");
        fs::copy(fixture().join(COMPONENT_FILE), source.join(COMPONENT_FILE))
            .expect("copy component");
        fs::copy(
            fixture().join("data/gain.txt"),
            source.join("data/gain.txt"),
        )
        .expect("copy fixture asset");
        fs::write(source.join(MANIFEST_FILE), manifest).expect("write manifest");
        fs::write(
            source.join(format!("assets/nested/{label}.txt")),
            label.as_bytes(),
        )
        .expect("write labelled asset");
        fs::write(source.join("assets/nested/shared.txt"), label.as_bytes())
            .expect("write shared asset");
        source
    }

    /// A valid data-only bundle needs no component and does not start a Wasm host.
    fn data_bundle(&self, label: &str, id: &str, version: &str, bundle_read: bool) -> PathBuf {
        let source = self.source(label);
        fs::create_dir_all(source.join("presets/nested")).expect("nested presets");
        fs::write(
            source.join(MANIFEST_FILE),
            data_manifest(id, version, bundle_read),
        )
        .expect("write manifest");
        fs::write(
            source.join(format!("presets/nested/{label}.txt")),
            label.as_bytes(),
        )
        .expect("write labelled data");
        fs::write(source.join("presets/nested/shared.txt"), label.as_bytes())
            .expect("write shared data");
        source
    }

    fn stage(&self, source: &Path) -> Result<StagedPlugin, String> {
        StagedPlugin::stage(source, &self.plugins, Some(&self.cache), None)
    }

    fn stage_update(&self, source: &Path, update: PluginUpdate) -> Result<StagedPlugin, String> {
        StagedPlugin::stage(source, &self.plugins, Some(&self.cache), Some(update))
    }

    fn install(&self, source: &Path) -> Manifest {
        self.stage(source)
            .expect("stage plugin")
            .commit(&self.plugins)
            .expect("commit plugin")
    }

    /// Construct the update from the currently installed manifest, or `None` if it is broken.
    fn update(&self, id: &str) -> PluginUpdate {
        let manifest = Manifest::read(&self.plugins.join(id)).ok();
        PluginUpdate {
            id: id.to_owned(),
            broken: manifest.is_none(),
            manifest,
        }
    }
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/test-plugin")
}

fn fixture_manifest() -> String {
    fs::read_to_string(fixture().join(MANIFEST_FILE)).expect("read fixture manifest")
}

fn data_manifest(id: &str, version: &str, bundle_read: bool) -> String {
    let capabilities = if bundle_read {
        "capabilities = [\"bundle-read\"]\n"
    } else {
        ""
    };
    format!(
        "id = \"{id}\"\n\
         name = \"Data fixture\"\n\
         version = \"{version}\"\n\
         api_version = \"0.1\"\n\
         {capabilities}\n\
         [[presets]]\n\
         id = \"pack\"\n\
         path = \"presets\"\n"
    )
}

/// `StagedPlugin` deliberately has no `Debug` implementation, so `Result::expect_err` cannot
/// be used for staging failures.
fn expect_stage_error(result: Result<StagedPlugin, String>, case: &str) -> String {
    match result {
        Ok(staged) => {
            drop(staged);
            panic!("{case}: candidate unexpectedly staged");
        }
        Err(error) => error,
    }
}

fn entry_names(directory: &Path) -> Vec<String> {
    let mut names = match fs::read_dir(directory) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("could not read {}: {error}", directory.display()),
    };
    names.sort();
    names
}

fn assert_no_hidden_work_dirs(directory: &Path) {
    let hidden = entry_names(directory)
        .into_iter()
        .filter(|name| name.starts_with('.'))
        .collect::<Vec<_>>();
    assert!(hidden.is_empty(), "leftover work directories: {hidden:?}");
}

#[derive(Debug, Clone, Copy)]
enum SourceKind {
    Folder,
    Zip,
    TarGz,
}

impl SourceKind {
    const ALL: [Self; 3] = [Self::Folder, Self::Zip, Self::TarGz];
    const ARCHIVES: [Self; 2] = [Self::Zip, Self::TarGz];

    fn label(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Zip => "zip",
            Self::TarGz => "tar-gz",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
        }
    }

    fn materialize(self, harness: &Harness, source: &Path) -> PathBuf {
        match self {
            Self::Folder => source.to_owned(),
            Self::Zip | Self::TarGz => {
                let archive = harness.path(&format!("candidate.{}", self.extension()));
                let entries = archive_entries(source, "arbitrary-root");
                write_archive(self, &archive, &entries);
                archive
            }
        }
    }
}

enum ArchiveEntry {
    File(String, Vec<u8>),
    /// A raw name preserves traversal components that `tar::Builder` would otherwise reject.
    /// ZIP tests use the same variant with UTF-8 names.
    RawFile(Vec<u8>, Vec<u8>),
    Symlink(String, String),
}

fn archive_entries(source: &Path, root: &str) -> Vec<ArchiveEntry> {
    fn visit(source: &Path, directory: &Path, root: &str, entries: &mut Vec<ArchiveEntry>) {
        let mut children = fs::read_dir(directory)
            .expect("read bundle source")
            .collect::<Result<Vec<_>, _>>()
            .expect("read source entry");
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let path = child.path();
            let file_type = child.file_type().expect("source file type");
            if file_type.is_dir() {
                visit(source, &path, root, entries);
            } else {
                assert!(
                    file_type.is_file(),
                    "unexpected source file {}",
                    path.display()
                );
                let relative = path
                    .strip_prefix(source)
                    .expect("source prefix")
                    .to_str()
                    .expect("UTF-8 source path")
                    .replace('\\', "/");
                entries.push(ArchiveEntry::File(
                    format!("{root}/{relative}"),
                    fs::read(&path).expect("read source file"),
                ));
            }
        }
    }

    let mut entries = Vec::new();
    visit(source, source, root, &mut entries);
    entries
}

fn write_zip_file(zip: &mut ZipWriter<File>, name: &str, contents: &[u8]) {
    zip.start_file(name, SimpleFileOptions::default())
        .expect("ZIP file");
    zip.write_all(contents).expect("ZIP contents");
}

fn write_archive(kind: SourceKind, path: &Path, entries: &[ArchiveEntry]) {
    match kind {
        SourceKind::Zip => {
            let mut zip = ZipWriter::new(File::create(path).expect("create ZIP"));
            for entry in entries {
                match entry {
                    ArchiveEntry::File(name, contents) => write_zip_file(&mut zip, name, contents),
                    ArchiveEntry::RawFile(name, contents) => write_zip_file(
                        &mut zip,
                        std::str::from_utf8(name).expect("UTF-8 ZIP name"),
                        contents,
                    ),
                    ArchiveEntry::Symlink(name, target) => {
                        zip.add_symlink(name, target, SimpleFileOptions::default())
                            .expect("ZIP symlink");
                    }
                }
            }
            zip.finish().expect("finish ZIP");
        }
        SourceKind::TarGz => {
            let encoder = GzEncoder::new(
                File::create(path).expect("create TAR.GZ"),
                Compression::default(),
            );
            let mut tar = TarBuilder::new(encoder);
            for entry in entries {
                match entry {
                    ArchiveEntry::File(name, contents) => {
                        let mut header = Header::new_gnu();
                        header.set_entry_type(EntryType::Regular);
                        header.set_size(contents.len() as u64);
                        header.set_mode(0o644);
                        tar.append_data(&mut header, name.as_str(), contents.as_slice())
                            .expect("TAR file");
                    }
                    ArchiveEntry::RawFile(name, contents) => {
                        let mut header = Header::new_gnu();
                        header.set_entry_type(EntryType::Regular);
                        header.set_size(contents.len() as u64);
                        header.set_mode(0o644);
                        let header_name = &mut header.as_old_mut().name;
                        assert!(name.len() <= header_name.len());
                        header_name.fill(0);
                        header_name[..name.len()].copy_from_slice(name);
                        header.set_cksum();
                        tar.append(&header, contents.as_slice())
                            .expect("raw TAR file");
                    }
                    ArchiveEntry::Symlink(name, target) => {
                        let mut header = Header::new_gnu();
                        header.set_entry_type(EntryType::Symlink);
                        header.set_size(0);
                        header.set_mode(0o777);
                        header.set_link_name(target).expect("symlink target");
                        tar.append_data(&mut header, name.as_str(), io::empty())
                            .expect("TAR symlink");
                    }
                }
            }
            let encoder = tar.into_inner().expect("finish TAR");
            encoder.finish().expect("finish gzip");
        }
        SourceKind::Folder => panic!("a folder is not an archive"),
    }
}

#[test]
fn folder_zip_and_tar_gz_install_under_the_manifest_id_with_nested_assets() {
    for kind in SourceKind::ALL {
        let harness = Harness::new();
        let source = harness.fixture_bundle(kind.label(), &fixture_manifest());
        let candidate = kind.materialize(&harness, &source);

        let staged = harness
            .stage(&candidate)
            .unwrap_or_else(|error| panic!("{kind:?}: {error}"));
        assert!(!staged.is_update(), "{kind:?}");
        assert_eq!(staged.previous_version(), None, "{kind:?}");
        assert_eq!(staged.manifest().id, "test.fixture", "{kind:?}");
        let manifest = staged
            .commit(&harness.plugins)
            .unwrap_or_else(|error| panic!("{kind:?}: {error}"));
        assert_eq!(manifest.id, "test.fixture");

        let installed = harness.plugins.join("test.fixture");
        assert_eq!(
            fs::read(installed.join(COMPONENT_FILE)).expect("installed component"),
            fs::read(fixture().join(COMPONENT_FILE)).expect("fixture component"),
            "{kind:?}"
        );
        assert_eq!(
            fs::read(installed.join("data/gain.txt")).expect("installed fixture asset"),
            fs::read(fixture().join("data/gain.txt")).expect("fixture asset"),
            "{kind:?}"
        );
        assert_eq!(
            fs::read(installed.join(format!("assets/nested/{}.txt", kind.label())))
                .expect("nested asset"),
            kind.label().as_bytes().to_vec(),
            "{kind:?}"
        );
        assert_eq!(
            entry_names(&harness.plugins),
            ["test.fixture"],
            "{kind:?}: the source root name must not become the destination"
        );
    }
}

#[test]
fn a_data_only_manifest_installs_without_a_component() {
    let harness = Harness::new();
    let source = harness.data_bundle("data", "data.only", "1.0.0", false);
    assert!(!source.join(COMPONENT_FILE).exists());

    let staged = harness.stage(&source).expect("stage data-only plugin");
    assert!(staged.manifest().adjustments.is_empty());
    let manifest = staged.commit(&harness.plugins).expect("install data-only");
    assert_eq!(manifest.id, "data.only");
    let installed = harness.plugins.join("data.only");
    assert!(!installed.join(COMPONENT_FILE).exists());
    assert_eq!(
        fs::read(installed.join("presets/nested/data.txt")).expect("nested data"),
        b"data"
    );
}

#[test]
fn duplicate_installs_and_mismatched_or_missing_updates_are_rejected() {
    let harness = Harness::new();
    let original = harness.data_bundle("old", "test.fixture", "1.0.0", false);
    harness.install(&original);
    let installed = harness.plugins.join("test.fixture");
    let old_manifest = fs::read(installed.join(MANIFEST_FILE)).expect("old manifest");

    let duplicate = harness.data_bundle("duplicate", "test.fixture", "2.0.0", false);
    let error = expect_stage_error(harness.stage(&duplicate), "duplicate install");
    assert!(error.contains("already installed"), "{error}");
    assert_eq!(
        fs::read(installed.join(MANIFEST_FILE)).expect("unchanged manifest"),
        old_manifest
    );

    let mismatched = harness.data_bundle("mismatch", "other.plugin", "2.0.0", false);
    let error = expect_stage_error(
        harness.stage_update(&mismatched, harness.update("test.fixture")),
        "mismatched update",
    );
    assert!(error.contains("does not match"), "{error}");

    let updated = harness.data_bundle("new", "test.fixture", "2.0.0", false);
    let staged = harness
        .stage_update(&updated, harness.update("test.fixture"))
        .expect("stage matching update");
    assert!(staged.is_update());
    assert_eq!(staged.previous_version(), Some("1.0.0"));
    assert_eq!(
        staged
            .commit(&harness.plugins)
            .expect("commit update")
            .version,
        "2.0.0"
    );
    assert!(!installed.join("presets/nested/old.txt").exists());
    assert_eq!(
        fs::read(installed.join("presets/nested/new.txt")).expect("new bundle asset"),
        b"new"
    );

    let missing = Harness::new();
    let candidate = missing.data_bundle("candidate", "missing.plugin", "2.0.0", false);
    let update = PluginUpdate {
        id: "missing.plugin".to_owned(),
        broken: false,
        manifest: Some(
            Manifest::parse(&data_manifest("missing.plugin", "1.0.0", false))
                .expect("previous manifest"),
        ),
    };
    let error = expect_stage_error(
        missing.stage_update(&candidate, update),
        "update without an installed destination",
    );
    assert!(error.contains("no plugin"), "{error}");
    assert_no_hidden_work_dirs(&harness.plugins);
    assert_no_hidden_work_dirs(&missing.plugins);
}

#[test]
fn invalid_updates_preserve_the_old_bundle_and_a_valid_update_then_replaces_it() {
    let harness = Harness::new();
    let original = harness.fixture_bundle("old", &fixture_manifest());
    harness.install(&original);
    let installed = harness.plugins.join("test.fixture");
    let old_manifest = fs::read(installed.join(MANIFEST_FILE)).expect("old manifest");
    let old_wasm = fs::read(installed.join(COMPONENT_FILE)).expect("old component");
    let update = harness.update("test.fixture");
    let assert_old = || {
        assert_eq!(
            fs::read(installed.join(MANIFEST_FILE)).expect("installed manifest"),
            old_manifest
        );
        assert_eq!(
            fs::read(installed.join(COMPONENT_FILE)).expect("installed component"),
            old_wasm
        );
        assert_no_hidden_work_dirs(&harness.plugins);
    };

    let bad_manifest = harness.fixture_bundle("bad-manifest", "id = [");
    let error = expect_stage_error(
        harness.stage_update(&bad_manifest, update.clone()),
        "invalid manifest update",
    );
    assert!(error.contains("manifest"), "{error}");
    assert_old();

    let new_manifest = fixture_manifest().replace("version = \"0.1.0\"", "version = \"0.2.0\"");
    let bad_wasm = harness.fixture_bundle("bad-wasm", &new_manifest);
    fs::write(bad_wasm.join(COMPONENT_FILE), b"not wasm").expect("break component");
    let error = expect_stage_error(
        harness.stage_update(&bad_wasm, update.clone()),
        "invalid Wasm update",
    );
    assert!(error.contains("cannot be compiled"), "{error}");
    assert_old();

    let valid = harness.fixture_bundle("new", &new_manifest);
    let staged = harness
        .stage_update(&valid, update)
        .expect("stage valid update");
    assert_eq!(staged.previous_version(), Some("0.1.0"));
    staged
        .commit(&harness.plugins)
        .expect("commit valid update");
    assert_eq!(
        fs::read(installed.join(MANIFEST_FILE)).expect("new manifest"),
        new_manifest.as_bytes()
    );
    assert_eq!(
        fs::read(installed.join(COMPONENT_FILE)).expect("new component"),
        fs::read(fixture().join(COMPONENT_FILE)).expect("fixture component")
    );
    assert!(!installed.join("assets/nested/old.txt").exists());
    assert!(installed.join("assets/nested/new.txt").is_file());
    assert_eq!(entry_names(&harness.plugins), ["test.fixture"]);
}

#[test]
fn capability_delta_reviews_only_new_capabilities() {
    let harness = Harness::new();
    let original = harness.data_bundle("old", "test.fixture", "1.0.0", false);
    harness.install(&original);
    let all = BTreeSet::from([Capability::BundleRead]);

    let updated = harness.data_bundle("new", "test.fixture", "2.0.0", true);
    let staged = harness
        .stage_update(&updated, harness.update("test.fixture"))
        .expect("stage capability update");
    assert_eq!(staged.added_capabilities(), &all);
    staged
        .commit(&harness.plugins)
        .expect("commit capability update");

    let unchanged = harness.data_bundle("same", "test.fixture", "3.0.0", true);
    let staged = harness
        .stage_update(&unchanged, harness.update("test.fixture"))
        .expect("stage unchanged capabilities");
    assert!(staged.added_capabilities().is_empty());
    assert_eq!(staged.previous_version(), Some("2.0.0"));
    drop(staged);
    assert_no_hidden_work_dirs(&harness.plugins);
}

#[test]
fn installs_and_broken_previous_manifests_conservatively_review_all_capabilities() {
    let all = BTreeSet::from([Capability::BundleRead]);

    let install = Harness::new();
    let candidate = install.data_bundle("new", "test.fixture", "1.0.0", true);
    let staged = install.stage(&candidate).expect("stage install");
    assert!(!staged.is_update());
    assert_eq!(staged.previous_version(), None);
    assert_eq!(staged.added_capabilities(), &all);
    drop(staged);
    assert!(entry_names(&install.plugins).is_empty());

    let broken = Harness::new();
    let installed = broken.plugins.join("broken.plugin");
    fs::create_dir_all(&installed).expect("broken installed bundle");
    fs::write(installed.join(MANIFEST_FILE), "id = [").expect("break old manifest");
    let old_manifest = fs::read(installed.join(MANIFEST_FILE)).expect("broken manifest");
    let candidate = broken.data_bundle("new", "broken.plugin", "2.0.0", true);
    let staged = broken
        .stage_update(&candidate, broken.update("broken.plugin"))
        .expect("stage update with broken previous manifest");
    assert!(staged.is_update());
    assert_eq!(staged.previous_version(), None);
    assert_eq!(staged.added_capabilities(), &all);
    drop(staged);
    assert_eq!(
        fs::read(installed.join(MANIFEST_FILE)).expect("unchanged broken manifest"),
        old_manifest
    );
    assert_no_hidden_work_dirs(&broken.plugins);
}

#[test]
fn archives_reject_traversal_through_the_installer() {
    for kind in SourceKind::ARCHIVES {
        let harness = Harness::new();
        let manifest = data_manifest("test.fixture", "1.0.0", false);
        for (index, name) in ["../escape", "bundle/../../escape", "bundle\\..\\escape"]
            .into_iter()
            .enumerate()
        {
            let archive = harness.path(&format!("unsafe-{index}.{}", kind.extension()));
            write_archive(
                kind,
                &archive,
                &[
                    ArchiveEntry::File(
                        format!("bundle/{MANIFEST_FILE}"),
                        manifest.as_bytes().to_vec(),
                    ),
                    ArchiveEntry::RawFile(name.as_bytes().to_vec(), b"evil".to_vec()),
                ],
            );
            let error = expect_stage_error(harness.stage(&archive), name);
            assert!(error.contains("unsafe path"), "{name}: {error}");
            assert!(!harness.path("escape").exists(), "{name}");
            assert_no_hidden_work_dirs(&harness.plugins);
        }
    }
}

#[test]
fn archives_reject_symlinks_through_the_installer() {
    for kind in SourceKind::ARCHIVES {
        let harness = Harness::new();
        let outside = harness.path("outside");
        fs::write(&outside, b"secret").expect("outside file");
        let archive = harness.path(&format!("symlink.{}", kind.extension()));
        write_archive(
            kind,
            &archive,
            &[
                ArchiveEntry::File(
                    format!("bundle/{MANIFEST_FILE}"),
                    data_manifest("test.fixture", "1.0.0", false).into_bytes(),
                ),
                ArchiveEntry::Symlink(
                    "bundle/assets/link".to_owned(),
                    outside.to_string_lossy().into_owned(),
                ),
            ],
        );

        let error = expect_stage_error(harness.stage(&archive), "archive symlink");
        assert!(error.contains("symbolic link"), "{kind:?}: {error}");
        assert_eq!(fs::read(&outside).expect("outside file"), b"secret");
        assert_no_hidden_work_dirs(&harness.plugins);
    }
}

#[cfg(unix)]
#[test]
fn local_folder_and_root_symlinks_are_rejected() {
    let harness = Harness::new();
    let outside = harness.path("outside");
    fs::write(&outside, b"secret").expect("outside file");

    let real = harness.data_bundle("real", "test.fixture", "1.0.0", false);
    let root_link = harness.path("root-link");
    std::os::unix::fs::symlink(&real, &root_link).expect("root symlink");
    let error = expect_stage_error(harness.stage(&root_link), "root symlink");
    assert!(error.contains("symbolic link"), "{error}");

    let nested = harness.data_bundle("nested", "test.fixture", "1.0.0", false);
    std::os::unix::fs::symlink(&outside, nested.join("presets/nested/link"))
        .expect("nested symlink");
    let error = expect_stage_error(harness.stage(&nested), "nested symlink");
    assert!(error.contains("symbolic link"), "{error}");
    assert_eq!(fs::read(&outside).expect("outside file"), b"secret");
    assert_no_hidden_work_dirs(&harness.plugins);
}

#[cfg(unix)]
#[test]
fn a_broken_bundle_with_a_manifest_symlink_can_be_updated() {
    let harness = Harness::new();
    let target = harness.plugins.join("broken.pack");
    fs::create_dir_all(&target).expect("broken bundle");
    let outside = harness.path("outside-manifest");
    fs::write(&outside, data_manifest("broken.pack", "1.0.0", false)).expect("outside manifest");
    std::os::unix::fs::symlink(&outside, target.join(MANIFEST_FILE)).expect("manifest symlink");
    let registry = PluginRegistry::discover(
        Some(&harness.plugins),
        Some(&harness.cache),
        &AppSettings::default(),
    );
    let installed = registry
        .get("broken.pack")
        .expect("broken plugin is listed");
    assert!(installed.manifest().is_none());
    let update = PluginUpdate::new(installed);
    assert!(update.manifest.is_none());

    let candidate = harness.data_bundle("candidate", "broken.pack", "2.0.0", true);
    let staged = harness
        .stage_update(&candidate, update)
        .expect("broken bundles can be repaired");
    assert!(
        staged
            .added_capabilities()
            .contains(&Capability::BundleRead),
        "a broken old manifest reviews every candidate capability"
    );
    let manifest = staged.commit(&harness.plugins).expect("install repair");
    assert_eq!(manifest.version, "2.0.0");
    let metadata = fs::symlink_metadata(target.join(MANIFEST_FILE)).expect("new manifest");
    assert!(metadata.file_type().is_file() && !metadata.file_type().is_symlink());
}

#[cfg(unix)]
#[test]
fn a_broken_bundle_with_links_and_special_files_can_be_removed() {
    let harness = Harness::new();
    let target = harness.plugins.join("broken.pack");
    fs::create_dir_all(&target).expect("broken bundle");
    let outside = harness.path("outside-manifest");
    fs::write(&outside, data_manifest("broken.pack", "1.0.0", false)).expect("outside manifest");
    std::os::unix::fs::symlink(&outside, target.join(MANIFEST_FILE)).expect("manifest symlink");
    let status = std::process::Command::new("mkfifo")
        .arg(target.join("fifo"))
        .status()
        .expect("run mkfifo");
    assert!(status.success());
    let registry = PluginRegistry::discover(
        Some(&harness.plugins),
        Some(&harness.cache),
        &AppSettings::default(),
    );
    let installed = registry
        .get("broken.pack")
        .expect("broken plugin is listed");
    let fingerprint = installed
        .fingerprint()
        .expect("identity hashing does not follow links or open a FIFO");
    remove_plugin_if_unchanged(&harness.plugins, "broken.pack", &fingerprint)
        .expect("broken bundles can be removed");
    assert!(!target.exists());
}

#[test]
fn tiny_limits_reject_entry_counts_and_real_payload_bytes_for_every_source() {
    for kind in SourceKind::ALL {
        let harness = Harness::new();
        let source = harness.data_bundle("limits", "test.fixture", "1.0.0", false);
        let candidate = kind.materialize(&harness, &source);

        let few = Limits {
            entries: 1,
            bytes: 1024 * 1024,
        };
        let error = expect_stage_error(
            StagedPlugin::stage_with_limits(
                &candidate,
                &harness.plugins,
                Some(&harness.cache),
                None,
                few,
            ),
            "entry limit",
        );
        assert!(
            error.contains("more than the 1 allowed"),
            "{kind:?}: {error}"
        );
        assert_no_hidden_work_dirs(&harness.plugins);

        // The fixture is only a few hundred bytes; no large payload is needed to exceed this.
        let small = Limits {
            entries: 64,
            bytes: 8,
        };
        let error = expect_stage_error(
            StagedPlugin::stage_with_limits(
                &candidate,
                &harness.plugins,
                Some(&harness.cache),
                None,
                small,
            ),
            "byte limit",
        );
        assert!(error.contains("more than 8 bytes"), "{kind:?}: {error}");
        assert!(!harness.plugins.join("test.fixture").exists());
        assert_no_hidden_work_dirs(&harness.plugins);
    }
}

#[test]
fn an_unsupported_source_extension_is_rejected() {
    let harness = Harness::new();
    let source = harness.path("plugin.rar");
    fs::write(&source, b"not a supported archive").expect("unsupported source");
    let error = expect_stage_error(harness.stage(&source), "unsupported extension");
    assert!(
        error.contains("not a plugin folder, .zip or .tar.gz"),
        "{error}"
    );
    assert_no_hidden_work_dirs(&harness.plugins);
}

#[cfg(unix)]
#[test]
fn fifo_sources_are_rejected_before_opening() {
    let harness = Harness::new();
    let source = harness.path("fifo.zip");
    let status = std::process::Command::new("mkfifo")
        .arg(&source)
        .status()
        .expect("run mkfifo");
    assert!(status.success());
    let error = expect_stage_error(harness.stage(&source), "FIFO source");
    assert!(error.contains("not a regular file"), "{error}");
    assert_no_hidden_work_dirs(&harness.plugins);
}

#[test]
fn installed_and_broken_direct_children_can_be_removed_without_id_escape() {
    let harness = Harness::new();
    let source = harness.data_bundle("installed", "installed.plugin", "1.0.0", false);
    harness.install(&source);
    let installed = harness.plugins.join("installed.plugin");
    assert_eq!(
        remove_plugin(&harness.plugins, "installed.plugin").expect("remove installed"),
        installed
    );
    assert!(!installed.exists());

    let broken = harness.plugins.join("broken.plugin");
    fs::create_dir_all(broken.join("nested")).expect("broken bundle");
    fs::write(broken.join(MANIFEST_FILE), "not valid TOML").expect("broken manifest");
    fs::write(broken.join("nested/asset"), b"partial").expect("partial asset");
    assert_eq!(
        remove_plugin(&harness.plugins, "broken.plugin").expect("remove broken"),
        broken
    );
    assert!(!broken.exists());

    let outside = harness.path("outside");
    fs::create_dir_all(&outside).expect("outside directory");
    fs::write(outside.join("sentinel"), b"safe").expect("outside sentinel");
    let unsafe_ids = vec![
        String::new(),
        ".".to_owned(),
        "..".to_owned(),
        ".hidden".to_owned(),
        "../outside".to_owned(),
        "..\\outside".to_owned(),
        "safe/../outside".to_owned(),
        "C:.outside".to_owned(),
        outside.to_string_lossy().into_owned(),
    ];
    for id in unsafe_ids {
        let error = remove_plugin(&harness.plugins, &id).expect_err("unsafe id");
        assert!(error.contains("unsafe plugin id"), "{id:?}: {error}");
        assert_eq!(
            fs::read(outside.join("sentinel")).expect("outside sentinel"),
            b"safe",
            "{id:?}"
        );
    }
    assert!(entry_names(&harness.plugins).is_empty());
}

#[test]
fn commit_rechecks_destination_existence() {
    let install = Harness::new();
    let candidate = install.data_bundle("new", "race.plugin", "1.0.0", false);
    let staged = install.stage(&candidate).expect("stage install");
    let target = install.plugins.join("race.plugin");
    fs::create_dir_all(&target).expect("competing destination");
    fs::write(target.join("sentinel"), b"do not overwrite").expect("sentinel");
    let error = staged
        .commit(&install.plugins)
        .expect_err("destination appeared");
    assert!(error.contains("already installed"), "{error}");
    assert_eq!(
        fs::read(target.join("sentinel")).expect("sentinel"),
        b"do not overwrite"
    );
    assert_no_hidden_work_dirs(&install.plugins);

    let update = Harness::new();
    let original = update.data_bundle("old", "race.plugin", "1.0.0", false);
    update.install(&original);
    let candidate = update.data_bundle("new", "race.plugin", "2.0.0", false);
    let staged = update
        .stage_update(&candidate, update.update("race.plugin"))
        .expect("stage update");
    let target = update.plugins.join("race.plugin");
    remove_plugin(&update.plugins, "race.plugin").expect("remove destination");
    let error = staged
        .commit(&update.plugins)
        .expect_err("destination disappeared");
    assert!(error.contains("no plugin"), "{error}");
    assert!(!target.exists());
    assert_no_hidden_work_dirs(&update.plugins);
}

#[test]
fn a_competing_update_is_not_overwritten_at_commit() {
    let harness = Harness::new();
    let original = harness.data_bundle("old", "race.plugin", "1.0.0", false);
    harness.install(&original);
    let candidate = harness.data_bundle("new", "race.plugin", "2.0.0", false);
    let staged = harness
        .stage_update(&candidate, harness.update("race.plugin"))
        .expect("stage first update");

    // Another review completes while the first candidate is waiting for consent. Its manifest is
    // identical to the original; only payload files differ, so manifest comparison is insufficient.
    remove_plugin(&harness.plugins, "race.plugin").expect("remove old bundle");
    let competing = harness.data_bundle("competing", "race.plugin", "1.0.0", false);
    harness.install(&competing);
    let target = harness.plugins.join("race.plugin");
    let competing_manifest = fs::read(target.join(MANIFEST_FILE)).expect("competing manifest");

    staged
        .commit(&harness.plugins)
        .expect_err("a changed destination must be rejected");
    assert_eq!(
        fs::read(target.join(MANIFEST_FILE)).expect("preserved competing manifest"),
        competing_manifest
    );
    assert!(target.join("presets/nested/competing.txt").is_file());
    assert!(!target.join("presets/nested/new.txt").exists());
    assert_no_hidden_work_dirs(&harness.plugins);
}

#[test]
fn removal_rechecks_the_whole_bundle_fingerprint() {
    let harness = Harness::new();
    let original = harness.data_bundle("old", "race.plugin", "1.0.0", false);
    harness.install(&original);
    let installed = harness.plugins.join("race.plugin");
    let expected = fingerprint_bundle(&installed).expect("installed fingerprint");

    // Keep the manifest identical but change a payload after review.
    fs::write(
        installed.join("presets/nested/old.txt"),
        "competing payload",
    )
    .expect("change payload");
    let error = remove_plugin_if_unchanged(&harness.plugins, "race.plugin", &expected)
        .expect_err("changed payload must be preserved");
    assert!(error.contains("changed during review"), "{error}");
    assert!(installed.exists());

    let current = fingerprint_bundle(&installed).expect("current fingerprint");
    remove_plugin_if_unchanged(&harness.plugins, "race.plugin", &current)
        .expect("unchanged removal succeeds");
    assert!(!installed.exists());
}

#[test]
fn dropping_a_staged_update_preserves_the_installed_bundle_and_cleans_staging() {
    let harness = Harness::new();
    let original = harness.data_bundle("old", "test.fixture", "1.0.0", false);
    harness.install(&original);
    let installed = harness.plugins.join("test.fixture");
    let old_manifest = fs::read(installed.join(MANIFEST_FILE)).expect("old manifest");
    let candidate = harness.data_bundle("new", "test.fixture", "2.0.0", true);

    let staged = harness
        .stage_update(&candidate, harness.update("test.fixture"))
        .expect("stage update");
    assert!(
        entry_names(&harness.plugins)
            .iter()
            .any(|name| name.starts_with(".install-")),
        "the candidate should be in hidden staging before drop"
    );
    drop(staged);

    assert_eq!(
        fs::read(installed.join(MANIFEST_FILE)).expect("unchanged manifest"),
        old_manifest
    );
    assert!(installed.join("presets/nested/old.txt").is_file());
    assert!(!installed.join("presets/nested/new.txt").exists());
    assert_eq!(entry_names(&harness.plugins), ["test.fixture"]);
}
