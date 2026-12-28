//! The tools end to end: an MCP client talks to the server over an in-memory pipe, and the
//! headless host serves a folder of fixture photos whose decoder makes a small synthetic frame.

#![allow(clippy::unwrap_used)]

mod camera_look;
mod edits;
mod export;
mod live;
mod luts;
mod masks;
mod match_tone;
mod presets;
mod save_style;
mod skills;
mod style;
mod virtual_copies;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt as _};
use rohditor_core::{CancellationToken, CpuPipeline};
use rohditor_gpu::ExportBackend;
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, EncodedPreview, EncodedPreviewFormat, LevelPattern,
    PhotometricInterpretation, RationalValue, RawDecoder, RawError, RawFileInfo, RawFrame,
    RawSession,
};
use rohditor_sidecar::marks::{ColorLabel, PhotoMarks};
use rohditor_sidecar::{save_recipe, update_marks};
use serde_json::{Value, json};

use crate::jpeg::{encode_jpeg, test_image};
use crate::{HeadlessHost, HostError, PhotoHost, PhotoServer, PreviewVariant, Roots, STATS_BINS};

/// Sensor size of the fixture frame: landscape and not square, so a swapped axis shows.
const SENSOR: (usize, usize) = (96, 64);

/// Decodes every file to the same frame: a smooth gradient over an RGGB mosaic. A file that
/// holds `b"dim"` got half the light.
struct FixtureDecoder;

/// The black level of the fixture frame.
const BLACK: f32 = 512.0;

impl RawDecoder for FixtureDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        let contents = fs::read(path).map_err(|error| RawError::Corrupt {
            path: path.to_owned(),
            reason: error.to_string(),
        })?;
        if contents == b"damaged" {
            return Err(RawError::Corrupt {
                path: path.to_owned(),
                reason: "damaged fixture".to_owned(),
            });
        }
        let light = if contents == b"dim" { 0.5 } else { 1.0 };
        Ok(Box::new(FixtureSession { light }))
    }
}

struct FixtureSession {
    /// What the light on the sensor is multiplied by.
    light: f32,
}

impl RawSession for FixtureSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        Ok(fixture_info())
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        let (width, height) = SENSOR;
        let mosaic: Vec<u16> = (0..width * height)
            .map(|index| {
                let (x, y) = (index % width, index / width);
                let level = 600 + 15 * x + 10 * y;
                // Green sites a little brighter, as in a real mosaic.
                let green = (x + y) % 2 == 1;
                let level = level + if green { 1_000 } else { 0 };
                (BLACK + (level as f32 - BLACK) * self.light) as u16
            })
            .collect();
        Ok(RawFrame {
            info: fixture_info(),
            row_stride: width,
            mosaic: Arc::from(mosaic),
        })
    }

    fn embedded_preview(&mut self) -> Result<Option<EncodedPreview>, RawError> {
        let bytes = encode_jpeg(&test_image(300, 200)).unwrap();
        Ok(Some(EncodedPreview {
            width: 300,
            height: 200,
            color_type: "rgb8".to_owned(),
            format: EncodedPreviewFormat::Jpeg,
            bytes: Arc::from(bytes),
            is_original_encoding: true,
        }))
    }
}

fn fixture_info() -> RawFileInfo {
    let (width, height) = SENSOR;
    RawFileInfo {
        format: "ARW".to_owned(),
        make: "SONY".to_owned(),
        model: "ILCE-7M3".to_owned(),
        clean_make: "Sony".to_owned(),
        clean_model: "ILCE-7M3".to_owned(),
        source_size_bytes: 1,
        source_identity: None,
        width,
        height,
        components_per_pixel: 1,
        source_bits_per_sample: Some(16),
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
            values: vec![BLACK; 4],
            repeat_width: 2,
            repeat_height: 2,
            components_per_pixel: 1,
        },
        white_levels: vec![30_000.0],
        as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.0), Some(1.5)],
        xyz_to_camera: [[0.0; 3]; 4],
        color_matrices: vec![CameraColorMatrix {
            illuminant: "D65".to_owned(),
            values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            origin: CameraMatrixOrigin::DecoderDatabase,
        }],
        orientation: Orientation::Normal,
        capture: CaptureMetadata {
            iso: Some(400),
            exposure_time: Some(RationalValue {
                numerator: 1,
                denominator: 250,
            }),
            aperture: Some(RationalValue {
                numerator: 28,
                denominator: 10,
            }),
            focal_length: Some(RationalValue {
                numerator: 35,
                denominator: 1,
            }),
            focus_distance: None,
            captured_at: Some("2026-12-01T10:30:00".to_owned()),
            lens_make: Some("Sony".to_owned()),
            lens_model: Some("FE 35mm F2.8 ZA".to_owned()),
        },
        embedded_preview: None,
        embedded_lens_correction: None,
        baseline_exposure: None,
    }
}

