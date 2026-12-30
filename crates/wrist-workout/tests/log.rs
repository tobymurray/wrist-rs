//! The log against a NOR flash that tears writes: what it records reads back, a reset at any
//! program or erase leaves a closed activity holding what was durable, and the ring rotates.

#![allow(clippy::cast_possible_truncation)]

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::ops::Range;

use proptest::prelude::*;
use wrist_workout::fake::{FakeError, FakeFlash, Tear};
use wrist_workout::format::{
    Entry, Marker, Quad, ENTRIES_PER_PAGE, MARKS, QUAD, QUADS_PER_PAGE, RETIRE_MARKS,
};
use wrist_workout::marks::Area;
use wrist_workout::read::{self, Event};
use wrist_workout::record::{Kind, LapBy, Plan, Recent, RECENT};
use wrist_workout::sample::Sample;
use wrist_workout::{
    Channels, Ending, Error, Flash, Header, Kept, Log, Loss, Mark, Marks, Nonce, Pick, Scanned,
    Standing, Start, Summary, Unreadable, WorkoutId, MAX_PAGES, NO_READING,
};

/// Seconds of heart rate a quad-word holds.
const PER_QUAD: u32 = match Channels::HEART_RATE.frames_per_quad() {
    Some(n) => n as u32,
    None => 0,
};

const START: Start = Start {
    utc: 1_764_590_400,
    sport: 4,
    sub_sport: 26,
    channels: Channels::HEART_RATE,
    zone_quarters: Some(-20),
};

/// The header and its marks' places.
const START_QUADS: u16 = 1 + MARKS;
/// The first entry after those of the first activity on a page.
const FIRST: u16 = 1 + START_QUADS;

fn nonce(n: u32) -> Nonce {
    Nonce::new(n).unwrap()
}

/// The activity the tests start as `n`.
fn name(n: u32) -> WorkoutId {
    WorkoutId { start_utc: START.utc, nonce: nonce(n) }
}

fn kept(area: u8, seq: u32) -> Mark {
    Mark::Kept(Kept { area: Area([area; 8]), seq })
}

fn holds(area: u8, first: u32, last: u32) -> Standing {
    Standing::Holds { area: Area([area; 8]), first, last }
}

fn begin(log: &mut Log<FakeFlash>, start: Start) -> Result<u32, Error<FakeError>> {
    log.begin(start).map(|id| id.nonce.get())
}

/// An event as the tests compare them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    Start(Header),
    Sample(u32, u8),
    Pause(u32),
    Resume(u32),
    Lap(u32),
    Clock(u32, i32),
    End(u32, Ending),
}

fn events(f: &mut FakeFlash, s: &Summary) -> Vec<Ev> {
    let mut out = Vec::new();
    let r = read::events(f, s, |e| -> Result<(), Infallible> {
        out.push(match e {
            Event::Start(h) => Ev::Start(h),
            Event::Sample { elapsed, sample } => {
                Ev::Sample(elapsed, sample.heart_rate.unwrap_or(NO_READING))
            }
            Event::Pause(t) => Ev::Pause(t),
            Event::Resume(t) => Ev::Resume(t),
            Event::Lap(t, _) => Ev::Lap(t),
            Event::ClockStep { elapsed, delta } => Ev::Clock(elapsed, delta),
            Event::End { elapsed, ending } => Ev::End(elapsed, ending),
        });
        Ok(())
    });
    let walked = r.unwrap().expect("its header is where the list says");
    assert_eq!(&walked, s, "walking it sums up as listing it does");
    out
}

fn list(log: &mut Log<FakeFlash>) -> Vec<Summary> {
    let mut all = Vec::new();
    log.activities(|s| all.push(*s));
    all
}

/// A strap's 0 reads as no reading.
fn told(bpm: Option<u8>) -> u8 {
    bpm.filter(|&b| b != 0).unwrap_or(NO_READING)
}

fn hr(t: u32) -> Option<u8> {
    match t % 17 {
        0 => None,
        5 => Some(0),
        _ => Some(90 + (t * 7 % 90) as u8),
    }
}

fn mount(f: FakeFlash) -> Log<FakeFlash> {
    Log::mount(f).unwrap().0
}

/// Starts, runs, laps, pauses, resumes, steps the clock and stops; returns what it issued.
fn workout(log: &mut Log<FakeFlash>, seconds: u32) -> Vec<Ev> {
    try_workout(log, seconds).unwrap()
}

fn try_workout(log: &mut Log<FakeFlash>, seconds: u32) -> Result<Vec<Ev>, Error<FakeError>> {
    let id = begin(log, START)?;
    let mut issued = vec![Ev::Start(header(id))];
    let mut t = 0;
    let run = |log: &mut Log<FakeFlash>, t: &mut u32, n: u32, issued: &mut Vec<Ev>| {
        for _ in 0..n {
            log.heart_rate(*t, hr(*t))?;
            issued.push(Ev::Sample(*t, told(hr(*t))));
            *t += 1;
        }
        Ok(())
    };
    run(log, &mut t, seconds / 3, &mut issued)?;
    log.lap(t, LapBy::Wearer)?;
    issued.push(Ev::Lap(t));
    run(log, &mut t, seconds / 3, &mut issued)?;
    log.pause(t)?;
    issued.push(Ev::Pause(t));
    t += 40;
    log.clock_step(t, 3600)?;
    issued.push(Ev::Clock(t, 3600));
    log.resume(t + 5)?;
    t += 5;
    issued.push(Ev::Resume(t));
    run(log, &mut t, seconds - 2 * (seconds / 3), &mut issued)?;
    t += 9; // a gap: nine seconds the watch missed
    run(log, &mut t, 3, &mut issued)?;
    log.stop(t)?;
    issued.push(Ev::End(t, Ending::Stopped));
    Ok(issued)
}

#[test]
fn a_workout_reads_back_as_recorded() {
    let mut log = mount(FakeFlash::new(4, 1));
    let issued = workout(&mut log, 600);
    let mut log = mount(log.into_inner());
    let all = list(&mut log);
    assert_eq!(all.len(), 1);
    let s = all[0];
    assert_eq!(events(log.flash(), &s), issued);
    assert_eq!(s.ending, Ending::Stopped);
    assert_eq!(s.samples, 603);
    assert_eq!(s.duration, 600 + 45 + 9 + 3);
    assert_eq!(s.timer, 600 + 9 + 3);
    assert_eq!(s.laps, 1);
    assert_eq!(s.clock_steps, 3600);
    assert_eq!(s.damaged, 0);
    let readings: Vec<u32> = (0..603)
        .map(|i| if i < 600 { i + if i >= 400 { 45 } else { 0 } } else { i + 54 })
        .filter_map(|t| hr(t).filter(|&b| b != 0).map(u32::from))
        .collect();
    let avg = (readings.iter().sum::<u32>() + readings.len() as u32 / 2) / readings.len() as u32;
    assert_eq!(s.heart_rate, Some((avg as u8, *readings.iter().max().unwrap() as u8)));
    assert_eq!(log.into_inner().reprograms(), 0);
}

#[test]
fn samples_wait_for_a_quad_word() {
    let mut log = mount(FakeFlash::new(2, 1));
    begin(&mut log, START).unwrap();
    for t in 0..PER_QUAD - 1 {
        log.heart_rate(t, Some(100)).unwrap();
        assert_eq!(log.buffered(), (t + 1) as u8);
        assert_eq!(log.durable().unwrap().samples, 0);
    }
    log.heart_rate(PER_QUAD - 1, Some(100)).unwrap();
    assert_eq!(log.buffered(), 0, "the last that fits programs the quad-word");
    assert_eq!(log.durable().unwrap().samples, PER_QUAD);
    assert_eq!(log.durable().unwrap().end, PER_QUAD);
    log.heart_rate(PER_QUAD, Some(100)).unwrap();
    log.flush().unwrap();
    assert_eq!((log.buffered(), log.durable().unwrap().samples), (0, PER_QUAD + 1));
}

#[test]
fn calls_out_of_turn_are_refused() {
    let mut log = mount(FakeFlash::new(2, 1));
    assert_eq!(log.heart_rate(0, Some(1)), Err(Error::NotRecording));
    assert_eq!(log.stop(0), Err(Error::NotRecording));
    let bad = Start { channels: Channels::from_bits(8), ..START };
    assert_eq!(begin(&mut log, bad), Err(Error::Unsupported));
    assert_eq!(
        begin(&mut log, Start { zone_quarters: Some(i8::MIN), ..START }),
        Err(Error::Unsupported)
    );
    assert_eq!(begin(&mut log, Start { sport: 255, ..START }), Err(Error::Unsupported));
    assert_eq!(
        begin(&mut log, Start { sport: 5, sub_sport: 17, ..START }),
        Err(Error::Unsupported)
    );
    begin(&mut log, START).unwrap();
    assert_eq!(begin(&mut log, START), Err(Error::Recording));
    assert_eq!(log.sample(0, &[1, 2]), Err(Error::Frame));
    log.heart_rate(5, Some(1)).unwrap();
    assert_eq!(log.heart_rate(5, Some(1)), Err(Error::TimeWentBack));
    assert_eq!(log.lap(3, LapBy::Wearer), Err(Error::TimeWentBack));
    assert_eq!(log.resume(6), Err(Error::Running));
    log.pause(6).unwrap();
    assert_eq!(log.pause(7), Err(Error::Paused));
    assert_eq!(log.heart_rate(7, Some(1)), Err(Error::Paused));
    assert_eq!(log.stop(2), Err(Error::TimeWentBack));
    log.stop(8).unwrap();
    assert_eq!(log.recording(), None);
}

#[test]
fn a_reset_mid_program_is_closed_at_the_last_durable_sample() {
    for tear in [Tear::Clean, Tear::Partial] {
        for seed in 0..40 {
            let mut log = mount(FakeFlash::new(3, seed));
            begin(&mut log, START).unwrap();
            for t in 0..100 {
                log.heart_rate(t, Some(120)).unwrap();
            }
            let durable = log.durable().unwrap();
            log.flash().tear_after(1, tear);
            let mut t = 100;
            let failed = loop {
                match log.heart_rate(t, Some(130)) {
                    Ok(()) => t += 1,
                    Err(e) => break e,
                }
            };
            assert_eq!(failed, Error::Flash(FakeError::Reset));
            let mut f = log.into_inner();
            f.power_cycle();
            let (mut log, recovery) = Log::mount(f).unwrap();
            assert_eq!(recovery.last.unwrap().ending, Ending::Open);
            assert!(recovery.close.is_some());
            let s = list(&mut log)[0];
            assert_eq!(s.ending, Ending::ClosedAfterReset);
            let got = events(log.flash(), &s);
            let samples = got.iter().filter(|e| matches!(e, Ev::Sample(..))).count() as u32;
            match tear {
                Tear::Clean | Tear::Blank => assert_eq!(samples, durable.samples),
                // The torn quad-word may have been programmed in full.
                Tear::Partial => {
                    assert!(samples == durable.samples || samples == durable.samples + PER_QUAD);
                }
            }
            assert_eq!(*got.last().unwrap(), Ev::End(samples, Ending::ClosedAfterReset));
            // Mounting again finds nothing more to do.
            let (_, again) = Log::mount(log.into_inner()).unwrap();
            assert_eq!(again.close, None);
            assert_eq!(again.last.unwrap().ending, Ending::ClosedAfterReset);
        }
    }
}

#[test]
fn a_damaged_quad_word_is_skipped_and_counted() {
    let mut log = mount(FakeFlash::new(2, 1));
    begin(&mut log, START).unwrap();
    for t in 0..PER_QUAD * 5 {
        log.heart_rate(t, Some(100)).unwrap();
    }
    log.stop(PER_QUAD * 5).unwrap();
    let mut f = log.into_inner();
    f.make_unreadable(0, FIRST + 1);
    f.raw(0, FIRST + 2).unwrap()[5] ^= 0x10;
    let mut log = mount(f);
    let s = list(&mut log)[0];
    let want = (3 * PER_QUAD, 2, Ending::Stopped, 5 * PER_QUAD);
    assert_eq!((s.samples, s.damaged, s.ending, s.duration), want);
    let got = events(log.flash(), &s);
    let n = PER_QUAD as usize;
    assert_eq!(got[1], Ev::Sample(0, 100));
    assert_eq!(got[n], Ev::Sample(PER_QUAD - 1, 100));
    assert_eq!(
        got[n + 1],
        Ev::Sample(3 * PER_QUAD, 100),
        "a lost quad-word shifts nothing after it"
    );
}

fn record(log: &mut Log<FakeFlash>, seconds: Range<u32>, issued: &mut Vec<Ev>) {
    for t in seconds {
        log.heart_rate(t, hr(t)).unwrap();
        issued.push(Ev::Sample(t, told(hr(t))));
    }
}

/// Damages each of the activity's entries in turn, as a flipped bit or a failed read: every
/// sample read back is one recorded at that second, and at most a quad-word's go missing.
fn damage_each_entry(f: &FakeFlash, issued: &[Ev]) {
    let recorded: BTreeMap<u32, u8> = issued
        .iter()
        .filter_map(|&e| if let Ev::Sample(t, b) = e { Some((t, b)) } else { None })
        .collect();
    let per_quad = Channels::HEART_RATE.frames_per_quad().unwrap() as usize;
    let mut entries = Vec::new();
    let mut probe = f.clone();
    for page in 0..probe.pages() {
        for quad in 1..=ENTRIES_PER_PAGE {
            match Quad::decode(&probe.read(page, quad).unwrap(), probe.pages()) {
                Quad::Entry(Entry::Activity(_) | Entry::Mark(_)) | Quad::Erased => {}
                Quad::Entry(e) => entries.push((page, quad, e)),
                q => panic!("{q:?} at {page}:{quad}"),
            }
        }
    }
    for &(page, quad, entry) in &entries {
        for unreadable in [false, true] {
            let mut f = f.clone();
            if unreadable {
                f.make_unreadable(page, quad);
            } else {
                f.raw(page, quad).unwrap()[3] ^= 0x04;
            }
            let mut all = Vec::new();
            read::list(&mut f, |s| all.push(*s));
            let got = events(&mut f, &all[0]);
            let mut read = 0;
            for &e in &got {
                if let Ev::Sample(t, b) = e {
                    assert_eq!(recorded.get(&t), Some(&b), "{entry:?} damaged: a sample at {t}");
                    read += 1;
                }
            }
            assert!(read + per_quad >= recorded.len(), "{entry:?} damaged: {read} read");
            assert!(all[0].damaged >= 1 || matches!(entry, Entry::Marker { .. }));
        }
    }
}

/// Samples after a short gap, then a lap; after a long gap; after a pause.
#[test]
fn a_damaged_quad_word_moves_no_sample() {
    let mut log = mount(FakeFlash::new(2, 1));
    let id = begin(&mut log, START).unwrap();
    let mut issued = vec![Ev::Start(header(id))];
    record(&mut log, 0..30, &mut issued);
    record(&mut log, 100..105, &mut issued);
    log.lap(105, LapBy::Wearer).unwrap();
    record(&mut log, 105..200, &mut issued);
    record(&mut log, 600..700, &mut issued);
    log.pause(700).unwrap();
    log.resume(800).unwrap();
    record(&mut log, 800..830, &mut issued);
    log.stop(830).unwrap();
    damage_each_entry(&log.into_inner(), &issued);
}

#[test]
fn foreign_and_stale_pages_are_never_read_and_are_erased_before_use() {
    let mut f = FakeFlash::new(3, 1);
    assert_eq!(Log::mount(f.clone()).unwrap().1.other_format, None);
    f.fill(0, 0x00);
    f.fill(1, 0x5A);
    assert_eq!(Log::mount(f.clone()).unwrap().1.other_format, None);
    // A page header of another version, then what looks like entries.
    let mut other =
        wrist_workout::format::Entry::Page { seq: 9, continuing: None, ring: 3 }.encode();
    other[5] = 1;
    let crc = {
        let mut c = fit_encoder::Crc::new();
        c.update(b"wk");
        c.update(&3u16.to_le_bytes());
        c.update(&other[..14]);
        c.value()
    };
    other[14..].copy_from_slice(&crc.to_le_bytes());
    assert_eq!(Quad::decode(&other, 3), Quad::Foreign { version: 1 });
    *f.raw(2, 0).unwrap() = other;
    let header = wrist_workout::format::Entry::Activity(Header {
        nonce: nonce(1),
        start_utc: 1,
        sport: 0,
        sub_sport: 0,
        channels: Channels::HEART_RATE,
        zone_quarters: None,
    });
    *f.raw(2, 1).unwrap() = header.encode();
    let (mut log, recovery) = Log::mount(f).unwrap();
    assert_eq!((recovery.last, recovery.other_format), (None, Some(1)));
    assert_eq!(list(&mut log), []);
    let issued = workout(&mut log, PER_QUAD * u32::from(ENTRIES_PER_PAGE) * 2);
    let mut log = mount(log.into_inner());
    let all = list(&mut log);
    assert_eq!(all.len(), 1);
    assert_eq!(events(log.flash(), &all[0]), issued);
    let f = log.into_inner();
    assert_eq!((f.erases(0), f.erases(1), f.erases(2)), (1, 1, 1));
}

