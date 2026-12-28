//! LUTs in what the worker renders for the open photo.

#![allow(clippy::unwrap_used)]

use rohditor_edit::EditRecipe;
use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use rohditor_core::{ExportSettings, PluginSet, PreviewOptions, RenderOptions};

use super::*;
use crate::coordinator::fake_frame;
use crate::document::PreviewTicket;
use crate::export_metadata::ExportCredits;

/// A library with a LUT that turns every color red, and a recipe that uses it.
fn red_lut(config: &Path) -> (LutLibrary, EditRecipe) {
    let file = config.join("Red.cube");
    let cube = format!("LUT_3D_SIZE 2\n{}", "1 0 0\n".repeat(8));
    fs::write(&file, cube).unwrap();
    let luts = LutLibrary::new(Some(config));
    let installed = luts.import(&[file]).remove(0).unwrap();
    let recipe = EditRecipe {
        lut: Some(installed.look()),
        ..EditRecipe::default()
    };
    (luts, recipe)
}

fn is_red(pixel: [u8; 3]) -> bool {
    pixel[0] > 240 && pixel[1] < 15 && pixel[2] < 15
}

/// The first event that `wanted` answers for.
fn wait_for<T>(
    coordinator: &RenderCoordinator,
    mut wanted: impl FnMut(WorkerEvent) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(found) = coordinator.try_events().find_map(&mut wanted) {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn previews_follow_the_lut_being_removed() {
    let config = tempfile::tempdir().unwrap();
    let (luts, recipe) = red_lut(config.path());
    let coordinator =
        RenderCoordinator::with_neural(crate::wake::noop(), None, luts.clone()).unwrap();
    let frame = Arc::new(fake_frame());
    // The recipe and its revision stay the same.
    let red = |sequence| {
        let (ticket, options) = (
            PreviewTicket::edited(4, 1, sequence),
            PreviewOptions::default(),
        );
        coordinator
            .preview(
                ticket,
                Arc::clone(&frame),
                recipe.clone(),
                options,
                rohditor_core::PluginSet::default(),
            )
            .unwrap();
        wait_for(&coordinator, |event| match event {
            WorkerEvent::PreviewReady { image, .. } => {
                Some(image.pixels.as_chunks().0.iter().copied().all(is_red))
            }
            WorkerEvent::Failed { message, .. } => panic!("{message}"),
            _ => None,
        })
    };
    assert!(red(1));
    luts.remove(&recipe.lut.as_ref().unwrap().content_hash)
        .unwrap();
    assert!(!red(2));
}

#[test]
fn an_export_applies_the_lut_or_warns_that_it_is_missing() {
    let config = tempfile::tempdir().unwrap();
    let (luts, recipe) = red_lut(config.path());
    let export = |luts: LutLibrary, name: &str| {
        let coordinator = RenderCoordinator::with_neural(crate::wake::noop(), None, luts).unwrap();
        let destination = config.path().join(name);
        coordinator
            .export(
                5,
                1,
                0,
                destination.clone(),
                Arc::new(fake_frame()),
                recipe.clone(),
                ExportSettings::default(),
                RenderOptions::default(),
                false,
                None,
                rohditor_sidecar::PhotoId::original("photo.arw"),
                ExportCredits::default(),
                PluginSet::default(),
            )
            .unwrap();
        let mut warning = None;
        wait_for(&coordinator, |event| match event {
            WorkerEvent::ExportReady { .. } => Some(()),
            WorkerEvent::Warning { message, .. } => {
                warning = Some(message);
                None
            }
            WorkerEvent::Failed { message, .. } => panic!("{message}"),
            _ => None,
        });
        let image = image::open(destination).unwrap().to_rgb8();
        (image.pixels().all(|pixel| is_red(pixel.0)), warning)
    };
    assert_eq!(export(luts, "with.png"), (true, None));
    let (red, warning) = export(LutLibrary::default(), "without.png");
    assert!(!red);
    assert!(warning.unwrap().contains("\"Red\" is not installed"));
}
