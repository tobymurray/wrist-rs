//! All who use the archive at once on a card that takes its time: finished workouts being kept, a
//! recorder, a phone copying records, the drive and the console. Any of them may be dropped at
//! any wait.

#![allow(clippy::cast_possible_truncation)]

mod common;
mod tasks;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::future::{poll_fn, Future};
use std::pin::pin;
use std::task::Poll;

use embassy_futures::select::{select, Either};
use embassy_futures::{block_on, yield_now};
use fit_encoder::VecSink;
use tasks::{drop_after, run, slow, Slow, Task, Watch};
use wrist_archive::fake::{Fault, Tear};
use wrist_archive::{
    check, keep, next, room, Archive, Capture, End, Error, File, Listed, Lock, NotKept, Reader,
    Record, Sector, Shared, Then, Unit, Volume, What,
};
use wrist_flash::plan::crc32;
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::format::Channels;
use wrist_workout::{Log, Nonce, Start, Summary};

const PLACE: u32 = 409_600;
const FIT: FitOptions<'static> = FitOptions::new(Creator::una_watch(Some(70)));
const EMPTY: Unit = [Sector::ZERO; 8];
/// What the recorder records, of how much of it there is.
const KIND: u8 = 7;

/// A recording's bytes from `from` on.
fn recorded(from: usize, len: usize) -> Vec<u8> {
    (from as u32..(from + len) as u32).map(|i| (i.wrapping_mul(31) ^ (i >> 9)) as u8).collect()
}

/// What the recorder has taken from its sensor and not given to the archive.
#[derive(Default)]
struct Buffer {
    bytes: RefCell<VecDeque<u8>>,
    /// Bytes it took in all, and no more come.
    taken: Cell<usize>,
    ended: Cell<bool>,
    most: Cell<usize>,
}

impl Buffer {
    /// The sensor's side.
    fn push(&self, n: usize) {
        self.bytes.borrow_mut().extend(recorded(self.taken.get(), n));
        self.taken.set(self.taken.get() + n);
        self.most.set(self.most.get().max(self.bytes.borrow().len()));
    }

    /// Some of the bytes after the first `from`, once there are any; none at the end.
    async fn some(&self, from: usize, out: &mut [u8]) -> usize {
        while self.bytes.borrow().len() <= from && !self.ended.get() {
            yield_now().await;
        }
        let bytes = self.bytes.borrow();
        let n = out.len().min(bytes.len().saturating_sub(from));
        for (to, &b) in out.iter_mut().zip(bytes.iter().skip(from)) {
            *to = b;
        }
        n
    }

    /// The first `n` are in the archive.
    fn given(&self, n: usize) {
        self.bytes.borrow_mut().drain(..n);
    }
}

/// How a raw recorder uses the archive: parts one after another, each closed when a workout asks
/// for the turn or its run is at the end of the area. Bytes leave its buffer once a part is known to
/// keep them. A pin is waited for; after `tries` other errors it goes on in a new part.
async fn record<S: Shared>(
    archive: &S,
    buffer: &Buffer,
    tries: u32,
) -> Result<Vec<u32>, wrist_archive::ErrorOf<S>> {
    let mut units = [EMPTY; 2];
    let mut parts = Vec::new();
    let (mut seen, mut failed) = (0, 0);
    // There is something to give before there is a part to give it to.
    while buffer.some(0, &mut [0]).await > 0 {
        let turn = archive.turns().stream().await;
        let capture = Capture {
            recording: 1,
            part: parts.len() as u16,
            kind: KIND,
            start_utc: 1_798_057_805,
            zone_quarters: None,
        };
        let opened = archive.hold().await?.open(turn, &mut units, capture).await;
        let mut part = match opened {
            Ok(part) => part,
            Err(Error::Pinned) => {
                archive.turns().unpinned(&mut seen).await;
                continue;
            }
            Err(e) if failed >= 9 => return Err(e),
            Err(_) => {
                failed += 1;
                continue;
            }
        };
        let seq = part.seq();
        // Bytes the part took, and those of them no longer in the buffer.
        let (mut took, mut gone, mut full) = (0, 0, false);
        let mut errors = 0;
        let kept = loop {
            let mut piece = [0; 512];
            let n = if full || (part.asked_for() && took > 0) {
                0
            } else {
                match select(buffer.some(took - gone, &mut piece), part.asked()).await {
                    Either::First(n) => n,
                    Either::Second(()) => 0,
                }
            };
            let done = if n > 0 {
                let grown = archive.hold().await?.grow(&mut part, &piece[..n]).await;
                grown.map(|n| (took, full) = (took + n, n == 0))
            } else {
                archive.hold().await?.close(&mut part, parts.len() as u32).await.map(drop)
            };
            let now = part.kept() as usize;
            buffer.given(now - gone);
            gone = now;
            match done {
                Ok(()) if n == 0 => break now,
                Ok(()) => {}
                Err(Error::Pinned) => archive.turns().unpinned(&mut seen).await,
                Err(_) => {
                    errors += 1;
                    if errors == tries {
                        drop(part);
                        // What failed may be on the card all the same.
                        let there = loop {
                            match archive.hold().await?.record(seq).await {
                                Ok(there) => break there,
                                Err(Error::Unread) => break None,
                                Err(e) if failed >= 9 => return Err(e),
                                Err(_) => failed += 1,
                            }
                        };
                        break there.map_or(gone, |r| gone.max(r.len as usize));
                    }
                }
            }
        };
        buffer.given(kept - gone);
        parts.push(seq);
    }
    Ok(parts)
}

