//! The demosaic of each photo in what the worker renders for the open photo.

#![allow(clippy::unwrap_used)]

use std::thread;
use std::time::{Duration, Instant};

use rohditor_core::{ExportSettings, PluginSet, PreviewOptions, RenderOptions};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{DemosaicMethod, EditRecipe, LutLook};
use rohditor_neural::LazyDemosaicer;
use rohditor_raw::RawFrame;

use super::*;
use crate::coordinator::test_support::{detailed_frame, flat_neural_of, named_model};
use crate::document::PreviewTicket;
use crate::export_metadata::ExportCredits;

fn recipe(demosaic: Option<DemosaicMethod>) -> EditRecipe {
    EditRecipe {
        demosaic,
        ..EditRecipe::default()
    }
}

/// Render options with `demosaic` as the app's setting.
fn options(demosaic: DemosaicAlgorithm) -> RenderOptions {
    RenderOptions {
        demosaic,
        ..RenderOptions::default()
    }
}

/// A frontend without a neural model until a test chooses one.
struct Frontend {
    demosaic_models: DemosaicModels,
    coordinator: RenderCoordinator,
    frame: Arc<RawFrame>,
    sequence: u64,
}

impl Frontend {
    fn new() -> Self {
        let demosaic_models = DemosaicModels::new(true);
        Self {
            coordinator: RenderCoordinator::with_demosaic_models(
                crate::wake::noop(),
                demosaic_models.clone(),
                LutLibrary::default(),
            )
            .unwrap(),
            demosaic_models,
            frame: Arc::new(detailed_frame()),
            sequence: 0,
        }
    }

