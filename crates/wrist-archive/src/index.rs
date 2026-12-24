//! The superblock and the index, which only this module reads and writes.
//!
//! A sector here says that a record was begun, finished or copied off, or, blank or whole and
//! saying something else, that it was not. One that does not read, or whose CRC does not hold, says
//! neither.

use crate::archive::{Error, Found};
use crate::card::{Card, Sector, Unit};
use crate::sector::{
    crc_of, decode, encode, superblock, AreaId, Committed, Entry, Identity, Intent, Read, Run,
};
use crate::shape::{units_of, Shape, INDEX, SUPERBLOCKS, UNIT_SECTORS};

/// Where another owner's file system would write beside a boot sector: a claim blanks them.
const BESIDE: core::ops::Range<u32> = 1..64;

/// Each copy of the superblock, and the other.
const COPIES: [(u32, u32); 2] =
    [(SUPERBLOCKS[0], SUPERBLOCKS[1]), (SUPERBLOCKS[1], SUPERBLOCKS[0])];

/// Sector `at`, or `None` if it does not read while the card does: it failed twice, and one of
/// `others` read between. A card that is away is an error.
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

/// Writes `s` and reads it back: false if the sector does not read even then.
async fn put_or_dead<C: Card>(card: &mut C, at: u32, s: &Sector) -> Result<bool, Error<C::Error>> {
    let Err(e) = put(card, at, s).await else { return Ok(true) };
    match read_or_dead(card, at, &SUPERBLOCKS).await? {
        None => Ok(false),
        Some(now) if now == *s => Ok(true),
        Some(_) => Err(e),
    }
}

/// What the superblock's copies say of an area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Survey {
    pub found: Found,
    /// An archive's shape.
    shape: Option<Shape>,
    /// A copy that does not say what the other does.
    spoiled: Option<u32>,
    /// A copy that does not read.
    unread: Option<u32>,
}

/// What the area at `place`, `sectors` long, holds: an archive only if no copy of the superblock is
/// of another version and its first sector is not another owner's. If that one does not say, it is
/// another owner's when anything is beside it.
pub(crate) async fn survey<C: Card>(
    card: &mut C,
    place: u32,
    sectors: u32,
) -> Result<Survey, C::Error> {
    let none = Survey { found: Found::Other, shape: None, spoiled: None, unread: None };
    let (mut ours, mut version, mut blank) = (None, None, true);
    let (mut spoiled, mut unread) = (None, None);
    for (at, other) in COPIES {
        let Some(s) = read_or_dead(card, at, &[other]).await? else {
            (unread, blank) = (Some(at), false);
            continue;
        };
        match (superblock(&s, place, sectors), ours) {
            (Ok(this), None) => ours = Some(this),
            (Ok(this), Some(first)) if this == first => {}
            (Err(Some(v)), _) => version = Some(v),
            (Err(None), _) if at == SUPERBLOCKS[0] && foreign(&s) => return Ok(none),
            _ => spoiled = Some(at),
        }
        blank &= s.is_blank();
    }
    Ok(match (version, ours) {
        (Some(v), _) => Survey { found: Found::Version(v), ..none },
        (None, Some(_)) if spoiled.or(unread) == Some(SUPERBLOCKS[0]) && !alone(card).await? => {
            none
        }
        (None, Some((area, shape))) => {
            Survey { found: Found::Archive(area), shape: Some(shape), spoiled, unread }
        }
        (None, None) if unread.is_some() => Survey { found: Found::Unread, ..none },
        (None, None) if blank => Survey { found: Found::Blank, ..none },
        (None, None) => none,
    })
}

