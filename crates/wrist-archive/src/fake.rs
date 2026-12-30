//! A card in RAM that fails as cards may: a power cut that tears what is being written and what
//! lies beside it, sectors that stop reading, writes that fail, a card that is away for a while,
//! and a cache that forgets what it said was done.

use core::cell::{RefCell, RefMut};
use core::ops::{DerefMut, Range};
use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::format;
use std::rc::Rc;
use std::string::String;
use std::vec::Vec;

use embassy_futures::yield_now;

use crate::archive::Archive;
use crate::card::{Card, Sector, SECTOR};
use crate::sector::{crc_of, decode, AreaId, Committed, Entry, Finish, Intent, Of, Read};
use crate::shape::{chunk_mark, chunk_unit, Part, Ring, Shape, UNIT_SECTORS};
use crate::shared::{ErrorOf, Shared};
use crate::turns::Turns;

/// What a sector holds after a write to it, or beside it, ended badly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tear {
    /// What it held.
    Old,
    /// All of what was written.
    New,
    /// The first half of what was written, then what it held.
    Half,
    /// Neither.
    Noise,
    /// Nothing that reads, until it is written again.
    Dead,
}

impl Tear {
    pub const ALL: [Self; 5] = [Self::Old, Self::New, Self::Half, Self::Noise, Self::Dead];
}

/// Why the card did not do as asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The power is off.
    Off,
    /// This sector does not read.
    Unreadable(u32),
    /// The card did not answer, or gave the write up.
    Failed,
}

/// How a sector misreads for a while.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sick {
    /// With an error.
    Errors,
    /// As other bytes, and no error.
    Lies,
}

#[derive(Clone, Debug)]
enum When {
    /// In the sector write after this many: those before it of the same call are whole.
    Sector(u32, Tear),
    /// In the call after this many, whose sectors and neighbours end as told, by their place
    /// from its first.
    Call(u32, Vec<(i64, Tear)>),
}

#[derive(Clone, Debug)]
struct Cut {
    when: When,
    /// Whether the power goes, or only the write fails.
    off: bool,
}

/// Each sector holds noise until written, as a card that was someone else's does.
#[derive(Clone, Debug)]
pub struct FakeCard {
    sectors: u32,
    held: BTreeMap<u32, [u8; SECTOR]>,
    dead: BTreeSet<u32>,
    sick: BTreeMap<u32, (u32, Sick)>,
    cut: Option<Cut>,
    off: bool,
    /// Calls it does nothing asked of it in, and reads of a sector before the first.
    away: u32,
    until_away: Option<(u32, u32)>,
    /// Sector writes reported done that a cut may yet lose, the oldest first: where, what was
    /// there, and what was written.
    cached: VecDeque<(u32, [u8; SECTOR], [u8; SECTOR])>,
    /// How many sector writes the card holds back at most.
    pub cache: usize,
    /// Writes a sector other than as told, once, after this many.
    pub misprint: Option<u32>,
    /// How often each call waits before it does anything, and after, and one that fails besides.
    pub waits: u32,
    pub fails_after: u32,
    /// The sectors of a write that has not ended.
    writing: Option<Range<u32>>,
    /// Sectors written and read since the start, and calls to write that were not cut short.
    pub writes: u32,
    pub reads: u32,
    pub calls: u32,
    /// Where each of those calls wrote, and how many sectors.
    pub log: Vec<(u32, u32)>,
    truth: Rc<Truth>,
}

/// Whether a record is in the captures' part, and its number there.
type Id = (bool, u32);

/// The part sector `at` is in, and whether that is the captures'.
fn part_at(shape: Shape, at: u32) -> (bool, Ring) {
    let captures = shape.ring(Part::Captures);
    if at >= captures.index().start {
        (true, captures)
    } else {
        (false, shape.ring(Part::Workouts))
    }
}

/// What the card knows of the records written to it, whatever the archive goes on to say: whose
/// each data sector became when a commit or a capture's mark landed, and which of those records
/// the archive has since written over.
#[derive(Clone, Debug, Default)]
struct Truth {
    /// The card is the area: its sectors are counted from the area's first.
    area: Option<(AreaId, Shape)>,
    /// From a record's first sector of a run to one past its last, and which it is.
    owned: BTreeMap<u32, (u32, Id)>,
    /// Those of them written over, and where that run started.
    over: BTreeSet<(Id, u32)>,
    broken: Vec<String>,
    /// A cache took back writes it had reported done.
    blind: bool,
}

std::thread_local! {
    /// Of the card this thread used last.
    static SEEN: RefCell<Option<Rc<Truth>>> = const { RefCell::new(None) };
}

