//! Bounds-checked zero-copy byte reader for untrusted Bedrock wire buffers.

use crate::error::{CodecError, Result};

/// Cursor over an immutable byte slice with strict bounds and limit checks.
#[derive(Debug, Clone)]
pub struct ByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    /// Creates a new reader starting at offset `0`.
    #[must_use]
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Returns the current byte offset.
    #[must_use]
    pub const fn position(&self) -> usize {
        self.pos
    }

    /// Returns the number of unread bytes remaining.
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    /// Returns `true` if no unread bytes remain.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// Returns the remaining unread slice without advancing.
    #[must_use]
    pub fn rest(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }

    /// Skips `n` unread bytes (for framing formats where a sub-decoder
    /// consumed a variable-length prefix of [`Self::rest`]).
    ///
    /// # Errors
    ///
    /// [`CodecError::UnexpectedEof`] when `n` exceeds the unread bytes.
    pub fn advance(&mut self, n: usize) -> Result<()> {
        let remaining = self.remaining();
        if n > remaining {
            return Err(CodecError::UnexpectedEof {
                needed: n,
                remaining,
            });
        }
        self.pos += n;
        Ok(())
    }

    /// Reads an exact slice of `len` bytes without copying.
    pub fn read_slice(&mut self, len: usize) -> Result<&'a [u8]> {
        let remaining = self.remaining();
        if len > remaining {
            return Err(CodecError::UnexpectedEof {
                needed: len,
                remaining,
            });
        }
        let end = self.pos + len;
        let out = &self.data[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    /// Reads a fixed-size byte array.
    pub fn read_array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let slice = self.read_slice(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    /// Reads a single byte.
    pub fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_array::<1>()?[0])
    }

    /// Reads a signed byte.
    pub fn read_i8(&mut self) -> Result<i8> {
        Ok(self.read_u8()? as i8)
    }

    /// Reads a boolean byte (`!= 0`).
    pub fn read_bool(&mut self) -> Result<bool> {
        Ok(self.read_u8()? != 0)
    }

    /// Reads a little-endian `u16`.
    pub fn read_u16_le(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    /// Reads a big-endian `u16`.
    pub fn read_u16_be(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.read_array::<2>()?))
    }

    /// Reads a little-endian `i16`.
    pub fn read_i16_le(&mut self) -> Result<i16> {
        Ok(i16::from_le_bytes(self.read_array::<2>()?))
    }

    /// Reads a little-endian 24-bit unsigned integer (`u24 LE`, used by RakNet).
    pub fn read_u24_le(&mut self) -> Result<u32> {
        let b = self.read_array::<3>()?;
        Ok(u32::from(b[0]) | (u32::from(b[1]) << 8) | (u32::from(b[2]) << 16))
    }

    /// Reads a little-endian `u32`.
    pub fn read_u32_le(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    /// Reads a big-endian `u32`.
    pub fn read_u32_be(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.read_array::<4>()?))
    }

    /// Reads a little-endian `i32`.
    pub fn read_i32_le(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.read_array::<4>()?))
    }

    /// Reads a big-endian `i32`.
    pub fn read_i32_be(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.read_array::<4>()?))
    }

    /// Reads a little-endian `u64`.
    pub fn read_u64_le(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    /// Reads a big-endian `u64`.
    pub fn read_u64_be(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.read_array::<8>()?))
    }

    /// Reads a little-endian `i64`.
    pub fn read_i64_le(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.read_array::<8>()?))
    }

    /// Reads a little-endian `f32`.
    pub fn read_f32_le(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.read_array::<4>()?))
    }

    /// Reads a little-endian `f64`.
    pub fn read_f64_le(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.read_array::<8>()?))
    }

    /// Reads an unsigned LEB128 `VarUInt32` (at most 5 bytes; rejects overflow bits in byte 5).
    pub fn read_var_u32(&mut self) -> Result<u32> {
        let mut value = 0u32;
        let mut shift = 0u32;
        for i in 0..5 {
            let byte = self.read_u8()?;
            if i == 4 && (byte & 0xF0) != 0 {
                return Err(CodecError::VarIntTooLong);
            }
            value |= u32::from(byte & 0x7F) << shift;
            if (byte & 0x80) == 0 {
                return Ok(value);
            }
            shift += 7;
        }
        Err(CodecError::VarIntTooLong)
    }

    /// Reads a ZigZag-encoded signed `VarInt32`.
    pub fn read_var_i32(&mut self) -> Result<i32> {
        let raw = self.read_var_u32()?;
        Ok(((raw >> 1) as i32) ^ -((raw & 1) as i32))
    }

    /// Reads an unsigned LEB128 `VarUInt64` (at most 10 bytes; rejects overflow bits in byte 10).
    pub fn read_var_u64(&mut self) -> Result<u64> {
        let mut value = 0u64;
        let mut shift = 0u32;
        for i in 0..10 {
            let byte = self.read_u8()?;
            if i == 9 && (byte & 0xFE) != 0 {
                return Err(CodecError::VarIntTooLong);
            }
            value |= u64::from(byte & 0x7F) << shift;
            if (byte & 0x80) == 0 {
                return Ok(value);
            }
            shift += 7;
        }
        Err(CodecError::VarIntTooLong)
    }

    /// Reads a ZigZag-encoded signed `VarLong64`.
    pub fn read_var_i64(&mut self) -> Result<i64> {
        let raw = self.read_var_u64()?;
        Ok(((raw >> 1) as i64) ^ -((raw & 1) as i64))
    }

    /// Reads a `VarUInt32`-length-prefixed UTF-8 string bounded by `max_len`.
    pub fn read_string_var(&mut self, max_len: usize) -> Result<&'a str> {
        let len = self.read_var_u32()? as usize;
        if len > max_len {
            return Err(CodecError::LengthLimitExceeded {
                actual: len,
                limit: max_len,
            });
        }
        let bytes = self.read_slice(len)?;
        std::str::from_utf8(bytes).map_err(|_| CodecError::InvalidUtf8)
    }

    /// Reads a `u16 LE`-length-prefixed UTF-8 string (used in Disk NBT).
    pub fn read_string_u16_le(&mut self) -> Result<&'a str> {
        let len = usize::from(self.read_u16_le()?);
        let bytes = self.read_slice(len)?;
        std::str::from_utf8(bytes).map_err(|_| CodecError::InvalidUtf8)
    }

    /// Reads a `u16 BE`-length-prefixed UTF-8 string (used in RakNet MOTD).
    pub fn read_string_u16_be(&mut self) -> Result<&'a str> {
        let len = usize::from(self.read_u16_be()?);
        let bytes = self.read_slice(len)?;
        std::str::from_utf8(bytes).map_err(|_| CodecError::InvalidUtf8)
    }
}
