//! End-to-end tests of commands against a real component (`tests/fixtures/command-plugin`, built
//! from `tests/fixtures/command-guest` by `tests/fixtures/build.sh`).

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rohditor_image::{LinearRgbImage, LinearRgbSpace};
use rohditor_plugin::{
    COMPONENT_FILE, CaptureInfo, CommandPhoto, Limits, LoadError, MANIFEST_FILE, ParameterState,
    Plugin, PluginFault, PluginHost, RunError, SettingChange,
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn plugin() -> Plugin {
    PluginHost::new(None)
        .unwrap()
        .load(&Path::new(FIXTURES).join("command-plugin"))
        .unwrap()
}

/// 2 x 1, with a negative sample and one above 1.
fn photo() -> CommandPhoto {
    CommandPhoto {
        settings: vec![ParameterState {
            name: "light.exposure",
            value: 0.5,
            default: 0.25,
            minimum: -5.0,
            maximum: 4.0,
        }],
        capture: CaptureInfo {
            make: "Sony".to_owned(),
            model: "A7".to_owned(),
            lens: Some("FE 35".to_owned()),
            iso: Some(200),
            exposure_time: Some(0.125),
            aperture: Some(2.8),
            focal_length: None,
        },
        proxy: LinearRgbImage::new(
            2,
            1,
            6,
            LinearRgbSpace::Rec2020D65,
            vec![0.1, 0.2, 0.3, -0.4, 0.5, 6.0],
        )
        .unwrap(),
    }
}

fn run(plugin: &Plugin, command: &str) -> Result<Vec<SettingChange>, RunError> {
    plugin.run_command(command, &photo(), None, &|| false)
}

#[test]
fn a_command_gets_the_settings_the_capture_data_and_the_pixels() {
    let echoed: Vec<_> = run(&plugin(), "echo")
        .unwrap()
        .into_iter()
        .map(|change| (change.name, change.value))
        .collect();
    let expected = [
        ("width", 2.0),
        ("height", 1.0),
        ("Sony|A7|Some(\"FE 35\")", 0.0),
        ("iso", 200.0),
        ("exposure-time", 0.125),
        ("aperture", 2.8),
        ("focal-length", -1.0),
        ("light.exposure:value", 0.5),
        ("light.exposure:default", 0.25),
        ("light.exposure:minimum", -5.0),
        ("light.exposure:maximum", 4.0),
        ("pixel", 0.1),
        ("pixel", 0.2),
        ("pixel", 0.3),
        ("pixel", -0.4),
        ("pixel", 0.5),
        ("pixel", 6.0),
    ];
    assert_eq!(
        echoed,
        expected.map(|(name, value)| (name.to_owned(), value))
    );
}

#[test]
fn declining_and_cancelling_leave_the_plugin_enabled() {
    let plugin = plugin();
    assert_eq!(
        run(&plugin, "refuse"),
        Err(RunError::Refused("deliberate refusal".to_owned()))
    );
    let polls = AtomicU32::new(0);
    let cancelled = plugin.run_command("spin", &photo(), None, &|| {
        polls.fetch_add(1, Ordering::Relaxed) > 5
    });
    assert_eq!(cancelled, Err(RunError::Cancelled));
    assert_eq!(
        run(&plugin, "other"),
        Err(RunError::UnknownContribution("other".to_owned()))
    );
    assert_eq!(plugin.fault(), None);
    assert_eq!(run(&plugin, "nothing"), Ok(Vec::new()));
}

#[test]
fn a_hung_or_crashing_command_disables_the_plugin() {
    let limits = Limits {
        call_timeout: Duration::from_millis(100),
        ..Limits::for_command()
    };
    let hung = plugin();
    let fault = PluginFault::TimedOut(limits.call_timeout);
    assert_eq!(
        hung.run_command("spin", &photo(), Some(limits), &|| false),
        Err(RunError::Fault(fault.clone()))
    );
    assert_eq!(run(&hung, "nothing"), Err(RunError::Disabled(fault)));

    let crashing = plugin();
    assert!(matches!(
        run(&crashing, "trap"),
        Err(RunError::Fault(PluginFault::Trap(_)))
    ));
    assert!(crashing.fault().is_some());
}

#[test]
fn an_image_that_breaks_the_contract_never_reaches_the_plugin() {
    let plugin = plugin();
    let mut padded = photo();
    padded.proxy = LinearRgbImage::new(1, 2, 4, LinearRgbSpace::Rec2020D65, vec![0.5; 8]).unwrap();
    assert!(matches!(
        plugin.run_command("nothing", &padded, None, &|| false),
        Err(RunError::Frame(_))
    ));
    assert_eq!(plugin.fault(), None);
}

/// The component of the export fixture has no `run`.
#[test]
fn a_component_without_the_declared_commands_does_not_load() {
    let bundle = tempfile::tempdir().unwrap();
    for (folder, file) in [
        ("command-plugin", MANIFEST_FILE),
        ("export-plugin", COMPONENT_FILE),
    ] {
        let from = Path::new(FIXTURES).join(folder).join(file);
        std::fs::copy(from, bundle.path().join(file)).unwrap();
    }
    assert!(matches!(
        PluginHost::new(None).unwrap().load(bundle.path()),
        Err(LoadError::Incompatible(_))
    ));
}