/// How phone sync uses it: each record after `last` told, pinned, copied in the phone's pieces and
/// marked. A record that takes longer than `limit` lets go of its pin.
async fn sync<S: Shared, T: Future<Output = ()>>(
    archive: &S,
    mut last: u32,
    limit: impl Fn() -> T,
) -> Result<(BTreeMap<u32, Vec<u8>>, Vec<u32>), wrist_archive::ErrorOf<S>> {
    let (mut copies, mut unread) = (BTreeMap::new(), Vec::new());
    while let Some(listed) = next(archive, last).await? {
        let r = match listed {
            Listed::Unread(seq) => {
                last = seq;
                unread.push(seq);
                continue;
            }
            Listed::Record(r) => r,
        };
        last = r.seq;
        if r.exported {
            continue;
        }
        // It may have gone since it was listed: pinned is what says it stays.
        let pin = match archive.hold().await?.pin(Reader::Phone, r.seq) {
            Err(Error::NoSuchRecord) => continue,
            pin => pin?,
        };
        let copy = async {
            let mut copy = Vec::new();
            while copy.len() < r.len as usize {
                let mut piece = [0; 448];
                let mut held = archive.hold().await?;
                match held.read_at(&r, copy.len() as u32, &mut piece).await {
                    Ok(n) => copy.extend_from_slice(&piece[..n]),
                    Err(Error::NoSuchRecord | Error::Unread) => return Ok(None),
                    Err(e) => return Err(e),
                }
                drop(held);
                yield_now().await;
            }
            Ok(Some(copy))
        };
        match select(copy, limit()).await {
            Either::First(copy) => {
                if let Some(copy) = copy? {
                    assert_eq!(crc32(&copy), r.crc);
                    archive.hold().await?.mark_exported(&r).await?;
                    copies.insert(r.seq, copy);
                }
            }
            Either::Second(()) => {}
        }
        drop(pin);
    }
    Ok((copies, unread))
}

/// Never.
fn no_limit() -> std::future::Pending<()> {
    std::future::pending()
}

fn workouts(n: u32, seconds: u32) -> (Log<FakeFlash>, Vec<Summary>) {
    let mut log = Log::mount(FakeFlash::new(16, 1)).unwrap().0;
    let all = (0..n)
        .map(|n| {
            let start = Start {
                utc: 1_798_000_000 + n * 10_000,
                sport: 62,
                sub_sport: 0,
                channels: Channels::HEART_RATE,
                zone_quarters: Some(-20),
            };
            let id = log.begin(start).unwrap();
            for t in 0..seconds {
                log.heart_rate(t, Some(100 + ((t + n) % 70) as u8)).unwrap();
            }
            log.stop(seconds + 5).unwrap();
            log.find(id).unwrap()
        })
        .collect();
    (log, all)
}

/// Keeps each, as the keep task does: what a pin is in the way of once that may have changed.
async fn keep_all(archive: &Watch, mut log: FakeFlash, all: &[Summary]) -> Vec<u32> {
    let (mut unit, mut seen, mut kept) = (EMPTY, 0, Vec::new());
    for s in all {
        loop {
            match keep(archive, &mut log, s, &FIT, &mut unit, yield_now).await {
                Ok(k) => break kept.push(k.seq),
                Err(NotKept::Archive(Error::Pinned)) => {
                    archive.turns().unpinned(&mut seen).await;
                }
                Err(e) => panic!("{e:?}"),
            }
        }
    }
    kept
}