/// A shoot folder: `a.ARW` (edited: +1 EV and turned upright; three stars, red), `b.ARW` (untouched), `notes.txt`,
/// a `day2/` subfolder and, beside the root, `outside.ARW`.
struct Shoot {
    _scratch: tempfile::TempDir,
    root: PathBuf,
}

impl Shoot {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        fs::create_dir_all(scratch.path().join("shoot/day2")).unwrap();
        // Canonical, as the server answers with canonical paths (macOS links /tmp elsewhere).
        let root = scratch.path().join("shoot").canonicalize().unwrap();
        for name in ["a.ARW", "b.ARW", "notes.txt", "day2/c.ARW"] {
            fs::write(root.join(name), b"raw").unwrap();
        }
        fs::write(scratch.path().join("outside.ARW"), b"raw").unwrap();

        let mut recipe = rohditor_core::default_recipe(None);
        recipe.light.exposure_ev = 1.0;
        recipe.geometry.orientation_override = Some(Orientation::Rotate90);
        save_recipe(
            &rohditor_sidecar::PhotoId::original(root.join("a.ARW")),
            &recipe,
        )
        .unwrap();
        update_marks(
            &rohditor_sidecar::PhotoId::original(root.join("a.ARW")),
            |_| PhotoMarks {
                rating: 3,
                label: Some(ColorLabel::Red),
                ..PhotoMarks::default()
            },
        )
        .unwrap();
        Self {
            _scratch: scratch,
            root,
        }
    }

    fn path(&self, name: &str) -> String {
        self.root.join(name).display().to_string()
    }

    /// The headless host over this shoot.
    fn host(&self) -> HeadlessHost {
        let roots = Roots::new([self.root.clone()]).unwrap();
        HeadlessHost::new(
            roots,
            Arc::new(FixtureDecoder),
            CpuPipeline::without_optics(),
        )
        .with_export_backend(ExportBackend::Cpu)
    }

    /// The server over this shoot, connected to a client.
    async fn client(&self) -> RunningService<RoleClient, ()> {
        connect(Arc::new(self.host())).await
    }
}

/// A client connected to the server over `host`.
async fn connect(host: Arc<dyn PhotoHost>) -> RunningService<RoleClient, ()> {
    let (server_side, client_side) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let server = PhotoServer::new(host).serve(server_side).await.unwrap();
        server.waiting().await.unwrap();
    });
    ().serve(client_side).await.unwrap()
}

async fn call<C: rmcp::Service<RoleClient>>(
    client: &RunningService<RoleClient, C>,
    tool: &str,
    arguments: Value,
) -> CallToolResult {
    let Value::Object(arguments) = arguments else {
        panic!("arguments must be an object");
    };
    let request = CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments);
    client.call_tool(request).await.unwrap()
}

/// The structured result of a tool that succeeded.
fn structured(result: CallToolResult) -> Value {
    assert_ne!(result.is_error, Some(true), "{result:?}");
    result.structured_content.unwrap()
}

