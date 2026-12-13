//! The boot sector's fields and the checks that need only the boot sector.

use crate::checksum::add32;
use crate::le::{byte, u16_at, u32_at, u64_at};
use crate::{Refusal, SECTOR_SIZE};

/// The boot region is 12 sectors: the boot sector, 8 extended boot sectors, the OEM
/// parameters, a reserved sector and the checksum sector.
pub(crate) const REGION: u32 = 12;
/// The checksum sector, the region's last.
pub(crate) const CHECKSUM_SECTOR: u32 = 11;

const VOLUME_FLAGS: usize = 106;
const PERCENT_IN_USE: usize = 112;
/// The smallest volume the specification allows, 1 MiB, in 512-byte sectors.
const MIN_VOLUME: u64 = (1 << 20) / SECTOR_SIZE as u64;
/// The most clusters the specification allows, 2^32 - 11.
const MAX_CLUSTERS: u32 = 0xFFFF_FFF5;
/// Clusters may be at most 32 MiB: 2^25 bytes, 2^16 sectors of 512 bytes.
const MAX_CLUSTER_SHIFT: u8 = 25 - 9;

/// The fields of a boot sector that the crate uses or compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Boot {
    pub partition_offset: u64,
    pub volume_length: u64,
    pub fat_offset: u32,
    pub fat_length: u32,
    pub heap_offset: u32,
    pub cluster_count: u32,
    pub root_cluster: u32,
    pub serial: u32,
    pub revision: u16,
    pub flags: u16,
    pub cluster_shift: u8,
    pub drive_select: u8,
    pub percent_in_use: u8,
}

impl Boot {
    /// Whether a backup boot sector says what this one does. `VolumeFlags` and `PercentInUse`
    /// may differ: a writer updates them in the main region only.
    pub(crate) fn same_volume(&self, other: &Boot) -> bool {
        Boot { flags: 0, percent_in_use: 0, ..*self }
            == Boot { flags: 0, percent_in_use: 0, ..*other }
    }
}

pub(crate) fn is_exfat_boot_sector(s: &[u8; SECTOR_SIZE]) -> bool {
    s.get(3..11) == Some(&b"EXFAT   "[..])
}

/// Parses a boot sector and checks each field on its own and the geometry the fields give
/// together. `PartitionOffset` and the volume's place on the device are checked by the caller.
pub(crate) fn parse(s: &[u8; SECTOR_SIZE]) -> Result<Boot, Refusal> {
    if s.get(0..3) != Some(&[0xEB, 0x76, 0x90][..]) {
        return Err(Refusal::JumpBoot);
    }
    if !is_exfat_boot_sector(s) {
        return Err(Refusal::FileSystemName);
    }
    if s.get(11..64).is_none_or(|z| z.iter().any(|&b| b != 0)) {
        return Err(Refusal::MustBeZero);
    }
    if u16_at(s, 510) != 0xAA55 {
        return Err(Refusal::BootSignature);
    }
    let sector_shift = byte(s, 108);
    if usize::from(sector_shift) != SECTOR_SIZE.trailing_zeros() as usize {
        return Err(Refusal::BytesPerSectorShift(sector_shift));
    }
    let cluster_shift = byte(s, 109);
    if cluster_shift > MAX_CLUSTER_SHIFT {
        return Err(Refusal::SectorsPerClusterShift(cluster_shift));
    }
    let fats = byte(s, 110);
    if fats != 1 {
        return Err(Refusal::NumberOfFats(fats));
    }
    let revision = u16_at(s, 104);
    if revision != 0x0100 {
        return Err(Refusal::FileSystemRevision(revision));
    }
    let flags = u16_at(s, VOLUME_FLAGS);
    if flags & 1 != 0 {
        return Err(Refusal::ActiveFat);
    }
    let percent_in_use = byte(s, PERCENT_IN_USE);
    if percent_in_use > 100 && percent_in_use != 0xFF {
        return Err(Refusal::PercentInUse(percent_in_use));
    }
    let b = Boot {
        partition_offset: u64_at(s, 64),
        volume_length: u64_at(s, 72),
        fat_offset: u32_at(s, 80),
        fat_length: u32_at(s, 84),
        heap_offset: u32_at(s, 88),
        cluster_count: u32_at(s, 92),
        root_cluster: u32_at(s, 96),
        serial: u32_at(s, 100),
        revision,
        flags,
        cluster_shift,
        drive_select: byte(s, 111),
        percent_in_use,
    };
    check_geometry(&b)?;
    Ok(b)
}

