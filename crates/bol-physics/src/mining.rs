//! Bedrock Edition block-breaking speed calculator (`EV-014`).
//!
//! Diverges sharply from Java Edition:
//! - Haste / Conduit Power: `(1 + 0.2 * level) * 1.2^level`
//! - Mining Fatigue: `0.21^level` = `(0.3 * 0.7)^level`

use bol_core::physics::{haste_speed_multiplier, mining_fatigue_speed_multiplier};

/// Inputs controlling Bedrock block-breaking speed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MiningContext {
    /// Block hardness (`< 0.0` indicates unbreakable, `0.0` indicates instant break).
    pub hardness: f32,
    /// Whether the held tool is the preferred/correct category for the block.
    pub correct_tool: bool,
    /// Base tool speed multiplier (`1.0` for empty hand).
    pub tool_speed: f32,
    /// Efficiency enchantment level (`0` if absent).
    pub efficiency_level: u8,
    /// Haste / Conduit Power amplifier level (`0` if absent).
    pub haste_level: u8,
    /// Mining Fatigue level (`0` if absent).
    pub fatigue_level: u8,
    /// Whether player is submerged without Aqua Affinity.
    pub underwater_penalty: bool,
}

/// Result of computing mining progress duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiningOutcome {
    /// Unbreakable block (e.g. bedrock, barrier).
    Unbreakable,
    /// Breaks immediately (`1` tick).
    Instant,
    /// Breaks after the specified number of 20-TPS ticks (rounded up).
    Ticks(u32),
}

/// Computes Bedrock mining duration in 20-TPS ticks.
#[must_use]
pub fn compute_mining_ticks(ctx: MiningContext) -> MiningOutcome {
    if !ctx.hardness.is_finite() || !ctx.tool_speed.is_finite() || ctx.hardness < 0.0 {
        return MiningOutcome::Unbreakable;
    }
    if ctx.hardness == 0.0 {
        return MiningOutcome::Instant;
    }
    let mut speed = if ctx.correct_tool {
        let eff = if ctx.efficiency_level > 0 {
            let l = f32::from(ctx.efficiency_level);
            l * l + 1.0
        } else {
            0.0
        };
        ctx.tool_speed + eff
    } else {
        1.0
    };
    speed *= haste_speed_multiplier(ctx.haste_level);
    speed *= mining_fatigue_speed_multiplier(ctx.fatigue_level);
    if ctx.underwater_penalty {
        speed /= 5.0;
    }
    if speed <= 0.0 {
        return MiningOutcome::Unbreakable;
    }
    let divisor = if ctx.correct_tool { 30.0 } else { 100.0 };
    let damage_per_tick = speed / ctx.hardness / divisor;
    if damage_per_tick >= 1.0 {
        return MiningOutcome::Instant;
    }
    MiningOutcome::Ticks((1.0 / damage_per_tick).ceil() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bedrock_haste_and_fatigue_break_times() {
        let base = MiningContext {
            hardness: 1.5, // stone
            correct_tool: true,
            tool_speed: 8.0, // diamond pickaxe
            efficiency_level: 0,
            haste_level: 0,
            fatigue_level: 0,
            underwater_penalty: false,
        };
        // 1.5 * 30 / 8 = 5.625 -> 6 ticks
        assert_eq!(compute_mining_ticks(base), MiningOutcome::Ticks(6));

        // With Haste 2 in Bedrock: speed = 8 * 2.016 = 16.128 -> 45 / 16.128 = 2.79 -> 3 ticks
        let h2 = MiningContext {
            haste_level: 2,
            ..base
        };
        assert_eq!(compute_mining_ticks(h2), MiningOutcome::Ticks(3));

        // Efficiency 5 + Haste 2 on stone: (8 + 26) * 2.016 = 68.544 >= 45 -> Instant!
        let insta = MiningContext {
            efficiency_level: 5,
            haste_level: 2,
            ..base
        };
        assert_eq!(compute_mining_ticks(insta), MiningOutcome::Instant);

        // Unbreakable block
        let br = MiningContext {
            hardness: -1.0,
            ..base
        };
        assert_eq!(compute_mining_ticks(br), MiningOutcome::Unbreakable);
    }
}