/// The error text of a tool that failed.
fn error_text(result: CallToolResult) -> String {
    assert_eq!(result.is_error, Some(true), "{result:?}");
    result.content[0].as_text().unwrap().text.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_offers_the_tools() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let tools = client.list_all_tools().await.unwrap();
    let mut names: Vec<_> = tools.iter().map(|tool| tool.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "add_mask",
            "apply_preset",
            "apply_style",
            "auto_adjust",
            "copy_settings",
            "describe_parameters",
            "export",
            "get_editing_guide",
            "get_edits",
            "get_style_skill",
            "list_photos",
            "list_presets",
            "list_style_skills",
            "match_tone",
            "photo_info",
            "photo_stats",
            "remove_mask",
            "render_preview",
            "reset",
            "save_preset",
            "save_style_skill",
            "set_mask_inverted",
            "set_mask_parameters",
            "set_parameters",
        ]
    );
    let writes = [
        "add_mask",
        "apply_preset",
        "apply_style",
        "auto_adjust",
        "copy_settings",
        "export",
        "match_tone",
        "remove_mask",
        "reset",
        "save_preset",
        "save_style_skill",
        "set_mask_inverted",
        "set_mask_parameters",
        "set_parameters",
    ];
    for tool in &tools {
        let read_only = tool
            .annotations
            .as_ref()
            .and_then(|hints| hints.read_only_hint);
        let writes = writes.contains(&tool.name.as_ref());
        assert_eq!(read_only.unwrap_or(false), !writes, "{}", tool.name);
        assert!(
            tool.description
                .as_ref()
                .is_some_and(|text| !text.is_empty())
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn list_photos_shows_marks_edits_and_subfolders() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let listing = structured(call(&client, "list_photos", json!({})).await);
    assert_eq!(listing["folder"], shoot.root.display().to_string());
    assert_eq!(listing["folders"], json!([shoot.path("day2")]));
    assert_eq!(
        listing["photos"],
        json!([
            {"path": shoot.path("a.ARW"), "rating": 3, "color_label": "red",
             "pick_flag": "unflagged", "edited": true},
            {"path": shoot.path("b.ARW"), "rating": 0, "pick_flag": "unflagged", "edited": false},
        ])
    );

    let subfolder = structured(call(&client, "list_photos", json!({"folder": "day2"})).await);
    assert_eq!(subfolder["photos"][0]["path"], shoot.path("day2/c.ARW"));
}

#[tokio::test(flavor = "multi_thread")]
async fn photo_info_reports_capture_metadata_and_the_recipe_in_use() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let info = structured(call(&client, "photo_info", json!({"path": shoot.path("a.ARW")})).await);
    assert_eq!(info["camera"], "Sony ILCE-7M3");
    assert_eq!(info["lens"], "Sony FE 35mm F2.8 ZA");
    assert_eq!(info["iso"], 400);
    assert_eq!(info["shutter"], "1/250 s");
    assert_eq!(info["aperture"], 2.8);
    assert_eq!(info["focal_length_mm"], 35.0);
    assert_eq!(info["captured_at"], "2026-12-01T10:30:00");
    assert_eq!(
        (info["sensor_width"].clone(), info["sensor_height"].clone()),
        (json!(96), json!(64))
    );
    // The edit turns the photo upright.
    assert_eq!(
        (info["width"].clone(), info["height"].clone()),
        (json!(64), json!(96))
    );
    assert_eq!(info["camera_profile"], "Automatic");
    assert_eq!(info["rendering_profile"], "Rohditor Matched");
    assert_eq!(info["edited"], true);
    assert_eq!(info["rating"], 3);

    // An unedited photo reports the defaults it opens with.
    let info = structured(call(&client, "photo_info", json!({"path": "b.ARW"})).await);
    assert_eq!(
        (info["width"].clone(), info["height"].clone()),
        (json!(96), json!(64))
    );
    assert_eq!(info["edited"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn previews_are_jpegs_within_the_requested_size() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    for (variant, long_edge, expected) in [
        ("edited", 1024, (64, 96)),
        ("unedited", 1024, (96, 64)),
        ("camera", 1024, (300, 200)),
        ("camera", 150, (150, 100)),
    ] {
        let arguments =
            json!({"path": shoot.path("a.ARW"), "variant": variant, "max_long_edge": long_edge});
        let result = call(&client, "render_preview", arguments).await;
        assert_ne!(result.is_error, Some(true), "{result:?}");
        let image = result
            .content
            .iter()
            .find_map(|block| block.as_image())
            .unwrap();
        assert_eq!(image.mime_type, "image/jpeg");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&image.data)
            .unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(
            (decoded.width(), decoded.height()),
            expected,
            "{variant} at {long_edge}"
        );
    }

    // The edit (+1 EV) shows: the edited preview is brighter than the unedited one.
    let mean = |variant: &'static str| {
        let client = &client;
        let path = shoot.path("a.ARW");
        async move {
            let result = call(
                client,
                "render_preview",
                json!({"path": path, "variant": variant}),
            )
            .await;
            let image = result
                .content
                .iter()
                .find_map(|block| block.as_image())
                .unwrap();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&image.data)
                .unwrap();
            let pixels = image::load_from_memory(&bytes)
                .unwrap()
                .into_rgb8()
                .into_raw();
            pixels.iter().map(|&value| f64::from(value)).sum::<f64>() / pixels.len() as f64
        }
    };
    let (edited, unedited) = (mean("edited").await, mean("unedited").await);
    assert!(
        edited > unedited + 10.0,
        "edited {edited}, unedited {unedited}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn photo_stats_add_up() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let stats =
        structured(call(&client, "photo_stats", json!({"path": shoot.path("b.ARW")})).await);
    assert_eq!(
        (stats["width"].clone(), stats["height"].clone()),
        (json!(96), json!(64))
    );
    for channel in ["luminance", "red", "green", "blue"] {
        let bins = stats["histograms"][channel].as_array().unwrap();
        assert_eq!(bins.len(), STATS_BINS);
        let total: f64 = bins.iter().map(|bin| bin.as_f64().unwrap()).sum();
        assert!((total - 100.0).abs() < 0.1, "{channel}: {total}");
    }
    let percentiles = stats["luminance_percentiles"].as_array().unwrap();
    let levels: Vec<_> = percentiles
        .iter()
        .map(|p| p["level"].as_u64().unwrap())
        .collect();
    assert!(levels.is_sorted(), "{levels:?}");
    let mean = stats["mean"]["luminance"].as_f64().unwrap();
    assert!((levels[0] as f64..=levels[6] as f64).contains(&mean));
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_requests_come_back_as_tool_errors() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let outside = shoot.root.parent().unwrap().join("outside.ARW");
    for tool in ["photo_info", "render_preview", "photo_stats"] {
        let message = error_text(call(&client, tool, json!({"path": outside})).await);
        assert!(message.contains("outside the folders"), "{tool}: {message}");
    }
    let message = error_text(call(&client, "list_photos", json!({"folder": ".."})).await);
    assert!(message.contains("outside the folders"), "{message}");

    let message = error_text(call(&client, "photo_info", json!({"path": "missing.ARW"})).await);
    assert!(message.contains("does not exist"), "{message}");

    fs::write(shoot.root.join("b.ARW"), b"damaged").unwrap();
    let message = error_text(call(&client, "photo_info", json!({"path": "b.ARW"})).await);
    assert!(message.contains("damaged fixture"), "{message}");

    let arguments = json!({"path": "a.ARW", "max_long_edge": 4096});
    let message = error_text(call(&client, "render_preview", arguments).await);
    assert!(message.contains("max_long_edge"), "{message}");
}

#[test]
fn a_cancelled_render_stops_before_decoding() {
    let shoot = Shoot::new();
    let host = shoot.host();
    let cancel = CancellationToken::new();
    cancel.cancel();
    // A file the decoder would fail on shows that it was never decoded.
    fs::write(shoot.root.join("b.ARW"), b"damaged").unwrap();
    for variant in [PreviewVariant::Edited, PreviewVariant::Unedited] {
        let result = host.render(Path::new("b.ARW"), variant, 64, &cancel);
        assert!(
            matches!(result, Err(HostError::Cancelled)),
            "{variant:?}: {result:?}"
        );
    }
}
