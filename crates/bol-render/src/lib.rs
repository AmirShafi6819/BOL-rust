//! Bedrock on Linux renderer (`IMPL-006`): `wgpu` adapter enumeration and the
//! hardware-first device selection policy required by `ADR-0004`.
//!
//! On the reference development host, Vulkan's only ICD reports
//! `VK_ERROR_INCOMPATIBLE_DRIVER` for the real AMD device nodes and falls
//! back to a software rasterizer, while the GL backend reaches the real
//! `radeonsi` driver (OpenGL `4.5` / GLES `3.2`, hardware accelerated).
//! [`select_best_adapter`] does **not** hardcode "prefer GL": it picks
//! hardware over software by [`DeviceType`] regardless of which backend
//! exposes it, so the same policy stays correct on a host where Vulkan *is*
//! the hardware path.

pub mod atlas;
pub mod camera;
pub mod device;
pub mod mesh_upload;
pub mod offscreen;
pub mod pipeline;
pub mod renderer;
pub mod shader;
#[cfg(test)]
mod test_support;
pub mod texture;
pub mod translucent;
pub mod window;

/// A graphics backend/API that `wgpu` can use to talk to a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Backend {
    /// Vulkan.
    Vulkan,
    /// Desktop OpenGL / OpenGL ES, via EGL or GLX.
    Gl,
    /// Metal (macOS/iOS). Listed for completeness; unused on Linux.
    Metal,
    /// Direct3D 12 (Windows). Listed for completeness; unused on Linux.
    Dx12,
    /// Browser WebGPU (wasm target). Listed for completeness.
    BrowserWebGpu,
}

/// The kind of device behind an adapter, independent of which [`Backend`]
/// reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceType {
    /// A discrete GPU.
    DiscreteGpu,
    /// A GPU integrated into the CPU package.
    IntegratedGpu,
    /// A virtualized GPU (e.g. inside a VM).
    VirtualGpu,
    /// A software/CPU rasterizer (e.g. llvmpipe/lavapipe, or Mesa's `swrast`).
    Cpu,
    /// Anything not covered above.
    Other,
}

impl DeviceType {
    /// Lower is better: real hardware always outranks a software fallback,
    /// and among hardware, a discrete GPU outranks an integrated one.
    const fn rank(self) -> u8 {
        match self {
            Self::DiscreteGpu => 0,
            Self::IntegratedGpu => 1,
            Self::VirtualGpu => 2,
            Self::Other => 3,
            Self::Cpu => 4,
        }
    }
}

/// A minimal, `wgpu`-independent description of one enumerated adapter, so
/// the selection policy in this module is unit-testable without a GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AdapterSummary {
    /// Which backend exposes this adapter.
    pub backend: Backend,
    /// What kind of device this adapter represents.
    pub device_type: DeviceType,
}

/// Picks the best adapter out of `candidates` by [`DeviceType`] rank
/// (hardware over software, discrete over integrated), independent of which
/// [`Backend`] each one came from. Ties keep the first candidate at that
/// rank, so the result is deterministic for a given enumeration order.
#[must_use]
pub fn select_best_adapter(candidates: &[AdapterSummary]) -> Option<AdapterSummary> {
    candidates
        .iter()
        .copied()
        .min_by_key(|a| a.device_type.rank())
}

/// Converts a `wgpu` backend enum value to our backend-agnostic [`Backend`].
#[must_use]
pub const fn backend_from_wgpu(backend: wgpu::Backend) -> Backend {
    match backend {
        wgpu::Backend::Vulkan => Backend::Vulkan,
        wgpu::Backend::Gl => Backend::Gl,
        wgpu::Backend::Metal => Backend::Metal,
        wgpu::Backend::Dx12 => Backend::Dx12,
        wgpu::Backend::BrowserWebGpu | wgpu::Backend::Noop => Backend::BrowserWebGpu,
    }
}

/// Converts a `wgpu` device type enum value to our backend-agnostic
/// [`DeviceType`].
#[must_use]
pub const fn device_type_from_wgpu(device_type: wgpu::DeviceType) -> DeviceType {
    match device_type {
        wgpu::DeviceType::DiscreteGpu => DeviceType::DiscreteGpu,
        wgpu::DeviceType::IntegratedGpu => DeviceType::IntegratedGpu,
        wgpu::DeviceType::VirtualGpu => DeviceType::VirtualGpu,
        wgpu::DeviceType::Cpu => DeviceType::Cpu,
        wgpu::DeviceType::Other => DeviceType::Other,
    }
}