/// The records held and what each has.
fn contents(a: &mut Archive<Slow>) -> Vec<(Record, Vec<u8>)> {
    let (all, unread) = common::list(a);
    assert_eq!(unread, []);
    all.into_iter()
        .map(|r| {
            let mut out = vec![0; r.len as usize];
            assert_eq!(block_on(a.read_at(&r, 0, &mut out)), Ok(out.len()));
            assert_eq!(crc32(&out), r.crc);
            (r, out)
        })
        .collect()
}

/// The recording's parts in `all` follow on from one another up to the last byte.
fn check_recording(all: &[(Record, Vec<u8>)], len: usize) {
    let parts: Vec<_> = all
        .iter()
        .filter_map(|(r, bytes)| match r.what {
            What::Capture { capture, end } => Some((capture.part, end, bytes)),
            What::Workout { .. } => None,
        })
        .collect();
    assert!(parts.windows(2).all(|w| w[0].0 + 1 == w[1].0));
    assert!(parts.iter().all(|(n, end, _)| *end == End::Closed { duration: u32::from(*n) }));
    let there: Vec<u8> = parts.iter().flat_map(|(_, _, bytes)| bytes.iter().copied()).collect();
    assert!(there == recorded(len - there.len(), there.len()));
}

/// Everyone at once, on a ring that goes round. All finish: none is starved, and no wake is lost.
#[test]
fn all_go_on_beside_each_other_and_each_gets_what_is_its() {
    const LEN: usize = 400_000;
    let (log, all) = workouts(4, 1500);
    let log = log.into_inner();
    for (units, seed) in [(400, 0), (60, 0), (90, 1), (60, 2), (120, 3), (60, 4), (75, 5)] {
        let shape = common::shape(16, units);
        let archive = Watch::mount(&slow(shape, PLACE), PLACE, shape);
        let buffer = Buffer::default();
        let (kept, parts) = (RefCell::default(), RefCell::default());
        let (copied, driven) = (Cell::new(0), Cell::new(0));
        let mut tasks: Vec<Task<'_>> = Vec::new();
        tasks.push(Box::pin(async {
            let now = Box::pin(keep_all(&archive, log.clone(), &all)).await;
            kept.replace(now);
        }));
        tasks.push(Box::pin(async {
            let now = Box::pin(record(&archive, &buffer, 3)).await.unwrap();
            parts.replace(now);
        }));
        tasks.push(Box::pin(async {
            while buffer.taken.get() < LEN {
                buffer.push(1000);
                for _ in 0..8 {
                    yield_now().await;
                }
            }
            buffer.ended.set(true);
        }));
        tasks.push(Box::pin(async {
            loop {
                copied.set(copied.get() + sync(&archive, 0, no_limit).await.unwrap().0.len());
                yield_now().await;
            }
        }));
        tasks.push(Box::pin(async {
            loop {
                let mut table = [File::EMPTY; 3];
                let volume = Volume::open(&archive, &mut table).await.unwrap();
                let mut first = Vec::new();
                for pass in 0..2 {
                    for at in (volume.sectors() - 8 * units..volume.sectors()).step_by(64) {
                        let mut out = [Sector::ZERO; 8];
                        let mut held = archive.hold().await.unwrap();
                        volume.read(&mut held, at, &mut out).await.unwrap();
                        drop(held);
                        if pass == 0 {
                            first.push(out);
                        } else {
                            assert!(first.remove(0) == out, "the drive changed under its reader");
                        }
                        yield_now().await;
                    }
                }
                driven.set(driven.get() + 1);
                drop(volume);
                // One always up would keep what it shows for good, and a small ring from all.
                for _ in 0..500 {
                    yield_now().await;
                }
            }
        }));
        tasks.push(Box::pin(async {
            loop {
                room(&archive).await.unwrap();
                yield_now().await;
            }
        }));
        run(tasks, 3, seed);
        assert_eq!(kept.borrow().len(), all.len());
        assert!(copied.get() > 0 && driven.get() > 0, "{units} {seed}");
        let mut a = archive.again(PLACE, shape);
        let held = contents(&mut a);
        check_recording(&held, LEN);
        if units == 400 {
            assert_eq!(held.len(), kept.borrow().len() + parts.borrow().len());
            for (s, seq) in all.iter().zip(kept.borrow().iter()) {
                let VecSink(fit) =
                    write_fit(&mut log.clone(), s.header.id(), &FIT, VecSink::default()).unwrap();
                assert!(held.iter().any(|(r, bytes)| r.seq == *seq && *bytes == fit));
            }
        }
    }
}

