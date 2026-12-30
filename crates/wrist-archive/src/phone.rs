//! The watch's workouts as the files of the sync service ([`wrist_sync_proto`]).

use core::convert::Infallible;
use core::future::Future;
use core::ops::DerefMut;
use core::pin::{self, pin};

use embassy_futures::select::{select, Either};

use wrist_sync_proto::{
    self as sync, AckFile, ErrorCode, FileAcked, FileChunk, FileInfo, FileKind, FileList,
    FileState, ListFiles, ReadFile,
};
use wrist_workout::Header;

use crate::archive::{Archive, Error, Record, What};
use crate::card::{Card, Sector, Unit};
use crate::list::{page_by, Cursor, Entry, Logged, Page, Status};
use crate::on_demand;
use crate::sector::Raw;
use crate::shared::{self, Listed, Progress, Shared, State};
use crate::turns::{Pin, Reader};

/// What a phone is told of `e`, of a record that reads: it may pass.
fn code<E>(e: &Error<E>) -> ErrorCode {
    match e {
        Error::NoSuchRecord => ErrorCode::NotFound,
        _ => ErrorCode::Busy,
    }
}

fn header(r: &Record) -> Option<Header> {
    match r.what {
        What::Workout { header, .. } => Some(header),
        What::Capture { .. } => None,
    }
}

/// `h`'s file, with none of what only the archive tells.
fn named(h: Header, state: FileState) -> FileInfo {
    FileInfo {
        id: h.id().to_u64(),
        kind: FileKind::Activity,
        state,
        start: h.start_utc,
        sport: h.sport.into(),
        sub_sport: h.sub_sport.into(),
        ..FileInfo::default()
    }
}

/// `None` for what is not a file yet, or of which `page` says nothing.
fn info(entry: &Entry, page: &Page) -> Option<FileInfo> {
    match entry {
        Entry::Stored(s) if s.recording => None,
        Entry::Stored(s) if page.archive != Status::Ready && !s.marks.given_up => Some(FileInfo {
            record: on_demand::RECORD,
            synced: s.marks.saved,
            ..named(s.header, FileState::OnDemand)
        }),
        Entry::Stored(s) if s.marks.archived(&page.standing) => None,
        Entry::Stored(s) if s.marks.given_up => Some(named(s.header, FileState::Failed)),
        Entry::Stored(s) => Some(named(s.header, FileState::NotYet)),
        Entry::Archived(r) => Some(FileInfo {
            size: r.len,
            crc32: r.crc,
            record: r.seq,
            synced: r.exported,
            ..named(header(r)?, FileState::Ready)
        }),
        Entry::Dead(_, h) => Some(named(*h, FileState::Failed)),
        Entry::Unread(_) => None,
    }
}

/// A page of the workouts, from `r`'s cursor on, waiting for the card until `late` ([`page_by`]).
///
/// # Errors
///
/// [`ErrorCode::Busy`] while the log is not mounted.
pub async fn list<L: Logged, S: Shared>(
    log: &L,
    archive: &S,
    r: &ListFiles,
    late: impl Future<Output = ()>,
) -> Result<FileList, ErrorCode> {
    let from = Cursor::from_bytes(&r.cursor).unwrap_or_default();
    let page = page_by(log, archive, from, late).await.ok_or(ErrorCode::Busy)?;
    let mut list = FileList {
        more: page.more,
        archive: match page.archive {
            Status::Ready => sync::Archive::Ready,
            Status::Unclaimed => sync::Archive::Unclaimed,
            Status::Failing => sync::Archive::Failing,
        },
        ..FileList::default()
    };
    let _ = list.cursor.extend_from_slice(&page.cursor.to_bytes());
    for entry in page.entries() {
        if matches!(entry, Entry::Unread(_)) {
            list.unread = list.unread.saturating_add(1);
        }
        if let Some(info) = info(entry, &page) {
            let _ = list.files.push(info);
        }
    }
    Ok(list)
}

type Late<'a> = pin::Pin<&'a mut dyn Future<Output = ()>>;

/// `archive`, unless that is `late`.
async fn hold<'a, S: Shared>(
    archive: &'a S,
    late: &mut Late<'_>,
) -> Result<impl DerefMut<Target = Archive<S::Card>> + use<'a, S>, ErrorCode> {
    match select(archive.hold(), late).await {
        Either::First(held) => held.map_err(|e| code(&e)),
        Either::Second(()) => Err(ErrorCode::Busy),
    }
}

