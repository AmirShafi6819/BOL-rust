//! Device/queue creation from a selected [`wgpu::Adapter`] (`IMPL-006`).

use pollster::block_on;

/// Requests a `(Device, Queue)` pair from `adapter`, labeled `label` for
/// diagnostics (shows up in validation errors and `wgpu` traces).
///
/// # Errors
///
/// Returns [`wgpu::RequestDeviceError`] if the adapter cannot satisfy the
/// (default, feature-less) device descriptor requested.
pub fn request_device(
    adapter: &wgpu::Adapter,
    label: &str,
) -> Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError> {
    block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some(label),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults(),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::Off,
        default_queue: Default::default(),
        experimental_features: Default::default(),
    }))
}
