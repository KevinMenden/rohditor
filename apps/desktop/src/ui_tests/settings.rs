//! The settings dialog and the diagnostics panel.

use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::DemosaicMethod;

use super::*;
use rohditor_engine::models::ModelRole;

use crate::session::ModelInstall;

fn demosaic(harness: &mut Harness) -> DemosaicAlgorithm {
    harness.with_session(|session, _| session.settings().demosaic())
}

/// The saved settings file.
fn saved(harness: &Harness) -> String {
    std::fs::read_to_string(harness.config.join("settings.json")).unwrap_or_default()
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn settings_button_is_on_the_top_left_and_opens_settings() {
    let mut harness = Harness::new();
    let settings = harness.find("button:settings");
    let search = harness.find("button:search");
    assert!(
        settings.left() < harness.size.width / 2.0,
        "settings button should sit on the left half of the title bar: {settings:?}"
    );
    assert!(
        settings.right() < search.left(),
        "settings button should sit to the left of the top-right actions: {settings:?} vs {search:?}"
    );
    harness.capture("workspace-top-left-settings");

    harness.click("button:settings");
    harness.find("settings-dialog");
    harness.find("settings-sidebar");
    harness.find("settings-heading:Theme");
    harness.find("setting:Color theme");
    harness.capture("settings-appearance");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn settings_are_used_and_saved_at_once() {
    let mut harness = Harness::new();
    harness.keys("secondary-,");
    harness.find("settings-dialog");
    harness.find("settings-sidebar");
    // Opens on Appearance; other sections stay hidden until selected or searched.
    harness.find("setting:Color theme");
    assert_eq!(harness.lookup("setting:Demosaic algorithm"), None);

    // Navigate to Processing via the sidebar.
    harness.click("settings-section:Processing");
    harness.find("settings-heading:Demosaic");
    harness.find("setting:Demosaic algorithm");
    harness.find("settings-heading:Output");
    harness.find("setting:Output gamut mapping");

    // Without an installed model, Neural is shown but cannot be chosen.
    harness.click("choice:demosaic:Neural");
    assert_eq!(demosaic(&mut harness), DemosaicAlgorithm::Amaze);
    assert_eq!(saved(&harness), "");

    harness.click("choice:demosaic:RCD");
    assert_eq!(demosaic(&mut harness), DemosaicAlgorithm::Rcd);
    assert!(saved(&harness).contains("\"demosaic\": \"rcd\""));

    harness.capture("settings");

    // Sub-section navigation highlights that sub-section; toggling collapses/expands the group.
    harness.click("settings-subsection:Output");
    harness.find("setting:Output gamut mapping");
    harness.capture("settings-processing-output");

    harness.click("settings-toggle:Processing");
    assert_eq!(harness.lookup("settings-subsection:Output"), None);
    harness.click("settings-toggle:Processing");
    harness.find("settings-subsection:Output");

    // Search searches across all sections even while another section is active.
    harness.click("settings-section:Appearance");
    assert_eq!(harness.lookup("setting:CPU only"), None);
    harness.keys("c p u");
    harness.click("toggle:cpu-only");
    assert!(harness.with_session(|session, _| session.settings().cpu_only()));
    assert!(saved(&harness).contains("\"cpu_only\": true"));
    harness.capture("settings-search");
    harness.keys("escape");
    // Clearing search returns to the active section.
    harness.find("setting:Color theme");
    assert_eq!(harness.lookup("setting:CPU only"), None);

    // The search has the focus and narrows across all sections.
    harness.keys("n o i s e");
    harness.find("setting:Automatic noise reduction");
    assert_eq!(harness.lookup("setting:CPU only"), None);
    harness.keys("x y z");
    assert_eq!(harness.lookup("setting:Automatic noise reduction"), None);

    // Clicking a sidebar section while searching clears the search and switches to that section.
    harness.click("settings-section:Editing");
    harness.find("settings-heading:Defaults");
    harness.find("setting:Automatic noise reduction");

    // Escape closes when the search is empty.
    harness.keys("escape");
    harness.draw();
    assert_eq!(harness.lookup("settings-dialog"), None);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn auto_advance_is_switched_off_in_the_library_section_and_saved() {
    let mut harness = Harness::new();
    let auto_advance = |harness: &mut Harness| {
        harness.with_session(|session, _| session.settings().auto_advance())
    };
    assert!(auto_advance(&mut harness), "on by default");
    harness.keys("secondary-,");
    harness.click("settings-section:Library");
    harness.find("settings-heading:Culling");
    harness.click("toggle:auto-advance");
    assert!(!auto_advance(&mut harness));
    assert!(saved(&harness).contains("\"auto_advance\": false"));
    harness.capture("settings-auto-advance");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn writing_xmp_sidecars_is_off_by_default_and_switched_on_in_the_library_section() {
    let mut harness = Harness::new();
    let writing = |harness: &mut Harness| {
        harness.with_session(|session, _| session.settings().write_xmp_sidecars())
    };
    assert!(!writing(&mut harness), "off by default");
    harness.keys("secondary-,");
    harness.click("settings-section:Library");
    harness.find("settings-heading:Other editors");
    // The row is below the dialog's fold in the test window, so search for it.
    harness.keys("x m p");
    harness.click("toggle:write-xmp-sidecars");
    assert!(writing(&mut harness));
    assert!(saved(&harness).contains("\"write_xmp_sidecars\": true"));
    harness.capture("settings-xmp-sidecars");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn writing_smart_previews_is_off_by_default_and_switched_on_in_the_library_section() {
    let mut harness = Harness::new();
    let writing = |harness: &mut Harness| {
        harness.with_session(|session, _| session.settings().write_smart_previews())
    };
    assert!(!writing(&mut harness), "off by default");
    harness.keys("secondary-,");
    // The row is below the dialog's fold in the test window, so search for it.
    harness.keys("p h o n e");
    harness.find("settings-heading:Phone app");
    harness.click("toggle:write-smart-previews");
    assert!(writing(&mut harness));
    assert!(saved(&harness).contains("\"write_smart_previews\": true"));
    harness.capture("settings-smart-previews");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_smart_preview_is_written_for_the_open_photo_and_again_when_its_edit_needs_it() {
    let folder = std::env::temp_dir().join("rohditor-desktop-smart-previews");
    drop(std::fs::remove_dir_all(&folder));
    std::fs::create_dir_all(&folder).expect("scratch folder");
    let photo = folder.join("A.dng");
    super::headroom::write_ramp_dng(&photo, 256, 192, 1.0);
    let file = folder.join("A.dng.rohsmart");

    let mut harness = Harness::new();
    harness.open(photo);
    assert!(!file.exists(), "off by default");
    harness.with_session(|session, cx| {
        session.change_settings(|settings| settings.set_write_smart_previews(true), cx);
    });
    harness.wait_until("the smart preview", |_| file.exists());

    let first = std::fs::read(&file).expect("smart preview");
    harness.with_session(|session, _| {
        let edits = &mut session.document_mut().expect("a photo is open").edits;
        let mut recipe = edits.recipe().clone();
        recipe.noise_reduction.luminance = 0.5;
        assert!(edits.set_discrete(recipe));
    });
    harness.wait_until("the new smart preview", |_| {
        std::fs::read(&file).is_ok_and(|bytes| bytes != first)
    });
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn showing_a_folder_or_turning_smart_previews_on_renews_the_outdated_ones() {
    let folder = std::env::temp_dir().join("rohditor-desktop-renewed-smart-previews");
    drop(std::fs::remove_dir_all(&folder));
    let trip = folder.join("Trip");
    std::fs::create_dir_all(trip.join("Day")).expect("scratch folders");
    let damaged = |photo: PathBuf| {
        super::headroom::write_ramp_dng(&photo, 256, 192, 1.0);
        let file = photo.with_extension("dng.rohsmart");
        std::fs::write(&file, "damaged").expect("scratch file");
        file
    };
    let (first, second) = (damaged(trip.join("A.dng")), damaged(trip.join("Day/B.dng")));
    let renewed = |file: &Path| std::fs::read(file).is_ok_and(|bytes| bytes != b"damaged");

    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.with_session(|session, cx| {
        session.change_settings(|settings| settings.set_write_smart_previews(true), cx);
    });
    harness.wait_until("the shown folder", |_| renewed(&first));
    assert!(!renewed(&second), "its folder was not shown yet");

    let library = harness.library.clone();
    let day = trip.join("Day");
    (harness.cx).update(|cx| library.update(cx, |library, cx| library.show_folder(day, cx)));
    harness.wait_until("the other folder", |_| renewed(&second));
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_first_open_with_smart_previews_on_measures_the_noise_once() {
    let folder = std::env::temp_dir().join("rohditor-desktop-smart-preview-noise");
    drop(std::fs::remove_dir_all(&folder));
    std::fs::create_dir_all(&folder).expect("scratch folder");
    let photo = folder.join("A.dng");
    super::headroom::write_ramp_dng(&photo, 256, 192, 1.0);
    let file = folder.join("A.dng.rohsmart");

    let mut harness = Harness::new();
    let noise = harness.config.join("noise");
    // Every measurement writes the photo's entry anew.
    let estimates = || -> Vec<_> {
        std::fs::read_dir(&noise)
            .into_iter()
            .flatten()
            .map(|entry| {
                let entry = entry.expect("noise estimate");
                let written = entry.metadata().and_then(|metadata| metadata.modified());
                (entry.path(), written.expect("modification time"))
            })
            .collect()
    };
    harness.with_session(|session, cx| {
        session.change_settings(|settings| settings.set_write_smart_previews(true), cx);
        session.open_file(photo, cx);
    });
    // Only the session's own ticks, so that it does not hear of the estimate yet.
    let deadline = Instant::now() + Duration::from_secs(60);
    while !harness.with_session(|session, cx| {
        session.tick(cx);
        (session.document()).is_some_and(|document| document.awaits_default_noise())
    }) {
        assert!(Instant::now() < deadline, "no estimate was started");
        std::thread::sleep(Duration::from_millis(1));
    }
    // Long enough for the writer, had it been asked already.
    std::thread::sleep(Duration::from_secs(2));
    assert!(!file.exists(), "the smart preview did not wait");
    let first = estimates();
    assert_eq!(first.len(), 1);
    harness.wait_until("the smart preview", |_| file.exists());
    assert_eq!(estimates(), first, "the noise was measured again");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_default_creator_and_copyright_are_typed_and_saved() {
    let mut harness = Harness::new();
    harness.keys("secondary-,");
    harness.click("settings-section:Library");
    // The rows are below the dialog's fold in the test window, so search for them.
    harness.keys("c r e d i t s");
    harness.click("default-creator");
    harness.keys("z o e");
    harness.click("default-copyright");
    harness.keys("m i n e");
    let credits = harness.with_session(|session, _| session.settings().export_credits().clone());
    assert_eq!((&*credits.creator, &*credits.copyright), ("zoe", "mine"));
    assert!(saved(&harness).contains("\"creator\": \"zoe\""));
    harness.capture("settings-export-credits");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_color_theme_changes_the_palette_and_is_saved() {
    use rohditor_engine::settings::ColorTheme;

    let mut harness = Harness::new();
    harness.keys("secondary-,");
    harness.find("setting:Color theme");
    let violet = crate::theme::theme();
    harness.click("choice:color-theme:Ember");
    assert_eq!(
        harness.with_session(|session, _| session.settings().color_theme()),
        ColorTheme::Ember
    );
    assert!(saved(&harness).contains("\"color_theme\": \"ember\""));
    let ember = crate::theme::theme();
    assert_ne!(ember.accent, violet.accent);
    assert_ne!(ember.panel, violet.panel);
    // The photo's surround stays neutral.
    assert_eq!(ember.viewport, violet.viewport);
    harness.capture("settings-color-theme");
    // The theme is process-wide; leave the default for the other tests.
    harness.click("choice:color-theme:Violet");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_palette_chooses_the_color_theme() {
    use rohditor_engine::settings::ColorTheme;

    let mut harness = Harness::new();
    harness.keys("secondary-shift-p t h e m e space o c e a n enter");
    assert_eq!(
        harness.with_session(|session, _| session.settings().color_theme()),
        ColorTheme::Ocean
    );
    assert!(saved(&harness).contains("\"color_theme\": \"ocean\""));
    // The theme is process-wide; leave the default for the other tests.
    harness.keys("secondary-shift-p t h e m e space v i o l e t enter");
    assert_eq!(crate::theme::color_theme(), ColorTheme::Violet);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_palette_chooses_the_demosaic() {
    let mut harness = Harness::new();
    harness.keys("secondary-shift-p d e m o s a i c");
    harness.capture("palette-demosaic");
    harness.keys("space r c d enter");
    assert_eq!(demosaic(&mut harness), DemosaicAlgorithm::Rcd);
    assert!(saved(&harness).contains("\"demosaic\": \"rcd\""));

    // Without an installed model, Neural is refused with a toast.
    harness.keys("secondary-shift-p d e m o s a i c space n e u r a l enter");
    assert_eq!(demosaic(&mut harness), DemosaicAlgorithm::Rcd);
    harness.find("toast");
    harness.capture("palette-demosaic-neural");
}

/// The test model of `rohditor-neural`.
pub(super) fn tiny_model() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/neural/tests/data/tiny.onnx")
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_neural_model_is_installed_and_used_at_once() {
    let mut harness = Harness::new();
    harness.keys("secondary-,");
    harness.click("settings-section:Neural Models");
    harness.find("setting:Neural models");
    harness.find("button:install-neural-model");
    let scroll_at = harness.find("settings-dialog").center();
    // The download cards share a fixed-height scroll area. Visit its bottom for Subject and Sky.
    harness.scroll(scroll_at, point(px(0.0), px(-1_000.0)));
    // Nothing is fetched until a download button is pressed.
    harness.find("model-download:subject_mask");
    harness.find("model-download-note:sky_mask");
    harness.find("button:download-model:sky_mask");
    // Return to the top for the default upscale model.
    harness.scroll(scroll_at, point(px(0.0), px(1_000.0)));
    harness.find("model-download-note:upscale");
    harness.find("button:download-model:upscale");
    assert!(
        harness.with_session(|session, _| session.model_download(ModelRole::SkyMask).is_none())
    );
    harness.capture("settings-model-missing");

    // A file that is not a model is refused and nothing is installed.
    let garbage = harness.config.join("garbage.onnx");
    std::fs::create_dir_all(&harness.config).expect("scratch");
    std::fs::write(&garbage, b"not a model").expect("write");
    harness.with_session(|session, cx| session.install_neural_model(garbage, cx));
    harness.wait_until("the refused install", |session| {
        session.settings_warning().is_some()
    });
    assert_eq!(
        harness.with_session(|session, _| session.model_install().cloned()),
        None
    );
    harness.find("settings-warning");

    // The file dialog cannot run headless; install the chosen file directly.
    harness.with_session(|session, cx| session.install_neural_model(tiny_model(), cx));
    harness.wait_until("the installed model", |session| {
        matches!(
            session.model_install(),
            Some(ModelInstall::Installed { .. })
        )
    });
    let listing = rohditor_engine::models::ModelRegistry::new(&harness.config.join("data")).list();
    assert_eq!(listing.models.len(), 1);
    assert_eq!(listing.models[0].id, "rohditor-neural-demosaic");
    assert_eq!(harness.lookup("settings-warning"), None);
    harness.find("button:install-neural-model");
    harness.find("model-card:rohditor-neural-demosaic");
    harness.capture("settings-model-installed");

    harness.click("settings-section:Processing");
    harness.click("choice:demosaic:Neural");
    assert_eq!(demosaic(&mut harness), DemosaicAlgorithm::Neural);

    // The setting stays when the model goes, for the next one.
    harness.with_session(|session, cx| {
        session.remove_model("rohditor-neural-demosaic".to_owned(), cx);
    });
    harness.wait_until("the removed model", |session| {
        session.neural_unavailable().is_some()
    });
    assert_eq!(demosaic(&mut harness), DemosaicAlgorithm::Neural);
    harness.capture("settings-model-removed");
}

/// An open photo is developed with the model from its install on, and without it once it is
/// removed.
#[test]
#[ignore = "requires a RAW file"]
fn an_open_photo_follows_the_installed_neural_model() {
    let Some((mut harness, ..)) = opened("neural-model-photo") else {
        return;
    };
    let edit = |session: &Session| {
        let document = session.document().expect("a photo");
        document.edits.recipe().demosaic.clone()
    };
    let ran = |session: &Session| {
        let shown = session.document()?.preview.diagnostics?;
        Some(shown.worker.algorithm)
    };
    harness.with_session(|session, cx| {
        session.set_photo_demosaic(Some(DemosaicMethod::Neural), cx);
    });
    harness.wait_until("the fallback", |session| {
        session.preview_settled() && ran(session) == Some(DemosaicAlgorithm::Amaze)
    });
    harness.find("demosaic-problem");

    harness.with_session(|session, cx| session.install_neural_model(tiny_model(), cx));
    harness.wait_until("the neural demosaic", |session| {
        ran(session) == Some(DemosaicAlgorithm::Neural)
    });
    assert_eq!(harness.lookup("demosaic-problem"), None);
    harness.capture("neural-model-photo-installed");

    harness.with_session(|session, cx| {
        session.remove_model("rohditor-neural-demosaic".to_owned(), cx);
    });
    harness.wait_until("the fallback again", |session| {
        ran(session) == Some(DemosaicAlgorithm::Amaze)
    });
    harness.find("demosaic-problem");
    assert_eq!(
        harness.with_session(|session, _| edit(session)),
        Some(DemosaicMethod::Neural)
    );
    harness.capture("neural-model-photo-removed");
}

/// The manifest of a raw denoiser that runs with [`tiny_model`].
pub(super) const NIND_CONFIG: &str = r#"{
    "id": "rawdenoise-nind",
    "name": "Raw Denoise NIND",
    "description": "UtNet2 raw denoiser trained on RawNIND",
    "task": "rawdenoise",
    "arch": "utnet2",
    "backend": "onnx",
    "version": "1.0",
    "tiling": true,
    "model_card": {
        "author": "Benoit Brummer",
        "license": "GPL-3.0",
        "training_data": "RawNIND"
    },
    "attributes": {
        "input_sizes": [512],
        "model_bayer": { "input_kind": "bayer_v1", "wb_norm": "none" }
    }
}"#;

pub(super) fn write_dtmodel(path: &std::path::Path, entries: &[(&str, &[u8])]) {
    use std::io::Write as _;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    let mut zip = ZipWriter::new(std::fs::File::create(path).expect("create dtmodel"));
    for (name, contents) in entries {
        zip.start_file(*name, SimpleFileOptions::default())
            .expect("start entry");
        zip.write_all(contents).expect("write entry");
    }
    zip.finish().expect("finish zip");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn dtmodel_packages_are_installed_selected_and_removed() {
    use rohditor_engine::models::ModelRole;

    let mut harness = Harness::new();
    std::fs::create_dir_all(&harness.config).expect("scratch");
    let tiny = std::fs::read(tiny_model()).expect("tiny.onnx");
    let bsrgan_config = br#"{
        "id": "upscale-bsrgan",
        "name": "BSRGAN 2x",
        "description": "Blind super-resolution 2x upscaler",
        "task": "upscale",
        "arch": "bsrgan",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "model_card": { "license": "MIT" },
        "attributes": { "model_x2": { "input_sizes": [512] } }
    }"#;
    let nind_path = harness.config.join("rawdenoise-nind.dtmodel");
    write_dtmodel(
        &nind_path,
        &[
            ("rawdenoise-nind/config.json", NIND_CONFIG.as_bytes()),
            ("rawdenoise-nind/model_bayer.onnx", &tiny),
        ],
    );
    let bsrgan_path = harness.config.join("upscale-bsrgan.dtmodel");
    write_dtmodel(
        &bsrgan_path,
        &[
            ("upscale-bsrgan/config.json", bsrgan_config),
            ("upscale-bsrgan/model_x2.onnx", &tiny),
        ],
    );

    harness.keys("secondary-,");
    harness.click("settings-section:Neural Models");
    harness.find("setting:Neural models");

    // Install Rohditor's ONNX model, then two .dtmodel packages.
    harness.with_session(|session, cx| session.install_neural_model(tiny_model(), cx));
    harness.wait_until("rohditor onnx installed", |session| {
        session
            .models()
            .models
            .iter()
            .any(|model| model.id == "rohditor-neural-demosaic")
    });
    harness.with_session(|session, cx| session.install_neural_model(nind_path, cx));
    harness.wait_until("nind installed", |session| {
        session
            .models()
            .models
            .iter()
            .any(|model| model.id == "rawdenoise-nind")
    });
    harness.with_session(|session, cx| session.install_neural_model(bsrgan_path, cx));
    harness.wait_until("bsrgan installed", |session| {
        session
            .models()
            .models
            .iter()
            .any(|model| model.id == "upscale-bsrgan")
    });

    harness.find("models-list");
    harness.find("model-card:rohditor-neural-demosaic");
    harness.find("model-card:rawdenoise-nind");
    harness.find("model-card:upscale-bsrgan");
    harness.find("model-status:rohditor-neural-demosaic");
    harness.find("model-status:upscale-bsrgan");

    // Select rawdenoise-nind for Demosaic and verify settings persistence.
    harness.click("button:select-model:rawdenoise-nind");
    assert_eq!(
        harness.with_session(|session, _| {
            session
                .settings()
                .active_model(ModelRole::Demosaic)
                .map(str::to_owned)
        }),
        Some("rawdenoise-nind".to_owned())
    );
    assert!(saved(&harness).contains("\"demosaic\": \"rawdenoise-nind\""));
    harness.find("model-status:rawdenoise-nind");
    harness.capture("settings-models-selected");

    // Remove the upscale model.
    harness.click("button:remove-model:upscale-bsrgan");
    harness.wait_until("upscale model removed", |session| {
        !session
            .models()
            .models
            .iter()
            .any(|model| model.id == "upscale-bsrgan")
    });
    assert_eq!(harness.lookup("model-card:upscale-bsrgan"), None);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_diagnostics_tab_comes_and_goes() {
    let mut harness = Harness::new();
    assert_eq!(harness.lookup("button:tab-diagnostics"), None);
    harness.keys("secondary-shift-p d i a g n o s t i c s enter");
    harness.find("diagnostics-panel");
    harness.find("button:save-report");

    // Another tab hides the panel but keeps the tab; pressing the tab shows it again.
    harness.click("tab:Files");
    assert_eq!(harness.lookup("diagnostics-panel"), None);
    harness.click("button:tab-diagnostics");
    harness.find("diagnostics-panel");
    harness.capture("diagnostics");

    // Pressed while shown, it goes away.
    harness.click("button:tab-diagnostics");
    assert_eq!(harness.lookup("diagnostics-panel"), None);
    assert_eq!(harness.lookup("button:tab-diagnostics"), None);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_new_demosaic_renders_the_photo_again() {
    let Some((mut harness, ..)) = opened("settings-demosaic") else {
        return;
    };
    let rendered_with = |session: &Session| {
        let catalog = rohditor_engine::catalog::CatalogState::default();
        let diagnostics = session.diagnostics(&catalog);
        diagnostics.preview.map(|preview| preview.algorithm)
    };
    harness.wait_until("the AMaZE preview", |session| {
        settled(session) && rendered_with(session).as_deref() == Some("amaze")
    });
    harness.with_session(|session, cx| {
        session.change_settings(|settings| settings.set_demosaic(DemosaicAlgorithm::Rcd), cx);
    });
    harness.wait_until("the RCD preview", |session| {
        settled(session) && rendered_with(session).as_deref() == Some("rcd")
    });
    harness.keys("secondary-shift-p d i a g n o s t i c s enter");
    harness.find("diagnostics-panel");
    harness.capture("diagnostics-preview");
}

/// Install the test plugin of `rohditor-plugin` as `<plugins>/<folder>`, its manifest passed
/// through `edit`.
fn plugin_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/plugin/tests/fixtures/test-plugin")
}

pub(super) fn install_test_plugin(
    plugins: &Path,
    folder: &str,
    edit: impl FnOnce(String) -> String,
) {
    let fixture = plugin_fixture();
    let dir = plugins.join(folder);
    std::fs::create_dir_all(&dir).expect("create the plugin folder");
    std::fs::copy(fixture.join("plugin.wasm"), dir.join("plugin.wasm")).expect("copy component");
    let manifest =
        std::fs::read_to_string(fixture.join("rohditor-plugin.toml")).expect("read manifest");
    // Older status tests do not depend on consent; lifecycle tests can add it in `edit`.
    let manifest = manifest.replace("capabilities = [\"bundle-read\"]\n", "");
    std::fs::write(dir.join("rohditor-plugin.toml"), edit(manifest)).expect("write manifest");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn plugins_are_listed_with_their_status_and_can_be_turned_off() {
    let mut harness = Harness::with_plugins(|plugins| {
        install_test_plugin(plugins, "test.fixture", |manifest| manifest);
        install_test_plugin(plugins, "old.api", |manifest| {
            manifest
                .replace("test.fixture", "old.api")
                .replace("api_version = \"0.1\"", "api_version = \"9.0\"")
        });
    });
    harness.keys("secondary-,");
    harness.click("settings-section:Plugins");
    harness.find("settings-heading:Installed plugins");
    harness.find("plugins-list");
    harness.find("plugin-card:test.fixture");
    harness.find("plugin-card:old.api");
    // A plugin that cannot load says why, and the rest of the app carries on.
    harness.find("plugin-error:old.api");
    assert_eq!(harness.lookup("plugin-error:test.fixture"), None);
    harness.capture("settings-plugins");

    harness.click("toggle:plugin-enabled:test.fixture");
    let enabled =
        harness.with_session(|session, _| session.settings().plugin_enabled("test.fixture"));
    assert!(!enabled);
    assert!(saved(&harness).contains("\"disabled_plugins\": [\n    \"test.fixture\"\n  ]"));
    harness.capture("settings-plugins-disabled");

    harness.click("toggle:plugin-enabled:test.fixture");
    let status = harness.with_session(|session, _| {
        session
            .plugins()
            .get("test.fixture")
            .expect("listed")
            .status()
    });
    assert_eq!(status, rohditor_engine::plugins::PluginStatus::Enabled);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn without_plugins_the_section_shows_the_plugins_folder() {
    let mut harness = Harness::new();
    harness.keys("secondary-,");
    harness.click("settings-section:Plugins");
    harness.find("setting:Plugins");
    assert_eq!(harness.lookup("plugins-list"), None);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn plugin_install_update_and_remove_are_reviewed() {
    let mut harness = Harness::new();
    harness.keys("secondary-,");
    harness.click("settings-section:Plugins");

    let initial = harness.config.join("initial-plugin");
    install_test_plugin(&initial, "test.fixture", |manifest| manifest);
    let source = initial.join("test.fixture");
    harness.with_session(|session, cx| session.stage_plugin(source.clone(), None, cx));
    harness.wait_until("the install review", |session| {
        session.plugin_review().is_some()
    });
    harness.find("plugin-review");
    harness.capture("settings-plugin-install-review");

    // Cancelling drops the staged candidate without installing it.
    harness.click("button:plugin-cancel");
    harness.wait_until("the cancelled install", |session| {
        !session.plugin_operation_active()
    });
    assert!(harness.with_session(|session, _| session.plugins().get("test.fixture").is_none()));

    harness.with_session(|session, cx| session.stage_plugin(source, None, cx));
    harness.wait_until("the second install review", |session| {
        session.plugin_review().is_some()
    });
    let auto_advance = harness.with_session(|session, _| session.settings().auto_advance());
    harness.with_session(|session, cx| {
        session.accept_staged_plugin(cx);
        assert!(session.plugin_operation_active());
        session.change_settings(|settings| settings.set_auto_advance(!auto_advance), cx);
        assert_eq!(
            session.settings().auto_advance(),
            !auto_advance,
            "the unrelated change and its caller side effects are immediate"
        );
        session.accept_staged_plugin(cx);
        assert!(
            session.plugin_operation_active(),
            "a stale Accept must not clear the in-flight commit"
        );
    });
    harness.wait_until("the installed plugin", |session| {
        !session.plugin_operation_active()
            && session
                .plugins()
                .get("test.fixture")
                .is_some_and(|plugin| plugin.enabled_plugin().is_some())
    });
    assert_eq!(
        harness.with_session(|session, _| session.settings().auto_advance()),
        !auto_advance
    );
    assert!(
        saved(&harness).contains(&format!("\"auto_advance\": {}", !auto_advance)),
        "completion saves the unrelated change together with the plugin choice"
    );
    harness.find("plugin-card:test.fixture");
    harness.capture("settings-plugin-installed");

    // The update adds a capability, so its review identifies the new access.
    let updated = harness.config.join("updated-plugin");
    install_test_plugin(&updated, "test.fixture", |manifest| {
        manifest
            .replace("version = \"0.1.0\"", "version = \"0.2.0\"")
            .replace(
                "api_version = \"0.1\"",
                "api_version = \"0.1\"\ncapabilities = [\"bundle-read\"]",
            )
    });
    harness.with_session(|session, cx| {
        session.stage_plugin(
            updated.join("test.fixture"),
            Some("test.fixture".into()),
            cx,
        );
    });
    harness.wait_until("the update review", |session| {
        session.plugin_review().is_some()
    });
    assert!(harness.with_session(|session, _| {
        session
            .plugin_review()
            .expect("review")
            .added_capabilities()
            .iter()
            .any(|capability| capability.stable_name() == "bundle-read")
    }));
    harness.capture("settings-plugin-update-review");
    harness.click("button:plugin-accept");
    harness.wait_until("the updated plugin", |session| {
        !session.plugin_operation_active()
            && session.plugins().get("test.fixture").is_some_and(|plugin| {
                plugin
                    .manifest()
                    .is_some_and(|manifest| manifest.version == "0.2.0")
                    && plugin.enabled_plugin().is_some()
            })
    });
    assert!(saved(&harness).contains("bundle-read"));

    // Removal is a two-step inline confirmation, not a second modal over Settings.
    harness.click("button:remove-plugin:test.fixture");
    harness.capture("settings-plugin-remove-confirm");
    harness.click("button:remove-plugin:test.fixture");
    harness.wait_until("the removed plugin", |session| {
        !session.plugin_operation_active() && session.plugins().get("test.fixture").is_none()
    });
    assert!(!saved(&harness).contains("test.fixture"));
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_settings_save_failure_leaves_the_candidate_unapproved() {
    let mut harness = Harness::new();
    harness.keys("secondary-,");
    harness.click("settings-section:Plugins");
    let source = harness.config.join("capability-plugin");
    install_test_plugin(&source, "test.fixture", |manifest| {
        manifest.replace(
            "api_version = \"0.1\"",
            "api_version = \"0.1\"\ncapabilities = [\"bundle-read\"]",
        )
    });
    harness.with_session(|session, cx| {
        session.stage_plugin(source.join("test.fixture"), None, cx);
    });
    harness.wait_until("the capability review", |session| {
        session.plugin_review().is_some()
    });

    // Keep the bundle directory usable but make the settings destination a directory, so the
    // transactional settings rename fails after the bundle commit.
    let settings_path = harness.config.join("settings.json");
    if settings_path.is_file() {
        std::fs::remove_file(&settings_path).expect("remove old settings");
    }
    std::fs::create_dir(&settings_path).expect("block settings rename");
    harness.with_session(|session, cx| session.accept_staged_plugin(cx));
    harness.wait_until("the failed consent save", |session| {
        !session.plugin_operation_active() && session.settings_warning().is_some()
    });
    assert!(harness.with_session(|session, _| {
        matches!(
            session
                .plugins()
                .get("test.fixture")
                .expect("installed candidate")
                .status(),
            rohditor_engine::plugins::PluginStatus::ConsentRequired(_)
        )
    }));
    harness.capture("settings-plugin-consent-save-error");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn an_invalid_plugin_install_is_a_nonfatal_settings_error() {
    let mut harness = Harness::new();
    harness.keys("secondary-,");
    harness.click("settings-section:Plugins");
    let invalid = harness.config.join("invalid.zip");
    std::fs::write(&invalid, b"not a zip archive").expect("write invalid archive");

    harness.with_session(|session, cx| session.stage_plugin(invalid, None, cx));
    harness.wait_until("the install error", |session| {
        !session.plugin_operation_active() && session.settings_warning().is_some()
    });
    harness.find("settings-warning");
    harness.capture("settings-plugin-install-error");
    assert!(harness.with_session(|session, _| session.plugins().plugins().is_empty()));
}