/// Any one write fails, however it ends: the parts have the whole recording, and none of it twice,
/// whether the write is tried again or a new part is begun at once.
#[test]
fn a_recording_is_whole_whichever_write_fails() {
    let shape = common::shape(16, 60);
    for (tries, tear) in [1, 3].into_iter().flat_map(|tries| Tear::ALL.map(|tear| (tries, tear))) {
        for calls in 0.. {
            let card = slow(shape, PLACE);
            card.card.borrow_mut().fail_call(calls, vec![(0, tear)]);
            let before = card.card.borrow().calls;
            let archive = Watch::mount(&card, PLACE, shape);
            let buffer = Buffer::default();
            buffer.push(12 * 4096 + 100);
            buffer.ended.set(true);
            block_on(record(&archive, &buffer, tries)).unwrap();
            let what = format!("{calls} {tear:?}, {tries} tries");
            let mut a = archive.again(PLACE, shape);
            let (all, unread) = common::list(&mut a);
            assert!(unread.is_empty() || (tear, tries) == (Tear::Dead, 1), "{what}");
            let mut there = Vec::new();
            for r in &all {
                let mut out = vec![0; r.len as usize];
                block_on(a.read_at(r, 0, &mut out)).unwrap();
                there.extend(out);
            }
            assert!(there == recorded(0, 12 * 4096 + 100), "{} there, {what}", there.len());
            if card.card.borrow().calls - before <= calls {
                break;
            }
        }
    }
}

/// A recorder that has no more to give, and is not at its end, does not keep a workout waiting.
#[test]
fn a_quiet_recorder_closes_its_part_for_a_workout() {
    let (mut log, all) = workouts(1, 60);
    let shape = common::shape(16, 60);
    for len in [1, 1000, 4096, 10_000] {
        let archive = Watch::mount(&slow(shape, PLACE), PLACE, shape);
        let buffer = Buffer::default();
        buffer.push(len);
        run(
            vec![
                Box::pin(async {
                    for _ in 0..500 {
                        yield_now().await;
                    }
                    let mut unit = EMPTY;
                    let kept = keep(&archive, log.flash(), &all[0], &FIT, &mut unit, yield_now);
                    assert_eq!(kept.await.map(|k| k.seq), Ok(2), "{len}");
                }),
                Box::pin(async { record(&archive, &buffer, 3).await.map(drop).unwrap() }),
            ],
            1,
            0,
        );
    }
}

/// A finished workout waits for the part being written and no other.
#[test]
fn a_workout_goes_before_the_next_part_however_often_the_recorder_asks() {
    let (mut log, all) = workouts(1, 600);
    for seed in 0..20 {
        let shape = common::shape(4096, 4000);
        let archive = Watch::mount(&slow(shape, PLACE), PLACE, shape);
        let buffer = Buffer::default();
        let asked = Cell::new(0);
        let kept = Cell::new(0);
        run(
            vec![
                Box::pin(async {
                    // Until it waits it is not in the way.
                    yield_now().await;
                    let turn = archive.turns().workout().await;
                    asked.set(last(&archive).await);
                    drop(turn);
                    let seq =
                        keep(&archive, log.flash(), &all[0], &FIT, &mut { EMPTY }, yield_now).await;
                    kept.set(seq.unwrap().seq);
                }),
                Box::pin(async { record(&archive, &buffer, 3).await.map(drop).unwrap() }),
                Box::pin(async {
                    loop {
                        buffer.push(1000);
                        yield_now().await;
                    }
                }),
            ],
            1,
            seed,
        );
        assert!(asked.get() <= 1, "{} parts before it", asked.get());
    }
}

/// The newest number there is.
async fn last(archive: &Watch) -> u32 {
    archive.hold().await.unwrap().numbers().map_or(0, |all| *all.end())
}

