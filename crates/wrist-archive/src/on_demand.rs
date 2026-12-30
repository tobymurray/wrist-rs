//! The files of workouts read from the log alone, for a watch with no archive that answers: each is
//! made while a phone reads it.

use core::cell::RefCell;
use core::convert::Infallible;
use core::future::{poll_fn, ready, Future};
use core::pin::Pin;
use core::task::Poll;

use embassy_futures::select::{select, Either};
use embassy_futures::yield_now;

use wrist_flash::plan::crc32_continue;
use wrist_sync_proto::{AckFile, ErrorCode, FileAcked, FileChunk, FileEnd, ReadFile};
use wrist_workout::fit::{write_fit_async, AsyncSink, FitOptions, RenderError, WriteError};
use wrist_workout::{self as workout, Flash, Mark, Summary};

use crate::list::{each, mark, Logged};

/// The [`FileInfo::record`](wrist_sync_proto::FileInfo::record) of each: no archive has one of that
/// number.
pub const RECORD: u32 = 0;

/// Past every file's end: all of it is made and none kept.
const NOWHERE: u32 = u32::MAX;

/// One file being made, as far as the chunk last asked for.
#[derive(Debug)]
pub struct Making {
    /// Whose, or `None` for none.
    id: Option<u64>,
    /// Once it is known.
    size: Option<u32>,
    /// How much of it is made, and the CRC of that.
    done: u32,
    crc: u32,
    /// Where `chunk` begins.
    from: u32,
    chunk: FileChunk,
    failed: Option<ErrorCode>,
}

impl Default for Making {
    fn default() -> Self {
        Self::new()
    }
}

impl Making {
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: None,
            size: None,
            done: 0,
            crc: u32::MAX,
            from: 0,
            chunk: FileChunk::default(),
            failed: None,
        }
    }

    fn begin(&mut self, id: u64, from: u32) {
        *self = Self { id: Some(id), from, ..Self::new() };
    }

    fn makes(&self, id: u64) -> bool {
        self.id == Some(id) && self.failed.is_none()
    }

    fn chunk_end(&self) -> u32 {
        self.from.saturating_add(u32::try_from(self.chunk.data.len()).unwrap_or(u32::MAX))
    }

    /// Lets go of the chunk for the one at `from`, which is no earlier than its end.
    fn go_on(&mut self, from: u32) {
        (self.from, self.chunk) = (from, FileChunk::default());
        self.close();
    }

    /// Takes the next of the file's bytes, as many as there is room for; how many.
    fn take(&mut self, bytes: &[u8]) -> usize {
        let before = usize::try_from(self.from.saturating_sub(self.done)).unwrap_or(usize::MAX);
        let room = self.chunk.data.capacity().saturating_sub(self.chunk.data.len());
        let n = bytes.len().min(if before > 0 { before } else { room });
        let taken = bytes.get(..n).unwrap_or_default();
        if before == 0 {
            let _ = self.chunk.data.extend_from_slice(taken);
        }
        self.crc = crc32_continue(self.crc, taken);
        self.done = self.done.saturating_add(u32::try_from(n).unwrap_or(u32::MAX));
        self.close();
        n
    }

    /// What the file came to, once all of it is made.
    fn end(&self) -> Option<FileEnd> {
        let size = self.size.filter(|size| self.done == *size)?;
        Some(FileEnd { size, crc32: !self.crc })
    }

    fn close(&mut self) {
        if let Some(end) = self.end().filter(|end| self.chunk_end() == end.size) {
            self.chunk.set_end(end);
        }
    }

    fn failure(&mut self) -> Option<ErrorCode> {
        let failed = self.failed.take()?;
        self.id = None;
        Some(failed)
    }

    /// The chunk asked for, once it is there.
    fn answer(&mut self) -> Option<Result<FileChunk, ErrorCode>> {
        if let Some(e) = self.failure() {
            return Some(Err(e));
        }
        if self.size.is_some_and(|size| self.from > size) {
            return Some(Err(ErrorCode::Malformed));
        }
        let there = self.chunk.data.is_full() || self.chunk.end().is_some();
        there.then(|| Ok(self.chunk.clone()))
    }

    fn ended(&mut self) -> Option<Result<FileEnd, ErrorCode>> {
        self.failure().map(Err).or_else(|| self.end().map(Ok))
    }
}

/// Makes the file of workout `id` into `making`, waiting where that has no room. `flash` is what `log`
/// is kept in.
pub async fn make<L: Logged, F: Flash>(
    making: &RefCell<Making>,
    log: &L,
    mut flash: F,
    options: &FitOptions<'_>,
    id: u64,
) {
    let made = match find(log, id).await {
        Ok(s) => match write_fit_async(&mut flash, &s, options, yield_now, Sink(making)).await {
            Ok(_) => Ok(()),
            Err(WriteError::Source(RenderError::NotFound)) => Err(ErrorCode::NotFound),
            Err(WriteError::Source(_)) => Err(ErrorCode::Damaged),
            Err(WriteError::Sink(never)) => match never {},
        },
        Err(e) => Err(e),
    };
    making.borrow_mut().failed = made.err();
}

struct Sink<'a>(&'a RefCell<Making>);

