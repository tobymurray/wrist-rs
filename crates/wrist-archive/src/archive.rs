use wrist_flash::plan::crc32_continue;

use crate::card::{Card, Sector, Unit, SECTOR};
use crate::sector::{
    crc_of, decode, encode, superblock, AreaId, Commit, Entry, Facts, Identity, Intent, Read, Run,
};
use crate::shape::{units_of, Shape, SUPERBLOCKS, UNIT_BYTES, UNIT_SECTORS};

/// Slots past the head looked at for a record the search missed.
const PROBES: u32 = 8;

/// Each copy of the superblock, and the other.
const COPIES: [(u32, u32); 2] =
    [(SUPERBLOCKS[0], SUPERBLOCKS[1]), (SUPERBLOCKS[1], SUPERBLOCKS[0])];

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
    /// Zeros or ones where the superblocks go.
    Blank,
    /// Something else's.
    Other,
}

/// What the area at `place`, `sectors` long, holds. Only reads.
///
/// # Errors
///
/// The card's.
pub async fn look<C: Card>(card: &mut C, place: u32, sectors: u32) -> Result<Found, C::Error> {
    let mut blank = true;
    let mut version = None;
    for (at, other) in COPIES {
        let Some(s) = read_or_dead(card, at, &[other]).await? else {
            blank = false;
            continue;
        };
        match superblock(&s, place, sectors) {
            Ok((area, _)) => return Ok(Found::Archive(area)),
            Err(_) if at == SUPERBLOCKS[0] && foreign(&s) => return Ok(Found::Other),
            Err(v) => version = version.or(v),
        }
        blank &= s == Sector::ZERO || s == Sector([0xFF; SECTOR]);
    }
    Ok(match version {
        Some(v) => Found::Version(v),
        None if blank => Found::Blank,
        None => Found::Other,
    })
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
        if !part.iter().all(|s| *s == Sector::ZERO || *s == Sector([0xFF; SECTOR])) {
            return Ok(false);
        }
        at = at.saturating_add(UNIT_SECTORS);
        embassy_futures::yield_now().await;
    }
    Ok(true)
}

/// Sector `at`, or `None` if it does not read while the card does: it failed twice, and one of
/// `others` read between. A card that is away is an error, never a sector that holds nothing.
async fn read_or_dead<C: Card>(
    card: &mut C,
    at: u32,
    others: &[u32],
) -> Result<Option<Sector>, C::Error> {
    let mut s = [Sector::ZERO];
    let Err(e) = card.read(at, &mut s).await else { return Ok(Some(s[0])) };
    let mut answers = false;
    for &other in others {
        let mut o = [Sector::ZERO];
        if card.read(other, &mut o).await.is_ok() {
            answers = true;
            break;
        }
    }
    if !answers {
        return Err(e);
    }
    Ok(card.read(at, &mut s).await.is_ok().then_some(s[0]))
}

/// The archive the superblock's copies say the area at `place` holds, the copy that does not
/// read as the other does, and whether one was taken for dead: none is if `strict`.
async fn superblocks<C: Card>(
    card: &mut C,
    place: u32,
    sectors: u32,
    strict: bool,
) -> Result<(AreaId, Shape, Option<u32>, bool), Error<C::Error>> {
    let (mut found, mut spoiled, mut version, mut doubt) = (None, None, None, false);
    for (at, other) in COPIES {
        let read = if strict {
            let mut s = [Sector::ZERO];
            card.read(at, &mut s).await?;
            Some(s[0])
        } else {
            read_or_dead(card, at, &[other]).await?
        };
        let Some(s) = read else {
            (spoiled, doubt) = (Some(at), true);
            continue;
        };
        match (superblock(&s, place, sectors), found) {
            (Ok(this), None) => found = Some(this),
            (Ok(this), Some(first)) if this == first => {}
            (Err(Some(v)), _) => version = Some(v),
            (Err(None), _) if at == SUPERBLOCKS[0] && foreign(&s) => return Err(Error::Unclaimed),
            _ => spoiled = Some(at),
        }
    }
    if let Some(v) = version {
        return Err(Error::Version(v));
    }
    let (area, shape) = found.ok_or(Error::Unclaimed)?;
    Ok((area, shape, spoiled, doubt))
}

