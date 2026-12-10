//! Probe used by `scripts/check.sh`: prints `yes` when the adapter the GPU tests would use is a
//! software Vulkan rasterizer (lavapipe/llvmpipe), otherwise `no`. Only then does the check run
//! the software-adapter GPU subset; hardware adapters keep the opt-in suite
//! (`cargo test --release -p rohditor-gpu -- --ignored`). The reason goes to stderr.

fn main() {
    let reason = match rohditor_gpu::request_hardware_adapter() {
        Err(error) => format!("no GPU adapter ({error})"),
        Ok(adapter) => {
            let info = adapter.get_info();
            if info.backend == wgpu::Backend::Vulkan && info.device_type == wgpu::DeviceType::Cpu {
                eprintln!("software Vulkan adapter: {}", info.name);
                println!("yes");
                return;
            }
            format!(
                "the adapter is {} ({:?}, {:?}), not a software Vulkan rasterizer",
                info.name, info.backend, info.device_type
            )
        }
    };
    eprintln!("{reason}");
    println!("no");
}
