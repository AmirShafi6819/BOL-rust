//! Validate borrowed trees before writing any prefix or cloning a payload.
use super::{
    CodecError, DEFAULT_MAX_ARRAY_LEN, DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES,
    DEFAULT_MAX_STRING_LEN, NbtError, Result, Tag,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Budget {
    nodes: usize,
    largest_array: usize,
    // Exact for Disk LE. Network LE shares structural checks only.
    pub(super) disk_bytes: usize,
}

impl Budget {
    fn add(&mut self, size: usize) {
        self.disk_bytes = self.disk_bytes.saturating_add(size);
    }

    pub(super) fn node(&mut self) -> Result<()> {
        self.nodes += 1;
        if self.nodes > DEFAULT_MAX_NODES {
            return Err(NbtError::TooManyNodes(DEFAULT_MAX_NODES));
        }
        Ok(())
    }

    pub(super) fn string(&mut self, len: usize) -> Result<()> {
        if len > DEFAULT_MAX_STRING_LEN {
            return Err(CodecError::LengthLimitExceeded {
                actual: len,
                limit: DEFAULT_MAX_STRING_LEN,
            }
            .into());
        }
        self.add(2 + len);
        Ok(())
    }

    fn array(&mut self, len: usize, width: usize) {
        self.largest_array = self.largest_array.max(len);
        self.add(4);
        self.add(len.saturating_mul(width));
    }

    // Give a storage record's total byte limit precedence over a per-array
    // error. Both are checked before allocating or writing the record.
    pub(super) fn check_arrays(&self) -> Result<()> {
        if self.largest_array > DEFAULT_MAX_ARRAY_LEN {
            return Err(NbtError::InvalidLength(self.largest_array as i64));
        }
        Ok(())
    }

    fn descend(depth: usize) -> Result<usize> {
        depth
            .checked_sub(1)
            .ok_or(NbtError::MaxDepthExceeded(DEFAULT_MAX_DEPTH))
    }

    pub(super) fn compound(&mut self, map: &BTreeMap<String, Tag>, depth: usize) -> Result<()> {
        self.node()?;
        let child_depth = Self::descend(depth)?;
        for (key, value) in map {
            self.add(1);
            self.string(key.len())?;
            self.tag(value, child_depth)?;
        }
        self.add(1); // TAG_End
        Ok(())
    }

    pub(super) fn tag(&mut self, tag: &Tag, depth: usize) -> Result<()> {
        if !matches!(tag, Tag::Compound(_)) {
            self.node()?;
        }
        match tag {
            Tag::Byte(_) => self.add(1),
            Tag::Short(_) => self.add(2),
            Tag::Int(_) | Tag::Float(_) => self.add(4),
            Tag::Long(_) | Tag::Double(_) => self.add(8),
            Tag::ByteArray(values) => self.array(values.len(), 1),
            Tag::IntArray(values) => self.array(values.len(), 4),
            Tag::LongArray(values) => self.array(values.len(), 8),
            Tag::String(s) => self.string(s.len())?,
            Tag::RawString(bytes) => self.string(bytes.len())?,
            Tag::List(items) => {
                let child_depth = Self::descend(depth)?;
                self.add(5); // element type + i32 count
                if items.len() > DEFAULT_MAX_ARRAY_LEN {
                    return Err(NbtError::InvalidLength(items.len() as i64));
                }
                if items.len() > DEFAULT_MAX_NODES - self.nodes {
                    return Err(NbtError::TooManyNodes(DEFAULT_MAX_NODES));
                }
                let expected = items.first().map_or(0, Tag::id);
                for (index, item) in items.iter().enumerate() {
                    if item.id() != expected {
                        return Err(NbtError::MixedList {
                            index,
                            expected,
                            actual: item.id(),
                        });
                    }
                    self.tag(item, child_depth)?;
                }
            }
            Tag::Compound(map) => self.compound(map, depth)?,
        }
        Ok(())
    }
}