/// A ring full of small records, walked by the drive, the console, a phone and a workout that looks
/// for itself: the recorder waits for no more than one piece of any one's work.
#[test]
fn a_recorder_is_held_up_by_no_walk() {
    let shape = common::shape(1024, 2400);
    let mut a =
        common::mount(slow(shape, PLACE).card.borrow().clone(), PLACE, shape.sectors()).unwrap();
    let bytes = [7; 116];
    for id in 1..=900 {
        let header = wrist_workout::Header {
            nonce: Nonce::new(id).unwrap(),
            start_utc: 1_798_057_805,
            zone_quarters: None,
            sport: 10,
            sub_sport: 0,
            channels: Channels::from_bits(0),
        };
        let raw = wrist_archive::Raw { len: 16, crc: crc32(&bytes[100..]) };
        let facts = wrist_archive::Facts::default();
        let new = wrist_archive::New { header, facts, fit_len: 100, raw };
        common::append(&mut a, new, &bytes).unwrap();
        common::export(&mut a, id).unwrap();
    }
    let full = Slow::of(a.into_inner());
    let (mut log, all) = workouts(1, 300);
    for seed in 0..4 {
        let card = full.copy();
        let calls = &card.calls;
        let archive = Watch::mount(&card, PLACE, shape);
        let most = Cell::new(0);
        let walks: Vec<Task<'_>> = vec![
            Box::pin(async {
                let mut units = [EMPTY; 2];
                let turn = archive.turns().stream().await;
                let capture = Capture {
                    recording: 1,
                    part: 0,
                    kind: KIND,
                    start_utc: 0,
                    zone_quarters: None,
                };
                let mut held = archive.hold().await.unwrap();
                let mut part = held.open(turn, &mut units, capture).await.unwrap();
                drop(held);
                for _ in 0..1500 {
                    let asked = calls.get();
                    let mut held = archive.hold().await.unwrap();
                    most.set(most.get().max(calls.get() - asked));
                    held.grow(&mut part, &[1; 512]).await.unwrap();
                    drop(held);
                    yield_now().await;
                }
            }),
            Box::pin(async {
                loop {
                    let _ =
                        keep(&archive, log.flash(), &all[0], &FIT, &mut { EMPTY }, yield_now).await;
                }
            }),
            Box::pin(async {
                loop {
                    let mut table = vec![File::EMPTY; 800];
                    let volume = Volume::open(&archive, &mut table).await.unwrap();
                    assert!(volume.files() > 0);
                }
            }),
            Box::pin(async {
                loop {
                    room(&archive).await.unwrap();
                }
            }),
            Box::pin(async {
                let mut last = 0;
                while let Some(listed) = next(&archive, last).await.unwrap() {
                    let Listed::Record(r) = listed else { panic!("{listed:?}") };
                    last = r.seq;
                    if let Some(c) = check(&archive, &r, &mut { EMPTY }).await.unwrap() {
                        assert!(c.is_whole(), "{r:?}");
                    }
                }
                std::future::pending::<()>().await;
            }),
            Box::pin(async {
                loop {
                    sync(&archive, 0, no_limit).await.unwrap();
                }
            }),
        ];
        run(walks, 1, seed);
        assert!(most.get() <= 40, "{} calls to the card, seed {seed}", most.get());
    }
}