/// Whether the area's first sector is some other owner's boot sector or partition table, though a
/// copy of the superblock is left further in.
fn foreign(first: &Sector) -> bool {
    first.0.ends_with(&[0x55, 0xAA])
}

/// Makes the area at `place` an empty archive, whatever it held.
///
/// # Errors
///
/// The card's, or [`Error::ReadBack`].
pub async fn claim<C: Card>(
    card: &mut C,
    place: u32,
    shape: Shape,
    area: AreaId,
) -> Result<(), Error<C::Error>> {
    let s = encode(
        area,
        0,
        &Entry::Superblock { place, sectors: shape.sectors(), slots: shape.slots() },
    );
    for at in SUPERBLOCKS {
        put(card, at, &s).await?;
    }
    Ok(())
}

/// Writes `s` and reads it back.
async fn put<C: Card>(card: &mut C, at: u32, s: &Sector) -> Result<(), Error<C::Error>> {
    card.write(at, core::slice::from_ref(s)).await?;
    let mut back = [Sector::ZERO];
    card.read(at, &mut back).await?;
    if back == [*s] {
        Ok(())
    } else {
        Err(Error::ReadBack)
    }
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

/// The newest record begun, committed or not.
#[derive(Clone, Copy, Debug)]
struct Head {
    seq: u32,
    run: Run,
    /// The oldest record not let go.
    tail: u32,
}

/// What can be archived before a record not exported is let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// The most that one record can have.
    pub units: u32,
    pub records: u32,
}

/// An archive on its card. After an error in writing, mount it again: the card may or may not
/// hold what was being written.
#[derive(Debug)]
pub struct Archive<C: Card> {
    pub(crate) card: C,
    place: u32,
    area: AreaId,
    pub(crate) shape: Shape,
    head: Option<Head>,
    /// The superblock's copy that does not read as the other does.
    spoiled: Option<u32>,
    /// The mount took a sector that did not read for one that holds nothing.
    doubt: bool,
    dropped: u32,
}

impl<C: Card> Archive<C> {
    /// Reads the archive in the area at `place`, `sectors` long. Only reads.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Unclaimed`] or [`Error::Version`].
    pub async fn mount(mut card: C, place: u32, sectors: u32) -> Result<Self, Error<C::Error>> {
        let (area, shape, spoiled, doubt) = superblocks(&mut card, place, sectors, false).await?;
        let mut a = Self { card, place, area, shape, head: None, spoiled, doubt, dropped: 0 };
        a.head = a.find_head(false).await?;
        while a.pass_a_lost_intent(false).await? {}
        Ok(a)
    }

    /// Before anything is written: if the mount took a sector for one that holds nothing, reads
    /// the superblock and finds the head again, and this time every sector must read.
    async fn settle(&mut self) -> Result<(), Error<C::Error>> {
        if !self.doubt {
            return Ok(());
        }
        let sectors = self.shape.sectors();
        let (area, shape, spoiled, _) =
            superblocks(&mut self.card, self.place, sectors, true).await?;
        if (area, shape) != (self.area, self.shape) {
            return Err(Error::Unclaimed);
        }
        let before = self.head;
        self.head = self.find_head(true).await.inspect_err(|_| self.head = before)?;
        while self.pass_a_lost_intent(true).await.inspect_err(|_| self.head = before)? {}
        self.spoiled = spoiled;
        self.doubt = false;
        Ok(())
    }

    #[must_use]
    pub fn area(&self) -> AreaId {
        self.area
    }

    #[must_use]
    pub fn shape(&self) -> Shape {
        self.shape
    }