#[test]
fn the_ring_drops_the_oldest_activities_and_never_the_one_recording() {
    let mut log = mount(FakeFlash::new(3, 1));
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let mut ids = Vec::new();
    for seconds in [page, page, page / 2, page / 2] {
        workout(&mut log, seconds);
        ids.push(list(&mut log).last().unwrap().header.nonce.get());
    }
    let kept: Vec<u32> = list(&mut log).iter().map(|s| s.header.nonce.get()).collect();
    assert_eq!(kept, ids[1..], "the first, on the page reused, is gone");
    for s in list(&mut log) {
        assert_eq!(s.ending, Ending::Stopped);
        assert_eq!(s.damaged, 0);
    }
    // One activity longer than the ring: it stops at its end, keeping everything to there.
    let id = begin(&mut log, START).unwrap();
    let mut t = 0;
    let err = loop {
        match log.heart_rate(t, Some(140)) {
            Ok(()) => t += 1,
            Err(e) => break e,
        }
        assert!(t < 30_000, "never full");
    };
    assert_eq!(err, Error::Full);
    assert_eq!(log.heart_rate(t + 1, Some(140)), Err(Error::Full));
    log.stop(t + 2).unwrap();
    let all = list(&mut log);
    assert_eq!(all.len(), 1, "it took every page");
    let s = all[0];
    assert_eq!((s.header.nonce.get(), s.ending, s.duration), (id, Ending::Stopped, t + 2));
    // It started part way through a page.
    assert!(s.samples >= 2 * page && s.samples == t, "{} of {t}", s.samples);
    // The next one starts on the oldest page.
    workout(&mut log, 30);
    let ids: Vec<u32> = list(&mut log).iter().map(|s| s.header.nonce.get()).collect();
    assert_eq!(ids, [id + 1]);
}

#[test]
fn one_page_is_refused() {
    assert_eq!(Log::mount(FakeFlash::new(1, 1)).err(), Some(Error::TooFewPages));
    assert_eq!(Log::mount(FakeFlash::new(0, 1)).err(), Some(Error::TooFewPages));
}

#[test]
fn a_reset_at_every_operation_of_a_long_recording() {
    // Two workouts across three pages, torn at each program and erase in turn.
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let total = {
        let mut log = mount(FakeFlash::new(3, 1));
        workout(&mut log, page);
        workout(&mut log, page * 3 / 2);
        log.into_inner().ops()
    };
    for at in (1..=total).step_by(7).chain([total - 1, total]) {
        for tear in [Tear::Clean, Tear::Partial] {
            let mut f = FakeFlash::new(3, at);
            f.tear_after(at, tear);
            let mut log = mount(f);
            let _ = try_workout(&mut log, page).and_then(|_| try_workout(&mut log, page * 3 / 2));
            let mut f = log.into_inner();
            f.power_cycle();
            let mut log = mount(f);
            let all = list(&mut log);
            for s in &all {
                assert!(s.ending != Ending::Open || fills_the_ring(s, 3), "recovery closed it");
                let got = events(log.flash(), s);
                assert!(got.windows(2).all(|w| time(w[0]) <= time(w[1])), "times never go back");
            }
            // It records on.
            workout(&mut log, 50);
            let last = *list(&mut log).last().unwrap();
            assert_eq!((last.ending, last.samples), (Ending::Stopped, 53));
        }
    }
}

/// Whether an activity takes every page, leaving recovery no page for its close: it then
/// reads as ending at its last sample, and the next activity's header cuts it off.
fn fills_the_ring(s: &Summary, pages: u16) -> bool {
    let entries = s.bytes / QUAD as u32;
    entries + 2 > (u32::from(pages) - 1) * u32::from(ENTRIES_PER_PAGE)
}

fn time(e: Ev) -> u32 {
    match e {
        Ev::Start(_) => 0,
        Ev::Sample(t, _)
        | Ev::Pause(t)
        | Ev::Resume(t)
        | Ev::Lap(t)
        | Ev::Clock(t, _)
        | Ev::End(t, _) => t,
    }
}

/// Erases per page per hour of recording, an hour at a time with one boot between.
#[test]
fn wear() {
    let pages = 4;
    let hours = 200;
    let mut f = FakeFlash::new(pages, 1);
    for _ in 0..hours {
        let mut log = mount(f);
        begin(&mut log, START).unwrap();
        for t in 0..3600 {
            log.heart_rate(t, Some(120)).unwrap();
        }
        log.stop(3600).unwrap();
        f = log.into_inner();
    }
    let erases: Vec<u32> = (0..pages).map(|p| f.erases(p)).collect();
    // 3600 s is 328 sample quad-words, a header, its marks' places and a stop, 335 of a page's
    // 502 with the quad-word each boot skips: 200 hours fill about 133 pages, so each of four
    // is erased about 33 times, about 0.17 times an hour.
    let total: u32 = erases.iter().sum();
    assert!((132..=134).contains(&total), "{erases:?}");
    assert!(erases.iter().all(|&e| e.abs_diff(total / 4) <= 1), "{erases:?}");
    println!("wear: {erases:?} erases over {hours} h on {pages} pages");
}

/// A random workout, as calls on the log.
#[derive(Clone, Copy, Debug)]
enum Act {
    Start,
    Samples(u16),
    Gap(u8),
    Pause(u8),
    Resume(u8),
    Lap(u8),
    Clock(i32),
    Stop(u8),
    /// Marks the `n`th activity not being recorded, counting round.
    Mark(u8, Mark),
    /// What the archive holds changes.
    Stand(Standing),
    /// A reset at the `n`th program or erase from here.
    Reset(u16, bool),
    /// An ECC error in page `n`'s header, counting round, while its copy reads: with the copy
    /// lost to a reset too, it would be two faults.
    Unreadable(u8),
}

fn mark() -> impl Strategy<Value = Mark> {
    prop_oneof![
        4 => (1u8..3, 1u32..6).prop_map(|(area, seq)| kept(area, seq)),
        1 => Just(Mark::Saved),
        1 => Just(Mark::GivenUp),
    ]
}

fn standing() -> impl Strategy<Value = Standing> {
    prop_oneof![
        1 => Just(Standing::Unread),
        1 => Just(Standing::Nothing),
        4 => (1u8..3, 1u32..6, 0u32..5).prop_map(|(area, first, n)| holds(area, first, first + n)),
    ]
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        2 => Just(Act::Start),
        6 => (1u16..3000).prop_map(Act::Samples),
        1 => (1u8..60).prop_map(Act::Gap),
        2 => any::<u8>().prop_map(Act::Pause),
        2 => any::<u8>().prop_map(Act::Resume),
        2 => any::<u8>().prop_map(Act::Lap),
        1 => (-7200i32..7200).prop_map(Act::Clock),
        2 => any::<u8>().prop_map(Act::Stop),
        2 => (any::<u8>(), mark()).prop_map(|(n, m)| Act::Mark(n, m)),
        1 => standing().prop_map(Act::Stand),
        2 => (1u16..400, any::<bool>()).prop_map(|(n, p)| Act::Reset(n, p)),
        1 => any::<u8>().prop_map(Act::Unreadable),
    ]
}

/// Long workouts, often marked, that go round the ring.
fn long_act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => Just(Act::Start),
        8 => (2000u16..8000).prop_map(Act::Samples),
        1 => any::<u8>().prop_map(Act::Pause),
        1 => any::<u8>().prop_map(Act::Resume),
        2 => any::<u8>().prop_map(Act::Stop),
        4 => (any::<u8>(), mark()).prop_map(|(n, m)| Act::Mark(n, m)),
        2 => standing().prop_map(Act::Stand),
        1 => (1u16..400, any::<bool>()).prop_map(|(n, p)| Act::Reset(n, p)),
        1 => any::<u8>().prop_map(Act::Unreadable),
    ]
}

/// The test's own account of the activity being recorded.
struct Model {
    issued: Vec<Ev>,
    t: u32,
    running: bool,
    id: u32,
}

fn header(id: u32) -> Header {
    Header {
        nonce: nonce(id),
        start_utc: START.utc,
        sport: START.sport,
        sub_sport: START.sub_sport,
        channels: START.channels,
        zone_quarters: START.zone_quarters,
    }
}

/// After a reset: the activity recovery closed holds a prefix of what was issued, at least
/// what was durable, and ends where its last entry put it.
fn check_recovered(
    log: &mut Log<FakeFlash>,
    pages: u16,
    model: &Model,
    durable: Option<wrist_workout::Durable>,
    exact: bool,
) {
    let all = list(log);
    let Some(s) = all.iter().find(|s| s.header.nonce.get() == model.id) else {
        assert!(
            durable.is_none_or(|d| d.samples == 0 && d.end == 0),
            "a durable activity was lost"
        );
        return;
    };
    assert!(s.ending != Ending::Open || fills_the_ring(s, pages), "recovery closed it");
    let got = events(log.flash(), s);
    let (body, end) = got.split_at(got.len() - 1);
    assert!(model.issued.starts_with(body), "{body:?}\nis not a prefix of\n{:?}", model.issued);
    let samples = body.iter().filter(|e| matches!(e, Ev::Sample(..))).count() as u32;
    if let Some(d) = durable {
        assert!(samples >= d.samples, "{samples} < durable {}", d.samples);
        let Ev::End(t, _) = end[0] else { panic!() };
        assert!(t >= d.end, "ends at {t}, before durable {}", d.end);
        if exact {
            assert_eq!((samples, t), (d.samples, d.end));
        }
    }
}

/// What the ring may drop: of activities the log alone has, only those it counts; and a mark, once
/// programmed, stays.
#[derive(Default)]
struct Ledger {
    /// The marks of each activity: those programmed, and those a reset may have torn.
    marks: BTreeMap<u32, (Vec<Mark>, Vec<Mark>)>,
    /// The activities the log alone had at the last look, and the drops counted then, since mount.
    seen: Option<(BTreeSet<u32>, u32)>,
}

impl Ledger {
    fn check(&mut self, log: &mut Log<FakeFlash>) {
        let all = list(log);
        let listed: BTreeSet<u32> = all.iter().map(|s| s.header.nonce.get()).collect();
        for s in &all {
            let id = s.header.nonce.get();
            let (sure, torn) = self.marks.entry(id).or_default();
            for (mark, is) in [(Mark::Saved, s.marks.saved), (Mark::GivenUp, s.marks.given_up)] {
                assert!(is || !sure.contains(&mark), "{id} lost {mark:?}");
                assert!(!is || sure.contains(&mark) || torn.contains(&mark), "{id}: {mark:?}");
            }
            let kept = s.marks.kept.map(Mark::Kept);
            let newest = sure.iter().rfind(|m| matches!(m, Mark::Kept(_))).copied();
            assert!(kept == newest || kept.is_some_and(|k| torn.contains(&k)), "{id}: {kept:?}");
        }
        if let Some((before, dropped)) = &self.seen {
            let gone = before.difference(&listed).count() as u32;
            assert!(log.dropped_alone() - dropped >= gone, "dropped {gone} uncounted");
        }
        let archive = log.archive();
        let alone = all.iter().filter(|s| s.marks.alone(&archive)).map(|s| s.header.nonce.get());
        self.seen = Some((alone.collect(), log.dropped_alone()));
    }
}

