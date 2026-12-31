//! Bedrock Edition (`1.21.50` / `1.21.51`) client-side simulation primitives:
//! - `f32` axis-aligned bounding boxes (`Aabb`) with Bedrock **`Y -> X -> Z`** collision
//!   resolution and **`0.5625` (`9/16`) auto-step height** (`EV-013`)
//! - Exact `sin`/`cos` movement vector projection (not Java's 65,536-entry LUT)
//! - Bedrock mining time formulas (Haste `(1+0.2L)*1.2^L`, Fatigue `0.21^L`, `EV-014`)
//! - Bounded `PlayerAuthInput` rewind-and-replay history buffer

pub mod aabb;
pub mod controller;
pub mod mining;
pub mod movement;
pub mod rewind;

pub use aabb::{Aabb, MoveCollisionResult, Vec3f, move_with_auto_step};
pub use controller::{
    BlockWorld, CLIMB_DOWN_VELOCITY, CLIMB_UP_VELOCITY, ControllerStep, MAX_CORRECTION_COORDINATE,
    MAX_CORRECTION_VELOCITY, MAX_SWIM_VERTICAL_SPEED, PlayerController, SWIM_DOWN_VELOCITY,
    SWIM_UP_VELOCITY, WATER_DRAG,
};
pub use mining::{MiningContext, MiningOutcome, compute_mining_ticks};
pub use movement::{PlayerPose, PlayerState, StepInput, step_player};
pub use rewind::{HistoryFrame, RewindBuffer};
