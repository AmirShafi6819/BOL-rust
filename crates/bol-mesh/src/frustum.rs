//! Frustum AABB visibility culling helper for `16x16x16` subchunks.

/// Edge length of one subchunk in world units (`16`), matching
/// `bol_mesh::mesher`'s `0..16` local coordinate range.
pub const SUBCHUNK_EDGE: f32 = 16.0;

/// Plane in Hesse normal form `dot(normal, p) + d >= 0` (inward-facing normal).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plane {
    /// Plane normal `(nx, ny, nz)`.
    pub normal: [f32; 3],
    /// Signed offset `d`.
    pub d: f32,
}

impl Plane {
    /// Builds a plane from the coefficient row `[a, b, c, d]` of
    /// `a*x + b*y + c*z + d >= 0` (inward-facing), normalized by the length
    /// of the normal `(a, b, c)` when that length is finite and non-zero
    /// (degenerate rows are left as-is rather than divided by zero).
    #[must_use]
    pub fn from_row(row: [f32; 4]) -> Self {
        let [a, b, c, d] = row;
        let len_sq = a * a + b * b + c * c;
        if len_sq <= 0.0 || !len_sq.is_finite() {
            // Degenerate normal (zero/NaN): leave unnormalized; a zero normal
            // plane reduces to `d >= 0`, a constant, which callers see as
            // either always-pass or always-fail consistently.
            return Self { normal: [a, b, c], d };
        }
        let inv = 1.0 / len_sq.sqrt();
        Self {
            normal: [a * inv, b * inv, c * inv],
            d: d * inv,
        }
    }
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
    /// World-space AABB of a `16x16x16` subchunk whose minimum corner sits at
    /// `origin`: covers `[origin, origin + 16]` per axis, matching
    /// [`SUBCHUNK_EDGE`] and the mesher's local `0..=16` packed-vertex range.
    #[must_use]
    pub const fn for_subchunk(origin: [f32; 3]) -> Self {
        Self {
            min: origin,
            max: [
                origin[0] + SUBCHUNK_EDGE,
                origin[1] + SUBCHUNK_EDGE,
                origin[2] + SUBCHUNK_EDGE,
            ],
        }
    }
}

/// Six-plane camera view frustum.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frustum {
    /// `[left, right, bottom, top, near, far]` inward-facing planes.
    pub planes: [Plane; 6],
}