#[allow(clippy::too_many_lines, reason = "one model's step per act")]
fn run(acts: &[Act], pages: u16, seed: u64) {
    let mut log = Log::mount(FakeFlash::new(pages, seed)).unwrap().0;
    let mut model: Option<Model> = None;
    let mut exact = true;
    let mut ledger = Ledger::default();
    for &a in acts {
        // An event goes in the model once the log took it, or once a flash error left it
        // possibly recorded.
        let maybe = |r: &Result<(), Error<FakeError>>| matches!(r, Ok(()) | Err(Error::Flash(_)));
        let result = match (a, model.as_mut()) {
            (Act::Start, None) => match begin(&mut log, START) {
                Ok(id) => {
                    model = Some(Model {
                        issued: vec![Ev::Start(header(id))],
                        t: 0,
                        running: true,
                        id,
                    });
                    Ok(())
                }
                Err(e) => Err(e),
            },
            (Act::Samples(n), Some(m)) if m.running => {
                let mut r = Ok(());
                for _ in 0..n {
                    let bpm = hr(m.t);
                    r = log.heart_rate(m.t, bpm);
                    if maybe(&r) {
                        m.issued.push(Ev::Sample(m.t, told(bpm)));
                        m.t += 1;
                    }
                    if r.is_err() {
                        break;
                    }
                }
                r
            }
            (Act::Gap(s), Some(m)) => {
                m.t += u32::from(s);
                Ok(())
            }
            (Act::Pause(dt), Some(m)) if m.running => {
                m.t += u32::from(dt);
                let r = log.pause(m.t);
                if maybe(&r) {
                    m.issued.push(Ev::Pause(m.t));
                    m.running = false;
                }
                r
            }
            (Act::Resume(dt), Some(m)) if !m.running => {
                m.t += u32::from(dt);
                let r = log.resume(m.t);
                if maybe(&r) {
                    m.issued.push(Ev::Resume(m.t));
                    m.running = true;
                }
                r
            }
            (Act::Lap(dt), Some(m)) => {
                m.t += u32::from(dt);
                let r = log.lap(m.t, LapBy::Wearer);
                if maybe(&r) {
                    m.issued.push(Ev::Lap(m.t));
                }
                r
            }
            (Act::Clock(d), Some(m)) => {
                let r = log.clock_step(m.t, d);
                if maybe(&r) {
                    m.issued.push(Ev::Clock(m.t, d));
                }
                r
            }
            (Act::Stop(dt), Some(m)) => {
                m.t += u32::from(dt);
                let r = log.stop(m.t);
                if r.is_ok() {
                    m.issued.push(Ev::End(m.t, Ending::Stopped));
                    let s =
                        list(&mut log).into_iter().find(|s| s.header.nonce.get() == m.id).unwrap();
                    assert_eq!(events(log.flash(), &s), m.issued);
                    model = None;
                    ledger.check(&mut log);
                }
                r
            }
            (Act::Mark(k, mark), _) => {
                let ids: Vec<u32> = list(&mut log)
                    .iter()
                    .filter(|s| !s.recording)
                    .map(|s| s.header.nonce.get())
                    .collect();
                match ids.get(usize::from(k) % ids.len().max(1)) {
                    Some(&id) => {
                        let marked = log.mark_named(name(id), mark);
                        let (sure, torn) = ledger.marks.entry(id).or_default();
                        match marked {
                            Ok(()) => {
                                sure.push(mark);
                                ledger.check(&mut log);
                                Ok(())
                            }
                            Err(Error::MarksSpent) => {
                                assert!(sure.len() + torn.len() >= usize::from(MARKS) - 1);
                                Ok(())
                            }
                            // Programs torn earlier that read as erased.
                            Err(Error::Flash(FakeError::Reprogrammed)) if !exact => Ok(()),
                            Err(e) => {
                                torn.push(mark);
                                ledger.seen = None;
                                Err(e)
                            }
                        }
                    }
                    None => Ok(()),
                }
            }
            (Act::Stand(archive), _) => {
                ledger.check(&mut log);
                log.archive_is(archive);
                ledger.check(&mut log);
                Ok(())
            }
            (Act::Reset(n, partial), _) => {
                exact &= !partial;
                log.flash()
                    .tear_after(u64::from(n), if partial { Tear::Partial } else { Tear::Clean });
                Ok(())
            }
            (Act::Unreadable(n), _) if exact => {
                let page = u16::from(n) % pages;
                let mut header = |q| {
                    matches!(
                        log.flash().raw(page, q).map(|q| Quad::decode(q, pages)),
                        Some(Quad::Entry(Entry::Page { .. }))
                    )
                };
                if header(HEADER_COPY) || !header(0) {
                    log.flash().make_unreadable(page, 0);
                }
                Ok(())
            }
            _ => Ok(()),
        };
        match result {
            Ok(()) | Err(Error::Flash(FakeError::Reset)) => {}
            Err(Error::Full) => {
                // Stop: it always fits, with the samples held in RAM, unless a tear is waiting.
                let m = model.as_mut().unwrap();
                let r = log.stop(m.t);
                if r.is_ok() {
                    m.issued.push(Ev::End(m.t, Ending::Stopped));
                    let s =
                        list(&mut log).into_iter().find(|s| s.header.nonce.get() == m.id).unwrap();
                    assert_eq!(events(log.flash(), &s), m.issued);
                    model = None;
                    ledger.check(&mut log);
                } else {
                    assert_eq!(r, Err(Error::Flash(FakeError::Reset)));
                }
            }
            Err(e) => panic!("{a:?}: {e:?}"),
        }
        if !log.flash().is_reset() {
            assert!(log.counts_hold(), "{a:?}: the counts kept are not what a walk finds");
        }
        if log.flash().is_reset() {
            let durable = log.durable();
            let mut f = log.into_inner();
            loop {
                f.power_cycle();
                // A tear armed further on can land in recovery's own program.
                log = Log::mount(f).unwrap().0;
                if !log.flash().is_reset() {
                    break;
                }
                f = log.into_inner();
            }
            if let Some(m) = model.take() {
                check_recovered(&mut log, pages, &m, durable, exact);
            }
            ledger.seen = None;
            ledger.check(&mut log);
        }
    }
    // A reset at the end, cleanly, of whatever is being recorded.
    let durable = log.durable();
    let mut f = log.into_inner();
    f.power_cycle();
    let mut log = Log::mount(f).unwrap().0;
    if let Some(m) = model.take() {
        check_recovered(&mut log, pages, &m, durable, exact);
    }
    ledger.seen = None;
    ledger.check(&mut log);
    assert!(log.counts_hold());
    let all = list(&mut log);
    assert_eq!(sliced(&mut log, 1 + (seed % 37) as u16), all, "a scan in slices");
    assert!(all.windows(2).all(|w| w[0].header.nonce.get() < w[1].header.nonce.get()));
    for s in &all {
        assert!(s.ending != Ending::Open || fills_the_ring(s, pages));
        let got = events(log.flash(), s);
        assert!(got.windows(2).all(|w| time(w[0]) <= time(w[1])));
    }
    if exact {
        assert_eq!(log.into_inner().reprograms(), 0, "a quad-word programmed twice");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn any_workout_reset_anywhere_recovers(
        acts in prop::collection::vec(act(), 1..60),
        pages in 2u16..5,
        seed in any::<u64>(),
    ) {
        run(&acts, pages, seed);
    }

    #[test]
    fn the_ring_counts_what_it_drops_that_it_alone_had(
        acts in prop::collection::vec(long_act(), 1..30),
        pages in 2u16..4,
        seed in any::<u64>(),
    ) {
        run(&acts, pages, seed);
    }
}

fn damage_act() -> impl Strategy<Value = Act> {
    prop_oneof![
        6 => (1u16..400).prop_map(Act::Samples),
        2 => any::<u8>().prop_map(Act::Gap),
        1 => any::<u8>().prop_map(Act::Pause),
        1 => any::<u8>().prop_map(Act::Resume),
        1 => any::<u8>().prop_map(Act::Lap),
        1 => (-7200i32..7200).prop_map(Act::Clock),
    ]
}

/// One activity of `acts`, stopped, every entry of it then damaged in turn.
fn damaged_anywhere(acts: &[Act]) {
    let mut log = mount(FakeFlash::new(4, 1));
    let id = begin(&mut log, START).unwrap();
    let mut issued = vec![Ev::Start(header(id))];
    let (mut t, mut running) = (0, true);
    for &a in acts {
        match a {
            Act::Samples(n) if running => {
                record(&mut log, t..t + u32::from(n), &mut issued);
                t += u32::from(n);
            }
            Act::Gap(s) => t += u32::from(s),
            Act::Pause(dt) if running => {
                t += u32::from(dt);
                log.pause(t).unwrap();
                running = false;
            }
            Act::Resume(dt) if !running => {
                t += u32::from(dt);
                log.resume(t).unwrap();
                running = true;
            }
            Act::Lap(dt) => {
                t += u32::from(dt);
                log.lap(t, LapBy::Wearer).unwrap();
            }
            Act::Clock(d) => log.clock_step(t, d).unwrap(),
            _ => {}
        }
    }
    log.stop(t).unwrap();
    damage_each_entry(&log.into_inner(), &issued);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn a_damaged_entry_anywhere_moves_no_sample(acts in prop::collection::vec(damage_act(), 1..24)) {
        damaged_anywhere(&acts);
    }
}

#[test]
fn an_erased_quad_word_is_never_an_entry() {
    for ring in [2, 58] {
        assert_eq!(Quad::decode(&[0xFF; QUAD], ring), Quad::Erased);
    }
}

/// Fills two pages: two short activities and a long one starting on page 0, the last stopped
/// when it fills the ring.
fn two_pages_full(seed: u64) -> Log<FakeFlash> {
    let mut log = mount(FakeFlash::new(2, seed));
    for bpm in [120, 150] {
        begin(&mut log, START).unwrap();
        for t in 0..20 {
            log.heart_rate(t, Some(bpm)).unwrap();
        }
        log.stop(25).unwrap();
    }
    begin(&mut log, START).unwrap();
    let mut t = 0;
    while log.heart_rate(t, Some(77)).is_ok() {
        t += 1;
        assert!(t < 20_000, "never full");
    }
    log.stop(t).unwrap();
    log
}

/// The erase that reuses page 0 is cut short wherever it got to: what page 0 held stays gone,
/// rather than coming back with holes and running one activity into the next.
#[test]
fn a_torn_erase_brings_nothing_back() {
    for seed in 0..300 {
        for at in 1..=5 {
            for tear in [Tear::Clean, Tear::Partial] {
                let mut log = two_pages_full(seed);
                assert_eq!(list(&mut log).len(), 3);
                log.flash().tear_after(at, tear);
                assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
                let mut f = log.into_inner();
                f.power_cycle();
                let mut log = mount(f);
                let left: Vec<u32> = list(&mut log).iter().map(|s| s.header.nonce.get()).collect();
                // All of it, before the erase began, or none of it.
                assert!(
                    left == [1, 2, 3] || left.is_empty(),
                    "seed {seed}, {tear:?} at {at}: {left:?}"
                );
            }
        }
    }
}

/// So too when a start finds the head with no room for its marks' places, wherever that ends.
#[test]
fn a_start_with_no_room_and_a_torn_erase_bring_nothing_back() {
    for last in ENTRIES_PER_PAGE - START_QUADS..=ENTRIES_PER_PAGE {
        for seed in 0..60 {
            let mut log = mount(FakeFlash::new(2, seed));
            for _ in 0..20 {
                workout(&mut log, 100);
            }
            begin(&mut log, START).unwrap();
            let mut t = 0;
            // An entry each time, then the sample held and the stop.
            while log.flash().read(1, last - 2) == Ok([0xFF; QUAD]) {
                log.heart_rate(t, Some(90)).unwrap();
                t += 2;
            }
            log.stop(t).unwrap();
            assert_ne!(log.flash().read(1, last), Ok([0xFF; QUAD]));
            let before = on_first(&mut log);
            log.flash().tear_after(3, Tear::Partial);
            let _ = begin(&mut log, START);
            if !log.flash().is_reset() {
                continue;
            }
            let mut f = log.into_inner();
            f.power_cycle();
            let after = on_first(&mut mount(f));
            assert!(after.is_empty() || after == before, "{last} {seed}");
        }
    }
}

/// The activities that start on the first page.
fn on_first(log: &mut Log<FakeFlash>) -> Vec<Summary> {
    list(log).into_iter().filter(|s| s.at.page == 0).collect()
}

/// A header that failed and reads whole since has no places of its own: they are those of the one
/// written next, and a mark there would be that one's.
#[test]
fn a_header_that_reads_whole_late_takes_no_place_of_the_next() {
    let mut log = mount(FakeFlash::new(2, 1));
    begin(&mut log, START).unwrap();
    log.stop(5).unwrap();
    let s = list(&mut log)[0];
    let next = Entry::Activity(Header { nonce: nonce(2), ..s.header }).encode();
    for n in 1..=MARKS {
        let mut log = Log::mount(log.flash().clone()).unwrap().0;
        *log.flash().raw(s.at.page, s.at.quad + n).unwrap() = next;
        let told = list(&mut log)[0].marks.told(Standing::Nothing).to_string();
        assert_eq!(told, "not known to be archived, its marks spent");
        assert_eq!(log.mark(&s, kept(1, 2)), Err(Error::MarksSpent));
        assert_eq!(log.mark(&s, Mark::GivenUp), Err(Error::MarksSpent));
    }
}

/// The retire mark torn too, then the erase on the next try: still all or nothing.
#[test]
fn a_torn_retire_mark_and_a_torn_erase_bring_nothing_back() {
    for seed in 0..300 {
        for at in 1..=5 {
            let mut log = two_pages_full(seed);
            log.flash().tear_after(1, Tear::Partial);
            assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
            let mut f = log.into_inner();
            f.power_cycle();
            let mut log = mount(f);
            log.flash().tear_after(at, Tear::Partial);
            let _ = begin(&mut log, START);
            let mut f = log.into_inner();
            f.power_cycle();
            let mut log = mount(f);
            // The next activity, 4, if its start went through.
            let left: Vec<u32> =
                list(&mut log).iter().map(|s| s.header.nonce.get()).filter(|&id| id < 4).collect();
            assert!(left == [1, 2, 3] || left.is_empty(), "seed {seed} at {at}: {left:?}");
        }
    }
}

/// The erase cut short before it began: the retire marks already there are not programmed again.
#[test]
fn a_retire_mark_is_programmed_once() {
    let mut log = two_pages_full(1);
    log.flash().tear_after(3, Tear::Clean);
    assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
    let mut f = log.into_inner();
    f.power_cycle();
    let mut log = mount(f);
    begin(&mut log, START).unwrap();
    assert_eq!(log.into_inner().reprograms(), 0);
}

/// Names are kept as given, across pages and a mount, and say nothing of order: a list is in the
/// order they were recorded.
#[test]
fn a_list_goes_by_place_whatever_the_names() {
    let mut log = mount(FakeFlash::new(4, 1));
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let names = [0xFFFF_FFFE, 5, 0x8000_0000, 4].map(name);
    for (i, id) in (0..).zip(names) {
        // The clock put back before each.
        let start = Start { utc: START.utc - i, ..START };
        assert_eq!(log.start(id.nonce, start), Ok(WorkoutId { start_utc: start.utc, ..id }));
        for t in 0..page / 2 {
            log.heart_rate(t, Some(100)).unwrap();
        }
        log.stop(page / 2).unwrap();
    }
    let all = list(&mut log);
    let nonces: Vec<Nonce> = all.iter().map(|s| s.header.nonce).collect();
    assert_eq!(nonces, names.map(|n| n.nonce));
    assert!(all.iter().all(|s| s.samples == page / 2 && s.damaged == 0));
    let mut again = mount(log.into_inner());
    assert_eq!(list(&mut again), all);
    assert_eq!(again.find(all[1].header.id()), Some(all[1]));
    assert_eq!(again.find(name(5)), None, "its nonce with another start");
}

#[test]
fn a_prefix_picks_the_one_that_starts_with_it_or_none() {
    let mut log = mount(FakeFlash::new(4, 1));
    for n in [0x3FA9_C01B, 0x3FA9_D000, 4, 0x3FA9_C01C] {
        log.start(nonce(n), START).unwrap();
        log.stop(5).unwrap();
    }
    let all = list(&mut log);
    for (digits, picked) in [
        ("3fa9c01b", Pick::One(all[0])),
        ("3FA9d", Pick::One(all[1])),
        ("0000", Pick::One(all[2])),
        ("3fa9", Pick::Several),
        ("3fa9c01", Pick::Several),
        ("c01b", Pick::None),
    ] {
        let mut pick = Pick::None;
        log.activities(|s| pick.take(digits.parse().unwrap(), s));
        assert_eq!(pick, picked, "{digits}");
    }
}

/// The flash reports an error for a program it did: the entry is there, and written once.
#[test]
fn an_entry_an_error_left_whole_is_not_written_again() {
    for n in 1..=6 {
        let mut log = mount(FakeFlash::new(2, 1));
        workout(&mut log, 5);
        log.flash().misreport_after(n);
        let issued = workout(&mut log, 5);
        let all = list(&mut log);
        assert_eq!(all.len(), 2, "error at {n}");
        assert_eq!(events(log.flash(), &all[1]), issued, "error at {n}");
        assert!(log.counts_hold());
    }
}

/// A header whose program failed may read whole later: it is then another activity's, of no samples.
#[test]
fn a_header_tried_again_has_another_name() {
    // The second in the page, and the last that fits it, tried again on the next.
    for quad in [FIRST + 1, ENTRIES_PER_PAGE + 1 - START_QUADS] {
        let mut log = mount(FakeFlash::new(4, 1));
        log.start(nonce(1), START).unwrap();
        for _ in 0..quad - FIRST - 1 {
            log.clock_step(0, 1).unwrap();
        }
        log.stop(0).unwrap();
        log.flash().fail_after(1);
        let id = log.start(nonce(2), START).unwrap();
        assert_ne!(id.nonce, nonce(2), "at {quad}");
        assert_eq!(log.recording(), Some(id));
        log.heart_rate(0, Some(90)).unwrap();
        log.stop(1).unwrap();
        let header = Header { nonce: nonce(2), ..log.find(id).unwrap().header };
        *log.flash().raw(0, quad).unwrap() = Entry::Activity(header).encode();
        let named = |s: &Summary| (s.header.nonce, s.samples);
        let all: Vec<_> = list(&mut log).iter().map(named).collect();
        assert_eq!(all, [(nonce(1), 0), (nonce(2), 0), (id.nonce, 1)], "at {quad}");
    }
}

/// Recovery with the head page full: the close goes on the next page, and mount says where.
#[test]
fn mount_reports_where_it_closed() {
    let mut log = mount(FakeFlash::new(3, 1));
    begin(&mut log, START).unwrap();
    // The header, its marks' places and full quad-words of samples fill page 0.
    let last = ENTRIES_PER_PAGE;
    for t in 0..u32::from(last - START_QUADS) * PER_QUAD {
        log.heart_rate(t, Some(90)).unwrap();
    }
    let f = log.into_inner();
    let mut roomy = f.clone();
    *roomy.raw(0, last).unwrap() = [0xFF; QUAD];
    *roomy.raw(0, last - 1).unwrap() = [0xFF; QUAD];
    let close = read::recover(&mut roomy).close.unwrap();
    assert_eq!((close.0.page, close.0.quad), (0, last), "past the last programmed, and one more");
    let closed = marker(Marker::Closed, u32::from(last - START_QUADS - 2) * PER_QUAD);
    assert_eq!(Quad::decode(&close.1, roomy.pages()), Quad::Entry(closed));
    let (_, before) = Log::mount(f.clone()).unwrap();
    let mut pure = f.clone();
    assert_eq!(read::recover(&mut pure).close, None, "no room in the head");
    assert_eq!(before.close.map(|(at, _)| (at.page, at.quad)), Some((1, 1)));
    let (mut log, again) = Log::mount(f).unwrap();
    assert_eq!(again.close.map(|(at, _)| at.page), Some(1));
    assert_eq!(list(&mut log)[0].ending, Ending::ClosedAfterReset);
    let (_, third) = Log::mount(log.into_inner()).unwrap();
    assert_eq!(third.close, None, "closed already");
}

/// The room left as the newest lengths a list reads give it.
fn listed_room(log: &mut Log<FakeFlash>) -> u32 {
    let mut recent = Recent::new();
    for s in list(log) {
        recent.push(s.samples, s.at.page);
    }
    let headroom = log.headroom();
    recent.room_left(headroom, Plan::from(Kind::Cardio))
}

/// The log keeps the newest workouts' sizes as it records them, crossing pages, and as mount
/// closes one a reset left open; mounting again finds the same.
#[test]
fn the_room_left_follows_the_newest_workouts_sizes() {
    let mut log = mount(FakeFlash::new(4, 1));
    let empty = log.headroom() / Plan::from(Kind::Cardio).typical();
    assert_eq!(log.room_left(Kind::Cardio.into()), Some(empty));
    for seconds in [30, 6_000, 300, 1_000, 90] {
        begin(&mut log, START).unwrap();
        assert_eq!(log.room_left(Kind::Cardio.into()), None, "while recording");
        log.heart_rate(0, Some(90)).unwrap();
        log.stop(1).unwrap();
        workout(&mut log, seconds);
        assert_eq!(log.room_left(Kind::Cardio.into()), Some(listed_room(&mut log)), "{seconds} s");
    }
    begin(&mut log, START).unwrap();
    for t in 0..500 {
        log.heart_rate(t, Some(120)).unwrap();
    }
    let mut f = log.into_inner();
    f.power_cycle();
    let (mut log, recovery) = Log::mount(f).unwrap();
    assert!(recovery.close.is_some());
    let left = log.room_left(Kind::Cardio.into());
    assert_eq!(left, Some(listed_room(&mut log)), "the closed one counted with its close");
    assert_ne!(left, Some(empty));
    let mut again = mount(log.into_inner());
    assert_eq!(again.room_left(Kind::Cardio.into()), left);
}

/// Paused, a workout takes no room, however long.
#[test]
fn a_pause_leaves_the_room_left_alone() {
    let left = [0, 10_000].map(|paused| {
        let mut log = mount(FakeFlash::new(4, 1));
        log.start(nonce(1), START).unwrap();
        (0..600).for_each(|t| log.heart_rate(t, Some(90)).unwrap());
        log.pause(600).unwrap();
        log.resume(600 + paused).unwrap();
        log.stop(600 + paused).unwrap();
        let left = log.room_left(Kind::Cardio.into());
        assert_eq!(mount(log.into_inner()).room_left(Kind::Cardio.into()), left);
        left
    });
    assert_eq!(left[0], left[1]);
}

/// A workout the log drops leaves the newest sizes as mounting again finds them.
#[test]
fn the_room_left_forgets_the_workouts_the_log_drops() {
    let mut log = mount(FakeFlash::new(4, 1));
    let mut id = 0;
    for seconds in [60, 60, 60, 60, 6_000, 19_000] {
        id = begin(&mut log, START).unwrap();
        for t in 0..seconds {
            log.heart_rate(t, Some(100)).unwrap();
        }
        log.stop(seconds).unwrap();
    }
    log.mark_named(name(id), Mark::Saved).unwrap();
    assert!(list(&mut log).len() < RECENT, "the newest no longer all kept");
    let left = log.room_left(Kind::Cardio.into());
    assert_eq!(left, Some(listed_room(&mut log)));
    let mut again = mount(log.into_inner());
    assert_eq!(again.room_left(Kind::Cardio.into()), left);
}

/// After hour-long cardio workouts, a row goes on for as many hours as its start counted before it
/// drops one of them.
#[test]
fn the_room_left_counts_a_row_in_its_own_seconds() {
    let mut log = mount(FakeFlash::new(8, 1));
    for _ in 0..6 {
        workout(&mut log, 3_600);
    }
    let rowing = Plan::from(Kind::Rowing);
    let left = log.room_left(rowing).unwrap();
    begin(&mut log, rowing.start(START.utc, None)).unwrap();
    let mut rowed = 0;
    while log.dropped_alone() == 0 {
        let sample = wrist_workout::sample::Sample { heart_rate: Some(130), ..Default::default() };
        log.record(rowed, sample).unwrap();
        rowed += 1;
    }
    assert!(
        (3_600 * left..3_600 * (left + 1)).contains(&rowed),
        "{rowed} s rowed, {left} hours counted"
    );
}

#[test]
fn a_page_holds_502_entries() {
    assert_eq!(ENTRIES_PER_PAGE, 502);
}

#[test]
fn it_works_through_a_reference() {
    let mut f = FakeFlash::new(2, 1);
    f.fill(1, 0);
    let (mut log, _) = Log::mount(&mut f).unwrap();
    let id = log.start(nonce(1), START).unwrap();
    assert_eq!(log.recording(), Some(id));
    for t in 0..13 * 600 {
        log.heart_rate(t, Some(100)).unwrap();
    }
    log.stop(7800).unwrap();
    assert_eq!(log.recording(), None);
    let mut seen = Vec::new();
    log.activities(|s| seen.push((s.header.id(), s.samples)));
    assert_eq!(seen, [(id, 7800)]);
    let mut log = mount(f);
    let s = log.find(id).unwrap();
    assert_eq!((s.samples, s.ending, s.recording), (7800, Ending::Stopped, false));
    assert_eq!(log.find(name(2)), None);
}

#[test]
fn the_activity_being_recorded_is_marked() {
    let mut log = mount(FakeFlash::new(2, 1));
    workout(&mut log, 30);
    let id = begin(&mut log, START).unwrap();
    log.heart_rate(0, Some(100)).unwrap();
    log.flush().unwrap();
    assert!(log.find(name(id)).unwrap().recording);
    assert!(!log.find(name(id - 1)).unwrap().recording);
    let marked: Vec<bool> = list(&mut log).iter().map(|s| s.recording).collect();
    assert_eq!(marked, [false, true]);
}

/// Quad-words programmed by hand: a page header, then `entries`, an activity's header
/// followed by its marks' places, erased.
fn handmade(f: &mut FakeFlash, page: u16, seq: u32, continuing: Option<u32>, entries: &[Entry]) {
    let ring = f.pages();
    let continuing = continuing.and_then(Nonce::new);
    *f.raw(page, 0).unwrap() = Entry::Page { seq, continuing, ring }.encode();
    let mut q = 1;
    for e in entries {
        *f.raw(page, q).unwrap() = e.encode();
        q += if matches!(e, Entry::Activity(_)) { START_QUADS } else { 1 };
    }
}

fn marker(marker: Marker, elapsed: u32) -> Entry {
    Entry::Marker { marker, elapsed }
}

fn samples(elapsed: u32, count: u8) -> Entry {
    Entry::Samples { elapsed, count, bytes: [100; 10] }
}

fn full(elapsed: u32) -> Entry {
    Entry::FullSamples { elapsed, bytes: [100; 11] }
}

#[test]
fn a_pause_while_paused_and_a_resume_while_running_are_skipped() {
    let mut f = FakeFlash::new(2, 1);
    let entries = [
        Entry::Activity(header(1)),
        samples(0, 5),
        marker(Marker::Resume, 5),
        marker(Marker::Pause, 5),
        marker(Marker::Pause, 6),
        samples(6, 2),
        marker(Marker::Resume, 7),
        samples(7, 1),
        marker(Marker::Stop, 9),
    ];
    handmade(&mut f, 0, 1, None, &entries);
    let mut log = mount(f);
    let s = list(&mut log)[0];
    let got = events(log.flash(), &s);
    let want: Vec<Ev> = [Ev::Start(header(1))]
        .into_iter()
        .chain((0..5).map(|t| Ev::Sample(t, 100)))
        .chain([Ev::Pause(5), Ev::Resume(6), Ev::Sample(6, 100), Ev::Sample(7, 100)])
        .chain([Ev::End(9, Ending::Stopped)])
        .collect();
    assert_eq!(got, want);
    assert_eq!((s.damaged, s.timer, s.samples), (5, 8, 7));
}

/// Samples timed before what was read already are skipped, not moved.
#[test]
fn samples_from_before_are_skipped() {
    let mut f = FakeFlash::new(2, 1);
    let entries = [
        Entry::Activity(header(1)),
        samples(0, 5),
        samples(3, 2),
        full(5),
        marker(Marker::Stop, 16),
    ];
    handmade(&mut f, 0, 1, None, &entries);
    let s = list(&mut mount(f.clone()))[0];
    let got = events(&mut f, &s);
    let want: Vec<Ev> = [Ev::Start(header(1))]
        .into_iter()
        .chain((0..16).map(|t| Ev::Sample(t, 100)))
        .chain([Ev::End(16, Ending::Stopped)])
        .collect();
    assert_eq!(got, want);
    assert_eq!((s.damaged, s.samples), (1, 16));
}

#[test]
fn samples_stop_at_the_time_limit() {
    let mut log = mount(FakeFlash::new(2, 1));
    let id = begin(&mut log, START).unwrap();
    let last = wrist_workout::format::SAMPLE_TIME_LIMIT - 1;
    log.heart_rate(last, Some(99)).unwrap();
    assert_eq!(log.heart_rate(last + 1, Some(99)), Err(Error::Unsupported));
    log.stop(last + 1).unwrap();
    let s = log.find(name(id)).unwrap();
    let got = events(log.flash(), &s);
    assert_eq!(got[1..], [Ev::Sample(last, 99), Ev::End(last + 1, Ending::Stopped)]);
}

#[test]
fn a_start_is_refused_where_fit_encoder_refuses_its_leg() {
    use fit_encoder::{Leg, Sport, SubSport};
    let mut log = mount(FakeFlash::new(2, 1));
    for sport in 0..=u8::MAX {
        for sub_sport in 0..=u8::MAX {
            let got = begin(&mut log, Start { sport, sub_sport, ..START });
            let leg = Leg::new(Sport::new(sport), SubSport::new(sub_sport)).check();
            assert_eq!(got.is_ok(), leg.is_ok(), "sport {sport}, sub-sport {sub_sport}");
            if got.is_ok() {
                log.stop(0).unwrap();
            } else {
                assert_eq!(got, Err(Error::Unsupported));
            }
        }
    }
}

/// A page that does not continue the activity, or is not in the ring at all, ends it there.
#[test]
fn an_activity_ends_where_its_pages_do() {
    // Page 1 continues something else; page 2 is torn; page 3 continues activity 1 again.
    let mut f = FakeFlash::new(4, 1);
    handmade(&mut f, 0, 1, None, &[Entry::Activity(header(1)), full(0)]);
    handmade(&mut f, 1, 2, Some(9), &[full(11)]);
    handmade(&mut f, 2, 3, Some(1), &[full(22)]);
    handmade(&mut f, 3, 4, Some(1), &[full(33)]);
    f.raw(2, 0).unwrap()[3] ^= 1;
    let mut log = mount(f.clone());
    let s = list(&mut log)[0];
    assert_eq!((s.samples, s.ending), (11, Ending::Cut));
    assert_eq!(events(log.flash(), &s).last(), Some(&Ev::End(11, Ending::Cut)));
    // With page 1 continuing it, the torn page 2 still ends it.
    let ring = f.pages();
    *f.raw(1, 0).unwrap() = Entry::Page { seq: 2, continuing: Nonce::new(1), ring }.encode();
    let mut log = mount(f);
    let s = list(&mut log)[0];
    assert_eq!((s.samples, s.ending), (22, Ending::Cut));
    assert_eq!(events(log.flash(), &s).last(), Some(&Ev::End(22, Ending::Cut)));
}

/// Entries keep a partial quad-word of samples and a stop's room: with every page the
/// activity's, the last entry it may add before stopping leaves two quad-words.
#[test]
fn the_stop_s_room_is_two_quad_words() {
    let mut log = mount(FakeFlash::new(2, 1));
    let id = begin(&mut log, START).unwrap();
    let mut t = 0;
    while log.heart_rate(t, Some(100)).and_then(|()| log.flush()).is_ok() {
        t += 1;
        assert!(t < 2000, "never full");
    }
    log.stop(t + 1).unwrap();
    let s = log.find(name(id)).unwrap();
    // Page 0: the header, its marks' places, then a quad-word of one sample in each of the
    // rest. Page 1: one in each but the last two, the last sample and the stop.
    let (entries, start) = (u32::from(ENTRIES_PER_PAGE), u32::from(START_QUADS));
    assert_eq!(
        (t, s.samples, s.bytes),
        (2 * entries - start - 2, 2 * entries - start - 1, 2 * entries * 16)
    );
    assert_eq!(s.ending, Ending::Stopped);
}

/// A program that fails moves on to the next quad-word, three times at most.
#[test]
fn failed_programs_are_retried_twice() {
    let mut log = mount(FakeFlash::new(2, 1));
    begin(&mut log, START).unwrap();
    log.heart_rate(0, Some(100)).unwrap();
    log.flash().mark_programmed(0, FIRST);
    log.flush().unwrap();
    log.heart_rate(1, Some(100)).unwrap();
    for q in FIRST + 2..FIRST + 5 {
        log.flash().mark_programmed(0, q);
    }
    assert_eq!(log.flush(), Err(Error::Flash(FakeError::Reprogrammed)));
}

#[test]
fn a_stop_that_loses_samples_says_so() {
    let mut log = mount(FakeFlash::new(2, 1));
    let id = begin(&mut log, START).unwrap();
    log.heart_rate(0, Some(100)).unwrap();
    for q in FIRST..FIRST + 3 {
        log.flash().mark_programmed(0, q);
    }
    assert_eq!(log.stop(1), Err(Error::Flash(FakeError::Reprogrammed)));
    let s = log.find(name(id)).unwrap();
    assert_eq!((s.samples, s.ending), (0, Ending::Stopped));
    assert_eq!(log.loss(), Some(Loss::Earlier));
    begin(&mut log, START).unwrap();
    assert_eq!(log.loss(), None, "another recording");
}

/// The flash fails in the seconds `fails` picks: those after which the log was losing, whether it
/// lost any, how many seconds it did not keep, and how many of those it took without an error.
fn failing(plan: Plan, fails: impl Fn(u32) -> bool) -> (Vec<u32>, bool, u32, u32) {
    let mut log = mount(FakeFlash::new(4, 1));
    let id = begin(&mut log, plan.start(START.utc, None)).unwrap();
    let (mut losing, mut taken) = (Vec::new(), 0);
    for t in 0..100 {
        if fails(t) {
            for n in 1..=3 {
                log.flash().fail_after(n);
            }
        }
        taken += u32::from(log.record(t, Sample::default()).is_ok());
        if log.loss() == Some(Loss::Now) {
            losing.push(t);
        }
    }
    log.stop(100).unwrap();
    let kept = log.find(name(id)).unwrap().samples;
    (losing, log.loss().is_some(), 100 - kept, taken - kept)
}

#[test]
fn a_second_is_lost_only_once_it_cannot_be_held() {
    for (plan, per_quad) in
        [(Plan::from(Kind::Cardio), PER_QUAD), (Plan::new(Kind::Cardio, true), 1)]
    {
        let full = 3 * per_quad - 1;
        assert_eq!(failing(plan, |_| false), (vec![], false, 0, 0));
        assert_eq!(failing(plan, |t| t == full), (vec![], false, 0, 0), "the next try passes");
        let losing = (full + 1..full + 20).collect();
        assert_eq!(failing(plan, |t| (full..full + 20).contains(&t)), (losing, true, 19, 0));
    }
}

/// The samples held go in, and the marker after them does not.
#[test]
fn a_lost_marker_is_told_until_a_later_second_is_saved() {
    let lap = |log: &mut Log<FakeFlash>| log.lap(5, LapBy::Wearer);
    let step = |log: &mut Log<FakeFlash>| log.clock_step(5, 60);
    for marker in [&lap as &dyn Fn(&mut Log<FakeFlash>) -> _, &step] {
        let mut log = mount(FakeFlash::new(4, 1));
        begin(&mut log, START).unwrap();
        for t in 0..5 {
            log.heart_rate(t, None).unwrap();
        }
        for n in 2..=4 {
            log.flash().fail_after(n);
        }
        assert_eq!(marker(&mut log), Err(Error::Flash(FakeError::Failed)));
        assert_eq!(log.durable().unwrap().samples, 5);
        for t in 5..5 + PER_QUAD - 1 {
            log.heart_rate(t, None).unwrap();
            assert_eq!(log.loss(), Some(Loss::Now), "{t}");
        }
        log.heart_rate(5 + PER_QUAD - 1, None).unwrap();
        assert_eq!(log.loss(), Some(Loss::Earlier));
    }
}

#[test]
fn a_marker_saved_after_one_lost_ends_the_loss() {
    let mut log = mount(FakeFlash::new(4, 1));
    begin(&mut log, START).unwrap();
    for n in 1..=3 {
        log.flash().fail_after(n);
    }
    assert_eq!(log.lap(5, LapBy::Wearer), Err(Error::Flash(FakeError::Failed)));
    assert_eq!(log.loss(), Some(Loss::Now));
    log.lap(6, LapBy::Wearer).unwrap();
    assert_eq!(log.loss(), Some(Loss::Earlier));
}

/// A place held from before a reset, on the page the reset was erasing, reads as nothing.
#[test]
fn a_place_held_across_a_reset_reads_nothing_retired() {
    let mut log = two_pages_full(1);
    let held = log.find(name(1)).unwrap();
    log.flash().tear_after(3, Tear::Clean);
    assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
    let mut f = log.into_inner();
    f.power_cycle();
    let mut log = mount(f);
    assert_eq!(log.find(name(1)), None);
    let walked = read::events(log.flash(), &held, |_| -> Result<(), Infallible> { Ok(()) });
    assert_eq!(walked, Ok(None));
}

/// Each fact takes the next place, is programmed once, and outlasts a reset; the newest archive that
/// says it has the activity counts.
#[test]
fn a_mark_takes_the_next_place_once_and_is_kept() {
    let mut log = mount(FakeFlash::new(2, 1));
    workout(&mut log, 30);
    workout(&mut log, 30);
    let before = list(&mut log);
    assert!(before.iter().all(|s| s.marks == Marks::default()));
    let marks = [kept(1, 5), Mark::Saved, kept(2, 1), Mark::GivenUp];
    for (n, mark) in marks.into_iter().enumerate() {
        log.mark(&before[0], mark).unwrap();
        let ops = log.flash().ops();
        log.mark(&before[0], mark).unwrap();
        assert_eq!(log.flash().ops(), ops, "marked so already: nothing programmed");
        let mut again = mount(log.flash().clone());
        let after = list(&mut again);
        assert_eq!(after, list(&mut log));
        assert_eq!(
            after[0],
            Summary { marks: after[0].marks, ..before[0] },
            "nothing else changed"
        );
        assert_eq!(after[1], before[1]);
        let newest = marks[..=n].iter().rfind(|m| matches!(m, Mark::Kept(_))).copied();
        let told = (after[0].marks.kept.map(Mark::Kept), after[0].marks.saved);
        assert_eq!((told, after[0].marks.given_up), ((newest, n >= 1), n == 3));
        let walked = read::events(again.flash(), &after[0], |_| Ok::<_, Infallible>(()));
        assert_eq!(walked, Ok(Some(after[0])));
        let quad = again.flash().read(before[0].at.page, FIRST - MARKS + n as u16).unwrap();
        assert_eq!(Quad::decode(&quad, 2), Quad::Entry(Entry::Mark(mark)));
        count(&mut log);
        assert!(log.counts_hold());
    }
    assert_eq!(log.mark(&before[0], kept(3, 1)), Err(Error::MarksSpent));
    assert_eq!(log.mark_named(name(9), Mark::Saved), Err(Error::NoSuchActivity));
    let id = begin(&mut log, START).unwrap();
    assert_eq!(log.mark_named(name(id), Mark::Saved), Err(Error::Recording));
    log.stop(0).unwrap();
    log.mark_named(name(id), Mark::Saved).unwrap();
    assert!(log.find(name(id)).unwrap().marks.saved);
    assert_eq!(log.into_inner().reprograms(), 0);
}

/// An archive can be searched for an activity whose marks are spent, while nothing else says that it
/// was saved or given up.
#[test]
fn the_last_place_is_left_to_what_nothing_else_tells() {
    for last in [Mark::Saved, Mark::GivenUp] {
        let mut log = mount(FakeFlash::new(2, 1));
        workout(&mut log, 30);
        let s = list(&mut log)[0];
        for area in 1..MARKS as u8 {
            log.mark(&s, kept(area, 1)).unwrap();
        }
        assert_eq!(log.mark(&s, kept(9, 1)), Err(Error::MarksSpent));
        log.mark(&s, last).unwrap();
        for more in [Mark::Saved, Mark::GivenUp] {
            let want = if more == last { Ok(()) } else { Err(Error::MarksSpent) };
            assert_eq!(log.mark(&s, more), want);
        }
    }
}

/// A reset during each mark's program leaves that one there or not and those before it as they were,
/// and the next try goes past it.
#[test]
fn a_torn_mark_says_nothing_and_the_next_place_takes_it() {
    let marks = [kept(1, 5), kept(2, 7), Mark::Saved];
    for seed in 0..60 {
        for tear in [Tear::Clean, Tear::Partial, Tear::Blank] {
            for cut in 0..marks.len() {
                let mut log = mount(FakeFlash::new(2, seed));
                workout(&mut log, 40);
                workout(&mut log, 40);
                let before = list(&mut log);
                let events_before = events(log.flash(), &before[0]);
                for (n, mark) in marks.into_iter().enumerate() {
                    if n == cut {
                        let whole = list(&mut log)[0].marks;
                        log.flash().tear_after(1, tear);
                        assert_eq!(log.mark(&before[0], mark), Err(Error::Flash(FakeError::Reset)));
                        let mut f = log.into_inner();
                        f.power_cycle();
                        log = mount(f);
                        let torn = list(&mut log)[0].marks;
                        let same = (torn.kept, torn.saved) == (whole.kept, whole.saved);
                        assert!(same || matches!(tear, Tear::Partial), "{seed} {tear:?} {cut}");
                        assert!(log.counts_hold());
                    }
                    log.mark(&before[0], mark).unwrap();
                }
                count(&mut log);
                let after = list(&mut log);
                assert_eq!(after[0], Summary { marks: after[0].marks, ..before[0] }, "{seed}");
                assert_eq!(after[1], before[1]);
                assert_eq!(events(log.flash(), &after[0]), events_before);
                assert_eq!((after[0].marks.kept.map(Mark::Kept)), Some(marks[1]));
                assert!(after[0].marks.saved && log.counts_hold(), "{seed} {tear:?} {cut}");
            }
        }
    }
}

/// Marks that a flash garbles, all of them: none is believed, and there is no place for another.
#[test]
fn spent_marks_say_nothing() {
    let mut log = mount(FakeFlash::new(2, 1));
    workout(&mut log, 40);
    let s = list(&mut log)[0];
    for n in 0..MARKS {
        assert!(list(&mut log)[0].marks.alone(&log.archive()), "{n} spent");
        *log.flash().raw(s.at.page, FIRST - MARKS + n).unwrap() = [0; QUAD];
    }
    let spent = list(&mut log)[0];
    assert_eq!((spent.marks.kept, spent.marks.saved, spent.marks.given_up), (None, false, false));
    assert_eq!(spent, Summary { marks: spent.marks, ..s });
    for mark in [kept(1, 1), Mark::Saved, Mark::GivenUp] {
        assert_eq!(log.mark(&s, mark), Err(Error::MarksSpent));
    }
}

/// A recording a reset ends with its stop never programmed, then marked: what follows leaves the
/// places after the mark, so that they are there for the next.
#[test]
fn what_follows_a_marked_header_leaves_its_places() {
    for marked in 0..MARKS {
        let mut f = FakeFlash::new(2, 1);
        handmade(&mut f, 0, 1, None, &[Entry::Activity(header(1))]);
        if marked > 0 {
            *f.raw(0, 1 + marked).unwrap() = Entry::Mark(Mark::Saved).encode();
        }
        let mut log = mount(f);
        let s = list(&mut log)[0];
        assert_eq!((s.ending, s.marks.saved), (Ending::ClosedAfterReset, marked > 0));
        workout(&mut log, 30);
        log.mark(&s, Mark::GivenUp).unwrap();
        assert_eq!(list(&mut log).len(), 2);
    }
}

/// The room before the ring loses one follows what the archive holds, with nothing written.
#[test]
fn headroom_follows_the_archive() {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let mut log = mount(FakeFlash::new(4, 1));
    for (id, mark) in [(1, kept(1, 3)), (2, kept(1, 4)), (3, kept(1, 5))] {
        workout(&mut log, page - 100);
        log.mark_named(name(id), mark).unwrap();
    }
    let ops = log.flash().ops();
    assert_eq!(log.archive(), Standing::Unread);
    let all = log.headroom();
    for (archive, pages) in [
        (holds(1, 1, 5), 3),
        (holds(1, 3, 9), 3),
        (holds(1, 4, 9), 0),
        (holds(1, 3, 4), 2),
        (holds(2, 1, 9), 0),
        (Standing::Nothing, 0),
        (Standing::Unread, 3),
    ] {
        log.archive_is(archive);
        assert_eq!(log.archive(), archive);
        let entries = u32::from(ENTRIES_PER_PAGE);
        // One page is free, and past it those of the archive's.
        assert_eq!(log.headroom(), all - (3 - pages) * entries, "{archive:?}");
    }
    assert_eq!(log.flash().ops(), ops);
}

/// Counts the new marks, in slices as the watch does.
fn count<F: Flash>(log: &mut Log<F>) {
    let slices = u32::from(MAX_PAGES * (QUADS_PER_PAGE / SLICE + 1));
    assert!((0..slices).any(|_| log.count_marks(SLICE)), "never done");
}

const SLICE: u16 = 64;

/// While marks are counted, on two pages here, the log records, starts and stops, and takes one of
/// the pages. No more fits meanwhile than after.
#[test]
fn marks_are_counted_between_what_the_log_writes() {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    for at in 0..2 * QUADS_PER_PAGE / SLICE + 4 {
        for what in 0..4 {
            let mut log = mount(FakeFlash::new(3, 1));
            workout(&mut log, page / 2);
            workout(&mut log, page * 3 / 4);
            workout(&mut log, 100);
            let all = list(&mut log);
            assert_ne!(all[0].at.page, all[2].at.page);
            for s in &all {
                log.mark(s, kept(1, 1)).unwrap();
            }
            let mut step = 0;
            loop {
                if step == at {
                    match what {
                        0 => log.mark(&all[1], Mark::Saved).unwrap(),
                        1 => log.mark(&all[2], kept(2, 1)).unwrap(),
                        2 => drop(workout(&mut log, 30)),
                        _ => {
                            let seconds = if at % 2 == 0 { page } else { 2 * page };
                            workout(&mut log, seconds);
                        }
                    }
                }
                let room = log.headroom();
                let done = log.count_marks(SLICE);
                assert!(room <= log.headroom(), "{at} {what}");
                step += 1;
                assert!(step < 100, "never done");
                if done && step > at {
                    break;
                }
            }
            assert!(log.counts_hold(), "{at} {what}");
            assert_eq!(log.dropped_alone(), 0, "{at} {what}");
        }
    }
}

/// What a page held goes once, though its erase failed with a mark on it still to be counted.
#[test]
fn a_page_whose_erase_failed_is_not_counted_again() {
    let mut log = two_pages_full(1);
    let first = log.find(name(1)).unwrap();
    log.mark(&first, Mark::Saved).unwrap();
    // The two retire marks, the erase.
    log.flash().fail_after(3);
    assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Failed)));
    assert_eq!(log.dropped_alone(), 2);
    let room = log.headroom();
    count(&mut log);
    assert_eq!(log.headroom(), room);
    begin(&mut log, START).unwrap();
    assert_eq!(log.dropped_alone(), 2);
}

