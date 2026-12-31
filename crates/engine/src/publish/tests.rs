// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rohditor_core::{PluginSet, TiffCompression};
use rohditor_edit::{DemosaicMethod, EditRecipe};
use rohditor_plugin::{COMPONENT_FILE, MANIFEST_FILE, PluginHost};
use rohditor_sidecar::marks::MarksChange;
use rohditor_sidecar::photo_metadata::PhotoMetadata;
use rohditor_sidecar::{load_recipe, save_recipe, update_photo_metadata};

use super::PublishState::{Changed, Missing, New, UpToDate};
use super::*;
use crate::albums::AlbumStore;
use crate::batch_export::tests::{FakeDecoder, TestDirectory};
use crate::batch_export::{BatchEvent, BatchSummary, FileOutcome};
use crate::coordinator::test_support::{
    fixture_export_format, fixture_plugin_recipe, fixture_plugin_set, flat_neural,
};
use crate::export_choices::ExportChoices;
use crate::export_options::ExportKind;
use crate::export_presets::ExportPreset;

const ALBUM: &str = "Holiday";
const PRESET: &str = "Web";

/// An album of three photos, `a.arw` to `c.arw`, linked to the folder `out` with a PNG preset.
struct Fixture {
    directory: TestDirectory,
    albums: AlbumStore,
    presets: ExportPresetStore,
    credits: ExportCredits,
    luts: LutStore,
    pipeline: CpuPipeline,
    photos: Vec<PhotoId>,
}

impl Fixture {
    fn new(template: &str) -> Self {
        let directory = TestDirectory::new();
        let photos: Vec<_> = ["a.arw", "b.arw", "c.arw"]
            .map(|name| PhotoId::original(directory.photo(name)))
            .to_vec();
        let config = directory.output("config");
        let mut albums = AlbumStore::load(Some(&config));
        albums.save(Album::new(ALBUM, &photos).unwrap()).unwrap();
        let target = PublishTarget::new(&directory.output("out"), PRESET, template).unwrap();
        albums.set_publish_target(ALBUM, Some(target)).unwrap();
        let mut choices = ExportChoices::default();
        choices.options.kind = ExportKind::Png;
        let mut presets = ExportPresetStore::load(Some(&config));
        presets
            .save(ExportPreset::new(PRESET, choices).unwrap())
            .unwrap();
        Self {
            directory,
            albums,
            presets,
            credits: ExportCredits::default(),
            luts: LutStore::default(),
            pipeline: CpuPipeline::default(),
            photos,
        }
    }

    fn change_options(&mut self, change: impl FnOnce(&mut ExportOptions)) {
        let preset = self.presets.get(PRESET).unwrap();
        let mut choices = preset.choices().clone();
        change(&mut choices.options);
        let preset = preset.with_choices(choices).unwrap();
        self.presets.update(preset).unwrap();
    }

    fn publisher_of(&self, album: &str) -> Result<Publisher, PublishError> {
        Publisher::new(
            self.albums.get(album).unwrap(),
            &self.presets,
            &self.directory.output("records"),
            self.credits.clone(),
            self.luts.clone(),
            self.pipeline.clone(),
        )
    }

    fn plan(&self) -> PublishPlan {
        self.publisher_of(ALBUM).unwrap().plan().unwrap()
    }

    fn states(&self) -> Vec<PublishState> {
        (self.plan().photos().iter())
            .map(|planned| planned.state)
            .collect()
    }

    fn start(&self, decoder: FakeDecoder) -> Result<BatchExport, PublishError> {
        self.start_with(decoder, Arc::new(|| {}))
    }

    fn start_with(&self, decoder: FakeDecoder, wake: WakeFn) -> Result<BatchExport, PublishError> {
        let publisher = self.publisher_of(ALBUM)?;
        publisher.start(publisher.plan()?, rendering(), Arc::new(decoder), wake)
    }

