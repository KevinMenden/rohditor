// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

use std::path::Path;

use rohditor_core::{CpuPipeline, RenderOptions};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{DemosaicMethod, RecipeSection};
use rohditor_raw::{RawDecoder, RawError, RawSession};
use rohditor_sidecar::load_recipe;
use tempfile::TempDir;

use super::*;
use crate::coordinator::test_support::{PathDecoder, sized_frame};

/// A folder with stand-ins for RAW files, which `decoder` serves.
struct Shoot {
    folder: TempDir,
    decoder: PathDecoder,
}

impl Shoot {
    fn new() -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
            decoder: PathDecoder::default(),
        }
    }

    fn id(&self, name: &str) -> PhotoId {
        PhotoId::original(self.folder.path().join(name))
    }

    /// A photo of a ramp whose brightest pixel is `brightest`.
    fn with_photo(mut self, name: &str, brightest: f32) -> Self {
        let path = self.folder.path().join(name);
        std::fs::write(&path, b"raw").unwrap();
        self.decoder = (self.decoder).with(path.to_str().unwrap(), ramp(brightest));
        self
    }

    fn request(self, preset: &Preset, names: &[&str]) -> (TempDir, PresetBatchRequest) {
        let photos = (names.iter())
            .map(|name| PresetTarget::Closed(self.id(name)))
            .collect();
        let request = request(Arc::new(self.decoder), preset, photos);
        (self.folder, request)
    }
}

fn ramp(brightest: f32) -> RawFrame {
    let mut frame = sized_frame(64, 48);
    frame.mosaic = (0..64 * 48)
        .map(|index| ((index % 64) as f32 / 63.0 * brightest * f32::from(u16::MAX)) as u16)
        .collect();
    frame
}

fn request(
    decoder: Arc<dyn RawDecoder>,
    preset: &Preset,
    photos: Vec<PresetTarget>,
) -> PresetBatchRequest {
    PresetBatchRequest {
        preset: preset.clone(),
        photos,
        meter: ToneMeter {
            decoder,
            pipeline: CpuPipeline::default(),
            render_options: RenderOptions::default(),
            camera_look_cache: None,
        },
        luts: LutLibrary::new(None),
    }
}

/// A dark, faded, desaturated look: +2 EV of its own, which Auto tone replaces.
fn look() -> Preset {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 2.0;
    recipe.light.shadows = -0.8;
    recipe.light.contrast = 0.4;
    recipe.light.whites = -0.5;
    recipe.color.saturation = 0.5;
    Preset::new(
        "Look",
        &recipe,
        &[RecipeSection::Tone, RecipeSection::Saturation],
    )
    .unwrap()
    .with_auto_tone(true)
}

fn run_all(request: &PresetBatchRequest) -> Vec<PresetEvent> {
    run_until(request, &CancellationToken::new(), |_| {})
}

fn run_until(
    request: &PresetBatchRequest,
    cancel: &CancellationToken,
    mut seen: impl FnMut(&PresetEvent),
) -> Vec<PresetEvent> {
    let mut events = Vec::new();
    run(request, cancel, &mut |event| {
        seen(&event);
        events.push(event);
    });
    assert!(matches!(events.pop(), Some(PresetEvent::Ended)));
    events
}

fn outcomes(events: &[PresetEvent]) -> Vec<PresetOutcome> {
    (events.iter())
        .filter_map(|event| match event {
            PresetEvent::Finished { outcome, .. } => Some(outcome.clone()),
            _ => None,
        })
        .collect()
}

fn saved(folder: &TempDir, name: &str) -> Option<EditRecipe> {
    load_recipe(&PhotoId::original(folder.path().join(name))).unwrap()
}

