//! Every workout the watch has: those the log has and does not know to be archived, then the
//! archive's.

use embassy_futures::yield_now;

use wrist_workout::marks::Area;
use wrist_workout::{Flash, Header, Log, Scanned, Standing, Summary, WorkoutId};

use crate::archive::{Archive, Error, Record, What};
use crate::card::Card;
use crate::shared::{self, Listed, Shared};

/// The log as many tasks use it.
pub trait Logged {
    type Flash: Flash;
    /// How many quad-words of it to read at once ([`Log::scan_step`]).
    const STEPS: u16;

    /// `None` if it is not mounted.
    fn with<R>(&self, f: impl FnOnce(&mut Log<Self::Flash>) -> R) -> Option<R>;
}

/// Hands `found` the log's activities, oldest first, yielding on the way. `begin` comes before the
/// first, and again if the ring takes a page meanwhile and they are handed over anew. `false` if the
/// log is not mounted.
pub async fn each<L: Logged, T>(
    log: &L,
    acc: &mut T,
    begin: impl Fn(&mut T),
    found: impl Fn(&mut T, &Summary),
) -> bool {
    loop {
        begin(acc);
        let Some(mut scan) = log.with(Log::scan) else { return false };
        yield_now().await;
        loop {
            match log.with(|log| log.scan_step(&mut scan, L::STEPS, |s| found(acc, s))) {
                None => return false,
                Some(Scanned::Done) => return true,
                Some(Scanned::PageTaken) => break,
                Some(Scanned::More) => yield_now().await,
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// The log has it, being recorded or not, and no mark says that an archive that lists it does.
    Stored(Summary),
    Archived(Record),
    /// The archive has it as this record, which does not read now.
    Dead(u32, Header),
    /// This record does not read now, and neither it nor a mark in the log says whose it is.
    Unread(u32),
}

impl Entry {
    #[must_use]
    pub fn header(&self) -> Option<Header> {
        match self {
            Self::Stored(s) => Some(s.header),
            Self::Archived(Record { what: What::Workout { header, .. }, .. })
            | Self::Dead(_, header) => Some(*header),
            Self::Archived(_) | Self::Unread(_) => None,
        }
    }
}

/// What the archive's part of a list says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Unclaimed,
    /// It does not answer, or this build does not read it: the list says nothing of what it has.
    Failing,
}

impl Status {
    /// How the marks of a log's part stand that has those marked as archived too.
    fn alone(self) -> Standing {
        match self {
            Self::Unclaimed => Standing::Nothing,
            Self::Ready | Self::Failing => Standing::Unread,
        }
    }
}

impl<E> From<Error<E>> for Status {
    fn from(e: Error<E>) -> Self {
        match e {
            Error::Unclaimed => Self::Unclaimed,
            _ => Self::Failing,
        }
    }
}

/// What the archive says of one number.
enum Look {
    Is(Entry),
    /// Nothing, for good.
    Nothing,
    /// Nothing yet: it is the newest, and may be being written.
    NotYet,
}

async fn look<C: Card>(a: &mut Archive<C>, seq: u32) -> Result<Look, Error<C::Error>> {
    Ok(match shared::look(a, seq).await? {
        Some(Listed::Record(r @ Record { what: What::Workout { .. }, .. })) => {
            Look::Is(Entry::Archived(r))
        }
        Some(Listed::Unread(seq, Some(header))) => Look::Is(Entry::Dead(seq, header)),
        Some(Listed::Unread(seq, None)) => Look::Is(Entry::Unread(seq)),
        None if a.numbers().is_none_or(|all| seq >= *all.end()) => Look::NotYet,
        Some(Listed::Record(_)) | None => Look::Nothing,
    })
}

/// The most entries of a page.
pub const PAGE: usize = 5;
/// How many records that did not read a cursor carries past them.
const CARRIED: usize = 3;
/// The most records looked at for a page.
const LOOKS: u32 = 32;

const _: () = assert!(PAGE > CARRIED);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// In the log's part, after this workout.
    Log(Option<WorkoutId>),
    /// In the archive's, before those carried or after them.
    Carried,
    Archive,
    /// After this workout in a log's part that has those marked as archived too, and ends the list:
    /// the archive was as told when it was asked for its own.
    Alone(Status, Option<WorkoutId>),
}

/// Where a list goes on, or, after its last page, what a later one need not give again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    place: Place,
    /// The archive the numbers are of.
    area: Area,
    /// The last record passed.
    seq: u32,
    /// Those passed that did not read, each looked at again by every later list; 0 for none.
    carried: [u32; CARRIED],
    /// The first passed that there was no room to carry, or 0: a later list starts there.
    stop: u32,
}

