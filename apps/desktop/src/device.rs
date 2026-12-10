//! The wgpu device the engine's GPU preview runs on.
//!
//! GPUI renders with wgpu only on Linux, and the engine shares its device: GPU frames are drawn
//! without a copy. On macOS (Metal) and Windows (DirectX 11) there is no such device. The engine
//! then gets a hardware device of its own, and the viewport shows copies of its frames through
//! GPUI's sprite atlas, like CPU frames.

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

/// The device for the engine's previews: GPUI's when it has one, or else a hardware device of
/// the engine's own, whose frames are shown as copies. `None` without a hardware adapter: the
/// CPU previews then.
pub fn engine_context() -> Option<WgpuContext> {
    shared_context().or_else(|| {
        match rohditor_gpu::request_hardware_device("rohditor preview") {
            Ok((adapter, device, queue)) => Some(WgpuContext {
                adapter,
                device,
                queue,
                // There is no surface: frames are read back as RGBA8.
                target_format: wgpu::TextureFormat::Rgba8Unorm,
            }),
            Err(error) => {
                log::warn!("no GPU device for the preview: {error}");
                None
            }
        }
    })
}

/// From now on, on this thread, act as if GPUI didn't render with wgpu, as on macOS and
/// Windows. Lets the atlas and copy paths run where GPUI does.
#[cfg(test)]
pub fn ignore_gpuis_device() {
    IGNORED.set(true);
}
