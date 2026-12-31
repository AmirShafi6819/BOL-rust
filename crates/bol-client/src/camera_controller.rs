//! Headless-testable first-person camera input controller (`IMPL-014`).
//!
//! Translates keyboard state (WASD and arrow keys, plus Space/Shift for
//! vertical movement) into camera-relative translation and raw mouse deltas
//! into yaw/pitch look rotation with a clamped pitch. This module performs no
//! windowing I/O, so its behavior is unit-tested on headless CI runners; the
//! winit event loop in [`crate::app`] feeds it real input events.

use std::collections::HashSet;

use bol_render::camera::Camera;
use glam::Vec3;
use winit::keyboard::KeyCode;

/// Default horizontal/vertical movement speed in blocks per second.
pub const DEFAULT_MOVE_SPEED: f32 = 6.0;

/// Default mouse-look sensitivity in radians per raw mouse count.
pub const DEFAULT_MOUSE_SENSITIVITY: f32 = 0.0025;

/// Maximum absolute pitch in radians (`90` degrees minus `0.01` rad) so the
/// view direction never aligns exactly with `+Y`/`-Y` (which would make the
/// look-at basis degenerate).
pub const PITCH_LIMIT: f32 = std::f32::consts::FRAC_PI_2 - 0.01;

/// Upper bound on a single movement step's `dt` (seconds) to prevent a large
/// position jump after a suspended/stalled frame.
pub const MAX_MOVEMENT_STEP_SECONDS: f32 = 0.25;

/// First-person camera controller driven by keyboard state and mouse deltas.
#[derive(Debug, Clone)]
pub struct CameraController {
    move_speed: f32,
    mouse_sensitivity: f32,
    pressed: HashSet<KeyCode>,
}

impl Default for CameraController {
    fn default() -> Self {
        Self::new()
    }
}

impl CameraController {
    /// Creates a controller with [`DEFAULT_MOVE_SPEED`],
    /// [`DEFAULT_MOUSE_SENSITIVITY`], and no keys held.
    #[must_use]
    pub fn new() -> Self {
        Self {
            move_speed: DEFAULT_MOVE_SPEED,
            mouse_sensitivity: DEFAULT_MOUSE_SENSITIVITY,
            pressed: HashSet::new(),
        }
    }

    /// Creates a controller with custom tuning. Non-positive values fall back
    /// to the corresponding default so movement/look can never be inverted or
    /// dead by accident.
    #[must_use]
    pub fn with_tuning(move_speed: f32, mouse_sensitivity: f32) -> Self {
        let mut controller = Self::new();
        if move_speed.is_finite() && move_speed > 0.0 {
            controller.move_speed = move_speed;
        }
        if mouse_sensitivity.is_finite() && mouse_sensitivity > 0.0 {
            controller.mouse_sensitivity = mouse_sensitivity;
        }
        controller
    }

    /// Movement speed in blocks per second.
    #[must_use]
    pub fn move_speed(&self) -> f32 {
        self.move_speed
    }

    /// Mouse-look sensitivity in radians per raw mouse count.
    #[must_use]
    pub fn mouse_sensitivity(&self) -> f32 {
        self.mouse_sensitivity
    }

    /// Updates the pressed state of a movement key. Unmapped keys are ignored.
    ///
    /// WASD and the arrow keys are horizontal movement relative to yaw;
    /// Space moves up (`+Y`) and Shift moves down (`-Y`).
    pub fn set_key(&mut self, code: KeyCode, pressed: bool) {
        let mapped = matches!(
            code,
            KeyCode::KeyW
                | KeyCode::KeyS
                | KeyCode::KeyA
                | KeyCode::KeyD
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown
                | KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::Space
                | KeyCode::ShiftLeft
                | KeyCode::ShiftRight
                | KeyCode::ControlLeft
        );
        if !mapped {
            return;
        }
        if pressed {
            self.pressed.insert(code);
        } else {
            self.pressed.remove(&code);
        }
    }

