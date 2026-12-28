//! Pictures of photos whose edit holds no fitted **Camera look** have the same look as their
//! export and as the photo in the editor.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rohditor_core::{CancellationToken, CpuPipeline, ExportSettings};
use rohditor_edit::{CameraTone, EditRecipe, RenderingProfileSelection};
use rohditor_engine::batch_export::{BatchNaming, FileOutcome};
use rohditor_engine::camera_look_cache::CameraLookCache;
use rohditor_gpu::ExportBackend;
use rohditor_raw::{
    EncodedPreview, EncodedPreviewFormat, RawDecoder, RawError, RawFileInfo, RawFrame, RawSession,
    SourceIdentity,
};
use rohditor_sidecar::{PhotoId, load_recipe, save_recipe};

use serde_json::json;

use super::{BLACK, Shoot, call, connect, fixture_info, structured};
use crate::{ExportRequest, HeadlessHost, PhotoHost, PreviewVariant, Roots};

/// Landscape, and the size of both the sensor and the camera JPEG.
const SIZE: (u32, u32) = (192, 128);

/// Decodes every file to a gray ramp from black to white with a camera JPEG that is brighter than
/// a neutral rendering, so a look can be fitted.
#[derive(Default)]
struct RampDecoder {
    /// How often a camera JPEG was read, once per fit.
    previews: Arc<AtomicUsize>,
}

impl RawDecoder for RampDecoder {
    fn open(&self, _path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        Ok(Box::new(RampSession {
            previews: Arc::clone(&self.previews),
        }))
    }
}

struct RampSession {
    previews: Arc<AtomicUsize>,
}

fn level(x: u32) -> f32 {
    x as f32 / (SIZE.0 - 1) as f32
}

impl RawSession for RampSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        let mut info = fixture_info();
        (info.width, info.height) = (SIZE.0 as usize, SIZE.1 as usize);
        info.as_shot_white_balance = [Some(1.0); 4];
        // Known, so the look can be kept.
        info.source_identity = Some(SourceIdentity {
            size_bytes: 3,
            modified_unix_nanos: Some(1),
            filesystem_device: None,
            filesystem_inode: None,
        });
        Ok(info)
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        let info = self.probe()?;
        let range = info.white_levels[0] - BLACK;
        let mosaic = (0..SIZE.1)
            .flat_map(|_| (0..SIZE.0).map(|x| (BLACK + level(x).powi(2) * range) as u16))
            .collect();
        Ok(RawFrame {
            info,
            row_stride: SIZE.0 as usize,
            mosaic,
        })
    }

    fn embedded_preview(&mut self) -> Result<Option<EncodedPreview>, RawError> {
        self.previews.fetch_add(1, Ordering::Relaxed);
        let image = image::RgbImage::from_fn(SIZE.0, SIZE.1, |x, _| {
            image::Rgb([(level(x).powf(0.6) * 255.0) as u8; 3])
        });
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode_image(&image)
            .unwrap();
        Ok(Some(EncodedPreview {
            width: SIZE.0,
            height: SIZE.1,
            color_type: "Rgb8".to_owned(),
            format: EncodedPreviewFormat::Jpeg,
            bytes: Arc::from(bytes),
            is_original_encoding: true,
        }))
    }
}

/// A host over `shoot` whose photos are all ramps, and how often it read a camera JPEG.
fn ramp_host(shoot: &Shoot, cache: Option<CameraLookCache>) -> (HeadlessHost, Arc<AtomicUsize>) {
    let decoder = RampDecoder::default();
    let previews = Arc::clone(&decoder.previews);
    let host = HeadlessHost::new(
        Roots::new([shoot.root.clone()]).unwrap(),
        Arc::new(decoder),
        CpuPipeline::without_optics(),
    )
    .with_export_backend(ExportBackend::Cpu)
    .with_camera_look_cache(cache);
    (host, previews)
}

fn pixels(host: &HeadlessHost, photo: &str, variant: PreviewVariant) -> Vec<u8> {
    let cancel = CancellationToken::new();
    let image = host.render(Path::new(photo), variant, 192, &cancel);
    image.unwrap().image.data().to_vec()
}

