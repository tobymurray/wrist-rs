use core::ops::{ControlFlow, RangeInclusive};

use wrist_flash::plan::crc32_continue;
use wrist_workout::Header;

use crate::card::{Card, Sector, Unit, SECTOR};
use crate::index::{self, Begun, Holding, Index, Mark, Says, Slot};
use crate::sector::{
    AreaId, Capture, Chunk, Commit, Committed, Facts, Finish, Intent, Of, Raw, Run,
};
use crate::shape::{
    chunk_unit, is_marks, stream_units, units_of, Part, Shape, SUPERBLOCKS, UNIT_BYTES,
    UNIT_SECTORS,
};
use crate::turns::{Pin, Reader, Turn, Turns};

/// Slots past the head looked at for a record the search missed.
const PROBES: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Card(E),
    /// The area holds no archive of this watch's.
    Unclaimed,
    /// The area holds an archive in a format this image does not read.
    Version(u8),
    /// The record is larger than the part.
    TooLarge,
    /// The card did not read back what was written.
    ReadBack,
    /// The log no longer holds what was to be archived.
    Changed,
    /// More or fewer bytes than the lengths given.
    Length,
    /// No such record, or no longer.
    NoSuchRecord,
    /// The card answers, but does not say this of a record that may be there.
    Unread,
    /// The record holds other bytes than those given, or will not hold them.
    Differs,
    /// The part has had every number a record can have.
    Spent,
    /// Not a record, or a turn, of this part of the area.
    WrongPart,
    /// It would let go a record a reader keeps: [`Turns::unpinned`] tells when it may do better.
    Pinned,
    /// The reader keeps records already.
    InUse,
    /// The record being written is no longer this archive's: the area was claimed again.
    Lost,
}

impl<E> From<E> for Error<E> {
    fn from(e: E) -> Self {
        Self::Card(e)
    }
}

/// What the area holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Archive(AreaId),
    /// An archive in a format this image does not read.
    Version(u8),
    /// A copy of the superblock does not read, and the other says nothing: an archive may be here.
    Unread,
    /// Zeros or ones where the superblocks go.
    Blank,
    /// Something else's.
    Other,
}

/// What the area at `place`, `sectors` long, holds: an archive only if it mounts. Only reads.
///
/// # Errors
///
/// The card's.
pub async fn look<C: Card>(card: &mut C, place: u32, sectors: u32) -> Result<Found, C::Error> {
    Ok(index::survey(card, place, sectors).await?.found)
}

/// Whether an area holds nothing that a claim there would lose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blank {
    /// Every sector reads, and is zeros or ones.
    Yes,
    /// This sector is not.
    Not(u32),
    /// This one does not read, on a card that does.
    Unread(u32),
}

/// Reads all `sectors` of an area, up to the first that is not blank or does not read, but first
/// those around `known`, one found so earlier. Awaits `pace` after each piece.
///
/// # Errors
///
/// The card's, if it no longer answers.
pub async fn blank<C: Card>(
    card: &mut C,
    sectors: u32,
    unit: &mut Unit,
    known: Option<u32>,
    pace: impl AsyncFn(),
) -> Result<Blank, C::Error> {
    let whole = |at: u32| at.saturating_sub(at.wrapping_rem(UNIT_SECTORS));
    let known = known.filter(|&at| at < sectors).map(whole);
    #[allow(clippy::cast_possible_truncation, reason = "8")]
    for at in known.into_iter().chain((0..sectors).step_by(UNIT_SECTORS as usize)) {
        let end = at.saturating_add(UNIT_SECTORS).min(sectors);
        let part = unit.iter_mut().zip(at..end).count();
        let part = unit.get_mut(..part).unwrap_or_default();
        if card.read(at, part).await.is_err() || !part.iter().all(Sector::is_blank) {
            for at in at..end {
                match index::read_or_dead(card, at, &SUPERBLOCKS).await? {
                    Some(s) if s.is_blank() => {}
                    Some(_) => return Ok(Blank::Not(at)),
                    None => return Ok(Blank::Unread(at)),
                }
            }
        }
        pace().await;
    }
    Ok(Blank::Yes)
}

/// Makes the area at `place` an empty archive, whatever it held, blanking its index through `unit`
/// first. A cut leaves what was there, nothing, or the new archive.
///
/// # Errors
///
/// The card's, or [`Error::ReadBack`].
pub async fn claim<C: Card>(
    card: &mut C,
    place: u32,
    shape: Shape,
    area: AreaId,
    unit: &mut Unit,
) -> Result<(), Error<C::Error>> {
    index::claim(card, place, shape, area, unit).await
}

/// A record held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    /// Its number, never used again in this part.
    pub seq: u32,
    /// Its file's length and CRC-32: a workout's FIT, or a capture's bytes.
    pub len: u32,
    pub crc: u32,
    /// Whether its file, as long as it is now, has been copied off the watch.
    pub exported: bool,
    pub what: What,
    pub(crate) run: Run,
    whose: (AreaId, Part),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Workout { header: Header, facts: Facts, raw: Raw },
    Capture { capture: Capture, end: End },
}

/// How a capture ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Closed, this many seconds after it began.
    Closed { duration: u32 },
    /// Never closed, or not known to be: it is as long as its marks that read say, and longer if
    /// one more does.
    Cut,
}

/// Whether a workout is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    Record(Record),
    /// This record was begun of it, and whether it was finished does not read:
    /// [`Archive::confirm`] settles it.
    Unread(u32),
    No,
}

/// A look through the archive for a workout, a record at a time.
#[derive(Clone, Copy, Debug)]
pub struct Search {
    header: Header,
    /// The record to look at, once it has begun.
    at: Option<u32>,
    begun: Option<u32>,
    unread: bool,
}

impl Search {
    /// For the newest record of the activity `header` names, whatever it has of its quad-words: what
    /// the log gives of them may since read otherwise.
    #[must_use]
    pub const fn new(header: Header) -> Self {
        Self { header, at: None, begun: None, unread: false }
    }

    fn end<E>(&self) -> Result<Holds, Error<E>> {
        match self.begun {
            Some(seq) => Ok(Holds::Unread(seq)),
            None if self.unread => Err(Error::Unread),
            None => Ok(Holds::No),
        }
    }
}

/// The newest record begun, committed or not.
#[derive(Clone, Copy, Debug)]
struct Head {
    seq: u32,
    run: Run,
    /// The oldest record not let go.
    tail: u32,
}

impl Head {
    fn of(b: &Begun) -> Self {
        Self { seq: b.seq, run: b.intent.run, tail: b.intent.tail }
    }

    /// Whether a record from unit `start` was, or may have been, written over by this one.
    fn is_over(&self, seq: u32, start: u32) -> bool {
        seq != self.seq && (self.run.start..self.run.end()).contains(&start)
    }
}

/// What can be archived before a record not exported is let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// The most that one record can have.
    pub units: u32,
    pub records: u32,
}

/// Whether there may be a record newer than the head, neither copy of whose intent says. What it
/// wrote over is let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Newer {
    No,
    /// One never finished, by its commit.
    Unfinished,
    Unread,
}