impl AsyncSink for Sink<'_> {
    type Error = Infallible;

    fn begin(&mut self, size: u32) -> impl Future<Output = Result<(), Infallible>> {
        self.0.borrow_mut().size = Some(size);
        ready(Ok(()))
    }

    /// The request that makes room polls it again.
    fn write(&mut self, mut bytes: &[u8]) -> impl Future<Output = Result<(), Infallible>> {
        poll_fn(move |_| {
            while !bytes.is_empty() {
                let taken = self.0.borrow_mut().take(bytes);
                if taken == 0 {
                    return Poll::Pending;
                }
                bytes = bytes.get(taken..).unwrap_or_default();
            }
            Poll::Ready(Ok(()))
        })
    }
}

/// The finished workout the log has as `id`.
async fn find<L: Logged>(log: &L, id: u64) -> Result<Summary, ErrorCode> {
    let mut found = None;
    let is = |s: &Summary| s.header.id().to_u64() == id && !s.recording;
    let took = |found: &mut Option<Summary>, s: &Summary| {
        if is(s) {
            *found = Some(*s);
        }
    };
    if !each(log, &mut found, |found| *found = None, took).await {
        return Err(ErrorCode::Busy);
    }
    found.ok_or(ErrorCode::NotFound)
}

/// The file one session reads of the log, made by [`make`] only while a request waits for it. Nothing
/// keeps a workout in the log for it: one it drops is [`ErrorCode::NotFound`] from then on, in the
/// middle of its file too.
pub struct OnDemand<'a, 'm, B, M> {
    making: &'a RefCell<Making>,
    begin: B,
    made: Pin<&'m mut Option<M>>,
}

impl<'a, 'm, B: Fn(&'a RefCell<Making>, u64) -> M, M: Future<Output = ()>> OnDemand<'a, 'm, B, M> {
    /// `begin` is [`make`].
    pub fn new(making: &'a RefCell<Making>, made: Pin<&'m mut Option<M>>, begin: B) -> Self {
        Self { making, begin, made }
    }

    /// Has the chunk of `id` at `from` made: from where the last one ends, or anew for one before.
    fn ask(&mut self, id: u64, from: u32) {
        let mut making = self.making.borrow_mut();
        if making.id == Some(id) && making.from == from {
            return;
        }
        if making.makes(id) && from >= making.chunk_end() {
            making.go_on(from);
        } else {
            making.begin(id, from);
            self.made.set(Some((self.begin)(self.making, id)));
        }
    }

    /// Makes on until `there`, or `late`.
    async fn until<T>(
        &mut self,
        there: impl Fn(&mut Making) -> Option<Result<T, ErrorCode>>,
        late: impl Future<Output = ()>,
    ) -> Result<T, ErrorCode> {
        let there = poll_fn(|cx| {
            if let Some(is) = there(&mut self.making.borrow_mut()) {
                return Poll::Ready(is);
            }
            if let Some(made) = self.made.as_mut().as_pin_mut() {
                if made.poll(cx).is_ready() {
                    self.made.set(None);
                }
            }
            there(&mut self.making.borrow_mut()).map_or(Poll::Pending, Poll::Ready)
        });
        match select(there, late).await {
            Either::First(is) => is,
            Either::Second(()) => Err(ErrorCode::Busy),
        }
    }

    /// The bytes of workout `r.id` from `r.offset` on, as many as a chunk holds, and with the last
    /// what the file came to. One not made by `late` is made on, for the same request again.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] if the log does not have it, finished; [`ErrorCode::Malformed`] for
    /// an offset past its end; [`ErrorCode::Damaged`] if no file can be made of it; or
    /// [`ErrorCode::Busy`] if it is not made yet.
    pub async fn read(
        &mut self,
        r: &ReadFile,
        late: impl Future<Output = ()>,
    ) -> Result<FileChunk, ErrorCode> {
        self.ask(r.id, r.offset);
        self.until(Making::answer, late).await
    }

    /// Marks workout `r.id` saved in the log, if `r` is what its file came to; one that is not the last
    /// this session had made is made again, until `late`.
    ///
    /// # Errors
    ///
    /// As [`OnDemand::read`]'s, [`ErrorCode::Differs`] if the bytes acknowledged are not its, or
    /// [`ErrorCode::Damaged`] if the mark cannot be written.
    pub async fn ack<L: Logged>(
        &mut self,
        log: &L,
        r: &AckFile,
        late: impl Future<Output = ()>,
    ) -> Result<FileAcked, ErrorCode> {
        let ended = |m: &Making| m.makes(r.id) && m.end().is_some();
        if !ended(&self.making.borrow()) {
            self.ask(r.id, NOWHERE);
        }
        let end = self.until(Making::ended, late).await?;
        if (end.size, end.crc32) != (r.size, r.crc32) {
            return Err(ErrorCode::Differs);
        }
        let s = find(log, r.id).await?;
        match mark(log, &s, Mark::Saved).await {
            Some(Ok(())) => Ok(FileAcked {}),
            Some(Err(workout::Error::NoSuchActivity)) => Err(ErrorCode::NotFound),
            Some(Err(_)) => Err(ErrorCode::Damaged),
            None => Err(ErrorCode::Busy),
        }
    }
}
