//! The archive's workouts served to phones through the sync service, one request at a time.

use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer};
use wrist_archive::{next, Error, Listed, Pin, Reader, Record, What};
use wrist_bluenrg2::wake::ble::sync::{FileRequest, Ticket};
use wrist_sync_proto::link::ReplyTo;
use wrist_sync_proto::{AckFile, ErrorCode, FileAcked, FileChunk, FileInfo, FileKind, FileList, ListFiles, ReadFile};

use crate::archive::{self, Watch};

/// How long a phone that stopped reading holds its file in the archive: one held on a full ring
/// stops archiving.
const PIN_FOR: Duration = Duration::from_secs(20);

/// A file request taken from a sync session.
pub static ASKED: Channel<CriticalSectionRawMutex, (Ticket, FileRequest), 1> = Channel::new();

/// Its answer, for the session.
pub static ANSWERED: Channel<CriticalSectionRawMutex, (Ticket, Answer), 1> = Channel::new();

#[allow(clippy::large_enum_variant, reason = "one at a time, in a static")]
pub enum Answer {
    Files(ReplyTo<FileList>, Result<FileList, ErrorCode>),
    Chunk(ReplyTo<FileChunk>, Result<FileChunk, ErrorCode>),
    Acked(ReplyTo<FileAcked>, Result<FileAcked, ErrorCode>),
}

/// The record read last, held for the phone until `until`.
struct Reading {
    _pin: Pin,
    record: Record,
    until: Instant,
}

#[embassy_executor::task]
pub async fn serve() -> ! {
    let mut reading: Option<Reading> = None;
    loop {
        let asked = match &reading {
            Some(h) => match select(ASKED.receive(), Timer::at(h.until)).await {
                Either::First(asked) => asked,
                Either::Second(()) => {
                    reading = None;
                    continue;
                }
            },
            None => ASKED.receive().await,
        };
        let (ticket, request) = asked;
        let answer = match request {
            FileRequest::List(to, r) => Answer::Files(to, list(r).await),
            FileRequest::Read(to, r) => Answer::Chunk(to, read(&mut reading, r).await),
            FileRequest::Ack(to, r) => Answer::Acked(to, ack(&mut reading, r).await),
        };
        ANSWERED.send((ticket, answer)).await;
        super::wake();
    }
}

/// A workout's record, or `None` for any other.
fn workout(r: Record) -> Option<(Record, u32)> {
    match r.what {
        What::Workout { header, .. } => Some((r, header.start_utc)),
        What::Capture { .. } => None,
    }
}

fn code(e: &archive::Error) -> ErrorCode {
    match e {
        Error::NoSuchRecord => ErrorCode::NotFound,
        _ => ErrorCode::Busy,
    }
}

async fn list(r: ListFiles) -> Result<FileList, ErrorCode> {
    let mut page = FileList::default();
    let mut last = r.after;
    while !page.files.is_full() {
        let listed = match next(&Watch, last).await {
            Ok(Some(listed)) => listed,
            Ok(None) | Err(Error::Unclaimed | Error::Version(_)) => break,
            Err(e) => return Err(code(&e)),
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
        if let Some((record, start)) = workout(record) {
            let info = FileInfo { id: record.seq, kind: FileKind::Activity, start, size: record.len, crc32: record.crc, synced: record.exported };
            let _ = page.files.push(info);
        }
    }
    Ok(page)
}

/// Workout `id`, held for the phone from here on.
async fn hold(held: &mut Option<Reading>, id: u32) -> Result<Record, ErrorCode> {
    if let Some(h) = held.as_mut().filter(|h| h.record.seq == id) {
        h.until = Instant::now() + PIN_FOR;
        return Ok(h.record);
    }
    *held = None;
    let mut a = archive::hold().await.map_err(|e| code(&e))?;
    let record = a.record(id).await.map_err(|e| code(&e))?.and_then(workout).ok_or(ErrorCode::NotFound)?.0;
    let pin = a.pin(Reader::Phone, id).map_err(|e| code(&e))?;
    *held = Some(Reading { _pin: pin, record, until: Instant::now() + PIN_FOR });
    Ok(record)
}

async fn read(held: &mut Option<Reading>, r: ReadFile) -> Result<FileChunk, ErrorCode> {
    let record = hold(held, r.id).await?;
    if r.offset > record.len {
        return Err(ErrorCode::Malformed);
    }
    let mut chunk = FileChunk::default();
    let room = chunk.data.capacity();
    let _ = chunk.data.resize_default(room);
    let n = match archive::hold().await {
        Ok(mut a) => a.read_at(&record, r.offset, &mut chunk.data).await,
        Err(e) => Err(e),
    };
    let n = n.map_err(|e| {
        *held = None;
        code(&e)
    })?;
    chunk.data.truncate(n);
    Ok(chunk)
}

async fn ack(held: &mut Option<Reading>, r: AckFile) -> Result<FileAcked, ErrorCode> {
    let record = hold(held, r.id).await?;
    *held = None;
    archive::hold().await.map_err(|e| code(&e))?.mark_exported(&record).await.map_err(|e| code(&e))?;
    Ok(FileAcked {})
}
