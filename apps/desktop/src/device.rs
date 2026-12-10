//! GPUI's wgpu device, which the engine's GPU preview shares.
//!
//! GPUI renders with wgpu only on Linux. On macOS (Metal) and Windows (DirectX 11) there is no
//! such device: frames then go through GPUI's sprite atlas, and the engine previews on the CPU.

#[cfg(test)]
use std::cell::Cell;

use rohditor_engine::preview::WgpuContext;

#[cfg(test)]
thread_local! {
    // GPUI runs a test's window on the test's own thread.
    static IGNORED: Cell<bool> = const { Cell::new(false) };
}

/// The device GPUI renders with, once it has a window. `None` where GPUI doesn't render with
/// wgpu.
pub fn shared_context() -> Option<WgpuContext> {
    #[cfg(test)]
    if IGNORED.get() {
        return None;
    }
    let context = gpui_renderer_wgpu::current_context()?;
    Some(WgpuContext {
        adapter: context.adapter.clone(),
        device: (*context.device).clone(),
        queue: (*context.queue).clone(),
        // Only recorded for diagnostics; GPUI prefers this surface format.
        target_format: wgpu::TextureFormat::Bgra8Unorm,
    })
}

/// From now on, on this thread, act as if GPUI didn't render with wgpu, as on macOS and
/// Windows. Lets the atlas path run where GPUI does.
#[cfg(test)]
pub fn ignore_gpuis_device() {
    IGNORED.set(true);
}
