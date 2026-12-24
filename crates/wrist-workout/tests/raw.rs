//! An activity copied out of the log renders as it does from it, while other tasks run, and is
//! told from one the ring has taken.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]

use core::cell::{Cell, RefCell};
use std::convert::Infallible;

use embassy_futures::{block_on, yield_now};
use fit_encoder::{AsyncSink, VecSink, WriteError};
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{write_fit, write_fit_async, Creator, FitOptions, RenderError};
use wrist_workout::format::{Channels, Entry, Header, QUAD};
use wrist_workout::raw::CopyError;
use wrist_workout::sample::{Rower, Sample};
use wrist_workout::{raw, Flash, Log, Start, Summary, Unreadable};

const FIT: FitOptions<'static> = FitOptions::new(Creator::una_watch(60));

fn start(channels: Channels) -> Start {
    Start { utc: 1_790_000_000, sport: 4, sub_sport: 14, channels, zone_quarters: Some(4) }
}

fn log(pages: u16) -> Log<FakeFlash> {
    Log::mount(FakeFlash::new(pages, 3)).unwrap().0
}

/// `seconds` with pauses, laps, gaps and a clock step.
fn record(log: &mut Log<FakeFlash>, channels: Channels, seconds: u32) -> Summary {
    let id = log.start(start(channels)).unwrap();
    let mut t = 0;
    for n in 0..seconds {
        let position =
            (n % 5 != 0).then_some((515_000_000 + n as i32 * 300, -1_000_000 - n as i32 * 100));
        let rower = Rower { distance_cm: Some(n * 420), watts: Some(180), ..Rower::default() };
        log.record(t, Sample { heart_rate: Some(90 + (n % 80) as u8), rower, position }).unwrap();
        t += 1;
        match n % 700 {
            200 => log.lap(t).unwrap(),
            300 => {
                log.pause(t).unwrap();
                t += 30;
                log.resume(t).unwrap();
            }
            400 => t += 7,
            500 => log.clock_step(t, 3600).unwrap(),
            _ => {}
        }
    }
    log.stop(t).unwrap();
    log.find(id).unwrap()
}

fn copied(f: &mut impl Flash, s: &Summary) -> Result<Vec<u8>, CopyError<Infallible>> {
    copied_with(f, s, async || {})
}

fn copied_with(
    f: &mut impl Flash,
    s: &Summary,
    pace: impl AsyncFn(),
) -> Result<Vec<u8>, CopyError<Infallible>> {
    let mut bytes = Vec::new();
    block_on(raw::copy(f, s, pace, async |q| {
        bytes.extend_from_slice(q);
        Ok(())
    }))?;
    Ok(bytes)
}

/// The file written in steps, or why not.
fn written(
    f: &mut impl Flash,
    s: &Summary,
    pace: impl AsyncFn(),
) -> Result<Slow, WriteError<Infallible, RenderError>> {
    block_on(write_fit_async(f, s, &FIT, pace, Slow::default()))
}

fn every_kind() -> [(Channels, u32); 5] {
    let hr = Channels::HEART_RATE;
    [
        (hr, 1),
        (hr, 3000),
        (hr, 12_000),
        (hr.and(Channels::ROWER), 2500),
        (hr.and(Channels::POSITION), 2500),
    ]
}

#[test]
fn a_copy_renders_the_file_the_log_does() {
    for (channels, seconds) in every_kind() {
        let mut log = log(16);
        record(&mut log, channels, 40);
        let s = record(&mut log, channels, seconds);
        record(&mut log, channels, 40);
        let VecSink(fit) = write_fit(log.flash(), s.header.id, &FIT, VecSink::default()).unwrap();
        let bytes = copied(log.flash(), &s).unwrap();
        assert_eq!(bytes.len() as u32 + 16, s.bytes, "all but the mark's place");
        let digest = block_on(raw::digest(log.flash(), &s, async || {})).unwrap();
        assert_eq!(digest, (bytes.len() as u32, wrist_flash::plan::crc32(&bytes)));
        log.mark_archived(s.header.id).unwrap();
        assert_eq!(copied(log.flash(), &s).unwrap(), bytes, "marked or not");

        let mut copy = raw::log_of(&bytes).unwrap();
        let first = Entry::Page { seq: 1, continuing: None, ring: copy.pages() };
        assert_eq!(copy.read(0, 0), Ok(first.encode()));
        assert_eq!((copy.program(0, 1, &[0; 16]), copy.erase(0)), (Err(()), Err(())));
        let VecSink(again) = write_fit(&mut copy, s.header.id, &FIT, VecSink::default()).unwrap();
        assert!(again == fit, "{channels:?} {seconds}");
        let found = wrist_workout::read::find(&mut copy, s.header.id).unwrap();
        assert_eq!((found.duration, found.laps, found.damaged), (s.duration, s.laps, 0));
        assert_eq!(copied(&mut copy, &found).unwrap(), bytes);
    }
    for not_one in [&[][..], &[0; 16], &[0xFF; 32], &[0; 17]] {
        assert!(raw::log_of(not_one).is_none());
    }
}

