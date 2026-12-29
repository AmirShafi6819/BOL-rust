//! World coordinates, dimensions, and entity identifier types.

/// Bedrock dimension identifier.
///
/// Overworld (`0`) is omitted from LevelDB chunk keys, while Nether (`1`) and
/// End (`2`) are encoded as an `i32 LE` between `chunk_z` and the key tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum DimensionId {
    /// Overworld (`0`). Y range `-64..=319` (`subchunk_y` `-4..=19`).
    Overworld = 0,
    /// Nether (`1`). Y range `0..=127` (`subchunk_y` `0..=7`).
    Nether = 1,
    /// The End (`2`). Y range `0..=255` (`subchunk_y` `0..=15`).
    End = 2,
}

impl DimensionId {
    /// Converts a raw `i32` dimension value into a typed [`DimensionId`].
    #[must_use]
    pub const fn from_i32(raw: i32) -> Option<Self> {
        match raw {
            0 => Some(Self::Overworld),
            1 => Some(Self::Nether),
            2 => Some(Self::End),
            _ => None,
        }
    }

    /// Returns the raw integer ID (`0`, `1`, or `2`).
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        self as i32
    }

    /// Returns the minimum valid block Y coordinate in this dimension.
    #[must_use]
    pub const fn min_y(self) -> i32 {
        match self {
            Self::Overworld => -64,
            Self::Nether | Self::End => 0,
        }
    }

    /// Returns the exclusive maximum block Y coordinate in this dimension.
    #[must_use]
    pub const fn max_y_exclusive(self) -> i32 {
        match self {
            Self::Overworld => 320,
            Self::Nether => 128,
            Self::End => 256,
        }
    }
}

/// Integer world block coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BlockPos {
    /// X coordinate (east/west).
    pub x: i32,
    /// Y coordinate (vertical).
    pub y: i32,
    /// Z coordinate (south/north).
    pub z: i32,
}

impl BlockPos {
    /// Creates a new block coordinate.
    #[must_use]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Returns the chunk coordinate containing this block using Euclidean floor division.
    #[must_use]
    pub const fn chunk_pos(self) -> ChunkPos {
        ChunkPos {
            x: self.x.div_euclid(16),
            z: self.z.div_euclid(16),
        }
    }

    /// Returns the subchunk coordinate containing this block.
    #[must_use]
    pub const fn subchunk_pos(self) -> SubChunkPos {
        SubChunkPos {
            x: self.x.div_euclid(16),
            y: self.y.div_euclid(16),
            z: self.z.div_euclid(16),
        }
    }

    /// Returns local `(x, y, z)` offsets within the containing `16x16x16` subchunk (`0..16`).
    #[must_use]
    pub const fn subchunk_local(self) -> (u8, u8, u8) {
        (
            self.x.rem_euclid(16) as u8,
            self.y.rem_euclid(16) as u8,
            self.z.rem_euclid(16) as u8,
        )
    }
}

/// Integer chunk column coordinate (`16x16` horizontal blocks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ChunkPos {
    /// Chunk X index.
    pub x: i32,
    /// Chunk Z index.
    pub z: i32,
}

impl ChunkPos {
    /// Creates a new chunk coordinate.
    #[must_use]
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }
}

/// Integer subchunk coordinate (`16x16x16` blocks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SubChunkPos {
    /// Chunk X index.
    pub x: i32,
    /// Subchunk Y section index (Overworld: `-4..=19`).
    pub y: i32,
    /// Chunk Z index.
    pub z: i32,
}

impl SubChunkPos {
    /// Creates a new subchunk coordinate.
    #[must_use]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }
}

/// Persistent world-unique actor identifier (`ZigZag varint64` on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActorUniqueId(pub i64);

/// Ephemeral session-scoped actor identifier (`varuint64` on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActorRuntimeId(pub u64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_block_coordinates_floor_divide() {
        let pos = BlockPos::new(-1, -64, -17);
        assert_eq!(pos.chunk_pos(), ChunkPos::new(-1, -2));
        assert_eq!(pos.subchunk_pos(), SubChunkPos::new(-1, -4, -2));
        assert_eq!(pos.subchunk_local(), (15, 0, 15));
    }

    #[test]
    fn dimension_bounds_match_modern_bedrock() {
        assert_eq!(DimensionId::from_i32(0), Some(DimensionId::Overworld));
        assert_eq!(DimensionId::from_i32(1), Some(DimensionId::Nether));
        assert_eq!(DimensionId::from_i32(2), Some(DimensionId::End));
        assert_eq!(DimensionId::from_i32(99), None);
        assert_eq!(DimensionId::Overworld.min_y(), -64);
        assert_eq!(DimensionId::Overworld.max_y_exclusive(), 320);
    }
}