/// Enumerates every adapter `instance` can see across all backends and
/// summarizes each one for [`select_best_adapter`].
///
/// Requires a live `wgpu::Instance`; not exercised by unit tests (no GPU is
/// guaranteed to be present in CI), but kept to a single, direct mapping over
/// [`backend_from_wgpu`]/[`device_type_from_wgpu`] so it carries no logic of
/// its own left unverified.
#[must_use]
pub fn enumerate_adapters(instance: &wgpu::Instance) -> Vec<(wgpu::Adapter, AdapterSummary)> {
    // `Instance::enumerate_adapters` is async in wgpu 31; `pollster::block_on`
    // (a minimal, reactor-free executor) bridges it for this synchronous API.
    pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
        .into_iter()
        .map(|adapter| {
            let info = adapter.get_info();
            let summary = AdapterSummary {
                backend: backend_from_wgpu(info.backend),
                device_type: device_type_from_wgpu(info.device_type),
            };
            (adapter, summary)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(backend: Backend, device_type: DeviceType) -> AdapterSummary {
        AdapterSummary {
            backend,
            device_type,
        }
    }

    #[test]
    fn empty_candidate_list_has_no_best_adapter() {
        assert_eq!(select_best_adapter(&[]), None);
    }

    #[test]
    fn reference_host_condition_prefers_gl_over_software_vulkan() {
        // Matches this project's dev host: Vulkan only exposes a CPU
        // (software) adapter, GL exposes the real integrated/discrete AMD
        // GPU via radeonsi.
        let candidates = [
            adapter(Backend::Vulkan, DeviceType::Cpu),
            adapter(Backend::Gl, DeviceType::IntegratedGpu),
        ];
        assert_eq!(
            select_best_adapter(&candidates),
            Some(adapter(Backend::Gl, DeviceType::IntegratedGpu))
        );
    }

    #[test]
    fn does_not_hardcode_gl_prefers_real_hardware_vulkan_over_gl() {
        // On a host where Vulkan IS the hardware path, Vulkan must win over
        // GL -- the policy ranks by device type, not by backend name.
        let candidates = [
            adapter(Backend::Vulkan, DeviceType::DiscreteGpu),
            adapter(Backend::Gl, DeviceType::IntegratedGpu),
        ];
        assert_eq!(
            select_best_adapter(&candidates),
            Some(adapter(Backend::Vulkan, DeviceType::DiscreteGpu))
        );
    }

    #[test]
    fn falls_back_to_software_when_nothing_else_is_available() {
        let candidates = [adapter(Backend::Vulkan, DeviceType::Cpu)];
        assert_eq!(
            select_best_adapter(&candidates),
            Some(adapter(Backend::Vulkan, DeviceType::Cpu))
        );
    }

    #[test]
    fn discrete_outranks_integrated_on_the_same_backend() {
        let candidates = [
            adapter(Backend::Vulkan, DeviceType::IntegratedGpu),
            adapter(Backend::Vulkan, DeviceType::DiscreteGpu),
        ];
        assert_eq!(
            select_best_adapter(&candidates),
            Some(adapter(Backend::Vulkan, DeviceType::DiscreteGpu))
        );
    }

    #[test]
    fn wgpu_backend_and_device_type_conversions_cover_every_variant() {
        assert_eq!(backend_from_wgpu(wgpu::Backend::Vulkan), Backend::Vulkan);
        assert_eq!(backend_from_wgpu(wgpu::Backend::Gl), Backend::Gl);
        assert_eq!(backend_from_wgpu(wgpu::Backend::Metal), Backend::Metal);
        assert_eq!(backend_from_wgpu(wgpu::Backend::Dx12), Backend::Dx12);
        assert_eq!(
            device_type_from_wgpu(wgpu::DeviceType::DiscreteGpu),
            DeviceType::DiscreteGpu
        );
        assert_eq!(
            device_type_from_wgpu(wgpu::DeviceType::Cpu),
            DeviceType::Cpu
        );
    }
}