/// Workout `id`, if it is record `seq` of `a`, once its card answers. One not looked at by `late`
/// after that does not read.
async fn find<C: Card>(
    a: &mut Archive<C>,
    id: u64,
    seq: u32,
    mut late: Late<'_>,
) -> Result<Record, ErrorCode> {
    let Either::First(true) = select(a.answers(), &mut late).await else {
        return Err(ErrorCode::Busy);
    };
    let is = |h: Header| h.id().to_u64() == id;
    match select(shared::look(a, seq), late).await {
        Either::First(Ok(Some(Listed::Record(r)))) if header(&r).is_some_and(is) => Ok(r),
        Either::First(Ok(Some(Listed::Unread(_, h)))) if h.is_none_or(is) => {
            Err(ErrorCode::Damaged)
        }
        Either::First(Ok(_)) => Err(ErrorCode::NotFound),
        Either::First(Err(e)) => Err(code(&e)),
        Either::Second(()) => Err(ErrorCode::Damaged),
    }
}

/// Marks `record` copied off. Dropped part way, it may spoil the record.
async fn mark<S: Shared>(archive: &S, record: &Record) -> Result<FileAcked, ErrorCode> {
    let mut a = archive.hold().await.map_err(|e| code(&e))?;
    match a.mark_exported(record).await {
        Ok(()) => Ok(FileAcked {}),
        Err(Error::Card(_) | Error::ReadBack | Error::Unread) if a.answers().await => {
            Err(ErrorCode::Damaged)
        }
        Err(e) => Err(code(&e)),
    }
}

/// How many workouts each session keeps: the one it reads, and the one it read before and may yet
/// acknowledge.
const EACH: usize = 2;

/// A workout a session reads, kept from being let go.
#[derive(Clone, Copy, Debug)]
struct Kept {
    record: Record,
    /// When it was last read.
    at: u64,
    checked: Progress,
}

impl Kept {
    fn is(&self, record: &Record) -> bool {
        self.record.seq == record.seq
    }
}

/// The workouts that `N` sessions read, each checked whole before the first of its bytes is given,
/// and kept from being let go until it is acknowledged, or [`Phones::let_go_before`] its last read,
/// or its session reads others.
///
/// What a request has done stays done if it is dropped part way: the same one again goes on from
/// there.
#[derive(Debug)]
pub struct Phones<const N: usize> {
    pin: Option<(Pin, u32)>,
    kept: [[Option<Kept>; EACH]; N],
    /// Whose mark could not be written, found only after the answer to it.
    damaged: Option<(usize, AckFile)>,
    unit: Unit,
}

impl<const N: usize> Default for Phones<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Phones<N> {
    #[must_use]
    pub const fn new() -> Self {
        Self { pin: None, kept: [[None; EACH]; N], damaged: None, unit: [Sector::ZERO; 8] }
    }

    fn all(&self) -> impl Iterator<Item = &Kept> {
        self.kept.iter().flatten().flatten()
    }

    /// When the workout read longest ago was last read, if any is kept.
    #[must_use]
    pub fn oldest(&self) -> Option<u64> {
        self.all().map(|k| k.at).min()
    }

    /// Lets go the workouts last read before `at`.
    pub fn let_go_before(&mut self, at: u64) {
        self.keep_if(|_, k| k.at >= at);
    }

    /// Lets go of those not `kept`, by their session, and of what only they pinned.
    fn keep_if(&mut self, kept: impl Fn(usize, &Kept) -> bool) {
        for (who, own) in self.kept.iter_mut().enumerate() {
            for k in own {
                *k = k.filter(|k| kept(who, k));
            }
        }
        match (self.all().map(|k| k.record.seq).min(), &mut self.pin) {
            (Some(low), Some((pin, at))) if low > *at => {
                pin.raise(low);
                *at = low;
            }
            (Some(_), _) => {}
            (None, _) => self.pin = None,
        }
    }

    /// Keeps `record`, which `a` holds, for session `who`, in the place of the one it read longest
    /// ago if there is no other.
    fn keep<C: Card>(
        &mut self,
        a: &mut Archive<C>,
        who: usize,
        record: Record,
        now: u64,
    ) -> Result<(), ErrorCode> {
        let known = self.all().find(|k| k.is(&record)).copied();
        let fresh = Kept { record, at: now, checked: Progress::new() };
        let own = self.kept.get_mut(who).ok_or(ErrorCode::Busy)?;
        let place = own
            .iter_mut()
            .min_by_key(|k| match k {
                Some(k) if k.is(&record) => (0, 0),
                None => (1, 0),
                Some(k) => (2, k.at),
            })
            .ok_or(ErrorCode::Busy)?;
        *place = Some(Kept { at: now, ..known.unwrap_or(fresh) });
        if self.pin.as_ref().is_none_or(|(_, at)| record.seq < *at) {
            self.pin = None;
            match a.pin(Reader::Phone, record.seq) {
                Ok(pin) => self.pin = Some((pin, record.seq)),
                Err(e) => {
                    // None is kept without the pin.
                    self.kept = [[None; EACH]; N];
                    return Err(code(&e));
                }
            }
        }
        self.keep_if(|_, _| true);
        Ok(())
    }

