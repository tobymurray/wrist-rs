//! Claims the archive's run, by itself if that is blank, and copies each finished workout there
//! from the log.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_futures::select::select;
use embassy_futures::yield_now;
use embassy_stm32::uid;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer};
use mutex::raw_impls::single_core_thread_mode::ThreadModeRawMutex;
use wrist_archive::{blank, keep, look, pass, Again, AreaId, Asks, Blank, Found, NextToKeep, NotKept, Shared as _, Then, Unit};
use wrist_disk::area::ARCHIVE as RUN;
use wrist_disk::Sector;
use wrist_settings::failures::{Store, Text, Write};
use wrist_workout::fit::{software_version, Creator, FitOptions};
use wrist_workout::{Kept, Summary};

use crate::archive::{self, Area, Error, WORKOUTS};
use crate::bank2::{FAILURES, WORKOUT_LOG};
use crate::uart::Uart;
use crate::{ble, disk, drive, rtc, workout};

static WOKEN: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn wake() {
    WOKEN.signal(());
}

static ASKS: Asks = Asks::new();

/// Has each finished workout but those given up looked for in the archive, marked as there or not.
pub fn check_marks() {
    ASKS.all();
    wake();
}

/// The failures, in flash so that they outlast a restart.
static FAILED: Mutex<ThreadModeRawMutex, Store> = Mutex::new(Store::new());

/// Before the executor.
pub fn mount(uart: Uart) {
    let Ok(mut store) = FAILED.try_lock() else { return };
    *store = Store::recover(&mut { FAILURES });
    write_failures(&store, uart);
}

/// How many tries failed, and the last, if any did.
pub async fn report(uart: Uart) {
    write_failures(&*FAILED.lock().await, uart);
}

fn write_failures(store: &Store, uart: Uart) {
    let f = store.value();
    if f.count == 0 {
        return;
    }
    uart.write_str("[archive] failed tries: ");
    uart.write_u32(f.count);
    uart.write_str(", the last ");
    if f.at == 0 {
        uart.write_str("with the clock not set");
    } else {
        rtc::write_civil(uart, rtc::civil_of_seconds(f.at.into()));
    }
    uart.write_str(": ");
    uart.write_line(f.last.as_str());
}

/// What failed in one pass.
struct Failed {
    count: u32,
    last: Text,
}

impl Failed {
    fn note(&mut self, what: core::fmt::Arguments<'_>) {
        self.count += 1;
        self.last = Text::EMPTY;
        let _ = self.last.write_fmt(what);
    }

    async fn save(self, uart: Uart) {
        if self.count == 0 {
            return;
        }
        let at = rtc::now_civil().and_then(|c| u32::try_from(rtc::seconds_of(c)).ok()).unwrap_or(0);
        store(uart, |store| store.begin(self.count, at, self.last)).await;
    }
}

async fn store(uart: Uart, begin: impl FnOnce(&mut Store) -> Write) {
    let mut store = FAILED.lock().await;
    let mut write = begin(&mut store);
    loop {
        match write.step(&mut store, &mut { FAILURES }) {
            Ok(false) => yield_now().await,
            Ok(true) => return,
            Err(e) => return crate::settings::failure(uart, "[archive] failures", e),
        }
    }
}

/// The sector last found to keep the archive's place from being claimed.
pub async fn in_the_way() -> Option<u32> {
    FAILED.lock().await.value().in_the_way
}

/// A finished workout could not be kept, however often it was tried.
static UNKEPT: AtomicBool = AtomicBool::new(false);

pub fn unkept() -> bool {
    UNKEPT.load(Ordering::Relaxed)
}

fn tell(unkept: bool) {
    if UNKEPT.swap(unkept, Ordering::Relaxed) != unkept {
        crate::wake_display();
    }
}

/// The wearer marked a workout: what could not be kept may be no loss now.
pub async fn marked() {
    if unkept() && !workout::any_alone().await {
        tell(false);
    }
}