/// A quad-word the flash cannot read is zeros in the copy, and costs the copy what it does the log.
#[test]
fn a_quad_word_that_does_not_read_costs_only_itself() {
    let mut log = log(8);
    let s = record(&mut log, Channels::HEART_RATE, 600);
    let mut f = log.into_inner();
    f.make_unreadable(s.at.page, s.at.quad + 9);
    let VecSink(fit) = write_fit(&mut f, s.header.id, &FIT, VecSink::default()).unwrap();
    let bytes = copied(&mut f, &s).unwrap();
    let mut copy = raw::log_of(&bytes).unwrap();
    assert_eq!(wrist_workout::read::find(&mut copy, s.header.id).unwrap().damaged, 1);
    let VecSink(again) = write_fit(&mut copy, s.header.id, &FIT, VecSink::default()).unwrap();
    assert!(again == fit);
}

/// A sink that waits.
#[derive(Debug, Default)]
struct Slow {
    bytes: Vec<u8>,
    size: Option<u32>,
}

impl AsyncSink for Slow {
    type Error = Infallible;

    async fn begin(&mut self, size: u32) -> Result<(), Infallible> {
        yield_now().await;
        self.size = Some(size);
        Ok(())
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), Infallible> {
        yield_now().await;
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn a_file_written_in_steps_is_the_same() {
    for (channels, seconds) in every_kind() {
        let mut log = log(16);
        let s = record(&mut log, channels, seconds);
        let VecSink(fit) = write_fit(log.flash(), s.header.id, &FIT, VecSink::default()).unwrap();
        let steps = Cell::new(0);
        let pace = async || {
            steps.set(steps.get() + 1);
            yield_now().await;
        };
        let slow = written(log.flash(), &s, pace).unwrap();
        // Of each pass.
        assert!(steps.get() / 2 >= s.bytes / 16 - 1 + s.duration / 2, "after each message too");
        assert_eq!(slow.size, Some(fit.len() as u32));
        assert!(slow.bytes == fit);
    }
}

#[test]
fn another_activity_in_its_place_is_not_it() {
    let mut log = log(4);
    let there = record(&mut log, Channels::HEART_RATE, 100);
    let s = Summary { header: Header { id: 9, ..there.header }, ..there };
    assert_eq!(block_on(raw::digest(log.flash(), &s, async || {})), None);
    let mut handed = 0;
    let copy = raw::copy(
        log.flash(),
        &s,
        async || {},
        async |_| {
            handed += 1;
            Ok::<_, Infallible>(())
        },
    );
    assert_eq!(block_on(copy), Err(CopyError::Gone));
    assert_eq!(handed, 0, "none of the other's");
    let e = written(log.flash(), &s, async || {}).unwrap_err();
    assert_eq!(e, WriteError::Source(RenderError::NotFound));
}

#[test]
fn a_copy_stops_at_the_first_quad_word_refused() {
    let mut log = log(4);
    let s = record(&mut log, Channels::HEART_RATE, 100);
    let mut taken = 0;
    let copy = raw::copy(
        log.flash(),
        &s,
        async || {},
        async |_| {
            taken += 1;
            if taken == 3 {
                Err("full")
            } else {
                Ok(())
            }
        },
    );
    assert_eq!(block_on(copy), Err(CopyError::Sink("full")));
    assert_eq!(taken, 3);
}

#[test]
fn an_activity_the_ring_took_is_not_there() {
    let mut log = log(4);
    let s = record(&mut log, Channels::HEART_RATE, 100);
    let before = block_on(raw::digest(log.flash(), &s, async || {})).unwrap();
    let mut gone = 0;
    while log.find(s.header.id).is_some() {
        assert_eq!(block_on(raw::digest(log.flash(), &s, async || {})), Some(before));
        record(&mut log, Channels::HEART_RATE, 900);
        gone += 1;
        assert!(gone < 100);
    }
    for _ in 0..30 {
        assert_eq!(block_on(raw::digest(log.flash(), &s, async || {})), None);
        assert!(written(log.flash(), &s, async || {}).is_err());
        record(&mut log, Channels::HEART_RATE, 333);
    }
}

/// The flash, shared by a log that records and a walk under way.
#[derive(Clone, Copy)]
struct Shared<'a>(&'a RefCell<FakeFlash>);

impl Flash for Shared<'_> {
    type Error = <FakeFlash as Flash>::Error;