    /// Reads on through the file of record `seq`, until it is known to be what its CRC says.
    async fn check<S: Shared>(
        &mut self,
        archive: &S,
        who: usize,
        seq: u32,
    ) -> Result<(), ErrorCode> {
        let why = loop {
            let Some(k) = self
                .kept
                .get_mut(who)
                .into_iter()
                .flatten()
                .flatten()
                .find(|k| k.record.seq == seq)
            else {
                return Err(ErrorCode::Busy);
            };
            let file = Raw { len: k.record.len, crc: k.record.crc };
            let read = k.checked.step(archive, &k.record, false, file, &mut self.unit).await;
            match read {
                Ok(None) => {}
                Ok(Some(State::Whole)) => return Ok(()),
                Ok(Some(State::Differs | State::Unread)) => break ErrorCode::Damaged,
                Err(Error::NoSuchRecord) => break ErrorCode::NotFound,
                Err(e) => return Err(code(&e)),
            }
        };
        self.keep_if(|_, k| k.record.seq != seq);
        Err(why)
    }

    /// The bytes from `r.offset` on, as many as a chunk holds, of the workout `r` names, read at
    /// `now` by session `who`. It waits for the card to find the record until `late`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotFound`] if that record is not that workout, [`ErrorCode::Malformed`] for an
    /// offset past its end, [`ErrorCode::Damaged`] if it does not read or is not what was written, or
    /// [`ErrorCode::Busy`] while the archive does not answer.
    pub async fn read<S: Shared>(
        &mut self,
        archive: &S,
        who: usize,
        r: &ReadFile,
        now: u64,
        late: impl Future<Output = ()>,
    ) -> Result<FileChunk, ErrorCode> {
        let mut late: Late<'_> = pin!(late);
        let mut a = hold(archive, &mut late).await?;
        // A claim made another area.
        self.keep_if(|_, k| a.is_held(&k.record).is_ok());
        let named = |k: &&Kept| {
            k.record.seq == r.record && header(&k.record).is_some_and(|h| h.id().to_u64() == r.id)
        };
        let record = match self.all().find(named) {
            Some(k) => k.record,
            None => find(&mut a, r.id, r.record, late).await?,
        };
        if r.offset > record.len {
            return Err(ErrorCode::Malformed);
        }
        self.keep(&mut a, who, record, now)?;
        drop(a);
        self.check(archive, who, record.seq).await?;
        let mut chunk = FileChunk::default();
        let room = chunk.data.capacity();
        let _ = chunk.data.resize_default(room);
        let mut a = archive.hold().await.map_err(|e| code(&e))?;
        let read = a.read_at(&record, r.offset, &mut chunk.data).await;
        drop(a);
        let why = match read {
            Ok(n) => {
                chunk.data.truncate(n);
                return Ok(chunk);
            }
            Err(Error::Unread) => ErrorCode::Damaged,
            Err(e) => code(&e),
        };
        if why != ErrorCode::Busy {
            self.keep_if(|_, k| !k.is(&record));
        }
        Err(why)
    }

    /// Marks the workout `r` names copied off, and lets session `who` go of it. It waits for the card
    /// to find the record until `late`. The mark is written to its end: once `limit` is over `None`
    /// is the answer, and `over` has been polled, which is to answer [`ErrorCode::Busy`].
    ///
    /// # Errors
    ///
    /// As [`Phones::read`]'s, [`ErrorCode::Differs`] if the bytes acknowledged are not its, or
    /// [`ErrorCode::Damaged`] if the mark cannot be written.
    pub async fn ack<S: Shared>(
        &mut self,
        archive: &S,
        who: usize,
        r: &AckFile,
        late: impl Future<Output = ()>,
        limit: impl Future<Output = ()>,
        over: impl Future<Output = Infallible>,
    ) -> Option<Result<FileAcked, ErrorCode>> {
        if self.damaged.take_if(|(by, was)| *by == who && was == r).is_some() {
            return Some(Err(ErrorCode::Damaged));
        }
        let found = async {
            let mut late: Late<'_> = pin!(late);
            let mut a = hold(archive, &mut late).await?;
            let record = find(&mut a, r.id, r.record, late).await?;
            if (record.len, record.crc) == (r.size, r.crc32) {
                Ok(record)
            } else {
                Err(ErrorCode::Differs)
            }
        };
        let record = match found.await {
            Ok(record) => record,
            Err(e) => return Some(Err(e)),
        };
        let mut marking = pin!(mark(archive, &record));
        let (done, in_time) = match select(&mut marking, limit).await {
            Either::First(done) => (done, true),
            // `over` first, as the mark may be written by now.
            Either::Second(()) => match select(over, marking).await {
                Either::First(never) => match never {},
                Either::Second(done) => (done, false),
            },
        };
        match done {
            Ok(_) => self.keep_if(|by, k| by != who || !k.is(&record)),
            Err(ErrorCode::Damaged) if !in_time => self.damaged = Some((who, *r)),
            Err(_) => {}
        }
        in_time.then_some(done)
    }
}