impl Default for Cursor {
    fn default() -> Self {
        Self::of(Area([0; 8]))
    }
}

impl Cursor {
    const fn of(area: Area) -> Self {
        Self { place: Place::Log(None), area, seq: 0, carried: [0; CARRIED], stop: 0 }
    }

    fn carry(&mut self, seq: u32) {
        match self.carried.iter_mut().find(|n| **n == 0) {
            Some(free) => *free = seq,
            None if self.stop == 0 => self.stop = seq,
            None => {}
        }
    }

    fn let_go(&mut self, seq: u32) {
        for n in self.carried.iter_mut().filter(|n| **n == seq) {
            *n = 0;
        }
    }

    fn later(mut self) -> Self {
        if let Some(before) = self.stop.checked_sub(1) {
            (self.seq, self.stop) = (before, 0);
        }
        Self { place: Place::Log(None), ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    entries: [Option<Entry>; PAGE],
    pub cursor: Cursor,
    /// Whether there is another, at `cursor`.
    pub more: bool,
    pub archive: Status,
    /// What the marks of its workouts in the log are to be read by. One that they and this say is
    /// archived is there because the archive does not list it.
    pub standing: Standing,
}

impl Page {
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().flatten()
    }

    fn room(&self) -> usize {
        self.entries.iter().filter(|e| e.is_none()).count()
    }

    fn push(&mut self, entry: Entry) {
        if let Some(free) = self.entries.iter_mut().find(|e| e.is_none()) {
            *free = Some(entry);
        }
    }

    fn goes_on(&mut self) {
        self.more = true;
    }

    fn ends(&mut self) {
        self.cursor = self.cursor.later();
    }

    /// The archive cannot list its own: the log's part comes again, with those too.
    fn fails<E>(&mut self, e: Error<E>) {
        self.archive = e.into();
        self.cursor.place = Place::Alone(self.archive, None);
        self.goes_on();
    }

    /// The archive was claimed since the last look, and is now `area`: the list starts again.
    fn starts_again(&mut self, area: Area) {
        (self.entries, self.cursor) = ([None; PAGE], Cursor::of(area));
        self.goes_on();
    }
}

/// The list from `from` on, at most [`PAGE`] of it, or `None` if the log is not mounted. A workout
/// may be given again, as when it is archived between two pages, or the archive fails; none
/// that stays on the watch from a list's first page to its last is left out.
pub async fn page<L: Logged, S: Shared>(log: &L, archive: &S, from: Cursor) -> Option<Page> {
    let mut p = Page {
        entries: [None; PAGE],
        cursor: from,
        more: false,
        archive: Status::Ready,
        standing: Standing::Unread,
    };
    if !matches!(from.place, Place::Alone(..)) {
        match archive.hold().await {
            Ok(a) => {
                p.standing = a.standing().unwrap_or(Standing::Nothing);
                let area = a.area().digest();
                if area != from.area {
                    p.cursor = Cursor::of(area);
                }
            }
            Err(e) => p.cursor.place = Place::Alone(e.into(), None),
        }
    }
    let (after, by) = match p.cursor.place {
        Place::Log(after) => (after, Some(p.standing)),
        Place::Alone(status, after) => {
            (p.archive, p.standing) = (status, status.alone());
            (after, None)
        }
        Place::Carried | Place::Archive => {
            archived(archive, &mut p).await;
            return name(log, p.cursor.area, &mut p.entries).await.then_some(p);
        }
    };
    if stored(log, after, by, &mut p.entries).await? {
        let last = p.entries().last().and_then(Entry::header).map(|h| h.id());
        p.cursor.place = match by {
            Some(_) => Place::Log(last),
            None => Place::Alone(p.archive, last),
        };
        p.goes_on();
    } else if by.is_none() {
        p.ends();
    } else {
        p.cursor.place = Place::Carried;
        archived(archive, &mut p).await;
        return name(log, p.cursor.area, &mut p.entries).await.then_some(p);
    }
    Some(p)
}

/// The log's part after workout `after`, or all of it if the log no longer has that one: what is
/// left is newer. Whether there is more than `into` takes, or `None` if the log is not mounted.
async fn stored<L: Logged>(
    log: &L,
    after: Option<WorkoutId>,
    archive: Option<Standing>,
    into: &mut [Option<Entry>; PAGE],
) -> Option<bool> {
    let mut found = (into, false);
    let listed = each(
        log,
        &mut found,
        |(entries, more)| (**entries, *more) = ([None; PAGE], false),
        |(entries, more), s| {
            if !archive.is_some_and(|archive| s.marks.archived(&archive)) {
                match entries.iter_mut().find(|e| e.is_none()) {
                    Some(free) => *free = Some(Entry::Stored(*s)),
                    None => *more = true,
                }
            }
            if after == Some(s.header.id()) {
                (**entries, *more) = ([None; PAGE], false);
            }
        },
    )
    .await;
    listed.then_some(found.1)
}

/// Makes each [`Entry::Unread`] an [`Entry::Dead`] if a mark in the log says whose record of `area` it
/// is; `false` if that takes the log and it is not mounted.
async fn name<L: Logged>(log: &L, area: Area, mut entries: &mut [Option<Entry>]) -> bool {
    if !entries.iter().flatten().any(|e| matches!(e, Entry::Unread(_))) {
        return true;
    }
    each(
        log,
        &mut entries,
        |_| {},
        |entries, s| {
            let Some(kept) = s.marks.kept.filter(|kept| kept.area == area) else { return };
            for e in entries.iter_mut().flatten().filter(|e| **e == Entry::Unread(kept.seq)) {
                *e = Entry::Dead(kept.seq, s.header);
            }
        },
    )
    .await
}

/// Goes on with `p` through the archive.
async fn archived<S: Shared>(archive: &S, p: &mut Page) {
    let area = p.cursor.area;
    if p.cursor.place == Place::Carried {
        if p.room() < p.cursor.carried.iter().filter(|seq| **seq > 0).count() {
            return p.goes_on();
        }
        for n in 0..CARRIED {
            let Some(seq) = p.cursor.carried.get(n).copied().filter(|&seq| seq != 0) else {
                continue;
            };
            let mut a = match archive.hold().await {
                Ok(a) => a,
                Err(e) => return p.fails(e),
            };
            if a.area().digest() != area {
                return p.starts_again(a.area().digest());
            }
            match look(&mut a, seq).await {
                Ok(Look::Is(entry)) => {
                    p.push(entry);
                    if matches!(entry, Entry::Archived(_)) {
                        p.cursor.let_go(seq);
                    }
                }
                Ok(Look::Nothing) => p.cursor.let_go(seq),
                Ok(Look::NotYet) => {}
                Err(e) => return p.fails(e),
            }
            drop(a);
            yield_now().await;
        }
        p.cursor.place = Place::Archive;
    }
    let mut looks = 0;
    loop {
        let mut a = match archive.hold().await {
            Ok(a) => a,
            Err(e) => return p.fails(e),
        };
        if a.area().digest() != area {
            return p.starts_again(a.area().digest());
        }
        let Some(numbers) = a.numbers() else { return p.ends() };
        let seq = p.cursor.seq.saturating_add(1).max(*numbers.start());
        if seq > *numbers.end() || p.cursor.seq == u32::MAX {
            return p.ends();
        }
        if p.room() == 0 || looks == LOOKS {
            return p.goes_on();
        }
        looks = looks.saturating_add(1);
        match look(&mut a, seq).await {
            Ok(Look::Is(entry)) => {
                p.push(entry);
                if !matches!(entry, Entry::Archived(_)) {
                    p.cursor.carry(seq);
                }
            }
            Ok(Look::Nothing) => {}
            Ok(Look::NotYet) => return p.ends(),
            Err(e) => return p.fails(e),
        }
        p.cursor.seq = seq;
        drop(a);
        yield_now().await;
    }
}

/// The newest of the list, up to `N` of them, and how many are in the log's part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Newest<const N: usize> {
    entries: [Option<Entry>; N],
    pub stored: u32,
    /// How many of the archive's numbers looked at are [`Entry::Unread`].
    pub unread: u32,
    pub archive: Status,
    /// As [`Page::standing`].
    pub standing: Standing,
}

