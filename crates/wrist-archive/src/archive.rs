use wrist_flash::plan::crc32_continue;

use crate::card::{Card, Sector, Unit, SECTOR};
use crate::index::{self, Begun, Index, Says};
use crate::sector::{is_blank, AreaId, Commit, Committed, Facts, Identity, Intent, Run};
use crate::shape::{units_of, Shape, UNIT_BYTES, UNIT_SECTORS};

/// Slots past the head looked at for a record the search missed.
const PROBES: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Card(E),
    /// The area holds no archive of this watch's.
    Unclaimed,
    /// The area holds an archive in a format this image does not read.
    Version(u8),
    /// The record is larger than the area.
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
    /// The record holds other bytes than those given.
    Differs,
    /// The area has had every number a record can have.
    Spent,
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

/// Whether all `sectors` of an area are zeros or ones, so that a claim there loses nothing.
///
/// # Errors
///
/// The card's.
pub async fn blank<C: Card>(card: &mut C, sectors: u32, unit: &mut Unit) -> Result<bool, C::Error> {
    let mut at = 0;
    while at < sectors {
        let left = sectors.saturating_sub(at).min(UNIT_SECTORS);
        let Some(part) = usize::try_from(left).ok().and_then(|n| unit.get_mut(..n)) else {
            return Ok(false);
        };
        card.read(at, part).await?;
        if !part.iter().all(is_blank) {
            return Ok(false);
        }
        at = at.saturating_add(UNIT_SECTORS);
        embassy_futures::yield_now().await;
    }
    Ok(true)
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

/// A committed record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    /// Its number, never used again in this area.
    pub seq: u32,
    pub identity: Identity,
    pub commit: Commit,
    /// Whether its file has been copied off the watch.
    pub exported: bool,
    pub(crate) run: Run,
}

/// What a list comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    Record(Record),
    /// This one does not read now, and may be held.
    Unread(u32),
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
}

/// What can be archived before a record not exported is let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// The most that one record can have.
    pub units: u32,
    pub records: u32,
}

/// Whether there may be a record newer than the head, neither copy of whose intent says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Newer {
    No,
    /// One never finished, by its commit: it may have written over the oldest.
    Unfinished,
    Unread,
}

/// An archive on its card.
#[derive(Debug)]
pub struct Archive<C: Card> {
    pub(crate) index: Index<C>,
    head: Option<Head>,
    newer: Newer,
    /// Whether both copies of the head's intent are known to be whole.
    mended: bool,
    dropped: u32,
}

impl<C: Card> Archive<C> {
    /// Reads the archive in the area at `place`, `sectors` long. Only reads.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Unclaimed`], [`Error::Unread`] or [`Error::Version`].
    pub async fn mount(card: C, place: u32, sectors: u32) -> Result<Self, Error<C::Error>> {
        let index = Index::open(card, place, sectors).await?;
        let mut a = Self { index, head: None, newer: Newer::No, mended: false, dropped: 0 };
        (a.head, a.newer) = a.find_head().await?;
        Ok(a)
    }

    /// Before anything is written: the area is this archive's still, and the head the newest record.
    async fn settle(&mut self) -> Result<(), Error<C::Error>> {
        self.index.recheck().await?;
        if self.newer != Newer::No {
            let (head, newer) = self.find_head().await?;
            if newer == Newer::Unread {
                return Err(Error::Unread);
            }
            (self.head, self.newer, self.mended) = (head, newer, false);
        }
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
        self.index.shape
    }

    /// The card, given back.
    pub fn into_inner(self) -> C {
        self.index.into_inner()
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
        let mended = self.mend().await?;
        Ok(self.index.repair().await? || mended)
    }

    /// Lets go the records a newer one, never finished, wrote over. It wrote from the end of the
    /// head's run or from the first unit, in order, so the first whole record from each ends it.
    async fn let_go_overwritten(&mut self, unit: &mut Unit) -> Result<(), Error<C::Error>> {
        let Some(mut h) = self.head else { return Ok(()) };
        let mut whole = [false; 2];
        for seq in h.tail..=h.seq {
            let r = match self.record(seq).await {
                Ok(Some(r)) => r,
                Ok(None) | Err(Error::Unread) => continue,
                Err(e) => return Err(e),
            };
            let [after, from_first] = &mut whole;
            let found = if r.run.start >= h.run.end() { after } else { from_first };
            if *found {
                continue;
            }
            let Commit { fit_len, fit_crc, raw_len, raw_crc, facts } = r.commit;
            let new = New { identity: r.identity, facts, fit_len, raw_len, raw_crc };
            match self.sum(r.run, &new, unit).await {
                Ok(sum) if sum.crcs() == (fit_crc, raw_crc) => *found = true,
                Ok(_) => h.tail = seq.saturating_add(1),
                // Not reading, it does not say it was written over.
                Err((at, _)) if self.index.is_dead(at, unit).await => {}
                Err((_, e)) => return Err(e.into()),
            }
        }
        self.head = Some(h);
        Ok(())
    }

