//! Compact **12-byte (`3 x u32`)** packed chunk vertex format (`RES-006`).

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(C)]
pub struct PackedChunkVertex {
    /// `x:5 | y:5 | z:5 | normal:3 | ao:2 | uv:2 | block_light:4 | sky_light:4`
    pub word0: u32,
    /// `texture_layer_id:16 | flags:16`
    pub word1: u32,
    /// `r:8 | g:8 | b:8 | spare:8`
    pub word2: u32,
}

impl PackedChunkVertex {
    /// Packs vertex attributes into 12 bytes (coordinates clamped to `0..=16`).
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
        let word0 = (cx as u32)
            | ((cy as u32) << 5)
            | ((cz as u32) << 10)
            | ((face as u32 & 0x07) << 15)
            | ((ao_level as u32 & 0x03) << 18)
            | ((uv_corner as u32 & 0x03) << 20)
            | ((block_light as u32 & 0x0F) << 22)
            | ((sky_light as u32 & 0x0F) << 26);
        let word1 = (texture_layer_id as u32) | ((flags as u32) << 16);
        let word2 =
            (tint_rgb[0] as u32) | ((tint_rgb[1] as u32) << 8) | ((tint_rgb[2] as u32) << 16);
        Self {
            word0,
            word1,
            word2,
        }
    }

    /// Unpacks local `(x, y, z)` coordinates (`0..=16`).
    #[must_use]
    pub const fn pos(self) -> [u8; 3] {
        [
            (self.word0 & 0x1F) as u8,
            ((self.word0 >> 5) & 0x1F) as u8,
            ((self.word0 >> 10) & 0x1F) as u8,
        ]
    }

    /// Unpacks the face normal this vertex belongs to.
    #[must_use]
    pub const fn face(self) -> Face {
        match (self.word0 >> 15) & 0x07 {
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
        ((self.word0 >> 18) & 0x03) as u8
    }

    /// Unpacks `(block_light, sky_light)`.
    #[must_use]
    pub const fn light(self) -> (u8, u8) {
        (
            ((self.word0 >> 22) & 0x0F) as u8,
            ((self.word0 >> 26) & 0x0F) as u8,
        )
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
        assert_eq!(v.face(), Face::Up);
        assert_eq!(v.ao(), 2);
        assert_eq!(v.light(), (12, 15));
        assert_eq!(v.texture_layer(), 512);
        assert_eq!(v.tint_rgb(), [0x5B, 0x9A, 0x3D]);
        assert_eq!(compute_vertex_ao(true, true, false), 0);
        assert_eq!(compute_vertex_ao(false, true, false), 2);
        assert_eq!(compute_vertex_ao(false, false, false), 3);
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