/// The regions in order, none overlapping: the boot regions (24 sectors), the FAT, the
/// cluster heap, all inside `VolumeLength`; and the root directory's cluster in the heap.
fn check_geometry(b: &Boot) -> Result<(), Refusal> {
    if b.volume_length < MIN_VOLUME {
        return Err(Refusal::VolumeLength);
    }
    if b.fat_offset < 24 {
        return Err(Refusal::FatOffset);
    }
    // Four bytes for each cluster and for the two reserved entries, in whole sectors. Every sum
    // here is of 32-bit values in 64 bits, so none saturates.
    let fat_bytes = u64::from(b.cluster_count).saturating_add(2).saturating_mul(4);
    if u64::from(b.fat_length) < fat_bytes.div_ceil(SECTOR_SIZE as u64) {
        return Err(Refusal::FatLength);
    }
    if u64::from(b.heap_offset) < u64::from(b.fat_offset).saturating_add(b.fat_length.into()) {
        return Err(Refusal::ClusterHeapOffset);
    }
    let heap = u64::from(b.cluster_count).checked_shl(b.cluster_shift.into()).unwrap_or(u64::MAX);
    if b.cluster_count == 0
        || b.cluster_count > MAX_CLUSTERS
        || u64::from(b.heap_offset).saturating_add(heap) > b.volume_length
    {
        return Err(Refusal::ClusterCount);
    }
    if b.root_cluster < 2
        || u64::from(b.root_cluster) > u64::from(b.cluster_count).saturating_add(1)
    {
        return Err(Refusal::RootCluster);
    }
    Ok(())
}

/// Adds a boot region's sector to its checksum. The boot sector's `VolumeFlags` and
/// `PercentInUse` are left out, so that updating them leaves the checksum as it was.
pub(crate) fn checksum(mut sum: u32, s: &[u8; SECTOR_SIZE], boot_sector: bool) -> u32 {
    for (i, &b) in s.iter().enumerate() {
        let skip = boot_sector && matches!(i, 106 | 107 | PERCENT_IN_USE);
        if !skip {
            sum = add32(sum, b);
        }
    }
    sum
}

