//! Growable byte writer for Bedrock wire serialization.

/// Growable buffer writer supporting Bedrock LE/BE primitives and VarInt/ZigZag encoding.
#[derive(Debug, Clone, Default)]
pub struct ByteWriter {
    buf: Vec<u8>,
}

impl ByteWriter {
    /// Creates an empty writer.
    #[must_use]
    pub const fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Creates a writer with preallocated capacity.
    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    /// Returns the number of bytes written so far.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Returns `true` if no bytes have been written.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Borrows the encoded bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Consumes the writer and returns the owned byte buffer.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Appends raw bytes.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Writes a single unsigned byte.
    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Writes a single signed byte.
    pub fn write_i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    /// Writes a boolean byte (`0` or `1`).
    pub fn write_bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    /// Writes a little-endian `u16`.
    pub fn write_u16_le(&mut self, v: u16) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Writes a big-endian `u16`.
    pub fn write_u16_be(&mut self, v: u16) {
        self.write_bytes(&v.to_be_bytes());
    }

    /// Writes a little-endian `i16`.
    pub fn write_i16_le(&mut self, v: i16) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Writes the lower 24 bits of `v` in little-endian order (`u24 LE`).
    pub fn write_u24_le(&mut self, v: u32) {
        let masked = v & 0x00FF_FFFF;
        self.buf.push(masked as u8);
        self.buf.push((masked >> 8) as u8);
        self.buf.push((masked >> 16) as u8);
    }

    /// Writes a little-endian `u32`.
    pub fn write_u32_le(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Writes a big-endian `u32`.
    pub fn write_u32_be(&mut self, v: u32) {
        self.write_bytes(&v.to_be_bytes());
    }

    /// Writes a little-endian `i32`.
    pub fn write_i32_le(&mut self, v: i32) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Writes a big-endian `i32`.
    pub fn write_i32_be(&mut self, v: i32) {
        self.write_bytes(&v.to_be_bytes());
    }

    /// Writes a little-endian `u64`.
    pub fn write_u64_le(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Writes a big-endian `u64`.
    pub fn write_u64_be(&mut self, v: u64) {
        self.write_bytes(&v.to_be_bytes());
    }

    /// Writes a little-endian `i64`.
    pub fn write_i64_le(&mut self, v: i64) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Writes a little-endian `f32`.
    pub fn write_f32_le(&mut self, v: f32) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Writes a little-endian `f64`.
    pub fn write_f64_le(&mut self, v: f64) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Writes an unsigned LEB128 `VarUInt32`.
    pub fn write_var_u32(&mut self, mut v: u32) {
        loop {
            let mut byte = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            self.buf.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    /// Writes a ZigZag-encoded signed `VarInt32`.
    pub fn write_var_i32(&mut self, v: i32) {
        let encoded = ((v << 1) ^ (v >> 31)) as u32;
        self.write_var_u32(encoded);
    }

    /// Writes an unsigned LEB128 `VarUInt64`.
    pub fn write_var_u64(&mut self, mut v: u64) {
        loop {
            let mut byte = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            self.buf.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    /// Writes a ZigZag-encoded signed `VarLong64`.
    pub fn write_var_i64(&mut self, v: i64) {
        let encoded = ((v << 1) ^ (v >> 63)) as u64;
        self.write_var_u64(encoded);
    }

    /// Writes a `VarUInt32`-length-prefixed UTF-8 string.
    pub fn write_string_var(&mut self, s: &str) {
        self.write_var_u32(s.len() as u32);
        self.write_bytes(s.as_bytes());
    }

    /// Writes a `u16 LE`-length-prefixed UTF-8 string (Disk NBT), returning an error
    /// if the byte length exceeds `u16::MAX`.
    pub fn try_write_string_u16_le(&mut self, s: &str) -> crate::Result<()> {
        let len = u16::try_from(s.len()).map_err(|_| crate::CodecError::LengthLimitExceeded {
            actual: s.len(),
            limit: u16::MAX as usize,
        })?;
        self.write_u16_le(len);
        self.write_bytes(s.as_bytes());
        Ok(())
    }

    /// Writes a `u16 BE`-length-prefixed UTF-8 string (RakNet MOTD), returning an error
    /// if the byte length exceeds `u16::MAX`.
    pub fn try_write_string_u16_be(&mut self, s: &str) -> crate::Result<()> {
        let len = u16::try_from(s.len()).map_err(|_| crate::CodecError::LengthLimitExceeded {
            actual: s.len(),
            limit: u16::MAX as usize,
        })?;
        self.write_u16_be(len);
        self.write_bytes(s.as_bytes());
        Ok(())
    }

    /// Writes a `u16 LE`-length-prefixed UTF-8 string (Disk NBT).
    ///
    /// # Panics
    /// Panics if `s.len() > u16::MAX` (prefer [`Self::try_write_string_u16_le`] for untrusted data).
    pub fn write_string_u16_le(&mut self, s: &str) {
        self.try_write_string_u16_le(s)
            .expect("string exceeds u16::MAX bytes for Disk LE length prefix");
    }

    /// Writes a `u16 BE`-length-prefixed UTF-8 string (RakNet MOTD).
    ///
    /// # Panics
    /// Panics if `s.len() > u16::MAX` (prefer [`Self::try_write_string_u16_be`] for untrusted data).
    pub fn write_string_u16_be(&mut self, s: &str) {
        self.try_write_string_u16_be(s)
            .expect("string exceeds u16::MAX bytes for BE length prefix");
    }
}
