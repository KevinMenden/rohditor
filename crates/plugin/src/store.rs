//! Per-instance state of a running plugin: limits, the `host` imports, and how a call is
//! interrupted (user cancellation, timeout, memory cap).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use thiserror::Error;
use wasmtime::{ResourceLimiter, UpdateDeadline};

use crate::asset;
use crate::bindings::{command_types, export_types, host, types};
use crate::snapshot::BundleSnapshot;

/// Default per-call time limit for one tile.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Default cap on one instance's linear memory: 256 MiB.
pub const DEFAULT_MEMORY_BYTES: usize = 256 * 1024 * 1024;

/// Longest `host.log` message kept, in bytes; longer ones are truncated.
const MAX_LOG_BYTES: usize = 1024;
/// `host.log` messages kept per instance and run; later ones are dropped.
const LOG_BUDGET_PER_RUN: u32 = 32;

/// Time and memory limits for plugin calls. Previews and exports may use different limits
/// (an export plugin may need more memory than a preview tile).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How long one `process-tile`, `encode` or `run` call may run before it counts as hung.
    pub call_timeout: Duration,
    /// The most linear memory one instance may grow to, in bytes, including its initial
    /// memory. The cap is per instance, so a run can use up to `threads` times this.
    pub memory_bytes: usize,
    /// The largest file `host.read-asset` returns, in bytes.
    pub max_asset_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            call_timeout: DEFAULT_CALL_TIMEOUT,
            memory_bytes: DEFAULT_MEMORY_BYTES,
            max_asset_bytes: asset::DEFAULT_MAX_ASSET_BYTES,
        }
    }
}

impl Limits {
    /// Limits for encoding an image of `image_bytes` bytes of samples. An encoder holds the
    /// whole image, its own working copies and the file, and takes much longer than one tile;
    /// both grow with the image.
    #[must_use]
    pub fn for_export(image_bytes: usize) -> Self {
        const MEBIBYTE: usize = 1024 * 1024;
        Self {
            call_timeout: Duration::from_secs(60 + 2 * (image_bytes / MEBIBYTE) as u64),
            // At most what 32-bit WebAssembly can address.
            memory_bytes: image_bytes
                .saturating_mul(4)
                .saturating_add(DEFAULT_MEMORY_BYTES)
                .min(u32::MAX as usize),
            ..Self::default()
        }
    }

    /// Limits for a command, which looks at a whole (small) photo in one call and which the user
    /// can cancel.
    #[must_use]
    pub fn for_command() -> Self {
        Self {
            call_timeout: Duration::from_secs(30),
            ..Self::default()
        }
    }
}

/// Why the host stopped a call. Raised from the epoch callback or the memory limiter, and
/// recognized again (by downcasting) when the call returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(crate) enum Interrupt {
    #[error("the run was cancelled")]
    Cancelled,
    #[error("the call ran longer than its time limit")]
    TimedOut,
    #[error("the plugin tried to grow its memory past the limit")]
    MemoryLimit,
}

/// What the plugin may access, shared by all of its instances.
#[derive(Debug)]
pub(crate) struct Bundle {
    pub plugin_id: String,
    pub dir: PathBuf,
    pub bundle_read: bool,
    /// Keeps temporary asset snapshots alive for every store that can read them.
    pub _snapshot: Option<BundleSnapshot>,
}

/// The data of one Wasmtime `Store`.
pub(crate) struct StoreState {
    bundle: Arc<Bundle>,
    limits: Limits,
    /// Set by the run when the user cancels; checked at every epoch tick.
    cancelled: Arc<AtomicBool>,
    /// When the current call times out.
    deadline: Instant,
    log_budget: u32,
}

impl StoreState {
    pub fn new(bundle: Arc<Bundle>) -> Self {
        Self {
            bundle,
            limits: Limits::default(),
            cancelled: Arc::new(AtomicBool::new(false)),
            deadline: Instant::now(),
            log_budget: LOG_BUDGET_PER_RUN,
        }
    }

    /// Prepare this instance for a run with `limits`, observing `cancelled`.
    pub fn begin_run(&mut self, limits: Limits, cancelled: Arc<AtomicBool>) {
        self.limits = limits;
        self.cancelled = cancelled;
        self.log_budget = LOG_BUDGET_PER_RUN;
    }

    /// Start the clock for one call.
    pub fn begin_call(&mut self) {
        self.deadline = Instant::now() + self.limits.call_timeout;
    }

