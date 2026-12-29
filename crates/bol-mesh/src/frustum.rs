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

impl Aabb3f {
    /// Creates an axis-aligned box from its minimum and maximum corners.
    #[must_use]
    pub const fn new(min: [f32; 3], max: [f32; 3]) -> Self {
        Self { min, max }
    }

    /// Bounding box for one `16x16x16` subchunk whose local `(0,0,0)` corner
    /// sits at `origin` in world space (`[origin, origin + 16]` on every axis).
    #[must_use]
    pub const fn for_subchunk(origin: [f32; 3]) -> Self {
        Self {
            min: origin,
            max: [origin[0] + 16.0, origin[1] + 16.0, origin[2] + 16.0],
        }
    }
}

/// Six-plane camera view frustum.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frustum {
    /// `[left, right, bottom, top, near, far]` inward-facing planes.
    pub planes: [Plane; 6],
}

/// Normalizes a plane `(a, b, c, d)` in place. Degenerate planes (zero normal)
/// are replaced with `(0, 0, 0, 1)`, which evaluates to `+1 >= 0` for every
/// point and therefore never culls geometry.
fn normalize_plane(coeffs: [f32; 4]) -> Plane {
    let len = (coeffs[0] * coeffs[0] + coeffs[1] * coeffs[1] + coeffs[2] * coeffs[2]).sqrt();
    if !len.is_finite() || len <= 1e-12 {
        return Plane {
            normal: [0.0, 0.0, 0.0],
            d: 1.0,
        };
    }
    Plane {
        normal: [coeffs[0] / len, coeffs[1] / len, coeffs[2] / len],
        d: coeffs[3] / len,
    }
}

impl Frustum {
    /// Extracts the six inward-facing planes (`[left, right, bottom, top,
    /// near, far]`) from a combined `view_projection` matrix using the
    /// Gribb-Hartmann method.
    ///
    /// `view_proj` is **column-major** (`view_proj[column][row]`), matching
    /// `glam::Mat4::to_cols_array_2d()` and the WGSL `mat4x4<f32>` uniform
    /// layout. Clip-space conventions are `wgpu`'s: `x`/`y` in `-w..=w` and
    /// depth `z` in `0..=w` (so the near plane is the matrix row 2, not
    /// `row3 + row2` as in OpenGL's `-w..=w` depth range). Planes are
    /// normalized so `Plane::d` is a signed world-space distance; degenerate
    /// matrices yield non-culling planes rather than culling everything.
    #[must_use]
    pub fn from_view_proj(view_proj: [[f32; 4]; 4]) -> Self {
        // Row `i` of the column-major matrix, as `[x, y, z, w]` coefficients.
        let row = |i: usize| -> [f32; 4] {
            [
                view_proj[0][i],
                view_proj[1][i],
                view_proj[2][i],
                view_proj[3][i],
            ]
        };
        let r0 = row(0);
        let r1 = row(1);
        let r2 = row(2);
        let r3 = row(3);
        let add = |a: [f32; 4], b: [f32; 4]| [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]];
        let sub = |a: [f32; 4], b: [f32; 4]| [a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]];

        Self {
            planes: [
                normalize_plane(add(r3, r0)), // left: x >= -w
                normalize_plane(sub(r3, r0)), // right: x <= w
                normalize_plane(add(r3, r1)), // bottom: y >= -w
                normalize_plane(sub(r3, r1)), // top: y <= w
                normalize_plane(r2),          // near (wgpu 0..=1 depth): z >= 0
                normalize_plane(sub(r3, r2)), // far: z <= w
            ],
        }
    }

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

    /// Column-major wgpu perspective matrix: 90-degree vertical FOV, aspect 1,
    /// looking down `-Z` from the origin, near `0.1`, far `100.0`.
    fn test_perspective() -> [[f32; 4]; 4] {
        let near = 0.1f32;
        let far = 100.0f32;
        let z_scale = far / (near - far);
        let mut m = [[0.0f32; 4]; 4];
        m[0][0] = 1.0;
        m[1][1] = 1.0;
        m[2][2] = z_scale;
        m[2][3] = -1.0;
        m[3][2] = near * far / (near - far);
        m
    }

    #[test]
    fn from_view_proj_keeps_in_frustum_and_culls_outside_boxes() {
        let f = Frustum::from_view_proj(test_perspective());

        // Directly in front of the camera, inside the 90-degree frustum.
        assert!(f.intersects_aabb(Aabb3f::new([-1.0, -1.0, -5.0], [1.0, 1.0, -4.0])));
        // Completely behind the camera.
        assert!(!f.intersects_aabb(Aabb3f::new([-1.0, -1.0, 1.0], [1.0, 1.0, 5.0])));
        // Beyond the far plane.
        assert!(!f.intersects_aabb(Aabb3f::new([-1.0, -1.0, -200.0], [1.0, 1.0, -150.0])));
        // Between the camera and the near plane.
        assert!(!f.intersects_aabb(Aabb3f::new([-0.01, -0.01, -0.05], [0.01, 0.01, -0.02])));
        // Off to the right beyond the 90-degree horizontal FOV at z = -5.
        assert!(!f.intersects_aabb(Aabb3f::new([8.0, -1.0, -5.0], [10.0, 1.0, -4.0])));
        // Straddling the right frustum edge (x = 5 at z = -5) intersects.
        assert!(f.intersects_aabb(Aabb3f::new([4.0, -1.0, -5.0], [6.0, 1.0, -4.0])));
    }

    #[test]
    fn from_view_proj_handles_degenerate_matrix_without_culling_everything() {
        let f = Frustum::from_view_proj([[0.0; 4]; 4]);
        assert!(f.intersects_aabb(Aabb3f::new([-1.0, -1.0, -1.0], [1.0, 1.0, 1.0])));
    }

    #[test]
    fn subchunk_aabb_starts_at_origin_and_spans_sixteen_blocks() {
        let aabb = Aabb3f::for_subchunk([16.0, 32.0, -16.0]);
        assert_eq!(aabb.min, [16.0, 32.0, -16.0]);
        assert_eq!(aabb.max, [32.0, 48.0, 0.0]);
    }
}
