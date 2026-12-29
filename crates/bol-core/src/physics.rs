//! Verified Bedrock Edition (`1.21.50` / `1.21.51`) physics constants and formulas.
//!
//! Bedrock simulates movement in `f32` with exact `sin`/`cos` (not Java's `f64`
//! or 65,536-entry trig table). Several constants and formulas diverge sharply
//! from Java Edition — see `docs/research/evidence-ledger.md` (`EV-013`, `EV-014`).

/// Fixed simulation tick rate (ticks per second).
pub const TICKS_PER_SECOND: u32 = 20;

/// Fixed simulation tick duration in seconds (`0.05`).
pub const TICK_DT_SECONDS: f32 = 0.05;

/// Vertical gravity acceleration subtracted per tick (blocks/tick^2).
pub const GRAVITY_PER_TICK: f32 = 0.08;

/// Vertical air drag multiplier applied after gravity (`(vy - g) * 0.98`).
pub const VERTICAL_AIR_DRAG: f32 = 0.98;

/// Base upward jump impulse (blocks/tick).
pub const BASE_JUMP_VELOCITY: f32 = 0.42;

/// Additional jump impulse per Jump Boost effect level.
pub const JUMP_BOOST_PER_LEVEL: f32 = 0.1;

/// Bedrock default player auto-step height (`9/16 = 0.5625`, NOT Java's `0.6`).
pub const DEFAULT_STEP_HEIGHT: f32 = 0.5625;

/// Player standing bounding-box width (X and Z).
pub const PLAYER_WIDTH: f32 = 0.6;

/// Player standing bounding-box height.
pub const PLAYER_HEIGHT_STANDING: f32 = 1.8;

/// Player sneaking bounding-box height (fits under 1.5-block gaps).
pub const PLAYER_HEIGHT_SNEAKING: f32 = 1.5;

/// Player swimming/crawling/gliding bounding-box height.
pub const PLAYER_HEIGHT_SWIMMING: f32 = 0.6;

/// Player eye heights by pose.
pub const EYE_HEIGHT_STANDING: f32 = 1.62;
/// Sneaking eye height.
pub const EYE_HEIGHT_SNEAKING: f32 = 1.27;
/// Swimming/crawling/gliding eye height.
pub const EYE_HEIGHT_SWIMMING: f32 = 0.4;

/// Sneaking movement input multiplier.
pub const SNEAK_INPUT_MULTIPLIER: f32 = 0.3;

/// Base walk speed attribute (`minecraft:movement`).
pub const BASE_WALK_SPEED: f32 = 0.1;

/// End Portal collision box height in Bedrock (`0.25`, non-colliding in Java).
pub const END_PORTAL_COLLISION_HEIGHT: f32 = 0.25;

/// Applies one tick of standard vertical air physics: `(vy - 0.08) * 0.98`.
#[must_use]
pub fn apply_air_gravity(vy: f32) -> f32 {
    (vy - GRAVITY_PER_TICK) * VERTICAL_AIR_DRAG
}

/// Computes jump velocity using the Bedrock `1.21.50` bounce-preserving rule:
/// `max(vy, 0.42 + 0.1 * jump_boost_level)`.
#[must_use]
pub fn jump_velocity(current_vy: f32, jump_boost_level: u8) -> f32 {
    let impulse = BASE_JUMP_VELOCITY + JUMP_BOOST_PER_LEVEL * f32::from(jump_boost_level);
    current_vy.max(impulse)
}

/// Bedrock Haste / Conduit Power mining speed multiplier:
/// `(1.0 + 0.2 * level) * 1.2^level` (diverges from Java's linear `1 + 0.2 * level`).
#[must_use]
pub fn haste_speed_multiplier(level: u8) -> f32 {
    if level == 0 {
        return 1.0;
    }
    let l = f32::from(level);
    (1.0 + 0.2 * l) * 1.2_f32.powi(i32::from(level))
}

/// Bedrock Mining Fatigue speed multiplier:
/// `0.21^level` = `(0.3 * 0.7)^level` (diverges from Java's `0.3^level`).
#[must_use]
pub fn mining_fatigue_speed_multiplier(level: u8) -> f32 {
    if level == 0 {
        return 1.0;
    }
    0.21_f32.powi(i32::from(level))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bedrock_jump_preserves_higher_bounce_velocity() {
        assert!((jump_velocity(0.0, 0) - 0.42).abs() < 1e-6);
        assert!((jump_velocity(0.0, 2) - 0.62).abs() < 1e-6);
        assert!((jump_velocity(0.9, 0) - 0.9).abs() < 1e-6);
    }

    #[test]
    fn bedrock_haste_and_fatigue_formulas_match_spec() {
        assert!((haste_speed_multiplier(0) - 1.0).abs() < 1e-6);
        assert!((haste_speed_multiplier(1) - 1.44).abs() < 1e-5);
        assert!((haste_speed_multiplier(2) - 2.016).abs() < 1e-5);
        assert!((mining_fatigue_speed_multiplier(0) - 1.0).abs() < 1e-6);
        assert!((mining_fatigue_speed_multiplier(1) - 0.21).abs() < 1e-5);
        assert!((mining_fatigue_speed_multiplier(2) - 0.0441).abs() < 1e-5);
    }

    #[test]
    fn terminal_velocity_converges_near_3_92() {
        let mut vy = 0.0_f32;
        for _ in 0..1000 {
            vy = apply_air_gravity(vy);
        }
        assert!((vy + 3.92).abs() < 1e-4);
    }
}
