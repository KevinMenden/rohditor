//! End-to-end tests of the plugin host against a real `wasm32-wasip2` component
//! (`tests/fixtures/test-plugin`, built from `tests/fixtures/guest` by `tests/fixtures/build.sh`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rohditor_image::{LinearRgbImage, LinearRgbSpace};
use rohditor_plugin::{
    COMPONENT_FILE, Limits, LoadError, MANIFEST_FILE, MAX_COMPONENT_BYTES, ParamValue, Plugin,
    PluginFault, PluginHost, RunError, RunOptions, snapshot_bundle,
};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test-plugin")
}

fn load(host: &PluginHost) -> Plugin {
    host.load(&fixture_dir()).expect("the test plugin loads")
}

fn host() -> PluginHost {
    PluginHost::new(None).unwrap()
}

#[test]
fn every_load_has_a_new_generation_and_arc_clones_keep_it() {
    let host = host();
    let first = Arc::new(load(&host));
    let clone = Arc::clone(&first);
    let reloaded = Arc::new(load(&host));

    assert_eq!(clone.load_generation(), first.load_generation());
    assert!(
        reloaded.load_generation() > first.load_generation(),
        "identical component bytes must not retain the old runtime identity"
    );
}

#[test]
fn oversized_components_are_rejected_before_reading() {
    let bundle = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_dir().join(MANIFEST_FILE),
        bundle.path().join(MANIFEST_FILE),
    )
    .unwrap();
    let component = std::fs::File::create(bundle.path().join(COMPONENT_FILE)).unwrap();
    component.set_len(MAX_COMPONENT_BYTES + 1).unwrap();

    let error = match host().load(bundle.path()) {
        Err(error) => error,
        Ok(_) => panic!("an oversized component was accepted"),
    };
    assert!(error.to_string().contains("exceeds"), "{error}");
}

/// A tightly packed asymmetric frame with samples below 0 and above 1.
fn frame(width: usize, height: usize) -> LinearRgbImage<f32> {
    let mut data = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            data.push(x as f32 * 0.01 - 0.2);
            data.push(y as f32 * 0.02 + 0.5);
            data.push(((x * 7 + y * 3) % 11) as f32 * 0.3);
        }
    }
    LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data).unwrap()
}

/// Small tiles on several threads, so even a small frame is split many ways.
fn options() -> RunOptions {
    RunOptions {
        threads: 4,
        tile_size: 32,
        limits: Limits::default(),
    }
}

fn run(
    plugin: &Plugin,
    contribution: &str,
    frame: &LinearRgbImage<f32>,
    options: &RunOptions,
) -> Result<LinearRgbImage<f32>, RunError> {
    plugin.run(contribution, frame, &BTreeMap::new(), options, &|| false)
}

fn gain(value: f32) -> BTreeMap<String, ParamValue> {
    BTreeMap::from([("gain".to_owned(), ParamValue::Number(value))])
}

#[test]
fn runs_tiles_in_parallel_with_parameters() {
    let plugin = load(&host());
    let input = frame(150, 77);
    let output = plugin
        .run("gain", &input, &gain(2.0), &options(), &|| false)
        .unwrap();
    assert_eq!((output.width(), output.height()), (150, 77));
    let expected: Vec<f32> = input.data().iter().map(|v| v * 2.0).collect();
    assert_eq!(output.data(), expected);
    // The default (1.0) applies when the parameter is not given.
    assert_eq!(
        run(&plugin, "gain", &input, &options()).unwrap().data(),
        input.data()
    );
}

#[test]
fn tiles_carry_their_frame_position_and_size() {
    let plugin = load(&host());
    let output = run(&plugin, "coords", &frame(70, 45), &options()).unwrap();
    for y in 0..45 {
        for x in 0..70 {
            assert_eq!(
                output.pixel(x, y).unwrap(),
                [x as f32, y as f32, 70_045.0],
                "pixel ({x}, {y})"
            );
        }
    }
}

#[test]
fn margins_pad_tiles_with_clamped_neighbors() {
    let plugin = load(&host());
    let input = frame(67, 40);
    let output = run(&plugin, "shift", &input, &options()).unwrap();
    // `shift` returns the pixel one to the right and two above, clamped at the frame edges.
    for y in 0..40_usize {
        for x in 0..67_usize {
            let source = input.pixel((x + 1).min(66), y.saturating_sub(2)).unwrap();
            assert_eq!(output.pixel(x, y).unwrap(), source, "pixel ({x}, {y})");
        }
    }
}

#[test]
fn a_frame_smaller_than_one_tile_and_the_margin_runs() {
    let plugin = load(&host());
    let input = frame(1, 2);
    let output = run(&plugin, "shift", &input, &options()).unwrap();
    assert_eq!(output.pixel(0, 1).unwrap(), input.pixel(0, 0).unwrap());
}

#[test]
fn reads_bundled_assets() {
    let plugin = load(&host());
    let input = frame(40, 40);
    let output = run(&plugin, "asset", &input, &options()).unwrap();
    let expected: Vec<f32> = input.data().iter().map(|v| v * 2.5).collect();
    assert_eq!(output.data(), expected);
}