/// What goes with a page whose header reads no longer is counted, where the count kept of it cannot
/// tell.
#[test]
fn a_page_dropped_with_an_unreadable_header_is_counted() {
    let mut log = two_pages_full(1);
    for (n, area) in [(1, 1), (2, 2)] {
        log.mark_named(name(n), kept(area, 1)).unwrap();
    }
    log.archive_is(holds(1, 1, 1));
    for quad in [0, HEADER_COPY] {
        log.flash().make_unreadable(0, quad);
    }
    begin(&mut log, START).unwrap();
    assert_eq!(log.dropped_alone(), 2);
}

/// A flash with a quad-word that reads for its first so many reads and not after, or not until then.
struct Turns {
    f: FakeFlash,
    at: (u16, u16),
    reads: bool,
    left: u32,
}

impl Flash for Turns {
    type Error = FakeError;

    fn pages(&self) -> u16 {
        self.f.pages()
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        if (page, quad) == self.at {
            let reads = self.reads == (self.left > 0);
            self.left = self.left.saturating_sub(1);
            if !reads {
                return Err(Unreadable);
            }
        }
        self.f.read(page, quad)
    }

    fn program(&mut self, page: u16, quad: u16, data: &[u8; QUAD]) -> Result<(), FakeError> {
        self.f.program(page, quad, data)
    }

