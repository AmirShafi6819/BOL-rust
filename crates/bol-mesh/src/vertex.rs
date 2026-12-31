//! Compact **12-byte (`3 x u32`)** packed chunk vertex format (`RES-006`).

/// Number of packed coordinate units per block (sub-block precision: 1/16).
pub const COORD_UNITS_PER_BLOCK: u16 = 16;
/// Maximum packed coordinate value (16 blocks expressed in 1/16 units).
pub const MAX_COORD_UNITS: u16 = 256;

/// Face normal identifiers (`0..=5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Face {
    /// `-Y` (bottom).
    Down = 0,
    /// `+Y` (top).
    Up = 1,
    /// `-Z` (north).
    North = 2,
    /// `+Z` (south).
    South = 3,
    /// `-X` (west).
    West = 4,
    /// `+X` (east).
    East = 5,
}

impl Face {
    /// All 6 cardinal block faces.
    pub const ALL: [Self; 6] = [
        Self::Down,
        Self::Up,
        Self::North,
        Self::South,
        Self::West,
        Self::East,
    ];

    /// Unit integer offset toward the neighbor block facing this side.
    #[must_use]
    pub const fn offset(self) -> [i32; 3] {
        match self {
            Self::Down => [0, -1, 0],
            Self::Up => [0, 1, 0],
            Self::North => [0, 0, -1],
            Self::South => [0, 0, 1],
            Self::West => [-1, 0, 0],
            Self::East => [1, 0, 0],
        }
    }

    /// The face pointing back toward this face's block (the matching face on
    /// the neighbor across it).
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Down => Self::Up,
            Self::Up => Self::Down,
            Self::North => Self::South,
            Self::South => Self::North,
            Self::West => Self::East,
            Self::East => Self::West,
        }
    }
}

/// Vertex flag bit: apply vertex biome RGB tint.
pub const FLAG_TINTED: u16 = 1 << 0;
/// Vertex flag bit: alpha-cutout pipeline.
pub const FLAG_CUTOUT: u16 = 1 << 1;
/// Vertex flag bit: translucent water/glass pipeline.
pub const FLAG_TRANSLUCENT: u16 = 1 << 2;

/// Packed 12-byte (`3 x u32`) chunk vertex safe for direct GPU upload.
///
/// Coordinates use **1/16-block units** (`0..=256`) so non-cube block models
/// (slabs, stairs, cross plants, doors, ...) can be expressed in the same
/// 12-byte layout as full cubes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(C)]
pub struct PackedChunkVertex {
    /// `x:9 | y:9 | z:9 | normal:3 | ao:2` (coordinates in 1/16-block units).
    pub word0: u32,
    /// `texture_layer_id:16 | flags:16`, where `flags` holds the three pass/tint
    /// bits in `0..=2`, `uv_corner` in `3..=4`, `block_light` in `5..=8`, and
    /// `sky_light` in `9..=12`.
    pub word1: u32,
    /// `r:8 | g:8 | b:8 | u_crop:4 | v_crop:4` (UV sub-rectangle modes for
    /// partial block faces; `0` = full tile).
    pub word2: u32,
}