/// Tries at a card that fails, and seconds between them.
const TRIES: u32 = 3;
const AGAIN_S: u64 = 10;

/// Archives each finished workout the log holds that waits, the oldest first.
#[embassy_executor::task]
pub async fn run() -> ! {
    let uart = Uart::best_effort();
    let mut unit = [Sector::ZERO; 8];
    let (mut seen, mut pinned) = (0, false);
    // Whether its place was looked over since boot, and left alone.
    let mut refused = false;
    loop {
        if pinned {
            select(WOKEN.wait(), WORKOUTS.turns().unpinned(&mut seen)).await;
        } else {
            WOKEN.wait().await;
        }
        pinned = false;
        let mut tried = 1;
        let again = loop {
            let mut failed = Failed { count: 0, last: Text::EMPTY };
            let mut fresh = false;
            let again = all(&mut unit, &mut failed, &mut refused, &mut fresh, uart).await;
            if fresh {
                ble::files::changed();
            }
            failed.save(uart).await;
            pinned |= again.unpinned;
            if !again.later || tried == TRIES {
                break again;
            }
            tried += 1;
            Timer::after_secs(AGAIN_S).await;
        };
        tell(again.tells(unkept()) && workout::any_alone().await);
    }
}

/// One pass over the log, and whether it archived any; when to make it again.
async fn all(unit: &mut Unit, failed: &mut Failed, refused: &mut bool, fresh: &mut bool, uart: Uart) -> Again {
    let mut held = WORKOUTS.hold().await.map(drop);
    if held == Err(Error::Unclaimed) && !*refused {
        held = claim(false, unit, quiet, uart).await.and_then(|there| {
            *refused = !there;
            if there { Ok(()) } else { Err(Error::Unclaimed) }
        });
    }
    let held = match held {
        Ok(()) => WORKOUTS.hold().await,
        Err(e) => Err(e),
    };
    let mended = match held {
        Ok(mut archive) => archive.repair().await.map(drop),
        Err(Error::Unclaimed) => return Again::default(),
        Err(e) => {
            archive::write_error(uart, e);
            failed.note(format_args!("not opened: {e:?}"));
            return Again { later: may_pass(e), failed: true, ..Again::default() };
        }
    };
    // What could not be mended stops no workout.
    if let Err(e) = mended {
        archive::write_error(uart, e);
        failed.note(format_args!("not mended: {e:?}"));
    }
    let asks = ASKS.take();
    let mut next = NextToKeep::new(asks);
    let again = pass(async || workout::next_to_keep(&mut next).await, async |s| {
        let started = Instant::now();
        let kept = put(s, unit).await;
        if kept.is_ok_and(|kept| s.marks.kept == Some(kept)) {
            return Ok(());
        }
        let mut out = uart.lines();
        let _ = write!(out, "[archive] workout {} ", s.header.nonce);
        let _ = match kept {
            Ok(kept) => {
                *fresh = true;
                let told = if workout::mark_kept(s, kept).await { "" } else { ", but the log was not told" };
                write!(out, "kept as {} in {} ms{told}", kept.seq, started.elapsed().as_millis())
            }
            Err(e) => write!(out, "not kept: {e:?}"),
        };
        if let Err(e) = kept {
            if e.is_failure() {
                failed.note(format_args!("workout {} not kept: {e:?}", s.header.nonce));
            }
        }
        out.write_line("");
        kept.map(drop)
    })
    .await;
    if asks {
        ASKS.ended(again);
    }
    Again { later: again.later || mended.is_err_and(may_pass), ..again }
}

/// Whether what failed with `e` may do better later.
fn may_pass(e: Error) -> bool {
    NotKept::from(e).then() != Then::Stop
}

