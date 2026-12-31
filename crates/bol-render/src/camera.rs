//! Camera and view/projection matrix infrastructure (`IMPL-006`).
//!
//! Provides the minimal camera state a `bol-client` needs to render chunk
//! geometry: an eye position, a yaw/pitch look direction, and a perspective
//! projection, combined into a single `view_proj` matrix uploaded to the GPU
//! as a uniform.

use glam::{Mat4, Vec3};

/// A perspective camera: eye position, yaw/pitch orientation, and the
/// perspective projection parameters needed to build a `view_proj` matrix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// World-space eye position.
    pub position: Vec3,
    /// Yaw, in radians. `0` looks down `-Z`.
    pub yaw: f32,
    /// Pitch, in radians. Clamped by callers to avoid gimbal flip; this type
    /// does not clamp on its own so tests can exercise out-of-range values.
    pub pitch: f32,
    /// Vertical field of view, in radians.
    pub fovy: f32,
    /// Viewport aspect ratio (`width / height`). Must stay positive; use
    /// [`Camera::resize`] to update it safely.
    pub aspect: f32,
    /// Near clip plane distance. Must be positive and less than `zfar`.
    pub znear: f32,
    /// Far clip plane distance.
    pub zfar: f32,
}

impl Camera {
    /// A reasonable default camera: origin, looking down `-Z`, `70` degree
    /// vertical FOV, `16:9` aspect, `0.1..=1000.0` clip range.
    #[must_use]
    pub fn new(aspect: f32) -> Self {
        Self {
            position: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            fovy: 70.0_f32.to_radians(),
            aspect,
            znear: 0.1,
            zfar: 1000.0,
        }
    }

    /// Unit look direction derived from `yaw`/`pitch` (standard FPS-camera
    /// convention: yaw rotates around `+Y`, pitch tilts up/down).
    #[must_use]
    pub fn look_direction(&self) -> Vec3 {
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        Vec3::new(cos_pitch * sin_yaw, sin_pitch, -cos_pitch * cos_yaw).normalize_or_zero()
    }

    /// Right-handed view matrix looking from `position` toward
    /// `position + look_direction()`, with `+Y` up.
    #[must_use]
    pub fn view_matrix(&self) -> Mat4 {
        let forward = self.look_direction();
        Mat4::look_to_rh(self.position, forward, Vec3::Y)
    }

    /// Right-handed perspective projection matrix with wgpu's `0..=1` depth
    /// range (`glam::Mat4::perspective_rh` targets exactly that convention).
    #[must_use]
    pub fn projection_matrix(&self) -> Mat4 {
        Mat4::perspective_rh(self.fovy, self.aspect, self.znear, self.zfar)
    }

    /// Combined `projection * view` matrix, as uploaded to the GPU.
    #[must_use]
    pub fn view_projection_matrix(&self) -> Mat4 {
        self.projection_matrix() * self.view_matrix()
    }

    /// Updates the aspect ratio after a surface resize. Ignores non-positive
    /// sizes (e.g. a minimized window reporting `0`) rather than producing a
    /// degenerate projection matrix.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.aspect = width as f32 / height as f32;
        }
    }
}

/// GPU-uploadable camera uniform: `view_proj`, world-space eye position, and
/// sky/fog parameters, `std140`-safe (16-byte aligned fields, column-major to
/// match `glam`/`wgpu`).
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CameraUniform {
    /// `projection * view`, column-major, ready for `mat4x4<f32>` in WGSL.
    pub view_proj: [[f32; 4]; 4],
    /// World-space camera eye position (`xyz`) and a `1.0` `w` component.
    pub camera_position: [f32; 4],
    /// Fog/sky RGB color (`rgb`) and alpha (`a`).
    pub fog_color: [f32; 4],
    /// Fog range: `x = start`, `y = end`; a non-positive span disables fog.
    pub fog_params: [f32; 4],
}

