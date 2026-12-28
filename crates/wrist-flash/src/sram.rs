//! The SRAM blocks a staged update waits in, and the bits that power their pages down in the Stop
//! modes.

use core::ops::Range;

pub const SRAM1: Range<u32> = 0x2000_0000..0x200C_0000;
pub const SRAM3: Range<u32> = 0x200D_0000..0x201A_0000;
/// What the Stop modes power down at a time.
pub const PAGE: u32 = 64 * 1024;

pub const PWR_CR2_SRAM3: u32 = 0xFF << 16;
pub const PWR_CR4_SRAM3: u32 = 0b1_1111 << 10;
/// The pages of SRAM1 that [`crate::staging::TAIL`] is in; `tools/gate.py` reads it.
pub const PWR_CR4_SRAM1_STAGING: u32 = 0b111 << 6;

/// `PWR_CR2`'s and `PWR_CR4`'s bits, each powering a page down in Stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopBits {
    pub cr2: u32,
    pub cr4: u32,
}

impl StopBits {
    pub const SRAM3: Self = Self { cr2: PWR_CR2_SRAM3, cr4: PWR_CR4_SRAM3 };

    /// SRAM1's pages from the first that starts at `from` or after it.
    #[must_use]
    pub const fn sram1_from(from: u32) -> Self {
        let kept = (from - SRAM1.start).div_ceil(PAGE);
        let pages = 0xFFF & !((1 << kept) - 1);
        Self { cr2: pages & 0b111, cr4: pages >> 3 }
    }

    #[must_use]
    pub const fn and(self, other: Self) -> Self {
        Self { cr2: self.cr2 | other.cr2, cr4: self.cr4 | other.cr4 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_of_sram1_in_use_is_kept() {
        let from = |at| StopBits::sram1_from(SRAM1.start + at);
        assert_eq!(from(0), StopBits { cr2: 0b111, cr4: 0x1FF });
        assert_eq!(from(1), StopBits { cr2: 0b110, cr4: 0x1FF });
        assert_eq!(from(PAGE), from(1));
        assert_eq!(from(3 * PAGE), StopBits { cr2: 0, cr4: 0x1FF });
        assert_eq!(from(9 * PAGE), StopBits { cr2: 0, cr4: 0b1_1100_0000 });
        assert_eq!(from(11 * PAGE + 1), StopBits { cr2: 0, cr4: 0 });
    }

    #[test]
    fn sram3_and_the_top_of_sram1_share_no_bit() {
        let (sram1, sram3) = (StopBits::sram1_from(SRAM1.start), StopBits::SRAM3);
        assert_eq!((sram1.cr2 & sram3.cr2, sram1.cr4 & sram3.cr4), (0, 0));
        let both = sram1.and(sram3);
        assert_eq!(both.and(sram3), both);
        assert_eq!((both.cr2.count_ones() + both.cr4.count_ones()) * PAGE, SRAM1.end - SRAM1.start + SRAM3.end - SRAM3.start);
    }
}
