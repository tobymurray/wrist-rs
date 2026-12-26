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

/// The workout a phone reads, kept from being let go until another is read, it is acknowledged
/// or [`Phone::let_go`]. One phone at a time keeps one: another phone's read is
/// [`ErrorCode::Busy`] meanwhile.
#[derive(Debug, Default)]
pub struct Phone {
    reading: Option<(Pin, Record)>,
}

impl Phone {
    #[must_use]
    pub const fn new() -> Self {
        Self { reading: None }
    }

    /// Whether a workout is kept for the phone.
    #[must_use]
    pub fn keeps(&self) -> bool {
        self.reading.is_some()
    }

    pub fn let_go(&mut self) {
        self.reading = None;
    }

    /// Workout `id`, kept from here on.
    async fn hold<S: Shared>(&mut self, archive: &S, id: u32) -> Result<Record, ErrorCode> {
        if let Some((_, r)) = self.reading.as_ref().filter(|(_, r)| r.seq == id) {
            return Ok(*r);
        }
        self.reading = None;
        let mut a = archive.hold().await.map_err(|e| code(&e))?;
        let found = a.record(id).await.map_err(|e| code(&e))?;
        let (record, _) = found.and_then(workout).ok_or(ErrorCode::NotFound)?;
        let pin = a.pin(Reader::Phone, id).map_err(|e| code(&e))?;
        self.reading = Some((pin, record));
        Ok(record)
    }

    /// The bytes of workout `r.id` from `r.offset`, as many as a chunk holds.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] for no such workout, [`ErrorCode::Malformed`] for an offset past
    /// its end, or [`ErrorCode::Busy`] for one that does not read now.
    pub async fn read<S: Shared>(
        &mut self,
        archive: &S,
        r: ReadFile,
    ) -> Result<FileChunk, ErrorCode> {
        let record = self.hold(archive, r.id).await?;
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

    /// Marks workout `r.id` copied off, and lets it go.
    ///
    /// # Errors
    ///
    /// As [`Phone::read`]'s.
    pub async fn ack<S: Shared>(
        &mut self,
        archive: &S,
        r: AckFile,
    ) -> Result<FileAcked, ErrorCode> {
        let record = self.hold(archive, r.id).await?;
        let mut a = archive.hold().await.map_err(|e| code(&e))?;
        a.mark_exported(&record).await.map_err(|e| code(&e))?;
        self.reading = None;
        Ok(FileAcked {})
    }
}
