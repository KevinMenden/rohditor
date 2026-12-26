//! A loaded **Plugin**: its validated manifest, its compiled component, a pool of instances,
//! and the tiled, parallel run of one adjustment over a frame. Export formats run in
//! [`crate::export`] and commands in [`crate::command`].

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rohditor_image::{LinearRgbImage, LinearRgbSpace};
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Engine, Store};

use crate::bindings::adjustment::{Adjustment, AdjustmentPre};
use crate::bindings::command::CommandPre;
use crate::bindings::export_format::ExportFormatPre;
use crate::bindings::{command_types, export_types, types};
use crate::error::{LoadError, PluginFault, RunError};
use crate::manifest::Manifest;
use crate::param::{ParamValue, resolve_params};
use crate::snapshot::{self, BundleSnapshot};
use crate::store::{Bundle, Interrupt, Limits, StoreState};
use crate::tiles::{self, DEFAULT_TILE_SIZE, TileRect};

/// File name of the compiled component inside a plugin folder.
pub const COMPONENT_FILE: &str = "plugin.wasm";
/// Largest accepted WebAssembly component, in bytes. This matches the default per-instance
/// memory cap while keeping host-side reads bounded.
pub const MAX_COMPONENT_BYTES: u64 = 256 * 1024 * 1024;

/// Host interfaces of the v0.1 contract a component may import.
const HOST_IMPORTS_V0_1: &[&str] = &[
    "rohditor:plugin/host@0.1.0",
    "rohditor:plugin/types@0.1.0",
    "rohditor:plugin/export-types@0.1.0",
    "rohditor:plugin/command-types@0.1.0",
];

/// How often running Wasm is checked for cancellation and timeouts.
const EPOCH_TICK: Duration = Duration::from_millis(2);

/// Longest `err(message)` from a plugin kept in a fault, in bytes.
pub(crate) const MAX_REPORTED_BYTES: usize = 512;

/// Identity of the next loaded runtime. Unlike Wasmtime's byte-keyed compilation cache, this
/// changes on every load, so a reloaded plugin cannot reuse its predecessor's adjusted frames.
static NEXT_LOAD_GENERATION: AtomicU64 = AtomicU64::new(1);

/// How a run is split up and limited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOptions {
    /// Worker threads (and so at most this many plugin instances) for the run. Each instance
    /// has its own `limits.memory_bytes`.
    pub threads: usize,
    /// Edge length of a core tile in pixels.
    pub tile_size: u32,
    pub limits: Limits,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            threads: std::thread::available_parallelism().map_or(1, usize::from),
            tile_size: DEFAULT_TILE_SIZE,
            limits: Limits::default(),
        }
    }
}

/// One instance of the component with its store.
struct Instance {
    store: Store<StoreState>,
    bindings: Adjustment,
}

/// A loaded plugin, ready to run its adjustments, export formats and commands.
pub struct Plugin {
    manifest: Manifest,
    /// Process-unique identity of this load, retained by every `Arc` clone.
    load_generation: u64,
    bundle: Arc<Bundle>,
    engine: Engine,
    /// The `adjustment` world's entry point, when the manifest declares adjustments.
    adjustment: Option<AdjustmentPre<StoreState>>,
    /// The `export-format` world's entry point, when the manifest declares export formats.
    pub(crate) export_format: Option<ExportFormatPre<StoreState>>,
    /// The `command` world's entry point, when the manifest declares commands.
    pub(crate) command: Option<CommandPre<StoreState>>,
    /// Instances not in use by a run; reused so an instance compiles and initializes once.
    idle: Mutex<Vec<Instance>>,
    /// Set by the first fault; the plugin is disabled for the rest of the session.
    fault: Mutex<Option<PluginFault>>,
}

