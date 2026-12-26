//! Converted U²-Nets against onnxruntime.
//!
//! `ROHDITOR_U2NET_FIXTURE` names a directory with `u2net64/` and `u2net320/`, each holding
//! the converted `graph.json` and `weights.bin` plus `input.npy` (`[1, 3, S, S]`) and
//! `expected.npy` (onnxruntime's output 0 on it). Without it the tests print why and pass.

use std::path::{Path, PathBuf};

use rohditor_neural::{TileRunner as _, TileTensor};

use super::device;
use crate::graph::le_f32s;
use crate::runner::WgslRunner;

fn fixture(name: &str) -> Option<PathBuf> {
    let Some(root) = std::env::var_os("ROHDITOR_U2NET_FIXTURE") else {
        eprintln!("skipped: set ROHDITOR_U2NET_FIXTURE to the converted U²-Net fixtures");
        return None;
    };
    Some(Path::new(&root).join(name))
}

/// A little-endian float32, C-order `.npy` file: its shape and values.
fn read_npy(path: &Path) -> (Vec<usize>, Vec<f32>) {
    let bytes = std::fs::read(path).expect("the .npy file is readable");
    assert_eq!(
        &bytes[..6],
        b"\x93NUMPY",
        "{} is not a .npy file",
        path.display()
    );
    let (length, start) = match bytes[6] {
        1 => (u16::from_le_bytes([bytes[8], bytes[9]]) as usize, 10),
        _ => (
            u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize,
            12,
        ),
    };
    let header = std::str::from_utf8(&bytes[start..start + length]).expect("ASCII header");
    assert!(header.contains("'descr': '<f4'") && header.contains("'fortran_order': False"));
    let shape = header
        .split("'shape': (")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .expect("a shape");
    let shape = shape
        .split(',')
        .filter(|dim| !dim.trim().is_empty())
        .map(|dim| dim.trim().parse().expect("a dimension"))
        .collect();
    let values = le_f32s(&bytes[start + length..]);
    (shape, values)
}

fn check_parity(name: &str) {
    let Some(dir) = fixture(name) else {
        return;
    };
    let (shape, input) = read_npy(&dir.join("input.npy"));
    let (_, expected) = read_npy(&dir.join("expected.npy"));
    let (_guard, device, queue) = device();
    let runner = WgslRunner::load(&dir, device, queue).expect("the converted model loads");
    let input = TileTensor::new(shape[1], shape[2], shape[3], input).expect("input tensor");
    let output = runner.run_tile(&input).expect("the model runs");
    let error = output
        .data()
        .iter()
        .zip(&expected)
        .map(|(a, e)| (a - e).abs())
        .fold(0.0, f32::max);
    eprintln!("{name}: max abs error against onnxruntime {error:e}");
    assert_eq!(output.data().len(), expected.len());
    assert!(error < 1e-4, "max abs error {error}");
}

#[test]
#[ignore = "requires a GPU adapter and ROHDITOR_U2NET_FIXTURE"]
fn u2net64_matches_onnxruntime() {
    check_parity("u2net64");
}

#[test]
#[ignore = "requires a GPU adapter and ROHDITOR_U2NET_FIXTURE; slow on a software adapter"]
fn slow_u2net320_matches_onnxruntime() {
    check_parity("u2net320");
}