/// One part of an archive on its card: a ring of records with its own numbers.
#[derive(Debug)]
pub struct Archive<C: Card> {
    pub(crate) index: Index<C>,
    turns: &'static Turns,
    head: Option<Head>,
    newer: Newer,
    /// Whether both copies of the head's intent are known to be whole.
    mended: bool,
    dropped: u32,
}

impl<C: Card> Archive<C> {
    /// Reads `part` of the archive in the area at `place`, `sectors` long. `turns` are that part's
    /// alone, and the same at each mount. Only reads.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Unclaimed`], [`Error::Unread`] or [`Error::Version`].
    pub async fn mount(
        card: C,
        place: u32,
        sectors: u32,
        part: Part,
        turns: &'static Turns,
    ) -> Result<Self, Error<C::Error>> {
        let index = Index::open(card, place, sectors, part).await?;
        let mut a = Self { index, turns, head: None, newer: Newer::No, mended: false, dropped: 0 };
        a.find_newest().await?;
        Ok(a)
    }

    /// Before anything is written: the area is this archive's still, and the head the newest record.
    pub(crate) async fn settle(&mut self) -> Result<(), Error<C::Error>> {
        self.index.recheck().await?;
        if self.newer != Newer::No {
            self.find_newest().await?;
        }
        if self.newer == Newer::Unread {
            return Err(Error::Unread);
        }
        Ok(())
    }

    async fn find_newest(&mut self) -> Result<(), Error<C::Error>> {
        let (head, newer) = self.find_head().await?;
        let head = match head {
            Some(h) if newer != Newer::No => Some(self.let_go_overwritten(h).await?),
            head => head,
        };
        (self.head, self.newer, self.mended) = (head, newer, false);
        Ok(())
    }

    /// Writes the copy of the head's intent that a cut kept from being written, while it is known
    /// to be missing; whether it did.
    async fn mend(&mut self) -> Result<bool, Error<C::Error>> {
        let wrote = match self.head {
            Some(h) if !self.mended => self.index.mend(h.seq).await?,
            _ => false,
        };
        self.mended = true;
        Ok(wrote)
    }

    #[must_use]
    pub fn area(&self) -> AreaId {
        self.index.area
    }

    #[must_use]
    pub fn shape(&self) -> Shape {
        self.index.shape()
    }

    #[must_use]
    pub fn part(&self) -> Part {
        self.index.part
    }

