/// Bytes in a sector.
pub const SECTOR: usize = 512;

/// A sector's bytes, aligned for the card's DMA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C, align(4))]
pub struct Sector(pub [u8; SECTOR]);

impl Sector {
    pub const ZERO: Self = Self([0; SECTOR]);

    /// Whether it is all zeros or all ones, as a card that was never written, or was erased, reads.
    #[must_use]
    pub fn is_blank(&self) -> bool {
        *self == Self::ZERO || *self == Self([0xFF; SECTOR])
    }

    /// The bytes as sectors, or `None` unless they are whole ones and aligned as one is.
    pub fn of_bytes(bytes: &mut [u8]) -> Option<&mut [Self]> {
        // SAFETY: a sector is its bytes, any bytes are one, and `align_to_mut` aligns the middle.
        match unsafe { bytes.align_to_mut() } {
            ([], sectors, []) => Some(sectors),
            _ => None,
        }
    }

    /// The sectors' bytes.
    pub fn bytes_of(sectors: &mut [Self]) -> &mut [u8] {
        // SAFETY: a sector is its bytes, with no padding, and any bytes are one.
        unsafe { sectors.align_to_mut() }.1
    }
}

const _: () = assert!(size_of::<Sector>() == SECTOR);

impl Default for Sector {
    fn default() -> Self {
        Self::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sectors_are_their_bytes_and_whole_aligned_bytes_are_sectors() {
        let mut two = [Sector::ZERO; 2];
        let bytes = Sector::bytes_of(&mut two);
        assert_eq!(bytes.len(), 2 * SECTOR);
        bytes[SECTOR] = 7;
        bytes[2 * SECTOR - 1] = 9;
        assert_eq!(Sector::of_bytes(&mut bytes[SECTOR - 4..2 * SECTOR - 4]).unwrap().len(), 1);
        assert_eq!(Sector::of_bytes(&mut bytes[4..SECTOR]), None);
        assert_eq!(Sector::of_bytes(&mut bytes[1..=SECTOR]), None);
        assert_eq!(Sector::of_bytes(&mut []), Some(&mut [][..]));
        let back = Sector::of_bytes(bytes).unwrap();
        assert_eq!((back.len(), back[0]), (2, Sector::ZERO));
        assert_eq!((back[1].0[0], back[1].0[SECTOR - 1]), (7, 9));
    }

    #[test]
    fn only_zeros_and_ones_are_blank() {
        let mut marked = Sector::ZERO;
        marked.0[SECTOR - 1] = 1;
        for (s, blank) in [
            (Sector::ZERO, true),
            (Sector([0xFF; SECTOR]), true),
            (Sector([0x42; SECTOR]), false),
            (marked, false),
        ] {
            assert_eq!(s.is_blank(), blank);
        }
    }
}