    fn pages(&self) -> u16 {
        self.0.borrow().pages()
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        self.0.borrow_mut().read(page, quad)
    }

    fn program(&mut self, page: u16, quad: u16, q: &[u8; QUAD]) -> Result<(), Self::Error> {
        self.0.borrow_mut().program(page, quad, q)
    }

    fn erase(&mut self, page: u16) -> Result<(), Self::Error> {
        self.0.borrow_mut().erase(page)
    }
}

/// What `read` makes of a workout on two pages when another is recorded over the first of them at
/// its `at`th pause, and whether it got that far.
fn taken_at<T>(at: u32, read: impl Fn(&mut Shared<'_>, &Summary, &dyn Fn()) -> T) -> (T, bool) {
    let flash = RefCell::new(FakeFlash::new(3, 1));
    let mut log = Log::mount(Shared(&flash)).unwrap().0;
    let mut workout = |seconds| {
        let id = log.start(start(Channels::HEART_RATE)).unwrap();
        for t in 0..seconds {
            log.heart_rate(t, Some(100)).unwrap();
        }
        log.stop(seconds).unwrap();
        id
    };
    let id = workout(9000);
    let s = wrist_workout::read::find(&mut Shared(&flash), id).unwrap();
    workout(5400);
    let (workout, pauses) = (RefCell::new(workout), Cell::new(0));
    let got = read(&mut Shared(&flash), &s, &|| {
        pauses.set(pauses.get() + 1);
        if pauses.get() == at {
            workout.borrow_mut()(6000);
        }
    });
    (got, at != 0 && pauses.get() >= at)
}

/// Holds `read` to the whole or `gone`, its workout taken at every `step`th pause.
fn whole_or_gone<T: PartialEq>(
    step: usize,
    gone: &T,
    read: impl Fn(&mut Shared<'_>, &Summary, &dyn Fn()) -> T,
) {
    let (whole, _) = taken_at(0, &read);
    assert!(whole != *gone);
    let (mut wholes, mut gones) = (0, 0);
    for at in (1..).step_by(step) {
        let (got, taken) = taken_at(at, &read);
        if !taken {
            break;
        }
        wholes += u32::from(got == whole);
        gones += u32::from(got == *gone);
        assert_eq!(wholes + gones, at / step as u32 + 1, "neither, taken at pause {at}");
    }
    assert!(wholes > 0 && gones > 0, "{wholes} whole, {gones} gone");
}

#[test]
fn a_copy_whose_page_the_ring_takes_is_whole_or_says_so() {
    whole_or_gone(7, &Err(CopyError::Gone), |f, s, pace| copied_with(f, s, async || pace()));
}

#[test]
fn a_digest_whose_page_the_ring_takes_is_the_whole_s_or_none() {
    whole_or_gone(7, &None, |f, s, pace| block_on(raw::digest(f, s, async || pace())));
}

#[test]
fn a_file_whose_page_the_ring_takes_is_whole_or_an_error() {
    let gone = Err(WriteError::Source(RenderError::NotFound));
    whole_or_gone(97, &gone, |f, s, pace| written(f, s, async || pace()).map(|w| w.bytes));
}
