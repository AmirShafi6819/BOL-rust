# Vendored winit 0.30.13 patch

Source: crates.io `winit` 0.30.13 (Apache-2.0, see `LICENSE`). Only Linux/X11
initialization ordering is changed.

## Patch

`src/platform_impl/linux/x11/mod.rs`: call `EventProcessor::init_device(ALL_DEVICES)`
before selecting XInput2 event masks (`update_listen_device_events`,
`select_xinput_events`). Upstream selected raw device events first; on systems
with libXi 1.8.2, a queued GenericEvent (for example `XI_RawMotion` from physical
mouse movement) processed during `_XiCheckExtInit`'s version request invokes
`XInputWireToEvent`/`_XiCheckVersion` with an uninitialized `XInputData::vers`
pointer and segfaults. Initializing XInput before any XI2 mask is selected avoids
that reentrancy path.

Keep this patch until upstream winit and libXi guarantee XInput initialization
before XInput2 event selection.
