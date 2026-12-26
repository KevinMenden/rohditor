//! Test component for commands. Each contribution exercises one host behavior.

use rohditor_plugin_sdk::{Change, Photo, export_commands};

/// Everything the host passed, readable back by a test as names with numbers.
fn echo(photo: &Photo) -> Result<Vec<Change>, String> {
    let capture = &photo.capture;
    let lens = capture.lens.as_deref();
    let mut echoed = vec![
        Change::new("width", photo.width as f32),
        Change::new("height", photo.height as f32),
        Change::new(&format!("{}|{}|{lens:?}", capture.make, capture.model), 0.0),
        Change::new("iso", capture.iso.map_or(-1.0, |iso| iso as f32)),
        Change::new("exposure-time", capture.exposure_time.unwrap_or(-1.0)),
        Change::new("aperture", capture.aperture.unwrap_or(-1.0)),
        Change::new("focal-length", capture.focal_length.unwrap_or(-1.0)),
    ];
    for setting in &photo.settings {
        for (part, value) in [
            ("value", setting.value),
            ("default", setting.default),
            ("minimum", setting.minimum),
            ("maximum", setting.maximum),
        ] {
            echoed.push(Change::new(&format!("{}:{part}", setting.name), value));
        }
    }
    echoed.extend(
        photo
            .pixels
            .iter()
            .map(|&sample| Change::new("pixel", sample)),
    );
    Ok(echoed)
}

/// One stop brighter than now, and an out-of-range contrast.
fn brighten(photo: &Photo) -> Result<Vec<Change>, String> {
    let exposure = photo.setting("light.exposure").ok_or("no exposure")?;
    Ok(vec![
        Change::new("light.exposure", exposure.value + 1.0),
        Change::new("light.contrast", 1000.0),
    ])
}

fn nothing(_: &Photo) -> Result<Vec<Change>, String> {
    Ok(Vec::new())
}

/// One setting Rohditor has and one it does not.
fn unknown_setting(_: &Photo) -> Result<Vec<Change>, String> {
    Ok(vec![
        Change::new("light.exposure", 2.0),
        Change::new("light.sparkle", 1.0),
    ])
}

fn refuse(_: &Photo) -> Result<Vec<Change>, String> {
    Err("deliberate refusal".to_owned())
}

fn spin(_: &Photo) -> Result<Vec<Change>, String> {
    loop {
        core::hint::spin_loop();
    }
}

fn trap(_: &Photo) -> Result<Vec<Change>, String> {
    panic!("deliberate trap")
}

export_commands!(
    "echo" => echo,
    "brighten" => brighten,
    "nothing" => nothing,
    "unknown-setting" => unknown_setting,
    "refuse" => refuse,
    "spin" => spin,
    "trap" => trap,
);