impl<const N: usize> Newest<N> {
    fn new(archive: Status, standing: Standing) -> Self {
        Self { entries: [None; N], stored: 0, unread: 0, archive, standing }
    }

    /// By when they began, the newest last.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().flatten()
    }

    /// Puts in `entry` by when it began, for the oldest if there is no room, or for one of the same
    /// workout that tells less; whether it was of one not there. The newer of two records is to come
    /// first.
    fn put(&mut self, entry: Entry) -> bool {
        let Some(id) = entry.header().map(|h| h.id()) else { return false };
        let began = |e: &Option<Entry>| e.and_then(|e| e.header()).map(|h| h.id());
        let tells = |e: &Entry| match e {
            Entry::Archived(_) => 2,
            Entry::Stored(_) => 1,
            Entry::Dead(..) | Entry::Unread(_) => 0,
        };
        // Archived, and its mark does not say so: not written, none left, or since the log was read.
        if let Some(same) = self.entries.iter_mut().find(|e| began(e) == Some(id)) {
            if same.is_some_and(|same| tells(&entry) > tells(&same)) {
                *same = Some(entry);
            }
            return false;
        }
        let older = |e: &&Option<Entry>| began(e).is_none_or(|e| e.start_utc <= id.start_utc);
        let at = self.entries.iter().take_while(older).count();
        if let Some(before) = self.entries.get_mut(..at) {
            before.rotate_left(1.min(at));
        }
        if let Some(place) = at.checked_sub(1).and_then(|at| self.entries.get_mut(at)) {
            *place = Some(entry);
        }
        true
    }

    /// Puts in the log's workouts but those `archive` has; whether the log is mounted.
    async fn put_stored<L: Logged>(&mut self, log: &L, archive: Option<Standing>) -> bool {
        let others = self.entries;
        each(
            log,
            self,
            |p| (p.entries, p.stored) = (others, 0),
            |p, s| {
                if !archive.is_some_and(|archive| s.marks.archived(&archive)) {
                    p.stored = p.stored.saturating_add(1);
                    p.put(Entry::Stored(*s));
                }
            },
        )
        .await
    }
}