    fn wait_for<T>(&self, mut wanted: impl FnMut(WorkerEvent) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(found) = self.coordinator.try_events().find_map(&mut wanted) {
                return found;
            }
            assert!(Instant::now() < deadline, "timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The pixels of the preview and what demosaiced it.
    fn preview(
        &mut self,
        recipe: &EditRecipe,
        setting: DemosaicAlgorithm,
        source_scale: bool,
    ) -> (Vec<u8>, DemosaicAlgorithm) {
        self.sequence += 1;
        let ticket = PreviewTicket::edited(4, 1, self.sequence);
        let (frame, recipe) = (Arc::clone(&self.frame), recipe.clone());
        let options = PreviewOptions {
            render: options(setting),
            ..PreviewOptions::default()
        };
        let plugins = PluginSet::default();
        if source_scale {
            (self.coordinator).source_scale_preview(ticket, frame, recipe, options, false, plugins)
        } else {
            self.coordinator
                .preview(ticket, frame, recipe, options, plugins)
        }
        .unwrap();
        self.wait_for(|event| match event {
            WorkerEvent::PreviewReady {
                image, diagnostics, ..
            } => Some((image.pixels.to_vec(), diagnostics.algorithm)),
            WorkerEvent::Failed { message, .. } => panic!("{message}"),
            _ => None,
        })
    }

    /// The pixels of an export and its warning.
    fn export(&self, recipe: &EditRecipe, setting: DemosaicAlgorithm) -> (Vec<u8>, Option<String>) {
        let folder = tempfile::tempdir().unwrap();
        let destination = folder.path().join("export.png");
        self.coordinator
            .export(
                5,
                1,
                0,
                destination.clone(),
                Arc::clone(&self.frame),
                recipe.clone(),
                ExportSettings::default(),
                options(setting),
                false,
                None,
                rohditor_sidecar::PhotoId::original("photo.arw"),
                ExportCredits::default(),
                PluginSet::default(),
            )
            .unwrap();
        let mut warning = None;
        self.wait_for(|event| match event {
            WorkerEvent::ExportReady { .. } => Some(()),
            WorkerEvent::Warning { message, .. } => {
                warning = Some(message);
                None
            }
            WorkerEvent::Failed { message, .. } => panic!("{message}"),
            _ => None,
        });
        let image = image::open(destination).unwrap().to_rgb8();
        (image.into_raw(), warning)
    }
}

/// The photo is as large as its preview here, so both hold the same pixels.
#[test]
fn a_preview_a_one_to_one_view_and_an_export_use_the_method_of_the_edit() {
    let mut frontend = Frontend::new();
    let own = recipe(Some(DemosaicMethod::MalvarHeCutler));
    let mut shown = Vec::new();
    for (recipe, setting, algorithm) in [
        (
            &own,
            DemosaicAlgorithm::Rcd,
            DemosaicAlgorithm::MalvarHeCutler,
        ),
        (
            &recipe(None),
            DemosaicAlgorithm::Rcd,
            DemosaicAlgorithm::Rcd,
        ),
    ] {
        let (preview, ran) = frontend.preview(recipe, setting, false);
        assert_eq!(ran, algorithm);
        let (one_to_one, ran) = frontend.preview(recipe, setting, true);
        assert_eq!(ran, algorithm);
        assert_eq!(one_to_one, preview);
        let (export, warning) = frontend.export(recipe, setting);
        assert_eq!(warning, None);
        assert_eq!(export, preview);
        shown.push(preview);
    }
    assert_ne!(shown[0], shown[1], "two methods under one app setting");
    // The app setting does not reach the photo with its own method.
    let (preview, _) = frontend.preview(&own, DemosaicAlgorithm::Amaze, false);
    assert_eq!(preview, shown[0]);
}

#[test]
fn neural_without_a_model_shows_and_exports_the_fallback_and_warns() {
    let mut frontend = Frontend::new();
    let neural = recipe(Some(DemosaicMethod::Neural));
    let (preview, ran) = frontend.preview(&neural, DemosaicAlgorithm::Rcd, false);
    assert_eq!(ran, rohditor_core::NEURAL_FALLBACK_DEMOSAIC);
    let (export, warning) = frontend.export(&neural, DemosaicAlgorithm::Rcd);
    assert_eq!(export, preview);
    let warning = warning.expect("a warning");
    assert!(warning.contains("no model loaded"), "{warning}");
}

/// The open photo keeps only the last warning, so a second one would hide the first.
#[test]
fn a_missing_model_and_a_missing_lut_are_one_warning() {
    let mut recipe = recipe(Some(DemosaicMethod::Neural));
    recipe.lut = Some(LutLook {
        name: "Film".to_owned(),
        content_hash: "0".repeat(64),
        amount: 1.0,
    });
    let (_, warning) = Frontend::new().export(&recipe, DemosaicAlgorithm::Rcd);
    let warning = warning.expect("a warning");
    assert!(warning.contains("no model loaded"), "{warning}");
    assert!(warning.contains("without its LUT"), "{warning}");
}

/// Previews of `recipe` until the neural pass shows, as the open photo asks for them.
fn neural_preview(frontend: &mut Frontend, recipe: &EditRecipe) -> Vec<u8> {
    let (_, ran) = frontend.preview(recipe, DemosaicAlgorithm::Rcd, false);
    assert_eq!(ran, rohditor_core::NEURAL_FALLBACK_DEMOSAIC, "the stand-in");
    frontend.wait_for(|event| match event {
        WorkerEvent::NeuralDemosaicReady { .. } => Some(()),
        WorkerEvent::Warning { message, .. } => panic!("{message}"),
        _ => None,
    });
    let (pixels, ran) = frontend.preview(recipe, DemosaicAlgorithm::Rcd, false);
    assert_eq!(ran, DemosaicAlgorithm::Neural);
    pixels
}

#[test]
fn a_model_that_is_installed_changed_or_removed_counts_from_the_next_preview_and_export() {
    let mut frontend = Frontend::new();
    let neural = recipe(Some(DemosaicMethod::Neural));
    let (without, _) = frontend.preview(&neural, DemosaicAlgorithm::Rcd, false);

    // The first model of the session, then another one.
    let mut shown = Vec::new();
    for value in [0.25, 0.5] {
        (frontend.demosaic_models).set(Some(flat_neural_of(value).into()));
        // An export needs no preview to have loaded the model.
        let (export, warning) = frontend.export(&neural, DemosaicAlgorithm::Rcd);
        assert_eq!(warning, None);
        assert_eq!(neural_preview(&mut frontend, &neural), export);
        shown.push(export);
    }
    assert_ne!(shown[0], shown[1]);
    assert_ne!(shown[0], without);

    frontend.demosaic_models.set(None);
    let (preview, ran) = frontend.preview(&neural, DemosaicAlgorithm::Rcd, false);
    assert_eq!(ran, rohditor_core::NEURAL_FALLBACK_DEMOSAIC);
    assert_eq!(preview, without);
    let (export, warning) = frontend.export(&neural, DemosaicAlgorithm::Rcd);
    assert_eq!(export, without);
    assert!(warning.is_some_and(|warning| warning.contains("no model loaded")));
}

/// Loading takes as long as the test lets it, and previews come all the same.
#[test]
fn previews_do_not_wait_for_a_model_that_is_loading() {
    let mut frontend = Frontend::new();
    let neural = recipe(Some(DemosaicMethod::Neural));
    let (finish, finished) = mpsc::channel::<()>();
    let finished = std::sync::Mutex::new(finished);
    let slow = LazyDemosaicer::new(move || {
        finished.lock().unwrap().recv().unwrap();
        Ok(flat_neural_of(0.25))
    });
    frontend.demosaic_models.set(Some(slow.clone()));
    // A photo that does not ask for it leaves it alone.
    frontend.preview(&recipe(None), DemosaicAlgorithm::Rcd, false);
    for _ in 0..2 {
        let (_, ran) = frontend.preview(&neural, DemosaicAlgorithm::Rcd, false);
        assert_eq!(ran, rohditor_core::NEURAL_FALLBACK_DEMOSAIC);
    }
    // The frontend does not wait either, and counts on the model.
    let options = options(DemosaicAlgorithm::Rcd);
    let resolved = frontend.coordinator.resolve_demosaic(&neural, options);
    assert_eq!(resolved.algorithm, DemosaicAlgorithm::Neural);
    assert!(slow.loaded().is_none());

    finish.send(()).unwrap();
    frontend
        .wait_for(|event| matches!(event, WorkerEvent::NeuralDemosaicReady { .. }).then_some(()));
    let (_, ran) = frontend.preview(&neural, DemosaicAlgorithm::Rcd, false);
    assert_eq!(ran, DemosaicAlgorithm::Neural);
}

#[test]
fn a_model_that_does_not_load_is_reported_once_and_the_fallback_stays() {
    let mut frontend = Frontend::new();
    let neural = recipe(Some(DemosaicMethod::Neural));
    let broken = LazyDemosaicer::new(|| Err("the file is damaged".to_owned()));
    frontend.demosaic_models.set(Some(broken));
    frontend.preview(&neural, DemosaicAlgorithm::Rcd, false);
    let warning = frontend.wait_for(|event| match event {
        WorkerEvent::Warning { message, .. } => Some(message),
        _ => None,
    });
    assert!(warning.contains("the file is damaged"), "{warning}");
    let (_, ran) = frontend.preview(&neural, DemosaicAlgorithm::Rcd, false);
    assert_eq!(ran, rohditor_core::NEURAL_FALLBACK_DEMOSAIC);
    let resolved =
        (frontend.coordinator).resolve_demosaic(&neural, options(DemosaicAlgorithm::Rcd));
    assert!(resolved.warning.is_some());
    assert_eq!(frontend.coordinator.try_events().count(), 0);
}

#[test]
fn a_model_that_panics_while_loading_is_a_model_that_does_not_load() {
    let mut frontend = Frontend::new();
    let neural = recipe(Some(DemosaicMethod::Neural));
    let panicking = LazyDemosaicer::new(|| panic!("the runtime gave up"));
    frontend.demosaic_models.set(Some(panicking.clone()));
    frontend.preview(&neural, DemosaicAlgorithm::Rcd, false);
    let warning = frontend.wait_for(|event| match event {
        WorkerEvent::Warning { message, .. } => Some(message),
        _ => None,
    });
    assert!(warning.contains("the runtime gave up"), "{warning}");
    assert!(!panicking.is_usable());

    // The next model gets its chance.
    frontend
        .demosaic_models
        .set(Some(flat_neural_of(0.25).into()));
    neural_preview(&mut frontend, &neural);
}

/// Each photo is developed with the model its edit names, whichever is active.
#[test]
fn photos_that_name_a_model_keep_it_and_are_not_given_another() {
    let mut frontend = Frontend::new();
    let models = [0.25, 0.5].map(flat_neural_of);
    (frontend.demosaic_models).set_all(models.iter().cloned().map(Into::into).collect());
    let recipes = models
        .each_ref()
        .map(|model| recipe(Some(named_model(model))));
    let own = recipes.each_ref().map(|recipe| {
        let (export, warning) = frontend.export(recipe, DemosaicAlgorithm::Rcd);
        assert_eq!(warning, None);
        assert_eq!(neural_preview(&mut frontend, recipe), export);
        export
    });
    assert_ne!(own[0], own[1]);
    let active = recipe(Some(DemosaicMethod::Neural));
    assert_eq!(neural_preview(&mut frontend, &active), own[0]);

    // The second one takes over and the first is removed.
    let [first, second] = models;
    (frontend.demosaic_models).set_all(vec![second.into()]);
    assert_eq!(neural_preview(&mut frontend, &active), own[1]);
    // That one is named by this photo: no pass is needed.
    let (preview, ran) = frontend.preview(&recipes[1], DemosaicAlgorithm::Rcd, false);
    assert_eq!((preview, ran), (own[1].clone(), DemosaicAlgorithm::Neural));
    let (preview, ran) = frontend.preview(&recipes[0], DemosaicAlgorithm::Rcd, false);
    assert_eq!(ran, rohditor_core::NEURAL_FALLBACK_DEMOSAIC);
    let (export, warning) = frontend.export(&recipes[0], DemosaicAlgorithm::Rcd);
    assert_eq!(export, preview);
    let warning = warning.expect("a warning");
    assert!(warning.contains("Model 19"), "{warning}");

    // Once it is installed again, the photo has it back.
    (frontend.demosaic_models).set_all(vec![first.into()]);
    assert_eq!(neural_preview(&mut frontend, &recipes[0]), own[0]);
}
