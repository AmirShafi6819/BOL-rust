//! `f32` AABB math and Bedrock `Y -> X -> Z` collision resolution with `0.5625` auto-step.

use bol_core::physics::DEFAULT_STEP_HEIGHT;

/// Simple `f32` 3D vector matching Bedrock's movement simulation precision.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec3f {
    /// X component.
    pub x: f32,
    /// Y component.
    pub y: f32,
    /// Z component.
    pub z: f32,
}

impl Vec3f {
    /// Creates a new vector.
    #[must_use]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
}

/// Axis-aligned bounding box in `f32` world coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    /// Minimum corner.
    pub min: Vec3f,
    /// Maximum corner.
    pub max: Vec3f,
}

impl Aabb {
    /// Creates an AABB from minimum and maximum corners.
    #[must_use]
    pub const fn new(min: Vec3f, max: Vec3f) -> Self {
        Self { min, max }
    }

    /// Creates a player bounding box centered horizontally at `(x, z)` with feet at `y`.
    #[must_use]
    pub fn from_feet(pos: Vec3f, width: f32, height: f32) -> Self {
        let half = width * 0.5;
        Self {
            min: Vec3f::new(pos.x - half, pos.y, pos.z - half),
            max: Vec3f::new(pos.x + half, pos.y + height, pos.z + half),
        }
    }

    /// Translates the box by `(dx, dy, dz)`.
    #[must_use]
    pub fn translated(self, dx: f32, dy: f32, dz: f32) -> Self {
        Self {
            min: Vec3f::new(self.min.x + dx, self.min.y + dy, self.min.z + dz),
            max: Vec3f::new(self.max.x + dx, self.max.y + dy, self.max.z + dz),
        }
    }

    /// Returns the feet center position derived from this box.
    #[must_use]
    pub fn feet_pos(self) -> Vec3f {
        Vec3f::new(
            (self.min.x + self.max.x) * 0.5,
            self.min.y,
            (self.min.z + self.max.z) * 0.5,
        )
    }

    fn overlaps_x(self, other: Self) -> bool {
        self.max.x > other.min.x && self.min.x < other.max.x
    }

    fn overlaps_y(self, other: Self) -> bool {
        self.max.y > other.min.y && self.min.y < other.max.y
    }

    fn overlaps_z(self, other: Self) -> bool {
        self.max.z > other.min.z && self.min.z < other.max.z
    }

    /// Clips vertical displacement `dy` against `other`.
    #[must_use]
    pub fn clip_y(self, other: Self, mut dy: f32) -> f32 {
        if !other.overlaps_x(self) || !other.overlaps_z(self) {
            return dy;
        }
        if dy > 0.0 && other.max.y <= self.min.y {
            let max_dy = self.min.y - other.max.y;
            if max_dy < dy {
                dy = max_dy;
            }
        } else if dy < 0.0 && other.min.y >= self.max.y {
            let max_dy = self.max.y - other.min.y;
            if max_dy > dy {
                dy = max_dy;
            }
        }
        dy
    }

    /// Clips X displacement `dx` against `other`.
    #[must_use]
    pub fn clip_x(self, other: Self, mut dx: f32) -> f32 {
        if !other.overlaps_y(self) || !other.overlaps_z(self) {
            return dx;
        }
        if dx > 0.0 && other.max.x <= self.min.x {
            let max_dx = self.min.x - other.max.x;
            if max_dx < dx {
                dx = max_dx;
            }
        } else if dx < 0.0 && other.min.x >= self.max.x {
            let max_dx = self.max.x - other.min.x;
            if max_dx > dx {
                dx = max_dx;
            }
        }
        dx
    }

    /// Clips Z displacement `dz` against `other`.
    #[must_use]
    pub fn clip_z(self, other: Self, mut dz: f32) -> f32 {
        if !other.overlaps_x(self) || !other.overlaps_y(self) {
            return dz;
        }
        if dz > 0.0 && other.max.z <= self.min.z {
            let max_dz = self.min.z - other.max.z;
            if max_dz < dz {
                dz = max_dz;
            }
        } else if dz < 0.0 && other.min.z >= self.max.z {
            let max_dz = self.max.z - other.min.z;
            if max_dz > dz {
                dz = max_dz;
            }
        }
        dz
    }
}

/// Outcome of moving an entity AABB through solid colliders.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveCollisionResult {
    /// Resulting bounding box after resolution.
    pub aabb: Aabb,
    /// Applied displacement after clipping/stepping.
    pub delta: Vec3f,
    /// Whether horizontal collision occurred (X or Z clipped).
    pub horizontal_collision: bool,
    /// Whether vertical collision occurred (Y clipped).
    pub vertical_collision: bool,
    /// Whether the entity landed on a floor (`delta.y < 0` clipped).
    pub on_ground: bool,
}