/// The look in the recipe that `photo` was exported with.
fn exported_look(host: &HeadlessHost, photo: &str) -> Option<CameraTone> {
    let request = ExportRequest {
        photos: vec![photo.into()],
        settings: ExportSettings::default(),
        naming: BatchNaming::default(),
    };
    let summary = host.export(&request, &CancellationToken::new()).unwrap();
    match &summary.files[0].outcome {
        FileOutcome::Exported { edit_recipe, .. } => edit_recipe.rendering.camera_tone.clone(),
        other => panic!("not exported: {other:?}"),
    }
}

#[test]
fn a_picture_has_the_look_of_the_export_without_saving_it() {
    let shoot = Shoot::new();
    let (host, _) = ramp_host(&shoot, None);
    let id = |name: &str| PhotoId::original(shoot.root.join(name));
    let look = exported_look(&host, "b.ARW");
    assert!(look.is_some(), "the fixture can be fitted");

    // The unedited `b.ARW`, against its own defaults saved with an explicit look.
    let edits = host.edits(Path::new("b.ARW"), &CancellationToken::new());
    let defaults = edits.unwrap().defaults;
    let with_tone = |tone: Option<CameraTone>| {
        let mut recipe = defaults.clone();
        recipe.rendering.camera_tone = tone;
        save_recipe(&id("day2/c.ARW"), &recipe).unwrap();
        pixels(&host, "day2/c.ARW", PreviewVariant::Edited)
    };
    let fitted = with_tone(look);
    let typical = with_tone(Some(CameraTone::static_fallback()));
    assert_ne!(fitted, typical);
    for variant in [PreviewVariant::Edited, PreviewVariant::Unedited] {
        assert_eq!(pixels(&host, "b.ARW", variant), fitted, "{variant:?}");
    }
    assert_eq!(load_recipe(&id("b.ARW")).unwrap(), None);

    // An edit saved without a look gets it too, and its sidecar stays as it was.
    assert_eq!(with_tone(None), fitted);
    let saved = load_recipe(&id("day2/c.ARW")).unwrap().unwrap();
    assert_eq!(saved.rendering.camera_tone, None);
}

#[test]
fn a_look_is_fitted_once_and_only_for_the_matched_profile() {
    let shoot = Shoot::new();
    let cache = CameraLookCache::new(shoot.root.join("looks"));
    let (host, previews) = ramp_host(&shoot, Some(cache));
    let mut neutral = EditRecipe::default();
    neutral.rendering.profile = RenderingProfileSelection::NEUTRAL;
    save_recipe(&PhotoId::original(shoot.root.join("day2/c.ARW")), &neutral).unwrap();
    pixels(&host, "day2/c.ARW", PreviewVariant::Edited);
    assert_eq!(previews.load(Ordering::Relaxed), 0);

    let first = pixels(&host, "b.ARW", PreviewVariant::Edited);
    assert_eq!(pixels(&host, "b.ARW", PreviewVariant::Unedited), first);
    assert!(exported_look(&host, "b.ARW").is_some());
    assert_eq!(previews.load(Ordering::Relaxed), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_tone_solves_with_the_look_it_was_measured_with() {
    let shoot = Shoot::new();
    let (host, _) = ramp_host(&shoot, None);
    let id = |name: &str| PhotoId::original(shoot.root.join(name));
    let edits = host.edits(Path::new("b.ARW"), &CancellationToken::new());
    let mut with_look = edits.unwrap().defaults;
    with_look.rendering.camera_tone = exported_look(&host, "b.ARW");
    assert!(with_look.rendering.camera_tone.is_some());
    save_recipe(&id("day2/c.ARW"), &with_look).unwrap();

    let client = connect(Arc::new(host)).await;
    let photos = json!({"paths": ["b.ARW", "day2/c.ARW"]});
    let results = structured(call(&client, "auto_adjust", photos).await);
    let [without, with] = [0, 1].map(|index| &results["photos"][index]);
    assert_eq!(without["changed"], true, "{results}");
    assert_eq!(without["values"], with["values"]);

    // The edit is saved without the look, and one that holds a look keeps it.
    let look = |name| {
        load_recipe(&id(name))
            .unwrap()
            .unwrap()
            .rendering
            .camera_tone
    };
    assert_eq!(look("b.ARW"), None);
    assert_eq!(look("day2/c.ARW"), with_look.rendering.camera_tone);
}