    /// The sum of what `run` holds of `new`, or the unit that does not read.
    async fn sum(&mut self, run: Run, new: &New, out: &mut Unit) -> Result<Sum, (u32, C::Error)> {
        let mut sum = Sum::new(new);
        for unit in run.start..run.end() {
            let at = unit.saturating_mul(UNIT_SECTORS);
            self.index.read(at, &mut out[..]).await.map_err(|e| (unit, e))?;
            for s in out.iter() {
                sum.add(&s.0);
            }
        }
        Ok(sum)
    }

    /// The newest record begun, and whether there may be a newer one. Numbers have no gaps, so only
    /// the next one's slot can tell.
    async fn find_head(&mut self) -> Result<(Option<Head>, Newer), Error<C::Error>> {
        let mut head = match self.search().await? {
            Some(head) => Some(head),
            None => self.scan().await?,
        };
        loop {
            let Some(next) = head.map_or(Some(1), |h| h.seq.checked_add(1)) else {
                return Ok((head, Newer::No));
            };
            let unread = match self.index.intent(next).await {
                Err(Error::Unread) => true,
                other => other.map(|_| false)?,
            };
            // A commit makes up for an intent lost: what its record let go is gone.
            match self.index.commit(next).await? {
                Says::Is(Committed { run, tail, .. }) => {
                    head = Some(Head { seq: next, run, tail });
                }
                _ if !unread => return Ok((head, Newer::No)),
                Says::Not => return Ok((head, Newer::Unfinished)),
                Says::Unread => return Ok((head, Newer::Unread)),
            }
        }
    }

