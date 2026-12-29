//! Shared test-only helpers for acquiring a real `(Device, Queue)` pair.
//!
//! Several modules need an actual GPU device to exercise real `wgpu` calls
//! (shader compilation, buffer/texture upload, pipeline creation). This
//! centralizes adapter/device acquisition so every test skips consistently
//! -- with a printed reason, never a silent pass -- when no adapter is
//! available in the current environment (e.g. a headless CI runner with no
//! GPU and no software rasterizer installed).

#![cfg(test)]

use crate::{device::request_device, enumerate_adapters, select_best_adapter};

/// Picks the best available adapter (per [`crate::select_best_adapter`]) and
/// requests a device/queue from it. Returns `None` -- never panics -- if no
/// adapter at all is available, so callers can skip with a clear message
/// instead of failing the whole suite on environments with no graphics
/// stack.
pub fn request_test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapters = enumerate_adapters(&instance);
    let summaries: Vec<_> = adapters.iter().map(|(_, s)| *s).collect();
    let best = select_best_adapter(&summaries)?;
    let (adapter, _) = adapters.into_iter().find(|(_, s)| *s == best)?;
    request_device(&adapter, "bol-render test device").ok()
}