fn read_component(path: &Path) -> Result<Vec<u8>, LoadError> {
    let metadata = std::fs::metadata(path).map_err(|error| LoadError::Io {
        file: COMPONENT_FILE.to_owned(),
        message: error.to_string(),
    })?;
    if metadata.len() > MAX_COMPONENT_BYTES {
        return Err(LoadError::Io {
            file: COMPONENT_FILE.to_owned(),
            message: format!("the component exceeds {MAX_COMPONENT_BYTES} bytes"),
        });
    }
    let file = std::fs::File::open(path).map_err(|error| LoadError::Io {
        file: COMPONENT_FILE.to_owned(),
        message: error.to_string(),
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_COMPONENT_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| LoadError::Io {
            file: COMPONENT_FILE.to_owned(),
            message: error.to_string(),
        })?;
    if bytes.len() as u64 > MAX_COMPONENT_BYTES {
        return Err(LoadError::Io {
            file: COMPONENT_FILE.to_owned(),
            message: format!("the component exceeds {MAX_COMPONENT_BYTES} bytes"),
        });
    }
    Ok(bytes)
}

impl Plugin {
    pub(crate) fn load(engine: &Engine, bundle_dir: &Path) -> Result<Self, LoadError> {
        Self::load_inner(engine, bundle_dir, None)
    }

    pub(crate) fn load_snapshot(
        engine: &Engine,
        bundle_dir: &Path,
        cache_dir: Option<&Path>,
    ) -> Result<Self, LoadError> {
        let snapshot = snapshot::snapshot(bundle_dir, cache_dir)?;
        let dir = snapshot.path().to_owned();
        Self::load_inner(engine, &dir, Some(snapshot))
    }

    fn load_inner(
        engine: &Engine,
        bundle_dir: &Path,
        snapshot: Option<BundleSnapshot>,
    ) -> Result<Self, LoadError> {
        let manifest = Manifest::read(bundle_dir)?;
        let component_bytes = read_component(&bundle_dir.join(COMPONENT_FILE))?;
        let component = Component::new(engine, component_bytes)
            .map_err(|error| LoadError::Compile(format!("{error:#}")))?;
        check_imports(engine, &component)?;

        let mut linker = Linker::new(engine);
        Adjustment::add_to_linker::<StoreState, HasSelf<StoreState>>(&mut linker, |state| state)
            .map_err(|error| LoadError::Incompatible(format!("{error:#}")))?;
        export_types::add_to_linker::<StoreState, HasSelf<StoreState>>(&mut linker, |state| state)
            .map_err(|error| LoadError::Incompatible(format!("{error:#}")))?;
        command_types::add_to_linker::<StoreState, HasSelf<StoreState>>(&mut linker, |state| state)
            .map_err(|error| LoadError::Incompatible(format!("{error:#}")))?;
        // Toolchains import WASI even when the plugin never uses it. `check_imports` allowed
        // only `wasi:*` beyond the host interfaces, so these stubs are exactly the WASI
        // imports: calling one traps, which disables the plugin. Plugins get no system access.
        linker
            .define_unknown_imports_as_traps(&component)
            .map_err(|error| LoadError::Incompatible(format!("{error:#}")))?;
        let incompatible = |error: wasmtime::Error| LoadError::Incompatible(format!("{error:#}"));
        let pre = linker.instantiate_pre(&component).map_err(incompatible)?;
        // The component must export the function of every kind of contribution it declares.
        let adjustment = (!manifest.adjustments.is_empty())
            .then(|| AdjustmentPre::new(pre.clone()))
            .transpose()
            .map_err(incompatible)?;
        let export_format = (!manifest.exports.is_empty())
            .then(|| ExportFormatPre::new(pre.clone()))
            .transpose()
            .map_err(incompatible)?;
        let command = (!manifest.commands.is_empty())
            .then(|| CommandPre::new(pre))
            .transpose()
            .map_err(incompatible)?;

        let bundle = Arc::new(Bundle {
            plugin_id: manifest.id.clone(),
            dir: bundle_dir.to_owned(),
            bundle_read: manifest.has_capability(crate::Capability::BundleRead),
            _snapshot: snapshot,
        });
        Ok(Self {
            manifest,
            load_generation: NEXT_LOAD_GENERATION.fetch_add(1, Ordering::Relaxed),
            bundle,
            engine: engine.clone(),
            adjustment,
            export_format,
            command,
            idle: Mutex::new(Vec::new()),
            fault: Mutex::new(None),
        })
    }

    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The bundle files used by this runtime. For a snapshot load, updating or removing the
    /// source folder cannot change this path's contents.
    #[must_use]
    pub fn bundle_dir(&self) -> &Path {
        &self.bundle.dir
    }

    /// Source identity of the snapshot used by this runtime, when it was snapshot-loaded.
    #[must_use]
    pub fn bundle_fingerprint(&self) -> Option<&str> {
        self.bundle
            ._snapshot
            .as_ref()
            .map(|snapshot| snapshot.fingerprint())
    }

    /// Process-unique identity of this load. Reloading identical bytes gets a new generation;
    /// cloning the `Arc` that owns the plugin keeps this one.
    #[must_use]
    pub const fn load_generation(&self) -> u64 {
        self.load_generation
    }

    /// The fault that disabled this plugin for the session, if any.
    #[must_use]
    pub fn fault(&self) -> Option<PluginFault> {
        lock(&self.fault).clone()
    }

    /// Run the adjustment `contribution` over `frame` (Working space, linear Rec.2020/D65)
    /// with `params` (missing ones take their declared defaults) and return the new frame.
    ///
    /// Tiles are processed in parallel. `cancelled` is polled while the run is in progress;
    /// cancelling stops dispatch, interrupts running calls and keeps the plugin enabled. A
    /// trap, timeout, memory overrun, `err` result or invalid output disables the plugin.
    pub fn run(
        &self,
        contribution: &str,
        frame: &LinearRgbImage<f32>,
        params: &BTreeMap<String, ParamValue>,
        options: &RunOptions,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<LinearRgbImage<f32>, RunError> {
        if let Some(fault) = self.fault() {
            return Err(RunError::Disabled(fault));
        }
        let adjustment = self
            .manifest
            .adjustment(contribution)
            .ok_or_else(|| RunError::UnknownContribution(contribution.to_owned()))?;
        let params = resolve_params(contribution, &adjustment.params, params)?;
        let params = wit_params(&params);
        let geometry = FrameGeometry::of(frame)?;
        if cancelled() {
            return Err(RunError::Cancelled);
        }

        let tiles = tiles::tile_grid(geometry.width, geometry.height, options.tile_size);
        let job = Job {
            contribution,
            frame,
            geometry,
            margin: adjustment.margin,
            params: &params,
            limits: options.limits,
            tiles: &tiles,
            next: AtomicUsize::new(0),
            stop: Arc::new(AtomicBool::new(false)),
            failure: Mutex::new(None),
            output: Mutex::new(vec![0.0; geometry.samples]),
        };
        self.dispatch(&job, options.threads.clamp(1, tiles.len()), cancelled);

        match job
            .failure
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
        {
            None => LinearRgbImage::new(
                frame.width(),
                frame.height(),
                frame.width() * 3,
                LinearRgbSpace::Rec2020D65,
                job.output
                    .into_inner()
                    .unwrap_or_else(PoisonError::into_inner),
            )
            .map_err(|error| RunError::Frame(error.to_string())),
            Some(RunError::Fault(fault)) => {
                self.disable(&fault);
                Err(RunError::Fault(fault))
            }
            Some(other) => Err(other),
        }
    }

    /// Turn the plugin off for the rest of the session because of `fault`.
    pub(crate) fn disable(&self, fault: &PluginFault) {
        tracing::warn!(plugin = %self.manifest.id, "plugin disabled: {fault}");
        *lock(&self.fault) = Some(fault.clone());
        // A faulty plugin's instances are never reused.
        lock(&self.idle).clear();
    }

    /// Run `job` on `threads` workers while this thread ticks the epoch (so timeouts and
    /// cancellation reach running Wasm) and polls `cancelled`.
    fn dispatch(&self, job: &Job<'_>, threads: usize, cancelled: &(dyn Fn() -> bool + Sync)) {
        let coordinator = std::thread::current();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    let coordinator = coordinator.clone();
                    scope.spawn(move || {
                        self.work(job);
                        coordinator.unpark();
                    })
                })
                .collect();
            while !workers.iter().all(|worker| worker.is_finished()) {
                std::thread::park_timeout(EPOCH_TICK);
                if !job.stop.load(Ordering::Relaxed) && cancelled() {
                    job.fail(RunError::Cancelled);
                }
                self.tick();
            }
        });
    }

    /// One worker: take tiles until none are left or the run stops.
    fn work(&self, job: &Job<'_>) {
        let mut instance: Option<Instance> = None;
        let mut padded = Vec::new();
        while !job.stop.load(Ordering::Relaxed) {
            let Some(&rect) = job.tiles.get(job.next.fetch_add(1, Ordering::Relaxed)) else {
                break;
            };
            let current = match instance.take() {
                Some(current) => current,
                None => match self.instance(job) {
                    Ok(fresh) => fresh,
                    Err(error) => return job.fail(error),
                },
            };
            match self.process(job, current, rect, &mut padded) {
                Ok((done, output)) => {
                    tiles::scatter(&mut lock(&job.output), job.geometry.width, rect, &output);
                    instance = Some(done);
                }
                // The instance is dropped. Any trap, including the host's own interrupt for a
                // cancellation, poisons a Wasmtime component store, so it cannot be entered again.
                Err(error) => return job.fail(error),
            }
        }
        if let Some(instance) = instance {
            lock(&self.idle).push(instance);
        }
    }

    /// An idle instance, or a new one, prepared for `job`.
    fn instance(&self, job: &Job<'_>) -> Result<Instance, RunError> {
        if let Some(mut instance) = lock(&self.idle).pop() {
            instance
                .store
                .data_mut()
                .begin_run(job.limits, job.stop.clone());
            return Ok(instance);
        }
        let Some(pre) = &self.adjustment else {
            return Err(RunError::UnknownContribution(job.contribution.to_owned()));
        };
        let mut store = self.store(job.limits, job.stop.clone());
        let bindings = pre
            .instantiate(&mut store)
            .map_err(|error| interrupted(&error, job.limits))?;
        Ok(Instance { store, bindings })
    }

    /// A store for a new instance. The limits already apply while the instance initializes.
    pub(crate) fn store(&self, limits: Limits, stop: Arc<AtomicBool>) -> Store<StoreState> {
        let mut store = Store::new(&self.engine, StoreState::new(self.bundle.clone()));
        store.limiter(|state| state);
        store.epoch_deadline_callback(|context| context.data().on_epoch_tick());
        store.data_mut().begin_run(limits, stop);
        store.data_mut().begin_call();
        store.set_epoch_deadline(1);
        store
    }

    /// Let running calls check for cancellation and timeouts.
    fn tick(&self) {
        self.engine.increment_epoch();
    }

    /// Run `call` on its own thread while this one lets it notice timeouts and polls
    /// `cancelled`, which sets the flag `call` is given.
    pub(crate) fn call_interruptibly<T: Send>(
        &self,
        cancelled: &(dyn Fn() -> bool + Sync),
        call: impl FnOnce(Arc<AtomicBool>) -> Result<T, RunError> + Send,
    ) -> Result<T, RunError> {
        let stop = Arc::new(AtomicBool::new(false));
        let coordinator = std::thread::current();
        std::thread::scope(|scope| {
            let flag = Arc::clone(&stop);
            let worker = scope.spawn(move || {
                let result = call(flag);
                coordinator.unpark();
                result
            });
            while !worker.is_finished() {
                std::thread::park_timeout(EPOCH_TICK);
                if cancelled() {
                    stop.store(true, Ordering::Relaxed);
                }
                self.tick();
            }
            worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    }

    /// Process one tile on `instance`; returns the instance and the validated core output.
    fn process(
        &self,
        job: &Job<'_>,
        mut instance: Instance,
        rect: TileRect,
        padded: &mut Vec<f32>,
    ) -> Result<(Instance, Vec<f32>), RunError> {
        tiles::gather(job.frame, rect, job.margin, padded);
        let tile = types::Tile {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            full_width: job.geometry.width,
            full_height: job.geometry.height,
            margin: job.margin,
            pixels: padded,
        };
        instance.store.data_mut().begin_call();
        instance.store.set_epoch_deadline(1);
        let result = instance.bindings.call_process_tile(
            &mut instance.store,
            job.contribution,
            tile,
            job.params,
        );
        let output = result
            .map_err(|error| interrupted(&error, job.limits))?
            .map_err(|message| {
                RunError::Fault(PluginFault::Reported(truncated(
                    message,
                    MAX_REPORTED_BYTES,
                )))
            })?;
        check_output(&output, rect)?;
        Ok((instance, output))
    }
}

/// Everything the workers of one run share.
struct Job<'a> {
    contribution: &'a str,
    frame: &'a LinearRgbImage<f32>,
    geometry: FrameGeometry,
    margin: u32,
    params: &'a [types::Param<'a>],
    limits: Limits,
    tiles: &'a [TileRect],
    /// Index of the next tile to hand out.
    next: AtomicUsize,
    /// Stops dispatch and interrupts running calls (through the epoch callback).
    stop: Arc<AtomicBool>,
    /// The first reason the run stopped early.
    failure: Mutex<Option<RunError>>,
    output: Mutex<Vec<f32>>,
}