/// Resolves after `polls`.
fn after(polls: u32) -> impl Future<Output = ()> {
    let mut left = polls;
    poll_fn(move |cx| {
        cx.waker().wake_by_ref();
        left = left.saturating_sub(1);
        if left == 0 {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
}

#[test]
fn a_phone_that_stops_reading_pins_nothing_past_its_limit() {
    let shape = common::shape(16, 60);
    let archive = Watch::mount(&slow(shape, PLACE), PLACE, shape);
    let buffer = Buffer::default();
    buffer.push(30 * 4096);
    buffer.ended.set(true);
    block_on(record(&archive, &buffer, 3)).unwrap();
    for limit in 1..200 {
        let (copies, unread) = block_on(sync(&archive, 0, || after(limit))).unwrap();
        assert_eq!((copies.len(), unread.len()), (0, 0));
        let pin = block_on(archive.hold()).unwrap().pin(Reader::Phone, 1);
        assert!(pin.is_ok(), "limit {limit}");
    }
    assert_eq!(block_on(sync(&archive, 0, no_limit)).unwrap().0.len(), 1);
    assert_eq!(block_on(sync(&archive, 0, no_limit)).unwrap().0.len(), 0, "it is exported");
}

/// A record that went, one never made and one that does not read now are told apart.
#[test]
fn a_phone_is_told_gone_from_unread() {
    let shape = common::shape(16, 60);
    let card = slow(shape, PLACE);
    let archive = Watch::mount(&card, PLACE, shape);
    let buffer = Buffer::default();
    buffer.push(30 * 4096);
    buffer.ended.set(true);
    block_on(record(&archive, &buffer, 3)).unwrap();
    card.card.borrow_mut().kill(common::data(16) + 8 * 4 + 1);
    let Some(Listed::Record(r)) = block_on(next(&archive, 0)).unwrap() else { panic!() };
    let mut a = archive.again(PLACE, shape);
    let mut out = [0; 448];
    assert_eq!(block_on(a.read_at(&r, 0, &mut out)), Ok(448));
    assert_eq!(block_on(a.read_at(&r, 3 * 4096 + 100, &mut out)), Err(Error::Unread));
    assert_eq!(block_on(a.record(77)), Ok(None));
    assert_eq!(a.pin(Reader::Phone, 77).err(), Some(Error::NoSuchRecord));
    drop(a);
    let again = Buffer::default();
    again.push(50 * 4096);
    again.ended.set(true);
    block_on(record(&archive, &again, 3)).unwrap();
    let mut a = block_on(archive.hold()).unwrap();
    assert_eq!(block_on(a.read_at(&r, 0, &mut out)), Err(Error::NoSuchRecord));
    assert_eq!(block_on(a.record(r.seq)), Ok(None));
}

/// Whoever is dropped at whichever wait, the others go on: the turn is free, nothing is pinned, and
/// what was there is there.
#[test]
fn whoever_is_dropped_at_any_wait_leaves_the_rest_to_go_on() {
    let shape = common::shape(16, 60);
    let (mut log, all) = workouts(2, 400);
    let first = slow(shape, PLACE);
    let before = {
        let archive = Watch::mount(&first, PLACE, shape);
        block_on(keep(&archive, log.flash(), &all[0], &FIT, &mut { EMPTY }, yield_now)).unwrap();
        contents(&mut archive.again(PLACE, shape))
    };
    for who in 0..4 {
        let mut ended = false;
        // A step of each wait to begin with, and longer ones further in.
        let mut polls = 1;
        while !ended {
            let archive = Watch::mount(&first.copy(), PLACE, shape);
            ended = match who {
                0 => {
                    let mut unit = EMPTY;
                    let kept = keep(&archive, log.flash(), &all[1], &FIT, &mut unit, yield_now);
                    drop_after(polls, kept).map(|kept| kept.unwrap()).is_some()
                }
                1 => {
                    let buffer = Buffer::default();
                    buffer.push(12 * 4096 + 9);
                    buffer.ended.set(true);
                    drop_after(polls, record(&archive, &buffer, 3)).map(|r| r.unwrap()).is_some()
                }
                2 => drop_after(polls, sync(&archive, 0, no_limit)).map(|r| r.unwrap()).is_some(),
                _ => {
                    let mut table = [File::EMPTY; 4];
                    drop_after(polls, async {
                        let volume = Volume::open(&archive, &mut table).await.unwrap();
                        let mut held = archive.hold().await.unwrap();
                        volume.read(&mut held, 0, &mut { EMPTY }).await.unwrap();
                    })
                    .is_some()
                }
            };
            let what = format!("{who} after {polls} polls");
            // The rest go on at once, with the same archive.
            let mut held = drop_after(9, archive.hold()).expect("nobody has it").unwrap();
            for reader in [Reader::Drive, Reader::Phone] {
                assert!(held.pin(reader, 1).is_ok(), "{what}");
            }
            drop(held);
            let buffer = Buffer::default();
            buffer.push(9 * 4096 + 9);
            buffer.ended.set(true);
            let parts = block_on(record(&archive, &buffer, 3)).unwrap();
            let kept =
                block_on(keep(&archive, log.flash(), &all[1], &FIT, &mut { EMPTY }, yield_now));
            let kept = kept.unwrap();
            for mounted in [false, true] {
                let now = if mounted {
                    contents(&mut archive.again(PLACE, shape))
                } else {
                    contents(&mut block_on(archive.hold()).unwrap())
                };
                assert!(now.iter().any(|(r, b)| r.seq == 1 && *b == before[0].1), "{what}");
                let of = |id: u32| {
                    now.iter()
                        .filter(|(r, _)| {
                            matches!(r.what, What::Workout { header, .. } if header.nonce.get() == id)
                        })
                        .count()
                };
                assert_eq!(
                    (of(all[0].header.nonce.get()), of(all[1].header.nonce.get())),
                    (1, 1),
                    "{what}"
                );
                assert!(now.iter().any(|(r, _)| r.seq == kept.seq), "{what}");
                let part = now.iter().find(|(r, _)| r.seq == parts[0]).unwrap();
                assert!(part.1 == recorded(0, 9 * 4096 + 9), "{what}");
            }
            polls += 1 + polls / 60;
        }
        assert!(polls > 9, "{who} {polls}");
    }
}

/// Polls `f`, counting.
async fn counted<T>(polls: &Cell<u32>, f: impl Future<Output = T>) -> T {
    let mut f = pin!(f);
    poll_fn(|cx| {
        polls.set(polls.get() + 1);
        f.as_mut().poll(cx)
    })
    .await
}

/// Many that wait for the archive each wait asleep, and have it in the order they came; one that
/// stops waiting holds up none.
#[test]
fn who_waits_for_the_archive_sleeps_until_it_is_its_turn() {
    for (waiting, seed) in (1..=7).flat_map(|n| (0..20).map(move |seed| (n, seed))) {
        let lock = Lock::new(());
        let polls: Vec<Cell<u32>> = (0..waiting).map(|_| Cell::new(0)).collect();
        let order = RefCell::new(Vec::new());
        let mut tasks: Vec<Task<'_>> = vec![Box::pin(async {
            let held = lock.lock().await;
            for _ in 0..1000 {
                yield_now().await;
            }
            assert!(polls.iter().all(|p| p.get() <= 1), "{polls:?}");
            drop(held);
            // Behind all who wait already.
            drop(lock.lock().await);
            order.borrow_mut().push(waiting);
        })];
        for (n, polls) in polls.iter().enumerate() {
            let (lock, order) = (&lock, &order);
            tasks.push(Box::pin(async move {
                for _ in 0..=n {
                    yield_now().await;
                }
                if n % 3 == 1 {
                    drop(select(after(1001), lock.lock()).await);
                    return;
                }
                let held = counted(polls, lock.lock()).await;
                order.borrow_mut().push(n);
                yield_now().await;
                drop(held);
            }));
        }
        run(tasks, 1 + waiting, seed);
        let want: Vec<usize> = (0..waiting).filter(|n| n % 3 != 1).chain([waiting]).collect();
        assert_eq!(*order.borrow(), want, "{seed}");
        assert!(polls.iter().all(|p| p.get() <= 2), "{polls:?}");
    }
}