    fn erase(&mut self, page: u16) -> Result<(), FakeError> {
        self.f.erase(page)
    }
}

/// Whenever in a mount a torn retire mark turns, the oldest page is free only if it is gone.
#[test]
fn a_retire_mark_that_turns_during_a_mount_frees_no_page_still_there() {
    let mut log = two_pages_full(1);
    log.flash().tear_after(2, Tear::Clean);
    assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
    let mut f = log.into_inner();
    f.power_cycle();
    let [quad] = retire_marks(&mut f, 1)[..] else { panic!("one mark") };
    let mut seen = BTreeSet::new();
    for left in 0..20 {
        for reads in [false, true] {
            let turns = Turns { f: f.clone(), at: (1, quad), reads, left };
            let mut log = Log::mount(turns).unwrap().0;
            let (mut scan, mut there) = (log.scan(), 0);
            while log.scan_step(&mut scan, SLICE, |_| there += 1) == Scanned::More {}
            let free = log.headroom() >= u32::from(ENTRIES_PER_PAGE);
            assert_eq!(free, there == 0, "{left} reads, reading first {reads}");
            seen.insert(free);
        }
    }
    assert_eq!(seen.len(), 2, "gone and not");
}

/// The ring is done with a page before it is erased.
#[test]
fn a_page_that_is_not_erased_yet_takes_no_mark() {
    let mut log = mount(FakeFlash::new(2, 1));
    workout(&mut log, 100);
    workout(&mut log, 100);
    let s = list(&mut log)[0];
    fill(&mut log, 100);
    // Two retire marks, then every try at the erase.
    for n in 3..3 + 3 {
        log.flash().fail_after(n);
    }
    assert!((0..100).any(|_| {
        let _ = try_workout(&mut log, 100);
        log.dropped_alone() > 0
    }));
    assert!(!list(&mut log).iter().any(|now| now.header == s.header));
    assert_eq!(log.mark(&s, Mark::Saved), Err(Error::NoSuchActivity));
    let mut log = mount(log.into_inner());
    assert_eq!(log.mark(&s, Mark::Saved), Err(Error::NoSuchActivity), "mounted again");
}

/// A flash that counts its reads.
struct Counted(FakeFlash, u32);

impl Flash for Counted {
    type Error = FakeError;

    fn pages(&self) -> u16 {
        self.0.pages()
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        self.1 += 1;
        self.0.read(page, quad)
    }

    fn program(&mut self, page: u16, quad: u16, data: &[u8; QUAD]) -> Result<(), FakeError> {
        self.0.program(page, quad, data)
    }

    fn erase(&mut self, page: u16) -> Result<(), FakeError> {
        self.0.erase(page)
    }
}

/// Nothing else runs on the watch during a call.
#[test]
fn a_mark_reads_little_of_a_full_log_at_a_time() {
    for (n, seconds) in [(4, 12), (70, 6000), (600, 100)] {
        let mut log = mount(FakeFlash::new(64, 1));
        for _ in 0..n {
            workout(&mut log, seconds);
        }
        let mut log = Log::mount(Counted(log.into_inner(), 0)).unwrap().0;
        let s = log.find(name(n)).unwrap();
        for mark in [kept(1, 1), Mark::Saved] {
            log.flash().1 = 0;
            log.mark(&s, mark).unwrap();
            assert!(log.flash().1 <= 8, "{} read", log.flash().1);
            let slices = (0..QUADS_PER_PAGE).position(|_| {
                log.flash().1 = 0;
                let done = log.count_marks(SLICE);
                assert!(log.flash().1 <= 2 * u32::from(SLICE), "{} read", log.flash().1);
                done
            });
            assert!(slices.is_some(), "never done");
        }
    }
}

/// Nothing else runs on the watch while the log takes a page, which a second's sample may wait for.
/// What was lost with it is told all the same.
#[test]
fn a_page_taken_while_its_marks_are_counted_is_not_read_through() {
    for slices in 0..8 {
        for newest in [Mark::Saved, kept(1, 9)] {
            let mut log = mount(FakeFlash::new(3, 1));
            for _ in 0..3 {
                workout(&mut log, 100);
            }
            // The recording is to begin on the second page.
            workout(&mut log, PER_QUAD * u32::from(ENTRIES_PER_PAGE));
            let first = list(&mut log);
            let mut log = Log::mount(Counted(log.into_inner(), 0)).unwrap().0;
            log.archive_is(holds(1, 1, 9));
            log.start(nonce(9), START).unwrap();
            // Up to the sample that takes the first page.
            let mut t = 0;
            while log.headroom() > 0 {
                log.heart_rate(t, Some(90)).unwrap();
                t += 1;
            }
            log.mark(&first[0], kept(1, 1)).unwrap();
            log.mark(&first[1], newest).unwrap();
            assert!((0..slices).all(|_| !log.count_marks(SLICE)));
            let mut most = 0;
            while log.dropped_alone() == 0 {
                log.flash().1 = 0;
                log.heart_rate(t, Some(90)).unwrap();
                most = most.max(log.flash().1);
                t += 1;
            }
            assert_eq!(log.dropped_alone(), 2);
            assert!(most <= 100, "{most} read at {slices}");
        }
    }
}

/// A header a reset tore is no activity's: the ring loses none with it.
#[test]
fn a_torn_header_is_not_counted() {
    let mut log = mount(FakeFlash::new(2, 1));
    workout(&mut log, 100);
    let s = list(&mut log)[0];
    let mut torn = Entry::Activity(s.header).encode();
    torn[QUAD - 1] ^= 1;
    let past = (s.at.quad + START_QUADS..=ENTRIES_PER_PAGE)
        .find(|&q| log.flash().read(0, q) == Ok([0xFF; QUAD]))
        .unwrap();
    *log.flash().raw(0, past).unwrap() = torn;
    let mut log = mount(log.into_inner());
    log.mark_named(name(1), Mark::Saved).unwrap();
    for id in [2, 3] {
        workout(&mut log, PER_QUAD * u32::from(ENTRIES_PER_PAGE));
        log.mark_named(name(id), Mark::Saved).unwrap();
    }
    assert_eq!(log.find(name(1)), None, "its page is taken");
    assert_eq!(log.dropped_alone(), 0);
}

/// Of a page's activities, those whose record the archive let go are counted as the ring takes it.
#[test]
fn the_ring_counts_what_the_archive_let_go() {
    for (archive, lost) in [
        (Standing::Unread, 1),
        (holds(1, 1, 9), 1),
        (holds(1, 2, 9), 2),
        (holds(1, 3, 9), 3),
        (holds(2, 1, 9), 4),
        (Standing::Nothing, 4),
    ] {
        let mut log = mount(FakeFlash::new(2, 1));
        for mark in [Some(kept(1, 1)), Some(kept(1, 2)), None, Some(kept(1, 3)), Some(Mark::Saved)]
        {
            workout(&mut log, 30);
            if let Some(mark) = mark {
                let s = *list(&mut log).last().unwrap();
                log.mark(&s, mark).unwrap();
            }
        }
        log.archive_is(archive);
        begin(&mut log, START).unwrap();
        let mut t = 0;
        while log.flash().erases(0) < 2 && log.heart_rate(t, Some(90)).is_ok() {
            t += 1;
        }
        assert_eq!(log.dropped_alone(), 0, "its own page is the first's");
        log.stop(t).unwrap();
        begin(&mut log, START).unwrap();
        // The one that filled the log went too.
        assert_eq!(log.dropped_alone(), lost + 1, "{archive:?}");
    }
}

/// Two activities of a page and a half and half a page on three pages, then a third that records
/// until the log is full, the first two marked saved first if `saved`.
fn a_third_fills_the_log(saved: bool) -> Log<FakeFlash> {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let mut log = mount(FakeFlash::new(3, 1));
    workout(&mut log, page * 3 / 2);
    workout(&mut log, page / 2);
    if saved {
        log.mark_named(name(1), Mark::Saved).unwrap();
        log.mark_named(name(2), Mark::Saved).unwrap();
    }
    begin(&mut log, START).unwrap();
    let mut t = 0;
    let err = loop {
        if let Err(e) = log.heart_rate(t, Some(130)) {
            break e;
        }
        t += 1;
        assert!(t < 30_000, "never refused");
    };
    assert_eq!(err, Error::Full, "it took the first's page and the second's");
    log.stop(t).unwrap();
    assert_eq!(list(&mut log).iter().map(|s| s.header.nonce.get()).collect::<Vec<_>>(), [3]);
    log
}

