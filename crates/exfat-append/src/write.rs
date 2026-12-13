//! What the write side shares: its error, the caller's data source, and the caller's look at
//! each sector write before it goes out.

use core::convert::Infallible;
use core::fmt;
use core::future::Future;

use crate::verify::Violation;
use crate::{Error, Refusal, SECTOR_SIZE};

/// What an append, or a recovery, reports instead of its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteError<E, S = Infallible> {
    /// The block device failed a read or a write.
    Device(E),
    /// The volume, or a structure the append reads, is not one the crate reads: see
    /// [`Refusal`].
    Refused(Refusal),
    /// The name is empty, longer than [`MAX_APPEND_NAME`](crate::MAX_APPEND_NAME), not ASCII,
    /// holds a character exFAT does not allow in a name, or ends in a dot or a space.
    InvalidName,
    /// A path goes through an entry that is not a directory, or names one.
    NotADirectory,
    /// A path names something not in its directory.
    NotFound,
    /// The volume's `VolumeDirty` flag is set: something else left it mid-change, and only a
    /// checker should touch it. The crate reads such a volume but never writes it.
    VolumeDirty,
    /// The volume's `MediaFailure` flag is set: the medium has reported failures. The crate
    /// reads such a volume but never writes it.
    MediaFailure,
    /// The path names the root directory, which the crate never writes.
    RootDirectory,
    /// The [`AppendDir`](crate::AppendDir) was found by another volume, or by an earlier open
    /// of this one: find it again.
    StaleDirectory,
    /// The directory already holds the name, compared without case as exFAT compares names. A
    /// name in other scripts with the same length and `NameHash` counts as a clash too, since
    /// the crate cannot up-case it to compare.
    NameExists,
    /// The file is empty. An append always allocates clusters.
    EmptyFile,
    /// The file is longer than [`MAX_APPEND_LEN`](crate::MAX_APPEND_LEN), or needs more
    /// clusters than the volume has.
    TooLarge,
    /// The allocation bitmap has no run of free clusters as long as the file needs.
    NoSpace,
    /// The directory has no run of unused entries for the file's entry set inside one sector
    /// and before its end. The crate never grows a directory.
    NoSlot,
    /// The plan or undo is for another volume: its serial number, boot checksum or place
    /// differs.
    WrongVolume,
    /// The volume has changed since the plan was made: a bit of the run is now set, the slot
    /// is now in use, or a sector the plan read differs outside what it will change.
    Changed,
    /// The source's first sector differs from what it gave when the plan was made. The source
    /// must give the same bytes every time.
    SourceChanged,
    /// A [`Record`](crate::Record) is malformed: its run or sector is not in the volume.
    InvalidRecord,
    /// The source failed to give the file's bytes. The append stopped: run recovery.
    Source(S),
    /// The caller's [`Guard`] refused a write. The append stopped before it: run recovery.
    Guard {
        /// The write's place in the plan's order, from 0.
        index: u32,
        /// The device sector it would have written.
        lba: u32,
    },
    /// The crate's own [`Verifier`](crate::Verifier) refused a write it had built: a bug in
    /// the crate. The write was not made: run recovery.
    Violation(Violation),
    /// A sector read back differs from what was written, or the data's CRC does not match. The
    /// append stopped before the directory was written: run recovery.
    ReadBack {
        /// The device sector that read back wrong, or the run's first for a CRC mismatch.
        lba: u32,
    },
}

impl<E> WriteError<E, Infallible> {
    /// The same error, as an error of a call whose source fails with `S`: recovery has no
    /// source, so its errors widen into an append's.
    #[must_use]
    pub fn widen<S>(self) -> WriteError<E, S> {
        match self {
            WriteError::Device(e) => WriteError::Device(e),
            WriteError::Refused(r) => WriteError::Refused(r),
            WriteError::InvalidName => WriteError::InvalidName,
            WriteError::NotADirectory => WriteError::NotADirectory,
            WriteError::NotFound => WriteError::NotFound,
            WriteError::VolumeDirty => WriteError::VolumeDirty,
            WriteError::MediaFailure => WriteError::MediaFailure,
            WriteError::RootDirectory => WriteError::RootDirectory,
            WriteError::StaleDirectory => WriteError::StaleDirectory,
            WriteError::NameExists => WriteError::NameExists,
            WriteError::EmptyFile => WriteError::EmptyFile,
            WriteError::TooLarge => WriteError::TooLarge,
            WriteError::NoSpace => WriteError::NoSpace,
            WriteError::NoSlot => WriteError::NoSlot,
            WriteError::WrongVolume => WriteError::WrongVolume,
            WriteError::Changed => WriteError::Changed,
            WriteError::SourceChanged => WriteError::SourceChanged,
            WriteError::InvalidRecord => WriteError::InvalidRecord,
            WriteError::Source(never) => match never {},
            WriteError::Guard { index, lba } => WriteError::Guard { index, lba },
            WriteError::Violation(v) => WriteError::Violation(v),
            WriteError::ReadBack { lba } => WriteError::ReadBack { lba },
        }
    }
}

impl<E, S> From<Error<E>> for WriteError<E, S> {
    fn from(e: Error<E>) -> Self {
        match e {
            Error::Device(e) => WriteError::Device(e),
            Error::Refused(r) => WriteError::Refused(r),
            Error::InvalidName => WriteError::InvalidName,
            Error::NotADirectory => WriteError::NotADirectory,
        }
    }
}

impl<E, S> From<Refusal> for WriteError<E, S> {
    fn from(r: Refusal) -> Self {
        WriteError::Refused(r)
    }
}