/// The app's setting asks for a model that is not loaded, so using it as it is would fail.
#[test]
fn the_tone_is_measured_with_the_demosaic_of_the_edit() {
    let recipe = EditRecipe {
        demosaic: Some(DemosaicMethod::Rcd),
        ..EditRecipe::default()
    };
    let sections = [RecipeSection::Tone, RecipeSection::Demosaic];
    let preset = Preset::new("RCD", &recipe, &sections).unwrap();
    let shoot = Shoot::new().with_photo("dark.arw", 0.05);
    let (folder, mut request) = shoot.request(&preset.with_auto_tone(true), &["dark.arw"]);
    request.meter.render_options.demosaic = DemosaicAlgorithm::Neural;

    run_all(&request);

    let saved = saved(&folder, "dark.arw").unwrap();
    assert_eq!(saved.demosaic, Some(DemosaicMethod::Rcd));
    assert!(saved.light.exposure_ev > 0.0);
}

#[test]
fn a_dark_and_a_bright_photo_get_their_own_tone_and_the_same_look() {
    let shoot = (Shoot::new().with_photo("dark.arw", 0.05)).with_photo("bright.arw", 1.0);
    let names = ["dark.arw", "bright.arw"];
    let (folder, request) = shoot.request(&look(), &names);

    let events = run_all(&request);
    assert_eq!(outcomes(&events), vec![PresetOutcome::Applied; 2]);
    let [dark, bright] = names.map(|name| saved(&folder, name).unwrap());
    assert!(
        dark.light.exposure_ev > bright.light.exposure_ev + 0.3,
        "{} and {}",
        dark.light.exposure_ev,
        bright.light.exposure_ev
    );
    for recipe in [&dark, &bright] {
        assert_eq!((recipe.light.contrast, recipe.light.whites), (0.4, -0.5));
        assert_eq!(recipe.color.saturation, 0.5);
        assert!(recipe.light.shadows >= 0.0, "not the preset's own shadows");
    }

    // The look is not measured, so a second time finds the same tone.
    let events = run_all(&request);
    assert_eq!(outcomes(&events), vec![PresetOutcome::Unchanged; 2]);
}

#[test]
fn a_photo_that_fails_does_not_stop_the_others() {
    let shoot = Shoot::new().with_photo("a.arw", 0.3);
    // One that is not there, and one that the decoder refuses.
    std::fs::write(shoot.folder.path().join("damaged.arw"), b"raw").unwrap();
    let (folder, request) = shoot.request(&look(), &["gone.arw", "damaged.arw", "a.arw"]);
    let outcomes = outcomes(&run_all(&request));
    assert!(matches!(
        outcomes.as_slice(),
        [
            PresetOutcome::Failed(_),
            PresetOutcome::Failed(_),
            PresetOutcome::Applied
        ]
    ));
    assert_eq!(saved(&folder, "damaged.arw"), None);
    assert!(saved(&folder, "a.arw").is_some());
}

#[test]
fn a_cancel_leaves_the_rest_alone() {
    let shoot = (Shoot::new().with_photo("a.arw", 0.3)).with_photo("b.arw", 0.3);
    let (folder, request) = shoot.request(&look(), &["a.arw", "b.arw"]);
    let cancel = CancellationToken::new();
    let events = run_until(&request, &cancel, |event| {
        // While the second photo is being measured.
        if matches!(event, PresetEvent::Started { index: 1 }) {
            cancel.cancel();
        }
    });
    assert_eq!(outcomes(&events), [PresetOutcome::Applied]);
    assert!(saved(&folder, "a.arw").is_some());
    assert_eq!(saved(&folder, "b.arw"), None);
}

#[test]
fn a_black_photo_gets_the_look_and_keeps_its_tone() {
    let shoot = Shoot::new().with_photo("black.arw", 0.0);
    let mut own = EditRecipe::default();
    own.light.exposure_ev = 0.7;
    save_recipe(&shoot.id("black.arw"), &own).unwrap();
    let (folder, request) = shoot.request(&look(), &["black.arw"]);
    assert_eq!(
        outcomes(&run_all(&request)),
        [PresetOutcome::AppliedWithoutAutoTone]
    );
    let recipe = saved(&folder, "black.arw").unwrap();
    assert_eq!((recipe.light.exposure_ev, recipe.light.shadows), (0.7, 0.0));
    assert_eq!(recipe.light.contrast, 0.4);
}