impl CameraUniform {
    /// An identity `view_proj`, used as the buffer's initial contents before
    /// the first real camera update.
    #[must_use]
    pub const fn identity() -> Self {
        Self {
            view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            camera_position: [0.0; 4],
            fog_color: [0.0, 0.0, 0.0, 1.0],
            fog_params: [0.0; 4],
        }
    }

    /// Recomputes `view_proj` and the eye position from `camera`.
    pub fn update(&mut self, camera: &Camera) {
        self.view_proj = camera.view_projection_matrix().to_cols_array_2d();
        self.camera_position = [camera.position.x, camera.position.y, camera.position.z, 1.0];
    }

    /// Configures linear distance fog between `start` and `end` blocks.
    /// Non-finite or non-positive spans disable fog (`fog_params = 0`).
    pub fn set_fog(&mut self, color: [f32; 4], start: f32, end: f32) {
        self.fog_color = color;
        self.fog_params = if start.is_finite() && end.is_finite() && end > start && end > 0.0 {
            [start.max(0.0), end, 0.0, 0.0]
        } else {
            [0.0; 4]
        };
    }
}

impl Default for CameraUniform {
    fn default() -> Self {
        Self::identity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_camera_looks_down_negative_z() {
        let camera = Camera::new(16.0 / 9.0);
        let dir = camera.look_direction();
        assert!((dir - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-5);
    }

    #[test]
    fn resize_updates_aspect_from_dimensions() {
        let mut camera = Camera::new(1.0);
        camera.resize(1920, 1080);
        assert!((camera.aspect - (1920.0 / 1080.0)).abs() < 1e-6);
    }

    #[test]
    fn resize_ignores_zero_dimensions_to_avoid_degenerate_projection() {
        let mut camera = Camera::new(1.5);
        camera.resize(0, 0);
        assert!((camera.aspect - 1.5).abs() < 1e-6);
        camera.resize(800, 0);
        assert!((camera.aspect - 1.5).abs() < 1e-6);
    }

    #[test]
    fn view_projection_matrix_is_finite_and_non_degenerate() {
        let camera = Camera::new(16.0 / 9.0);
        let m = camera.view_projection_matrix();
        for col in m.to_cols_array_2d() {
            for value in col {
                assert!(value.is_finite(), "matrix contains a non-finite value");
            }
        }
        assert!(
            m.determinant().abs() > 1e-12,
            "view_proj must be invertible"
        );
    }

    #[test]
    fn camera_uniform_update_matches_camera_matrix() {
        let mut camera = Camera::new(1.0);
        camera.position = Vec3::new(1.0, 2.0, 3.0);
        camera.yaw = 0.3;
        camera.pitch = 0.1;
        let mut uniform = CameraUniform::identity();
        uniform.update(&camera);
        let expected = camera.view_projection_matrix().to_cols_array_2d();
        assert_eq!(uniform.view_proj, expected);
    }

    #[test]
    fn camera_uniform_tracks_eye_position_and_fog_settings() {
        let mut camera = Camera::new(1.0);
        camera.position = Vec3::new(1.5, 64.0, -3.25);
        let mut uniform = CameraUniform::identity();
        uniform.update(&camera);
        assert_eq!(uniform.camera_position, [1.5, 64.0, -3.25, 1.0]);

        uniform.set_fog([0.5, 0.6, 0.7, 1.0], 16.0, 64.0);
        assert_eq!(uniform.fog_color, [0.5, 0.6, 0.7, 1.0]);
        assert_eq!(uniform.fog_params, [16.0, 64.0, 0.0, 0.0]);

        uniform.set_fog([0.5, 0.6, 0.7, 1.0], 64.0, 16.0);
        assert_eq!(uniform.fog_params, [0.0; 4]);
        uniform.set_fog([0.5, 0.6, 0.7, 1.0], f32::NAN, 64.0);
        assert_eq!(uniform.fog_params, [0.0; 4]);
    }

    #[test]
    fn pitch_up_tilts_look_direction_toward_positive_y() {
        let mut camera = Camera::new(1.0);
        camera.pitch = 45.0_f32.to_radians();
        assert!(camera.look_direction().y > 0.5);
    }
}
