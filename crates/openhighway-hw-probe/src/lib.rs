//! Automatic hardware probing for OpenHIGHWAY.
//!
//! Priority order:
//! 1. Discrete GPU (Vulkan / DX12 / Metal)
//! 2. Integrated GPU / Unified Memory (Apple Silicon, Intel Arc/Iris, AMD Radeon iGPU)
//! 3. Multi-threaded CPU fallback (`rayon`)

use openhighway_core::{ComputeDeviceClass, HardwareProfile};

/// User override policy for hardware acceleration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicePreference {
    Auto,
    PreferGpu,
    ForceCpu,
}

/// Probes host CPU cores, memory, and (when built with `--features gpu`) available GPU adapters.
pub fn probe_hardware(pref: DevicePreference) -> HardwareProfile {
    let cpu_logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let system_memory_mib = detect_system_memory_mib();

    if pref == DevicePreference::ForceCpu {
        return cpu_fallback_profile(cpu_logical_cores, system_memory_mib, "Forced CPU mode");
    }

    #[cfg(feature = "gpu")]
    if let Some(gpu_profile) = probe_wgpu_adapter(cpu_logical_cores, system_memory_mib) {
        return gpu_profile;
    }

    cpu_fallback_profile(
        cpu_logical_cores,
        system_memory_mib,
        if cfg!(feature = "gpu") {
            "CPU multi-thread fallback (no GPU found)"
        } else {
            "CPU multi-thread fallback (enable `gpu` feature for wgpu probing)"
        },
    )
}

fn cpu_fallback_profile(
    cpu_logical_cores: usize,
    system_memory_mib: u64,
    adapter_name: &str,
) -> HardwareProfile {
    let recommended_tile_cache_mib = (system_memory_mib / 16).clamp(128, 1024);
    HardwareProfile {
        device_class: ComputeDeviceClass::CpuFallback,
        adapter_name: adapter_name.to_string(),
        graphics_backend: "rayon-cpu".to_string(),
        unified_memory: true,
        cpu_logical_cores,
        system_memory_mib,
        recommended_tile_cache_mib,
    }
}

#[cfg(feature = "gpu")]
fn probe_wgpu_adapter(cpu_logical_cores: usize, system_memory_mib: u64) -> Option<HardwareProfile> {
    let instance = wgpu::Instance::default();
    let adapters = instance.enumerate_adapters(wgpu::Backends::all());

    // Pick DiscreteGpu first, then IntegratedGpu (great on Apple Silicon / modern APUs).
    let best = adapters.into_iter().max_by_key(|a| {
        let info = a.get_info();
        let device = match info.device_type {
            wgpu::DeviceType::DiscreteGpu => 3,
            wgpu::DeviceType::IntegratedGpu => 2,
            wgpu::DeviceType::VirtualGpu => 1,
            _ => 0,
        };
        // The same device may be listed again as an OpenGL adapter, with fewer capabilities.
        (device, info.backend != wgpu::Backend::Gl)
    })?;

    let info = best.get_info();
    let (device_class, unified_memory) = match info.device_type {
        wgpu::DeviceType::DiscreteGpu => (ComputeDeviceClass::DiscreteGpu, false),
        wgpu::DeviceType::IntegratedGpu => (ComputeDeviceClass::IntegratedGpu, true),
        _ => return None,
    };

    let recommended_tile_cache_mib = if unified_memory {
        (system_memory_mib / 8).clamp(256, 2048)
    } else {
        512
    };

    Some(HardwareProfile {
        device_class,
        adapter_name: info.name,
        graphics_backend: format!("{:?}", info.backend),
        unified_memory,
        cpu_logical_cores,
        system_memory_mib,
        recommended_tile_cache_mib,
    })
}

fn detect_system_memory_mib() -> u64 {
    #[cfg(target_os = "linux")]
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        for line in meminfo.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                if let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                {
                    return kb / 1024;
                }
            }
        }
    }
    // Safe default when OS-specific probing is not yet implemented (Claude can extend for macOS/Windows).
    8192
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_host_safely() {
        let profile = probe_hardware(DevicePreference::Auto);
        assert!(profile.cpu_logical_cores >= 1);
        assert!(profile.recommended_tile_cache_mib >= 128);
    }
}