impl PackedChunkVertex {
    /// Packs vertex attributes from **block-corner coordinates** (`0..=16`,
    /// clamped) into 12 bytes. Prefer [`Self::pack_units`] when emitting
    /// sub-block geometry.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub const fn pack(
        x: u8,
        y: u8,
        z: u8,
        face: Face,
        ao_level: u8,
        uv_corner: u8,
        block_light: u8,
        sky_light: u8,
        texture_layer_id: u16,
        flags: u16,
        tint_rgb: [u8; 3],
    ) -> Self {
        let cx = if x > 16 { 16 } else { x };
        let cy = if y > 16 { 16 } else { y };
        let cz = if z > 16 { 16 } else { z };
        Self::pack_units(
            cx as u16 * COORD_UNITS_PER_BLOCK,
            cy as u16 * COORD_UNITS_PER_BLOCK,
            cz as u16 * COORD_UNITS_PER_BLOCK,
            face,
            ao_level,
            uv_corner,
            block_light,
            sky_light,
            texture_layer_id,
            flags,
            tint_rgb,
        )
    }

    /// Packs vertex attributes with coordinates in **1/16-block units**
    /// (`0..=256`, clamped) and a full-tile UV rectangle.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub const fn pack_units(
        x: u16,
        y: u16,
        z: u16,
        face: Face,
        ao_level: u8,
        uv_corner: u8,
        block_light: u8,
        sky_light: u8,
        texture_layer_id: u16,
        flags: u16,
        tint_rgb: [u8; 3],
    ) -> Self {
        Self::pack_units_with_uv(
            x,
            y,
            z,
            face,
            ao_level,
            uv_corner,
            block_light,
            sky_light,
            texture_layer_id,
            flags,
            tint_rgb,
            0,
            0,
        )
    }

    /// Packs vertex attributes with coordinates in **1/16-block units**
    /// (`0..=256`, clamped) and explicit `u_crop`/`v_crop` UV sub-rectangle
    /// modes (`0` = full tile; see `uv_crop_for_axis`).
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub const fn pack_units_with_uv(
        x: u16,
        y: u16,
        z: u16,
        face: Face,
        ao_level: u8,
        uv_corner: u8,
        block_light: u8,
        sky_light: u8,
        texture_layer_id: u16,
        flags: u16,
        tint_rgb: [u8; 3],
        u_crop: u8,
        v_crop: u8,
    ) -> Self {
        let cx = if x > MAX_COORD_UNITS {
            MAX_COORD_UNITS
        } else {
            x
        };
        let cy = if y > MAX_COORD_UNITS {
            MAX_COORD_UNITS
        } else {
            y
        };
        let cz = if z > MAX_COORD_UNITS {
            MAX_COORD_UNITS
        } else {
            z
        };
        let word0 = (cx as u32)
            | ((cy as u32) << 9)
            | ((cz as u32) << 18)
            | ((face as u32 & 0x07) << 27)
            | ((ao_level as u32 & 0x03) << 30);
        let packed_flags = (flags & 0x0007)
            | ((uv_corner as u16 & 0x03) << 3)
            | ((block_light as u16 & 0x0F) << 5)
            | ((sky_light as u16 & 0x0F) << 9);
        let word1 = (texture_layer_id as u32) | ((packed_flags as u32) << 16);
        let word2 = (tint_rgb[0] as u32)
            | ((tint_rgb[1] as u32) << 8)
            | ((tint_rgb[2] as u32) << 16)
            | ((u_crop as u32 & 0x0F) << 24)
            | ((v_crop as u32 & 0x0F) << 28);
        Self {
            word0,
            word1,
            word2,
        }
    }

    /// Unpacks local `(x, y, z)` coordinates in 1/16-block units (`0..=256`).
    #[must_use]
    pub const fn pos_units(self) -> [u16; 3] {
        [
            (self.word0 & 0x1FF) as u16,
            ((self.word0 >> 9) & 0x1FF) as u16,
            ((self.word0 >> 18) & 0x1FF) as u16,
        ]
    }

    /// Unpacks local `(x, y, z)` in whole-block units (`0..=16`), truncating
    /// any sub-block fraction. Use [`Self::pos_units`] for model geometry.
    #[must_use]
    pub const fn pos(self) -> [u8; 3] {
        let units = self.pos_units();
        [
            (units[0] / COORD_UNITS_PER_BLOCK) as u8,
            (units[1] / COORD_UNITS_PER_BLOCK) as u8,
            (units[2] / COORD_UNITS_PER_BLOCK) as u8,
        ]
    }

    /// Unpacks the face normal this vertex belongs to.
    #[must_use]
    pub const fn face(self) -> Face {
        match (self.word0 >> 27) & 0x07 {
            0 => Face::Down,
            1 => Face::Up,
            2 => Face::North,
            3 => Face::South,
            4 => Face::West,
            _ => Face::East,
        }
    }

    /// Unpacks ambient occlusion level (`0..=3`).
    #[must_use]
    pub const fn ao(self) -> u8 {
        ((self.word0 >> 30) & 0x03) as u8
    }

    /// Unpacks the pass/tint flag bits (`FLAG_TINTED`, `FLAG_CUTOUT`,
    /// `FLAG_TRANSLUCENT`).
    #[must_use]
    pub const fn flags(self) -> u16 {
        ((self.word1 >> 16) & 0x0007) as u16
    }

    /// Unpacks the face-corner UV selector (`0..=3`).
    #[must_use]
    pub const fn uv_corner(self) -> u8 {
        (((self.word1 >> 16) >> 3) & 0x03) as u8
    }

    /// Unpacks `(block_light, sky_light)`.
    #[must_use]
    pub const fn light(self) -> (u8, u8) {
        let flags = (self.word1 >> 16) & 0xFFFF;
        (((flags >> 5) & 0x0F) as u8, ((flags >> 9) & 0x0F) as u8)
    }

    /// Unpacks texture layer ID.
    #[must_use]
    pub const fn texture_layer(self) -> u16 {
        (self.word1 & 0xFFFF) as u16
    }

    /// Unpacks RGB biome tint color.
    #[must_use]
    pub const fn tint_rgb(self) -> [u8; 3] {
        [
            (self.word2 & 0xFF) as u8,
            ((self.word2 >> 8) & 0xFF) as u8,
            ((self.word2 >> 16) & 0xFF) as u8,
        ]
    }

    /// Unpacks the horizontal UV crop mode (`0` = full tile).
    #[must_use]
    pub const fn u_crop(self) -> u8 {
        ((self.word2 >> 24) & 0x0F) as u8
    }

    /// Unpacks the vertical UV crop mode (`0` = full tile).
    #[must_use]
    pub const fn v_crop(self) -> u8 {
        ((self.word2 >> 28) & 0x0F) as u8
    }
}

