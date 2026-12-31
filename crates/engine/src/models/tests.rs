//! Tests of the model registry: `.dtmodel` imports (valid, corrupt, Zip Slip, oversized),
//! atomic replacement, Rohditor's own models, active model choice and removal.

mod active_demosaic;
mod plugin_packs;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rohditor_neural::ModelFile;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::archive::Limits;
use super::*;

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

/// A temporary data directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let sequence = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "rohditor-models-{label}-{}-{sequence}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&path));
        std::fs::create_dir_all(&path).expect("scratch");
        Self(path)
    }

    fn registry(&self) -> ModelRegistry {
        ModelRegistry::new(&self.0.join("data"))
    }

    /// Write a `.dtmodel` archive of `entries` (name, contents).
    fn archive(&self, name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
        let path = self.0.join(name);
        let mut zip = ZipWriter::new(std::fs::File::create(&path).expect("archive"));
        for (entry, contents) in entries {
            if let Some(folder) = entry.strip_suffix('/') {
                zip.add_directory(folder, SimpleFileOptions::default())
                    .expect("folder");
            } else {
                zip.start_file(*entry, SimpleFileOptions::default())
                    .expect("entry");
                zip.write_all(contents).expect("contents");
            }
        }
        zip.finish().expect("finish");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

/// `rohditor-neural`'s test model: one input and one output, so it loads as any of them.
fn tiny_model() -> Vec<u8> {
    std::fs::read(tiny_model_path()).expect("tiny.onnx")
}

fn tiny_model_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../neural/tests/data/tiny.onnx")
}

fn rawdenoise_config(id: &str, version: &str) -> String {
    format!(
        r#"{{
            "id": "{id}",
            "name": "raw denoise {id}",
            "description": "a bayer_v1 raw denoiser",
            "task": "rawdenoise",
            "arch": "utnet2",
            "backend": "onnx",
            "version": "{version}",
            "tiling": true,
            "model_card": {{ "license": "GPL-3.0", "author": "Someone" }},
            "attributes": {{
                "input_sizes": [512],
                "model_bayer": {{ "input_kind": "bayer_v1", "wb_norm": "none" }}
            }}
        }}"#
    )
}

const UPSCALE_CONFIG: &str = r#"{
    "id": "upscale-bsrgan",
    "name": "upscale bsrgan",
    "description": "BSRGAN 2x blind super-resolution",
    "task": "upscale",
    "arch": "bsrgan",
    "backend": "onnx",
    "version": "1.0",
    "tiling": true,
    "attributes": { "model_x2": { "input_sizes": [512] } }
}"#;

/// The names in the models directory, hidden ones included.
fn models_directory_entries(registry: &ModelRegistry) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(registry.directory())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn version_of(registry: &ModelRegistry, id: &str) -> Option<String> {
    registry
        .list()
        .models
        .into_iter()
        .find(|model| model.id == id)
        .and_then(|model| model.manifest().map(|manifest| manifest.version.clone()))
}

#[test]
fn a_valid_package_is_installed_listed_and_loads_as_the_demosaic() {
    let scratch = Scratch::new("valid");
    let registry = scratch.registry();
    let config = rawdenoise_config("rawdenoise-nind", "1.0");
    let tiny = tiny_model();
    let archive = scratch.archive(
        "nind.dtmodel",
        &[
            ("rawdenoise-nind/", b""),
            ("rawdenoise-nind/config.json", config.as_bytes()),
            ("rawdenoise-nind/model_bayer.onnx", &tiny),
            ("rawdenoise-nind/LICENSE", b"GPL-3.0"),
        ],
    );
    let installed = registry.install(&archive).expect("install");
    assert_eq!(installed.id, "rawdenoise-nind");
    assert_eq!(installed.role, ModelRole::Demosaic);
    assert_eq!(installed.path, registry.directory().join("rawdenoise-nind"));
    assert_eq!(
        installed.card().and_then(|card| card.license.as_deref()),
        Some("GPL-3.0")
    );
    assert_eq!(
        models_directory_entries(&registry),
        ["rawdenoise-nind"],
        "no staging directory is left behind"
    );

    let listing = registry.list();
    assert_eq!(listing.models, std::slice::from_ref(&installed));
    assert!(listing.broken.is_empty());
    let active = registry
        .active(ModelRole::Demosaic, &AppSettings::default())
        .expect("the only demosaic model is active");
    assert_eq!(active.id, "rawdenoise-nind");
    let mut settings = AppSettings::default();
    settings.set_cpu_only(true);
    let demosaicer = load_installed(Some(&scratch.0.join("data")), &settings).expect("loads");
    assert!(matches!(
        demosaicer.contract(),
        rohditor_neural::NeuralDemosaicContract::BayerV1(_)
    ));
}

