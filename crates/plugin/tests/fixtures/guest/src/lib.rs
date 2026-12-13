//! Test component for the plugin host. Each contribution exercises one host behavior: tile
//! geometry, parameters, assets, and every kind of fault.

wit_bindgen::generate!({ path: "../../../../../wit", world: "adjustment" });

use rohditor::plugin::host::{LogLevel, log, read_asset};

struct TestPlugin;

impl Guest for TestPlugin {
    fn process_tile(
        contribution: String,
        input: Tile,
        params: Vec<Param>,
    ) -> Result<Vec<f32>, String> {
        let samples = input.width as usize * input.height as usize * 3;
        match contribution.as_str() {
            "gain" => Ok(map_core(&input, |rgb, _, _| {
                rgb.map(|v| v * number(&params, "gain"))
            })),
            "coords" => Ok(map_core(&input, |_, fx, fy| {
                [
                    fx as f32,
                    fy as f32,
                    (input.full_width * 1000 + input.full_height) as f32,
                ]
            })),
            "shift" => Ok(shift(&input)),
            "asset" => {
                let bytes = read_asset("data/gain.txt")?;
                let text =
                    String::from_utf8(bytes).map_err(|_| "gain.txt is not UTF-8".to_owned())?;
                let gain: f32 = text
                    .trim()
                    .parse()
                    .map_err(|_| "gain.txt is not a number".to_owned())?;
                log(LogLevel::Debug, &format!("asset gain {gain}"));
                Ok(map_core(&input, |rgb, _, _| rgb.map(|v| v * gain)))
            }
            "trap" => panic!("deliberate trap"),
            "spin" => loop {
                core::hint::spin_loop();
            },
            "grow" => {
                let mut blocks = Vec::new();
                loop {
                    blocks.push(core::hint::black_box(vec![1_u8; 1 << 20]));
                }
            }
            "nan" => Ok(vec![f32::NAN; samples]),
            "short" => Ok(vec![0.0; samples - 3]),
            "fail" => Err("deliberate failure".to_owned()),
            "wasi" => {
                // Any WASI call hits the host's trap stub.
                let now = std::time::SystemTime::now();
                core::hint::black_box(now);
                Ok(vec![0.0; samples])
            }
            other => Err(format!("unknown contribution {other}")),
        }
    }
}

fn number(params: &[Param], id: &str) -> f32 {
    params
        .iter()
        .find_map(|p| match (p.id == id, &p.value) {
            (true, ParamValue::Number(v)) => Some(*v),
            _ => None,
        })
        .unwrap_or(0.0)
}

/// Map every core pixel with its frame coordinates.
fn map_core(input: &Tile, f: impl Fn([f32; 3], u32, u32) -> [f32; 3]) -> Vec<f32> {
    let padded_width = (input.width + 2 * input.margin) as usize;
    let mut out = Vec::with_capacity(input.width as usize * input.height as usize * 3);
    for cy in 0..input.height {
        for cx in 0..input.width {
            let i =
                (((cy + input.margin) as usize) * padded_width + (cx + input.margin) as usize) * 3;
            let rgb = [input.pixels[i], input.pixels[i + 1], input.pixels[i + 2]];
            out.extend_from_slice(&f(rgb, input.x + cx, input.y + cy));
        }
    }
    out
}

/// Each output pixel is the input pixel one to the right and two above (needs margin >= 2).
fn shift(input: &Tile) -> Vec<f32> {
    let padded_width = (input.width + 2 * input.margin) as usize;
    let mut out = Vec::with_capacity(input.width as usize * input.height as usize * 3);
    for cy in 0..input.height {
        for cx in 0..input.width {
            let px = (cx + input.margin + 1) as usize;
            let py = (cy + input.margin - 2) as usize;
            let i = (py * padded_width + px) * 3;
            out.extend_from_slice(&input.pixels[i..i + 3]);
        }
    }
    out
}

export!(TestPlugin);
