//! CRC-32 as zlib, PNG and Ethernet compute it (CRC-32/ISO-HDLC): reflected, polynomial
//! 0x04C11DB7, initial and final values all ones. A table of 16 entries, a nibble at a time,
//! keeps it to 64 bytes of flash.

const TABLE: [u32; 16] = {
    let mut t = [0u32; 16];
    let mut i = 0u32;
    while i < 16 {
        let mut c = i;
        let mut k = 0;
        while k < 4 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            k += 1;
        }
        #[allow(clippy::indexing_slicing, reason = "i < 16, checked at compile time")]
        {
            t[i as usize] = c;
        }
        i += 1;
    }
    t
};

/// A CRC-32 being computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crc32(u32);

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}

impl Crc32 {
    /// A CRC of nothing yet.
    #[must_use]
    pub const fn new() -> Self {
        Crc32(0xFFFF_FFFF)
    }

    /// Adds a byte.
    pub fn byte(&mut self, b: u8) {
        let mut c = self.0 ^ u32::from(b);
        for _ in 0..2 {
            c = (c >> 4) ^ TABLE.get((c & 0xF) as usize).copied().unwrap_or(0);
        }
        self.0 = c;
    }

    /// Adds bytes.
    pub fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.byte(b);
        }
    }

    /// The CRC of the bytes added so far.
    #[must_use]
    pub fn value(&self) -> u32 {
        !self.0
    }
}

/// The CRC-32 of `bytes`.
#[must_use]
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut c = Crc32::new();
    c.bytes(bytes);
    c.value()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_check_value_and_a_bitwise_reference() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
        let bytes: std::vec::Vec<u8> = (0..=255).collect();
        let mut c: u32 = !0;
        for &b in &bytes {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
        }
        assert_eq!(crc32(&bytes), !c);
        let mut split = Crc32::default();
        split.bytes(&bytes[..100]);
        split.bytes(&bytes[100..]);
        assert_eq!(split.value(), !c);
    }
}