#[test]
fn an_upscale_package_serves_the_upscale_role() {
    let scratch = Scratch::new("upscale");
    let registry = scratch.registry();
    let tiny = tiny_model();
    let archive = scratch.archive(
        "bsrgan.dtmodel",
        &[
            ("upscale-bsrgan/config.json", UPSCALE_CONFIG.as_bytes()),
            ("upscale-bsrgan/model_x2.onnx", &tiny),
        ],
    );
    let installed = registry.install(&archive).expect("install");
    assert_eq!(installed.role, ModelRole::Upscale);
    assert_eq!(
        registry
            .active(ModelRole::Upscale, &AppSettings::default())
            .map(|model| model.id),
        Some("upscale-bsrgan".to_owned())
    );
    assert_eq!(
        registry.active(ModelRole::Demosaic, &AppSettings::default()),
        None
    );
}

#[test]
fn corrupt_archives_and_packages_install_nothing() {
    let scratch = Scratch::new("corrupt");
    let registry = scratch.registry();
    let config = rawdenoise_config("rawdenoise-nind", "1.0");
    let tiny = tiny_model();

    let not_a_zip = scratch.0.join("garbage.dtmodel");
    std::fs::write(&not_a_zip, b"not a zip archive").expect("write");
    let error = registry.install(&not_a_zip).expect_err("not a zip");
    assert!(error.contains("not a .dtmodel archive"), "{error}");

    type ArchiveEntries<'a> = &'a [(&'a str, &'a [u8])];
    let cases: [(&str, ArchiveEntries<'_>, &str); 5] = [
        (
            "the ONNX file is not a model",
            &[
                ("rawdenoise-nind/config.json", config.as_bytes()),
                ("rawdenoise-nind/model_bayer.onnx", b"not onnx"),
            ],
            "not a usable model",
        ),
        (
            "the ONNX file is missing",
            &[("rawdenoise-nind/config.json", config.as_bytes())],
            "model_bayer.onnx",
        ),
        (
            "the manifest is malformed",
            &[
                ("rawdenoise-nind/config.json", b"{ not json"),
                ("rawdenoise-nind/model_bayer.onnx", &tiny),
            ],
            "config.json",
        ),
        (
            "the folder does not match the manifest id",
            &[
                ("other-name/config.json", config.as_bytes()),
                ("other-name/model_bayer.onnx", &tiny),
            ],
            "has the id 'rawdenoise-nind'",
        ),
        (
            "the folder is reserved",
            &[("masks/config.json", config.as_bytes())],
            "reserved",
        ),
    ];
    for (case, entries, expected) in cases {
        let archive = scratch.archive("case.dtmodel", entries);
        let error = registry.install(&archive).expect_err(case);
        assert!(error.contains(expected), "{case}: {error}");
        assert_eq!(registry.list(), ModelListing::default(), "{case}");
        assert!(
            models_directory_entries(&registry).is_empty(),
            "{case}: nothing is left behind"
        );
    }
}

#[test]
fn zip_slip_and_unexpected_layouts_are_refused_before_anything_is_written() {
    let scratch = Scratch::new("slip");
    let registry = scratch.registry();
    let config = rawdenoise_config("rawdenoise-nind", "1.0");
    let cases: [(&str, &str); 7] = [
        ("../evil.onnx", "unsafe path"),
        ("rawdenoise-nind/../../evil.onnx", "unsafe path"),
        ("/etc/evil.onnx", "unsafe path"),
        ("rawdenoise-nind\\..\\evil.onnx", "unsafe path"),
        ("C:/evil.onnx", "unsafe path"),
        ("evil.onnx", "not inside the package's top-level folder"),
        ("rawdenoise-nind/nested/evil.onnx", "nested folder"),
    ];
    for (name, expected) in cases {
        let archive = scratch.archive(
            "slip.dtmodel",
            &[
                ("rawdenoise-nind/config.json", config.as_bytes()),
                (name, b"evil"),
            ],
        );
        let error = registry.install(&archive).expect_err(name);
        assert!(error.contains(expected), "{name}: {error}");
        assert!(models_directory_entries(&registry).is_empty(), "{name}");
    }
    assert!(!scratch.0.join("evil.onnx").exists());
    assert!(!scratch.0.join("data/evil.onnx").exists());

    let two_folders = scratch.archive(
        "two.dtmodel",
        &[
            ("rawdenoise-nind/config.json", config.as_bytes()),
            ("other/model_bayer.onnx", b"x"),
        ],
    );
    let error = registry.install(&two_folders).expect_err("two folders");
    assert!(error.contains("more than one top-level folder"), "{error}");

    let symlink = scratch.0.join("symlink.dtmodel");
    let mut zip = ZipWriter::new(std::fs::File::create(&symlink).expect("archive"));
    zip.start_file("rawdenoise-nind/config.json", SimpleFileOptions::default())
        .expect("entry");
    zip.write_all(config.as_bytes()).expect("contents");
    zip.add_symlink(
        "rawdenoise-nind/model_bayer.onnx",
        "/etc/passwd",
        SimpleFileOptions::default(),
    )
    .expect("symlink");
    zip.finish().expect("finish");
    let error = registry.install(&symlink).expect_err("symlink");
    assert!(error.contains("symbolic link"), "{error}");
    assert!(models_directory_entries(&registry).is_empty());
}

#[test]
fn oversized_archives_are_refused() {
    let scratch = Scratch::new("oversized");
    let registry = scratch.registry();
    let config = rawdenoise_config("rawdenoise-nind", "1.0");
    let tiny = tiny_model();
    let archive = scratch.archive(
        "nind.dtmodel",
        &[
            ("rawdenoise-nind/config.json", config.as_bytes()),
            ("rawdenoise-nind/model_bayer.onnx", &tiny),
        ],
    );
    let small = Limits {
        entries: 64,
        bytes: 1024,
    };
    let error = registry
        .install_package(&archive, small)
        .expect_err("too large");
    assert!(error.contains("unpacks to more than"), "{error}");
    let few = Limits {
        entries: 1,
        bytes: 1 << 30,
    };
    let error = registry
        .install_package(&archive, few)
        .expect_err("too many entries");
    assert!(error.contains("more than the 1 allowed"), "{error}");
    assert!(models_directory_entries(&registry).is_empty());
    // Within the limits, the same archive installs.
    registry
        .install_package(&archive, Limits::DEFAULT)
        .expect("install");
}

#[test]
fn a_package_is_replaced_only_by_a_working_one() {
    let scratch = Scratch::new("replace");
    let registry = scratch.registry();
    let tiny = tiny_model();
    let package = |version: &str, model: &[u8]| {
        let config = rawdenoise_config("rawdenoise-nind", version);
        scratch.archive(
            &format!("nind-{version}.dtmodel"),
            &[
                ("rawdenoise-nind/config.json", config.as_bytes()),
                ("rawdenoise-nind/model_bayer.onnx", model),
            ],
        )
    };
    registry.install(&package("1.0", &tiny)).expect("first");
    assert_eq!(
        version_of(&registry, "rawdenoise-nind").as_deref(),
        Some("1.0")
    );

    registry
        .install(&package("2.0", b"broken"))
        .expect_err("a broken update");
    assert_eq!(
        version_of(&registry, "rawdenoise-nind").as_deref(),
        Some("1.0"),
        "the working package stays"
    );

    registry.install(&package("2.0", &tiny)).expect("update");
    assert_eq!(
        version_of(&registry, "rawdenoise-nind").as_deref(),
        Some("2.0")
    );
    assert_eq!(models_directory_entries(&registry), ["rawdenoise-nind"]);
}

#[test]
fn rohditor_models_install_from_onnx_and_are_preferred_by_default() {
    let scratch = Scratch::new("rohditor");
    let registry = scratch.registry();

    let garbage = scratch.0.join("garbage.onnx");
    std::fs::write(&garbage, b"not a model").expect("write");
    let error = registry.install(&garbage).expect_err("not ONNX");
    assert!(error.contains("not a usable model"), "{error}");
    let error = registry
        .install(&scratch.0.join("model.bin"))
        .expect_err("unknown extension");
    assert!(error.contains("neither a .dtmodel package nor an .onnx model"));
    assert_eq!(registry.list(), ModelListing::default());

    let rohditor = registry.install(&tiny_model_path()).expect("install");
    assert_eq!(rohditor.id, "rohditor-neural-demosaic");
    assert_eq!(
        Some(rohditor.path.clone()),
        registry.rohditor_path(ModelRole::Demosaic)
    );
    assert_eq!(
        ModelFile::read(&rohditor.path).expect("installed").id(),
        ModelFile::read(&tiny_model_path()).expect("fixture").id()
    );

    let config = rawdenoise_config("rawdenoise-nind", "1.0");
    let tiny = tiny_model();
    let archive = scratch.archive(
        "nind.dtmodel",
        &[
            ("rawdenoise-nind/config.json", config.as_bytes()),
            ("rawdenoise-nind/model_bayer.onnx", &tiny),
        ],
    );
    registry.install(&archive).expect("package");

    // Nothing chosen: Rohditor's own model. A choice wins while it is installed.
    let mut settings = AppSettings::default();
    let active = |settings: &AppSettings| {
        registry
            .active(ModelRole::Demosaic, settings)
            .map(|model| model.id)
    };
    assert_eq!(
        active(&settings).as_deref(),
        Some("rohditor-neural-demosaic")
    );
    settings.set_active_model(ModelRole::Demosaic, "rawdenoise-nind".to_owned());
    assert_eq!(active(&settings).as_deref(), Some("rawdenoise-nind"));
    settings.set_active_model(ModelRole::Demosaic, "removed-model".to_owned());
    assert_eq!(
        active(&settings).as_deref(),
        Some("rohditor-neural-demosaic")
    );

    // Without Rohditor's model, the first by id.
    registry.remove("rohditor-neural-demosaic").expect("remove");
    assert!(!rohditor.path.exists());
    assert_eq!(active(&settings).as_deref(), Some("rawdenoise-nind"));
}

#[test]
fn broken_packages_are_listed_and_removable() {
    let scratch = Scratch::new("broken");
    let registry = scratch.registry();
    let broken = registry.directory().join("half-copied");
    std::fs::create_dir_all(&broken).expect("broken");
    std::fs::create_dir_all(registry.directory().join(".import-1-1")).expect("staging");
    let listing = registry.list();
    assert!(listing.models.is_empty());
    assert_eq!(listing.broken.len(), 1, "hidden directories are not listed");
    assert_eq!(listing.broken[0].id, "half-copied");

    assert_eq!(registry.remove("half-copied"), Ok(broken.clone()));
    assert!(!broken.exists());
    assert!(registry.remove("half-copied").is_err());
}

#[test]
fn a_missing_model_or_directory_says_why() {
    let settings = AppSettings::default();
    let missing = load_installed(None, &settings).expect_err("no directory");
    assert!(missing.contains("data directory"), "{missing}");
    let scratch = Scratch::new("startup");
    let missing = load_installed(Some(&scratch.0), &settings).expect_err("no model");
    assert_eq!(missing, "no model is installed");
}

#[test]
fn role_names_round_trip() {
    for role in ModelRole::ALL {
        assert_eq!(ModelRole::from_stable_name(role.stable_name()), Some(role));
        assert_eq!(
            role.is_selectable(),
            ModelRole::SELECTABLE.contains(&role),
            "{role}"
        );
    }
    assert_eq!(ModelRole::from_stable_name("denoise"), None);
}

#[test]
fn upscale_factors_reflect_package_variants() {
    use rohditor_neural::UpscaleFactor;

    let scratch = Scratch::new("upscale-factors");
    let registry = scratch.registry();
    let tiny = tiny_model();

    let single = scratch.archive(
        "upscale-x2.dtmodel",
        &[
            ("upscale-bsrgan/config.json", UPSCALE_CONFIG.as_bytes()),
            ("upscale-bsrgan/model_x2.onnx", &tiny),
        ],
    );
    let model = registry.install(&single).expect("install 2x upscale");
    assert_eq!(model.upscale_factors(), vec![UpscaleFactor::X2]);

    let both_config = r#"{
        "id": "upscale-realplksr",
        "name": "upscale realplksr",
        "description": "RealPLKSR 2x/4x upscaler",
        "task": "upscale",
        "arch": "realplksr",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "attributes": {
            "model_x2": { "input_sizes": [512] },
            "model_x4": { "input_sizes": [256] }
        }
    }"#;
    let both = scratch.archive(
        "upscale-both.dtmodel",
        &[
            ("upscale-realplksr/config.json", both_config.as_bytes()),
            ("upscale-realplksr/model_x2.onnx", &tiny),
            ("upscale-realplksr/model_x4.onnx", &tiny),
        ],
    );
    let model_both = registry.install(&both).expect("install 2x+4x upscale");
    assert_eq!(
        model_both.upscale_factors(),
        vec![UpscaleFactor::X2, UpscaleFactor::X4]
    );

    let demosaic_path = tiny_model_path();
    let rohditor = registry.install(&demosaic_path).expect("install rohditor");
    assert!(rohditor.upscale_factors().is_empty());

    let settings = AppSettings::default();
    assert!(
        load_installed_upscaler(None, &settings, UpscaleFactor::X2)
            .expect_err("missing data directory should fail")
            .contains("data directory")
    );
    let empty_scratch = Scratch::new("upscale-empty");
    assert_eq!(
        load_installed_upscaler(Some(&empty_scratch.0), &settings, UpscaleFactor::X2)
            .expect_err("empty registry should fail"),
        "no upscale model is installed"
    );
}