/// Whether record `seq` of `part`, on the card this thread used last, still holds what was
/// committed: the archive is not to list one it has written over.
///
/// # Errors
///
/// What was written over it.
pub fn sound(part: Part, seq: u32) -> Result<(), String> {
    let id = (part == Part::Captures, seq);
    SEEN.with(|seen| match seen.borrow().as_deref() {
        Some(t) if !t.blind && t.over.range((id, 0)..=(id, u32::MAX)).next().is_some() => {
            Err(format!("record {seq} is listed, and the archive wrote over it"))
        }
        _ => Ok(()),
    })
}

/// The commits the archive replaced, on the card this thread used last, that it had no right to.
#[must_use]
pub fn broken() -> Vec<String> {
    SEEN.with(|seen| seen.borrow().as_deref().map_or_default(|t| t.broken.clone()))
}

fn same_record(a: &Committed, b: &Committed) -> bool {
    let data = |f: &Finish| match *f {
        Finish::Workout(c) => (c.fit_len, c.fit_crc, c.raw.len, c.raw.crc),
        Finish::Capture { len, crc, .. } => (len, crc, 0, 0),
    };
    a.run == b.run && data(&a.finish) == data(&b.finish)
}

fn noise(at: u32, salt: u32) -> [u8; SECTOR] {
    let mut x = (u64::from(at) << 32 | u64::from(salt)) ^ 0x9E37_79B9_7F4A_7C15;
    core::array::from_fn(|_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()[3]
    })
}

impl FakeCard {
    #[must_use]
    pub fn new(sectors: u32) -> Self {
        Self {
            sectors,
            held: BTreeMap::new(),
            dead: BTreeSet::new(),
            sick: BTreeMap::new(),
            cut: None,
            off: false,
            away: 0,
            until_away: None,
            cached: VecDeque::new(),
            cache: 0,
            misprint: None,
            waits: 0,
            fails_after: 0,
            writing: None,
            writes: 0,
            reads: 0,
            calls: 0,
            log: Vec::new(),
            truth: Rc::default(),
        }
    }

    /// Writes as something other than the archive does: another owner, or damage made on purpose.
    ///
    /// # Errors
    ///
    /// As a write's.
    pub fn plant(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        self.ready()?;
        let done = self.land(at, data);
        self.show();
        done
    }

    fn show(&self) {
        SEEN.with(|seen| *seen.borrow_mut() = Some(Rc::clone(&self.truth)));
    }

    fn ours(&self, at: u32) -> Option<(u32, Entry)> {
        let (area, _) = self.truth.area?;
        match decode(&Sector(self.sector(at))) {
            Read::Ours { area: a, seq, entry } if a == area && self.reads_at(at) => {
                Some((seq, entry))
            }
            _ => None,
        }
    }

    /// The intent of record `seq` whose CRC is `crc`.
    fn begun(&self, shape: Ring, seq: u32, crc: u32) -> Option<Intent> {
        let copies = [shape.slot(seq), shape.copy(seq)].into_iter().filter(|&i| i < self.sectors);
        copies.filter(|&i| crc_of(&Sector(self.sector(i))) == crc).find_map(|i| {
            match self.ours(i) {
                Some((n, Entry::Intent(intent))) if n == seq => Some(intent),
                _ => None,
            }
        })
    }

    /// What the archive is about to write over, before any of it lands.
    fn before(&mut self, at: u32, data: &[Sector]) {
        let Some((area, shape)) = self.truth.area else { return };
        for (x, new) in (at..).zip(data) {
            if x >= self.sectors || new.0 == self.sector(x) {
                continue;
            }
            let Some((seq, Entry::Commit(old))) = self.ours(x) else { continue };
            let (_, shape) = part_at(shape, x);
            // A number may have been begun twice: a commit of the try that lost is no record's.
            if x != shape.slot(seq) + 1 || self.begun(shape, seq, old.intent).is_none() {
                continue;
            }
            let fine = match decode(new) {
                Read::Ours { area: a, seq: n, entry: Entry::Commit(c) } if a == area => {
                    if n == seq {
                        same_record(&old, &c)
                    } else {
                        n > seq && shape.slot(n) == shape.slot(seq)
                    }
                }
                Read::Other => true,
                _ => false,
            };
            if !fine {
                Rc::make_mut(&mut self.truth).broken.push(format!(
                    "the commit of record {seq} at {x} was replaced by {:?}",
                    decode(new)
                ));
            }
        }
    }

