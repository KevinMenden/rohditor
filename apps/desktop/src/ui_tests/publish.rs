//! Publishing an album to a folder, with small photos that are written for it.

use rohditor_core::write_dng_file;
use rohditor_engine::export_choices::ExportChoices;
use rohditor_raw::{
    CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation, RawFileInfo, RawFrame,
};
use rohditor_sidecar::PhotoId;

use super::presets::type_text;
use super::*;

const ALBUM: &str = "Norway";

/// The album with two photos, and an empty main folder for published albums.
struct Fixture {
    harness: Harness,
    photos: [PhotoId; 2],
    /// Where the album is proposed to go.
    out: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("rohditor-desktop-{name}"));
        drop(std::fs::remove_dir_all(&folder));
        std::fs::create_dir_all(&folder).expect("scratch folder");
        let photos = ["fjord.dng", "glacier.dng"].map(|name| {
            let path = folder.join(name);
            write_dng_file(&path, &frame(), None, false).expect("a photo is written");
            PhotoId::original(path)
        });
        // The CPU is enough for them.
        let mut harness = Harness::start(WINDOW, || None);
        let library = harness.library.clone();
        harness.cx.update(|cx| {
            library.update(cx, |library, cx| {
                library.create_album(ALBUM, &photos, cx).expect("an album");
            });
        });
        let main = folder.join("Published");
        harness.with_session(|session, cx| {
            let folder = Some(main.clone());
            session.change_settings(|settings| settings.set_publish_folder(folder), cx);
        });
        harness.click("tab:Albums");
        Self {
            harness,
            photos,
            out: main.join(ALBUM),
        }
    }

    fn save_preset(&mut self) {
        self.harness.with_session(|session, cx| {
            session
                .save_export_preset("Web", ExportChoices::default(), cx)
                .expect("a preset");
        });
    }

    /// Choose an entry of the album's menu.
    fn choose(&mut self, entry: &str) {
        self.harness.right_click(&format!("album:{ALBUM}"));
        self.harness.click(&format!("menu:{entry}"));
    }

    fn wait_for_publish(&mut self) {
        (self.harness).wait_until("the publish to end", |session| session.batch().is_none());
        self.harness.draw();
    }

    /// The published files with when they were written.
    fn published(&self) -> Vec<(String, std::time::SystemTime)> {
        let files = std::fs::read_dir(&self.out).expect("the published folder");
        let mut files: Vec<_> = files
            .map(|file| {
                let file = file.expect("an entry");
                let time = file.metadata().and_then(|metadata| metadata.modified());
                let name = file.file_name().to_string_lossy().into_owned();
                (name, time.expect("a time"))
            })
            .collect();
        files.sort();
        files
    }
}

/// A gray photo.
fn frame() -> RawFrame {
    let (width, height) = (96, 64);
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "Fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Fixture".to_owned(),
            source_size_bytes: 0,
            source_identity: None,
            width,
            height,
            components_per_pixel: 1,
            source_bits_per_sample: Some(14),
            decoded_bits_per_sample: 16,
            compression: None,
            active_area: None,
            crop_area: None,
            photometric_interpretation: PhotometricInterpretation::Cfa {
                pattern: CfaPattern {
                    name: "RGGB".to_owned(),
                    width: 2,
                    height: 2,
                },
            },
            black_levels: LevelPattern {
                values: vec![0.0],
                repeat_width: 1,
                repeat_height: 1,
                components_per_pixel: 1,
            },
            white_levels: vec![16_383.0],
            as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
            xyz_to_camera: [
                [0.8, -0.2, -0.1],
                [-0.4, 1.2, 0.2],
                [-0.1, 0.2, 0.6],
                [0.0; 3],
            ],
            color_matrices: Vec::new(),
            orientation: rohditor_image::Orientation::Normal,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: width,
        mosaic: vec![4_000; width * height].into(),
    }
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn an_album_is_linked_and_only_what_changed_is_published_again() {
    let mut fixture = Fixture::new("publish");
    fixture.save_preset();
    let linked = format!("album-linked:{ALBUM}");
    let changed = format!("album-changed:{ALBUM}");
    assert_eq!(fixture.harness.lookup(&linked), None);

    // The first time asks for the folder, which is proposed.
    fixture.harness.right_click(&format!("album:{ALBUM}"));
    fixture.harness.capture("publish-menu");
    assert_eq!(fixture.harness.lookup("menu:Publish Settings…"), None);
    fixture.harness.click("menu:Publish…");
    fixture.harness.find("publish-dialog");
    fixture.harness.find("choice:publish-preset:Web");
    fixture.harness.capture("publish-dialog");
    fixture.harness.click("button:accept");
    fixture.wait_for_publish();
    fixture.harness.find("batch-summary");
    assert_eq!(fixture.harness.lookup("batch-failures"), None);
    fixture.harness.capture("publish-summary");
    fixture.harness.click("button:close");
    let first = fixture.published();
    let names: Vec<_> = first.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["fjord.jpg", "glacier.jpg"]);
    fixture.harness.find(&linked);

    // Nothing changed: it says so and writes nothing.
    fixture.choose("Publish");
    fixture.wait_for_publish();
    fixture.harness.find("toast");
    assert_eq!(fixture.harness.lookup("batch-summary"), None);
    assert_eq!(fixture.published(), first);

    // An edit is noticed when the menu opens, and only that photo is exported.
    let mut recipe = rohditor_edit::EditRecipe::default();
    recipe.light.exposure_ev = 1.0;
    rohditor_sidecar::save_recipe(&fixture.photos[0], &recipe).expect("an edit");
    fixture.harness.right_click(&format!("album:{ALBUM}"));
    fixture.harness.cx.run_until_parked();
    fixture.harness.find(&changed);
    fixture.harness.capture("publish-menu-linked");
    fixture.harness.click("menu:Publish");
    fixture.wait_for_publish();
    fixture.harness.click("button:close");
    fixture.harness.find(&linked);
    let second = fixture.published();
    assert_ne!(second[0], first[0]);
    assert_eq!(second[1], first[1]);

    // The settings publish all again, or remove the link and leave the files.
    fixture.choose("Publish Settings…");
    fixture.harness.capture("publish-settings");
    fixture.harness.click("button:publish-again");
    fixture.wait_for_publish();
    fixture.harness.click("button:close");
    let third = fixture.published();
    assert_eq!(third.len(), 2);
    assert!(third[0] != second[0] && third[1] != second[1]);
    fixture.choose("Publish Settings…");
    fixture.harness.click("button:remove-link");
    assert_eq!(fixture.harness.lookup("publish-dialog"), None);
    assert_eq!(fixture.harness.lookup(&linked), None);
    assert_eq!(fixture.published(), third);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn what_is_missing_in_the_publish_dialog_is_said() {
    let mut fixture = Fixture::new("publish-incomplete");
    // The command is about the album shown.
    fixture.harness.click(&format!("album:{ALBUM}"));
    fixture.harness.keys("secondary-shift-p");
    type_text(&mut fixture.harness, "shown album");
    fixture.harness.keys("enter");
    fixture.harness.find("publish-dialog");

    // Without an export preset it cannot be linked, and the dialog leads to where one is saved.
    fixture.harness.click("button:accept");
    fixture.harness.find("publish-error");
    fixture.harness.capture("publish-no-preset");
    assert!(!fixture.out.exists());
    fixture.harness.click("button:open-export");
    fixture.harness.find("export-dialog");
    assert_eq!(fixture.harness.lookup("publish-dialog"), None);
}