    /// The turns to write to it.
    #[must_use]
    pub fn turns(&self) -> &'static Turns {
        self.turns
    }

    /// The card, given back.
    pub fn into_inner(self) -> C {
        self.index.into_inner()
    }

    /// Whether the card answers: a sector of it reads.
    pub(crate) async fn answers(&mut self) -> bool {
        self.index.answers().await
    }

    /// Records let go since the mount that were committed, or may have been, and not exported.
    #[must_use]
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// Writes the copy of the superblock or of the newest intent that a cut or the card spoiled, if
    /// one is; whether it did.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Unclaimed`], [`Error::Unread`] or [`Error::ReadBack`].
    pub async fn repair(&mut self) -> Result<bool, Error<C::Error>> {
        self.settle().await?;
        let mended = self.mend().await;
        let repaired = self.index.repair().await?;
        Ok(mended? || repaired)
    }

    /// `h` without the records a newer one wrote over. It wrote from the end of `h`'s run or from the
    /// first unit, in order but for a capture's unit of marks, which comes after the chunk past it:
    /// two whole units from each end it.
    async fn let_go_overwritten(&mut self, mut h: Head) -> Result<Head, Error<C::Error>> {
        let mut whole = [0u32; 2];
        // Runs that share units are only a card's made on purpose.
        let mut left = self.index.ring.units();
        for seq in h.tail..=h.seq {
            let slot = match self.index.slot(seq).await {
                Ok(Some(slot)) => slot,
                Ok(None) | Err(Error::Unread) => continue,
                Err(e) => return Err(e),
            };
            let [after, from_first] = &mut whole;
            let start = slot.begun.intent.run.start;
            let found = if start >= h.run.end() { after } else { from_first };
            if *found >= 2 {
                continue;
            }
            let units = match slot.begun.intent.of {
                Of::Workout(_) if matches!(slot.commit, Says::Is(_)) => slot.begun.intent.run.units,
                Of::Workout(_) | Of::Nothing => continue,
                // What is read of it.
                Of::Capture(_) => stream_units(1),
            };
            let Some(fewer) = left.checked_sub(units) else { break };
            left = fewer;
            let Some(holding) = self.is_whole(&slot).await? else { continue };
            match holding {
                Holding::Same => *found = found.saturating_add(units),
                Holding::Other => h.tail = seq.saturating_add(1),
                // Not reading, it does not say it was written over.
                Holding::Unread => {}
            }
        }
        Ok(h)
    }

    /// Whether the record in `slot` holds what it did: of a capture, whether its first chunk does.
    /// `None` for one that never held anything.
    async fn is_whole(&mut self, slot: &Slot) -> Result<Option<Holding>, Error<C::Error>> {
        let run = slot.begun.intent.run;
        let (header, c) = match (slot.begun.intent.of, slot.commit) {
            (Of::Workout(header), Says::Is(Committed { finish: Finish::Workout(c), .. })) => {
                (header, c)
            }
            (Of::Workout(_) | Of::Nothing, _) => return Ok(None),
            (Of::Capture(_), _) => {
                let holding = match self.index.first(&slot.begun).await? {
                    Mark::Held(c) => self.index.holds(run.start, &c).await?,
                    Mark::Empty if matches!(slot.commit, Says::Is(_)) => Holding::Other,
                    // With none after it, it never had any.
                    Mark::Empty => match self.last_chunk(&slot.begun).await {
                        Ok(Some(_)) => Holding::Other,
                        Ok(None) | Err(Error::Unread) => return Ok(None),
                        Err(e) => return Err(e),
                    },
                    Mark::Unread => Holding::Unread,
                };
                return Ok(Some(holding));
            }
        };
        let new = New { header, facts: c.facts, fit_len: c.fit_len, raw: c.raw };
        let sectors = |units: u32| units.saturating_mul(UNIT_SECTORS);
        let mut sum = Sum::new(&new);
        let mut out = [Sector::ZERO];
        for at in sectors(run.start)..sectors(run.end()) {
            if let Err(e) = self.index.read(at, &mut out).await {
                if !self.index.is_dead(at, &mut out).await {
                    return Err(e.into());
                }
                // Its file, all read by then and wrong, would be copied off with no error.
                let over = sum.fit_left == 0 && sum.crcs().0 != c.fit_crc;
                return Ok(Some(if over { Holding::Other } else { Holding::Unread }));
            }
            for s in &out {
                sum.add(&s.0);
            }
        }
        let same = sum.crcs() == (c.fit_crc, c.raw.crc);
        Ok(Some(if same { Holding::Same } else { Holding::Other }))
    }

    /// The newest record begun, and whether there may be a newer one. Numbers have no gaps, so only
    /// the next one's slot can tell.
    async fn find_head(&mut self) -> Result<(Option<Head>, Newer), Error<C::Error>> {
        let newest = match self.search().await? {
            Some(newest) => Some(newest),
            None => self.scan().await?,
        };
        let mut head = match newest {
            Some(b) => Some(self.head_of(&b).await?),
            None => None,
        };
        loop {
            let Some(next) = head.map_or(Some(1), |h| h.seq.checked_add(1)) else {
                return Ok((head, Newer::No));
            };
            let unread = match self.index.intent(next).await {
                // It did not read when looked for.
                Ok(Some(b)) => {
                    head = Some(self.head_of(&b).await?);
                    continue;
                }
                Ok(None) => false,
                Err(Error::Unread) => true,
                Err(e) => return Err(e),
            };
            // A commit makes up for an intent lost: what its record let go is gone.
            match self.index.commit(next).await? {
                Says::Is(Committed { run, tail, .. }) => {
                    head = Some(Head { seq: next, run, tail });
                }
                _ if !unread => return Ok((head, Newer::No)),
                Says::Not => {
                    // A capture's marks may hold some of it. A cut part before it may have ended a
                    // chunk sooner or later than its marks tell.
                    let end = head.map_or(0, |h| h.run.end());
                    let near = end.saturating_sub(2)..=end.saturating_add(2);
                    let Some(start) = self.index.marked(next, near.chain([0])).await? else {
                        return Ok((head, Newer::Unfinished));
                    };
                    if let Some(h) = &mut head {
                        h.run.units = h.run.units.max(start.saturating_sub(h.run.start));
                    }
                    return Ok((head, Newer::Unread));
                }
                Says::Unread => return Ok((head, Newer::Unread)),
            }
        }
    }

    /// The head that record `b` makes. A capture not known to be closed has taken what its marks
    /// say, and the chunk after them, which a cut may have caught, but for records there still
    /// whole.
    async fn head_of(&mut self, b: &Begun) -> Result<Head, Error<C::Error>> {
        let mut h = Head::of(b);
        if !matches!(b.intent.of, Of::Capture(_)) {
            return Ok(h);
        }
        if let Says::Is(c) = self.index.commit(b.seq).await? {
            if c.intent == b.crc {
                return Ok(Head { run: c.run, tail: c.tail, ..h });
            }
        }
        let marks = self.index.marks(b).await?;
        let left = self.index.ring.units().saturating_sub(h.run.start);
        h.run.units = stream_units(marks.used.saturating_add(1)).min(left);
        let chunks = marks.last.map_or(0, |c| c.n.saturating_add(1));
        let marked = h.run.start.saturating_add(stream_units(chunks));
        let pin = self.turns.pinned();
        // Where the first record past the marks starts that is whole: the part ends before it.
        let mut whole = None;
        // In the order they are in, one that does not read is let go if one after it is.
        for seq in h.tail..h.seq {
            let start = match self.index.start(seq).await {
                Ok(Some(start)) => start,
                Ok(None) | Err(Error::Unread) => continue,
                Err(e) => return Err(e),
            };
            if !h.is_over(seq, start) {
                break;
            }
            let holding = match pin {
                // Kept by a reader, it was not reached.
                Some(pin) if seq >= pin => Holding::Same,
                _ if start < marked => Holding::Other,
                _ => self.holding(seq).await?,
            };
            match holding {
                Holding::Same => whole = whole.or(Some(start)),
                // A chunk is written before its marks' unit is, so may lie just past one still whole.
                Holding::Unread
                    if whole.is_some_and(|w| {
                        let marks = is_marks(w.saturating_sub(h.run.start));
                        start > w.saturating_add(u32::from(marks))
                    }) => {}
                _ => h.tail = seq.saturating_add(1),
            }
        }
        if let Some(start) = whole {
            h.run.units = start.saturating_sub(h.run.start);
        }
        Ok(h)
    }

    /// As [`Self::is_whole`], for record `seq`, of which there may be nothing to read.
    async fn holding(&mut self, seq: u32) -> Result<Holding, Error<C::Error>> {
        match self.index.slot(seq).await {
            Ok(Some(slot)) => Ok(self.is_whole(&slot).await?.unwrap_or(Holding::Unread)),
            Ok(None) | Err(Error::Unread) => Ok(Holding::Unread),
            Err(e) => Err(e),
        }
    }

    /// The newest record begun. The slots from the first record's on hold a run of numbers up to
    /// it, then a lap's fewer or nothing: its end is searched for. `None` if the slots are not as
    /// a search needs them, or do not all read.
    async fn search(&mut self) -> Result<Option<Begun>, Error<C::Error>> {
        let mut head = match self.index.begun(1).await {
            Ok(Some(first)) => first,
            Ok(None) | Err(Error::Unread) => return Ok(None),
            Err(e) => return Err(e),
        };
        let base = head.seq;
        let (mut last, mut past) = (0, self.index.ring.slots());
        while past.saturating_sub(last) > 1 {
            let mid = last.midpoint(past);
            match self.index.intent(base.saturating_add(mid)).await {
                Ok(Some(b)) => (last, head) = (mid, b),
                Ok(None) => past = mid,
                Err(Error::Unread) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        for seq in (1..=PROBES).map_while(|n| head.seq.checked_add(n)) {
            match self.index.begun(seq).await {
                Ok(b) if b.is_none_or(|b| b.seq <= head.seq) => {}
                // One a lap on too: the first slot may hold only what it did a lap ago.
                Ok(_) | Err(Error::Unread) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        Ok(Some(head))
    }

    /// The newest record begun of those whose slots read.
    async fn scan(&mut self) -> Result<Option<Begun>, Error<C::Error>> {
        let mut head: Option<Begun> = None;
        // The last number each slot can have: asked for the newest there, neither copy hides it.
        for seq in (0..self.index.ring.slots()).map(|n| u32::MAX.saturating_sub(n)) {
            match self.index.begun(seq).await {
                Ok(Some(b)) if head.is_none_or(|h| b.seq > h.seq) => head = Some(b),
                Ok(_) | Err(Error::Unread) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(head)
    }

    /// The numbers records held may have, that of one past the newest that does not read among them,
    /// or `None` before the first.
    #[must_use]
    pub fn numbers(&self) -> Option<RangeInclusive<u32>> {
        let (tail, seq) = self.head.map_or((1, 0), |h| (h.tail, h.seq));
        let last = seq.saturating_add(u32::from(self.newer == Newer::Unread));
        (tail <= last).then_some(tail..=last)
    }

    /// Whether record `seq` from unit `start` has not been let go.
    pub(crate) fn is_kept(&self, seq: u32, start: u32) -> bool {
        self.numbers().is_some_and(|all| all.contains(&seq))
            && self.head.is_none_or(|h| !h.is_over(seq, start))
    }

    /// [`Error::NoSuchRecord`] for one let go, or of an area claimed anew since.
    pub(crate) fn is_held(&self, r: &Record) -> Result<(), Error<C::Error>> {
        if r.whose == self.index.whose() && self.is_kept(r.seq, r.run.start) {
            Ok(())
        } else {
            Err(Error::NoSuchRecord)
        }
    }

    /// Record `seq`, or `None` for one let go, never begun, never finished or being written.
    ///
    /// # Errors
    ///
    /// The card's, or [`Error::Unread`] for one that may be held and does not read.
    pub async fn record(&mut self, seq: u32) -> Result<Option<Record>, Error<C::Error>> {
        if !self.numbers().is_some_and(|all| all.contains(&seq)) || self.turns.live() == Some(seq) {
            return Ok(None);
        }
        let Some(slot) = self.index.slot(seq).await? else {
            // One past the head is there, by its marks.
            let newer = self.head.is_none_or(|h| seq > h.seq);
            return if newer { Err(Error::Unread) } else { Ok(None) };
        };
        let Intent { run, of, .. } = slot.begun.intent;
        if !self.is_kept(seq, run.start) {
            return Ok(None);
        }
        let (run, len, crc, what) = match (of, slot.commit) {
            (Of::Workout(_), Says::Unread) => return Err(Error::Unread),
            (Of::Workout(header), Says::Is(Committed { finish: Finish::Workout(c), .. })) => {
                let Commit { fit_len, fit_crc, raw, facts } = c;
                (run, fit_len, fit_crc, What::Workout { header, facts, raw })
            }
            (Of::Workout(_) | Of::Nothing, _) => return Ok(None),
            (
                Of::Capture(capture),
                Says::Is(Committed { run, finish: Finish::Capture { len, crc, duration }, .. }),
            ) => (run, len, crc, What::Capture { capture, end: End::Closed { duration } }),
            (Of::Capture(capture), _) => {
                let Some(c) = self.last_chunk(&slot.begun).await? else { return Ok(None) };
                let run = Run { units: stream_units(c.n.saturating_add(1)), ..run };
                let len = c.n.saturating_mul(UNIT_BYTES).saturating_add(c.len);
                (run, len, c.so_far, What::Capture { capture, end: End::Cut })
            }
        };
        let exported = slot.exported.is_some_and(|copied| copied >= len);
        Ok(Some(Record { seq, len, crc, exported, what, run, whose: self.index.whose() }))
    }

    /// Whose workout record `seq` was begun for, if one of its intents says, for one that does not read
    /// ([`Self::record`]).
    ///
    /// # Errors
    ///
    /// The card's.
    pub async fn header(&mut self, seq: u32) -> Result<Option<Header>, Error<C::Error>> {
        match self.index.intent(seq).await {
            Ok(Some(Begun { intent: Intent { run, of: Of::Workout(header), .. }, .. })) => {
                Ok(self.is_kept(seq, run.start).then_some(header))
            }
            Ok(_) | Err(Error::Unread) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The last chunk marked of the cut capture `b` began, past any whose data is not what its mark
    /// tells of; `None` if there is none.
    async fn last_chunk(&mut self, b: &Begun) -> Result<Option<Chunk>, Error<C::Error>> {
        let marks = self.index.marks(b).await?;
        let mut last = marks.last;
        while let Some(c) = last {
            // Data that does not read is for who reads it to find.
            if self.index.holds(b.intent.run.start, &c).await? != Holding::Other {
                return Ok(Some(c));
            }
            last = self.index.marked_before(b, c.n).await?;
        }
        if marks.last.is_none() && marks.used > 0 {
            return Err(Error::Unread);
        }
        Ok(None)
    }

    /// The next look of `search`, at one record: what it comes to, once it does.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Unclaimed`], or [`Error::Unread`] if one that does not read may be
    /// it.
    pub async fn holds_step(
        &mut self,
        search: &mut Search,
    ) -> Result<Option<Holds>, Error<C::Error>> {
        self.settle().await?;
        let Some(h) = self.head else { return Ok(Some(Holds::No)) };
        let seq = search.at.unwrap_or(h.seq);
        if seq < h.tail || seq == 0 {
            return search.end().map(Some);
        }
        match self.index.intent(seq).await {
            Ok(Some(b)) if b.intent.of == Of::Workout(search.header) => {
                match self.record(seq).await {
                    Ok(Some(r)) => return Ok(Some(Holds::Record(r))),
                    Ok(None) => {}
                    Err(Error::Unread) => search.begun = search.begun.or(Some(seq)),
                    Err(e) => return Err(e),
                }
            }
            Ok(_) => {}
            Err(Error::Unread) => match self.index.finished_as(seq, search.header).await? {
                Says::Is((Committed { run, finish: Finish::Workout(c), .. }, copied))
                    if self.is_kept(seq, run.start) =>
                {
                    return Ok(Some(Holds::Record(Record {
                        seq,
                        len: c.fit_len,
                        crc: c.fit_crc,
                        exported: copied.is_some_and(|copied| copied >= c.fit_len),
                        what: What::Workout { header: search.header, facts: c.facts, raw: c.raw },
                        run,
                        whose: self.index.whose(),
                    })));
                }
                Says::Is(_) | Says::Not => {}
                Says::Unread => search.unread = true,
            },
            Err(e) => return Err(e),
        }
        search.at = Some(seq.saturating_sub(1));
        Ok(None)
    }

    /// Keeps record `seq` and those after it from being let go while the pin is there.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchRecord`] for one that is not held, or [`Error::InUse`] while `reader` has
    /// another pin.
    pub fn pin(&mut self, reader: Reader, seq: u32) -> Result<Pin, Error<C::Error>> {
        if !self.numbers().is_some_and(|all| all.contains(&seq)) {
            return Err(Error::NoSuchRecord);
        }
        self.turns.pin(reader, seq).ok_or(Error::InUse)
    }

    /// Units from the end of the head's run round to `unit`.
    fn ahead(&self, head: &Head, unit: u32) -> u32 {
        match unit.checked_sub(head.run.end()) {
            Some(d) => d,
            None => self.index.ring.units().saturating_sub(head.run.end()).saturating_add(unit),
        }
    }

    /// What fits before a record not exported is let go, looking from record `seq` on; or, if that
    /// one does not tell, the next to look at.
    pub(crate) async fn room_step(
        &mut self,
        seq: u32,
    ) -> Result<ControlFlow<Room, u32>, Error<C::Error>> {
        let (units, slots) = (self.index.ring.units(), self.index.ring.slots());
        let all = Room { units, records: slots };
        let Some(h) = self.head else { return Ok(ControlFlow::Break(all)) };
        let seq = seq.max(h.tail);
        if seq > h.seq {
            return Ok(ControlFlow::Break(all));
        }
        if self.turns.live() != Some(seq) {
            match self.record(seq).await {
                Ok(None | Some(Record { exported: true, .. })) => {
                    let next = seq.checked_add(1);
                    return Ok(next.map_or(ControlFlow::Break(all), ControlFlow::Continue));
                }
                Ok(_) | Err(Error::Unread) => {}
                Err(e) => return Err(e),
            }
        }
        let units = match self.index.start(seq).await {
            // A run does not wrap: past the end of the data it starts at the first unit.
            Ok(Some(start)) => match start.checked_sub(h.run.end()) {
                Some(between) => between,
                None => units.saturating_sub(h.run.end()).max(start),
            },
            Ok(None) | Err(Error::Unread) => 0,
            Err(e) => return Err(e),
        };
        let records = slots.saturating_sub(h.seq.saturating_sub(seq)).saturating_sub(1);
        Ok(ControlFlow::Break(Room { units, records }))
    }

    /// Where the next record of `units` goes, what is then the oldest, and how many go that may
    /// have been held and not exported.
    async fn plan(&mut self, units: u32) -> Result<(Head, u32), Error<C::Error>> {
        let Some(h) = self.head else {
            return Ok((Head { seq: 1, run: Run { start: 0, units }, tail: 1 }, 0));
        };
        let seq = h.seq.checked_add(1).ok_or(Error::Spent)?;
        let (all, start) = (self.index.ring.units(), h.run.end());
        let fits = start.checked_add(units).is_some_and(|end| end <= all);
        let run = Run { start: if fits { start } else { 0 }, units };
        let reach = if fits { units } else { all.saturating_sub(start).saturating_add(units) };
        let oldest = seq.saturating_sub(self.index.ring.slots().saturating_sub(1));
        let (mut tail, mut lost) = (h.tail, 0u32);
        while tail <= h.seq {
            if tail >= oldest {
                let there = self.index.start(tail).await?;
                let ahead = |start| !h.is_over(tail, start) && self.ahead(&h, start) >= reach;
                if there.is_some_and(ahead) {
                    break;
                }
            }
            lost = lost.saturating_add(self.lose(tail).await?);
            tail = tail.saturating_add(1);
        }
        Ok((Head { seq, run, tail }, lost))
    }

    /// Whether letting go record `seq` loses one, 1 or 0.
    async fn lose(&mut self, seq: u32) -> Result<u32, Error<C::Error>> {
        if self.turns.pinned().is_some_and(|pin| seq >= pin) {
            return Err(Error::Pinned);
        }
        match self.record(seq).await {
            Ok(None | Some(Record { exported: true, .. })) => Ok(0),
            Ok(_) | Err(Error::Unread) => Ok(1),
            Err(e) => Err(e),
        }
    }

    /// Lets go what `head`, as planned, does, and writes the intent that it is the newest record; the
    /// CRC its commit is to hold.
    async fn begin(
        &mut self,
        turn: &Turn,
        head: Head,
        lost: u32,
        of: Of,
    ) -> Result<u32, Error<C::Error>> {
        // What a sector will not take stops nothing here.
        let _ = self.mend().await;
        let _ = self.index.repair().await;
        // Before the write, for this may be dropped in it: what the card may say is let go is not
        // pinned then.
        if let Some(h) = &mut self.head {
            h.tail = head.tail;
        }
        self.dropped = self.dropped.saturating_add(lost);
        let units = if matches!(of, Of::Capture(_)) { 0 } else { head.run.units };
        let intent = Intent { run: Run { units, ..head.run }, tail: head.tail, of };
        let mut crc = self.index.begin(head.seq, intent).await;
        let first = crc.is_ok();
        // The copy serves alone for a sector that says nothing, but not beside another intent.
        if !first && self.index.is_spoiled(self.index.ring.slot(head.seq)).await? {
            crc = self.index.copy(head.seq, intent).await;
        }
        let crc = crc?;
        // The number is taken from here: to try it again could spoil this copy as the other was.
        (self.head, self.newer, self.mended) = (Some(head), Newer::No, false);
        turn.writes(head.seq);
        if first {
            self.index.copy(head.seq, intent).await?;
            self.mended = true;
        }
        Ok(crc)
    }

    /// Gives up the records of which nothing reads; how many. What would write is [`Error::Unread`]
    /// for them, and goes on after this. Their numbers are not used again.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::WrongPart`], [`Error::Unclaimed`], [`Error::Unread`] if no copy of the
    /// superblock says whose the area is, [`Error::Pinned`], [`Error::Spent`] or [`Error::ReadBack`].
    pub async fn give_up_unread(&mut self, turn: Turn) -> Result<u32, Error<C::Error>> {
        self.is_turn(&turn)?;
        self.index.recheck().await?;
        if self.newer != Newer::No {
            self.find_newest().await?;
        }
        // First, for one of the others may have had the newer's slot.
        if self.newer == Newer::Unread && self.turns.pinned().is_some() {
            return Err(Error::Pinned);
        }
        let mut gone = 0u32;
        loop {
            let newer = self.newer == Newer::Unread;
            // The slots from the oldest's on may be those of newer ones that do not read: a commit
            // blanked there would say that one never was, before its number is taken. These go by the
            // tail.
            let mut oldest = newer;
            for seq in self.head.map(|h| h.tail..=h.seq).into_iter().flatten() {
                match self.index.start(seq).await {
                    Ok(start) => oldest &= start.is_none(),
                    Err(Error::Unread) if self.turns.pinned().is_some_and(|pin| seq >= pin) => {
                        return Err(Error::Pinned);
                    }
                    Err(Error::Unread) => {
                        match &mut self.head {
                            Some(h) if oldest => h.tail = seq.saturating_add(1),
                            _ => self.index.blank_commit(seq).await?,
                        }
                        gone = gone.saturating_add(1);
                    }
                    Err(e) => return Err(e),
                }
            }
            if !newer {
                break;
            }
            // Its number is taken before its commit says there was none.
            let (head, lost) = self.plan(1).await?;
            self.begin(&turn, head, lost, Of::Nothing).await?;
            self.index.blank_commit(head.seq).await?;
            gone = gone.saturating_add(1);
            // There may be another after it.
            self.find_newest().await?;
        }
        Ok(gone)
    }

    /// Begins the record of a workout, letting the oldest go as it needs. Its bytes go to
    /// [`Self::write`], and it is held once [`Self::commit`] returns. Others may use the archive
    /// between, but not write a record.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::WrongPart`], [`Error::TooLarge`], [`Error::Pinned`],
    /// [`Error::Unclaimed`], [`Error::Unread`], [`Error::Spent`] or [`Error::ReadBack`]. The turn is
    /// then given back.
    pub async fn draft<'a>(
        &mut self,
        turn: Turn,
        unit: &'a mut Unit,
        new: New,
    ) -> Result<Draft<'a>, Error<C::Error>> {
        self.is_turn(&turn)?;
        if self.index.part == Part::Captures {
            return Err(Error::WrongPart);
        }
        let units = new.units();
        if units == 0 || units > self.index.ring.units() {
            return Err(Error::TooLarge);
        }
        self.settle().await?;
        let (head, lost) = self.plan(units).await?;
        let intent = self.begin(&turn, head, lost, Of::Workout(new.header)).await?;
        Ok(Draft::new(turn, unit, new, self.index.whose(), head, intent, false))
    }

    /// As [`Self::draft`], for the record [`Holds::Unread`] names: nothing is let go or written
    /// over. The bytes are compared with what it holds, and [`Self::commit`] writes its commit
    /// again if they are the same and it will hold, or is [`Error::Differs`]: the workout then needs a
    /// record of its own.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::WrongPart`], [`Error::Unclaimed`], [`Error::Unread`],
    /// [`Error::NoSuchRecord`] or [`Error::Differs`].
    pub async fn confirm<'a>(
        &mut self,
        turn: Turn,
        unit: &'a mut Unit,
        seq: u32,
        new: New,
    ) -> Result<Draft<'a>, Error<C::Error>> {
        self.is_turn(&turn)?;
        self.settle().await?;
        let b = self.index.intent(seq).await?.ok_or(Error::NoSuchRecord)?;
        let Intent { run, tail, of } = b.intent;
        if !self.is_kept(seq, run.start) {
            return Err(Error::NoSuchRecord);
        }
        if (of, run.units) != (Of::Workout(new.header), new.units()) {
            return Err(Error::Differs);
        }
        let head = Head { seq, run, tail };
        Ok(Draft::new(turn, unit, new, self.index.whose(), head, b.crc, true))
    }

    fn is_turn(&self, turn: &Turn) -> Result<(), Error<C::Error>> {
        if turn.is_of(self.turns) {
            Ok(())
        } else {
            Err(Error::WrongPart)
        }
    }

    /// Whether `d` is of this archive still.
    fn is_ours(&self, d: &Draft<'_>) -> Result<(), Error<C::Error>> {
        let newest = self.head.is_some_and(|h| h.seq == d.head.seq);
        let ours = newest || (d.on_card && self.is_kept(d.head.seq, d.head.run.start));
        if d.whose == self.index.whose() && ours {
            Ok(())
        } else {
            Err(Error::Lost)
        }
    }

    /// The next of the FIT file's bytes, then of the log's quad-words. After an error, or dropped
    /// before it returns, the draft is good only to drop.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Lost`], or [`Error::Length`] for more than the record was begun with.
    pub async fn write(
        &mut self,
        d: &mut Draft<'_>,
        mut bytes: &[u8],
    ) -> Result<(), Error<C::Error>> {
        self.is_ours(d)?;
        while !bytes.is_empty() {
            if d.sum.fit_left == 0 && d.sum.fit_pad > 0 {
                self.pad(d).await?;
            }
            let left = if d.sum.fit_left > 0 { d.sum.fit_left } else { d.sum.raw_left };
            let n = bytes.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            if n == 0 {
                return Err(Error::Length);
            }
            let (now, rest) = bytes.split_at_checked(n).ok_or(Error::Length)?;
            self.put(d, now).await?;
            bytes = rest;
        }
        Ok(())
    }

    /// Fills the unit with zeros and writes it, if it holds anything.
    async fn pad(&mut self, d: &mut Draft<'_>) -> Result<(), Error<C::Error>> {
        const ZEROS: [u8; 64] = [0; 64];
        while d.filled > 0 {
            let n = (UNIT_BYTES as usize).saturating_sub(d.filled).min(ZEROS.len());
            self.put(d, ZEROS.get(..n).unwrap_or_default()).await?;
        }
        Ok(())
    }

    async fn put(&mut self, d: &mut Draft<'_>, mut bytes: &[u8]) -> Result<(), Error<C::Error>> {
        loop {
            // Full still, if the write before failed.
            if d.filled == UNIT_BYTES as usize {
                self.flush(d).await?;
            }
            if bytes.is_empty() {
                return Ok(());
            }
            let (now, rest) =
                bytes.split_at_checked(fill(d.unit, d.filled, bytes)).ok_or(Error::Length)?;
            d.sum.add(now);
            bytes = rest;
            d.filled = d.filled.saturating_add(now.len());
        }
    }

    /// Writes the unit of `d`, which is full.
    async fn flush(&mut self, d: &mut Draft<'_>) -> Result<(), Error<C::Error>> {
        if d.written >= d.head.run.units {
            return Err(Error::Length);
        }
        if !d.on_card {
            let at = d.head.run.start.saturating_add(d.written);
            self.index.write(at, d.unit).await?;
        }
        d.written = d.written.saturating_add(1);
        d.filled = 0;
        Ok(())
    }

    /// Reads the next unit of `d` back, once all its bytes are given; whether that was the last.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Lost`], [`Error::Length`] for fewer bytes than the record was begun
    /// with, [`Error::Changed`] for other quad-words than it was, or for a record being confirmed
    /// [`Error::Differs`].
    pub async fn verify(&mut self, d: &mut Draft<'_>) -> Result<bool, Error<C::Error>> {
        self.is_ours(d)?;
        if d.sum.fit_left > 0 || d.sum.raw_left > 0 {
            return Err(Error::Length);
        }
        self.pad(d).await?;
        if d.sum.crcs().1 != d.new.raw.crc {
            return Err(Error::Changed);
        }
        if d.verified < d.head.run.units {
            let at = d.head.run.start.saturating_add(d.verified);
            if let Err(e) = self.index.read_unit(at, d.unit).await {
                let at = at.saturating_mul(UNIT_SECTORS);
                let dead = d.on_card && self.index.is_dead(at, &mut d.unit[..]).await;
                return Err(if dead { Error::Differs } else { Error::Card(e) });
            }
            for s in d.unit.iter() {
                d.back.add(&s.0);
            }
            d.verified = d.verified.saturating_add(1);
        }
        Ok(d.verified == d.head.run.units)
    }

    /// Commits `d`, all of it read back; its number.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Lost`], [`Error::ReadBack`], or for a record being confirmed
    /// [`Error::Differs`].
    pub async fn commit(&mut self, d: Draft<'_>) -> Result<u32, Error<C::Error>> {
        self.is_ours(&d)?;
        let (fit_crc, raw_crc) = d.sum.crcs();
        let whole = d.back.crcs() == (fit_crc, raw_crc) && d.back.padded;
        if d.verified != d.head.run.units || !whole {
            return Err(if d.on_card { Error::Differs } else { Error::ReadBack });
        }
        let New { fit_len, raw, facts, .. } = d.new;
        let commit = Committed {
            intent: d.intent,
            run: d.head.run,
            tail: d.head.tail,
            finish: Finish::Workout(Commit { fit_len, fit_crc, raw, facts }),
        };
        let seq = d.head.seq;
        // One that reads again is not written: a cut could spoil it.
        if d.on_card && matches!(self.index.commit(seq).await?, Says::Is(c) if c.intent == d.intent)
        {
            return Ok(seq);
        }
        let mut done = self.index.finish(seq, commit).await;
        if d.on_card && done.is_err() {
            done = self.index.finish(seq, commit).await;
            // Its sector will not hold it: the workout needs another record.
            if done.is_err() && matches!(self.index.commit(seq).await, Ok(Says::Unread)) {
                return Err(Error::Differs);
            }
        }
        done.map(|()| seq)
    }

    /// Begins a part of a recording, letting the oldest records go only as it reaches them. Its
    /// bytes go to [`Self::grow`], and [`Self::close`] ends it; what was marked by then is kept
    /// if it is dropped instead.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::WrongPart`], [`Error::TooLarge`], [`Error::Pinned`],
    /// [`Error::Unclaimed`], [`Error::Unread`], [`Error::Spent`] or [`Error::ReadBack`]. The turn is
    /// then given back.
    pub async fn open<'a>(
        &mut self,
        turn: Turn,
        units: &'a mut [Unit; 2],
        capture: Capture,
    ) -> Result<Growing<'a>, Error<C::Error>> {
        self.is_turn(&turn)?;
        if self.index.part == Part::Workouts {
            return Err(Error::WrongPart);
        }
        if self.index.ring.units() < stream_units(1) {
            return Err(Error::TooLarge);
        }
        let [unit, back] = units;
        self.settle().await?;
        // Not at an end of the ring that would take only a few chunks.
        let least = stream_units(UNIT_SECTORS).min(self.index.ring.units());
        let (mut head, lost) = self.plan(least).await?;
        head.run.units = stream_units(1);
        let intent = self.begin(&turn, head, lost, Of::Capture(capture)).await?;
        Ok(Growing {
            turn: Some(turn),
            unit,
            back,
            seq: head.seq,
            start: head.run.start,
            whose: self.index.whose(),
            intent,
            clear: 0,
            chunks: 0,
            len: 0,
            filled: 0,
            closing: false,
            so_far: u32::MAX,
        })
    }

    /// Takes the next of the capture's bytes; how many it took, a unit's at most. None of some
    /// means its run is as long as one may be, or has come to the end of the ring: it is to be
    /// closed, and gone on with in its next part. After an error, or dropped before it returns, it
    /// took none, and what could not be written is tried again by the next call: after
    /// [`Error::Pinned`], once [`Turns::unpinned`] resolves. What it took is on the card only as far
    /// as [`Growing::kept`].
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Lost`], [`Error::Pinned`], [`Error::Unread`] or [`Error::ReadBack`].
    pub async fn grow(
        &mut self,
        g: &mut Growing<'_>,
        bytes: &[u8],
    ) -> Result<usize, Error<C::Error>> {
        self.is_growing(g)?;
        if g.filled == UNIT_BYTES as usize {
            self.mark(g).await?;
        }
        // After a commit that may be on the card only the close is left.
        let (run, ring) = (g.run(), self.index.ring);
        if g.closing || run.units > ring.longest() || run.end() > ring.units() {
            return Ok(0);
        }
        if g.filled == 0 {
            *g.unit = [Sector::ZERO; UNIT_SECTORS as usize];
        }
        let n = fill(g.unit, g.filled, bytes);
        g.filled = g.filled.saturating_add(n);
        Ok(n)
    }

    /// Ends the capture, `duration` seconds after it began, and gives the turn back; its number.
    /// After an error it may be tried again, or dropped: what was marked is kept. It takes no more
    /// bytes once its commit was tried.
    ///
    /// # Errors
    ///
    /// Those of [`Self::grow`], or [`Error::Length`] for one that was given nothing.
    pub async fn close(
        &mut self,
        g: &mut Growing<'_>,
        duration: u32,
    ) -> Result<u32, Error<C::Error>> {
        self.is_growing(g)?;
        if g.filled > 0 {
            self.mark(g).await?;
        }
        let run = Run { start: g.start, units: stream_units(g.chunks) };
        let Some(h) = self.head.filter(|_| g.chunks > 0) else { return Err(Error::Length) };
        let finish = Finish::Capture { len: g.len, crc: !g.so_far, duration };
        let commit = Committed { intent: g.intent, run, tail: h.tail, finish };
        g.closing = true;
        self.index.finish(g.seq, commit).await?;
        self.head = Some(Head { run, ..h });
        g.turn = None;
        Ok(g.seq)
    }

    fn is_growing(&self, g: &Growing<'_>) -> Result<(), Error<C::Error>> {
        let newest = self.head.is_some_and(|h| h.seq == g.seq);
        if g.turn.is_some() && newest && g.whose == self.index.whose() {
            Ok(())
        } else {
            Err(Error::Lost)
        }
    }

    /// Writes the unit as the capture's next chunk, letting go what it reaches, and marks it.
    async fn mark(&mut self, g: &mut Growing<'_>) -> Result<(), Error<C::Error>> {
        let run = g.run();
        let Some(mut h) = self.head else { return Err(Error::Lost) };
        h.run = run;
        let mut lost = 0u32;
        while run.end() > g.clear {
            if h.tail >= h.seq {
                g.clear = self.index.ring.units();
                break;
            }
            match self.index.start(h.tail).await? {
                Some(start) if !h.is_over(h.tail, start) => {
                    g.clear = if start < run.end() { self.index.ring.units() } else { start };
                }
                _ => {
                    lost = lost.saturating_add(self.lose(h.tail).await?);
                    h.tail = h.tail.saturating_add(1);
                }
            }
        }
        self.head = Some(h);
        self.dropped = self.dropped.saturating_add(lost);
        let at = g.start.saturating_add(chunk_unit(g.chunks));
        self.index.write(at, g.unit).await?;
        self.index.read_unit(at, g.back).await?;
        if g.back != g.unit {
            return Err(Error::ReadBack);
        }
        let (mut crc, mut so_far, mut left) = (u32::MAX, g.so_far, g.filled);
        for s in g.unit.iter() {
            crc = crc32_continue(crc, &s.0);
            let n = left.min(SECTOR);
            so_far = crc32_continue(so_far, s.0.get(..n).unwrap_or_default());
            left = left.saturating_sub(n);
        }
        let len = u32::try_from(g.filled).unwrap_or(UNIT_BYTES);
        let mark = Chunk { intent: g.intent, n: g.chunks, len, crc: !crc, so_far: !so_far };
        self.index.mark(g.seq, g.start, mark).await?;
        (g.chunks, g.len) = (g.chunks.saturating_add(1), g.len.saturating_add(len));
        (g.filled, g.so_far) = (0, so_far);
        Ok(())
    }

    /// Marks `record`'s file, as long as it says, copied off the watch: it may go without asking.
    /// Marking it again does nothing.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Unclaimed`], [`Error::Unread`], [`Error::NoSuchRecord`],
    /// [`Error::Differs`] if more of a cut capture reads than was copied, or [`Error::ReadBack`].
    pub async fn mark_exported(&mut self, record: &Record) -> Result<(), Error<C::Error>> {
        self.settle().await?;
        self.is_held(record)?;
        let now = self.record(record.seq).await?.ok_or(Error::NoSuchRecord)?;
        if now.exported {
            return Ok(());
        }
        if now.len > record.len || now.run.start != record.run.start {
            return Err(Error::Differs);
        }
        self.index.mark_exported(record.seq, record.len).await
    }

    /// Reads `out` from sector `from` of `record`'s file, or of a workout's quad-words if `raw`;
    /// past the end of either is an error.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::NoSuchRecord`] for one let go since, or [`Error::Length`].
    pub async fn read(
        &mut self,
        record: &Record,
        raw: bool,
        mut from: u32,
        mut out: &mut [Sector],
    ) -> Result<(), Error<C::Error>> {
        self.is_held(record)?;
        let file = units_of(record.len);
        let (capture, first, units) = match record.what {
            What::Workout { raw: Raw { len, .. }, .. } if raw => (false, file, units_of(len)),
            What::Workout { .. } => (false, 0, file),
            What::Capture { .. } => (true, 0, if raw { 0 } else { file }),
        };
        let n = u32::try_from(out.len()).map_err(|_| Error::Length)?;
        if from.checked_add(n).is_none_or(|end| end > units.saturating_mul(UNIT_SECTORS)) {
            return Err(Error::Length);
        }
        let start = record.run.start.saturating_add(first).saturating_mul(UNIT_SECTORS);
        if !capture {
            return Ok(self.index.read(start.saturating_add(from), out).await?);
        }
        while !out.is_empty() {
            let (chunk, sector) =
                (from.wrapping_div(UNIT_SECTORS), from.wrapping_rem(UNIT_SECTORS));
            let left = usize::try_from(UNIT_SECTORS.saturating_sub(sector)).unwrap_or(0);
            let take = left.min(out.len());
            let (now, rest) =
                core::mem::take(&mut out).split_at_mut_checked(take).ok_or(Error::Length)?;
            let at = chunk_unit(chunk).saturating_mul(UNIT_SECTORS).saturating_add(sector);
            self.index.read(start.saturating_add(at), now).await?;
            from = from.saturating_add(u32::try_from(take).unwrap_or(u32::MAX));
            out = rest;
        }
        Ok(())
    }

    /// Reads `record`'s file from its byte `from` into `out`; how many there were, fewer only at
    /// its end. The archive need not be held from one read to the next.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::NoSuchRecord`] for one let go since, or [`Error::Unread`] for bytes that
    /// do not read on a card that does.
    pub async fn read_at(
        &mut self,
        record: &Record,
        from: u32,
        out: &mut [u8],
    ) -> Result<usize, Error<C::Error>> {
        self.is_held(record)?;
        let left = usize::try_from(record.len.saturating_sub(from)).unwrap_or(usize::MAX);
        let mut rest = out.get_mut(..left.min(out.len())).unwrap_or_default();
        let all = rest.len();
        let mut at = usize::try_from(from).unwrap_or(usize::MAX);
        while !rest.is_empty() {
            let mut s = [Sector::ZERO];
            let sector = u32::try_from(at.wrapping_div(SECTOR)).unwrap_or(u32::MAX);
            match self.read(record, false, sector, &mut s).await {
                Err(Error::Card(_)) if self.index.answers().await => return Err(Error::Unread),
                other => other?,
            }
            let there = s[0].0.get(at.wrapping_rem(SECTOR)..).unwrap_or_default();
            let n = there.len().min(rest.len());
            let (now, later) =
                core::mem::take(&mut rest).split_at_mut_checked(n).ok_or(Error::Length)?;
            now.copy_from_slice(there.get(..n).unwrap_or_default());
            at = at.saturating_add(n);
            rest = later;
        }
        Ok(all)
    }
}

