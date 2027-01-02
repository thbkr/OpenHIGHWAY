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
        // Tells something about the computer even if its GPU is not used. Other systems have too many
        // different ones to know without asking the GPU.
        unified_memory: cfg!(all(target_os = "macos", target_arch = "aarch64")),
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

/// What [`detect_system_memory_mib`] assumes if the system does not tell.
const ASSUMED_MEMORY_MIB: u64 = 8192;

fn detect_system_memory_mib() -> u64 {
    physical_memory_bytes()
        .map(|bytes| bytes / (1024 * 1024))
        .filter(|mib| *mib > 0)
        .unwrap_or(ASSUMED_MEMORY_MIB)
}

#[cfg(target_os = "linux")]
fn physical_memory_bytes() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let total = info.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
    let kib: u64 = total.split_whitespace().next()?.parse().ok()?;
    kib.checked_mul(1024)
}

#[cfg(target_os = "macos")]
fn physical_memory_bytes() -> Option<u64> {
    let mut bytes = 0u64;
    let mut size = size_of_val(&bytes);
    let failed = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut bytes).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (failed == 0 && size == size_of_val(&bytes)).then_some(bytes)
}

#[cfg(windows)]
fn physical_memory_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let succeeded = unsafe { GlobalMemoryStatusEx(&mut status) };
    (succeeded != 0).then_some(status.ullTotalPhys)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn physical_memory_bytes() -> Option<u64> {
    None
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

    /// Every system that has releases tells how much memory there is.
    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn finds_the_memory_of_the_computer() {
        let bytes = physical_memory_bytes().unwrap();
        // From small virtual machines to large servers.
        assert!((256 << 20..64 << 40).contains(&bytes), "{bytes}");
        assert_eq!(detect_system_memory_mib(), bytes >> 20);
    }

    #[test]
    fn only_apple_silicon_shares_its_memory_without_a_gpu() {
        let profile = probe_hardware(DevicePreference::ForceCpu);
        assert_eq!(profile.device_class, ComputeDeviceClass::CpuFallback);
        let is_apple_silicon = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        assert_eq!(profile.unified_memory, is_apple_silicon);
    }
}