    /// Clears all held keys (called on focus loss so keys never stick).
    pub fn clear_keys(&mut self) {
        self.pressed.clear();
    }

    /// Returns held movement axes as `(strafe, forward, jump, sneak)` for the
    /// server movement controller (`M3-001`). Positive strafe is left, positive
    /// forward is forward (W), jump is Space, and sneak is Shift.
    #[must_use]
    pub fn movement_axes(&self) -> (f32, f32, bool, bool) {
        let axis = |positive: &[KeyCode], negative: &[KeyCode]| -> f32 {
            let pos = positive.iter().any(|key| self.pressed.contains(key));
            let neg = negative.iter().any(|key| self.pressed.contains(key));
            f32::from(u8::from(pos)) - f32::from(u8::from(neg))
        };
        let forward = axis(
            &[KeyCode::KeyW, KeyCode::ArrowUp],
            &[KeyCode::KeyS, KeyCode::ArrowDown],
        );
        let right = axis(
            &[KeyCode::KeyD, KeyCode::ArrowRight],
            &[KeyCode::KeyA, KeyCode::ArrowLeft],
        );
        let jump = self.pressed.contains(&KeyCode::Space);
        let sneak = self.pressed.contains(&KeyCode::ShiftLeft)
            || self.pressed.contains(&KeyCode::ShiftRight);
        (-right, forward, jump, sneak)
    }

    /// Whether the sprint key (left Control) is held.
    #[must_use]
    pub fn sprint_held(&self) -> bool {
        self.pressed.contains(&KeyCode::ControlLeft)
    }

