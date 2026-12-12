//! #366 spike host: tiled `process-tile` dispatch over a pool of Wasmtime
//! stores, one per worker thread, called through a typed function over
//! primitive tuples (no `bindgen!`), next to the native baseline.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use wasmtime::component::{Component, Linker, TypedFunc};
use wasmtime::{Config, Engine, Store};

/// Interleaved RGB `f32` frame.
#[derive(Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub data: Vec<f32>,
}

impl Frame {
    /// Deterministic, asymmetric test content with values below 0 and above 1.
    pub fn synthetic(width: usize, height: usize) -> Self {
        let mut data = Vec::with_capacity(width * height * 3);
        for y in 0..height {
            for x in 0..width {
                let fx = x as f32 / width as f32;
                let fy = y as f32 / height as f32;
                data.push(fx * 1.4 - 0.05);
                data.push(fy * 0.9 + ((x * 7 + y * 3) % 17) as f32 * 0.01);
                data.push((fx * fy) * 2.0);
            }
        }
        Self {
            width,
            height,
            data,
        }
    }
}

type ProcessTile = TypedFunc<(&'static [f32], u32, u32, u32, &'static [f32]), (Vec<f32>,)>;

struct Worker {
    store: Store<()>,
    func: ProcessTile,
}

/// One plugin adjustment loaded into `threads` stores.
pub struct Plugin {
    workers: Vec<Mutex<Worker>>,
    pub margin: usize,
    pub params: Vec<f32>,
}

pub fn engine() -> Engine {
    let mut config = Config::new();
    config.wasm_component_model(true);
    Engine::new(&config).expect("engine")
}

impl Plugin {
    pub fn load(
        engine: &Engine,
        wasm: &[u8],
        threads: usize,
        margin: usize,
        params: Vec<f32>,
    ) -> Self {
        let component = Component::new(engine, wasm).expect("compile component");
        // `wasm32-wasip2` std imports WASI interfaces (stdio, clocks, random) even when the
        // plugin never calls them. Plugins get no WASI access, so every import traps.
        let mut linker = Linker::<()>::new(engine);
        linker
            .define_unknown_imports_as_traps(&component)
            .expect("trap imports");
        let pre = linker.instantiate_pre(&component).expect("instantiate_pre");
        let workers = (0..threads)
            .map(|_| {
                let mut store = Store::new(engine, ());
                let instance = pre.instantiate(&mut store).expect("instantiate");
                let func = instance
                    .get_typed_func::<(&[f32], u32, u32, u32, &[f32]), (Vec<f32>,)>(
                        &mut store,
                        "process-tile",
                    )
                    .expect("process-tile");
                Mutex::new(Worker { store, func })
            })
            .collect();
        Self {
            workers,
            margin,
            params,
        }
    }
}

/// Copy the tile at (`x0`, `y0`) of size `w` x `h`, padded by `margin` with clamped edges.
pub fn gather(
    frame: &Frame,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    margin: usize,
    out: &mut Vec<f32>,
) {
    out.clear();
    let pw = w + 2 * margin;
    out.reserve(pw * (h + 2 * margin) * 3);
    for py in 0..h + 2 * margin {
        let sy = (y0 + py).saturating_sub(margin).min(frame.height - 1);
        let row = &frame.data[sy * frame.width * 3..(sy + 1) * frame.width * 3];
        if margin == 0 {
            out.extend_from_slice(&row[x0 * 3..(x0 + w) * 3]);
            continue;
        }
        for px in 0..pw {
            let sx = (x0 + px).saturating_sub(margin).min(frame.width - 1);
            out.extend_from_slice(&row[sx * 3..sx * 3 + 3]);
        }
    }
}

fn scatter(dst: &mut [f32], width: usize, x0: usize, y0: usize, w: usize, tile: &[f32]) {
    for (ty, src) in tile.chunks_exact(w * 3).enumerate() {
        let start = ((y0 + ty) * width + x0) * 3;
        dst[start..start + w * 3].copy_from_slice(src);
    }
}

fn tiles(frame: &Frame, tile: usize) -> Vec<(usize, usize, usize, usize)> {
    let mut list = Vec::new();
    for y in (0..frame.height).step_by(tile) {
        for x in (0..frame.width).step_by(tile) {
            list.push((x, y, tile.min(frame.width - x), tile.min(frame.height - y)));
        }
    }
    list
}

/// Run `tile_fn(worker_index, padded_input, w, h) -> output` over every tile on `threads` threads.
/// Each worker validates its tile (length, no `NaN`/`Inf`) and copies it straight into the output.
fn dispatch<F>(frame: &Frame, tile: usize, margin: usize, threads: usize, tile_fn: F) -> Frame
where
    F: Fn(usize, &[f32], usize, usize) -> Vec<f32> + Sync,
{
    let list = tiles(frame, tile);
    let next = AtomicUsize::new(0);
    let output = Mutex::new(vec![0.0; frame.data.len()]);
    std::thread::scope(|scope| {
        for worker in 0..threads {
            let (list, next, output, tile_fn) = (&list, &next, &output, &tile_fn);
            scope.spawn(move || {
                let mut padded = Vec::new();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(x, y, w, h)) = list.get(index) else {
                        break;
                    };
                    gather(frame, x, y, w, h, margin, &mut padded);
                    let out = tile_fn(worker, &padded, w, h);
                    assert_eq!(out.len(), w * h * 3, "returned length");
                    assert!(out.iter().all(|v| v.is_finite()), "NaN or Inf");
                    scatter(&mut output.lock().unwrap(), frame.width, x, y, w, &out);
                }
            });
        }
    });
    Frame {
        width: frame.width,
        height: frame.height,
        data: output.into_inner().unwrap(),
    }
}

/// Run one plugin over `frame` in `tile` x `tile` tiles.
pub fn run_wasm(plugin: &Plugin, frame: &Frame, tile: usize) -> Frame {
    dispatch(
        frame,
        tile,
        plugin.margin,
        plugin.workers.len(),
        |worker, padded, w, h| {
            let mut guard = plugin.workers[worker].lock().unwrap();
            let Worker { store, func } = &mut *guard;
            let (out,) = func
                .call(
                    &mut *store,
                    (
                        &plugin.params,
                        w as u32,
                        h as u32,
                        plugin.margin as u32,
                        padded,
                    ),
                )
                .expect("process-tile");
            out
        },
    )
}

/// The same tiled dispatch with the native operation, as the baseline.
pub fn run_native(
    spatial: bool,
    params: &[f32],
    frame: &Frame,
    tile: usize,
    threads: usize,
) -> Frame {
    let margin = if spatial {
        spike_ops::SPATIAL_MARGIN
    } else {
        0
    };
    dispatch(frame, tile, margin, threads, |_, padded, w, h| {
        let mut out = vec![0.0; w * h * 3];
        if spatial {
            spike_ops::spatial(params, w, h, margin, padded, &mut out);
        } else {
            spike_ops::point(params, padded, &mut out);
        }
        out
    })
}
