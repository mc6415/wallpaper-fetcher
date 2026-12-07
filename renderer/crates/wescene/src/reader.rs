//! Little-endian reads with bounds checks, for the binary formats.

use crate::error::{Result, format_error};

pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, pos: 0 }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    pub fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8]> {
        if n > self.remaining() {
            return format_error(format!(
                "{what}: needs {n} bytes at offset {}, only {} left",
                self.pos,
                self.remaining()
            ));
        }
        let slice = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    pub fn u32(&mut self, what: &str) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4, what)?.try_into().unwrap()))
    }

    pub fn i32(&mut self, what: &str) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4, what)?.try_into().unwrap()))
    }

    pub fn f32(&mut self, what: &str) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4, what)?.try_into().unwrap()))
    }

    /// A size or count, refused when larger than what's left (each item
    /// taking at least `unit` bytes), so a bad file can't ask for gigabytes.
    pub fn count(&mut self, unit: usize, what: &str) -> Result<usize> {
        let n = self.u32(what)? as usize;
        if n.saturating_mul(unit.max(1)) > self.remaining() {
            return format_error(format!("{what}: {n} is more than the file holds"));
        }
        Ok(n)
    }

    /// A string with a 32-bit length in front (package headers).
    pub fn sized_string(&mut self, what: &str) -> Result<String> {
        let n = self.count(1, what)?;
        let bytes = self.take(n, what)?;
        String::from_utf8(bytes.to_vec()).or_else(|_| format_error(format!("{what}: not UTF-8")))
    }

    /// A NUL-terminated magic like `TEXV0005`.
    pub fn magic(&mut self, what: &str) -> Result<String> {
        let rest = &self.bytes[self.pos..];
        let Some(end) = rest.iter().take(16).position(|&b| b == 0) else {
            return format_error(format!("{what}: no magic at offset {}", self.pos));
        };
        let magic = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.pos += end + 1;
        Ok(magic)
    }
}