impl Frustum {
    /// Extracts the six inward-facing view frustum planes from a clip-space
    /// transform matrix (Gribb-Hartmann plane extraction).
    ///
    /// `view_proj` must be the `projection * view` matrix in **column-major**
    /// `m[column][row]` layout -- exactly what `glam::Mat4::to_cols_array_2d()`
    /// produces and what the renderer uploads to the shader uniform. The
    /// projection must target wgpu's `0..=1` depth range (winding convention
    /// of `glam::Mat4::perspective_rh`, camera looking down `-Z`), so:
    ///
    /// - `left/right/bottom/top` = `row3 ± row0/row1` (`x_c >= -w`, etc.);
    /// - `near` = `row2` (`z_c >= 0`, the wgpu `0..=1` near plane -- not the
    ///   OpenGL `z_c >= -w` form);
    /// - `far` = `row3 - row2` (`z_c <= w`).
    ///
    /// Points behind the camera fail the near plane (`z_c` is negative there),
    /// so they are culled without a separate `w < 0` check.
    #[must_use]
    pub fn from_view_proj(view_proj: [[f32; 4]; 4]) -> Self {
        // row_i(j) = view_proj[j][i]: the i-th row of the column-major matrix.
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
        let add = |a: [f32; 4], b: [f32; 4], sign: f32| -> [f32; 4] {
            [
                a[0] + sign * b[0],
                a[1] + sign * b[1],
                a[2] + sign * b[2],
                a[3] + sign * b[3],
            ]
        };
        Self {
            planes: [
                Plane::from_row(add(r3, r0, 1.0)),
                Plane::from_row(add(r3, r0, -1.0)),
                Plane::from_row(add(r3, r1, 1.0)),
                Plane::from_row(add(r3, r1, -1.0)),
                Plane::from_row(r2),
                Plane::from_row(add(r3, r2, -1.0)),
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

    /// Returns `true` if `point` is inside or on the frustum (a point is a
    /// degenerate AABB, so this is [`Frustum::intersects_aabb`] with
    /// `min == max == point`).
    #[must_use]
    pub fn contains_point(&self, point: [f32; 3]) -> bool {
        self.intersects_aabb(Aabb3f {
            min: point,
            max: point,
        })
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

    /// Column-major 4x4 multiply (`a * b`, `m[column][row]`), matching the
    /// `glam::Mat4::to_cols_array_2d()` layout `from_view_proj` expects.
    fn mul(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
        let mut out = [[0.0f32; 4]; 4];
        for col in 0..4 {
            for row in 0..4 {
                out[col][row] = (0..4)
                    .map(|k| a[k][row] * b[col][k])
                    .sum();
            }
        }
        out
    }

    /// Hand-built `glam::Mat4::perspective_rh`-shaped projection: right-handed,
    /// camera looking down `-Z`, wgpu `0..=1` depth range. Column-major.
    fn perspective_rh(fovy: f32, aspect: f32, znear: f32, zfar: f32) -> [[f32; 4]; 4] {
        let y_scale = 1.0 / (fovy * 0.5).tan();
        let x_scale = y_scale / aspect;
        let m22 = zfar / (znear - zfar);
        let m23 = (zfar * znear) / (znear - zfar);
        [
            [x_scale, 0.0, 0.0, 0.0],
            [0.0, y_scale, 0.0, 0.0],
            [0.0, 0.0, m22, -1.0],
            [0.0, 0.0, m23, 0.0],
        ]
    }

    /// View matrix translating the world by `-eye` (camera at `eye` looking
    /// down `-Z`, no rotation): `v' = v - eye`, column-major.
    fn translate_view(eye: [f32; 3]) -> [[f32; 4]; 4] {
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [-eye[0], -eye[1], -eye[2], 1.0],
        ]
    }

    /// Applies `view_proj` (column-major) to a world point, returning the
    /// clip-space `(x_c, y_c, z_c, w)`.
    fn clip(view_proj: [[f32; 4]; 4], p: [f32; 3]) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        for col in 0..4 {
            out[col] = view_proj[col][0] * p[0]
                + view_proj[col][1] * p[1]
                + view_proj[col][2] * p[2]
                + view_proj[col][3];
        }
        out
    }

    /// True when the clip point is inside wgpu's clip volume
    /// (`|x| <= w, |y| <= w, 0 <= z <= w`); points with `w <= 0` are outside.
    fn clip_visible(c: [f32; 4]) -> bool {
        let [x, y, z, w] = c;
        w > 0.0 && x.abs() <= w && y.abs() <= w && z >= 0.0 && z <= w
    }

    #[test]
    fn identity_matrix_gives_a_unit_clip_box() {
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let f = Frustum::from_view_proj(identity);
        // Inside the unit box [-1,1]^2 x [0,1].
        assert!(f.contains_point([0.0, 0.0, 0.5]));
        assert!(f.contains_point([1.0, 1.0, 1.0]));
        assert!(!f.contains_point([1.1, 0.0, 0.5]));
        assert!(!f.contains_point([0.0, -1.1, 0.5]));
        assert!(!f.contains_point([0.0, 0.0, -0.1]));
        assert!(!f.contains_point([0.0, 0.0, 1.1]));
    }

    #[test]
    fn extracted_planes_match_clip_visibility_for_a_real_view_proj() {
        let fovy = 70.0f32.to_radians();
        let aspect = 4.0 / 3.0;
        let znear = 0.1;
        let zfar = 100.0;
        let eye = [8.0, 13.5, 24.0];
        let view_proj = mul(perspective_rh(fovy, aspect, znear, zfar), translate_view(eye));
        let frustum = Frustum::from_view_proj(view_proj);

        // Deterministic pseudo-random point sweep (LCG) across the volume
        // around the camera: frustum containment must agree exactly with
        // clip-volume visibility for every sample (both directions, so a
        // mis-oriented plane cannot pass by luck).
        let mut seed = 0x2F6E2B1u32;
        let mut checked = 0usize;
        for _ in 0..4000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = (seed >> 8) as f32 / ((1u32 << 24) as f32);
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let y = (seed >> 8) as f32 / ((1u32 << 24) as f32);
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let z = (seed >> 8) as f32 / ((1u32 << 24) as f32);
            // Spread points over a generous volume around/behind the camera.
            let p = [
                eye[0] + (x - 0.5) * 200.0,
                eye[1] + (y - 0.5) * 200.0,
                eye[2] + (z - 0.5) * 200.0,
            ];
            let expected = clip_visible(clip(view_proj, p));
            let actual = frustum.contains_point(p);
            assert_eq!(
                actual,
                expected,
                "frustum/clip disagreement at {p:?} (clip {c:?})",
                c = clip(view_proj, p)
            );
            checked += 1;
        }
        // The sweep must exercise both outcomes, not just one side.
        let mut inside = 0usize;
        let mut outside = 0usize;
        seed = 0x2F6E2B1u32;
        for _ in 0..4000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = (seed >> 8) as f32 / ((1u32 << 24) as f32);
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let y = (seed >> 8) as f32 / ((1u32 << 24) as f32);
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let z = (seed >> 8) as f32 / ((1u32 << 24) as f32);
            let p = [
                eye[0] + (x - 0.5) * 200.0,
                eye[1] + (y - 0.5) * 200.0,
                eye[2] + (z - 0.5) * 200.0,
            ];
            if frustum.contains_point(p) {
                inside += 1;
            } else {
                outside += 1;
            }
        }
        assert!(checked == 4000 && inside > 50 && outside > 50);
    }

