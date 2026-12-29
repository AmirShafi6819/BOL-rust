//! Frustum AABB visibility culling helper for `16x16x16` subchunks.

/// Plane in Hesse normal form `dot(normal, p) + d >= 0` (inward-facing normal).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plane {
    /// Plane normal `(nx, ny, nz)`.
    pub normal: [f32; 3],
    /// Signed offset `d`.
    pub d: f32,
}

/// 3D axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb3f {
    /// Minimum corner.
    pub min: [f32; 3],
    /// Maximum corner.
    pub max: [f32; 3],
}

/// Six-plane camera view frustum.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frustum {
    /// `[left, right, bottom, top, near, far]` inward-facing planes.
    pub planes: [Plane; 6],
}

impl Frustum {
    /// Returns `true` if `aabb` intersects or lies completely inside the frustum.
    #[must_use]
    pub fn intersects_aabb(&self, aabb: Aabb3f) -> bool {
        for plane in self.planes {
            let px = if plane.normal[0] >= 0.0 {
                aabb.max[0]
            } else {
                aabb.min[0]
            };
            let py = if plane.normal[1] >= 0.0 {
                aabb.max[1]
            } else {
                aabb.min[1]
            };
            let pz = if plane.normal[2] >= 0.0 {
                aabb.max[2]
            } else {
                aabb.min[2]
            };
            let dist = plane.normal[0] * px + plane.normal[1] * py + plane.normal[2] * pz + plane.d;
            if dist < 0.0 {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frustum_culls_behind_near_plane() {
        let f = Frustum {
            planes: [
                Plane {
                    normal: [1.0, 0.0, 0.0],
                    d: 10.0,
                },
                Plane {
                    normal: [-1.0, 0.0, 0.0],
                    d: 10.0,
                },
                Plane {
                    normal: [0.0, 1.0, 0.0],
                    d: 10.0,
                },
                Plane {
                    normal: [0.0, -1.0, 0.0],
                    d: 10.0,
                },
                Plane {
                    normal: [0.0, 0.0, 1.0],
                    d: 0.0,
                },
                Plane {
                    normal: [0.0, 0.0, -1.0],
                    d: 100.0,
                },
            ],
        };
        assert!(f.intersects_aabb(Aabb3f {
            min: [-1.0, -1.0, 5.0],
            max: [1.0, 1.0, 10.0]
        }));
        assert!(!f.intersects_aabb(Aabb3f {
            min: [-1.0, -1.0, -20.0],
            max: [1.0, 1.0, -1.0]
        }));
    }
}