    /// The records whose sectors a write changed, however it ended.
    fn written_over(&mut self, at: u32, was: &[[u8; SECTOR]]) {
        for (x, was) in (at..).zip(was) {
            if *was == self.sector(x) && self.reads_at(x) {
                continue;
            }
            let owner = self.truth.owned.range(..=x).next_back().filter(|(_, (end, _))| x < *end);
            if let Some((&start, &(_, id))) = owner {
                let t = Rc::make_mut(&mut self.truth);
                t.owned.remove(&start);
                t.over.insert((id, start));
            }
        }
    }

    /// What the sectors a write changed say, now that it has ended as it did.
    fn after(&mut self, at: u32, was: &[[u8; SECTOR]]) {
        for (x, was) in (at..).zip(was) {
            if *was == self.sector(x) || !self.reads_at(x) {
                continue;
            }
            let Read::Ours { area, seq, entry } = decode(&Sector(self.sector(x))) else { continue };
            if let Entry::Superblock { sectors, slots, capture_slots, captures, .. } = entry {
                if self.truth.area.is_none_or(|(a, ..)| a != area) {
                    let Some(shape) = Shape::new(sectors, slots, capture_slots, captures) else {
                        continue;
                    };
                    let blind = self.truth.blind;
                    *Rc::make_mut(&mut self.truth) =
                        Truth { area: Some((area, shape)), blind, ..Truth::default() };
                }
                continue;
            }
            let Some((a, shape)) = self.truth.area else { continue };
            if a != area {
                continue;
            }
            let (captures, shape) = part_at(shape, x);
            let id = (captures, seq);
            match entry {
                Entry::Commit(c) => {
                    let first = shape.unit(c.run.start);
                    let end = first.saturating_add(c.run.units.saturating_mul(UNIT_SECTORS));
                    if end <= self.sectors {
                        self.own(id, true, first, end);
                    }
                }
                Entry::Chunk(chunk) => {
                    let Some(Intent { run, of: Of::Capture(_), .. }) =
                        self.begun(shape, seq, chunk.intent)
                    else {
                        continue;
                    };
                    let (marks, sector) = chunk_mark(chunk.n);
                    let unit = |n: u32| shape.unit(run.start.saturating_add(n));
                    let first = unit(chunk_unit(chunk.n));
                    if x != unit(marks).saturating_add(sector)
                        || first.saturating_add(UNIT_SECTORS) > self.sectors
                    {
                        continue;
                    }
                    self.own(id, false, first, first + UNIT_SECTORS);
                    self.own(id, false, x, x + 1);
                }
                _ => {}
            }
        }
    }

    /// Sectors `first` to `end` are record `id`'s: `whole` if that is all of it.
    fn own(&mut self, id: Id, whole: bool, first: u32, end: u32) {
        let t = Rc::make_mut(&mut self.truth);
        if whole {
            t.owned.retain(|_, (_, n)| *n != id);
            t.over.retain(|(n, _)| *n != id);
        }
        // A chunk of its own written again, with more in it, is no less its own.
        t.over.remove(&(id, first));
        let stale: Vec<u32> = t
            .owned
            .range(..end)
            .filter(|(_, (e, _))| *e > first)
            .map(|(start, _)| *start)
            .collect();
        for start in stale {
            t.owned.remove(&start);
        }
        t.owned.insert(first, (end, id));
    }

    fn ready(&mut self) -> Result<(), Fault> {
        if self.off {
            return Err(Fault::Off);
        }
        if self.is_away() {
            return Err(Fault::Failed);
        }
        Ok(())
    }

    /// Cuts the power in the sector write after the next `writes`, which `tear` says the end of.
    pub fn cut_after(&mut self, writes: u32, tear: Tear) {
        self.cut = Some(Cut { when: When::Sector(writes, tear), off: true });
    }

    /// Cuts the power in the call to write after the next `calls`. `ends` says what becomes of
    /// sectors by their place from the call's first, before it or past its last too: those of
    /// the call not named stay as they were.
    pub fn cut_in_call(&mut self, calls: u32, ends: Vec<(i64, Tear)>) {
        self.cut = Some(Cut { when: When::Call(calls, ends), off: true });
    }

    /// As [`Self::cut_in_call`], but the power stays and only that write fails.
    pub fn fail_call(&mut self, calls: u32, ends: Vec<(i64, Tear)>) {
        self.cut = Some(Cut { when: When::Call(calls, ends), off: false });
    }

    /// Cuts the power now.
    pub fn cut_now(&mut self) {
        self.off = true;
    }

    /// The power back, with all the cache held; whether a cut had come.
    pub fn power_on(&mut self) -> bool {
        self.power_on_losing(|_, _| false)
    }

