//! Adapter selection for the devices Rohditor creates itself: the headless export and the GPU
//! tests. A frontend that already has a device passes it in instead.

/// Request the preferred hardware adapter on the platform's primary backend: Vulkan on Linux,
/// Metal on macOS, DX12 on Windows.
///
/// When a CPU rasterizer (for example lavapipe) is the only adapter, wgpu still returns it;
/// callers that need hardware check `device_type` themselves.
pub fn request_hardware_adapter() -> Result<wgpu::Adapter, wgpu::RequestAdapterError> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
}