/// More wait than there are places for: they ask again and again, and still each has it.
#[test]
fn none_is_forgotten_however_many_wait() {
    for seed in 1..20 {
        let (lock, had) = (Lock::new(0), Cell::new(0));
        let tasks = (0..30)
            .map(|_| -> Task<'_> {
                Box::pin(async {
                    for _ in 0..3 {
                        let mut held = lock.lock().await;
                        yield_now().await;
                        *held += 1;
                        had.set(*held);
                    }
                })
            })
            .collect();
        run(tasks, 30, seed);
        assert_eq!(had.get(), 90);
    }
}

/// The first in line was woken, and is dropped before it runs.
#[test]
fn a_wake_that_is_dropped_goes_to_the_next() {
    let lock = Lock::new(());
    let held = Cell::new(Some(drop_after(1, lock.lock()).unwrap()));
    let mut first = Box::pin(lock.lock());
    assert!(drop_after(1, first.as_mut()).is_none());
    let first = Cell::new(Some(first));
    let polls = Cell::new(0);
    run(
        vec![
            Box::pin(async { drop(counted(&polls, lock.lock()).await) }),
            Box::pin(async {
                yield_now().await;
                drop(held.take());
                drop(first.take());
            }),
        ],
        2,
        0,
    );
    assert_eq!(polls.get(), 2);
}

/// Who waits for a turn, or for a pin to go, is asleep until one does.
#[test]
fn who_waits_for_a_turn_sleeps() {
    let turns = common::turns();
    let polls = Cell::new(0);
    let turn = Cell::new(Some(block_on(turns.workout())));
    let waits = |which: usize| -> Task<'_> {
        let polls = &polls;
        Box::pin(async move {
            match which {
                0 => drop(counted(polls, turns.workout()).await),
                1 => drop(counted(polls, turns.stream()).await),
                _ => counted(polls, turns.unpinned(&mut 0)).await,
            }
        })
    };
    let mut tasks: Vec<Task<'_>> = vec![Box::pin(async {
        for _ in 0..1000 {
            yield_now().await;
        }
        assert_eq!(polls.get(), 6);
        drop(turn.take());
    })];
    tasks.extend([1, 0, 1, 2, 2, 2].map(waits));
    run(tasks, 4, 0);
    // Each is woken at most by each turn given back or waited for.
    assert!(polls.get() <= 6 * 6, "{}", polls.get());
}