    /// The power back. `lost` says of each write the cache held, by its number from the oldest
    /// and its sector, whether the cut lost it.
    pub fn power_on_losing(&mut self, mut lost: impl FnMut(usize, u32) -> bool) -> bool {
        self.cut = None;
        self.away = 0;
        let cached = core::mem::take(&mut self.cached);
        if !core::mem::take(&mut self.off) {
            return false;
        }
        let mut settled = BTreeMap::new();
        for (n, (at, old, new)) in cached.into_iter().enumerate() {
            let now = settled.entry(at).or_insert(old);
            if lost(n, at) {
                Rc::make_mut(&mut self.truth).blind = true;
            } else {
                *now = new;
            }
        }
        self.held.extend(settled);
        true
    }

    /// Spoils sector `at`.
    pub fn spoil(&mut self, at: u32) {
        self.end(at, &[0; SECTOR], Tear::Noise);
    }

    /// Sector `at` no longer reads, until it is written again.
    pub fn kill(&mut self, at: u32) {
        self.end(at, &[0; SECTOR], Tear::Dead);
    }

    /// Sector `at` misreads the next `times` it is read.
    pub fn sicken(&mut self, at: u32, times: u32, how: Sick) {
        self.sick.insert(at, (times, how));
    }

    /// The card does nothing asked of it in the next `calls` to read or write.
    pub fn vanish(&mut self, calls: u32) {
        (self.away, self.until_away) = (calls, None);
    }

    /// As [`Self::vanish`], from the first call after `reads` more sectors are read.
    pub fn vanish_after(&mut self, reads: u32, calls: u32) {
        self.until_away = Some((self.reads.saturating_add(reads), calls));
    }

    fn is_away(&mut self) -> bool {
        if let Some((_, calls)) = self.until_away.take_if(|(reads, _)| self.reads >= *reads) {
            self.away = calls;
        }
        let away = self.away > 0;
        self.away = self.away.saturating_sub(1);
        away
    }

    /// What sector `at` holds.
    ///
    /// # Panics
    ///
    /// For one outside the area.
    #[must_use]
    pub fn sector(&self, at: u32) -> [u8; SECTOR] {
        assert!(at < self.sectors, "sector {at} is outside the area");
        self.held.get(&at).copied().unwrap_or_else(|| noise(at, 0))
    }

    /// Whether sector `at` reads.
    #[must_use]
    pub fn reads_at(&self, at: u32) -> bool {
        !self.dead.contains(&at)
    }

    /// Leaves sector `at` as `tear` says a write of `new` ended.
    fn end(&mut self, at: u32, new: &[u8; SECTOR], tear: Tear) {
        let mut torn = self.sector(at);
        match tear {
            Tear::Old => return,
            Tear::New => torn = *new,
            Tear::Half => torn[..SECTOR / 2].copy_from_slice(&new[..SECTOR / 2]),
            Tear::Noise | Tear::Dead => torn = noise(at, 99),
        }
        self.held.insert(at, torn);
        if tear == Tear::Dead {
            self.dead.insert(at);
        } else {
            self.dead.remove(&at);
        }
    }

    fn fail(&mut self, off: bool) -> Fault {
        self.cut = None;
        self.off = off;
        if off {
            Fault::Off
        } else {
            Fault::Failed
        }
    }

    fn land(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        if let Some(Cut { when: When::Call(left, _), .. }) = &mut self.cut {
            if let Some(fewer) = left.checked_sub(1) {
                *left = fewer;
            } else if let Some(Cut { when: When::Call(_, ends), off }) = self.cut.take() {
                for (place, tear) in ends {
                    let Some(to) = i64::from(at)
                        .checked_add(place)
                        .and_then(|to| u32::try_from(to).ok())
                        .filter(|&to| to < self.sectors)
                    else {
                        continue;
                    };
                    match usize::try_from(place).ok().and_then(|n| data.get(n)) {
                        Some(new) => self.end(to, &new.0, tear),
                        // A neighbour has nothing new to hold.
                        None if tear == Tear::New => {}
                        None => self.end(to, &noise(to, 98), tear),
                    }
                }
                return Err(self.fail(off));
            }
        }
        self.calls += 1;
        self.log.push((at, u32::try_from(data.len()).unwrap_or(u32::MAX)));
        (at..).zip(data).try_for_each(|(at, s)| self.write_one(at, &s.0))
    }