/// Puts what fits of `bytes` in `unit` from its byte `filled`; how many that was.
fn fill(unit: &mut Unit, filled: usize, bytes: &[u8]) -> usize {
    let mut at = filled;
    for piece in unit.iter_mut().skip(filled.wrapping_div(SECTOR)) {
        let from = at.saturating_sub(filled);
        let to = piece.0.get_mut(at.wrapping_rem(SECTOR)..).unwrap_or_default();
        let rest = bytes.get(from..).unwrap_or_default();
        let n = to.len().min(rest.len());
        to.get_mut(..n).unwrap_or_default().copy_from_slice(rest.get(..n).unwrap_or_default());
        at = at.saturating_add(n);
    }
    at.saturating_sub(filled)
}

/// A record to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct New {
    pub header: Header,
    pub facts: Facts,
    /// The FIT file's length.
    pub fit_len: u32,
    /// The log's quad-words, as read before the first is written: the log held the activity still if
    /// what is written after the FIT file is the same.
    pub raw: Raw,
}

impl New {
    fn units(&self) -> u32 {
        units_of(self.fit_len).saturating_add(units_of(self.raw.len))
    }
}

/// The CRCs of a run's bytes, and whether what pads each part is zero.
#[derive(Clone, Copy, Debug)]
struct Sum {
    fit: u32,
    raw: u32,
    fit_left: u32,
    fit_pad: u32,
    raw_left: u32,
    padded: bool,
}