#[test]
fn cache_snapshots_contain_the_complete_nested_bundle() {
    let source = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    std::fs::create_dir(source.path().join("weights")).unwrap();
    std::fs::write(source.path().join("weights/config.json"), "config").unwrap();
    std::fs::write(source.path().join("weights/model.onnx"), "model").unwrap();
    std::fs::write(source.path().join(MANIFEST_FILE), "manifest").unwrap();

    let snapshot = snapshot_bundle(source.path(), Some(cache.path())).unwrap();
    assert_eq!(
        std::fs::read_to_string(snapshot.path().join("weights/config.json")).unwrap(),
        "config"
    );
    assert_eq!(
        std::fs::read_to_string(snapshot.path().join("weights/model.onnx")).unwrap(),
        "model"
    );
    let again = snapshot_bundle(source.path(), Some(cache.path())).unwrap();
    assert_eq!(again.path(), snapshot.path());
    assert!(again.path().join("weights/config.json").is_file());
}

#[test]
fn compiling_does_not_clean_bundle_snapshots() {
    let cache = tempfile::tempdir().unwrap();
    let host = PluginHost::new(Some(cache.path())).unwrap();
    let plugin = host
        .load_snapshot(&fixture_dir(), Some(cache.path()))
        .expect("component and snapshot load");
    assert!(plugin.bundle_dir().join(MANIFEST_FILE).is_file());
    assert!(plugin.bundle_dir().join(COMPONENT_FILE).is_file());
    assert!(plugin.bundle_dir().join("data/gain.txt").is_file());
}

#[test]
fn snapshots_keep_assets_immutable_across_update_and_removal() {
    let source = tempfile::tempdir().unwrap();
    std::fs::create_dir(source.path().join("data")).unwrap();
    for file in [COMPONENT_FILE, MANIFEST_FILE, "data/gain.txt"] {
        std::fs::copy(fixture_dir().join(file), source.path().join(file)).unwrap();
    }
    let host = host();
    let old = host.load_snapshot(source.path(), None).unwrap();
    let input = frame(8, 8);
    let expected_old: Vec<f32> = input.data().iter().map(|value| value * 2.5).collect();
    assert_eq!(
        run(&old, "asset", &input, &options()).unwrap().data(),
        expected_old
    );

    std::fs::write(source.path().join("data/gain.txt"), "3.0").unwrap();
    let new = host.load_snapshot(source.path(), None).unwrap();
    let expected_new: Vec<f32> = input.data().iter().map(|value| value * 3.0).collect();
    assert_eq!(
        run(&new, "asset", &input, &options()).unwrap().data(),
        expected_new
    );
    assert_eq!(
        run(&old, "asset", &input, &options()).unwrap().data(),
        expected_old,
        "an old runtime must not read the updated source path"
    );

    std::fs::remove_dir_all(source.path()).unwrap();
    assert_eq!(
        run(&old, "asset", &input, &options()).unwrap().data(),
        expected_old,
        "removing the source must not invalidate an in-flight old runtime"
    );
    assert_eq!(
        run(&new, "asset", &input, &options()).unwrap().data(),
        expected_new
    );
}

#[test]
fn read_asset_without_the_capability_is_refused() {
    let bundle = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_dir().join(COMPONENT_FILE),
        bundle.path().join(COMPONENT_FILE),
    )
    .unwrap();
    std::fs::create_dir(bundle.path().join("data")).unwrap();
    std::fs::copy(
        fixture_dir().join("data/gain.txt"),
        bundle.path().join("data/gain.txt"),
    )
    .unwrap();
    let manifest = std::fs::read_to_string(fixture_dir().join(MANIFEST_FILE)).unwrap();
    std::fs::write(
        bundle.path().join(MANIFEST_FILE),
        manifest.replace("capabilities = [\"bundle-read\"]\n", ""),
    )
    .unwrap();

    let plugin = host().load(bundle.path()).unwrap();
    let error = run(&plugin, "asset", &frame(8, 8), &options()).unwrap_err();
    let RunError::Fault(PluginFault::Reported(message)) = error else {
        panic!("expected the plugin's error, got {error:?}");
    };
    assert!(message.contains("bundle-read"), "{message}");
}

/// Run `contribution`, expect it to fault, and check the plugin is then disabled.
fn assert_faults(contribution: &str, limits: Limits) -> PluginFault {
    let plugin = load(&host());
    let options = RunOptions {
        limits,
        ..options()
    };
    let started = Instant::now();
    let error = run(&plugin, contribution, &frame(64, 64), &options).unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(30));
    let RunError::Fault(fault) = error else {
        panic!("{contribution}: expected a fault, got {error:?}");
    };
    assert_eq!(plugin.fault(), Some(fault.clone()));
    assert_eq!(
        run(&plugin, "gain", &frame(8, 8), &options),
        Err(RunError::Disabled(fault.clone())),
        "{contribution}: the plugin must stay disabled"
    );
    fault
}

