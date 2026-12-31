//! Single-tick Bedrock `f32` player movement step using exact `sin`/`cos`
//! trigonometry, `0.5625` auto-step, and `1.21.50` bounce-preserving jump logic.

use crate::aabb::{Aabb, Vec3f, move_with_auto_step};
use bol_core::physics::{
    BASE_WALK_SPEED, DEFAULT_STEP_HEIGHT, EYE_HEIGHT_SNEAKING, EYE_HEIGHT_STANDING,
    EYE_HEIGHT_SWIMMING, PLAYER_HEIGHT_SNEAKING, PLAYER_HEIGHT_STANDING, PLAYER_HEIGHT_SWIMMING,
    PLAYER_WIDTH, SNEAK_INPUT_MULTIPLIER, apply_air_gravity, jump_velocity,
};

/// Player collision pose determining hitbox height and eye offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayerPose {
    /// Standing (`0.6 x 1.8`, eye `1.62`).
    #[default]
    Standing,
    /// Sneaking (`0.6 x 1.5`, eye `1.27`).
    Sneaking,
    /// Swimming, crawling, or gliding (`0.6 x 0.6`, eye `0.4`).
    Swimming,
}

impl PlayerPose {
    /// Returns bounding-box height in blocks.
    #[must_use]
    pub const fn height(self) -> f32 {
        match self {
            Self::Standing => PLAYER_HEIGHT_STANDING,
            Self::Sneaking => PLAYER_HEIGHT_SNEAKING,
            Self::Swimming => PLAYER_HEIGHT_SWIMMING,
        }
    }

    /// Returns eye height above feet in blocks.
    #[must_use]
    pub const fn eye_height(self) -> f32 {
        match self {
            Self::Standing => EYE_HEIGHT_STANDING,
            Self::Sneaking => EYE_HEIGHT_SNEAKING,
            Self::Swimming => EYE_HEIGHT_SWIMMING,
        }
    }
}

/// Authoritative or predicted per-tick player state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerState {
    /// Feet center position (`f32`).
    pub pos: Vec3f,
    /// Velocity in blocks/tick (`f32`).
    pub vel: Vec3f,
    /// Yaw angle in degrees (`f32`).
    pub yaw_deg: f32,
    /// Active pose.
    pub pose: PlayerPose,
    /// Whether touching solid ground.
    pub on_ground: bool,
    /// Last horizontal collision flag.
    pub horizontal_collision: bool,
    /// Last vertical collision flag.
    pub vertical_collision: bool,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            pos: Vec3f::default(),
            vel: Vec3f::default(),
            yaw_deg: 0.0,
            pose: PlayerPose::Standing,
            on_ground: true,
            horizontal_collision: false,
            vertical_collision: false,
        }
    }
}

/// Per-tick input fed to [`step_player`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StepInput {
    /// Strafe input (`-1.0..=1.0`, positive = left).
    pub strafe: f32,
    /// Forward input (`-1.0..=1.0`, positive = forward).
    pub forward: f32,
    /// Whether jumping is requested.
    pub jump: bool,
    /// Whether sneaking is active.
    pub sneak: bool,
    /// Whether sprinting is active.
    pub sprint: bool,
    /// Jump Boost level (`0` if absent).
    pub jump_boost_level: u8,
    /// Underlying block slipperiness (default `0.6`).
    pub ground_slipperiness: f32,
    /// Yaw rotation in degrees for this tick.
    pub yaw_deg: f32,
}

