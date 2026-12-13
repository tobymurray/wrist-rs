//! The master boot record: four partition entries and a signature.

use crate::boot::is_exfat_boot_sector;
use crate::le::{byte, u32_at};
use crate::{Refusal, SECTOR_SIZE};

const TABLE: usize = 446;
const ENTRY: usize = 16;
const EXFAT: u8 = 0x07;
const PROTECTIVE: u8 = 0xEE;

/// A partition of an MBR, as [`partition`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Partition {
    /// Its first sector, from the start of the device.
    pub start: u64,
    /// Its length in sectors.
    pub sectors: u64,
}

/// Reads partition `index` (0 to 3) of the MBR in `sector`, and refuses it unless it is an
/// exFAT partition (type 0x07) with sectors.
///
/// # Errors
///
/// The [`Refusal`] for the first check that fails: the signature, a sector that is a volume's
/// boot sector rather than an MBR, a GPT's protective MBR, the index, the boot indicator, an
/// empty entry, or its type.
pub fn partition(sector: &[u8; SECTOR_SIZE], index: usize) -> Result<Partition, Refusal> {
    if sector.get(510..) != Some(&[0x55, 0xAA][..]) {
        return Err(Refusal::MbrSignature);
    }
    if is_exfat_boot_sector(sector) {
        return Err(Refusal::MbrIsVolume);
    }
    let entries = sector.get(TABLE..510).unwrap_or(&[]);
    let entries = entries.as_chunks::<ENTRY>().0;
    if entries.iter().any(|e| byte(e, 4) == PROTECTIVE) {
        return Err(Refusal::ProtectiveMbr);
    }
    let e = entries.get(index).ok_or(Refusal::PartitionIndex)?;
    let indicator = byte(e, 0);
    if indicator != 0 && indicator != 0x80 {
        return Err(Refusal::PartitionBootIndicator(indicator));
    }
    let kind = byte(e, 4);
    let start = u32_at(e, 8);
    let sectors = u32_at(e, 12);
    if kind == 0 || start == 0 || sectors == 0 {
        return Err(Refusal::PartitionEmpty);
    }
    if kind != EXFAT {
        return Err(Refusal::PartitionType(kind));
    }
    Ok(Partition { start: start.into(), sectors: sectors.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mbr(entries: &[(usize, u8, u8, u32, u32)]) -> [u8; 512] {
        let mut s = [0u8; 512];
        s[510] = 0x55;
        s[511] = 0xAA;
        for &(i, boot, kind, start, len) in entries {
            let e = &mut s[TABLE + i * ENTRY..][..ENTRY];
            e[0] = boot;
            e[4] = kind;
            e[8..12].copy_from_slice(&start.to_le_bytes());
            e[12..16].copy_from_slice(&len.to_le_bytes());
        }
        s
    }

    #[test]
    fn reads_each_of_the_four() {
        let s = mbr(&[(0, 0, 7, 63, 1000), (1, 0x80, 7, 2048, 5), (3, 0, 7, 9000, 1)]);
        assert_eq!(partition(&s, 0), Ok(Partition { start: 63, sectors: 1000 }));
        assert_eq!(partition(&s, 1), Ok(Partition { start: 2048, sectors: 5 }));
        assert_eq!(partition(&s, 2), Err(Refusal::PartitionEmpty));
        assert_eq!(partition(&s, 3), Ok(Partition { start: 9000, sectors: 1 }));
        assert_eq!(partition(&s, 4), Err(Refusal::PartitionIndex));
        assert_eq!(partition(&s, usize::MAX), Err(Refusal::PartitionIndex));
    }

    #[test]
    fn refuses_each_malformation() {
        let good = mbr(&[(0, 0, 7, 63, 1000)]);
        let mut s = good;
        s[510] = 0;
        assert_eq!(partition(&s, 0), Err(Refusal::MbrSignature));
        let mut s = good;
        s[511] = 0x55;
        assert_eq!(partition(&s, 0), Err(Refusal::MbrSignature));
        let mut s = good;
        s[3..11].copy_from_slice(b"EXFAT   ");
        assert_eq!(partition(&s, 0), Err(Refusal::MbrIsVolume));
        let s = mbr(&[(0, 0, 7, 63, 1000), (1, 0, 0xEE, 1, 100)]);
        assert_eq!(partition(&s, 0), Err(Refusal::ProtectiveMbr));
        let s = mbr(&[(0, 0x01, 7, 63, 1000)]);
        assert_eq!(partition(&s, 0), Err(Refusal::PartitionBootIndicator(1)));
        for (kind, start, len) in [(0, 63, 1000), (7, 0, 1000), (7, 63, 0)] {
            let s = mbr(&[(0, 0, kind, start, len)]);
            assert_eq!(partition(&s, 0), Err(Refusal::PartitionEmpty), "{kind} {start} {len}");
        }
        for kind in [0x0B, 0x0C, 0x83, 0x06] {
            let s = mbr(&[(0, 0, kind, 63, 1000)]);
            assert_eq!(partition(&s, 0), Err(Refusal::PartitionType(kind)));
        }
    }
}
