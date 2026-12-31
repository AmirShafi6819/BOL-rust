//! Environment-aware player controller (`M3-001`): swimming, climbing, and
//! server correction handling on top of the existing [`crate::movement`]
//! `step_player` physics.
//!
//! The controller samples collision boxes, liquid, and climbable blocks
//! through the [`BlockWorld`] trait so the same logic runs headlessly with a
//! test world or against the client's decoded server chunks.

use crate::aabb::{Aabb, Vec3f};
use crate::movement::{PlayerPose, PlayerState, StepInput, step_player};

/// Maximum vertical swim speed in blocks per tick.
pub const MAX_SWIM_VERTICAL_SPEED: f32 = 0.08;
/// Upward velocity applied while swimming upward.
pub const SWIM_UP_VELOCITY: f32 = 0.04;
/// Downward velocity applied while swimming downward.
pub const SWIM_DOWN_VELOCITY: f32 = -0.04;
/// Upward velocity while climbing a ladder/vine.
pub const CLIMB_UP_VELOCITY: f32 = 0.2;
/// Downward velocity while descending a ladder/vine.
pub const CLIMB_DOWN_VELOCITY: f32 = -0.15;
/// Water vertical velocity retained per tick when no vertical input is held.
pub const WATER_DRAG: f32 = 0.8;
/// Maximum accepted absolute world coordinate in a server correction.
pub const MAX_CORRECTION_COORDINATE: f32 = 30_000_000.0;
/// Maximum accepted absolute velocity component in a server correction.
pub const MAX_CORRECTION_VELOCITY: f32 = 1000.0;

/// Read-only world queries required by [`PlayerController`].
pub trait BlockWorld {
    /// Returns solid block collision boxes intersecting the world-space
    /// broadphase box `min..=max`.
    fn colliders(&self, min: Vec3f, max: Vec3f) -> Vec<Aabb>;
    /// Whether the sampled point is inside water.
    fn is_in_water(&self, position: Vec3f) -> bool;
    /// Whether the sampled point is inside a climbable block
    /// (ladder/vine/scaffolding).
    fn is_climbable(&self, position: Vec3f) -> bool;
}

/// Result of one controller tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ControllerStep {
    /// Updated predicted player state.
    pub state: PlayerState,
    /// Whether the player was touching a climbable block during this tick.
    pub climbing: bool,
    /// Whether the player was in water during this tick.
    pub in_water: bool,
}

/// Predicted player controller with swimming, climbing, collision sampling,
/// and server-correction application.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerController {
    state: PlayerState,
    pitch_deg: f32,
    climbing: bool,
    in_water: bool,
    corrections_applied: u64,
}

impl PlayerController {
    /// Creates a controller with the given initial state.
    #[must_use]
    pub const fn new(state: PlayerState) -> Self {
        Self {
            state,
            pitch_deg: 0.0,
            climbing: false,
            in_water: false,
            corrections_applied: 0,
        }
    }

    /// Returns the current predicted player state.
    #[must_use]
    pub const fn state(&self) -> PlayerState {
        self.state
    }

    /// Returns the predicted look pitch in degrees.
    #[must_use]
    pub fn pitch_deg(&self) -> f32 {
        self.pitch_deg
    }

    /// Replaces the predicted look pitch in degrees.
    pub fn set_pitch_deg(&mut self, pitch_deg: f32) {
        if pitch_deg.is_finite() {
            self.pitch_deg = pitch_deg.clamp(-89.9, 89.9);
        }
    }

    /// Replaces the predicted state directly (for example after a teleport).
    pub fn set_state(&mut self, state: PlayerState) {
        self.state = state;
        self.in_water = false;
        self.climbing = false;
    }

    /// Whether the last tick touched a climbable block.
    #[must_use]
    pub const fn is_climbing(&self) -> bool {
        self.climbing
    }

    /// Whether the last tick was in water.
    #[must_use]
    pub const fn is_in_water(&self) -> bool {
        self.in_water
    }

    /// Number of valid server corrections applied so far.
    #[must_use]
    pub const fn corrections_applied(&self) -> u64 {
        self.corrections_applied
    }

    fn body_sample_points(feet: Vec3f, height: f32) -> [Vec3f; 7] {
        let lower = feet.y + 0.1_f32.min(height * 0.25);
        let upper = feet.y + (height - 0.1).max(0.0);
        let mid = feet.y + height * 0.5;
        [
            Vec3f::new(feet.x, lower, feet.z),
            Vec3f::new(feet.x, mid, feet.z),
            Vec3f::new(feet.x, upper, feet.z),
            Vec3f::new(feet.x - 0.25, mid, feet.z),
            Vec3f::new(feet.x + 0.25, mid, feet.z),
            Vec3f::new(feet.x, mid, feet.z - 0.25),
            Vec3f::new(feet.x, mid, feet.z + 0.25),
        ]
    }