impl Job<'_> {
    /// Record why the run stops (the first reason wins) and stop the other workers.
    fn fail(&self, error: RunError) {
        lock(&self.failure).get_or_insert(error);
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Frame dimensions as the WIT contract carries them, with checked sizes.
#[derive(Debug, Clone, Copy)]
struct FrameGeometry {
    width: u32,
    height: u32,
    /// Samples in the tightly packed output frame.
    samples: usize,
}

impl FrameGeometry {
    fn of(frame: &LinearRgbImage<f32>) -> Result<Self, RunError> {
        if frame.space() != LinearRgbSpace::Rec2020D65 {
            return Err(RunError::Frame(format!(
                "plugins run on linear Rec.2020/D65, not {}",
                frame.space().description()
            )));
        }
        let too_large = || RunError::Frame("the frame is too large".to_owned());
        Ok(Self {
            width: u32::try_from(frame.width()).map_err(|_| too_large())?,
            height: u32::try_from(frame.height()).map_err(|_| too_large())?,
            samples: frame
                .width()
                .checked_mul(frame.height())
                .and_then(|pixels| pixels.checked_mul(3))
                .ok_or_else(too_large)?,
        })
    }
}

/// Reject a component that imports anything but the v0.1 host interfaces and WASI.
fn check_imports(engine: &Engine, component: &Component) -> Result<(), LoadError> {
    let component_type = component.component_type();
    for (name, _) in component_type.imports(engine) {
        if !is_allowed_import(name) {
            return Err(LoadError::UnsupportedImport(name.to_owned()));
        }
    }
    Ok(())
}

/// Whether a v0.1 component may import the interface `name`.
fn is_allowed_import(name: &str) -> bool {
    name.starts_with("wasi:") || HOST_IMPORTS_V0_1.contains(&name)
}

/// The run error for a failed Wasm call: the host's own interrupts are recognized, anything
/// else is a trap.
pub(crate) fn interrupted(error: &wasmtime::Error, limits: Limits) -> RunError {
    match error.downcast_ref::<Interrupt>() {
        Some(Interrupt::Cancelled) => RunError::Cancelled,
        Some(Interrupt::TimedOut) => RunError::Fault(PluginFault::TimedOut(limits.call_timeout)),
        Some(Interrupt::MemoryLimit) => {
            RunError::Fault(PluginFault::OutOfMemory(limits.memory_bytes))
        }
        None => RunError::Fault(PluginFault::Trap(format!("{error:#}"))),
    }
}

/// Check the length and finiteness of a tile's output.
fn check_output(output: &[f32], rect: TileRect) -> Result<(), RunError> {
    // A tile is at most `tile_size` square, so this cannot overflow.
    let expected = rect.width as usize * rect.height as usize * 3;
    if output.len() != expected {
        return Err(RunError::Fault(PluginFault::WrongLength {
            expected,
            actual: output.len(),
        }));
    }
    if !output.iter().all(|sample| sample.is_finite()) {
        return Err(RunError::Fault(PluginFault::NonFinite));
    }
    Ok(())
}

pub(crate) fn wit_params(params: &[(String, ParamValue)]) -> Vec<types::Param<'_>> {
    params
        .iter()
        .map(|(id, value)| types::Param {
            id,
            value: match value {
                ParamValue::Number(number) => types::ParamValue::Number(*number),
                ParamValue::Toggle(on) => types::ParamValue::Toggle(*on),
                ParamValue::Choice(index) => types::ParamValue::Choice(*index),
            },
        })
        .collect()
}

pub(crate) fn truncated(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

/// Lock `mutex`, ignoring poisoning: every value guarded here stays consistent on its own.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_v0_1_host_interfaces_and_wasi_may_be_imported() {
        assert!(is_allowed_import("rohditor:plugin/host@0.1.0"));
        assert!(is_allowed_import("rohditor:plugin/types@0.1.0"));
        assert!(is_allowed_import("wasi:io/streams@0.2.6"));
        assert!(!is_allowed_import("rohditor:plugin/host@0.2.0"));
        assert!(!is_allowed_import("rohditor:plugin/network@0.1.0"));
        assert!(!is_allowed_import("example:other/api"));
    }

    #[test]
    fn output_must_have_the_core_length_and_be_finite() {
        let rect = TileRect {
            x: 0,
            y: 0,
            width: 2,
            height: 1,
        };
        assert!(check_output(&[0.0; 6], rect).is_ok());
        assert_eq!(
            check_output(&[0.0; 5], rect),
            Err(RunError::Fault(PluginFault::WrongLength {
                expected: 6,
                actual: 5,
            }))
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                check_output(&[0.0, 0.0, 0.0, 0.0, 0.0, bad], rect),
                Err(RunError::Fault(PluginFault::NonFinite))
            );
        }
    }
}