#[test]
fn a_recording_goes_on_over_what_it_alone_has_and_counts_it() {
    assert_eq!(a_third_fills_the_log(false).dropped_alone(), 2);
}

#[test]
fn what_is_saved_is_dropped_uncounted() {
    assert_eq!(a_third_fills_the_log(true).dropped_alone(), 0);
}

#[test]
fn headroom_counts_to_the_first_page_with_one_it_alone_has() {
    let page = u32::from(ENTRIES_PER_PAGE);
    let mut log = mount(FakeFlash::new(3, 1));
    assert_eq!(log.headroom(), 3 * page, "an empty log");
    workout(&mut log, 13 * 100);
    // The head's room and the two pages after it: nothing to drop yet.
    let used = list(&mut log)[0].bytes / 16;
    assert_eq!(log.headroom(), 3 * page - used);
    begin(&mut log, START).unwrap();
    // Recording, the page with its start is the limit.
    assert_eq!(log.headroom(), 3 * page - used - u32::from(START_QUADS));
    log.stop(0).unwrap();
    log.mark_named(name(2), Mark::Saved).unwrap();
    // Stopped: the room runs to the end of page 2, short of the head's own page.
    assert_eq!(log.headroom(), 3 * page - used - u32::from(START_QUADS) - 1);
}

/// With room left in the head for a header and its marks a start fits there; with less, or none, it
/// goes on the next page. The room is what a recording then takes before the log drops one it alone
/// has, or reaches the recording's own start: the old head's page included once nothing there is
/// kept.
#[test]
fn headroom_is_what_a_recording_gets_when_the_head_is_full() {
    let (entries, start) = (u32::from(ENTRIES_PER_PAGE), u32::from(START_QUADS));
    // With `free` quad-words left in the head: one page of full quad-words and a stop, or two
    // pages and a partial quad-word.
    let one = |free: u32| PER_QUAD * (entries - start - 1 - free);
    let two = |free: u32| PER_QUAD * (2 * entries - start - 2 - free) + 1;
    let full = |seconds: u32, archived: bool| {
        let mut log = mount(FakeFlash::new(2, 1));
        begin(&mut log, START).unwrap();
        for t in 0..seconds {
            log.heart_rate(t, Some(120)).unwrap();
        }
        log.stop(seconds).unwrap();
        if archived {
            log.mark_named(name(1), Mark::Saved).unwrap();
        }
        log
    };
    for (seconds, archived) in [
        (one(start), false),
        (one(start - 1), false),
        (one(1), false),
        (one(0), true),
        (two(start + 2), false),
    ] {
        let mut log = full(seconds, archived);
        let room = log.headroom();
        let id = begin(&mut log, START).unwrap();
        // The header and its marks' places, full quad-words, a partial one and the stop.
        let fits = PER_QUAD * (room - start - 2) + 1;
        for t in 0..fits {
            log.heart_rate(t, Some(130)).unwrap();
        }
        log.stop(fits).unwrap();
        assert_eq!(log.find(name(id)).unwrap().bytes / 16, room, "{seconds} s");
        assert_eq!(log.dropped_alone(), 0, "{seconds} s");

        let mut log = full(seconds, archived);
        begin(&mut log, START).unwrap();
        let more = (0..fits + PER_QUAD).try_for_each(|t| log.heart_rate(t, Some(130)));
        let stopped = log.stop(fits + PER_QUAD);
        assert!(
            more == Err(Error::Full) || (stopped == Ok(()) && log.dropped_alone() == 1),
            "{seconds} s"
        );
    }
    // Just enough left: a start fits there, and the recording goes on over the first.
    for free in [start, start + 1] {
        let mut log = full(two(free), false);
        assert_eq!(log.headroom(), free);
        let id = begin(&mut log, START).unwrap();
        assert_eq!((list(&mut log).len(), log.dropped_alone()), (2, 0), "{free} left");
        for t in 0..PER_QUAD * 2 {
            log.heart_rate(t, Some(130)).unwrap();
        }
        log.stop(PER_QUAD * 2).unwrap();
        let all = list(&mut log);
        assert_eq!((all.len(), all[0].header.nonce.get(), all[0].samples), (1, id, PER_QUAD * 2));
        assert_eq!(log.dropped_alone(), 1, "{free} left");
    }
}

#[test]
fn seconds_left_run_out_as_the_log_fills() {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    for plan in [Plan::from(Kind::Cardio), Plan::new(Kind::Cardio, true)] {
        for pages in [2, 3] {
            for before in [0, 100, page, 2 * page - 200] {
                let mut log = mount(FakeFlash::new(pages, 1));
                assert_eq!(log.seconds_left(), None);
                workout(&mut log, before);
                assert_eq!(log.seconds_left(), None, "none recording");
                begin(&mut log, plan.start(START.utc, None)).unwrap();
                let all = log.seconds_left().unwrap();
                for t in 0..all {
                    assert_eq!(
                        log.seconds_left(),
                        Some(all - t),
                        "{pages} pages, {before} s before"
                    );
                    log.record(t, Sample::default()).unwrap();
                }
                assert_eq!(log.seconds_left(), Some(0));
                assert_eq!(log.record(all, Sample::default()), Err(Error::Full));
                log.stop(all).unwrap();
            }
        }
    }
}

/// Stopped after a marker, with no samples held, a recording leaves one of the stop's two
/// quad-words unused.
#[test]
fn headroom_is_one_more_than_a_recording_ending_on_a_marker_gets() {
    for pages in [2, 3] {
        let mut log = mount(FakeFlash::new(pages, 1));
        workout(&mut log, 100);
        let room = log.headroom();
        let id = begin(&mut log, START).unwrap();
        let mut t = 0;
        while log.lap(t, LapBy::Wearer).is_ok() {
            t += 1;
        }
        assert_eq!(log.buffered(), 0);
        log.stop(t).unwrap();
        assert_eq!(log.find(name(id)).unwrap().bytes / 16, room - 1, "{pages} pages");
    }
}

/// Recovery's close needs the next page, which holds an activity the log alone has: it takes the
/// page and counts it.
#[test]
fn recovery_closes_over_what_is_not_archived() {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let mut log = mount(FakeFlash::new(3, 1));
    workout(&mut log, page);
    begin(&mut log, START).unwrap();
    let mut t = 0;
    // Leaves the stop's two quad-words.
    while log.headroom() > 2 {
        log.heart_rate(t, Some(77)).unwrap();
        t += 1;
    }
    // The head fills to its last quad-word, as the stop's own flush would, then a reset.
    let mut f = log.into_inner();
    let last = ENTRIES_PER_PAGE;
    let head = (0..3).find(|&p| f.raw(p, last).is_some_and(|q| *q == [0xFF; QUAD])).unwrap();
    f.mark_programmed(head, last);
    *f.raw(head, last).unwrap() = [0; QUAD];
    let (mut log, rec) = Log::mount(f).unwrap();
    assert!(rec.close.is_some());
    assert_eq!(log.dropped_alone(), 1);
    let all = list(&mut log);
    assert_eq!((all.len(), all[0].ending), (1, Ending::ClosedAfterReset));
}

/// The first entry after a header torn so that it reads as erased: recovery passes it and the
/// header's marks' places, rather than programming it again.
#[test]
fn recovery_passes_a_torn_first_entry_after_the_marks_places() {
    let mut log = mount(FakeFlash::new(2, 1));
    begin(&mut log, START).unwrap();
    let mut f = log.into_inner();
    // The first samples' program cut short.
    f.mark_programmed(0, FIRST);
    let close = read::recover(&mut f.clone()).close.unwrap();
    assert_eq!((close.0.page, close.0.quad), (0, FIRST + 1));
    let (mut log, rec) = Log::mount(f).unwrap();
    assert_eq!(rec.close.map(|(at, _)| at.quad), Some(FIRST + 1));
    assert_eq!(log.flash().reprograms(), 0);
    assert_eq!(list(&mut log)[0].ending, Ending::ClosedAfterReset);
}

/// A page header's second copy, in its last quad-word.
const HEADER_COPY: u16 = QUADS_PER_PAGE - 1;

/// Records activities of `seconds` until the next page the log takes would drop one it alone has.
fn fill(log: &mut Log<FakeFlash>, seconds: u32) {
    for _ in 0..100 {
        if log.headroom() < u32::from(START_QUADS) + 2 {
            return;
        }
        begin(log, START).unwrap();
        for t in 0..seconds {
            // The stop's two quad-words, with samples held for the first.
            if log.headroom() <= 2 && log.buffered() > 0 {
                log.stop(t).unwrap();
                return;
            }
            log.heart_rate(t, Some(100)).unwrap();
        }
        log.stop(seconds).unwrap();
    }
    panic!("never full");
}

/// An ECC error in either copy of any page's header, with three pages of activities kept and
/// the oldest page's saved: nothing is lost, and what follows drops nothing the log alone has.
#[test]
fn an_unreadable_page_header_loses_nothing() {
    let mut log = mount(FakeFlash::new(3, 7));
    fill(&mut log, 1500);
    let first = list(&mut log);
    let oldest = first[0].at.page;
    for s in first.iter().filter(|s| s.at.page == oldest) {
        log.mark_named(s.header.id(), Mark::Saved).unwrap();
    }
    let before = list(&mut log);
    let f = log.into_inner();
    for page in 0..3 {
        for quad in [0, HEADER_COPY] {
            let mut f = f.clone();
            f.make_unreadable(page, quad);
            let mut log = mount(f);
            assert_eq!(list(&mut log), before, "page {page} quad {quad}");
            fill(&mut log, 1500);
            let after = list(&mut log);
            let kept = |s: &&Summary| !s.marks.saved;
            for s in before.iter().filter(kept) {
                assert!(
                    after.contains(s),
                    "page {page} quad {quad}: {} dropped",
                    s.header.nonce.get()
                );
            }
            assert!(after.windows(2).all(|w| w[0].header.nonce.get() < w[1].header.nonce.get()));
            assert_eq!(log.dropped_alone(), 0);
        }
    }
}

/// A reset mid-recording, then an ECC error in the header of the page the activity reached:
/// recovery closes it there, with everything durable.
#[test]
fn an_open_activity_is_closed_past_an_unreadable_page_header() {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let mut log = Log::mount(FakeFlash::new(3, 1)).unwrap().0;
    workout(&mut log, 30);
    let id = begin(&mut log, START).unwrap();
    for t in 0..page + 100 {
        log.heart_rate(t, Some(120)).unwrap();
    }
    let durable = log.durable().unwrap();
    let mut f = log.into_inner();
    f.make_unreadable(1, 0);
    let (mut log, recovery) = Log::mount(f).unwrap();
    assert_eq!(recovery.close.map(|(at, _)| at.page), Some(1));
    let s = log.find(name(id)).unwrap();
    assert_eq!(
        (s.ending, s.samples, s.duration),
        (Ending::ClosedAfterReset, durable.samples, durable.end)
    );
    assert_eq!(list(&mut log).len(), 2);
    assert_eq!(begin(&mut log, START), Ok(id + 1));
}

/// The quad-words of `page` that read erased after its last entry: in the head, where its retire
/// marks go.
fn free_quads(f: &FakeFlash, page: u16) -> Vec<u16> {
    let mut f = f.clone();
    let ring = f.pages();
    let mut read = |q| Quad::decode(&f.read(page, q).unwrap_or([0; QUAD]), ring);
    let entry = |q: &Quad| !matches!(q, Quad::Erased | Quad::Entry(Entry::Page { .. }));
    let last = (1..QUADS_PER_PAGE).rev().find(|&q| entry(&read(q))).unwrap();
    (last + 1..QUADS_PER_PAGE).filter(|&q| read(q) == Quad::Erased).collect()
}

/// One of the head's free quad-words spoiled before the ring next takes a page, as a program a
/// reset cut short leaves it (reading erased and refusing another) or as an ECC error, then a
/// reset at each step of taking it: what the oldest page held comes back whole or not at all.
#[test]
fn a_spoiled_retire_mark_and_a_torn_erase_bring_nothing_back() {
    for seed in 0..25 {
        let full = two_pages_full(seed).into_inner();
        for quad in free_quads(&full, 1) {
            for refuses in [true, false] {
                for at in 1..=6 {
                    let mut f = full.clone();
                    if refuses {
                        f.mark_programmed(1, quad);
                    } else {
                        f.make_unreadable(1, quad);
                    }
                    let mut log = mount(f);
                    log.flash().tear_after(at, Tear::Partial);
                    let _ = begin(&mut log, START);
                    let mut f = log.into_inner();
                    f.power_cycle();
                    let mut log = mount(f);
                    // The next activity, 4, if its start went through.
                    let left: Vec<u32> = list(&mut log)
                        .iter()
                        .map(|s| s.header.nonce.get())
                        .filter(|&id| id < 4)
                        .collect();
                    assert!(
                        left == [1, 2, 3] || left.is_empty(),
                        "seed {seed}, quad {quad}, refuses {refuses}, at {at}: {left:?}"
                    );
                }
            }
        }
    }
}

/// An ECC error in one of the head's free quad-words: the oldest page is still read, and what a
/// start drops with it is counted.
#[test]
fn an_unreadable_retire_quad_hides_nothing() {
    let mut log = mount(FakeFlash::new(3, 7));
    fill(&mut log, 1500);
    let before = list(&mut log);
    let head = before.last().unwrap().at.page;
    let oldest = before.iter().filter(|s| s.at.page == before[0].at.page).count();
    let f = log.into_inner();
    for quad in free_quads(&f, head) {
        let mut f = f.clone();
        f.make_unreadable(head, quad);
        let mut log = Log::mount(f).unwrap().0;
        assert_eq!(list(&mut log), before, "quad {quad}");
        begin(&mut log, START).unwrap();
        assert_eq!(log.dropped_alone() as usize, oldest, "quad {quad}");
        assert_eq!(list(&mut log)[..before.len() - oldest], before[oldest..], "quad {quad}");
    }
}

/// The retire marks in `page`.
fn retire_marks(f: &mut FakeFlash, page: u16) -> Vec<u16> {
    let retire = Quad::Entry(Entry::Retire);
    let ring = f.pages();
    (1..QUADS_PER_PAGE)
        .filter(|&q| f.read(page, q).map(|w| Quad::decode(&w, ring)) == Ok(retire))
        .collect()
}

/// Taking a page programs two retire marks, past quad-words that refuse a program or read back
/// wrong, as far as the head's last before its header's copy; with none left that takes one,
/// it takes the page all the same.
#[test]
fn two_retire_marks_go_in_the_head_s_free_quad_words() {
    let full = two_pages_full(1).into_inner();
    let free = free_quads(&full, 1);
    let n = free.len();
    assert!(n > 4, "{free:?}");
    // Mount passes the first, which a reset may have cut short.
    for (spoiled, marks) in [(0, &free[1..3]), (n - 2, &free[n - 2..]), (n, &[][..])] {
        let mut f = full.clone();
        for (i, &q) in free[..spoiled].iter().enumerate() {
            match i % 2 {
                0 => f.mark_programmed(1, q),
                _ => f.make_unreadable(1, q),
            }
        }
        let mut log = mount(f);
        let id = begin(&mut log, START).unwrap();
        let ids: Vec<u32> = list(&mut log).iter().map(|s| s.header.nonce.get()).collect();
        assert_eq!(ids, [id], "{spoiled} spoiled");
        assert_eq!(retire_marks(log.flash(), 1), marks, "{spoiled} spoiled");
    }
}

/// The first retire mark after a mount torn by a reset, or the one after it cut before it changed
/// a bit: the next try programs neither again, and the head ends with two.
#[test]
fn a_retire_mark_a_reset_spoiled_is_not_programmed_again() {
    for seed in 0..40 {
        for (at, tear) in [(1, Tear::Partial), (2, Tear::Blank)] {
            let mut log = mount(two_pages_full(seed).into_inner());
            log.flash().tear_after(at, tear);
            assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
            let mut f = log.into_inner();
            f.power_cycle();
            let mut log = mount(f);
            begin(&mut log, START).unwrap();
            let mut f = log.into_inner();
            let case = format!("seed {seed}, {tear:?} at {at}");
            assert_eq!(f.reprograms(), 0, "{case}");
            assert_eq!(retire_marks(&mut f, 1).len(), RETIRE_MARKS, "{case}");
        }
    }
}

/// Retire marks in the last entry's quad-word and the one after, the second then unreadable,
/// and the erase torn: what the oldest page held stays gone.
#[test]
fn a_retire_mark_in_the_last_entry_s_quad_word_counts() {
    let clock = Entry::Clock { elapsed: 0, delta: 0 };
    let oldest = [Entry::Activity(header(1)), samples(0, 5), marker(Marker::Stop, 5)];
    for seed in 0..30 {
        let mut f = FakeFlash::new(2, seed);
        handmade(&mut f, 0, 1, None, &oldest);
        handmade(&mut f, 1, 2, None, &[clock; 500]);
        let mut log = mount(f);
        let before = list(&mut log);
        log.flash().tear_after(3, Tear::Partial);
        assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
        let mut f = log.into_inner();
        assert_eq!(retire_marks(&mut f, 1), [ENTRIES_PER_PAGE, ENTRIES_PER_PAGE + 1]);
        f.make_unreadable(1, ENTRIES_PER_PAGE + 1);
        f.power_cycle();
        let left = list(&mut mount(f));
        assert!(left.is_empty() || left == before, "seed {seed}: {left:?}");
    }
}