    /// Called at every epoch tick while Wasm runs: stop on cancellation or timeout, else
    /// keep going until the next tick.
    pub fn on_epoch_tick(&self) -> wasmtime::Result<UpdateDeadline> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(Interrupt::Cancelled.into());
        }
        if Instant::now() >= self.deadline {
            return Err(Interrupt::TimedOut.into());
        }
        Ok(UpdateDeadline::Continue(1))
    }
}

impl ResourceLimiter for StoreState {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // An error (rather than `Ok(false)`) traps right away, so an out-of-memory plugin is
        // recognized as such instead of as whatever its allocator does on failure.
        if desired > self.limits.memory_bytes {
            return Err(Interrupt::MemoryLimit.into());
        }
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // Tables hold function references; a sane plugin needs only a few thousand.
        Ok(desired <= 100_000)
    }
}

impl host::Host for StoreState {
    fn log(&mut self, level: host::LogLevel, message: String) {
        if self.log_budget == 0 {
            return;
        }
        self.log_budget -= 1;
        let message = truncate(&message, MAX_LOG_BYTES);
        let plugin = self.bundle.plugin_id.as_str();
        match level {
            host::LogLevel::Debug => tracing::debug!(plugin, "{message}"),
            host::LogLevel::Info => tracing::info!(plugin, "{message}"),
            host::LogLevel::Warn => tracing::warn!(plugin, "{message}"),
            host::LogLevel::Error => tracing::error!(plugin, "{message}"),
        }
    }

    fn read_asset(&mut self, name: String) -> Result<Vec<u8>, String> {
        if !self.bundle.bundle_read {
            return Err("read-asset needs the \"bundle-read\" capability".to_owned());
        }
        asset::read_asset(&self.bundle.dir, &name, self.limits.max_asset_bytes)
    }
}

impl types::Host for StoreState {}
impl export_types::Host for StoreState {}
impl command_types::Host for StoreState {}

/// `text` cut to at most `max` bytes on a character boundary.
fn truncate(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_on_a_character_boundary() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("aé", 2), "a");
        assert_eq!(truncate("aé", 3), "aé");
    }

    #[test]
    fn export_limits_grow_with_the_image_up_to_what_wasm_can_address() {
        // 45 MP at 16 bits.
        let large = Limits::for_export(45_000_000 * 6);
        assert!(large.memory_bytes > 1024 * 1024 * 1024);
        assert!(large.call_timeout > Limits::for_export(1024).call_timeout);
        assert_eq!(
            Limits::for_export(usize::MAX / 2).memory_bytes,
            u32::MAX as usize
        );
    }

    #[test]
    fn read_asset_needs_the_capability() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.bin"), b"x").unwrap();
        let mut state = StoreState::new(Arc::new(Bundle {
            plugin_id: "p".to_owned(),
            dir: dir.path().to_owned(),
            bundle_read: false,
            _snapshot: None,
        }));
        assert!(host::Host::read_asset(&mut state, "a.bin".to_owned()).is_err());
        state.bundle = Arc::new(Bundle {
            plugin_id: "p".to_owned(),
            dir: dir.path().to_owned(),
            bundle_read: true,
            _snapshot: None,
        });
        assert_eq!(
            host::Host::read_asset(&mut state, "a.bin".to_owned()).unwrap(),
            b"x"
        );
    }

    #[test]
    fn epoch_ticks_distinguish_cancellation_from_timeouts() {
        let bundle = Arc::new(Bundle {
            plugin_id: "p".to_owned(),
            dir: PathBuf::new(),
            bundle_read: false,
            _snapshot: None,
        });
        let mut state = StoreState::new(bundle);
        let cancelled = Arc::new(AtomicBool::new(false));
        state.begin_run(
            Limits {
                call_timeout: Duration::from_secs(60),
                ..Limits::default()
            },
            cancelled.clone(),
        );
        state.begin_call();
        assert!(state.on_epoch_tick().is_ok());
        cancelled.store(true, Ordering::Relaxed);
        let Err(error) = state.on_epoch_tick() else {
            panic!("the tick must interrupt");
        };
        assert_eq!(error.downcast_ref(), Some(&Interrupt::Cancelled));

        state.begin_run(
            Limits {
                call_timeout: Duration::ZERO,
                ..Limits::default()
            },
            Arc::new(AtomicBool::new(false)),
        );
        state.begin_call();
        let Err(error) = state.on_epoch_tick() else {
            panic!("the tick must interrupt");
        };
        assert_eq!(error.downcast_ref(), Some(&Interrupt::TimedOut));
    }
}