    fn sanitize_input(mut input: StepInput) -> StepInput {
        if !input.strafe.is_finite() {
            input.strafe = 0.0;
        }
        if !input.forward.is_finite() {
            input.forward = 0.0;
        }
        if !input.ground_slipperiness.is_finite() {
            input.ground_slipperiness = 0.6;
        }
        input
    }

    /// Advances the player by one 20-TPS tick against `world`.
    pub fn step(&mut self, input: StepInput, world: &impl BlockWorld) -> ControllerStep {
        let input = Self::sanitize_input(input);
        let feet = self.state.pos;
        let height = self.state.pose.height();
        let samples = Self::body_sample_points(feet, height);
        self.in_water = samples.iter().any(|point| world.is_in_water(*point));
        self.climbing = samples.iter().any(|point| world.is_climbable(*point));

        let mut effective = input;
        let controlled_vertical = if self.climbing {
            let target = if input.sneak {
                CLIMB_DOWN_VELOCITY
            } else if input.jump || input.forward > 0.1 {
                CLIMB_UP_VELOCITY
            } else {
                0.0
            };
            // `step_player` applies jump/gravity itself; feed a neutral input
            // and supply the ladder vertical velocity directly.
            effective.jump = false;
            effective.sneak = false;
            Some(target)
        } else if self.in_water {
            self.state.pose = PlayerPose::Swimming;
            let target = if input.jump {
                SWIM_UP_VELOCITY
            } else if input.sneak {
                SWIM_DOWN_VELOCITY
            } else {
                (self.state.vel.y * WATER_DRAG)
                    .clamp(-MAX_SWIM_VERTICAL_SPEED, MAX_SWIM_VERTICAL_SPEED)
            };
            effective.jump = false;
            effective.sneak = false;
            Some(target)
        } else {
            if self.state.pose == PlayerPose::Swimming {
                self.state.pose = PlayerPose::Standing;
            }
            None
        };

        if let Some(vy) = controlled_vertical {
            self.state.vel.y = if vy.is_finite() { vy } else { 0.0 };
        }

        let broad_min = Vec3f::new(feet.x - 1.5, feet.y - 1.5, feet.z - 1.5);
        let broad_max = Vec3f::new(feet.x + 1.5, feet.y + height + 1.5, feet.z + 1.5);
        let colliders = world.colliders(broad_min, broad_max);
        self.state = step_player(self.state, effective, &colliders);

        if let Some(target) = controlled_vertical {
            // Gravity already changed the velocity after collision resolution.
            // Use the contact flag, independent of the direction of gravity.
            self.state.vel.y = if self.state.vertical_collision {
                0.0
            } else {
                target
            };
            if self.climbing {
                self.state.pose = if input.sneak {
                    PlayerPose::Sneaking
                } else {
                    PlayerPose::Standing
                };
            } else if self.in_water {
                // `step_player` already applied horizontal drag once; only
                // restore the controlled vertical velocity (avoid double drag).
                self.state.pose = PlayerPose::Swimming;
            }
        }

        ControllerStep {
            state: self.state,
            climbing: self.climbing,
            in_water: self.in_water,
        }
    }