#[test]
fn traps_disable_the_plugin() {
    assert!(matches!(
        assert_faults("trap", Limits::default()),
        PluginFault::Trap(_)
    ));
}

#[test]
fn calling_wasi_traps() {
    assert!(matches!(
        assert_faults("wasi", Limits::default()),
        PluginFault::Trap(_)
    ));
}

#[test]
fn invalid_output_and_reported_errors_disable_the_plugin() {
    assert_eq!(
        assert_faults("nan", Limits::default()),
        PluginFault::NonFinite
    );
    assert!(matches!(
        assert_faults("short", Limits::default()),
        PluginFault::WrongLength { .. }
    ));
    assert_eq!(
        assert_faults("fail", Limits::default()),
        PluginFault::Reported("deliberate failure".to_owned())
    );
}

#[test]
fn an_infinite_loop_times_out() {
    let limits = Limits {
        call_timeout: Duration::from_millis(200),
        ..Limits::default()
    };
    assert_eq!(
        assert_faults("spin", limits),
        PluginFault::TimedOut(limits.call_timeout)
    );
}

#[test]
fn growing_past_the_memory_limit_is_caught() {
    let limits = Limits {
        memory_bytes: 32 * 1024 * 1024,
        ..Limits::default()
    };
    assert_eq!(
        assert_faults("grow", limits),
        PluginFault::OutOfMemory(limits.memory_bytes)
    );
}

#[test]
fn cancellation_stops_running_calls_and_keeps_the_plugin_enabled() {
    let plugin = load(&host());
    let options = RunOptions {
        limits: Limits {
            call_timeout: Duration::from_secs(60),
            ..Limits::default()
        },
        ..options()
    };
    let started = Instant::now();
    let cancel_after = Duration::from_millis(100);
    let result = plugin.run("spin", &frame(64, 64), &BTreeMap::new(), &options, &|| {
        started.elapsed() >= cancel_after
    });
    assert_eq!(result, Err(RunError::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(plugin.fault(), None);
    // The plugin still works.
    let input = frame(16, 16);
    assert_eq!(
        run(&plugin, "gain", &input, &options).unwrap().data(),
        input.data()
    );
}

#[test]
fn a_run_cancelled_before_it_starts_does_nothing() {
    let plugin = load(&host());
    let result = plugin.run("trap", &frame(8, 8), &BTreeMap::new(), &options(), &|| true);
    assert_eq!(result, Err(RunError::Cancelled));
    assert_eq!(plugin.fault(), None);
}

#[test]
fn caller_mistakes_do_not_disable_the_plugin() {
    let plugin = load(&host());
    assert_eq!(
        run(&plugin, "missing", &frame(8, 8), &options()),
        Err(RunError::UnknownContribution("missing".to_owned()))
    );
    assert!(matches!(
        plugin.run("gain", &frame(8, 8), &gain(9.0), &options(), &|| false),
        Err(RunError::Params(_))
    ));
    let mut srgb = frame(8, 8);
    srgb.set_space(LinearRgbSpace::SrgbD65);
    assert!(matches!(
        run(&plugin, "gain", &srgb, &options()),
        Err(RunError::Frame(_))
    ));
    assert_eq!(plugin.fault(), None);
}

#[test]
fn compiled_components_are_cached_on_disk() {
    let cache = tempfile::tempdir().unwrap();
    let first = PluginHost::new(Some(cache.path())).unwrap();
    load(&first);
    assert_eq!(first.compile_cache_hits(), 0);
    assert!(
        std::fs::read_dir(cache.path()).unwrap().next().is_some(),
        "the cache directory stays empty"
    );
    // A new host (as at the next app start) finds the compiled component on disk.
    let second = PluginHost::new(Some(cache.path())).unwrap();
    let plugin = load(&second);
    assert_eq!(second.compile_cache_hits(), 1);
    let input = frame(8, 8);
    assert_eq!(
        run(&plugin, "gain", &input, &options()).unwrap().data(),
        input.data()
    );
}

#[test]
fn broken_bundles_fail_to_load() {
    let bundle = tempfile::tempdir().unwrap();
    std::fs::copy(
        fixture_dir().join(MANIFEST_FILE),
        bundle.path().join(MANIFEST_FILE),
    )
    .unwrap();
    let missing = host().load(bundle.path()).err().unwrap();
    assert!(matches!(missing, LoadError::Io { ref file, .. } if file == COMPONENT_FILE));

    std::fs::write(bundle.path().join(COMPONENT_FILE), b"not wasm").unwrap();
    let garbage = host().load(bundle.path()).err().unwrap();
    assert!(matches!(garbage, LoadError::Compile(_)), "{garbage:?}");

    std::fs::write(bundle.path().join(MANIFEST_FILE), "id = 1").unwrap();
    let manifest = host().load(bundle.path()).err().unwrap();
    assert!(matches!(manifest, LoadError::Manifest(_)), "{manifest:?}");
}
