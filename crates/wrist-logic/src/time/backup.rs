//! Which `TAMP_BKPnR` holds what, clear of the registers stock firmware uses (`HARDWARE.md`).

/// The registers stock firmware reads or writes.
pub const STOCK: [u32; 23] = [0, 1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23];

/// The daily alarm (`alarm`).
pub const ALARM: u32 = 4;
/// The zone and its next two changes, in [`crate::time::zone::Zone::encode`]'s order.
pub const ZONE: [u32; 5] = [24, 25, 26, 27, 28];
/// The radio's last word, who last set the calendar, and the top of the strap's address.
pub const FLAGS: u32 = 29;
/// The rest of the strap's address.
pub const STRAP_LOW: u32 = 30;
/// The local time the calendar was last set, seconds since 1970.
pub const LAST_SET_AT: u32 = 31;

/// Every register this image writes.
pub const OWNED: [u32; 9] = [ALARM, ZONE[0], ZONE[1], ZONE[2], ZONE[3], ZONE[4], FLAGS, STRAP_LOW, LAST_SET_AT];

const FLAGS_TAG: u32 = 0x5700_0000;
// With the tag, `WR`: all images before the strap read, so a record with none keeps it.
const NO_STRAP: u32 = 0x0052_0000;
const TAG_MASK: u32 = 0xFF00_0000;
const RADIO: u32 = 1 << 0;
// Clear in every record written before the strap was kept.
const STRAP: u32 = 1 << 1;
const STRAP_RANDOM: u32 = 1 << 2;
const SOURCE_SHIFT: u32 = 4;
const SOURCE_MASK: u32 = 0b11 << SOURCE_SHIFT;
const STRAP_HIGH_SHIFT: u32 = 8;

/// A heart-rate strap's address, least significant byte first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strap {
    pub addr: [u8; 6],
    pub random: bool,
}

/// The radio's last word, who last set the calendar, and the strap chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub radio: bool,
    /// 0 for no record, 1 the host, 2 GPS.
    pub source: u8,
    pub strap: Option<Strap>,
}

impl Flags {
    /// The words for [`FLAGS`] and [`STRAP_LOW`].
    #[must_use]
    pub fn encode(self) -> [u32; 2] {
        let mut w = FLAGS_TAG | u32::from(self.radio) | ((u32::from(self.source) << SOURCE_SHIFT) & SOURCE_MASK);
        let Some(s) = self.strap else { return [w | NO_STRAP, 0] };
        let [a0, a1, a2, a3, a4, a5] = s.addr;
        w |= STRAP | if s.random { STRAP_RANDOM } else { 0 } | u32::from(u16::from_le_bytes([a4, a5])) << STRAP_HIGH_SHIFT;
        [w, u32::from_le_bytes([a0, a1, a2, a3])]
    }

    /// From [`FLAGS`] and [`STRAP_LOW`]; `None` without the tag.
    #[must_use]
    pub fn decode([w, low]: [u32; 2]) -> Option<Self> {
        if w & TAG_MASK != FLAGS_TAG {
            return None;
        }
        let source = u8::try_from((w & SOURCE_MASK) >> SOURCE_SHIFT).unwrap_or(0);
        let strap = (w & STRAP != 0).then(|| {
            let [a0, a1, a2, a3] = low.to_le_bytes();
            let [a4, a5, ..] = (w >> STRAP_HIGH_SHIFT).to_le_bytes();
            Strap { addr: [a0, a1, a2, a3, a4, a5], random: w & STRAP_RANDOM != 0 }
        });
        Some(Self { radio: w & RADIO != 0, source, strap })
    }
}
