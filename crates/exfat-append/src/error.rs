use core::fmt;

/// What a call reports instead of its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error<E> {
    /// The block device failed a read.
    Device(E),
    /// The volume is not one the crate reads: malformed, or well formed but not what it expects.
    /// Nothing more is read from it by the call that refused.
    Refused(Refusal),
    /// A name given to look up is empty, longer than 255 characters, not ASCII, or holds a
    /// character exFAT does not allow in a name. A path's components are each a name.
    InvalidName,
    /// A path goes through an entry that is not a directory.
    NotADirectory,
}

impl<E> From<Refusal> for Error<E> {
    fn from(r: Refusal) -> Self {
        Error::Refused(r)
    }
}

impl<E: fmt::Debug> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Device(e) => write!(f, "device read failed: {e:?}"),
            Error::Refused(r) => write!(f, "volume refused: {r}"),
            Error::InvalidName => f.write_str("invalid name"),
            Error::NotADirectory => f.write_str("not a directory"),
        }
    }
}

impl<E: fmt::Debug> core::error::Error for Error<E> {}

/// Defines [`Refusal`], [`Refusal::name`] and its `Debug` from one list of its variants, so a
/// name is always its variant's spelling.
macro_rules! refusals {
    (
        $(#[$attr:meta])*
        pub enum Refusal {
            $(
                $(#[$doc:meta])*
                $name:ident $(($value:ty))? $({ $($(#[$fdoc:meta])* $field:ident: $ftype:ty),* $(,)? })?
            ),* $(,)?
        }
    ) => {
        $(#[$attr])*
        pub enum Refusal {
            $(
                $(#[$doc])*
                $name $(($value))? $({ $($(#[$fdoc])* $field: $ftype),* })?,
            )*
        }

        impl Refusal {
            /// Its variant's name, without the value it carries.
            #[must_use]
            pub fn name(&self) -> &'static str {
                match self {
                    $(Refusal::$name { .. } => stringify!($name),)*
                }
            }
        }

        /// As a derived `Debug` prints it (`NoBitmap`, `PartitionType(12)`,
        /// `FatEntry { cluster: 5, value: 0 }`), but from [`Refusal::name`]'s one table of
        /// names: a derived one formats each variant apart, about 2.6 KB more on the watch.
        impl fmt::Debug for Refusal {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.name())?;
                match self {
                    $(
                        refusals!(@pat $name $(($value))? $({ $($field),* })?; v) => {
                            refusals!(@show f, v $(($value))? $({ $($field),* })?);
                        }
                    )*
                }
                Ok(())
            }
        }
    };
    // A variant's pattern and what `Debug` prints after its name. `$v` comes from the
    // expansion above, so the pattern binds the name the body uses.
    (@pat $name:ident ($value:ty); $v:ident) => { Refusal::$name($v) };
    (@pat $name:ident { $($field:ident),* }; $v:ident) => { Refusal::$name { $($field),* } };
    (@pat $name:ident; $v:ident) => { Refusal::$name };
    (@show $f:ident, $v:ident ($value:ty)) => {
        write!($f, "({})", u32::from(*$v))?
    };
    (@show $f:ident, $v:ident { $first:ident $(, $field:ident)* }) => {
        write!($f, concat!(" {{ ", stringify!($first), ": {}"), $first)?;
        $(write!($f, concat!(", ", stringify!($field), ": {}"), $field)?;)*
        $f.write_str(" }")?;
    };
    (@show $f:ident, $v:ident) => {};
}

refusals! {
/// Why a volume, or a structure in it, was refused. Each check has its own reason.
///
/// Names in `CamelCase` after a reason's subject are the fields of the
/// [exFAT specification](https://learn.microsoft.com/en-us/windows/win32/fileio/exfat-specification).
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    // The master boot record.
    /// The sector read as an MBR does not end in the signature 0x55, 0xAA.
    MbrSignature,
    /// The sector read as an MBR is an exFAT boot sector: the volume has no partition table,
    /// so open it with [`Volume::open`](crate::Volume::open) at its sector instead.
    MbrIsVolume,
    /// The MBR is a GPT's protective MBR (a partition of type 0xEE).
    ProtectiveMbr,
    /// The partition asked for is not one of the MBR's four.
    PartitionIndex,
    /// The partition's boot indicator is neither 0x00 nor 0x80.
    PartitionBootIndicator(u8),
    /// The partition's entry is empty: type 0, no sectors, or a start of 0.
    PartitionEmpty,
    /// The partition's type is not 0x07, which exFAT's partitions have.
    PartitionType(u8),

    // The main boot sector.
    /// `JumpBoot` is not 0xEB, 0x76, 0x90.
    JumpBoot,
    /// `FileSystemName` is not `"EXFAT   "`.
    FileSystemName,
    /// `MustBeZero` holds a nonzero byte: a FAT boot sector with an exFAT name, perhaps.
    MustBeZero,
    /// `BootSignature` is not 0xAA55.
    BootSignature,
    /// `BytesPerSectorShift` is not 9: the crate reads only 512-byte sectors.
    BytesPerSectorShift(u8),
    /// `SectorsPerClusterShift` makes a cluster larger than the specification's 32 MiB.
    SectorsPerClusterShift(u8),
    /// `NumberOfFats` is not 1. Two FATs mean TexFAT, which the crate does not read.
    NumberOfFats(u8),
    /// `FileSystemRevision` is not 1.00.
    FileSystemRevision(u16),
    /// `VolumeFlags` names the second FAT as active, which a volume with one FAT has not.
    ActiveFat,
    /// `PercentInUse` is neither 0 to 100 nor 0xFF.
    PercentInUse(u8),
    /// `PartitionOffset` is neither 0 nor the sector the boot sector was read from.
    PartitionOffset,
    /// `VolumeLength` is less than 1 MiB, or the volume runs past device sector 2^32 (2 TiB):
    /// the crate counts device sectors in 32 bits.
    VolumeLength,
    /// `VolumeLength` is more than the partition the MBR gives the volume.
    VolumeExceedsPartition,
    /// `FatOffset` is less than 24, so the FAT would overlap the boot regions.
    FatOffset,
    /// `FatLength` is too short to hold an entry for every cluster.
    FatLength,
    /// `ClusterHeapOffset` falls inside the FAT.
    ClusterHeapOffset,
    /// `ClusterCount` is more than the volume holds after `ClusterHeapOffset`, or than exFAT
    /// allows, or is zero.
    ClusterCount,
    /// `FirstClusterOfRootDirectory` is not a cluster of the heap.
    RootCluster,
    /// The main boot region's checksum sector does not hold, 128 times, the checksum of the
    /// region's first 11 sectors.
    MainBootChecksum,
    /// The backup boot region's checksum sector does not hold, 128 times, the checksum of its
    /// first 11 sectors.
    BackupBootChecksum,
    /// The backup boot region is not a copy of the main one.
    BackupDiffers,

    // The root directory's critical entries.
    /// The root directory has no allocation bitmap entry.
    NoBitmap,
    /// The root directory has two allocation bitmap entries for the one FAT.
    DuplicateBitmap,
    /// The allocation bitmap entry is for a second FAT.
    BitmapForSecondFat,
    /// The allocation bitmap entry is not in the root directory's first cluster, where FatFs
    /// looks for it.
    BitmapNotInFirstCluster,
    /// The allocation bitmap's `DataLength` is not one bit for each cluster, rounded up to a
    /// byte.
    BitmapLength,
    /// The allocation bitmap's `FirstCluster` is not a cluster of the heap, or the bitmap runs
    /// past the heap's end.
    BitmapCluster,
    /// The allocation bitmap's clusters are not one run in the FAT, as FatFs requires.
    BitmapNotContiguous,
    /// The root directory has no up-case table entry.
    NoUpcase,
    /// The root directory has two up-case table entries.
    DuplicateUpcase,
    /// The up-case table's `DataLength` is zero, odd, or more than 128 KiB.
    UpcaseLength,
    /// The up-case table's `FirstCluster` is not a cluster of the heap.
    UpcaseCluster,
    /// The up-case table's bytes do not sum to its `TableChecksum`.
    UpcaseChecksum,
    /// The up-case table does not map the ASCII range as the specification's table does:
    /// `a` to `z` to `A` to `Z`, and every other ASCII character to itself.
    UpcaseAscii,
    /// The root directory has two volume label entries.
    DuplicateVolumeLabel,
    /// The volume label entry's `CharacterCount` is more than 11.
    VolumeLabel,
    /// A cluster of the allocation bitmap, the up-case table or the root directory, or of a
    /// directory on the path to an append's, is free in the allocation bitmap.
    MetadataNotAllocated,

    // Directories and their entry sets.
    /// A TexFAT padding entry: the crate does not read TexFAT.
    TexFatPadding,
    /// A critical primary entry of a type the crate does not know.
    UnknownCriticalPrimary(u8),
    /// A critical secondary entry of a type the crate does not know, in a file's entry set.
    UnknownCriticalSecondary(u8),
    /// An allocation bitmap, up-case table or volume label entry outside the root directory.
    RootOnlyEntry(u8),
    /// A secondary entry with no primary entry before it.
    OrphanSecondary(u8),
    /// A file entry's `SecondaryCount` is outside 2 to 18.
    SecondaryCount(u8),
    /// An entry set ends early: an unused entry, a primary entry or the directory's end comes
    /// before the set's last secondary.
    TruncatedSet,
    /// A file entry's first secondary is not a stream extension.
    NoStreamExtension,
    /// A stream extension's `NameLength` is zero.
    NameLength,
    /// A file's name is not in as many file name entries as `NameLength` needs, straight
    /// after the stream extension.
    NameEntries,
    /// An entry set's `SetChecksum` does not match its entries.
    SetChecksum,
    /// A name's `NameHash` does not match its up-cased characters. Checked for ASCII names,
    /// whose up-casing the crate knows.
    NameHash,
    /// A name holds a character exFAT does not allow: a control character or one of
    /// `" * / : < > ? \ |`.
    NameCharacter,
    /// A stream extension's `ValidDataLength` is more than its `DataLength`.
    ValidDataLength,
    /// A file's clusters are not in the heap: a `FirstCluster` outside it, a contiguous run
    /// past its end, data with no `AllocationPossible`, or more data than the heap holds.
    FileCluster,
    /// A directory's `DataLength` is zero, not whole clusters, more than 256 MiB, or not equal
    /// to its `ValidDataLength`.
    DirectoryLength,
    /// An entry after a directory's end-of-directory entry is in use. Checked before an append,
    /// whose commit could make it part of the directory.
    EntryAfterEnd,

    // The FAT.
    /// A FAT entry in a chain is neither the next cluster of the heap nor the end of the
    /// chain: free, bad, reserved or out of range.
    FatEntry {
        /// The cluster whose entry it is.
        cluster: u32,
        /// What the entry holds.
        value: u32,
    },
    /// A chain ends before the length its entry gives.
    ChainTooShort,
    /// A chain goes on for more clusters than its directory may have, which a loop in the FAT
    /// also does.
    ChainTooLong,
}
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::Refusal;
    use std::format;

    #[test]
    fn a_refusal_prints_as_a_derived_debug_would() {
        assert_eq!(format!("{:?}", Refusal::NoBitmap), "NoBitmap");
        assert_eq!(format!("{:?}", Refusal::PartitionType(12)), "PartitionType(12)");
        assert_eq!(format!("{}", Refusal::FileSystemRevision(0x0200)), "FileSystemRevision(512)");
        assert_eq!(
            format!("{:?}", Refusal::FatEntry { cluster: 5, value: 0 }),
            "FatEntry { cluster: 5, value: 0 }"
        );
        assert_eq!(Refusal::FatEntry { cluster: 5, value: 0 }.name(), "FatEntry");
        assert_eq!(Refusal::SecondaryCount(3).name(), "SecondaryCount");
    }

    #[test]
    fn an_error_says_what_failed() {
        use super::Error;
        assert_eq!(
            format!("{}", Error::<u8>::Refused(Refusal::NoBitmap)),
            "volume refused: NoBitmap"
        );
        assert_eq!(format!("{}", Error::Device(5u8)), "device read failed: 5");
        assert_eq!(format!("{}", Error::<u8>::NotADirectory), "not a directory");
    }
}