impl Sum {
    fn new(new: &New) -> Self {
        let pad = units_of(new.fit_len).saturating_mul(UNIT_BYTES).saturating_sub(new.fit_len);
        Self {
            fit: u32::MAX,
            raw: u32::MAX,
            fit_left: new.fit_len,
            fit_pad: pad,
            raw_left: new.raw.len,
            padded: true,
        }
    }

    fn add(&mut self, mut bytes: &[u8]) {
        let mut take = |left: &mut u32| {
            let n = bytes.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
            let (head, rest) = bytes.split_at_checked(n).unwrap_or((bytes, &[]));
            bytes = rest;
            *left = left.saturating_sub(u32::try_from(n).unwrap_or(u32::MAX));
            head
        };
        self.fit = crc32_continue(self.fit, take(&mut self.fit_left));
        let pad = take(&mut self.fit_pad);
        self.raw = crc32_continue(self.raw, take(&mut self.raw_left));
        self.padded &= pad.iter().chain(bytes).all(|&b| b == 0);
    }

    /// The CRCs of the FIT file and of the quad-words.
    fn crcs(&self) -> (u32, u32) {
        (!self.fit, !self.raw)
    }
}

/// A workout's record being written, with the turn to. Dropped before it is committed, it is never
/// held.
#[derive(Debug)]
pub struct Draft<'a> {
    _turn: Turn,
    unit: &'a mut Unit,
    new: New,
    whose: (AreaId, Part),
    /// Its number, its run and the oldest left.
    head: Head,
    intent: u32,
    /// Its bytes are on the card, to be compared and not written.
    on_card: bool,
    /// Units written, and those read back.
    written: u32,
    verified: u32,
    /// Bytes in `unit`.
    filled: usize,
    sum: Sum,
    back: Sum,
}