    /// Applies a raw mouse motion delta (in device counts) to `camera`'s yaw
    /// and pitch.
    ///
    /// Moving the mouse right (`delta_x > 0`) increases yaw (turns right);
    /// moving it down (`delta_y > 0`) decreases pitch (looks down). Pitch is
    /// clamped to `[-PITCH_LIMIT, PITCH_LIMIT]`. Non-finite deltas are ignored.
    pub fn apply_mouse_delta(&mut self, camera: &mut Camera, delta_x: f64, delta_y: f64) {
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return;
        }
        let delta_x = delta_x as f32;
        let delta_y = delta_y as f32;
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return;
        }
        if !camera.yaw.is_finite() {
            camera.yaw = 0.0;
        }
        let yaw = camera.yaw + delta_x * self.mouse_sensitivity;
        if yaw.is_finite() {
            camera.yaw = yaw;
        }
        if !camera.pitch.is_finite() {
            camera.pitch = 0.0;
        }
        let pitch = camera.pitch - delta_y * self.mouse_sensitivity;
        camera.pitch = if pitch.is_finite() {
            pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT)
        } else if pitch.is_sign_negative() {
            -PITCH_LIMIT
        } else {
            PITCH_LIMIT
        };
    }

    /// Advances `camera.position` by the currently held movement keys for
    /// `dt` seconds.
    ///
    /// Horizontal movement is relative to `camera.yaw` only (pitch does not
    /// affect walking). The combined movement direction is normalized so
    /// diagonal movement is not faster than cardinal movement. Non-positive or
    /// non-finite `dt` is ignored and `dt` is capped at
    /// [`MAX_MOVEMENT_STEP_SECONDS`].
    pub fn apply_movement(&mut self, camera: &mut Camera, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        if !camera.position.is_finite() {
            return;
        }
        if !camera.yaw.is_finite() {
            camera.yaw = 0.0;
        }
        let dt = dt.min(MAX_MOVEMENT_STEP_SECONDS);

        let axis = |positive: &[KeyCode], negative: &[KeyCode]| -> f32 {
            let pos = positive.iter().any(|key| self.pressed.contains(key));
            let neg = negative.iter().any(|key| self.pressed.contains(key));
            f32::from(u8::from(pos)) - f32::from(u8::from(neg))
        };

        let forward_input = axis(
            &[KeyCode::KeyW, KeyCode::ArrowUp],
            &[KeyCode::KeyS, KeyCode::ArrowDown],
        );
        let right_input = axis(
            &[KeyCode::KeyD, KeyCode::ArrowRight],
            &[KeyCode::KeyA, KeyCode::ArrowLeft],
        );
        let vertical_input = axis(
            &[KeyCode::Space],
            &[KeyCode::ShiftLeft, KeyCode::ShiftRight],
        );

        if forward_input == 0.0 && right_input == 0.0 && vertical_input == 0.0 {
            return;
        }

        let (sin_yaw, cos_yaw) = camera.yaw.sin_cos();
        // Matches `Camera::look_direction` on the horizontal plane: yaw 0
        // looks down -Z and positive yaw turns right toward +X.
        let forward = Vec3::new(sin_yaw, 0.0, -cos_yaw);
        let right = Vec3::new(cos_yaw, 0.0, sin_yaw);
        let mut direction =
            forward * forward_input + right * right_input + Vec3::Y * vertical_input;
        if direction.length_squared() > 0.0 {
            direction = direction.normalize();
        }
        camera.position += direction * self.move_speed * dt;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_DT: f32 = 0.2;

    fn test_camera() -> Camera {
        Camera::new(16.0 / 9.0)
    }

    fn test_distance() -> f32 {
        DEFAULT_MOVE_SPEED * TEST_DT
    }

    fn assert_vec_close(actual: Vec3, expected: Vec3) {
        assert!(
            (actual - expected).length() < 1e-4,
            "expected {expected:?}, got {actual:?}"
        );
    }

    #[test]
    fn no_keys_means_no_movement() {
        let mut controller = CameraController::new();
        let mut camera = test_camera();
        controller.apply_movement(&mut camera, 0.5);
        assert_eq!(camera.position, Vec3::ZERO);
    }

    #[test]
    fn w_moves_forward_along_yaw() {
        let mut controller = CameraController::new();
        controller.set_key(KeyCode::KeyW, true);

        let mut camera = test_camera();
        camera.yaw = 0.0;
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(0.0, 0.0, -test_distance()));

        // Positive 90 degree yaw faces +X, so forward becomes +X.
        camera.position = Vec3::ZERO;
        camera.yaw = std::f32::consts::FRAC_PI_2;
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(test_distance(), 0.0, 0.0));
    }

    #[test]
    fn s_moves_backward() {
        let mut controller = CameraController::new();
        controller.set_key(KeyCode::KeyS, true);
        let mut camera = test_camera();
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(0.0, 0.0, test_distance()));
    }

    #[test]
    fn a_and_d_strafe_relative_to_yaw() {
        let mut controller = CameraController::new();
        let mut camera = test_camera();

        controller.set_key(KeyCode::KeyD, true);
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(test_distance(), 0.0, 0.0));

        controller.clear_keys();
        camera.position = Vec3::ZERO;
        controller.set_key(KeyCode::KeyA, true);
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(-test_distance(), 0.0, 0.0));

        // Facing +X (yaw = 90 deg), right is +Z and left is -Z.
        controller.clear_keys();
        camera.position = Vec3::ZERO;
        camera.yaw = std::f32::consts::FRAC_PI_2;
        controller.set_key(KeyCode::KeyD, true);
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(0.0, 0.0, test_distance()));
    }

    #[test]
    fn arrow_keys_match_wasd() {
        let mut controller = CameraController::new();
        let mut camera = test_camera();
        controller.set_key(KeyCode::ArrowUp, true);
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(0.0, 0.0, -test_distance()));

        controller.clear_keys();
        camera.position = Vec3::ZERO;
        controller.set_key(KeyCode::ArrowRight, true);
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(test_distance(), 0.0, 0.0));

        controller.clear_keys();
        camera.position = Vec3::ZERO;
        controller.set_key(KeyCode::ArrowDown, true);
        controller.set_key(KeyCode::ArrowLeft, true);
        controller.apply_movement(&mut camera, TEST_DT);
        let len = camera.position.length();
        assert!((len - test_distance()).abs() < 1e-4);
        assert!(camera.position.z > 0.0 && camera.position.x < 0.0);
    }

    #[test]
    fn vertical_keys_move_along_y() {
        let mut controller = CameraController::new();
        let mut camera = test_camera();

        controller.set_key(KeyCode::Space, true);
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(0.0, test_distance(), 0.0));

        controller.clear_keys();
        camera.position = Vec3::ZERO;
        controller.set_key(KeyCode::ShiftLeft, true);
        controller.apply_movement(&mut camera, TEST_DT);
        assert_vec_close(camera.position, Vec3::new(0.0, -test_distance(), 0.0));
    }

    #[test]
    fn diagonal_movement_is_normalized() {
        let mut controller = CameraController::new();
        controller.set_key(KeyCode::KeyW, true);
        controller.set_key(KeyCode::KeyD, true);
        let mut camera = test_camera();
        controller.apply_movement(&mut camera, TEST_DT);
        assert!(
            (camera.position.length() - test_distance()).abs() < 1e-4,
            "diagonal speed must equal cardinal speed, got {:?}",
            camera.position
        );
    }

    #[test]
    fn opposing_inputs_cancel_and_release_stops_movement() {
        let mut controller = CameraController::new();
        controller.set_key(KeyCode::KeyW, true);
        controller.set_key(KeyCode::KeyS, true);
        let mut camera = test_camera();
        controller.apply_movement(&mut camera, TEST_DT);
        assert_eq!(camera.position, Vec3::ZERO);

        controller.clear_keys();
        controller.set_key(KeyCode::KeyW, true);
        controller.set_key(KeyCode::KeyW, false);
        controller.apply_movement(&mut camera, TEST_DT);
        assert_eq!(camera.position, Vec3::ZERO);
    }

    #[test]
    fn unmapped_keys_and_non_positive_dt_are_ignored() {
        let mut controller = CameraController::new();
        controller.set_key(KeyCode::KeyW, true);
        controller.set_key(KeyCode::KeyQ, true);
        let mut camera = test_camera();
        controller.apply_movement(&mut camera, 0.0);
        controller.apply_movement(&mut camera, -1.0);
        controller.apply_movement(&mut camera, f32::NAN);
        assert_eq!(camera.position, Vec3::ZERO);
    }

    #[test]
    fn step_is_capped_after_a_stall() {
        let mut controller = CameraController::new();
        controller.set_key(KeyCode::KeyW, true);
        let mut camera = test_camera();
        controller.apply_movement(&mut camera, 10.0);
        let expected = DEFAULT_MOVE_SPEED * MAX_MOVEMENT_STEP_SECONDS;
        assert_vec_close(camera.position, Vec3::new(0.0, 0.0, -expected));
    }

    #[test]
    fn mouse_delta_turns_right_and_looks_down() {
        let mut controller = CameraController::new();
        let mut camera = test_camera();
        controller.apply_mouse_delta(&mut camera, 100.0, 0.0);
        assert!((camera.yaw - 100.0 * DEFAULT_MOUSE_SENSITIVITY).abs() < 1e-6);
        assert!(camera.pitch.abs() < 1e-6);

        camera.yaw = 0.0;
        controller.apply_mouse_delta(&mut camera, 0.0, 100.0);
        assert!((camera.pitch + 100.0 * DEFAULT_MOUSE_SENSITIVITY).abs() < 1e-6);
        assert!(camera.look_direction().y < 0.0);
    }

    #[test]
    fn pitch_is_clamped_both_ways() {
        let mut controller = CameraController::new();
        let mut camera = test_camera();

        controller.apply_mouse_delta(&mut camera, 0.0, 1_000_000.0);
        assert_eq!(camera.pitch, -PITCH_LIMIT);
        let down = camera.look_direction();
        assert!(down.is_finite() && down.y < 0.0);

        controller.apply_mouse_delta(&mut camera, 0.0, -1_000_000.0);
        assert_eq!(camera.pitch, PITCH_LIMIT);
        let up = camera.look_direction();
        assert!(up.is_finite() && up.y > 0.0);
    }

    #[test]
    fn non_finite_mouse_deltas_are_ignored() {
        let mut controller = CameraController::new();
        let mut camera = test_camera();
        controller.apply_mouse_delta(&mut camera, f64::NAN, 0.0);
        controller.apply_mouse_delta(&mut camera, 0.0, f64::INFINITY);
        assert_eq!(camera.yaw, 0.0);
        assert_eq!(camera.pitch, 0.0);

        controller.apply_mouse_delta(&mut camera, f64::MAX, f64::MIN);
        assert_eq!(camera.yaw, 0.0);
        assert_eq!(camera.pitch, 0.0);

        camera.yaw = f32::NAN;
        camera.pitch = f32::NAN;
        controller.apply_mouse_delta(&mut camera, 100.0, 100.0);
        assert!(camera.yaw.is_finite());
        assert!(camera.pitch.is_finite());
    }

    #[test]
    fn non_finite_camera_orientation_does_not_corrupt_movement() {
        let mut controller = CameraController::new();
        controller.set_key(KeyCode::KeyW, true);
        let mut camera = test_camera();
        camera.yaw = f32::NAN;
        controller.apply_movement(&mut camera, 0.1);
        assert!(camera.yaw.is_finite());
        assert!(camera.position.is_finite());

        camera.position = Vec3::new(f32::NAN, 0.0, 0.0);
        let previous = camera.position;
        controller.apply_movement(&mut camera, 0.1);
        assert_eq!(camera.position.x.to_bits(), previous.x.to_bits());
        assert_eq!(camera.position.y.to_bits(), previous.y.to_bits());
        assert_eq!(camera.position.z.to_bits(), previous.z.to_bits());
    }

    #[test]
    fn movement_axes_report_left_strafe_forward_jump_and_sneak() {
        let mut controller = CameraController::new();
        assert_eq!(controller.movement_axes(), (0.0, 0.0, false, false));
        controller.set_key(KeyCode::KeyA, true);
        controller.set_key(KeyCode::KeyW, true);
        controller.set_key(KeyCode::Space, true);
        controller.set_key(KeyCode::ShiftLeft, true);
        assert_eq!(controller.movement_axes(), (1.0, 1.0, true, true));
        controller.clear_keys();
        controller.set_key(KeyCode::KeyD, true);
        controller.set_key(KeyCode::KeyS, true);
        controller.set_key(KeyCode::ShiftRight, true);
        assert_eq!(controller.movement_axes(), (-1.0, -1.0, false, true));
    }

    #[test]
    fn custom_tuning_rejects_non_positive_values() {
        let controller = CameraController::with_tuning(-1.0, 0.0);
        assert_eq!(controller.move_speed(), DEFAULT_MOVE_SPEED);
        assert_eq!(controller.mouse_sensitivity(), DEFAULT_MOUSE_SENSITIVITY);

        let controller = CameraController::with_tuning(12.0, 0.01);
        assert_eq!(controller.move_speed(), 12.0);
        assert_eq!(controller.mouse_sensitivity(), 0.01);
    }

    #[test]
    fn left_control_is_the_sprint_key() {
        let mut controller = CameraController::new();
        assert!(!controller.sprint_held());
        controller.set_key(KeyCode::ControlLeft, true);
        assert!(controller.sprint_held());
        controller.clear_keys();
        assert!(!controller.sprint_held());
    }
}
