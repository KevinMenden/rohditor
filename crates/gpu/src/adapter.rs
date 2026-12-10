//! Adapter selection for the devices Rohditor creates itself: the headless export, a frontend
//! whose toolkit doesn't render with wgpu, and the GPU tests. A frontend that already has a
//! device passes it in instead.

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

/// A device and queue on the preferred hardware adapter ([`request_hardware_adapter`]). A CPU
/// rasterizer is refused: the callers fall back to their CPU path instead.
pub fn request_hardware_device(
    label: &str,
) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), String> {
    let adapter = request_hardware_adapter().map_err(|error| error.to_string())?;
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu {
        return Err(format!("{} is a CPU adapter", info.name));
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some(label),
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    }))
    .map_err(|error| error.to_string())?;
    Ok((adapter, device, queue))
}
