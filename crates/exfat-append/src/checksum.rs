//! The specification's three checksums: each byte is added to the sum rotated right by one.

/// The boot checksum and the up-case table's checksum.
pub(crate) fn add32(sum: u32, byte: u8) -> u32 {
    sum.rotate_right(1).wrapping_add(u32::from(byte))
}

/// An entry set's `SetChecksum` and a name's `NameHash`.
pub(crate) fn add16(sum: u16, byte: u8) -> u16 {
    sum.rotate_right(1).wrapping_add(u16::from(byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The specification's own loops, written as it writes them.
    fn spec32(bytes: &[u8]) -> u32 {
        let mut c: u32 = 0;
        for &b in bytes {
            c = (if c & 1 != 0 { 0x8000_0000u32 } else { 0 })
                .wrapping_add(c >> 1)
                .wrapping_add(u32::from(b));
        }
        c
    }

    fn spec16(bytes: &[u8]) -> u16 {
        let mut c: u16 = 0;
        for &b in bytes {
            c = (if c & 1 != 0 { 0x8000u16 } else { 0 })
                .wrapping_add(c >> 1)
                .wrapping_add(u16::from(b));
        }
        c
    }

    #[test]
    fn both_match_the_specification() {
        let bytes: std::vec::Vec<u8> = (0..=255).chain((0..=255).rev()).collect();
        assert_eq!(bytes.iter().fold(0, |s, &b| add32(s, b)), spec32(&bytes));
        assert_eq!(bytes.iter().fold(0, |s, &b| add16(s, b)), spec16(&bytes));
        assert_ne!(spec32(&bytes), 0);
    }
}