    /// The newest record begun. The slots from the first record's on hold a run of numbers up to
    /// it, then a lap's fewer or nothing: its end is searched for. `None` if the slots are not as
    /// a search needs them, or do not all read.
    async fn search(&mut self) -> Result<Option<Head>, Error<C::Error>> {
        let mut head = match self.index.begun(1).await {
            Ok(Some(first)) => first,
            Ok(None) | Err(Error::Unread) => return Ok(None),
            Err(e) => return Err(e),
        };
        let base = head.seq;
        let (mut last, mut past) = (0, self.index.shape.slots());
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
            match self.index.intent(seq).await {
                Ok(None) => {}
                Ok(Some(_)) | Err(Error::Unread) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        Ok(Some(Head::of(&head)))
    }

    /// The newest record begun of those whose slots read.
    async fn scan(&mut self) -> Result<Option<Head>, Error<C::Error>> {
        let mut head: Option<Head> = None;
        for slot in 0..self.index.shape.slots() {
            match self.index.begun(slot).await {
                Ok(Some(b)) if head.is_none_or(|h| b.seq > h.seq) => head = Some(Head::of(&b)),
                Ok(_) | Err(Error::Unread) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(head)
    }

    /// Record `seq`, or `None` for one let go, never begun or never finished.
    ///
    /// # Errors
    ///
    /// The card's, or [`Error::Unread`] for one that may be held and does not read.
    pub async fn record(&mut self, seq: u32) -> Result<Option<Record>, Error<C::Error>> {
        if self.head.is_none_or(|h| !(h.tail..=h.seq).contains(&seq)) {
            return Ok(None);
        }
        let Some(slot) = self.index.slot(seq).await? else { return Ok(None) };
        let Intent { run, identity, .. } = slot.begun.intent;
        match slot.commit {
            Says::Is(Committed { commit, .. }) => {
                Ok(Some(Record { seq, identity, commit, exported: slot.exported, run }))
            }
            Says::Not => Ok(None),
            Says::Unread => Err(Error::Unread),
        }
    }

    /// The oldest record held after `seq`: from 0, every record in turn, those that do not read
    /// too.
    ///
    /// # Errors
    ///
    /// The card's.
    pub async fn next(&mut self, seq: u32) -> Result<Option<Listed>, Error<C::Error>> {
        let (Some(h), Some(after)) = (self.head, seq.checked_add(1)) else { return Ok(None) };
        for seq in after.max(h.tail)..=h.seq {
            match self.record(seq).await {
                Ok(Some(r)) => return Ok(Some(Listed::Record(r))),
                Ok(None) => {}
                Err(Error::Unread) => return Ok(Some(Listed::Unread(seq))),
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    /// Whether the newest record of the same activity with the same quad-words is held: one a cut
    /// kept from being marked in the log.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Unclaimed`], or [`Error::Unread`] if one that does not read may be
    /// it.
    pub async fn holds(
        &mut self,
        identity: &Identity,
        raw_len: u32,
        raw_crc: u32,
    ) -> Result<Holds, Error<C::Error>> {
        self.settle().await?;
        let Some(h) = self.head else { return Ok(Holds::No) };
        let (mut begun, mut unread) = (None, false);
        for seq in (h.tail..=h.seq).rev() {
            match self.index.intent(seq).await {
                Ok(Some(b)) if b.intent.identity == *identity => {}
                Ok(_) => continue,
                Err(Error::Unread) => {
                    // Its commit may tell that it is another's.
                    unread |= match self.index.commit(seq).await? {
                        Says::Is(Committed { commit: c, .. }) => {
                            (c.raw_len, c.raw_crc) == (raw_len, raw_crc)
                        }
                        Says::Not => false,
                        Says::Unread => true,
                    };
                    continue;
                }
                Err(e) => return Err(e),
            }
            match self.record(seq).await {
                Ok(Some(r)) if (r.commit.raw_len, r.commit.raw_crc) == (raw_len, raw_crc) => {
                    return Ok(Holds::Record(r));
                }
                Ok(_) => {}
                Err(Error::Unread) => begun = begun.or(Some(seq)),
                Err(e) => return Err(e),
            }
        }
        match begun {
            Some(seq) => Ok(Holds::Unread(seq)),
            None if unread => Err(Error::Unread),
            None => Ok(Holds::No),
        }
    }

    /// Units from the end of the head's run round to `unit`.
    fn ahead(&self, head: &Head, unit: u32) -> u32 {
        match unit.checked_sub(head.run.end()) {
            Some(d) => d,
            None => self.index.shape.units().saturating_sub(head.run.end()).saturating_add(unit),
        }
    }

    /// What fits before a record not exported is let go.
    ///
    /// # Errors
    ///
    /// The card's.
    pub async fn room(&mut self) -> Result<Room, Error<C::Error>> {
        let (units, slots) = (self.index.shape.units(), self.index.shape.slots());
        let Some(h) = self.head else { return Ok(Room { units, records: slots }) };
        for seq in h.tail..=h.seq {
            match self.record(seq).await {
                Ok(None | Some(Record { exported: true, .. })) => continue,
                Ok(_) | Err(Error::Unread) => {}
                Err(e) => return Err(e),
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
            return Ok(Room { units, records });
        }
        Ok(Room { units, records: slots })
    }

    /// Where the next record of `units` goes, what is then the oldest, and how many go that may
    /// have been held and not exported.
    async fn plan(&mut self, units: u32) -> Result<(Head, u32), Error<C::Error>> {
        let Some(h) = self.head else {
            return Ok((Head { seq: 1, run: Run { start: 0, units }, tail: 1 }, 0));
        };
        let seq = h.seq.checked_add(1).ok_or(Error::Spent)?;
        let (all, start) = (self.index.shape.units(), h.run.end());
        let fits = start.checked_add(units).is_some_and(|end| end <= all);
        let run = Run { start: if fits { start } else { 0 }, units };
        let reach = if fits { units } else { all.saturating_sub(start).saturating_add(units) };
        let oldest = seq.saturating_add(1).saturating_sub(self.index.shape.slots());
        let (mut tail, mut lost) = (h.tail, 0u32);
        while tail <= h.seq {
            if tail >= oldest {
                let there = self.index.start(tail).await?;
                if there.is_some_and(|start| self.ahead(&h, start) >= reach) {
                    break;
                }
            }
            match self.record(tail).await {
                Ok(None | Some(Record { exported: true, .. })) => {}
                Ok(_) | Err(Error::Unread) => lost = lost.saturating_add(1),
                Err(e) => return Err(e),
            }
            tail = tail.saturating_add(1);
        }
        Ok((Head { seq, run, tail }, lost))
    }

    /// Begins a record of `new`, letting the oldest go as it needs, through `unit`. Its bytes go
    /// to [`Appending::write`], and it is held once [`Appending::finish`] returns.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::TooLarge`], [`Error::Unclaimed`], [`Error::Unread`], [`Error::Spent`]
    /// or [`Error::ReadBack`].
    pub async fn begin<'a>(
        &'a mut self,
        unit: &'a mut Unit,
        new: New,
    ) -> Result<Appending<'a, C>, Error<C::Error>> {
        let units = new.units();
        if units == 0 || units > self.index.shape.units() {
            return Err(Error::TooLarge);
        }
        self.settle().await?;
        if self.newer == Newer::Unfinished {
            self.let_go_overwritten(unit).await?;
        }
        let (head, lost) = self.plan(units).await?;
        // One copy serves, so a card that will not take the other stops nothing.
        let _ = self.mend().await;
        let _ = self.index.repair().await;
        let intent = Intent { run: head.run, tail: head.tail, identity: new.identity };
        let crc = self.index.begin(head.seq, intent).await?;
        // The number is taken from here: to try it again could spoil this copy as the other was.
        (self.head, self.newer, self.mended) = (Some(head), Newer::No, false);
        self.dropped = self.dropped.saturating_add(lost);
        self.index.copy(head.seq, intent).await?;
        self.mended = true;
        Ok(Appending::new(self, unit, new, head, crc, false))
    }

    /// As [`Self::begin`], for the record [`Holds::Unread`] names: nothing is let go or written over.
    /// The bytes are compared with what it holds, and [`Appending::finish`] writes its commit
    /// again if they are the same, or is [`Error::Differs`]: the workout then needs a record of its
    /// own.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Unclaimed`], [`Error::Unread`], [`Error::NoSuchRecord`] or
    /// [`Error::Differs`].
    pub async fn confirm<'a>(
        &'a mut self,
        unit: &'a mut Unit,
        seq: u32,
        new: New,
    ) -> Result<Appending<'a, C>, Error<C::Error>> {
        self.settle().await?;
        if self.head.is_none_or(|h| !(h.tail..=h.seq).contains(&seq)) {
            return Err(Error::NoSuchRecord);
        }
        let b = self.index.intent(seq).await?.ok_or(Error::NoSuchRecord)?;
        let Intent { run, tail, identity } = b.intent;
        if (identity, run.units) != (new.identity, new.units()) {
            return Err(Error::Differs);
        }
        Ok(Appending::new(self, unit, new, Head { seq, run, tail }, b.crc, true))
    }

    /// Marks record `seq` copied off the watch: it may go without asking. Marking it again does
    /// nothing.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Unclaimed`], [`Error::Unread`], [`Error::NoSuchRecord`], or
    /// [`Error::ReadBack`].
    pub async fn mark_exported(&mut self, seq: u32) -> Result<(), Error<C::Error>> {
        self.settle().await?;
        if self.record(seq).await?.ok_or(Error::NoSuchRecord)?.exported {
            return Ok(());
        }
        self.index.mark_exported(seq).await
    }

    /// Reads `out` from sector `from` of `record`'s FIT file, or of its quad-words if `raw`; past
    /// the end of either is an error.
    ///
    /// # Errors
    ///
    /// The card's, or [`Error::Length`].
    pub async fn read(
        &mut self,
        record: &Record,
        raw: bool,
        from: u32,
        out: &mut [Sector],
    ) -> Result<(), Error<C::Error>> {
        let fit = units_of(record.commit.fit_len);
        let (first, units) = if raw { (fit, units_of(record.commit.raw_len)) } else { (0, fit) };
        let n = u32::try_from(out.len()).map_err(|_| Error::Length)?;
        if from.checked_add(n).is_none_or(|end| end > units.saturating_mul(UNIT_SECTORS)) {
            return Err(Error::Length);
        }
        let unit = record.run.start.saturating_add(first);
        let at = unit.saturating_mul(UNIT_SECTORS).saturating_add(from);
        Ok(self.index.read(at, out).await?)
    }
}

/// A record to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct New {
    pub identity: Identity,
    pub facts: Facts,
    /// The FIT file's length.
    pub fit_len: u32,
    /// The log's quad-words' length and CRC-32, as read before the first is written: the log
    /// held the activity still if what is written after the FIT file has them.
    pub raw_len: u32,
    pub raw_crc: u32,
}

impl New {
    fn units(&self) -> u32 {
        units_of(self.fit_len).saturating_add(units_of(self.raw_len))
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
            raw_left: new.raw_len,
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

/// A record being written. Dropped before it is finished, it is never held.
#[derive(Debug)]
pub struct Appending<'a, C: Card> {
    archive: &'a mut Archive<C>,
    unit: &'a mut Unit,
    new: New,
    /// Its number, its run and the oldest left.
    head: Head,
    intent: u32,
    /// Its bytes are on the card, to be compared and not written.
    on_card: bool,
    /// Units written.
    written: u32,
    /// Bytes in `unit`.
    filled: usize,
    sum: Sum,
}

impl<'a, C: Card> Appending<'a, C> {
    fn new(
        archive: &'a mut Archive<C>,
        unit: &'a mut Unit,
        new: New,
        head: Head,
        intent: u32,
        on_card: bool,
    ) -> Self {
        *unit = [Sector::ZERO; UNIT_SECTORS as usize];
        let sum = Sum::new(&new);
        Self { archive, unit, new, head, intent, on_card, written: 0, filled: 0, sum }
    }

    /// The next of the FIT file's bytes, then of the log's quad-words.
    ///
    /// # Errors
    ///
    /// The card's, or [`Error::Length`] for more than the record was begun with.
    pub async fn write(&mut self, mut bytes: &[u8]) -> Result<(), Error<C::Error>> {
        while !bytes.is_empty() {
            if self.sum.fit_left == 0 && self.sum.fit_pad > 0 {
                self.pad().await?;
            }
            let left = if self.sum.fit_left > 0 { self.sum.fit_left } else { self.sum.raw_left };
            let n = bytes.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            if n == 0 {
                return Err(Error::Length);
            }
            let (now, rest) = bytes.split_at_checked(n).ok_or(Error::Length)?;
            self.put(now).await?;
            bytes = rest;
        }
        Ok(())
    }

    /// Fills the unit with zeros and writes it, if it holds anything.
    async fn pad(&mut self) -> Result<(), Error<C::Error>> {
        const ZEROS: [u8; 64] = [0; 64];
        while self.filled > 0 {
            let n = (UNIT_BYTES as usize).saturating_sub(self.filled).min(ZEROS.len());
            self.put(ZEROS.get(..n).unwrap_or_default()).await?;
        }
        Ok(())
    }

    async fn put(&mut self, mut bytes: &[u8]) -> Result<(), Error<C::Error>> {
        while !bytes.is_empty() {
            let (sector, at) = (self.filled.wrapping_div(SECTOR), self.filled.wrapping_rem(SECTOR));
            let room =
                self.unit.get_mut(sector).and_then(|s| s.0.get_mut(at..)).unwrap_or_default();
            let n = room.len().min(bytes.len());
            let (now, rest) = bytes.split_at_checked(n).ok_or(Error::Length)?;
            room.get_mut(..n).unwrap_or_default().copy_from_slice(now);
            self.sum.add(now);
            bytes = rest;
            self.filled = self.filled.saturating_add(n);
            if self.filled == UNIT_BYTES as usize {
                if self.written >= self.head.run.units {
                    return Err(Error::Length);
                }
                if !self.on_card {
                    let at = self.head.run.start.saturating_add(self.written);
                    self.archive.index.write(at, self.unit).await?;
                }
                self.written = self.written.saturating_add(1);
                self.filled = 0;
            }
        }
        Ok(())
    }

    /// Reads the whole run back and commits the record; its number.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Length`] for fewer bytes than the record was begun with,
    /// [`Error::Changed`] for other quad-words than it was, [`Error::ReadBack`], or for a record
    /// being confirmed [`Error::Differs`].
    pub async fn finish(mut self) -> Result<u32, Error<C::Error>> {
        if self.sum.fit_left > 0 || self.sum.raw_left > 0 {
            return Err(Error::Length);
        }
        self.pad().await?;
        let (fit_crc, raw_crc) = self.sum.crcs();
        if raw_crc != self.new.raw_crc {
            return Err(Error::Changed);
        }
        let back = match self.archive.sum(self.head.run, &self.new, self.unit).await {
            Ok(back) => back,
            Err((at, e)) => {
                let dead = self.on_card && self.archive.index.is_dead(at, self.unit).await;
                return Err(if dead { Error::Differs } else { Error::Card(e) });
            }
        };
        if back.crcs() != (fit_crc, raw_crc) || !back.padded {
            return Err(if self.on_card { Error::Differs } else { Error::ReadBack });
        }
        let New { fit_len, raw_len, facts, .. } = self.new;
        let commit = Committed {
            intent: self.intent,
            run: self.head.run,
            tail: self.head.tail,
            commit: Commit { fit_len, fit_crc, raw_len, raw_crc, facts },
        };
        self.archive.index.finish(self.head.seq, commit).await?;
        Ok(self.head.seq)
    }
}