impl<E: fmt::Debug, S: fmt::Debug> fmt::Display for WriteError<E, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Device(e) => write!(f, "device failed: {e:?}"),
            WriteError::Refused(r) => write!(f, "volume refused: {r}"),
            WriteError::Source(e) => write!(f, "source failed: {e:?}"),
            other => fmt::Debug::fmt(other, f),
        }
    }
}

impl<E: fmt::Debug, S: fmt::Debug> core::error::Error for WriteError<E, S> {}

/// Where a new file's bytes come from: the caller renders or copies them a sector at a time, so
/// the file never has to be in memory whole.
///
/// The append may ask for a sector's bytes more than once, and a source must give the same
/// bytes each time.
pub trait Source {
    /// What a failed read reports.
    type Error;

    /// Fills `buf` with the file's bytes from `offset`. `buf` is at most a sector and never
    /// runs past the file's length.
    fn read(
        &mut self,
        offset: u64,
        buf: &mut [u8],
    ) -> impl Future<Output = Result<(), Self::Error>>;
}

/// A source shorter than the file it is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooShort;

impl Source for &[u8] {
    type Error = TooShort;

    #[allow(clippy::unused_async_trait_impl, reason = "the bytes are in memory")]
    async fn read(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), TooShort> {
        let start = usize::try_from(offset).map_err(|_| TooShort)?;
        let from = self.get(start..start.saturating_add(buf.len())).ok_or(TooShort)?;
        buf.copy_from_slice(from);
        Ok(())
    }
}

impl<T: Source + ?Sized> Source for &mut T {
    type Error = T::Error;

    fn read(
        &mut self,
        offset: u64,
        buf: &mut [u8],
    ) -> impl Future<Output = Result<(), Self::Error>> {
        (**self).read(offset, buf)
    }
}

/// What a sector write is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteKind {
    /// A sector of the allocation bitmap: only the run's bits change.
    Bitmap,
    /// A sector of the new file's clusters.
    Data,
    /// A directory sector: only the slot's entries change, or the padding's.
    Directory,
}

/// A sector write about to go out, for a [`Guard`] to judge.
#[derive(Debug, Clone, Copy)]
pub struct SectorWrite<'a> {
    /// Its place in the order of writes, from 0.
    pub index: u32,
    /// The device sector: inside the volume, so below 2^32.
    pub lba: u32,
    /// What it is for.
    pub kind: WriteKind,
    /// What the sector held when read just before, for a bitmap or directory sector; `None`
    /// for data.
    pub before: Option<&'a [u8; SECTOR_SIZE]>,
    /// What will be written.
    pub after: &'a [u8; SECTOR_SIZE],
}

/// The caller's look at every sector write before it goes out, after the crate's own
/// [`Verifier`](crate::Verifier) has admitted it. A board adds its own limits here, such as
/// the region of the card the volume may occupy, or stops an append at a chosen step to test
/// recovery.
pub trait Guard {
    /// Whether to let the write go out. Refusing stops the append with
    /// [`WriteError::Guard`], before that write.
    fn admit(&mut self, write: &SectorWrite<'_>) -> bool;
}

/// Admits every write the crate's verifier admits.
impl Guard for () {
    fn admit(&mut self, _: &SectorWrite<'_>) -> bool {
        true
    }
}

impl<F: FnMut(&SectorWrite<'_>) -> bool> Guard for F {
    fn admit(&mut self, write: &SectorWrite<'_>) -> bool {
        self(write)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::format;

    #[test]
    fn a_recovery_error_widens_to_the_same_error() {
        let all: [WriteError<u8>; 21] = [
            WriteError::Device(7),
            WriteError::Refused(Refusal::SetChecksum),
            WriteError::InvalidName,
            WriteError::NotADirectory,
            WriteError::NotFound,
            WriteError::VolumeDirty,
            WriteError::MediaFailure,
            WriteError::RootDirectory,
            WriteError::StaleDirectory,
            WriteError::NameExists,
            WriteError::EmptyFile,
            WriteError::TooLarge,
            WriteError::NoSpace,
            WriteError::NoSlot,
            WriteError::WrongVolume,
            WriteError::Changed,
            WriteError::SourceChanged,
            WriteError::InvalidRecord,
            WriteError::Guard { index: 3, lba: 9 },
            WriteError::Violation(Violation::NoBefore),
            WriteError::ReadBack { lba: 11 },
        ];
        for e in all {
            let wide: WriteError<u8, &str> = e.widen();
            assert_eq!(format!("{e:?}"), format!("{wide:?}"));
        }
        assert_eq!(format!("{}", WriteError::<u8, u8>::Device(7)), "device failed: 7");
        assert_eq!(format!("{}", WriteError::<u8, u8>::Source(5)), "source failed: 5");
        assert_eq!(
            format!("{}", WriteError::<u8, u8>::Refused(Refusal::NoBitmap)),
            "volume refused: NoBitmap"
        );
        assert_eq!(format!("{}", WriteError::<u8, u8>::NoSlot), "NoSlot");
        let e: WriteError<u8, u8> = Error::NotADirectory.into();
        assert_eq!(e, WriteError::NotADirectory);
        for (from, to) in [
            (Error::Device(1), WriteError::<u8, u8>::Device(1)),
            (Error::Refused(Refusal::NoUpcase), WriteError::Refused(Refusal::NoUpcase)),
            (Error::InvalidName, WriteError::InvalidName),
        ] {
            assert_eq!(WriteError::from(from), to);
        }
        assert_eq!(
            WriteError::<u8, u8>::from(Refusal::NoBitmap),
            WriteError::Refused(Refusal::NoBitmap)
        );
    }
}
