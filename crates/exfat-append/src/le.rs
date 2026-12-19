//! Little-endian fields at fixed offsets. A field past the end reads as zero; every caller's
//! offsets are constants inside its sector or entry.

pub(crate) fn byte(b: &[u8], at: usize) -> u8 {
    b.get(at).copied().unwrap_or(0)
}

pub(crate) fn u16_at(b: &[u8], at: usize) -> u16 {
    match b.get(at..at.saturating_add(2)) {
        Some(&[x, y]) => u16::from_le_bytes([x, y]),
        _ => 0,
    }
}

pub(crate) fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at.saturating_add(4))
        .and_then(|s| <[u8; 4]>::try_from(s).ok())
        .map_or(0, u32::from_le_bytes)
}

pub(crate) fn u64_at(b: &[u8], at: usize) -> u64 {
    b.get(at..at.saturating_add(8))
        .and_then(|s| <[u8; 8]>::try_from(s).ok())
        .map_or(0, u64::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_read_little_endian_and_past_the_end_as_zero() {
        let b = [1, 2, 3, 4, 5, 6, 7, 8, 9];
        assert_eq!(byte(&b, 8), 9);
        assert_eq!(u16_at(&b, 0), 0x0201);
        assert_eq!(u32_at(&b, 1), 0x0504_0302);
        assert_eq!(u64_at(&b, 1), 0x0908_0706_0504_0302);
        assert_eq!(byte(&b, 9), 0);
        assert_eq!(u16_at(&b, 8), 0);
        assert_eq!(u32_at(&b, 6), 0);
        assert_eq!(u64_at(&b, 2), 0);
        assert_eq!(u64_at(&b, usize::MAX), 0);
    }
}