/// Advances `state` by one 20-TPS Bedrock physics tick against `colliders`.
#[must_use]
pub fn step_player(mut state: PlayerState, input: StepInput, colliders: &[Aabb]) -> PlayerState {
    if input.yaw_deg.is_finite() {
        state.yaw_deg = input.yaw_deg;
    } else if !state.yaw_deg.is_finite() {
        state.yaw_deg = 0.0;
    }
    if state.pose != PlayerPose::Swimming {
        state.pose = if input.sneak {
            PlayerPose::Sneaking
        } else {
            PlayerPose::Standing
        };
    }

    let mut strafe = input.strafe.clamp(-1.0, 1.0) * 0.98;
    let mut forward = input.forward.clamp(-1.0, 1.0) * 0.98;
    if input.sneak {
        strafe *= SNEAK_INPUT_MULTIPLIER;
        forward *= SNEAK_INPUT_MULTIPLIER;
    }

    let slipperiness = if input.ground_slipperiness.is_finite() && input.ground_slipperiness > 0.0 {
        input.ground_slipperiness.clamp(0.01, 1.0)
    } else {
        0.6
    };
    let drag_xz = if state.on_ground {
        slipperiness * 0.91
    } else {
        0.91
    };

    let speed_attr = if input.sprint && !input.sneak {
        BASE_WALK_SPEED * 1.3
    } else {
        BASE_WALK_SPEED
    };
    let accel = if state.on_ground {
        // 0.16277136 == (0.6 * 0.91)^3, so divide by drag_xz^3 (NOT slipperiness^3!).
        let drag3 = drag_xz * drag_xz * drag_xz;
        speed_attr * (0.162_771_36 / drag3)
    } else if input.sprint && !input.sneak {
        0.02 * 1.3
    } else {
        0.02
    };

    // Exact f32 sin/cos (Bedrock does NOT use Java's 65,536-entry trig lookup table).
    let mag_sq = strafe * strafe + forward * forward;
    if mag_sq > 1e-4 {
        let norm = mag_sq.sqrt().max(1.0);
        let sx = strafe / norm * accel;
        let fz = forward / norm * accel;
        let rad = state.yaw_deg.to_radians();
        let sin_y = rad.sin();
        let cos_y = rad.cos();
        state.vel.x += sx * cos_y - fz * sin_y;
        state.vel.z += fz * cos_y + sx * sin_y;
    }

    if input.jump && state.on_ground {
        state.vel.y = jump_velocity(state.vel.y, input.jump_boost_level);
    }

    let box_now = Aabb::from_feet(state.pos, PLAYER_WIDTH, state.pose.height());
    let moved = move_with_auto_step(
        box_now,
        state.vel,
        colliders,
        state.on_ground,
        DEFAULT_STEP_HEIGHT,
    );
    state.pos = moved.aabb.feet_pos();
    state.on_ground = moved.on_ground;
    state.horizontal_collision = moved.horizontal_collision;
    state.vertical_collision = moved.vertical_collision;
    if moved.horizontal_collision {
        if (state.vel.x - moved.delta.x).abs() > 1e-6 {
            state.vel.x = 0.0;
        }
        if (state.vel.z - moved.delta.z).abs() > 1e-6 {
            state.vel.z = 0.0;
        }
    }
    if moved.vertical_collision && (state.vel.y - moved.delta.y).abs() > 1e-6 {
        state.vel.y = 0.0;
    }

    state.vel.y = apply_air_gravity(state.vel.y);
    state.vel.x *= drag_xz;
    state.vel.z *= drag_xz;
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_player_jumps_and_lands_on_floor() {
        let floor = [Aabb::new(
            Vec3f::new(-10.0, -1.0, -10.0),
            Vec3f::new(10.0, 0.0, 10.0),
        )];
        let mut s = PlayerState::default();
        s = step_player(
            s,
            StepInput {
                jump: true,
                ..Default::default()
            },
            &floor,
        );
        assert!(s.pos.y > 0.3);
        assert!(!s.on_ground);
        for _ in 0..30 {
            s = step_player(s, StepInput::default(), &floor);
        }
        assert!(s.on_ground);
        assert!(s.pos.y.abs() < 1e-4);
    }

    #[test]
    fn non_finite_input_yaw_uses_previous_yaw_for_movement() {
        let floor = [Aabb::new(
            Vec3f::new(-10.0, -1.0, -10.0),
            Vec3f::new(10.0, 0.0, 10.0),
        )];
        let state = PlayerState {
            yaw_deg: 45.0,
            ..PlayerState::default()
        };
        let input = StepInput {
            forward: 1.0,
            yaw_deg: f32::NAN,
            ..Default::default()
        };
        let stepped = step_player(state, input, &floor);
        assert_eq!(stepped.yaw_deg, 45.0);
        assert!(stepped.pos.x.is_finite());
        assert!(stepped.pos.y.is_finite());
        assert!(stepped.pos.z.is_finite());
        assert!(stepped.vel.x.is_finite());
        assert!(stepped.vel.z.is_finite());

        let expected = step_player(
            state,
            StepInput {
                forward: 1.0,
                yaw_deg: 45.0,
                ..Default::default()
            },
            &floor,
        );
        assert_eq!(stepped.pos, expected.pos);
        assert_eq!(stepped.vel, expected.vel);

        let invalid_state = PlayerState {
            yaw_deg: f32::INFINITY,
            ..PlayerState::default()
        };
        let stepped = step_player(invalid_state, input, &floor);
        assert_eq!(stepped.yaw_deg, 0.0);
        assert!(stepped.pos.x.is_finite() && stepped.pos.z.is_finite());
    }
}
