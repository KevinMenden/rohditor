//! Tests: CPU references for every kernel on small asymmetric graphs, and parity with
//! onnxruntime on converted U²-Nets. The GPU tests are ignored by default; they need an
//! adapter (lavapipe works).

pub(crate) mod graphs;
mod kernels;
mod parity;
mod reference;

use std::sync::{Mutex, MutexGuard, PoisonError};

/// A device on the preferred adapter, with default limits (what a frontend is guaranteed).
///
/// Hold the guard while the device is in use, so that the tests run one at a time: on lavapipe
/// the Vulkan loader crashes (SIGSEGV) when one thread looks for adapters while another uses its
/// device.
pub(crate) fn device() -> (MutexGuard<'static, ()>, wgpu::Device, wgpu::Queue) {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
    .expect("a GPU adapter");
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("a device");
    (guard, device, queue)
}

/// Largest difference relative to `max(1, |expected|)`.
pub(crate) fn max_error(actual: &[f32], expected: &[f32]) -> f32 {
    assert_eq!(actual.len(), expected.len());
    actual
        .iter()
        .zip(expected)
        .map(|(a, e)| (a - e).abs() / e.abs().max(1.0))
        .fold(0.0, f32::max)
}