    /// The card, given back.
    pub fn into_inner(self) -> C {
        self.card
    }

    /// Records let go since the mount that were committed and not exported.
    #[must_use]
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// Writes the superblock's copy that a cut or the card spoiled, if one is; whether it did.
    ///
    /// # Errors
    ///
    /// The card's, or [`Error::ReadBack`].
    pub async fn repair(&mut self) -> Result<bool, Error<C::Error>> {
        self.settle().await?;
        let Some(at) = self.spoiled else { return Ok(false) };
        let (sectors, slots) = (self.shape.sectors(), self.shape.slots());
        put(
            &mut self.card,
            at,
            &encode(self.area, 0, &Entry::Superblock { place: self.place, sectors, slots }),
        )
        .await?;
        self.spoiled = None;
        Ok(true)
    }

    /// Whether record `seq` can have had `run` and left `tail` the oldest.
    fn possible(&self, seq: u32, run: Run, tail: u32) -> bool {
        seq > 0
            && run.units > 0
            && run.start.checked_add(run.units).is_some_and(|end| end <= self.shape.units())
            && seq.checked_sub(tail).is_some_and(|n| n < self.shape.slots())
    }

    /// The intent in `s`, the first sector of the slot `slot_of` goes in, whichever record's it is.
    fn intent_in(&self, s: &Sector, slot_of: u32) -> Option<(u32, Intent)> {
        match decode(s) {
            Read::Ours { area, seq, entry: Entry::Intent(i) }
                if area == self.area
                    && self.shape.slot(seq) == self.shape.slot(slot_of)
                    && self.possible(seq, i.run, i.tail) =>
            {
                Some((seq, i))
            }
            _ => None,
        }
    }

    /// The index's sector `at` as the head is found, or `None` for one that does not read, unless
    /// `strict`: it holds nothing.
    async fn index(&mut self, at: u32, strict: bool) -> Result<Option<Sector>, C::Error> {
        if strict {
            let mut s = [Sector::ZERO];
            self.card.read(at, &mut s).await?;
            return Ok(Some(s[0]));
        }
        let s = read_or_dead(&mut self.card, at, &SUPERBLOCKS).await?;
        self.doubt |= s.is_none();
        Ok(s)
    }