fn resolve_yxz(start: Aabb, desired: Vec3f, colliders: &[Aabb]) -> (Aabb, Vec3f) {
    let mut b = start;
    // Bedrock resolves collisions in Y -> X -> Z order.
    let mut dy = desired.y;
    for &c in colliders {
        dy = c.clip_y(b, dy);
    }
    b = b.translated(0.0, dy, 0.0);

    let mut dx = desired.x;
    for &c in colliders {
        dx = c.clip_x(b, dx);
    }
    b = b.translated(dx, 0.0, 0.0);

    let mut dz = desired.z;
    for &c in colliders {
        dz = c.clip_z(b, dz);
    }
    b = b.translated(0.0, 0.0, dz);

    (b, Vec3f::new(dx, dy, dz))
}

/// Resolves movement `desired` in Bedrock **`Y -> X -> Z`** order with optional
/// auto-step (`step_height`, default [`DEFAULT_STEP_HEIGHT`] = `0.5625`).
#[must_use]
pub fn move_with_auto_step(
    start: Aabb,
    desired: Vec3f,
    colliders: &[Aabb],
    was_on_ground: bool,
    step_height: f32,
) -> MoveCollisionResult {
    let (direct_box, direct_delta) = resolve_yxz(start, desired, colliders);
    let h_blocked =
        (desired.x - direct_delta.x).abs() > 1e-6 || (desired.z - direct_delta.z).abs() > 1e-6;
    let v_blocked = (desired.y - direct_delta.y).abs() > 1e-6;
    let landed = desired.y < 0.0 && v_blocked;

    let mut final_box = direct_box;
    let mut final_delta = direct_delta;

    let effective_step = if step_height > 0.0 {
        step_height
    } else {
        DEFAULT_STEP_HEIGHT
    };
    if h_blocked && (was_on_ground || landed) && step_height > 0.0 {
        // Step from the Y-resolved base (`direct_box.min.y`) so falling players cannot exceed `effective_step`.
        let step_base = Aabb::new(
            Vec3f::new(start.min.x, direct_box.min.y, start.min.z),
            Vec3f::new(
                start.max.x,
                direct_box.min.y + (start.max.y - start.min.y),
                start.max.z,
            ),
        );
        let step_up = Vec3f::new(desired.x, effective_step, desired.z);
        let (stepped_up, _) = resolve_yxz(step_base, step_up, colliders);
        let (stepped_down, _) =
            resolve_yxz(stepped_up, Vec3f::new(0.0, -effective_step, 0.0), colliders);
        let stepped_delta = Vec3f::new(
            stepped_down.min.x - start.min.x,
            stepped_down.min.y - start.min.y,
            stepped_down.min.z - start.min.z,
        );
        let direct_h2 = direct_delta.x * direct_delta.x + direct_delta.z * direct_delta.z;
        let stepped_h2 = stepped_delta.x * stepped_delta.x + stepped_delta.z * stepped_delta.z;
        if stepped_h2 > direct_h2 + 1e-6
            && (stepped_down.min.y - direct_box.min.y) <= effective_step + 1e-5
        {
            final_box = stepped_down;
            final_delta = stepped_delta;
        }
    }

    let final_h_coll =
        (desired.x - final_delta.x).abs() > 1e-6 || (desired.z - final_delta.z).abs() > 1e-6;
    let final_v_coll = (desired.y - final_delta.y).abs() > 1e-6;
    let on_ground = desired.y < 0.0 && final_v_coll;

    MoveCollisionResult {
        aabb: final_box,
        delta: final_delta,
        horizontal_collision: final_h_coll,
        vertical_collision: final_v_coll,
        on_ground,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_core::physics::{PLAYER_HEIGHT_STANDING, PLAYER_WIDTH};

    #[test]
    fn bedrock_0_5625_step_climbs_slab_but_rejects_0_6() {
        let start = Aabb::from_feet(
            Vec3f::new(0.0, 0.0, 0.0),
            PLAYER_WIDTH,
            PLAYER_HEIGHT_STANDING,
        );
        let slab = [Aabb::new(
            Vec3f::new(0.5, 0.0, -1.0),
            Vec3f::new(1.5, 0.5, 1.0),
        )];
        let res_slab = move_with_auto_step(
            start,
            Vec3f::new(0.5, 0.0, 0.0),
            &slab,
            true,
            DEFAULT_STEP_HEIGHT,
        );
        assert!((res_slab.aabb.min.y - 0.5).abs() < 1e-5);
        assert!((res_slab.delta.x - 0.5).abs() < 1e-5);

        // A 0.6-high ledge is climbable in Java (0.6 step) but BLOCKED in Bedrock (0.5625 step)!
        let tall = [Aabb::new(
            Vec3f::new(0.5, 0.0, -1.0),
            Vec3f::new(1.5, 0.6, 1.0),
        )];
        let res_tall = move_with_auto_step(
            start,
            Vec3f::new(0.5, 0.0, 0.0),
            &tall,
            true,
            DEFAULT_STEP_HEIGHT,
        );
        assert!(res_tall.aabb.min.y.abs() < 1e-5);
        assert!(res_tall.horizontal_collision);
    }
}