    /// Applies an authoritative `CorrectPlayerMovePrediction`-style correction.
    ///
    /// Non-finite or out-of-range positions/velocities are rejected without
    /// changing the predicted state and return `false`.
    pub fn apply_server_correction(
        &mut self,
        position: [f32; 3],
        velocity: [f32; 3],
        on_ground: bool,
    ) -> bool {
        let position_valid = position
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_CORRECTION_COORDINATE);
        let velocity_valid = velocity
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_CORRECTION_VELOCITY);
        if !position_valid || !velocity_valid {
            return false;
        }
        self.in_water = false;
        self.climbing = false;
        self.state.pos = Vec3f::new(position[0], position[1], position[2]);
        self.state.vel = Vec3f::new(velocity[0], velocity[1], velocity[2]);
        self.state.on_ground = on_ground;
        self.state.horizontal_collision = false;
        self.state.vertical_collision = false;
        self.corrections_applied = self.corrections_applied.saturating_add(1);
        true
    }

    /// Resets the prediction to a spawn position/orientation, clearing
    /// velocity and cached liquid/climb state. Invalid positions leave prediction intact.
    pub fn reset_to_spawn(&mut self, position: [f32; 3], yaw_deg: f32, pitch_deg: f32) {
        if !position
            .iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_CORRECTION_COORDINATE)
        {
            return;
        }
        let yaw_deg = if yaw_deg.is_finite() { yaw_deg } else { 0.0 };
        let pitch_deg = if pitch_deg.is_finite() {
            pitch_deg
        } else {
            0.0
        };
        self.state = PlayerState {
            pos: Vec3f::new(position[0], position[1], position[2]),
            vel: Vec3f::default(),
            yaw_deg,
            pose: PlayerPose::Standing,
            on_ground: false,
            horizontal_collision: false,
            vertical_collision: false,
        };
        self.pitch_deg = pitch_deg.clamp(-89.9, 89.9);
        self.climbing = false;
        self.in_water = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aabb::Aabb;

    struct TestWorld {
        floor: bool,
        water: bool,
        climbable: bool,
    }

    impl BlockWorld for TestWorld {
        fn colliders(&self, min: Vec3f, max: Vec3f) -> Vec<Aabb> {
            if !self.floor {
                return Vec::new();
            }
            let floor = Aabb::new(Vec3f::new(-10.0, -1.0, -10.0), Vec3f::new(10.0, 0.0, 10.0));
            let overlaps = floor.max.x > min.x
                && floor.min.x < max.x
                && floor.max.y > min.y
                && floor.min.y < max.y
                && floor.max.z > min.z
                && floor.min.z < max.z;
            if overlaps { vec![floor] } else { Vec::new() }
        }

        fn is_in_water(&self, _position: Vec3f) -> bool {
            self.water
        }

        fn is_climbable(&self, _position: Vec3f) -> bool {
            self.climbable
        }
    }

    #[test]
    fn controller_and_replay_agree_on_invalid_look() {
        let world = TestWorld {
            water: false,
            floor: false,
            climbable: false,
        };
        let state = PlayerState {
            yaw_deg: 90.0,
            ..Default::default()
        };
        let input = StepInput {
            forward: 1.0,
            yaw_deg: f32::NAN,
            ..Default::default()
        };
        let mut player = PlayerController::new(state);
        assert_eq!(
            player.step(input, &world).state,
            step_player(state, input, &[])
        );
    }

    #[test]
    fn invalid_spawn_position_does_not_replace_a_valid_player() {
        let mut c = PlayerController::new(PlayerState::default());
        c.reset_to_spawn([2., 64., 4.], 30., 25.);
        let before = c.clone();
        for v in [f32::NAN, f32::INFINITY, MAX_CORRECTION_COORDINATE * 2.] {
            c.reset_to_spawn([v, 0., 0.], 0., 0.);
            assert_eq!(c, before);
        }
    }

    #[test]
    fn relocation_invalidates_only_accepted_environment_samples() {
        let mut c = PlayerController::new(PlayerState::default());
        let w = TestWorld {
            water: true,
            climbable: true,
            floor: false,
        };
        c.step(StepInput::default(), &w);
        assert!(!c.apply_server_correction([f32::NAN; 3], [0.; 3], false));
        assert!(c.is_in_water() && c.is_climbing());
        assert!(c.apply_server_correction([1.; 3], [0.; 3], false));
        assert!(!c.is_in_water() && !c.is_climbing());
        c.step(StepInput::default(), &w);
        c.set_state(PlayerState::default());
        assert!(!c.is_in_water() && !c.is_climbing());
    }

    #[test]
    fn controlled_descent_does_not_build_velocity_into_floor() {
        for water in [true, false] {
            let world = TestWorld {
                water,
                climbable: !water,
                floor: true,
            };
            let mut c = PlayerController::new(PlayerState::default());
            let step = c.step(
                StepInput {
                    sneak: true,
                    ..Default::default()
                },
                &world,
            );
            assert!(step.state.vertical_collision);
            assert_eq!(step.state.vel.y, 0.0);
        }
    }

    #[test]
    fn normal_step_collides_with_floor_and_jumps() {
        let world = TestWorld {
            floor: true,
            water: false,
            climbable: false,
        };
        let state = PlayerState {
            pos: Vec3f::new(0.0, 0.5, 0.0),
            on_ground: false,
            ..PlayerState::default()
        };
        let mut controller = PlayerController::new(state);
        for _ in 0..10 {
            controller.step(StepInput::default(), &world);
        }
        assert!(controller.state().on_ground);
        assert!(controller.state().pos.y.abs() < 1e-4);
        let stepped = controller.step(
            StepInput {
                jump: true,
                ..Default::default()
            },
            &world,
        );
        assert!(stepped.state.pos.y > 0.1);
        assert!(!stepped.in_water);
        assert!(!stepped.climbing);
    }

    #[test]
    fn swimming_uses_swimming_pose_and_single_drag_vertical_control() {
        let world = TestWorld {
            floor: false,
            water: true,
            climbable: false,
        };
        let state = PlayerState {
            pos: Vec3f::new(0.0, 2.0, 0.0),
            ..PlayerState::default()
        };
        let mut controller = PlayerController::new(state);
        let up = controller.step(
            StepInput {
                jump: true,
                ..Default::default()
            },
            &world,
        );
        assert!(up.in_water);
        assert_eq!(up.state.pose, PlayerPose::Swimming);
        assert!(up.state.pos.y > 2.0);
        assert!((up.state.vel.y - SWIM_UP_VELOCITY).abs() < 1e-6);

        let down = controller.step(
            StepInput {
                sneak: true,
                ..Default::default()
            },
            &world,
        );
        assert!(down.state.pos.y < up.state.pos.y);
        assert!((down.state.vel.y - SWIM_DOWN_VELOCITY).abs() < 1e-6);

        // Neutral swimming decays vertical velocity with `WATER_DRAG` once.
        let target = down.state.vel.y * WATER_DRAG;
        let neutral = controller.step(StepInput::default(), &world);
        assert!((neutral.state.vel.y - target).abs() < 1e-6);
        assert_eq!(neutral.state.pose, PlayerPose::Swimming);

        // Falling out of water restores standing pose.
        let dry = TestWorld {
            floor: false,
            water: false,
            climbable: false,
        };
        let step = controller.step(StepInput::default(), &dry);
        assert!(!step.in_water);
        assert_eq!(step.state.pose, PlayerPose::Standing);
    }

    #[test]
    fn climbing_moves_up_and_disables_gravity() {
        let world = TestWorld {
            floor: false,
            water: false,
            climbable: true,
        };
        let state = PlayerState {
            pos: Vec3f::new(0.0, 2.0, 0.0),
            ..PlayerState::default()
        };
        let mut controller = PlayerController::new(state);
        let up = controller.step(
            StepInput {
                forward: 1.0,
                ..Default::default()
            },
            &world,
        );
        assert!(up.climbing);
        assert!(up.state.pos.y > 2.0);
        assert!(up.state.vel.y >= 0.0);
        let hold = controller.step(StepInput::default(), &world);
        assert!(hold.climbing);
        assert!((hold.state.pos.y - up.state.pos.y).abs() < 1e-4);
        let down = controller.step(
            StepInput {
                sneak: true,
                ..Default::default()
            },
            &world,
        );
        assert!(down.state.pos.y < hold.state.pos.y);
        assert_eq!(down.state.pose, PlayerPose::Sneaking);
    }

    #[test]
    fn climbing_regressions_sneak_wins_and_dismount_restores_pose() {
        let ladder = TestWorld {
            floor: false,
            water: false,
            climbable: true,
        };
        let state = PlayerState {
            pos: Vec3f::new(0.0, 2.0, 0.0),
            ..PlayerState::default()
        };
        let mut controller = PlayerController::new(state);
        // Forward+shift descending must not climb upward.
        let down = controller.step(
            StepInput {
                forward: 1.0,
                sneak: true,
                ..Default::default()
            },
            &ladder,
        );
        assert!(down.state.pos.y < 2.0);
        assert_eq!(down.state.pose, PlayerPose::Sneaking);

        // Leaving the ladder clears climb state and restores standing pose.
        let air = TestWorld {
            floor: false,
            water: false,
            climbable: false,
        };
        controller.step(StepInput::default(), &ladder);
        let left = controller.step(StepInput::default(), &air);
        assert!(!left.climbing);
        assert_eq!(left.state.pose, PlayerPose::Standing);
    }

    #[test]
    fn server_corrections_validate_and_apply() {
        let mut controller = PlayerController::new(PlayerState::default());
        assert!(controller.apply_server_correction([1.0, 2.0, 3.0], [0.1, 0.0, -0.1], true));
        assert_eq!(controller.state().pos, Vec3f::new(1.0, 2.0, 3.0));
        assert_eq!(controller.state().vel, Vec3f::new(0.1, 0.0, -0.1));
        assert!(controller.state().on_ground);
        assert_eq!(controller.corrections_applied(), 1);
        let previous = controller.state();
        assert!(!controller.apply_server_correction([f32::NAN, 0.0, 0.0], [0.0; 3], false));
        assert!(!controller.apply_server_correction([0.0; 3], [f32::INFINITY, 0.0, 0.0], false));
        assert!(!controller.apply_server_correction(
            [MAX_CORRECTION_COORDINATE * 2.0, 0.0, 0.0],
            [0.0; 3],
            false
        ));
        assert!(!controller.apply_server_correction(
            [0.0; 3],
            [MAX_CORRECTION_VELOCITY + 1.0, 0.0, 0.0],
            false
        ));
        assert_eq!(controller.state(), previous);
        assert_eq!(controller.corrections_applied(), 1);

        controller.reset_to_spawn([10.0, 70.0, -5.0], 90.0, -15.0);
        assert_eq!(controller.state().pos, Vec3f::new(10.0, 70.0, -5.0));
        assert_eq!(controller.state().yaw_deg, 90.0);
        assert_eq!(controller.pitch_deg(), -15.0);
    }
}