    /// Takes the record after the head as the head if its commit is there without its intent: what
    /// it let go is gone. Whether it did.
    async fn pass_a_lost_intent(&mut self, strict: bool) -> Result<bool, C::Error> {
        let Some(next) = self.head.map_or(Some(1), |h| h.seq.checked_add(1)) else {
            return Ok(false);
        };
        let s = self.index(self.shape.slot(next).saturating_add(1), strict).await?;
        match s.as_ref().map(decode) {
            Some(Read::Ours { area, seq, entry: Entry::Commit { run, tail, .. } })
                if area == self.area && seq == next && self.possible(seq, run, tail) =>
            {
                self.head = Some(Head { seq, run, tail });
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The record begun in the slot `seq` goes in, whichever it is.
    async fn begun(&mut self, seq: u32, strict: bool) -> Result<Option<(u32, Intent)>, C::Error> {
        Ok(self.index(self.shape.slot(seq), strict).await?.and_then(|s| self.intent_in(&s, seq)))
    }

    /// Record `seq`'s intent, for what decides a write: an error if its sector does not read.
    async fn intent(&mut self, seq: u32) -> Result<Option<Intent>, C::Error> {
        Ok(self.begun(seq, true).await?.and_then(|(found, i)| (found == seq).then_some(i)))
    }

    /// The newest record begun. The slots from the first record's on hold a run of numbers up to
    /// it, then a lap's fewer or nothing: its end is searched for, and every slot read if one
    /// that should be in it does not read.
    async fn find_head(&mut self, strict: bool) -> Result<Option<Head>, C::Error> {
        match self.search(strict).await? {
            Some(head) => Ok(Some(head)),
            None => self.find_head_slowly(strict).await,
        }
    }

    /// The end of the run of numbers, or `None` if the slots are not as a search needs them.
    async fn search(&mut self, strict: bool) -> Result<Option<Head>, C::Error> {
        let slots = self.shape.slots();
        let Some((base, first)) = self.begun(1, strict).await? else { return Ok(None) };
        let mut head = (base, first);
        let (mut last, mut past) = (0, slots);
        while past.saturating_sub(last) > 1 {
            let mid = last.midpoint(past);
            let seq = base.saturating_add(mid);
            let Some(s) = self.index(self.shape.slot(seq), strict).await? else {
                return Ok(None);
            };
            match self.intent_in(&s, seq).filter(|&(found, _)| found == seq) {
                Some((_, i)) => (last, head) = (mid, (seq, i)),
                None => past = mid,
            }
        }
        for seq in (1..=PROBES).map(|n| head.0.saturating_add(n)) {
            let Some(s) = self.index(self.shape.slot(seq), strict).await? else {
                return Ok(None);
            };
            if self.intent_in(&s, seq).is_some_and(|(found, _)| found == seq) {
                return Ok(None);
            }
        }
        let (seq, i) = head;
        Ok(Some(Head { seq, run: i.run, tail: i.tail }))
    }

    async fn find_head_slowly(&mut self, strict: bool) -> Result<Option<Head>, C::Error> {
        let mut head: Option<Head> = None;
        for slot in 0..self.shape.slots() {
            if let Some((seq, i)) = self.begun(slot, strict).await? {
                if head.is_none_or(|h| seq > h.seq) {
                    head = Some(Head { seq, run: i.run, tail: i.tail });
                }
            }
        }
        Ok(head)
    }

    /// Record `seq`, if it is one still held, committed and whole in the index.
    ///
    /// # Errors
    ///
    /// The card's.
    pub async fn record(&mut self, seq: u32) -> Result<Option<Record>, C::Error> {
        self.record_as(seq, false).await
    }

    /// [`Self::record`]; if `strict`, a sector of its slot that does not read is an error.
    async fn record_as(&mut self, seq: u32, strict: bool) -> Result<Option<Record>, C::Error> {
        if self.head.is_none_or(|h| !(h.tail..=h.seq).contains(&seq)) {
            return Ok(None);
        }
        let at = self.shape.slot(seq);
        // The slot's fourth sector holds nothing.
        let mut slot = [Sector::ZERO; 3];
        let [intent, commit, exported] = match self.card.read(at, &mut slot).await {
            Ok(()) => slot.map(Some),
            Err(e) if strict => return Err(e),
            Err(_) => {
                let mut each = [None; 3];
                for (at, s) in (at..).zip(&mut each) {
                    *s = read_or_dead(&mut self.card, at, &SUPERBLOCKS).await?;
                }
                each
            }
        };
        let Some(intent) = intent else { return Ok(None) };
        let Some((_, i)) = self.intent_in(&intent, seq).filter(|&(found, _)| found == seq) else {
            return Ok(None);
        };
        let ours = |s: Option<Sector>| match s.as_ref().map(decode) {
            Some(Read::Ours { area, seq: n, entry }) if area == self.area && n == seq => {
                Some(entry)
            }
            _ => None,
        };
        let Some(Entry::Commit { intent: of, commit, .. }) = ours(commit) else { return Ok(None) };
        let units = units_of(commit.fit_len).saturating_add(units_of(commit.raw_len));
        if of != crc_of(&intent) || units != i.run.units {
            return Ok(None);
        }
        let exported = ours(exported) == Some(Entry::Exported);
        Ok(Some(Record { seq, identity: i.identity, commit, exported, run: i.run }))
    }

    /// The oldest record held after `seq`: from 0, every record in turn.
    ///
    /// # Errors
    ///
    /// The card's.
    pub async fn next(&mut self, seq: u32) -> Result<Option<Record>, C::Error> {
        let (Some(h), Some(after)) = (self.head, seq.checked_add(1)) else { return Ok(None) };
        for seq in after.max(h.tail)..=h.seq {
            if let Some(r) = self.record(seq).await? {
                return Ok(Some(r));
            }
        }
        Ok(None)
    }

    /// The newest record of the same activity with the same quad-words: one a cut kept from being
    /// marked in the log.
    ///
    /// # Errors
    ///
    /// The card's.
    pub async fn holds(
        &mut self,
        identity: &Identity,
        raw_len: u32,
        raw_crc: u32,
    ) -> Result<Option<Record>, C::Error> {
        match self.settle().await {
            Err(Error::Card(e)) => return Err(e),
            // Not this archive any longer, as what would write it is told.
            Err(_) => return Ok(None),
            Ok(()) => {}
        }
        let Some(h) = self.head else { return Ok(None) };
        for seq in (h.tail..=h.seq).rev() {
            if self.intent(seq).await?.is_some_and(|i| i.identity == *identity) {
                if let Some(r) = self
                    .record_as(seq, true)
                    .await?
                    .filter(|r| (r.commit.raw_len, r.commit.raw_crc) == (raw_len, raw_crc))
                {
                    return Ok(Some(r));
                }
            }
        }
        Ok(None)
    }

    /// Units from the end of the head's run round to `unit`.
    fn ahead(&self, head: &Head, unit: u32) -> u32 {
        match unit.checked_sub(head.run.end()) {
            Some(d) => d,
            None => self.shape.units().saturating_sub(head.run.end()).saturating_add(unit),
        }
    }

    /// What fits before a record not exported is let go.
    ///
    /// # Errors
    ///
    /// The card's.
    pub async fn room(&mut self) -> Result<Room, C::Error> {
        let (units, slots) = (self.shape.units(), self.shape.slots());
        let Some(h) = self.head else { return Ok(Room { units, records: slots }) };
        for seq in h.tail..=h.seq {
            if let Some(r) = self.record(seq).await?.filter(|r| !r.exported) {
                let records = slots.saturating_sub(h.seq.saturating_sub(seq)).saturating_sub(1);
                // A run does not wrap: past the end of the data it starts at the first unit.
                let units = match r.run.start.checked_sub(h.run.end()) {
                    Some(between) => between,
                    None => units.saturating_sub(h.run.end()).max(r.run.start),
                };
                return Ok(Room { units, records });
            }
        }
        Ok(Room { units, records: slots })
    }

    /// Where the next record of `units` goes, what is then the oldest, and how many go that were
    /// not exported.
    async fn plan(&mut self, units: u32) -> Result<(u32, Head, u32), C::Error> {
        let Some(h) = self.head else {
            return Ok((1, Head { seq: 1, run: Run { start: 0, units }, tail: 1 }, 0));
        };
        let seq = h.seq.saturating_add(1);
        let start = h.run.end();
        let fits = start.checked_add(units).is_some_and(|end| end <= self.shape.units());
        let run = Run { start: if fits { start } else { 0 }, units };
        let reach = if fits {
            units
        } else {
            self.shape.units().saturating_sub(start).saturating_add(units)
        };
        let oldest = seq.saturating_add(1).saturating_sub(self.shape.slots());
        let (mut tail, mut lost) = (h.tail, 0u32);
        while tail <= h.seq {
            if tail >= oldest
                && self.intent(tail).await?.is_some_and(|i| self.ahead(&h, i.run.start) >= reach)
            {
                break;
            }
            if self.record_as(tail, true).await?.is_some_and(|r| !r.exported) {
                lost = lost.saturating_add(1);
            }
            tail = tail.saturating_add(1);
        }
        Ok((seq, Head { seq, run, tail }, lost))
    }

    /// Begins a record of `new`, letting the oldest go as it needs, through `unit`. Its bytes go
    /// to [`Appending::write`], and it is held once [`Appending::finish`] returns.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::TooLarge`], [`Error::Spent`], or [`Error::ReadBack`].
    pub async fn begin<'a>(
        &'a mut self,
        unit: &'a mut Unit,
        new: New,
    ) -> Result<Appending<'a, C>, Error<C::Error>> {
        let units = units_of(new.fit_len).saturating_add(units_of(new.raw_len));
        if units == 0 || units > self.shape.units() {
            return Err(Error::TooLarge);
        }
        self.settle().await?;
        if self.head.is_some_and(|h| h.seq == u32::MAX) {
            return Err(Error::Spent);
        }
        let (seq, head, lost) = self.plan(units).await?;
        let s = encode(
            self.area,
            seq,
            &Entry::Intent(Intent { run: head.run, tail: head.tail, identity: new.identity }),
        );
        put(&mut self.card, self.shape.slot(seq), &s).await?;
        self.head = Some(head);
        self.dropped = self.dropped.saturating_add(lost);
        *unit = [Sector::ZERO; UNIT_SECTORS as usize];
        Ok(Appending {
            archive: self,
            unit,
            new,
            seq,
            run: head.run,
            tail: head.tail,
            intent: crc_of(&s),
            written: 0,
            filled: 0,
            sum: Sum::new(&new),
        })
    }

    /// Marks record `seq` copied off the watch: it may go without asking. Marking it again does
    /// nothing.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::NoSuchRecord`], or [`Error::ReadBack`].
    pub async fn mark_exported(&mut self, seq: u32) -> Result<(), Error<C::Error>> {
        self.settle().await?;
        if self.record_as(seq, true).await?.ok_or(Error::NoSuchRecord)?.exported {
            return Ok(());
        }
        let at = self.shape.slot(seq).saturating_add(2);
        put(&mut self.card, at, &encode(self.area, seq, &Entry::Exported)).await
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
        let at = self.shape.unit(record.run.start.saturating_add(first)).saturating_add(from);
        Ok(self.card.read(at, out).await?)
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
    seq: u32,
    run: Run,
    tail: u32,
    intent: u32,
    /// Units written.
    written: u32,
    /// Bytes in `unit`.
    filled: usize,
    sum: Sum,
}

impl<C: Card> Appending<'_, C> {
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
                if self.written >= self.run.units {
                    return Err(Error::Length);
                }
                let at = self.archive.shape.unit(self.run.start.saturating_add(self.written));
                self.archive.card.write(at, &self.unit[..]).await?;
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
    /// [`Error::Changed`] for other quad-words than it was, or [`Error::ReadBack`].
    pub async fn finish(mut self) -> Result<u32, Error<C::Error>> {
        if self.sum.fit_left > 0 || self.sum.raw_left > 0 {
            return Err(Error::Length);
        }
        self.pad().await?;
        let (fit_crc, raw_crc) = self.sum.crcs();
        if raw_crc != self.new.raw_crc {
            return Err(Error::Changed);
        }
        let mut back = Sum::new(&self.new);
        for unit in self.run.start..self.run.end() {
            self.archive.card.read(self.archive.shape.unit(unit), &mut self.unit[..]).await?;
            for s in self.unit.iter() {
                back.add(&s.0);
            }
        }
        if back.crcs() != (fit_crc, raw_crc) || !back.padded {
            return Err(Error::ReadBack);
        }
        let New { fit_len, raw_len, facts, .. } = self.new;
        let commit = Entry::Commit {
            intent: self.intent,
            run: self.run,
            tail: self.tail,
            commit: Commit { fit_len, fit_crc, raw_len, raw_crc, facts },
        };
        let at = self.archive.shape.slot(self.seq).saturating_add(1);
        put(&mut self.archive.card, at, &encode(self.archive.area, self.seq, &commit)).await?;
        Ok(self.seq)
    }
}