    /// Publish, and return the names of the files that were written.
    fn publish(&self) -> Vec<String> {
        let summary = finish(&self.start(FakeDecoder::default()).unwrap(), |_| {});
        assert_eq!(summary.exported(), summary.total, "{summary:?}");
        written(&summary)
    }

    fn assert_nothing_to_publish(&self) {
        assert!(matches!(
            self.start(FakeDecoder::default()),
            Err(PublishError::Batch(BatchError::NoPhotos))
        ));
    }

    fn published(&self, name: &str) -> PathBuf {
        self.directory.output("out").join(name)
    }

    /// The names of all files in the published folder.
    fn folder(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.directory.output("out"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn rendering() -> PublishRendering {
    PublishRendering {
        render_options: RenderOptions::default(),
        backend: ExportBackend::Cpu,
        noise_cache: None,
        camera_look_cache: None,
        upscaler: None,
    }
}

fn finish(export: &BatchExport, mut on_event: impl FnMut(&BatchEvent)) -> BatchSummary {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        for event in export.try_events() {
            on_event(&event);
            if let BatchEvent::Finished(summary) = event {
                return summary;
            }
        }
        assert!(Instant::now() < deadline, "the publish did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn written(summary: &BatchSummary) -> Vec<String> {
    (summary.files.iter())
        .filter_map(|file| match &file.outcome {
            FileOutcome::Exported { destination, .. } => Some(destination),
            _ => None,
        })
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

fn expose(photo: &PhotoId, exposure_ev: f32) {
    let mut recipe = load_recipe(photo).unwrap().unwrap_or_default();
    recipe.light.exposure_ev = exposure_ev;
    save_recipe(photo, &recipe).unwrap();
}

#[test]
fn a_second_publish_exports_nothing() {
    let fixture = Fixture::new("{name}");
    assert_eq!(fixture.states(), [New; 3]);
    assert_eq!(fixture.publish(), ["a.png", "b.png", "c.png"]);
    assert_eq!(fixture.states(), [UpToDate; 3]);
    fixture.assert_nothing_to_publish();
}

#[test]
fn publishing_all_again_replaces_the_files_and_leaves_missing_photos() {
    let fixture = Fixture::new("{name}");
    fixture.publish();
    fs::remove_file(fixture.photos[1].path()).unwrap();
    let mut plan = fixture.plan();
    assert_eq!(plan.exported(), 0);
    plan.publish_all_again();
    assert_eq!((plan.exported(), plan.count(Missing)), (2, 1));

    let publisher = fixture.publisher_of(ALBUM).unwrap();
    let export = (publisher.start(
        plan,
        rendering(),
        Arc::new(FakeDecoder::default()),
        Arc::new(|| {}),
    ))
    .unwrap();
    assert_eq!(written(&finish(&export, |_| {})), ["a.png", "c.png"]);
    assert_eq!(fixture.folder(), ["a.png", "b.png", "c.png"]);
    fixture.assert_nothing_to_publish();
}

#[test]
fn one_changed_edit_exports_one_file_under_its_old_name() {
    let mut fixture = Fixture::new("{seq:2}");
    assert_eq!(fixture.publish(), ["01.png", "02.png", "03.png"]);
    let before = fs::read(fixture.published("02.png")).unwrap();

    expose(&fixture.photos[1], -1.0);
    assert_eq!(fixture.states(), [UpToDate, Changed, UpToDate]);
    assert_eq!(fixture.publish(), ["02.png"]);
    assert_ne!(fs::read(fixture.published("02.png")).unwrap(), before);

    // Its position in the album does not matter any more, and that of a new photo gives a number
    // that is taken.
    fixture
        .albums
        .remove_photos(ALBUM, &fixture.photos[..1])
        .unwrap();
    let new = PhotoId::original(fixture.directory.photo("d.arw"));
    fixture.albums.add_photos(ALBUM, &[new]).unwrap();
    expose(&fixture.photos[1], 0.5);
    assert_eq!(fixture.states(), [Changed, UpToDate, New]);
    assert_eq!(fixture.publish(), ["02.png", "03-1.png"]);
}

#[test]
fn every_part_that_changes_the_file_makes_the_photo_changed() {
    let mut fixture = Fixture::new("{name}");
    fixture.publish();

    let title = PhotoMetadata {
        title: "Dawn".to_owned(),
        ..PhotoMetadata::default()
    };
    update_photo_metadata(&fixture.photos[0], |_| title.clone()).unwrap();
    fs::write(fixture.photos[1].path(), b"another raw").unwrap();
    assert_eq!(fixture.states(), [Changed, Changed, UpToDate]);
    fixture.publish();
    fixture.credits.creator = "Zoë".to_owned();
    assert_eq!(fixture.states(), [Changed; 3]);
    fixture.publish();

    // Without the words in the file, changes to them do not count.
    fixture.change_options(|options| options.descriptive_metadata = false);
    assert_eq!(fixture.publish().len(), 3);
    fixture.credits.creator = "Someone".to_owned();
    assert_eq!(fixture.states(), [UpToDate; 3]);

    // A rating is not part of an export.
    rohditor_sidecar::update_marks(&fixture.photos[2], |marks| {
        marks.with(MarksChange::Rating(4))
    })
    .unwrap();
    assert_eq!(fixture.states(), [UpToDate; 3]);
}

#[test]
fn installing_the_lut_of_an_edit_makes_the_photo_changed() {
    let mut fixture = Fixture::new("{name}");
    let cube = fixture.directory.output("Red.cube");
    fs::write(&cube, format!("LUT_3D_SIZE 2\n{}", "1 0 0\n".repeat(8))).unwrap();
    let mut luts = LutStore::open(Some(&fixture.directory.output("config")));
    let recipe = EditRecipe {
        lut: Some(luts.import(&cube).unwrap().look()),
        ..EditRecipe::default()
    };
    save_recipe(&fixture.photos[0], &recipe).unwrap();
    fixture.publish();
    fixture.luts = luts;
    assert_eq!(fixture.states(), [Changed, UpToDate, UpToDate]);
}

#[test]
fn a_lut_that_is_switched_off_in_one_edit_and_used_in_another_changes_neither() {
    let mut fixture = Fixture::new("{name}");
    let cube = fixture.directory.output("Red.cube");
    fs::write(&cube, format!("LUT_3D_SIZE 2\n{}", "1 0 0\n".repeat(8))).unwrap();
    let mut luts = LutStore::open(Some(&fixture.directory.output("config")));
    let look = luts.import(&cube).unwrap().look();
    fixture.luts = luts;
    for (photo, amount) in fixture.photos.iter().zip([0.0, 1.0]) {
        let mut look = look.clone();
        look.amount = amount;
        let recipe = EditRecipe {
            lut: Some(look),
            ..EditRecipe::default()
        };
        save_recipe(photo, &recipe).unwrap();
    }
    fixture.publish();
    assert_eq!(fixture.states(), [UpToDate; 3]);
}

#[test]
fn a_photo_published_without_its_plugin_is_changed_once_the_plugin_runs() {
    let mut fixture = Fixture::new("{name}");
    save_recipe(&fixture.photos[0], &fixture_plugin_recipe()).unwrap();
    fixture.publish();
    assert_eq!(fixture.states(), [UpToDate; 3]);
    let without = fs::read(fixture.published("a.png")).unwrap();
    fixture.pipeline = CpuPipeline::default().with_plugins(fixture_plugin_set());
    assert_eq!(fixture.states(), [Changed, UpToDate, UpToDate]);
    assert_eq!(fixture.publish(), ["a.png"]);
    assert_ne!(fs::read(fixture.published("a.png")).unwrap(), without);
    assert_eq!(fixture.states(), [UpToDate; 3]);
}

/// The fixture plugin in the folder `name`, as if it was updated.
fn newer_plugin(name: &str) -> PluginSet {
    let installed = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../plugin/tests/fixtures")
        .join(name);
    let updated = tempfile::tempdir().unwrap();
    let component = updated.path().join(COMPONENT_FILE);
    fs::copy(installed.join(COMPONENT_FILE), component).unwrap();
    let manifest = fs::read_to_string(installed.join(MANIFEST_FILE)).unwrap();
    let newer = manifest.replace("\nversion = \"0.1.0\"", "\nversion = \"0.2.0\"");
    assert_ne!(newer, manifest);
    fs::write(updated.path().join(MANIFEST_FILE), newer).unwrap();
    let plugin = PluginHost::new(None).unwrap().load(updated.path()).unwrap();
    PluginSet::default().with_plugin(Arc::new(plugin))
}

#[test]
fn another_version_of_the_plugin_that_encodes_the_files_exports_all() {
    let mut fixture = Fixture::new("{name}");
    let (plugins, format) = fixture_export_format("dump");
    fixture.change_options(|options| options.kind = ExportKind::Plugin(format));
    fixture.pipeline = CpuPipeline::default().with_plugins(plugins);
    assert_eq!(fixture.publish(), ["a.dump", "b.dump", "c.dump"]);
    assert_eq!(fixture.states(), [UpToDate; 3]);
    fixture.pipeline = CpuPipeline::default().with_plugins(newer_plugin("export-plugin"));
    assert_eq!(fixture.states(), [Changed; 3]);
    assert_eq!(fixture.publish(), ["a.dump", "b.dump", "c.dump"]);
}

#[test]
fn another_version_of_its_plugin_makes_a_photo_changed() {
    let mut fixture = Fixture::new("{name}");
    save_recipe(&fixture.photos[0], &fixture_plugin_recipe()).unwrap();
    fixture.pipeline = CpuPipeline::default().with_plugins(fixture_plugin_set());
    fixture.publish();

    let plugins = newer_plugin("test-plugin");
    fixture.pipeline = CpuPipeline::default().with_plugins(plugins);
    assert_eq!(fixture.states(), [Changed, UpToDate, UpToDate]);
}

#[test]
fn a_photo_published_without_the_neural_model_it_asks_for_is_changed_once_there_is_one() {
    let mut fixture = Fixture::new("{name}");
    let recipe = EditRecipe {
        demosaic: Some(DemosaicMethod::Neural),
        ..EditRecipe::default()
    };
    save_recipe(&fixture.photos[0], &recipe).unwrap();
    save_recipe(&fixture.photos[1], &EditRecipe::default()).unwrap();
    fixture.publish();
    assert_eq!(fixture.states(), [UpToDate; 3]);
    fixture.pipeline = CpuPipeline::default().with_neural(flat_neural());
    assert_eq!(fixture.states(), [Changed, UpToDate, UpToDate]);
    assert_eq!(fixture.publish(), ["a.png"]);
    assert_eq!(fixture.states(), [UpToDate; 3]);
}

#[test]
fn changed_preset_options_export_all() {
    let mut fixture = Fixture::new("{name}");
    fixture.publish();
    fixture.change_options(|options| options.dither = true);
    assert_eq!(fixture.states(), [Changed; 3]);
    assert_eq!(fixture.publish(), ["a.png", "b.png", "c.png"]);
    assert_eq!(fixture.folder(), ["a.png", "b.png", "c.png"]);
}

#[test]
fn another_format_leaves_the_old_files_over() {
    let mut fixture = Fixture::new("{name}");
    fixture.publish();
    assert!(fixture.plan().leftovers().is_empty());
    fixture.change_options(|options| {
        options.kind = ExportKind::Tiff;
        options.tiff_compression = TiffCompression::None;
    });
    assert_eq!(fixture.publish(), ["a.tif", "b.tif", "c.tif"]);
    let plan = fixture.plan();
    assert_eq!(plan.count(UpToDate), 3);
    let leftovers: Vec<_> = plan.leftovers().iter().map(|file| &file.path).collect();
    let old = ["a.png", "b.png", "c.png"].map(|name| fixture.published(name));
    assert_eq!(leftovers, old.iter().collect::<Vec<_>>());
}

#[test]
fn a_cancelled_publish_goes_on_where_it_stopped() {
    let fixture = Fixture::new("{name}");
    // Holds the publish back once the first photo is finished, until it is cancelled.
    let cancelled = Arc::new(AtomicBool::new(false));
    let (first, wait_for) = (fixture.published("a.png"), Arc::clone(&cancelled));
    let wake: WakeFn = Arc::new(move || {
        while first.exists() && !wait_for.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let export = fixture.start_with(FakeDecoder::default(), wake).unwrap();
    let summary = finish(&export, |event| {
        if matches!(event, BatchEvent::FileFinished { index: 0, .. }) {
            export.cancel();
            cancelled.store(true, Ordering::Relaxed);
        }
    });
    assert!(summary.cancelled);
    assert_eq!(fixture.folder(), ["a.png"]);
    assert_eq!(fixture.states(), [UpToDate, New, New]);
    assert_eq!(fixture.publish(), ["b.png", "c.png"]);
}

#[test]
fn a_failed_photo_is_reported_and_tried_again() {
    let fixture = Fixture::new("{name}");
    let export = fixture.start(FakeDecoder::failing(&["b.arw"])).unwrap();
    let summary = finish(&export, |_| {});
    assert_eq!((summary.exported(), summary.failed()), (2, 1));
    assert_eq!(fixture.states(), [UpToDate, New, UpToDate]);
    assert_eq!(fixture.publish(), ["b.png"]);
}

#[test]
fn a_foreign_file_with_the_same_name_stays_untouched() {
    let fixture = Fixture::new("{name}");
    fs::create_dir(fixture.directory.output("out")).unwrap();
    fs::write(fixture.published("a.png"), b"mine").unwrap();
    assert_eq!(fixture.publish(), ["a-1.png", "b.png", "c.png"]);
    assert_eq!(fs::read(fixture.published("a.png")).unwrap(), b"mine");
    // Nor when the photo is published again.
    expose(&fixture.photos[0], 1.0);
    assert_eq!(fixture.publish(), ["a-1.png"]);
    assert_eq!(fs::read(fixture.published("a.png")).unwrap(), b"mine");
    assert!(fixture.plan().leftovers().is_empty());
}

#[test]
fn a_file_that_the_user_put_in_the_place_of_a_published_one_is_kept() {
    let mut fixture = Fixture::new("{name}");
    fixture.publish();
    fs::write(fixture.published("a.png"), b"retouched").unwrap();
    assert_eq!(fixture.states(), [New, UpToDate, UpToDate]);
    expose(&fixture.photos[0], 1.0);
    assert_eq!(fixture.publish(), ["a-1.png"]);
    assert_eq!(fs::read(fixture.published("a.png")).unwrap(), b"retouched");

    // From now on the photo has the new name, and the user's file is not offered for deletion.
    expose(&fixture.photos[0], 0.5);
    assert_eq!(fixture.publish(), ["a-1.png"]);
    assert_eq!(fixture.states(), [UpToDate; 3]);
    fixture
        .albums
        .remove_photos(ALBUM, &fixture.photos[..1])
        .unwrap();
    let plan = fixture.plan();
    let leftovers: Vec<_> = plan.leftovers().iter().map(|file| &file.path).collect();
    assert_eq!(leftovers, [&fixture.published("a-1.png")]);
}

#[test]
fn a_published_file_that_only_got_another_time_is_still_ours() {
    let fixture = Fixture::new("{name}");
    fixture.publish();
    let file = fs::File::options()
        .write(true)
        .open(fixture.published("a.png"))
        .unwrap();
    file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000))
        .unwrap();
    assert_eq!(fixture.states(), [UpToDate; 3]);
    expose(&fixture.photos[0], 1.0);
    assert_eq!(fixture.publish(), ["a.png"]);
}

#[test]
fn a_file_that_is_replaced_during_the_publish_is_kept() {
    let fixture = Fixture::new("{name}");
    fixture.publish();
    for photo in &fixture.photos {
        expose(photo, 1.0);
    }
    // Holds the publish back at its first event, after the plan and before any file is written.
    let replaced = Arc::new(AtomicBool::new(false));
    let wait_for = Arc::clone(&replaced);
    let wake: WakeFn = Arc::new(move || {
        while !wait_for.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let export = fixture.start_with(FakeDecoder::default(), wake).unwrap();
    fs::write(fixture.published("c.png"), b"retouched").unwrap();
    replaced.store(true, Ordering::Relaxed);
    let summary = finish(&export, |_| {});
    assert_eq!((summary.exported(), summary.failed()), (2, 1));
    assert_eq!(fs::read(fixture.published("c.png")).unwrap(), b"retouched");
    assert_eq!(fixture.publish(), ["c-1.png"]);
}

#[test]
fn a_file_that_is_gone_from_the_folder_comes_back_under_its_name() {
    let mut fixture = Fixture::new("{seq}");
    fixture.publish();
    fs::remove_file(fixture.published("3.png")).unwrap();
    assert_eq!(fixture.states(), [UpToDate, UpToDate, New]);
    // The number 3 would be free, but it belongs to the photo that had it.
    let new = PhotoId::original(fixture.directory.photo("d.arw"));
    fixture
        .albums
        .remove_photos(ALBUM, &fixture.photos[1..])
        .unwrap();
    let c = fixture.photos[2].clone();
    let extra = PhotoId::original(fixture.directory.photo("e.arw"));
    fixture.albums.add_photos(ALBUM, &[extra, new, c]).unwrap();
    assert_eq!(fixture.states(), [UpToDate, New, New, New]);
    assert_eq!(fixture.publish(), ["2-1.png", "3-1.png", "3.png"]);
}

#[test]
fn an_album_rename_keeps_the_link_and_the_folder() {
    let mut fixture = Fixture::new("{name}");
    fixture.publish();
    fixture.albums.rename(ALBUM, "Summer").unwrap();
    let albums = AlbumStore::load(Some(&fixture.directory.output("config")));
    assert!(albums.warnings().is_empty());
    fixture.albums = albums;
    let plan = fixture.publisher_of("Summer").unwrap().plan().unwrap();
    assert_eq!(plan.count(UpToDate), 3);
}

#[test]
fn a_virtual_copy_and_its_original_are_both_published() {
    let mut fixture = Fixture::new("{name}");
    let copy = PhotoId::virtual_copy(fixture.photos[0].path(), 2);
    expose(&copy, 2.0);
    fixture
        .albums
        .add_photos(ALBUM, std::slice::from_ref(&copy))
        .unwrap();
    assert_eq!(
        fixture.publish(),
        ["a.png", "b.png", "c.png", "a-copy-2.png"]
    );
    assert_ne!(
        fs::read(fixture.published("a.png")).unwrap(),
        fs::read(fixture.published("a-copy-2.png")).unwrap()
    );
    expose(&copy, 1.0);
    assert_eq!(fixture.states(), [UpToDate, UpToDate, UpToDate, Changed]);
    // Deleted, it must not be exported as an unedited photo.
    fs::remove_file(copy.sidecar_path().unwrap()).unwrap();
    assert_eq!(fixture.states(), [UpToDate, UpToDate, UpToDate, Missing]);
}

#[test]
fn a_missing_photo_is_left_as_it_is_and_one_that_left_the_album_is_left_over() {
    let mut fixture = Fixture::new("{name}");
    fixture.publish();
    fs::remove_file(fixture.photos[0].path()).unwrap();
    fixture
        .albums
        .remove_photos(ALBUM, &fixture.photos[1..2])
        .unwrap();
    assert_eq!(fixture.states(), [Missing, UpToDate]);
    let plan = fixture.plan();
    let [left] = plan.leftovers() else {
        panic!("{:?}", plan.leftovers());
    };
    assert_eq!(left.photo, fixture.photos[1]);
    assert_eq!(left.path, fixture.published("b.png"));
    fixture.assert_nothing_to_publish();
    assert_eq!(fixture.folder(), ["a.png", "b.png", "c.png"]);
}

#[test]
fn another_folder_never_replaces_what_is_in_it() {
    let mut fixture = Fixture::new("{name}");
    fixture.publish();
    let other = fixture.directory.output("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("a.png"), b"mine").unwrap();
    let old = (fixture.albums.get(ALBUM).unwrap().publish_target()).unwrap();
    let target = old.with_settings(&other, PRESET, "{name}").unwrap();
    assert_eq!(target.id(), old.id());
    fixture
        .albums
        .set_publish_target(ALBUM, Some(target))
        .unwrap();
    assert_eq!(fixture.publish(), ["a-1.png", "b.png", "c.png"]);
    assert_eq!(fs::read(other.join("a.png")).unwrap(), b"mine");
    assert_eq!(fixture.plan().leftovers().len(), 3);
}

#[test]
fn an_edit_saved_during_the_publish_is_published_next_time() {
    let fixture = Fixture::new("{name}");
    let publisher = fixture.publisher_of(ALBUM).unwrap();
    let recorder = Recorder {
        planned: publisher.plan().unwrap().photos().to_vec(),
        record: Mutex::new(publisher.plan().unwrap().record),
        fingerprints: Arc::clone(&publisher.fingerprints),
    };
    fs::create_dir(fixture.directory.output("out")).unwrap();
    expose(&fixture.photos[1], 1.0);
    for (index, name) in ["a.png", "b.png"].into_iter().enumerate() {
        fs::write(fixture.published(name), b"png").unwrap();
        recorder.written(index, &fixture.published(name)).unwrap();
    }
    assert_eq!(fixture.states(), [UpToDate, Changed, New]);
}

#[test]
fn what_stops_a_publish_is_said() {
    let mut fixture = Fixture::new("{name}");
    fixture.publish();

    // Taking an unreadable record for an empty one would publish every photo twice.
    let target = (fixture.albums.get(ALBUM).unwrap().publish_target())
        .unwrap()
        .clone();
    let record = (fixture.directory.output("records")).join(format!("{}.json", target.id()));
    fs::write(&record, "damaged").unwrap();
    let publisher = fixture.publisher_of(ALBUM).unwrap();
    assert!(matches!(publisher.plan(), Err(PublishError::ReadRecord(_))));

    fixture.presets.delete(PRESET).unwrap();
    let error = fixture.publisher_of(ALBUM).err().unwrap().to_string();
    assert!(
        error.contains("\"Web\" of this album does not exist"),
        "{error}"
    );

    fixture.albums.set_publish_target(ALBUM, None).unwrap();
    assert!(matches!(
        fixture.publisher_of(ALBUM),
        Err(PublishError::NotLinked(_))
    ));
}

#[test]
fn a_target_is_checked_and_its_id_is_its_own() {
    let folder = std::env::temp_dir();
    let new = || PublishTarget::new(&folder, PRESET, "{name}").unwrap();
    assert_ne!(new().id(), new().id());
    assert!(PublishTarget::new(Path::new("out"), PRESET, "{name}").is_err());
    assert!(PublishTarget::new(&folder, PRESET, "{nope}").is_err());
    // The id becomes a file name, so one from a file must not lead elsewhere.
    let target = new();
    let json = serde_json::to_string(&target).unwrap();
    assert_eq!(
        serde_json::from_str::<PublishTarget>(&json).unwrap(),
        target
    );
    let elsewhere = json.replace(target.id(), "../../elsewhere");
    assert!(serde_json::from_str::<PublishTarget>(&elsewhere).is_err());
}

#[test]
fn an_album_is_proposed_a_folder_of_its_own_in_the_main_folder() {
    let main = std::env::temp_dir();
    let proposed = |album| PublishTarget::proposed_folder(&main, album);
    assert_eq!(proposed("Holiday"), main.join("Holiday"));
    // Never outside of the main folder.
    assert_eq!(proposed("2026/Norway"), main.join("2026_Norway"));
    assert_eq!(proposed("..").parent(), Some(main.as_path()));
}
