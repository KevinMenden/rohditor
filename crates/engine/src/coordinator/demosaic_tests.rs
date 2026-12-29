//! The demosaic of each photo in what the worker renders for the open photo.

#![allow(clippy::unwrap_used)]

use std::thread;
use std::time::{Duration, Instant};

use rohditor_core::{ExportSettings, PluginSet, PreviewOptions, RenderOptions};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{DemosaicMethod, EditRecipe, LutLook};
use rohditor_raw::RawFrame;

use super::*;
use crate::coordinator::test_support::detailed_frame;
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

/// A frontend without a neural model.
struct Frontend {
    coordinator: RenderCoordinator,
    frame: Arc<RawFrame>,
    sequence: u64,
}

impl Frontend {
    fn new() -> Self {
        Self {
            coordinator: RenderCoordinator::new(crate::wake::noop()).unwrap(),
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