async fn put(s: &Summary, unit: &mut Unit) -> Result<Kept, NotKept<disk::Error>> {
    let options = FitOptions::new(Creator::una_watch(software_version(env!("CARGO_PKG_VERSION"))));
    keep(&WORKOUTS, &mut { WORKOUT_LOG }, s, &options, unit, yield_now).await
}

/// Lets a claim take the place of what is not blank.
const DISCARD: &[u8] = b"discard";

/// `archive claim`: makes the archive's run an empty archive.
pub async fn command(word: &[u8], uart: Uart) {
    if let Err(e) = try_claim(word, uart).await {
        archive::write_error(uart, e);
    }
}

async fn try_claim(word: &[u8], uart: Uart) -> Result<(), Error> {
    if !word.is_empty() && word != DISCARD {
        archive::write_usage(uart);
        return Ok(());
    }
    if drive::shown() != drive::Shown::Nothing {
        uart.write_line("[archive] not claimed: the drive is up (`drive off`)");
        return Ok(());
    }
    if claim(word == DISCARD, &mut [Sector::ZERO; 8], yield_now, uart).await? {
        wake();
    }
    Ok(())
}

/// Waits while a workout is recorded, or a computer has the card.
async fn quiet() {
    yield_now().await;
    while workout::recording().is_some() || drive::shown() != drive::Shown::Nothing {
        // A stop wakes it.
        select(WOKEN.wait(), Timer::after_secs(10)).await;
    }
}

/// Makes the archive's run an empty archive if all of it reads and is blank, or, to `discard`,
/// whatever it holds but an archive; whether there is one now. It looks over the run at `pace`, and
/// another claim may come meanwhile.
async fn claim(discard: bool, unit: &mut Unit, pace: impl AsyncFn(), uart: Uart) -> Result<bool, Error> {
    let found = look(&mut Area, RUN.first, RUN.sectors).await.map_err(Error::Card)?;
    if matches!(found, Found::Archive(_)) || !discard && found != Found::Blank {
        return Ok(not_claimed(&found, uart));
    }
    if !discard {
        let known = in_the_way().await;
        uart.write_line("[archive] checking that its place is blank: up to a minute of reading, not counting pauses");
        let looked = match blank(&mut Area, RUN.sectors, unit, known, pace).await.map_err(Error::Card)? {
            Blank::Yes => None,
            Blank::Not(at) => Some((at, "is not blank")),
            Blank::Unread(at) => Some((at, "does not read")),
        };
        let found = look(&mut Area, RUN.first, RUN.sectors).await.map_err(Error::Card)?;
        if found != Found::Blank {
            return Ok(not_claimed(&found, uart));
        }
        let at = looked.map(|(at, _)| at);
        // So that the next boot need only look there.
        if at != known {
            store(uart, |store| store.begin_in_the_way(at)).await;
        }
        if let Some((at, why)) = looked {
            let mut out = uart.lines();
            let _ = write!(out, "[archive] not claimed: sector {at} of its place {why}; `archive claim discard` puts the archive there");
            out.write_line("");
            return Ok(false);
        }
    }
    if let Some(found) = archive::claim(area_id(), !discard).await? {
        return Ok(not_claimed(&found, uart));
    }
    uart.write_line("[archive] claimed");
    Ok(true)
}

/// Says that `found` keeps the archive's place from being claimed; whether it is an archive.
fn not_claimed(found: &Found, uart: Uart) -> bool {
    let mut out = uart.lines();
    let _ = match found {
        Found::Archive(_) => write!(out, "[archive] not claimed: it is an archive already"),
        _ => write!(
            out,
            "[archive] not claimed: its place holds {}; `archive claim discard` loses what is there",
            archive::words(found)
        ),
    };
    out.write_line("");
    matches!(found, Found::Archive(_))
}

/// Unlike any other claim's.
fn area_id() -> AreaId {
    let clock = rtc::now_civil().map_or(0, rtc::seconds_of);
    AreaId::new(crate::nonce::take().0.get(), uid::uid(), clock, Instant::now().as_ticks())
}