/// Computes classic voxel ambient occlusion (`0` = darkest corner, `3` = unoccluded).
#[must_use]
pub const fn compute_vertex_ao(side1: bool, side2: bool, corner: bool) -> u8 {
    if side1 && side2 {
        0
    } else {
        3 - (side1 as u8 + side2 as u8 + corner as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_vertex_size_is_12_bytes_and_roundtrips() {
        assert_eq!(std::mem::size_of::<PackedChunkVertex>(), 12);
        let v = PackedChunkVertex::pack(
            16,
            9,
            3,
            Face::Up,
            2,
            3,
            12,
            15,
            512,
            FLAG_TINTED,
            [0x5B, 0x9A, 0x3D],
        );
        assert_eq!(v.pos(), [16, 9, 3]);
        assert_eq!(v.pos_units(), [256, 144, 48]);
        assert_eq!(v.face(), Face::Up);
        assert_eq!(v.ao(), 2);
        assert_eq!(v.uv_corner(), 3);
        assert_eq!(v.flags(), FLAG_TINTED);
        assert_eq!(v.light(), (12, 15));
        assert_eq!(v.texture_layer(), 512);
        assert_eq!(v.tint_rgb(), [0x5B, 0x9A, 0x3D]);
        assert_eq!((v.u_crop(), v.v_crop()), (0, 0));
        assert_eq!(compute_vertex_ao(true, true, false), 0);
        assert_eq!(compute_vertex_ao(false, true, false), 2);
        assert_eq!(compute_vertex_ao(false, false, false), 3);
    }

    #[test]
    fn pack_units_keeps_sub_block_precision_and_clamps() {
        let v = PackedChunkVertex::pack_units(
            8,
            24,
            248,
            Face::North,
            3,
            2,
            4,
            11,
            17,
            FLAG_CUTOUT | FLAG_TINTED,
            [1, 2, 3],
        );
        assert_eq!(v.pos_units(), [8, 24, 248]);
        assert_eq!(v.pos(), [0, 1, 15]);
        assert_eq!(v.face(), Face::North);
        assert_eq!(v.ao(), 3);
        assert_eq!(v.uv_corner(), 2);
        assert_eq!(v.flags(), FLAG_CUTOUT | FLAG_TINTED);
        assert_eq!(v.light(), (4, 11));
        assert_eq!(v.texture_layer(), 17);
        assert_eq!(v.tint_rgb(), [1, 2, 3]);

        let clamped =
            PackedChunkVertex::pack_units(999, 999, 999, Face::East, 0, 0, 0, 0, 0, 0, [0, 0, 0]);
        assert_eq!(clamped.pos_units(), [256, 256, 256]);
        assert_eq!(clamped.pos(), [16, 16, 16]);
    }

    #[test]
    fn pack_units_with_uv_roundtrips_crop_modes() {
        let v = PackedChunkVertex::pack_units_with_uv(
            0,
            0,
            0,
            Face::South,
            3,
            0,
            15,
            15,
            1,
            0,
            [9, 8, 7],
            2,
            4,
        );
        assert_eq!(v.u_crop(), 2);
        assert_eq!(v.v_crop(), 4);
        assert_eq!(v.tint_rgb(), [9, 8, 7]);
        assert_eq!(v.pos_units(), [0, 0, 0]);
    }

    #[test]
    fn face_opposite_pairs_are_symmetric() {
        for face in Face::ALL {
            assert_eq!(face.opposite().opposite(), face);
            assert_ne!(face.opposite(), face);
            assert_eq!(
                face.opposite().offset(),
                face.offset().map(|v| -v),
                "{face:?}"
            );
        }
        assert_eq!(Face::Down.opposite(), Face::Up);
        assert_eq!(Face::North.opposite(), Face::South);
        assert_eq!(Face::West.opposite(), Face::East);
    }
}