/// A reset at the first operation of each of three starts in a row, every one taking the oldest
/// page: retire marks torn one after the other, then the erase. What the oldest page held comes
/// back whole or not at all.
#[test]
fn resets_at_each_retire_mark_then_the_erase_bring_nothing_back() {
    for seed in 0..100 {
        let mut log = two_pages_full(seed);
        for _ in 0..3 {
            log.flash().tear_after(1, Tear::Partial);
            assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
            let mut f = log.into_inner();
            f.power_cycle();
            log = mount(f);
        }
        let left: Vec<u32> = list(&mut log).iter().map(|s| s.header.nonce.get()).collect();
        assert!(left == [1, 2, 3] || left.is_empty(), "seed {seed}: {left:?}");
    }
}

/// Resets that cut a page change's retire marks before they changed a bit, each leaving its
/// quad-word reading erased and refusing another, with or without an ECC error in one of the
/// head's free quad-words, then a reset at each step of the next try: what the oldest page held
/// comes back whole or not at all, and the ring takes the page after.
#[test]
fn retire_marks_cut_before_they_change_a_bit_bring_nothing_back() {
    for seed in 0..20 {
        let full = two_pages_full(seed).into_inner();
        let spoiled = std::iter::once(None).chain(free_quads(&full, 1).into_iter().map(Some));
        for unreadable in spoiled {
            for cuts in [&[1][..], &[1, 2], &[2], &[1, 1], &[2, 1]] {
                for at in 1..=5 {
                    let mut f = full.clone();
                    if let Some(quad) = unreadable {
                        f.make_unreadable(1, quad);
                    }
                    for &n in cuts {
                        let mut log = mount(f);
                        log.flash().tear_after(n, Tear::Blank);
                        assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
                        f = log.into_inner();
                        f.power_cycle();
                    }
                    let mut log = mount(f);
                    log.flash().tear_after(at, Tear::Partial);
                    let _ = begin(&mut log, START);
                    let mut f = log.into_inner();
                    f.power_cycle();
                    let mut log = mount(f);
                    let left: Vec<u32> = list(&mut log)
                        .iter()
                        .map(|s| s.header.nonce.get())
                        .filter(|&id| id < 4)
                        .collect();
                    let case = format!("seed {seed}, {unreadable:?}, cuts {cuts:?}, at {at}");
                    assert!(left == [1, 2, 3] || left.is_empty(), "{case}: {left:?}");
                    assert!(begin(&mut log, START).is_ok(), "{case}");
                }
            }
        }
    }
}

/// A reset between a page's header and its copy, then activities on that page and an ECC error
/// in its header: mount wrote the copy, so nothing is lost.
#[test]
fn mount_writes_a_header_copy_a_reset_kept_out() {
    let mut f = FakeFlash::new(3, 1);
    // The first start: the erase, the page header, then its copy.
    f.tear_after(3, Tear::Clean);
    let mut log = mount(f);
    assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Reset)));
    let mut f = log.into_inner();
    f.power_cycle();
    let mut log = mount(f);
    for _ in 0..3 {
        workout(&mut log, 100);
    }
    let before = list(&mut log);
    let mut f = log.into_inner();
    let ops = f.ops();
    f.make_unreadable(0, 0);
    let mut log = mount(f);
    assert_eq!(log.flash().ops(), ops, "nothing left to write");
    assert_eq!(list(&mut log), before);
    assert_eq!(begin(&mut log, START), Ok(before.last().unwrap().header.nonce.get() + 1));
    assert_eq!(log.into_inner().reprograms(), 0);
}

/// A lost resume: the samples after it read as resuming the timer at the first of them.
#[test]
fn a_damaged_resume_loses_only_its_own_seconds() {
    let mut log = mount(FakeFlash::new(2, 1));
    let id = begin(&mut log, START).unwrap();
    let mut issued = vec![Ev::Start(header(id))];
    record(&mut log, 0..30, &mut issued);
    log.pause(30).unwrap();
    log.resume(40).unwrap();
    record(&mut log, 45..70, &mut issued);
    log.stop(70).unwrap();
    let mut f = log.into_inner();
    // Three quad-words of samples, the pause, then the resume.
    assert_eq!(
        Quad::decode(&f.read(0, FIRST + 4).unwrap(), f.pages()),
        Quad::Entry(marker(Marker::Resume, 40))
    );
    f.make_unreadable(0, FIRST + 4);
    let mut log = mount(f);
    let s = list(&mut log)[0];
    let got = events(log.flash(), &s);
    let (samples, rest): (Vec<Ev>, Vec<Ev>) =
        got.into_iter().partition(|e| matches!(e, Ev::Sample(..)));
    let want: Vec<Ev> = issued.into_iter().filter(|e| matches!(e, Ev::Sample(..))).collect();
    assert_eq!(samples, want);
    let ends = [Ev::Start(header(id)), Ev::Pause(30), Ev::Resume(45), Ev::End(70, Ending::Stopped)];
    assert_eq!(rest, ends);
    assert_eq!((s.timer, s.damaged), (30 + 25, 1));
}

/// Once the page the ring needs next holds the recording's own start, every entry but the stop
/// fails with Full and keeps what RAM holds.
#[test]
fn every_entry_but_the_stop_is_refused_once_the_recording_fills_the_log() {
    let mut log = mount(FakeFlash::new(3, 1));
    workout(&mut log, 100);
    begin(&mut log, START).unwrap();
    let mut t = 0;
    while log.heart_rate(t, Some(130)).is_ok() {
        t += 1;
    }
    assert_eq!(log.heart_rate(t, Some(130)), Err(Error::Full));
    let held = log.buffered();
    assert!(held > 0);
    assert_eq!(log.flush(), Err(Error::Full));
    assert_eq!(log.lap(t, LapBy::Wearer), Err(Error::Full));
    assert_eq!(log.clock_step(t, 60), Err(Error::Full));
    assert_eq!(log.pause(t), Err(Error::Full));
    assert_eq!(log.buffered(), held);
    log.stop(t).unwrap();
}

/// A strap's 0 is stored as it came, apart from no reading.
#[test]
fn a_strap_s_zero_is_stored_apart_from_no_reading() {
    let mut log = mount(FakeFlash::new(2, 1));
    begin(&mut log, START).unwrap();
    for t in 0..PER_QUAD {
        log.heart_rate(t, [None, Some(0), Some(100)][t as usize % 3]).unwrap();
    }
    let q = *log.flash().raw(0, FIRST).unwrap();
    let Quad::Entry(Entry::FullSamples { bytes, .. }) = Quad::decode(&q, 2) else {
        panic!("{q:?}")
    };
    assert_eq!(bytes[..3], [NO_READING, 0, 100]);
}

/// A quad-word of samples the flash failed to program stays held, a quad-word's worth, and goes
/// out with the next sample.
#[test]
fn samples_a_failed_program_leaves_are_held_for_the_next() {
    let mut log = mount(FakeFlash::new(2, 1));
    begin(&mut log, START).unwrap();
    for t in 0..PER_QUAD - 1 {
        log.heart_rate(t, Some(100)).unwrap();
    }
    // The samples go there, or in the two after.
    for q in FIRST..FIRST + 3 {
        log.flash().mark_programmed(0, q);
    }
    log.heart_rate(PER_QUAD - 1, Some(100)).unwrap();
    assert_eq!(u32::from(log.buffered()), PER_QUAD);
    log.heart_rate(PER_QUAD, Some(100)).unwrap();
    assert_eq!((log.buffered(), log.durable().unwrap().samples), (1, PER_QUAD));
}

/// Channels this crate does not know: a partial quad-word's seconds count, a full one's do not.
#[test]
fn a_full_quad_word_of_unknown_channels_counts_no_seconds() {
    let unknown = Header { channels: Channels::from_bits(8), ..header(1) };
    let read = |last: [Entry; 2]| {
        let mut f = FakeFlash::new(2, 1);
        handmade(&mut f, 0, 1, None, &[Entry::Activity(unknown), last[0], last[1]]);
        let mut all = Vec::new();
        read::list(&mut f, |s| all.push(*s));
        all[0]
    };
    let s = read([samples(0, 3), full(10)]);
    assert!(!s.readable());
    assert_eq!((s.duration, s.samples, s.ending), (10, 0, Ending::Open));
    assert_eq!(read([full(0), samples(20, 3)]).duration, 23);
}

/// A page change the flash fails at its erase or at both copies of its header, then the start tried
/// again: it takes the page once, adding no retire mark and counting each activity dropped once.
#[test]
fn a_start_after_a_failed_page_change_takes_the_page_once() {
    for archived in [false, true] {
        // The two retire marks, the erase, the page header's copies.
        for failing in [&[3][..], &[4, 5]] {
            let mut log = mount(two_pages_full(1).into_inner());
            if archived {
                for id in 1..=3 {
                    log.mark_named(name(id), Mark::Saved).unwrap();
                }
            }
            for &n in failing {
                log.flash().fail_after(n);
            }
            assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Failed)));
            assert_eq!(begin(&mut log, START), Ok(4));
            let ids: Vec<u32> = list(&mut log).iter().map(|s| s.header.nonce.get()).collect();
            assert_eq!(ids, [4], "archived {archived}, failing {failing:?}");
            let dropped = if archived { 0 } else { 3 };
            assert_eq!(log.dropped_alone(), dropped, "archived {archived}, failing {failing:?}");
            assert_eq!(retire_marks(log.flash(), 1).len(), 2);
            assert_eq!(log.flash().reprograms(), 0);
        }
    }
}

/// Every retire mark's program failed, then the erase: the page is kept and nothing counted
/// dropped until the start, tried again, takes it without trying a quad-word twice.
#[test]
fn retire_marks_spent_and_a_failed_erase_are_not_tried_again() {
    let full = two_pages_full(1).into_inner();
    // Mount passes the first free quad-word.
    let marks = free_quads(&full, 1).len() as u64 - 1;
    let mut log = mount(full);
    for n in 1..=marks + 1 {
        log.flash().fail_after(n);
    }
    assert_eq!(begin(&mut log, START), Err(Error::Flash(FakeError::Failed)));
    let ids: Vec<u32> = list(&mut log).iter().map(|s| s.header.nonce.get()).collect();
    assert_eq!((ids, log.dropped_alone()), (vec![1, 2, 3], 0));
    assert_eq!(begin(&mut log, START), Ok(4));
    let ids: Vec<u32> = list(&mut log).iter().map(|s| s.header.nonce.get()).collect();
    assert_eq!((ids, log.dropped_alone()), (vec![4], 3));
    assert_eq!(log.flash().reprograms(), 0);
}

/// The second a recording on an empty log takes its second page at.
fn page_change() -> u32 {
    let mut log = mount(FakeFlash::new(3, 1));
    begin(&mut log, START).unwrap();
    let mut t = 0;
    while log.flash().erases(1) == 0 {
        log.heart_rate(t, Some(100)).unwrap();
        t += 1;
    }
    t - 1
}

/// A sample whose quad-word needs a new page, the flash failing that page's erase or both copies of
/// its header: the sample is held, the next one takes the page, and every second reads back.
#[test]
fn a_sample_after_a_failed_page_change_keeps_every_second() {
    let change = page_change();
    // The erase, the page header's copies.
    for failing in [&[1][..], &[2, 3]] {
        let mut log = mount(FakeFlash::new(3, 1));
        let id = begin(&mut log, START).unwrap();
        let mut issued = vec![Ev::Start(header(id))];
        record(&mut log, 0..change, &mut issued);
        for &n in failing {
            log.flash().fail_after(n);
        }
        record(&mut log, change..change + 1, &mut issued);
        assert_eq!(u32::from(log.buffered()), PER_QUAD);
        record(&mut log, change + 1..change + 30, &mut issued);
        log.stop(change + 30).unwrap();
        issued.push(Ev::End(change + 30, Ending::Stopped));
        let mut log = mount(log.into_inner());
        let s = list(&mut log)[0];
        assert_eq!(events(log.flash(), &s), issued, "failing {failing:?}");
        assert_eq!(log.into_inner().reprograms(), 0);
    }
}

/// Flash whose erases leave something in the quad-words `refuses` picks by page and quad-word.
struct Refusing {
    f: FakeFlash,
    refuses: fn(u16, u16) -> bool,
}

impl Flash for Refusing {
    type Error = FakeError;

    fn pages(&self) -> u16 {
        self.f.pages()
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; QUAD], Unreadable> {
        self.f.read(page, quad)
    }

    fn program(&mut self, page: u16, quad: u16, data: &[u8; QUAD]) -> Result<(), FakeError> {
        if (self.refuses)(page, quad) {
            self.f.mark_programmed(page, quad);
        }
        self.f.program(page, quad, data)
    }

    fn erase(&mut self, page: u16) -> Result<(), FakeError> {
        self.f.erase(page)
    }
}

/// A page with one quad-word bad for good, where a copy of its header goes: it is used all the
/// same, and reads back after a reset.
#[test]
fn either_copy_of_a_page_s_header_makes_the_page() {
    let refuses: [fn(u16, u16) -> bool; 2] =
        [|page, quad| (page, quad) == (1, 0), |page, quad| (page, quad) == (1, HEADER_COPY)];
    for refuses in refuses {
        let mut log = Log::mount(Refusing { f: FakeFlash::new(3, 1), refuses }).unwrap().0;
        let end = page_change() + 30;
        log.start(nonce(1), START).unwrap();
        for t in 0..end {
            log.heart_rate(t, Some(100)).unwrap();
        }
        log.stop(end).unwrap();
        log.start(nonce(2), START).unwrap();
        assert_eq!((log.flash().f.erases(1), log.flash().f.erases(2)), (1, 0));
        let mut log = mount(log.into_inner().f);
        let all = list(&mut log);
        assert_eq!((all[0].samples, all[0].ending), (end, Ending::Stopped));
        assert_eq!(all[1].header.nonce, nonce(2));
    }
}

/// While a page refuses its header, a recording that needs it erases it ever more rarely, and goes
/// on in it once it takes one.
#[test]
fn a_page_that_refuses_its_header_is_not_erased_every_second() {
    let mut log =
        Log::mount(Refusing { f: FakeFlash::new(3, 1), refuses: |_, _| false }).unwrap().0;
    log.start(nonce(1), START).unwrap();
    let mut t = 0;
    let mut second = |log: &mut Log<Refusing>| {
        let r = log.heart_rate(t, Some(100));
        t += 1;
        r
    };
    second(&mut log).unwrap();
    log.flash().refuses = |_, _| true;
    while log.flash().f.erases(1) == 0 {
        let _ = second(&mut log);
    }
    for (erases, tries) in (1..).zip([0, 1, 3, 7, 15, 31, 63, 63, 63]) {
        for _ in 0..tries {
            assert!(second(&mut log).is_err());
            assert_eq!(log.flash().f.erases(1), erases, "{tries}");
        }
        assert!(second(&mut log).is_err());
        assert_eq!(log.flash().f.erases(1), erases + 1, "{tries}");
    }
    log.flash().refuses = |_, _| false;
    while second(&mut log).is_err() {}
    assert_eq!((log.flash().f.erases(1), log.flash().f.erases(2)), (11, 0));
    assert_eq!(u32::from(log.buffered()), 1);
}

/// A recording at its page change on flash whose erases leave something in every quad-word of the
/// page for `spell` seconds, and work from then on; the next second.
fn after_erases_that_left_something(spell: u32) -> (Log<Refusing>, u32) {
    let mut log =
        Log::mount(Refusing { f: FakeFlash::new(3, 1), refuses: |_, _| false }).unwrap().0;
    log.start(nonce(1), START).unwrap();
    let change = page_change();
    for t in 0..change + spell {
        log.flash().refuses = if t < change { |_, _| false } else { |page, _| page == 1 };
        let _ = log.heart_rate(t, Some(100));
    }
    log.flash().refuses = |_, _| false;
    (log, change + spell)
}

/// An erase that leaves something in the page is made again at the next second, with nothing lost,
/// and after a while of them the page is had again within about as long, or a minute.
#[test]
fn an_erase_that_left_something_is_soon_made_again() {
    let (mut log, t) = after_erases_that_left_something(1);
    log.heart_rate(t, Some(100)).unwrap();
    assert_eq!((log.loss(), log.flash().f.erases(1)), (None, 2));
    for spell in [2, 10, 60, 200] {
        let (mut log, t) = after_erases_that_left_something(spell);
        assert!((t..=t + spell.min(63)).any(|t| log.heart_rate(t, Some(100)).is_ok()), "{spell}");
    }
}

#[test]
fn a_stop_and_a_start_wait_for_no_tries() {
    let (mut log, t) = after_erases_that_left_something(200);
    log.stop(t).unwrap();
    let s = log.find(name(1)).unwrap();
    assert_eq!((s.samples, s.duration, s.ending), (page_change() + 1, t, Ending::Stopped));

    let (mut log, t) = after_erases_that_left_something(200);
    log.flash().refuses = |page, _| page == 1;
    assert!(log.stop(t).is_err());
    log.flash().refuses = |_, _| false;
    log.start(nonce(2), START).unwrap();
}