/// Saves other edits to the photo each time it is decoded, as an editor would meanwhile.
struct EditingDecoder(PathDecoder);

impl RawDecoder for EditingDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        let mut recipe = EditRecipe::default();
        recipe.presence.clarity = 0.3;
        save_recipe(&PhotoId::original(path), &recipe).unwrap();
        self.0.open(path)
    }
}

#[test]
fn a_photo_edited_while_it_is_measured_is_left_alone() {
    let shoot = Shoot::new().with_photo("a.arw", 0.3);
    let photo = shoot.id("a.arw");
    let request = request(
        Arc::new(EditingDecoder(shoot.decoder)),
        &look(),
        vec![PresetTarget::Closed(photo.clone())],
    );
    assert_eq!(
        outcomes(&run_all(&request)),
        [PresetOutcome::Failed(EDITS_CHANGED.to_owned())]
    );
    let recipe = load_recipe(&photo).unwrap().unwrap();
    assert_eq!((recipe.presence.clarity, recipe.light.contrast), (0.3, 0.0));
}

#[test]
fn the_open_photo_is_only_measured() {
    let shoot = Shoot::new().with_photo("a.arw", 0.05);
    let photo = shoot.id("a.arw");
    let edits = EditRecipe::default();
    let target = PresetTarget::Open {
        path: photo.path().to_owned(),
        frame: Arc::new(ramp(0.05)),
        recipe: Box::new(edits.clone()),
    };
    // Its frame is there already: nothing is decoded.
    let request = request(Arc::new(PathDecoder::default()), &look(), vec![target]);
    let events = run_all(&request);
    let Some(PresetEvent::Measured { tone: Ok(tone), .. }) = events.last() else {
        panic!("{events:?}");
    };
    assert!(tone.join(&edits).unwrap().light.exposure_ev > 0.0);
    assert_eq!(load_recipe(&photo).unwrap(), None);
}

#[test]
fn a_preset_without_auto_tone_decodes_nothing() {
    let mut shoot = Shoot::new().with_photo("a.arw", 0.3);
    shoot.decoder = PathDecoder::default();
    let (folder, request) = shoot.request(&look().with_auto_tone(false), &["a.arw"]);
    assert_eq!(outcomes(&run_all(&request)), [PresetOutcome::Applied]);
    assert_eq!(saved(&folder, "a.arw").unwrap().light.exposure_ev, 2.0);
    assert_eq!(outcomes(&run_all(&request)), [PresetOutcome::Unchanged]);
}

#[test]
fn the_tone_the_photo_had_before_does_not_matter() {
    let shoot = (Shoot::new().with_photo("plain.arw", 0.3)).with_photo("pushed.arw", 0.3);
    let mut pushed = EditRecipe::default();
    pushed.light.exposure_ev = 3.0;
    pushed.light.blacks = 0.5;
    save_recipe(&shoot.id("pushed.arw"), &pushed).unwrap();
    // A preset that leaves the Tone section to the photo.
    let mut recipe = EditRecipe::default();
    recipe.color.saturation = 0.5;
    let preset =
        (Preset::new("Color", &recipe, &[RecipeSection::Saturation]).unwrap()).with_auto_tone(true);
    let (folder, request) = shoot.request(&preset, &["plain.arw", "pushed.arw"]);

    assert_eq!(
        outcomes(&run_all(&request)),
        vec![PresetOutcome::Applied; 2]
    );
    let light = |name| saved(&folder, name).unwrap().light;
    assert_eq!(light("pushed.arw"), light("plain.arw"));
    assert_eq!(
        outcomes(&run_all(&request)),
        vec![PresetOutcome::Unchanged; 2]
    );
}