    fn write_one(&mut self, at: u32, new: &[u8; SECTOR]) -> Result<(), Fault> {
        let old = self.sector(at);
        if let Some(Cut { when: When::Sector(left, tear), off }) = &mut self.cut {
            if *left == 0 {
                let (tear, off) = (*tear, *off);
                self.end(at, new, tear);
                return Err(self.fail(off));
            }
            *left -= 1;
        }
        self.writes += 1;
        let mut new = *new;
        if let Some(left) = &mut self.misprint {
            if *left == 0 {
                new[100] ^= 1;
                self.misprint = None;
            } else {
                *left -= 1;
            }
        }
        self.held.insert(at, new);
        self.dead.remove(&at);
        if self.cache > 0 {
            self.cached.push_back((at, old, new));
            while self.cached.len() > self.cache {
                self.cached.pop_front();
            }
        }
        Ok(())
    }
}

#[allow(clippy::unused_async_trait_impl, reason = "it never waits")]
impl Card for FakeCard {
    type Error = Fault;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Fault> {
        self.wait(self.waits).await;
        let done = self.read_now(at, out);
        self.wait(self.waits + if done.is_err() { self.fails_after } else { 0 }).await;
        done
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        self.wait(self.waits).await;
        let done = self.write_now(at, data);
        self.writing = Some(at..at.saturating_add(u32::try_from(data.len()).unwrap_or(u32::MAX)));
        self.wait(self.waits + if done.is_err() { self.fails_after } else { 0 }).await;
        self.writing = None;
        done
    }
}

impl FakeCard {
    async fn wait(&self, times: u32) {
        for _ in 0..times {
            yield_now().await;
        }
    }

    /// A write dropped before its end has the power go while the card programs: what is about its
    /// sectors is lost with them.
    fn lose_dropped(&mut self) {
        let Some(at) = self.writing.take() else { return };
        for at in at.start / 4 * 4..at.end.next_multiple_of(4) {
            self.spoil(at);
        }
    }

    fn read_now(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Fault> {
        self.lose_dropped();
        self.show();
        let mut fault = if self.off {
            Some(Fault::Off)
        } else if self.is_away() {
            Some(Fault::Failed)
        } else {
            None
        };
        for (at, s) in (at..).zip(out.iter_mut()) {
            self.reads += 1;
            s.0 = self.sector(at);
            if fault.is_some() {
                continue;
            }
            let sick = match self.sick.get_mut(&at) {
                Some((times, how)) if *times > 0 => {
                    *times -= 1;
                    Some(*how)
                }
                _ => None,
            };
            if sick == Some(Sick::Lies) {
                s.0 = noise(at, 1000 + self.reads);
            }
            if sick == Some(Sick::Errors) || self.dead.contains(&at) {
                fault = Some(Fault::Unreadable(at));
            }
        }
        let Some(fault) = fault else { return Ok(()) };
        // Nothing of a read that failed is to be used.
        for (at, s) in (at..).zip(out) {
            s.0 = noise(at, 2000 + self.reads);
        }
        Err(fault)
    }

    fn write_now(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        self.lose_dropped();
        self.ready()?;
        let places = (at..self.sectors).zip(data);
        let was: Vec<[u8; SECTOR]> = places.map(|(x, _)| self.sector(x)).collect();
        self.before(at, data);
        let done = self.land(at, data);
        self.written_over(at, &was);
        self.after(at, &was);
        self.show();
        done
    }
}

/// Turns for the life of the process, as [`Archive::mount`] takes them.
#[must_use]
pub fn turns() -> &'static Turns {
    Box::leak(Box::default())
}

#[must_use]
pub fn card<C: Card>(archive: &Archive<C>) -> &C {
    archive.index.card()
}

pub fn card_mut<C: Card>(archive: &mut Archive<C>) -> &mut C {
    archive.index.card_mut()
}

/// The slots and the units of `archive`'s part.
#[must_use]
pub fn size<C: Card>(archive: &Archive<C>) -> (u32, u32) {
    (archive.index.ring.slots(), archive.index.ring.units())
}

/// An archive no other task uses.
#[derive(Debug)]
pub struct Alone<'a, C: Card> {
    archive: RefCell<&'a mut Archive<C>>,
    turns: &'static Turns,
}

impl<'a, C: Card> Alone<'a, C> {
    pub fn new(archive: &'a mut Archive<C>) -> Self {
        let turns = archive.turns();
        Self { archive: RefCell::new(archive), turns }
    }
}

impl<C: Card> Shared for Alone<'_, C> {
    type Card = C;

    #[allow(clippy::unused_async_trait_impl, reason = "nothing to wait for")]
    async fn hold(&self) -> Result<impl DerefMut<Target = Archive<C>>, ErrorOf<Self>> {
        Ok(RefMut::map(self.archive.borrow_mut(), |a| &mut **a))
    }

    fn turns(&self) -> &'static Turns {
        self.turns
    }
}
