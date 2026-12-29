//! Bedrock on Linux client layer (`IMPL-014`).
//!
//! The client owns the persistent, synchronous main-thread run loop built on
//! [`bol_render::renderer::Renderer`]:
//!
//! - [`app`] — winit 0.30 `ApplicationHandler` loop (window creation,
//!   `Renderer::new` on `resumed`, resize/redraw/close/focus/keyboard/mouse
//!   handling, continuous redraw requests).
//! - [`camera_controller`] — headless-testable WASD/arrow movement relative
//!   to camera yaw plus mouse-delta look with a pitch clamp.
//! - [`demo_scene`] — clean-room 16x16x16 demo subchunk built from a real
//!   [`bol_world`] paletted storage and meshed with
//!   [`bol_mesh::mesher::mesh_subchunk`] using `bol-render` atlas tile
//!   indices, meshed with real horizontal cross-subchunk neighbors so hidden
//!   boundary faces are culled, placed as a `3x1x3` world-space subchunk grid
//!   for view-frustum-culled rendering, with an optional `--pack-dir` user
//!   resource pack PNG atlas loaded through `bol-assets`.

pub mod app;
pub mod camera_controller;
pub mod demo_scene;