/// A full log of four pages, three workouts on the first, one on each of the next two and one being
/// recorded at the end of the last; its next second takes the first page.
fn four_pages_full() -> (Log<Refusing>, u32) {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let mut log =
        Log::mount(Refusing { f: FakeFlash::new(4, 1), refuses: |_, _| false }).unwrap().0;
    let entries = |quads: u32| PER_QUAD * (quads - u32::from(START_QUADS) - 1);
    let sizes = [100, 100, page / PER_QUAD - 200, page / PER_QUAD, page / PER_QUAD];
    for (n, quads) in (1..).zip(sizes) {
        log.start(nonce(n), START).unwrap();
        for t in 0..entries(quads) {
            log.heart_rate(t, Some(90)).unwrap();
        }
        log.stop(entries(quads)).unwrap();
    }
    log.start(nonce(6), START).unwrap();
    let t = PER_QUAD * (page / PER_QUAD - u32::from(START_QUADS) + 1) - 1;
    for t in 0..t {
        log.heart_rate(t, Some(90)).unwrap();
    }
    assert_eq!(log.flash().f.erases(0), 1);
    (log, t)
}

/// Takes the seconds from `t` until page 0 has been erased `erases` times.
fn until_erased(log: &mut Log<Refusing>, t: &mut u32, erases: u32) {
    while log.flash().f.erases(0) < erases {
        let _ = log.heart_rate(*t, Some(90));
        *t += 1;
    }
}

/// What a page held goes once, however often it is then erased: no count of it is left, and none
/// is added.
#[test]
fn a_page_erased_again_leaves_no_count_of_what_it_held() {
    let (mut log, mut t) = four_pages_full();
    let first = log.find(name(1)).unwrap();
    log.mark(&first, Mark::Saved).unwrap();
    assert!(!log.count_marks(SLICE), "half counted");
    let before = log.headroom();
    log.flash().refuses = |page, _| page == 0;
    for erases in 2..6 {
        until_erased(&mut log, &mut t, erases);
        assert_eq!(log.dropped_alone(), 2, "{erases}");
        assert!(log.count_marks(0), "nothing is left to count");
        assert_eq!(log.mark(&first, Mark::GivenUp), Err(Error::NoSuchActivity));
        assert!(log.headroom() >= before + u32::from(ENTRIES_PER_PAGE), "the page is free");
    }
    log.flash().refuses = |_, _| false;
    while log.heart_rate(t, Some(90)).is_err() {
        t += 1;
    }
    log.stop(t + 1).unwrap();
    assert_eq!((log.dropped_alone(), log.loss()), (2, Some(Loss::Earlier)));
    let left: Vec<_> = {
        let mut left = Vec::new();
        log.activities(|s| left.push(s.header.nonce.get()));
        left
    };
    assert_eq!(left, [4, 5, 6]);
    let room = log.headroom();
    let mut log = mount(log.into_inner().f);
    assert!(log.counts_hold());
    assert_eq!(log.headroom(), room - 1, "mount passes a quad-word");
}

/// A scan is spoiled by the pages taken, not by the erases one took: it goes on past a page erased
/// again and again, begun before or meanwhile, and is told of the next one.
#[test]
fn a_page_erased_again_is_taken_once_for_a_scan() {
    let step = |log: &mut Log<Refusing>, scan: &mut wrist_workout::Scan, got: &mut Vec<u32>| {
        log.scan_step(scan, 1, |s| got.push(s.header.nonce.get()))
    };
    for begun in [1, 2, 5] {
        let (mut log, mut t) = four_pages_full();
        log.flash().refuses = |page, _| page == 0;
        until_erased(&mut log, &mut t, begun);
        let (mut scan, mut got) = (log.scan(), Vec::new());
        let found = if begun == 1 { vec![1, 2, 3, 4] } else { vec![4] };
        while got != found {
            assert_eq!(step(&mut log, &mut scan, &mut got), Scanned::More);
        }
        until_erased(&mut log, &mut t, 7);
        log.flash().refuses = |_, _| false;
        while log.heart_rate(t, Some(90)).is_err() {
            t += 1;
        }
        assert_eq!(step(&mut log, &mut scan, &mut got), Scanned::More, "begun at {begun}");
        // The next pages go: the one with the fourth, then the one the scan is on.
        let mut spoiled = false;
        while log.flash().f.erases(2) == 1 {
            t += 1;
            log.heart_rate(t, Some(90)).unwrap();
            if log.flash().f.erases(1) == 2 && !spoiled {
                spoiled = true;
                assert_eq!(step(&mut log, &mut scan, &mut got), Scanned::More, "{begun}");
            }
        }
        assert_eq!(step(&mut log, &mut scan, &mut got), Scanned::PageTaken, "begun at {begun}");
    }
}

#[test]
fn marks_on_a_page_with_one_header_count() {
    let refuses = |page, quad| (page, quad) == (0, 0);
    let mut log = Log::mount(Refusing { f: FakeFlash::new(3, 1), refuses }).unwrap().0;
    for (n, end) in [(1, 0), (2, PER_QUAD * u32::from(ENTRIES_PER_PAGE))] {
        log.start(nonce(n), START).unwrap();
        for t in 0..end {
            log.heart_rate(t, Some(90)).unwrap();
        }
        log.stop(end).unwrap();
    }
    let none = log.headroom();
    for (n, mark) in [(1, Mark::Saved), (2, kept(1, 1))] {
        let s = log.find(name(n)).unwrap();
        log.mark(&s, mark).unwrap();
        count(&mut log);
    }
    log.archive_is(holds(1, 1, 1));
    let saved = log.headroom();
    assert_eq!(saved, none + u32::from(ENTRIES_PER_PAGE), "their page is free");
    let mut again = mount(log.into_inner().f);
    again.archive_is(holds(1, 1, 1));
    assert!(again.counts_hold());
    assert_eq!(again.headroom(), saved - 1, "mount passes a quad-word");
    again.archive_is(Standing::Nothing);
    assert_eq!(again.headroom(), none - 1);
}

#[test]
fn a_header_reported_failed_that_reads_makes_the_page() {
    let mut log = mount(FakeFlash::new(3, 1));
    begin(&mut log, START).unwrap();
    let change = page_change();
    for t in 0..change {
        log.heart_rate(t, Some(100)).unwrap();
    }
    log.flash().misreport_after(2);
    log.flash().misreport_after(3);
    log.heart_rate(change, Some(100)).unwrap();
    assert_eq!((log.buffered(), log.flash().erases(1)), (0, 1));
}

/// A page whose erase left the header of its last use in its first quad-word, so that only the
/// second copy of the new one went in, is read by that.
#[test]
fn a_header_an_erase_left_does_not_hide_the_page() {
    let mut f = FakeFlash::new(3, 1);
    handmade(&mut f, 0, 4, None, &[Entry::Activity(header(1)), samples(0, 10)]);
    handmade(&mut f, 1, 2, None, &[samples(10, 10), marker(Marker::Stop, 20)]);
    let new = Entry::Page { seq: 5, continuing: Nonce::new(1), ring: 3 };
    *f.raw(1, HEADER_COPY).unwrap() = new.encode();
    let s = list(&mut mount(f))[0];
    assert_eq!((s.samples, s.ending), (20, Ending::Stopped));
}

/// Every activity, listed `steps` quad-words at a time.
fn sliced(log: &mut Log<FakeFlash>, steps: u16) -> Vec<Summary> {
    let mut all = Vec::new();
    let mut scan = log.scan();
    let mut rounds = 0;
    while log.scan_step(&mut scan, steps, |s| all.push(*s)) == Scanned::More {
        rounds += 1;
        assert!(rounds < 100_000, "the scan never ends");
    }
    all
}

/// A log of three pages: a stopped activity, a damaged quad-word, one marked saved, and one
/// being recorded.
fn three_pages_in_use() -> Log<FakeFlash> {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let mut log = mount(FakeFlash::new(3, 1));
    workout(&mut log, page);
    workout(&mut log, 200);
    log.mark_named(name(2), Mark::Saved).unwrap();
    let id = begin(&mut log, START).unwrap();
    let mut issued = vec![Ev::Start(header(id))];
    record(&mut log, 0..page / 2, &mut issued);
    let s = list(&mut log)[0];
    *log.flash().raw(s.at.page, s.at.quad + 40).unwrap() = [0; QUAD];
    log
}

#[test]
fn a_scan_in_slices_of_any_size_lists_what_one_go_does() {
    let mut log = three_pages_in_use();
    let mut whole = Vec::new();
    read::list(log.flash(), |s| whole.push(*s));
    whole.last_mut().unwrap().recording = true;
    assert_eq!(whole.len(), 3);
    assert!(whole[0].damaged > 0 && whole[1].marks.saved);
    assert_eq!(list(&mut log), whole);
    for s in &whole[..2] {
        assert_eq!(read::find(log.flash(), s.header.id()), Some(*s));
    }
    for steps in (1..=64).chain([501, 502, 503, 504, 1004, 1005, u16::MAX]) {
        assert_eq!(sliced(&mut log, steps), whole, "{steps} at a time");
    }
    let mut log = mount(FakeFlash::new(2, 1));
    assert_eq!(sliced(&mut log, 1), [], "an empty log");
}

#[test]
fn a_scan_leaves_out_what_is_recorded_between_its_steps() {
    for steps in [1, 7, 64] {
        let mut log = three_pages_in_use();
        let before = list(&mut log);
        let (mut got, mut scan) = (Vec::new(), log.scan());
        let mut t = before.last().unwrap().duration;
        for _ in 0..100_000 {
            let r = log.scan_step(&mut scan, steps, |s| got.push(*s));
            if r == Scanned::Done {
                break;
            }
            assert_eq!(r, Scanned::More);
            log.heart_rate(t, Some(120)).unwrap();
            t += 1;
            if t.is_multiple_of(50) {
                log.lap(t, LapBy::Wearer).unwrap();
            }
        }
        assert_eq!(got, before, "{steps} at a time");
        assert_ne!(list(&mut log), before, "it did record");
    }
}

#[test]
fn a_scan_past_the_page_the_ring_takes_holds_and_one_on_it_begins_again() {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    for (passed, steps) in [(true, 600), (false, 5)] {
        let mut log = mount(FakeFlash::new(3, 1));
        workout(&mut log, page + page / 2);
        let id = begin(&mut log, START).unwrap();
        let mut issued = vec![Ev::Start(header(id))];
        record(&mut log, 0..page, &mut issued);
        let before = list(&mut log);
        let erases = log.flash().erases(0);
        let (mut got, mut scan) = (Vec::new(), log.scan());
        assert_eq!(log.scan_step(&mut scan, steps, |s| got.push(*s)), Scanned::More);
        let mut t = page;
        while log.flash().erases(0) == erases {
            log.heart_rate(t, Some(120)).unwrap();
            t += 1;
        }
        assert_eq!(log.dropped_alone(), 1, "the ring took the page with the first");
        let mut r = Scanned::More;
        for _ in 0..100_000 {
            if r != Scanned::More {
                break;
            }
            r = log.scan_step(&mut scan, steps, |s| got.push(*s));
        }
        if passed {
            assert_eq!((r, &got), (Scanned::Done, &before));
        } else {
            assert_eq!(r, Scanned::PageTaken);
            assert_eq!(sliced(&mut log, steps), list(&mut log));
        }
    }
}

#[test]
fn a_page_change_reads_no_page_and_the_room_reads_no_flash() {
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    let mut log = mount(FakeFlash::new(3, 1));
    workout(&mut log, 2 * page);
    let id = begin(&mut log, START).unwrap();
    let mut issued = vec![Ev::Start(header(id))];
    let reads = log.flash().reads();
    log.headroom();
    assert_eq!(log.flash().reads(), reads);
    let mut t = 0;
    loop {
        let erases = log.flash().erases(0);
        let reads = log.flash().reads();
        record(&mut log, t..t + 1, &mut issued);
        t += 1;
        if log.flash().erases(0) != erases {
            assert!(log.flash().reads() - reads < 32, "{} reads", log.flash().reads() - reads);
            break;
        }
    }
}

#[test]
fn a_log_of_up_to_max_pages_mounts() {
    assert!(Log::mount(FakeFlash::new(MAX_PAGES, 1)).is_ok());
    assert_eq!(Log::mount(FakeFlash::new(MAX_PAGES + 1, 1)).err(), Some(Error::TooManyPages));
}

#[test]
fn an_entry_the_log_did_not_write_puts_its_counts_wrong() {
    let mut log = mount(FakeFlash::new(2, 1));
    workout(&mut log, 100);
    assert!(log.counts_hold());
    let s = list(&mut log)[0];
    let quad = free_quads(log.flash(), s.at.page)[0];
    log.flash().mark_programmed(s.at.page, quad);
    *log.flash().raw(s.at.page, quad).unwrap() = Entry::Activity(header(9)).encode();
    assert!(!log.counts_hold());
}

#[test]
fn a_summary_whose_place_holds_another_header_marks_nothing() {
    let mut log = mount(FakeFlash::new(2, 1));
    workout(&mut log, 100);
    workout(&mut log, 100);
    let all = list(&mut log);
    let stale = Summary { at: all[1].at, ..all[0] };
    assert_eq!(log.mark(&stale, Mark::Saved), Err(Error::NoSuchActivity));
    assert!(list(&mut log).iter().all(|s| !s.marks.saved));
}

/// An erased log's first workout takes the first's place, here with its nonce too.
#[test]
fn a_summary_from_before_the_log_was_erased_marks_no_workout_in_its_place() {
    let mut log = mount(FakeFlash::new(2, 1));
    workout(&mut log, 100);
    let stale = list(&mut log)[0];
    let mut log = mount(FakeFlash::new(2, 1));
    begin(&mut log, Start { utc: START.utc + 3600, ..START }).unwrap();
    log.stop(0).unwrap();
    let now = list(&mut log)[0];
    assert_eq!((now.header.nonce.get(), now.at), (stale.header.nonce.get(), stale.at));
    assert_eq!(log.mark(&stale, Mark::Saved), Err(Error::NoSuchActivity));
    assert!(!list(&mut log)[0].marks.saved && log.counts_hold());
    log.mark(&now, Mark::Saved).unwrap();
    assert!(list(&mut log)[0].marks.saved);
}

/// `old`'s pages at the top of a log of `pages`, as far as they fit, as a new flash map lays a
/// log of another size over them: below, blank pages and anything else at all.
fn laid_over(old: &mut FakeFlash, pages: u16, seed: u64) -> FakeFlash {
    let mut f = FakeFlash::new(pages, seed);
    let base = pages.saturating_sub(old.pages());
    let mut rng = seed;
    for page in 0..base {
        match page % 5 {
            0 => {}
            1 => f.fill(page, 0x00),
            2 => f.fill(page, 0x5A),
            3 => {
                for quad in 0..QUADS_PER_PAGE {
                    rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    let bytes =
                        (u128::from(rng) << 64 | u128::from(rng.rotate_left(29))).to_le_bytes();
                    *f.raw(page, quad).unwrap() = bytes;
                    f.mark_programmed(page, quad);
                }
            }
            _ => {
                f.make_unreadable(page, 0);
                f.make_unreadable(page, QUADS_PER_PAGE - 1);
            }
        }
    }
    for page in 0..old.pages().min(pages) {
        for quad in 0..QUADS_PER_PAGE {
            let q = old.read(page, quad).unwrap();
            if q != [0xFF; QUAD] {
                *f.raw(base + page, quad).unwrap() = q;
                f.mark_programmed(base + page, quad);
            }
        }
    }
    f
}

#[test]
fn a_log_of_another_size_lists_nothing_and_is_taken_in_turn() {
    const PAGES: u16 = 58;
    let page = PER_QUAD * u32::from(ENTRIES_PER_PAGE);
    for size in [2, 4, PAGES - 1, PAGES + 1, MAX_PAGES] {
        for seed in 1..=3 {
            let mut old = mount(FakeFlash::new(size, seed));
            for s in [page / 2, page, page / 4] {
                workout(&mut old, s);
            }
            assert_ne!(list(&mut old).len(), 0);
            let mut old = old.into_inner();

            let (mut log, recovery) = Log::mount(laid_over(&mut old, PAGES, seed)).unwrap();
            assert!(log.counts_hold());
            assert_eq!(recovery.last, None, "{size}, {seed}");
            assert!(list(&mut log).is_empty(), "{size}, {seed}");

            // One recording takes every page in turn, each erased once.
            let id = begin(&mut log, START).unwrap();
            let mut t = 0;
            let err = loop {
                match log.heart_rate(t, Some(140)) {
                    Ok(()) => t += 1,
                    Err(e) => break e,
                }
            };
            assert_eq!(err, Error::Full);
            log.stop(t).unwrap();
            assert!(log.counts_hold());
            for p in 0..PAGES {
                assert_eq!(log.flash().erases(p), 1, "page {p}, {size}, {seed}");
            }
            let ids: Vec<u32> = list(&mut log).iter().map(|s| s.header.nonce.get()).collect();
            assert_eq!(ids, [id]);
        }
    }
}