/// The newest `N` of the list, of which the archive's are its last `N` by number, or `None` if the
/// log is not mounted.
pub async fn newest<L: Logged, S: Shared, const N: usize>(
    log: &L,
    archive: &S,
) -> Option<Newest<N>> {
    // Again if the archive is claimed meanwhile.
    'claimed: loop {
        let (area, standing, numbers) = match archive.hold().await {
            Ok(a) => (a.area(), a.standing().unwrap_or(Standing::Nothing), a.numbers()),
            Err(e) => return alone(log, e.into(), &[], 0).await,
        };
        let mut p = Newest::new(Status::Ready, standing);
        if !p.put_stored(log, Some(standing)).await {
            return None;
        }
        let mut left = N;
        let mut unread = [None; N];
        let mut numbers = numbers.into_iter().flatten().rev();
        while let Some(seq) = numbers.next().filter(|_| left > 0) {
            let looked = match archive.hold().await {
                Ok(a) if a.area() != area => continue 'claimed,
                Ok(mut a) => look(&mut a, seq).await,
                Err(e) => Err(e),
            };
            match looked {
                Ok(Look::Is(entry @ Entry::Unread(_))) => {
                    p.unread = p.unread.saturating_add(1);
                    if let Some(free) = unread.iter_mut().find(|e| e.is_none()) {
                        *free = Some(entry);
                    }
                }
                Ok(Look::Is(entry)) => left = left.saturating_sub(p.put(entry).into()),
                Ok(Look::Nothing | Look::NotYet) => {}
                Err(e) => return alone(log, e.into(), &p.entries, p.unread).await,
            }
            yield_now().await;
        }
        if !name(log, area.digest(), &mut unread).await {
            return None;
        }
        for entry in unread.into_iter().flatten().filter(|e| e.header().is_some()) {
            p.unread = p.unread.saturating_sub(1);
            p.put(entry);
        }
        return Some(p);
    }
}

/// The newest of all the log has and what the archive gave before it was as `archive` says.
async fn alone<L: Logged, const N: usize>(
    log: &L,
    archive: Status,
    given: &[Option<Entry>],
    unread: u32,
) -> Option<Newest<N>> {
    let mut p = Newest { unread, ..Newest::new(archive, archive.alone()) };
    for entry in given.iter().flatten().filter(|e| !matches!(e, Entry::Stored(_))) {
        p.put(*entry);
    }
    p.put_stored(log, None).await.then_some(p)
}