/// A turn waited for and not taken is no one's; one given back wakes who waits, a workout first.
#[test]
fn turns_go_to_workouts_first_and_none_is_lost() {
    let turns = common::turns();
    let first = block_on(turns.stream());
    assert!(!first.asked_for());
    {
        let mut waits = pin!(turns.workout());
        assert!(drop_after(1, waits.as_mut()).is_none());
        assert!(first.asked_for());
    }
    assert!(!first.asked_for());
    drop(first);
    let order = RefCell::new(Vec::new());
    for seed in 0..50 {
        order.borrow_mut().clear();
        let first = RefCell::new(Some(block_on(turns.stream())));
        run(
            vec![
                Box::pin(async {
                    drop(turns.stream().await);
                    order.borrow_mut().push("stream");
                }),
                Box::pin(async {
                    let _turn = turns.workout().await;
                    order.borrow_mut().push("workout");
                    yield_now().await;
                }),
                Box::pin(async {
                    // One that stops waiting leaves the turn to the others.
                    assert!(matches!(
                        select(turns.workout(), after(3)).await,
                        Either::Second(()) | Either::First(_)
                    ));
                }),
                Box::pin(async {
                    yield_now().await;
                    assert!(first.borrow().as_ref().unwrap().asked_for());
                    first.take();
                }),
            ],
            4,
            seed,
        );
        assert_eq!(*order.borrow(), ["workout", "stream"], "{seed}");
    }
}

/// Whoever has the turn and waits for something else is told once of a workout that waits.
#[test]
fn who_has_the_turn_is_told_of_a_workout() {
    let shape = common::shape(16, 60);
    let archive = Watch::mount(&slow(shape, PLACE), PLACE, shape);
    let polls = Cell::new(0);
    let turn = block_on(archive.turns().stream());
    let capture = Capture { recording: 1, part: 0, kind: KIND, start_utc: 0, zone_quarters: None };
    let mut units = [EMPTY; 2];
    let part =
        block_on(async { archive.hold().await.unwrap().open(turn, &mut units, capture).await });
    let part = Cell::new(Some(part.unwrap()));
    run(
        vec![
            Box::pin(async {
                let part = part.take().unwrap();
                counted(&polls, part.asked()).await;
                assert_eq!(polls.get(), 2);
                assert!(drop_after(1, part.asked()).is_some());
            }),
            Box::pin(async {
                for _ in 0..100 {
                    yield_now().await;
                }
                drop(archive.turns().workout().await);
            }),
        ],
        2,
        0,
    );
}

/// A turn is asked for with the archive not held: to hold it while waiting would stop who has the
/// turn from ever giving it back. Every user here does so; the drafts and parts take the turn as
/// an argument, so it cannot be waited for inside one.
#[test]
fn who_waits_for_a_turn_does_not_hold_the_archive() {
    let shape = common::shape(16, 60);
    let (mut log, all) = workouts(1, 60);
    let archive = Watch::mount(&slow(shape, PLACE), PLACE, shape);
    let turn = block_on(archive.turns().stream());
    let mut unit = EMPTY;
    let mut kept = pin!(keep(&archive, log.flash(), &all[0], &FIT, &mut unit, yield_now));
    for polls in 0..5000 {
        assert!(drop_after(1, kept.as_mut()).is_none());
        if turn.asked_for() {
            let free = drop_after(1, archive.hold()).is_some();
            assert!(free, "held while it waits, after {polls}");
        }
    }
    assert!(turn.asked_for());
    drop(turn);
    assert_eq!(block_on(kept).map(|k| k.seq), Ok(1));
}

#[test]
fn what_a_pin_was_in_the_way_of_is_tried_again() {
    assert_eq!(NotKept::<Fault>::from(Error::Pinned).then(), Then::NextThenUnpinned);
    assert_eq!(NotKept::<Fault>::from(Error::InUse).then(), Then::Next);
    assert_eq!(NotKept::<Fault>::from(Error::Lost).then(), Then::NextThenAgain);
    let turns = common::turns();
    let mut seen = 0;
    assert!(drop_after(3, turns.unpinned(&mut seen)).is_none());
}