/// Whether all that reads beside the area's first sector is blank, as a claim leaves it.
async fn alone<C: Card>(card: &mut C) -> Result<bool, C::Error> {
    for at in BESIDE {
        if read_or_dead(card, at, &SUPERBLOCKS).await?.is_some_and(|s| !s.is_blank()) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the area's first sector is some other owner's boot sector or partition table, though a
/// copy of the superblock is left further in.
fn foreign(first: &Sector) -> bool {
    first.0.ends_with(&[0x55, 0xAA])
}

/// Makes the area at `place` an empty archive, whatever it held.
pub(crate) async fn claim<C: Card>(
    card: &mut C,
    place: u32,
    shape: Shape,
    area: AreaId,
    unit: &mut Unit,
) -> Result<(), Error<C::Error>> {
    // The first copy last: until it goes, another owner's boot sector there says whose this is. Both
    // must take a write before the rest goes: what one kept could be believed again later.
    for at in [SUPERBLOCKS[1], SUPERBLOCKS[0]] {
        let mut held = [Sector::ZERO];
        if card.read(at, &mut held).await.is_err() || !held.iter().all(Sector::is_blank) {
            put(card, at, &Sector::ZERO).await?;
        }
    }
    wipe(card, BESIDE.start, BESIDE.end, unit).await?;
    wipe(card, INDEX, shape.unit(0), unit).await?;
    let s = superblock_of(place, shape, area);
    for at in SUPERBLOCKS {
        put(card, at, &s).await?;
    }
    Ok(())
}

/// Blanks what is not blank from sector `at` to `end`. A sector that does not read even so says
/// nothing, and is left.
async fn wipe<C: Card>(
    card: &mut C,
    mut at: u32,
    end: u32,
    unit: &mut Unit,
) -> Result<(), Error<C::Error>> {
    while at < end {
        let n = end.saturating_sub(at).min(UNIT_SECTORS);
        let part =
            usize::try_from(n).ok().and_then(|n| unit.get_mut(..n)).ok_or(Error::TooLarge)?;
        if card.read(at, part).await.is_err() || !part.iter().all(Sector::is_blank) {
            part.fill(Sector::ZERO);
            // Whether that failed, what is there now says.
            let _ = card.write(at, part).await;
            if card.read(at, part).await.is_err() || !part.iter().all(Sector::is_blank) {
                for at in at..at.saturating_add(n) {
                    put_or_dead(card, at, &Sector::ZERO).await?;
                }
            }
        }
        at = at.saturating_add(n);
        embassy_futures::yield_now().await;
    }
    Ok(())
}

fn superblock_of(place: u32, shape: Shape, area: AreaId) -> Sector {
    encode(area, 0, &Entry::Superblock { place, sectors: shape.sectors(), slots: shape.slots() })
}

/// A record's intent.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Begun {
    pub seq: u32,
    pub intent: Intent,
    /// Its sector's CRC, which its commit holds.
    pub crc: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Says<T> {
    Is(T),
    Not,
    Unread,
}

type SlotSays = (Says<Begun>, Says<(u32, Committed)>, bool);

/// What the index holds of a record.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Slot {
    pub begun: Begun,
    pub commit: Says<Committed>,
    /// Whether it says so: a mark that does not read does not.
    pub exported: bool,
}

/// An archive's superblock and index, and the card they and its data are on.
#[derive(Debug)]
pub(crate) struct Index<C> {
    card: C,
    place: u32,
    pub area: AreaId,
    pub shape: Shape,
    spoiled: Option<u32>,
    unread: Option<u32>,
}

impl<C: Card> Index<C> {
    pub async fn open(mut card: C, place: u32, sectors: u32) -> Result<Self, Error<C::Error>> {
        let Survey { found, shape, spoiled, unread } = survey(&mut card, place, sectors).await?;
        match (found, shape) {
            (Found::Archive(area), Some(shape)) => {
                Ok(Self { card, place, area, shape, spoiled, unread })
            }
            (Found::Version(v), _) => Err(Error::Version(v)),
            (Found::Unread, _) => Err(Error::Unread),
            _ => Err(Error::Unclaimed),
        }
    }

    pub fn into_inner(self) -> C {
        self.card
    }

    /// Before a write: whether the area is this archive's still, if a copy of the superblock did
    /// not read. One that does not read again stops nothing, unless the other does not say either.
    pub async fn recheck(&mut self) -> Result<(), Error<C::Error>> {
        if self.unread.is_none() {
            return Ok(());
        }
        let now = survey(&mut self.card, self.place, self.shape.sectors()).await?;
        if now.found == Found::Unread {
            return Err(Error::Unread);
        }
        if (now.found, now.shape) != (Found::Archive(self.area), Some(self.shape)) {
            return Err(Error::Unclaimed);
        }
        (self.spoiled, self.unread) = (now.spoiled, now.unread);
        Ok(())
    }

    /// Writes the superblock's copy that a cut or the card spoiled, if one is; whether it did. The
    /// first is not written while it does not read: it may be another owner's.
    pub async fn repair(&mut self) -> Result<bool, Error<C::Error>> {
        let dead = self.unread.filter(|&at| at != SUPERBLOCKS[0]);
        let Some(at) = self.spoiled.or(dead) else { return Ok(false) };
        put(&mut self.card, at, &superblock_of(self.place, self.shape, self.area)).await?;
        (self.spoiled, self.unread) = (None, None);
        Ok(true)
    }

    /// Whether record `seq` can have had `run` and left `tail` the oldest.
    fn possible(&self, seq: u32, run: Run, tail: u32) -> bool {
        tail > 0
            && run.units > 0
            && run.start.checked_add(run.units).is_some_and(|end| end <= self.shape.units())
            && seq.checked_sub(tail).is_some_and(|n| n < self.shape.slots())
    }

    async fn sector(&mut self, at: u32) -> Result<Option<Sector>, C::Error> {
        read_or_dead(&mut self.card, at, &SUPERBLOCKS).await
    }

    /// What `s` says, if it is this area's and `is` finds it there.
    fn says<T>(&self, s: Option<&Sector>, is: impl FnOnce(u32, Entry) -> Option<T>) -> Says<T> {
        match s.map(decode) {
            None | Some(Read::Spoiled) => Says::Unread,
            Some(Read::Ours { area, seq, entry }) if area == self.area => {
                is(seq, entry).map_or(Says::Not, Says::Is)
            }
            Some(_) => Says::Not,
        }
    }

    /// The intent in `s`, from the slot `slot_of` goes in, whichever record's it is.
    fn intent_in(&self, s: Option<&Sector>, slot_of: u32) -> Says<Begun> {
        let crc = s.map_or(0, crc_of);
        self.says(s, |seq, entry| match entry {
            Entry::Intent(intent)
                if self.shape.slot(seq) == self.shape.slot(slot_of)
                    && self.possible(seq, intent.run, intent.tail) =>
            {
                Some(Begun { seq, intent, crc })
            }
            _ => None,
        })
    }

    /// The newest record begun in the slot `seq` goes in, by what the slot's `first` sector says and
    /// its copy.
    async fn begun_by(
        &mut self,
        first: Says<Begun>,
        seq: u32,
    ) -> Result<Option<Begun>, Error<C::Error>> {
        let copy = self.sector(self.shape.copy(seq)).await?;
        match (first, self.intent_in(copy.as_ref(), seq)) {
            // One number tried twice: the copy is the later, as it is written alone when the first
            // sector takes no write.
            (Says::Is(a), Says::Is(b)) => Ok(Some(if b.seq < a.seq { a } else { b })),
            (Says::Is(a), _) | (_, Says::Is(a)) => Ok(Some(a)),
            (Says::Unread, Says::Unread) => Err(Error::Unread),
            _ => Ok(None),
        }
    }

    /// The newest record begun in the slot `seq` goes in, whichever it is.
    ///
    /// # Errors
    ///
    /// The card's, or [`Error::Unread`] if neither copy says.
    pub async fn begun(&mut self, seq: u32) -> Result<Option<Begun>, Error<C::Error>> {
        let first = self.sector(self.shape.slot(seq)).await?;
        let first = self.intent_in(first.as_ref(), seq);
        self.begun_by(first, seq).await
    }

    /// Record `seq`'s intent, if it was begun and its slot not taken since.
    ///
    /// # Errors
    ///
    /// Those of [`Self::begun`].
    pub async fn intent(&mut self, seq: u32) -> Result<Option<Begun>, Error<C::Error>> {
        let begun = self.begun(seq).await?.filter(|b| b.seq == seq);
        if begun.is_none() && matches!(self.commit(seq).await?, Says::Is(_)) {
            // It was finished: the copy that says otherwise took no write.
            return Err(Error::Unread);
        }
        Ok(begun)
    }

    /// Whether sector `at` says nothing, on a card that answers.
    pub async fn is_spoiled(&mut self, at: u32) -> Result<bool, C::Error> {
        let s = self.sector(at).await?;
        Ok(matches!(self.says(s.as_ref(), |_, _| Some(())), Says::Unread))
    }

    /// Record `seq`'s commit, whatever its intent says.
    pub async fn commit(&mut self, seq: u32) -> Result<Says<Committed>, C::Error> {
        let s = self.sector(self.shape.slot(seq).saturating_add(1)).await?;
        Ok(self.says(s.as_ref(), |n, entry| match entry {
            Entry::Commit(c)
                if n == seq
                    && self.possible(seq, c.run, c.tail)
                    && units_of(c.commit.fit_len).saturating_add(units_of(c.commit.raw_len))
                        == c.run.units =>
            {
                Some(c)
            }
            _ => None,
        }))
    }

    /// Record `seq`'s commit and whether it is exported, if it is of `identity`, whatever its intent
    /// says: the commit holds that one's CRC.
    pub async fn finished_as(
        &mut self,
        seq: u32,
        identity: Identity,
    ) -> Result<Says<(Committed, bool)>, C::Error> {
        let c = match self.commit(seq).await? {
            Says::Is(c) => c,
            Says::Not => return Ok(Says::Not),
            Says::Unread => return Ok(Says::Unread),
        };
        let intent = Intent { run: c.run, tail: c.tail, identity };
        if crc_of(&encode(self.area, seq, &Entry::Intent(intent))) != c.intent {
            return Ok(Says::Not);
        }
        let mark = self.sector(self.shape.slot(seq).saturating_add(2)).await?;
        Ok(Says::Is((c, self.is_exported(mark.as_ref(), seq))))
    }

    fn is_exported(&self, mark: Option<&Sector>, seq: u32) -> bool {
        let says = self.says(mark, |n, e| (n == seq && e == Entry::Exported).then_some(()));
        matches!(says, Says::Is(()))
    }

    /// Where record `seq` starts, by its intent or else its commit; `None` for one that holds
    /// nothing.
    ///
    /// # Errors
    ///
    /// The card's, or [`Error::Unread`] if none of the three says.
    pub async fn start(&mut self, seq: u32) -> Result<Option<u32>, Error<C::Error>> {
        match self.intent(seq).await {
            Ok(b) => Ok(b.map(|b| b.intent.run.start)),
            Err(Error::Unread) => match self.commit(seq).await? {
                Says::Is(c) => Ok(Some(c.run.start)),
                Says::Not => Ok(None),
                Says::Unread => Err(Error::Unread),
            },
            Err(e) => Err(e),
        }
    }

    /// What the slot `seq` goes in says: the intent, the commit and the number it is of, and whether
    /// it is marked exported as `seq`.
    async fn slot_says(&mut self, seq: u32) -> Result<SlotSays, C::Error> {
        let at = self.shape.slot(seq);
        // The slot's fourth sector holds nothing.
        let mut slot = [Sector::ZERO; 3];
        let mut read = [true; 3];
        if self.card.read(at, &mut slot).await.is_err() {
            for ((at, s), read) in (at..).zip(&mut slot).zip(&mut read) {
                match self.sector(at).await? {
                    Some(now) => *s = now,
                    None => *read = false,
                }
            }
        }
        let [first, commit, exported] = &slot;
        let [first_read, commit_read, exported_read] = read;
        let commit = self.says(commit_read.then_some(commit), |n, entry| match entry {
            Entry::Commit(c) => Some((n, c)),
            _ => None,
        });
        let first = self.intent_in(first_read.then_some(first), seq);
        Ok((first, commit, self.is_exported(exported_read.then_some(exported), seq)))
    }

    /// What is held of record `seq`, if it was begun and its slot not taken since.
    ///
    /// # Errors
    ///
    /// Those of [`Self::begun`].
    pub async fn slot(&mut self, seq: u32) -> Result<Option<Slot>, Error<C::Error>> {
        let (first, commit, exported) = self.slot_says(seq).await?;
        let begun = match (first, commit) {
            (Says::Is(b), Says::Is((_, c))) if b.crc == c.intent => Ok(Some(b)),
            _ => self.begun_by(first, seq).await,
        };
        let begun = match begun {
            // Without a commit it holds nothing, whatever its intent said.
            Err(Error::Unread) if matches!(self.commit(seq).await?, Says::Not) => None,
            other => other?.filter(|b| b.seq == seq),
        };
        let Some(begun) = begun else {
            // As in `intent`.
            let finished = matches!(self.commit(seq).await?, Says::Is(_));
            return if finished { Err(Error::Unread) } else { Ok(None) };
        };
        let commit = match commit {
            Says::Is((n, c))
                if (n, c.intent) == (seq, begun.crc)
                    && units_of(c.commit.fit_len).saturating_add(units_of(c.commit.raw_len))
                        == begun.intent.run.units =>
            {
                Says::Is(c)
            }
            Says::Unread => Says::Unread,
            _ => Says::Not,
        };
        Ok(Some(Slot { begun, commit, exported }))
    }

    /// Writes record `seq`'s intent; the CRC its commit is to hold. What the record lets go may be
    /// written over once this and [`Self::copy`] hold, or that alone if this failed.
    pub async fn begin(&mut self, seq: u32, intent: Intent) -> Result<u32, Error<C::Error>> {
        let s = encode(self.area, seq, &Entry::Intent(intent));
        put(&mut self.card, self.shape.slot(seq), &s).await?;
        Ok(crc_of(&s))
    }

    /// Writes the copy of the intent [`Self::begin`] was given; the same CRC.
    pub async fn copy(&mut self, seq: u32, intent: Intent) -> Result<u32, Error<C::Error>> {
        let s = encode(self.area, seq, &Entry::Intent(intent));
        put(&mut self.card, self.shape.copy(seq), &s).await?;
        Ok(crc_of(&s))
    }

    /// Blanks record `seq`'s commit: it holds nothing.
    pub async fn blank_commit(&mut self, seq: u32) -> Result<(), Error<C::Error>> {
        put(&mut self.card, self.shape.slot(seq).saturating_add(1), &Sector::ZERO).await
    }

    /// Makes both copies of record `seq`'s intent the one that says so, as a cut may have left only
    /// one; whether it wrote.
    pub async fn mend(&mut self, seq: u32) -> Result<bool, Error<C::Error>> {
        let begun = match self.begun(seq).await {
            Err(Error::Unread) => None,
            other => other?.filter(|b| b.seq == seq),
        };
        let Some(begun) = begun else { return Ok(false) };
        let good = encode(self.area, seq, &Entry::Intent(begun.intent));
        let mut wrote = false;
        for at in [self.shape.slot(seq), self.shape.copy(seq)] {
            if self.sector(at).await? != Some(good) {
                put(&mut self.card, at, &good).await?;
                wrote = true;
            }
        }
        Ok(wrote)
    }

    pub async fn finish(&mut self, seq: u32, commit: Committed) -> Result<(), Error<C::Error>> {
        let at = self.shape.slot(seq).saturating_add(1);
        put(&mut self.card, at, &encode(self.area, seq, &Entry::Commit(commit))).await
    }

    pub async fn mark_exported(&mut self, seq: u32) -> Result<(), Error<C::Error>> {
        let at = self.shape.slot(seq).saturating_add(2);
        put(&mut self.card, at, &encode(self.area, seq, &Entry::Exported)).await
    }

    /// Whether the card answers: a sector of it reads.
    pub async fn answers(&mut self) -> bool {
        let mut s = [Sector::ZERO];
        for at in SUPERBLOCKS {
            if self.card.read(at, &mut s).await.is_ok() {
                return true;
            }
        }
        false
    }

    /// Whether `out` does not read from sector `at` of the data, on a card that answers.
    pub async fn is_dead(&mut self, at: u32, out: &mut [Sector]) -> bool {
        self.answers().await && self.read(at, out).await.is_err()
    }

    /// Reads `out` from sector `at` of the data.
    pub async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), C::Error> {
        self.card.read(self.shape.unit(0).saturating_add(at), out).await
    }

    /// Writes unit `unit` of the data.
    pub async fn write(&mut self, unit: u32, data: &Unit) -> Result<(), C::Error> {
        self.card.write(self.shape.unit(unit), data).await
    }
}