    #[test]
    fn subchunk_boxes_are_visible_in_front_and_culled_behind_and_outside() {
        let fovy = 70.0f32.to_radians();
        let eye = [8.0, 13.5, 24.0];
        let view_proj = mul(
            perspective_rh(fovy, 4.0 / 3.0, 0.1, 100.0),
            translate_view(eye),
        );
        let frustum = Frustum::from_view_proj(view_proj);

        // The subchunk in front of the camera (center chunk of the demo grid)
        // intersects; the one behind the camera and the ones far off to the
        // sides (beyond the horizontal FOV at that distance) do not.
        let in_front = Aabb3f::for_subchunk([0.0, 0.0, 0.0]);
        assert!(frustum.intersects_aabb(in_front));
        // Directly behind the camera (camera looks down -Z from z = 24).
        let behind = Aabb3f::for_subchunk([0.0, 0.0, 32.0]);
        assert!(!frustum.intersects_aabb(behind));
        // Far to the side beyond the frustum edge (110 units right).
        let far_side = Aabb3f::for_subchunk([112.0, 0.0, 16.0]);
        assert!(!frustum.intersects_aabb(far_side));
        // Far away beyond zfar: 16-unit box starting 100 units in front
        // starts right at the far plane; one starting beyond it must cull.
        let beyond_far = Aabb3f::for_subchunk([0.0, 0.0, -140.0]);
        assert!(!frustum.intersects_aabb(beyond_far));
    }

    #[test]
    fn aabb_for_subchunk_covers_origin_to_origin_plus_16() {
        let aabb = Aabb3f::for_subchunk([16.0, -16.0, 0.0]);
        assert_eq!(aabb.min, [16.0, -16.0, 0.0]);
        assert_eq!(aabb.max, [32.0, 0.0, SUBCHUNK_EDGE]);
        // Origin corner is inside, one step beyond the far corner is not.
        let frustum_like_box = Frustum {
            planes: [
                Plane::from_row([1.0, 0.0, 0.0, 0.0]),
                Plane::from_row([-1.0, 0.0, 0.0, 32.0]),
                Plane::from_row([0.0, 1.0, 0.0, 16.0]),
                Plane::from_row([0.0, -1.0, 0.0, 0.0]),
                Plane::from_row([0.0, 0.0, 1.0, 0.0]),
                Plane::from_row([0.0, 0.0, -1.0, 0.0]),
            ],
        };
        assert!(frustum_like_box.contains_point([16.0, -16.0, 0.0]));
        assert!(!frustum_like_box.contains_point([32.1, -15.0, 1.0]));
        // SUBCHUNK_EDGE is the mesher's 0..=16 local coordinate range.
        assert_eq!(SUBCHUNK_EDGE, 16.0);
    }

    #[test]
    fn extracted_planes_are_normalized() {
        let fovy = 70.0f32.to_radians();
        let view_proj = mul(
            perspective_rh(fovy, 4.0 / 3.0, 0.1, 100.0),
            translate_view([8.0, 13.5, 24.0]),
        );
        let frustum = Frustum::from_view_proj(view_proj);
        for plane in frustum.planes {
            let len = (plane.normal[0] * plane.normal[0]
                + plane.normal[1] * plane.normal[1]
                + plane.normal[2] * plane.normal[2])
            .sqrt();
            assert!(
                (len - 1.0).abs() < 1e-5,
                "plane normal must be unit length, got {len}"
            );
        }
    }
}