/// Whether a checksum sector holds `sum` in each of its 128 places.
pub(crate) fn checksum_sector_holds(s: &[u8; SECTOR_SIZE], sum: u32) -> bool {
    s.as_chunks::<4>().0.iter().all(|&c| u32::from_le_bytes(c) == sum)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A boot sector for a 64 MiB volume of 4 KiB clusters, laid out as FatFs lays it out.
    pub(crate) fn sector() -> [u8; 512] {
        let mut s = [0u8; 512];
        s[0..3].copy_from_slice(&[0xEB, 0x76, 0x90]);
        s[3..11].copy_from_slice(b"EXFAT   ");
        s[64..72].copy_from_slice(&63u64.to_le_bytes());
        s[72..80].copy_from_slice(&131_072u64.to_le_bytes());
        s[80..84].copy_from_slice(&128u32.to_le_bytes());
        s[84..88].copy_from_slice(&128u32.to_le_bytes());
        s[88..92].copy_from_slice(&256u32.to_le_bytes());
        s[92..96].copy_from_slice(&16_352u32.to_le_bytes());
        s[96..100].copy_from_slice(&4u32.to_le_bytes());
        s[104..106].copy_from_slice(&0x0100u16.to_le_bytes());
        s[108] = 9;
        s[109] = 3;
        s[110] = 1;
        s[111] = 0x80;
        s[510] = 0x55;
        s[511] = 0xAA;
        s
    }

    fn set32(s: &mut [u8; 512], at: usize, v: u32) {
        s[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    type Spoil<'a> = &'a dyn Fn(&mut [u8; 512]);

    #[test]
    fn the_smallest_volume_with_its_fat_right_after_the_boot_regions_parses() {
        // 1 MiB, the FAT at sector 24, 200 clusters of 4 KiB filling the rest.
        let mut s = sector();
        s[72..80].copy_from_slice(&2048u64.to_le_bytes());
        set32(&mut s, 80, 24);
        set32(&mut s, 84, 2);
        set32(&mut s, 88, 26);
        set32(&mut s, 92, 200);
        let b = parse(&s).unwrap();
        assert_eq!((b.volume_length, b.fat_offset, b.cluster_count), (2048, 24, 200));
    }

    #[test]
    fn parses_a_good_sector() {
        let b = parse(&sector()).unwrap();
        assert_eq!(b.partition_offset, 63);
        assert_eq!(b.volume_length, 131_072);
        assert_eq!((b.fat_offset, b.fat_length, b.heap_offset), (128, 128, 256));
        assert_eq!((b.cluster_count, b.root_cluster, b.cluster_shift), (16_352, 4, 3));
        assert_eq!(b.drive_select, 0x80);
    }

    #[test]
    fn refuses_each_field() {
        let cases: &[(Spoil, Refusal)] = &[
            (&|s| s[0] = 0xE9, Refusal::JumpBoot),
            (&|s| s[2] = 0, Refusal::JumpBoot),
            (&|s| s[3] = b'F', Refusal::FileSystemName),
            (&|s| s[11] = 2, Refusal::MustBeZero),
            (&|s| s[63] = 1, Refusal::MustBeZero),
            (&|s| s[510] = 0, Refusal::BootSignature),
            (&|s| s[108] = 12, Refusal::BytesPerSectorShift(12)),
            (&|s| s[108] = 8, Refusal::BytesPerSectorShift(8)),
            (&|s| s[109] = 17, Refusal::SectorsPerClusterShift(17)),
            (&|s| s[110] = 2, Refusal::NumberOfFats(2)),
            (&|s| s[110] = 0, Refusal::NumberOfFats(0)),
            (&|s| s[105] = 2, Refusal::FileSystemRevision(0x0200)),
            (&|s| s[104] = 1, Refusal::FileSystemRevision(0x0101)),
            (&|s| s[106] = 1, Refusal::ActiveFat),
            (&|s| s[112] = 101, Refusal::PercentInUse(101)),
            (&|s| s[112] = 0xFE, Refusal::PercentInUse(0xFE)),
        ];
        for (i, (spoil, why)) in cases.iter().enumerate() {
            let mut s = sector();
            spoil(&mut s);
            assert_eq!(parse(&s), Err(*why), "case {i}");
        }
    }

    #[test]
    fn accepts_the_edges_of_each_field() {
        for (at, v) in [(112, 100u8), (112, 0xFF), (112, 0), (106, 2), (106, 4), (106, 8)] {
            let mut s = sector();
            s[at] = v;
            assert!(parse(&s).is_ok(), "{at} {v}");
        }
        // 16 is the largest cluster shift; the heap shrinks to fit.
        let mut s = sector();
        s[109] = 16;
        set32(&mut s, 92, 1);
        set32(&mut s, 96, 2);
        s[72..80].copy_from_slice(&(256u64 + 65_536).to_le_bytes());
        assert!(parse(&s).is_ok());
        s[72..80].copy_from_slice(&(256u64 + 65_535).to_le_bytes());
        assert_eq!(parse(&s), Err(Refusal::ClusterCount));
    }

    #[test]
    fn refuses_each_geometry() {
        let cases: &[(Spoil, Refusal)] = &[
            (&|s| s[72..80].copy_from_slice(&2047u64.to_le_bytes()), Refusal::VolumeLength),
            (&|s| set32(s, 80, 23), Refusal::FatOffset),
            // 16,354 entries of 4 bytes need 128 sectors (127.8).
            (&|s| set32(s, 84, 127), Refusal::FatLength),
            (&|s| set32(s, 88, 255), Refusal::ClusterHeapOffset),
            (&|s| set32(s, 92, 0), Refusal::ClusterCount),
            // 16,353 clusters of 8 sectors end at 131,080, past the volume.
            (
                &|s| {
                    set32(s, 92, 16_353);
                    set32(s, 84, 128);
                },
                Refusal::ClusterCount,
            ),
            (&|s| set32(s, 96, 1), Refusal::RootCluster),
            (&|s| set32(s, 96, 16_354), Refusal::RootCluster),
        ];
        for (i, (spoil, why)) in cases.iter().enumerate() {
            let mut s = sector();
            spoil(&mut s);
            assert_eq!(parse(&s), Err(*why), "case {i}");
        }
        // The largest cluster and root cluster that fit are accepted.
        let mut s = sector();
        set32(&mut s, 96, 16_353);
        assert!(parse(&s).is_ok());
        // The most clusters exFAT allows is refused only by the volume's length.
        let mut s = sector();
        set32(&mut s, 92, MAX_CLUSTERS + 1);
        set32(&mut s, 84, u32::MAX - 200);
        set32(&mut s, 88, u32::MAX);
        s[72..80].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(parse(&s), Err(Refusal::ClusterCount));
        set32(&mut s, 92, MAX_CLUSTERS);
        assert!(parse(&s).is_ok());
    }

    #[test]
    fn the_checksum_leaves_out_flags_and_percent_in_the_boot_sector_only() {
        let s = sector();
        let base = checksum(0, &s, true);
        let mut t = s;
        t[106] = 0xFF;
        t[107] = 0xFF;
        t[112] = 50;
        assert_eq!(checksum(0, &t, true), base);
        assert_ne!(checksum(0, &t, false), checksum(0, &s, false));
        for i in [105, 108, 111, 113] {
            let mut t = s;
            t[i] ^= 1;
            assert_ne!(checksum(0, &t, true), base, "{i}");
        }
    }

    #[test]
    fn a_checksum_sector_must_repeat_the_sum_everywhere() {
        let mut c = [0u8; 512];
        for w in c.as_chunks_mut::<4>().0 {
            w.copy_from_slice(&0x1234_5678u32.to_le_bytes());
        }
        assert!(checksum_sector_holds(&c, 0x1234_5678));
        assert!(!checksum_sector_holds(&c, 0x1234_5679));
        c[509] = 0;
        assert!(!checksum_sector_holds(&c, 0x1234_5678));
    }

    #[test]
    fn same_volume_ignores_flags_and_percent_only() {
        let a = parse(&sector()).unwrap();
        assert!(a.same_volume(&Boot { flags: 2, percent_in_use: 9, ..a }));
        assert!(!a.same_volume(&Boot { serial: 1, ..a }));
        assert!(!a.same_volume(&Boot { drive_select: 0, ..a }));
    }
}