impl<'a> Draft<'a> {
    fn new(
        turn: Turn,
        unit: &'a mut Unit,
        new: New,
        whose: (AreaId, Part),
        head: Head,
        intent: u32,
        on_card: bool,
    ) -> Self {
        *unit = [Sector::ZERO; UNIT_SECTORS as usize];
        let sum = Sum::new(&new);
        Self {
            _turn: turn,
            unit,
            new,
            whose,
            head,
            intent,
            on_card,
            written: 0,
            verified: 0,
            filled: 0,
            sum,
            back: sum,
        }
    }
}

/// A part of a recording being written, with the turn to.
///
/// Its run is taken a unit at a time, each a chunk. Before every few chunks is a unit of their
/// marks, a sector each, written once the chunk has been read back: a cut costs what was not yet
/// marked and nothing before it. The oldest records are let go only as the run reaches them.
#[derive(Debug)]
pub struct Growing<'a> {
    /// Until it is closed.
    turn: Option<Turn>,
    unit: &'a mut Unit,
    /// What the card says a chunk is.
    back: &'a mut Unit,
    seq: u32,
    start: u32,
    whose: (AreaId, Part),
    intent: u32,
    /// The run may come to this unit without letting a record go.
    clear: u32,
    /// Chunks marked, and their bytes.
    chunks: u32,
    len: u32,
    /// Bytes in the unit.
    filled: usize,
    /// Its commit may have been written.
    closing: bool,
    so_far: u32,
}

impl Growing<'_> {
    /// The number it will have.
    #[must_use]
    pub fn seq(&self) -> u32 {
        self.seq
    }

    /// How many of the bytes it was given are kept if it is dropped or cut, the last chunk of them
    /// only while its mark reads. Those after them are to be given to the next part. After an error a
    /// chunk more may be kept: [`Archive::record`] tells, once it is dropped.
    #[must_use]
    pub fn kept(&self) -> u32 {
        self.len
    }

    /// Its run with one chunk more.
    fn run(&self) -> Run {
        Run { start: self.start, units: stream_units(self.chunks.saturating_add(1)) }
    }
}
