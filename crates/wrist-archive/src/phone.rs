//! The archive's workouts as the files of the sync service ([`wrist_sync_proto`]): a file's id is
//! its record's number.

use wrist_sync_proto::{
    AckFile, ErrorCode, FileAcked, FileChunk, FileInfo, FileKind, FileList, ListFiles, ReadFile,
};

use crate::archive::{Error, Record, What};
use crate::shared::{next, Listed, Shared};
use crate::turns::{Pin, Reader};

/// What a phone is told of `e`: no archive holds no files, and the rest may pass.
fn code<E>(e: &Error<E>) -> ErrorCode {
    match e {
        Error::NoSuchRecord | Error::Unclaimed | Error::Version(_) => ErrorCode::NotFound,
        _ => ErrorCode::Busy,
    }
}

/// A workout's record and when it began, or `None` for a capture.
fn workout(r: Record) -> Option<(Record, u32)> {
    match r.what {
        What::Workout { header, .. } => Some((r, header.start_utc)),
        What::Capture { .. } => None,
    }
}

/// The workouts after `r.after` that read, a page's worth.
///
/// # Errors
///
/// [`ErrorCode::Busy`] for one the card does not give.
pub async fn list<S: Shared>(archive: &S, r: ListFiles) -> Result<FileList, ErrorCode> {
    let mut page = FileList::default();
    let mut last = r.after;
    while !page.files.is_full() {
        let listed = match next(archive, last).await {
            Ok(Some(listed)) => listed,
            Ok(None) => break,
            Err(e) => match code(&e) {
                ErrorCode::NotFound => break,
                code => return Err(code),
            },
        };
        let record = match listed {
            Listed::Record(record) => record,
            // Listed once it reads.
            Listed::Unread(seq) => {
                last = seq;
                continue;
            }
        };
        last = record.seq;
        if let Some((r, start)) = workout(record) {
            let info = FileInfo {
                id: r.seq,
                kind: FileKind::Activity,
                start,
                size: r.len,
                crc32: r.crc,
                synced: r.exported,
            };
            let _ = page.files.push(info);
        }
    }
    Ok(page)
}

/// Workouts kept at once: more than one phone may be reading, and a phone may leave a workout
/// part read.
pub const KEPT: usize = 4;

/// The workouts phones read, each kept from being let go until it is acknowledged, it is
/// [`Phone::let_go_before`] its last read, or room is needed for another.
#[derive(Debug, Default)]
pub struct Phone {
    pin: Option<Pin>,
    /// Each with when it was last read.
    kept: [Option<(Record, u64)>; KEPT],
}

impl Phone {
    #[must_use]
    pub const fn new() -> Self {
        Self { pin: None, kept: [None; KEPT] }
    }

    /// When the workout read longest ago was last read, if any is kept.
    #[must_use]
    pub fn oldest(&self) -> Option<u64> {
        self.kept.iter().flatten().map(|&(_, at)| at).min()
    }

    /// Lets go the workouts last read before `at`.
    pub fn let_go_before(&mut self, at: u64) {
        for k in &mut self.kept {
            if k.is_some_and(|(_, last)| last < at) {
                *k = None;
            }
        }
        self.repin();
    }

    /// The pin as low as the workouts kept need, and no lower.
    fn repin(&mut self) {
        match (self.kept.iter().flatten().map(|(r, _)| r.seq).min(), &mut self.pin) {
            (Some(low), Some(pin)) => pin.raise(low),
            (Some(_), None) => {}
            (None, _) => self.pin = None,
        }
    }

    /// Workout `id`, kept from here on and read at `now`.
    async fn hold<S: Shared>(
        &mut self,
        archive: &S,
        id: u32,
        now: u64,
    ) -> Result<Record, ErrorCode> {
        if let Some((r, at)) = self.kept.iter_mut().flatten().find(|(r, _)| r.seq == id) {
            *at = now;
            return Ok(*r);
        }
        let mut a = archive.hold().await.map_err(|e| code(&e))?;
        let found = a.record(id).await.map_err(|e| code(&e))?;
        let (record, _) = found.and_then(workout).ok_or(ErrorCode::NotFound)?;
        if self.kept.iter().all(Option::is_some) {
            let last = self.kept.iter_mut().min_by_key(|k| k.map(|(_, at)| at));
            if let Some(k) = last {
                *k = None;
            }
            self.repin();
        }
        let low = self.kept.iter().flatten().map(|(r, _)| r.seq).min();
        if low.is_none_or(|low| id < low) {
            self.pin = None;
            match a.pin(Reader::Phone, id) {
                Ok(pin) => self.pin = Some(pin),
                Err(e) => {
                    self.kept = [None; KEPT];
                    return Err(code(&e));
                }
            }
        }
        if let Some(free) = self.kept.iter_mut().find(|k| k.is_none()) {
            *free = Some((record, now));
        }
        Ok(record)
    }

    /// The bytes of workout `r.id` from `r.offset`, as many as a chunk holds, read at `now`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for no such workout, [`ErrorCode::Malformed`] for an offset past
    /// its end, or [`ErrorCode::Busy`] for one that does not read now.
    pub async fn read<S: Shared>(
        &mut self,
        archive: &S,
        r: ReadFile,
        now: u64,
    ) -> Result<FileChunk, ErrorCode> {
        let record = self.hold(archive, r.id, now).await?;
        if r.offset > record.len {
            return Err(ErrorCode::Malformed);
        }
        let mut chunk = FileChunk::default();
        let room = chunk.data.capacity();
        let _ = chunk.data.resize_default(room);
        let read = match archive.hold().await {
            Ok(mut a) => a.read_at(&record, r.offset, &mut chunk.data).await,
            Err(e) => Err(e),
        };
        let n = read.map_err(|e| code(&e))?;
        chunk.data.truncate(n);
        Ok(chunk)
    }

    /// Marks workout `r.id` copied off, and lets it go; one that fails is kept as a read at `now`.
    ///
    /// # Errors
    ///
    /// As [`Phone::read`]'s.
    pub async fn ack<S: Shared>(
        &mut self,
        archive: &S,
        r: AckFile,
        now: u64,
    ) -> Result<FileAcked, ErrorCode> {
        let record = self.hold(archive, r.id, now).await?;
        let mut a = archive.hold().await.map_err(|e| code(&e))?;
        a.mark_exported(&record).await.map_err(|e| code(&e))?;
        for k in &mut self.kept {
            if k.is_some_and(|(r, _)| r.seq == record.seq) {
                *k = None;
            }
        }
        self.repin();
        Ok(FileAcked {})
    }
}
