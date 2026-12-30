//! A workout's screens: before it, while it records, its menu, and what it came to.

use wrist_logic::app::{Does, Go, Key, Now, Visit};
use wrist_logic::gnss::State as Gnss;
use wrist_logic::pages::Kind;
use wrist_logic::record::LOW_PCT;
use wrist_logic::workout::{average_s_km, zone, Activity, Command, Ended, EndedBy, Far, Laps, Loss, Offer, Refusal, Select, RowerState, route::Sketch, CLOCK as CLOCK_SCREEN, HEART, LAP, LAPS, OVERVIEW, ROUTE, WHOLE};

use crate::glass::icons::Icon;
use crate::glass::lists::{around, choose, heading, sport, Choosing, AFTER, BAND, BEFORE, NAME, VALUE};
use crate::glass::pages::Short;
use crate::glass::scheme::Place;
use crate::glass::sheet::{tall, Look, Sheet, CLOCK, LARGE, NEAR, OVER, SECOND, SMALL, TITLE};
use crate::glass::text::{Font, Glass, Line, Overflow};
use crate::l10n::{Clock, Locale, Msg, Sink};

/// A workout being recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnderWay {
    pub activity: Activity,
    /// Where the wearer is in it, at `now_ms`.
    pub visit: Visit<Command>,
    pub now_ms: u64,
    pub far: Far,
    /// Seconds a kilometre now.
    pub pace: Option<u32>,
    pub laps: Laps,
    pub bpm: Option<u16>,
    /// The wearer's highest heart rate.
    pub highest: u8,
    pub gps: Option<Gnss>,
    pub clock: Option<Clock>,
    pub charge: Option<u8>,
    /// The rowing machine, for a sport that records from one.
    pub rower: Option<RowerState>,
    pub route: Sketch,
    /// The minutes until the recording fills the log, once near.
    pub full_in: Option<u32>,
    /// What the log lost of the recording.
    pub loss: Option<Loss>,
}

impl UnderWay {
    /// What is wrong with the saving of it.
    const fn unsaved(&self) -> Option<Msg> {
        match (self.loss, self.full_in) {
            (Some(Loss::Now), _) => Some(Msg::WorkoutNotSaving),
            // Paused, it does not fill the log.
            (_, Some(m)) if !self.activity.paused => Some(Msg::WorkoutFullIn { m }),
            (Some(Loss::Earlier), _) => Some(Msg::WorkoutPartNotSaved),
            (None, _) => None,
        }
    }

    const fn interrupted(&self) -> bool {
        self.activity.paused || self.unsaved().is_some()
    }
}

/// Before a workout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ready {
    pub kind: Kind,
    pub offer: Offer,
    /// The receiver, if it will record a route; `None` with GPS off or no receiver.
    pub gps: Option<Gnss>,
    /// A strap is chosen, and its heart rate while there is one.
    pub strap: bool,
    pub bpm: Option<u16>,
    /// A finished workout failed to be archived.
    pub unarchived: bool,
}

/// What a workout page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "there is one, for as long as a page is laid out")]
pub enum Shown {
    Ready(Ready),
    Run(UnderWay),
    /// How the last recording ended, not yet seen.
    Told(EndedBy),
    Ended(Ended),
}

/// The line under a figure's band, by its baseline.
const UNDER: i32 = 206;

fn minutes(l: &mut Line, s: u32) -> Result<(), Overflow> {
    l.number(s / 60)?;
    l.push_verbatim(":")?;
    l.two_digits(u8::try_from(s % 60).unwrap_or(0))
}

/// `m:ss`, or `h:mm:ss` from an hour.
fn time(l: &mut Line, s: u32) -> Result<(), Overflow> {
    if s < 3_600 {
        return minutes(l, s);
    }
    l.number(s / 3_600)?;
    l.push_verbatim(":")?;
    l.two_digits(u8::try_from(s / 60 % 60).unwrap_or(0))?;
    l.push_verbatim(":")?;
    l.two_digits(u8::try_from(s % 60).unwrap_or(0))
}

/// A pace a kilometre, or on a rowing machine the split for 500 m.
fn pace(l: &mut Line, kind: Kind, s_km: Option<u32>) -> Result<(), Overflow> {
    match s_km {
        Some(s) => minutes(l, if kind.records_rower() { s / 2 } else { s }),
        None => l.push_verbatim("-:--"),
    }
}

/// A distance and its unit.
fn push_far(l: &mut Line, locale: &Locale, kind: Kind, m: u32) -> Result<(), Overflow> {
    length(l, kind, m)?;
    l.push_verbatim(" ")?;
    locale.message(l, unit(kind))
}

const fn unit(kind: Kind) -> Msg {
    if kind.records_rower() { Msg::WorkoutMetres } else { Msg::WorkoutKm }
}

const fn per(kind: Kind) -> Msg {
    if kind.records_rower() { Msg::WorkoutSplit } else { Msg::WorkoutMinKm }
}

/// Metres on a rowing machine, else [`km`].
fn length(l: &mut Line, kind: Kind, m: u32) -> Result<(), Overflow> {
    if kind.records_rower() { l.number(m) } else { km(l, m) }
}

/// Kilometres to two places, or from a hundred on to one, never rounded up.
fn km(l: &mut Line, metres: u32) -> Result<(), Overflow> {
    l.number(metres / 1_000)?;
    l.push_verbatim(".")?;
    l.number(metres / 100 % 10)?;
    if metres < 100_000 { l.number(metres / 10 % 10) } else { Ok(()) }
}

/// A smaller line under the band stands higher, where the round edge leaves it more room.
fn under(font: Font) -> i32 {
    UNDER - (tall(SECOND) - tall(font)) / 2
}

/// A figure over the band stands as clear of it as words do, whose tails need the room.
fn above(font: Font) -> i32 {
    OVER + i32::from(tall(font) == tall(SECOND)) * 4
}

/// Over the band: `f`'s text, or in its place what [`head`] says. Large text has one line,
/// [`below`] the band, and says that there.
fn over(sheet: &mut Sheet, r: &UnderWay, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
    let (locale, paint) = (sheet.look.locale, sheet.base());
    if !sheet.look.large {
        head(sheet, r, f);
    } else if r.activity.paused {
        paused(sheet, r, TITLE, under(TITLE));
    } else if let Some(unsaved) = r.unsaved() {
        sheet.fitted_on(&WORDS, under, paint, |l| locale.message(l, unsaved));
    }
}

/// Under the band: `f`'s text, unless large text has something else to say there.
fn below(sheet: &mut Sheet, r: &UnderWay, fonts: &[Font], f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
    if !(r.interrupted() && sheet.look.large) {
        sheet.fitted_on(fonts, under, sheet.base(), f);
    }
}

/// At the top: `f`'s text, or while paused that it is, or what is wrong with its saving.
fn head(sheet: &mut Sheet, r: &UnderWay, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
    let (locale, paint) = (sheet.look.locale, sheet.base());
    if r.activity.paused {
        paused(sheet, r, NEAR, OVER);
    } else if let Some(unsaved) = r.unsaved() {
        sheet.fitted_on(&WORDS, above, paint, |l| locale.message(l, unsaved));
    } else {
        sheet.fitted_on(&WORDS, above, paint, f);
    }
}

/// The mark of a pause, and after it what is wrong with the saving, or else that it is paused.
fn paused(sheet: &mut Sheet, r: &UnderWay, font: Font, baseline: i32) {
    let (locale, paint) = (sheet.look.locale, sheet.base());
    let (font, says) = match r.unsaved() {
        Some(unsaved) => (SMALL, unsaved),
        None => (font, Msg::WorkoutPaused),
    };
    sheet.marked(Icon::Pause, font, baseline, paint, |l| locale.message(l, says));
}

const WORDS: [Font; 3] = [TITLE, NEAR, SMALL];
const FIGURES: [Font; 4] = [LARGE, CLOCK, SECOND, TITLE];
/// Under the band, narrower by the round edge.
const SECONDS: [Font; 2] = [SECOND, TITLE];

/// What the strip says a key does.
fn does(r: &UnderWay, key: Key) -> Option<Icon> {
    match r.visit.now(&r.activity, key, r.now_ms)? {
        Now::Does(Does::Go(Go::Menu)) => Some(Icon::Menu),
        Now::Does(Does::Do(Command::Lap)) => Some(Icon::Lap),
        Now::PickRow => Some(Icon::Accept),
        Now::Does(_) | Now::PreviousRow | Now::NextRow | Now::CloseMenu => None,
    }
}

/// The screen up, or the menu.
#[must_use]
pub fn compose_under_way(r: &UnderWay, look: Look) -> (Glass, Short) {
    let mut sheet = Sheet::new(look);
    let Some(up) = r.visit.up(&r.activity, r.now_ms) else { return sheet.done() };
    if let Some(marked) = up.row {
        return menu(r, marked, look);
    }
    let (locale, paint, paused) = (look.locale, sheet.base(), r.activity.paused);
    sheet.strip(Place::Start, does(r, Key::Select), up.place, does(r, Key::Back));
    let kind = r.activity.kind;
    // What the first screen would measure by is not there.
    let lost = match (r.rower, r.gps) {
        (Some(state), _) if state != RowerState::Connected => Some(Msg::WorkoutRowerLost),
        (_, Some(Gnss::Fixed { .. }) | None) => None,
        (_, Some(gps)) => Some(receiver(gps)),
    };
    match (up.screen, r.far.m) {
        (OVERVIEW, _) if r.activity.heart && !paused => {
            if !look.large {
                sheet.fitted_on(&SECONDS, above, paint, |l| time(l, r.far.s));
            }
            beats(&mut sheet, r.bpm);
            match r.unsaved().or(lost) {
                Some(says) => sheet.fitted_on(&WORDS, under, paint, |l| locale.message(l, says)),
                None if look.large => sheet.fitted_on(&SECONDS, under, paint, |l| time(l, r.far.s)),
                None => zones(&mut sheet, r),
            }
        }
        (HEART, _) => {
            over(&mut sheet, r, |l| match r.bpm {
                Some(bpm) => locale.message(l, Msg::WorkoutZone { n: zone(bpm, r.highest).into() }),
                None => locale.message(l, Msg::WorkoutNoReading),
            });
            beats(&mut sheet, r.bpm);
            zones(&mut sheet, r);
        }
        (LAP, m) => {
            over(&mut sheet, r, |l| locale.message(l, Msg::WorkoutLap { n: r.laps.number() }));
            sheet.figure_band(&FIGURES, |l| time(l, r.laps.under_way_s(r.far.s)), Msg::WorkoutLapTime);
            if let Some(last) = r.laps.last_s() {
                below(&mut sheet, r, &WORDS, |l| after(l, locale, Msg::WorkoutLast, |l| time(l, last)));
            } else if let Some(m) = m {
                below(&mut sheet, r, &[TITLE], |l| push_far(l, locale, kind, r.laps.under_way_m(m)));
            }
        }
        (LAPS, _) => laps(&mut sheet, r),
        (ROUTE, m) => route(&mut sheet, r, m),
        (WHOLE, Some(m)) => {
            over(&mut sheet, r, |l| average(l, locale, kind, r.far.s, m));
            sheet.figure_band(&FIGURES, |l| length(l, kind, m), unit(kind));
            below(&mut sheet, r, &SECONDS, |l| time(l, r.far.s));
        }
        (CLOCK_SCREEN, _) => {
            over(&mut sheet, r, |l| match r.charge {
                Some(n) => locale.message(l, Msg::RecordInPercent { n: n.into() }),
                None => l.push_verbatim("--"),
            });
            sheet.figure_band(&FIGURES, |l| match r.clock {
                Some(at) => locale.time(l, at),
                None => l.push_verbatim("--:--"),
            }, Msg::WorkoutTimeOfDay);
            if let Some(n) = r.charge.filter(|&n| look.large && (n <= LOW_PCT || r.gps.is_none())) {
                below(&mut sheet, r, &WORDS, |l| locale.message(l, Msg::RecordInPercent { n: n.into() }));
            } else if let Some(gps) = r.gps {
                below(&mut sheet, r, &WORDS, |l| locale.message(l, receiver(gps)));
            }
        }
        // The first screen, led by the pace where there is one: stopped, there is none.
        (_, Some(m)) if !paused => {
            over(&mut sheet, r, |l| match lost {
                Some(lost) => locale.message(l, lost),
                None => push_far(l, locale, kind, m),
            });
            sheet.figure_band(&FIGURES, |l| pace(l, kind, r.pace.filter(|_| lost.is_none())), per(kind));
            match lost.filter(|_| look.large) {
                Some(lost) => below(&mut sheet, r, &WORDS, |l| locale.message(l, lost)),
                None => below(&mut sheet, r, &SECONDS, |l| time(l, r.far.s)),
            }
        }
        (_, m) => {
            over(&mut sheet, r, |l| locale.message(l, Msg::WorkoutLaps { n: r.laps.marked }));
            sheet.figure_band(&FIGURES, |l| time(l, r.far.s), Msg::WorkoutTime);
            let says = match (m, r.activity.heart, r.bpm) {
                (Some(m), ..) => {
                    below(&mut sheet, r, &[TITLE], |l| push_far(l, locale, kind, m));
                    return sheet.done();
                }
                (None, true, None) => Msg::WorkoutNoReading,
                (None, true, Some(n)) => Msg::RecordInBpm { n: n.into() },
                (None, false, _) if kind.wants_gps() => Msg::WorkoutGpsOff,
                (None, false, _) => return sheet.done(),
            };
            below(&mut sheet, r, &[TITLE, NEAR], |l| locale.message(l, says));
        }
    }
    sheet.done()
}

/// `msg`, then what `f` pushes.
fn after(l: &mut Line, locale: &Locale, msg: Msg, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) -> Result<(), Overflow> {
    locale.message(l, msg)?;
    l.push_verbatim(" ")?;
    f(l)
}

/// The average pace of `m` metres in `s` seconds.
fn average(l: &mut Line, locale: &Locale, kind: Kind, s: u32, m: u32) -> Result<(), Overflow> {
    after(l, locale, Msg::WorkoutAverage, |l| pace(l, kind, average_s_km(s, m)))
}

/// The heart rate on the band.
fn beats(sheet: &mut Sheet, bpm: Option<u16>) {
    sheet.figure_band(&[LARGE], |l| match bpm {
        Some(bpm) => l.number(bpm.into()),
        None => l.push_verbatim("--"),
    }, Msg::RecordBpm);
}

/// The latest laps, the last on the band and those before it under it.
fn laps(sheet: &mut Sheet, r: &UnderWay) {
    const ROWS: [i32; 3] = [115, 160, 200];
    /// A smaller figure stays in the band's middle.
    fn on_band(font: Font) -> i32 {
        ROWS[0] - (tall(SECOND) - tall(font)) / 2
    }
    let (locale, base) = (sheet.look.locale, sheet.base());
    head(sheet, r, |l| locale.message(l, Msg::WorkoutLaps { n: r.laps.marked }));
    sheet.band(sheet.free(), 74..126, base.reversed());
    for (at, ((n, took), baseline)) in r.laps.latest().zip(ROWS).enumerate() {
        let (fonts, paint): (&[Font], _) = if at == 0 { (&[SECOND, TITLE, NEAR, SMALL], base.reversed()) } else { (&WORDS, base) };
        let write = |l: &mut Line| {
            l.number(n)?;
            l.push_verbatim("  ")?;
            time(l, took)
        };
        if at == 0 { sheet.fitted_on(fonts, on_band, paint, write) } else { sheet.fitted(fonts, baseline, paint, write) }
    }
}

/// The way come, north up, and how far; until there is any, what the receiver is doing.
fn route(sheet: &mut Sheet, r: &UnderWay, m: Option<u32>) {
    const TOP: i32 = 42;
    let (locale, base) = (sheet.look.locale, sheet.base());
    if r.route.points().is_empty() {
        if r.interrupted() {
            head(sheet, r, |_| Ok(()));
        }
        sheet.band(sheet.free(), BAND, base.reversed());
        let says = r.gps.map_or(Msg::WorkoutGpsOff, receiver);
        return sheet.fitted(&[TITLE, NEAR], 130, base.reversed(), |l| locale.message(l, says));
    }
    sheet.trace(r.route, TOP, base);
    if r.activity.paused {
        paused(sheet, r, NEAR, UNDER);
    } else if let Some(unsaved) = r.unsaved() {
        sheet.fitted_on(&WORDS, under, base, |l| locale.message(l, unsaved));
    } else if let Some(m) = m {
        sheet.fitted_on(&[TITLE, NEAR], under, base, |l| push_far(l, locale, r.activity.kind, m));
    }
}

/// Five steps, those up to the heart rate's zone whole and the rest an outline, unless large text
/// has something else to say there.
fn zones(sheet: &mut Sheet, r: &UnderWay) {
    const STEP: i32 = 24;
    const APART: i32 = 4;
    const ROWS: core::ops::Range<i32> = 182..204;
    const WIDE: i32 = 5 * STEP + 4 * APART;
    if r.interrupted() && sheet.look.large {
        return;
    }
    let (base, zone) = (sheet.base(), r.bpm.map(|bpm| zone(bpm, r.highest)));
    let first = sheet.beside_edge(WIDE);
    for n in 0..5 {
        let x = first + i32::from(n) * (STEP + APART);
        sheet.band(x..x + STEP, ROWS, base.reversed());
        if zone.is_none_or(|zone| n >= zone) {
            sheet.band(x + 2..x + STEP - 2, ROWS.start + 2..ROWS.end - 2, base);
        }
    }
}

/// What the rowing machine is doing.
const fn rower(state: RowerState) -> Msg {
    match state {
        RowerState::Unselected => Msg::WorkoutNoRower,
        RowerState::RadioOff => Msg::SensorRadioOff,
        RowerState::Connecting => Msg::WorkoutRowerLooking,
        RowerState::Connected => Msg::WorkoutRowerReady,
        RowerState::Failed => Msg::WorkoutRowerFailed,
    }
}

const fn receiver(gps: Gnss) -> Msg {
    match gps {
        Gnss::Starting | Gnss::Searching { .. } => Msg::WorkoutGpsLooking,
        Gnss::Fixed { .. } => Msg::WorkoutGpsReady,
        Gnss::Lost { .. } => Msg::WorkoutGpsLost,
        Gnss::Silent => Msg::WorkoutGpsSilent,
    }
}

const fn choice(row: Does<Command>) -> Msg {
    match row {
        Does::Do(Command::Finish) => Msg::WorkoutFinish,
        Does::Do(Command::Pause) => Msg::WorkoutPause,
        Does::Do(Command::Resume) => Msg::WorkoutResume,
        Does::Do(Command::Lap) => Msg::WorkoutMarkLap,
        Does::Go(Go::Nowhere) => Msg::WorkoutKeepGoing,
        Does::Go(_) => Msg::WorkoutNextScreen,
    }
}

fn menu(r: &UnderWay, marked: usize, look: Look) -> (Glass, Short) {
    // Back closes it, wherever the screen was opened from.
    let look = Look { under: true, ..look };
    let rows = || r.visit.menu(&r.activity, r.now_ms);
    let n = rows().count();
    let come_to = |l: &mut Line, m: Option<u32>| {
        time(l, r.far.s)?;
        let Some(m) = m else { return Ok(()) };
        l.push_verbatim("  ")?;
        push_far(l, look.locale, r.activity.kind, m)
    };
    let head = if r.activity.paused { Msg::WorkoutPaused } else { sport(r.activity.kind) };
    choose(&Choosing {
        place: Place::Start,
        does: does(r, Key::Select),
        count: Some((marked, n)),
        around: around(marked, n),
        chosen: marked,
        head: &|l| look.locale.message(l, head),
        name: &|l, at| rows().nth(at).map_or(Ok(()), |row| look.locale.message(l, choice(row))),
        value: &|l| {
            // The time alone where there is no room for both.
            let sheet = Sheet::new(look);
            let m = r.far.m.filter(|&m| sheet.fits(SMALL, VALUE, sheet.edge(), |l| come_to(l, Some(m))));
            come_to(l, m).map(|()| true)
        },
    }, look)
    .done()
}

/// A sport's start page.
#[must_use]
pub fn compose_ready(r: &Ready, look: Look) -> (Glass, Short) {
    let mut sheet = Sheet::new(look);
    let (locale, paint) = (look.locale, sheet.base());
    let band = paint.reversed();
    let (name, why) = match r.offer {
        Offer::Not(Refusal::Rower(state @ RowerState::Connecting)) => (rower(state), Some(Msg::WorkoutRowerWait)),
        Offer::Not(Refusal::Rower(state)) => (Msg::WorkoutConnect, Some(rower(state))),
        Offer::Not(why) | Offer::Again(why) => (Msg::WorkoutNotYet, Some(match why {
            Refusal::Clock => Msg::WorkoutSetClock,
            Refusal::Log => Msg::WorkoutLogFailed,
            Refusal::Rower(state) => rower(state),
        })),
        Offer::Anyway(left) => (Msg::WorkoutStartAnyway, Some(match left {
            0 => Msg::WorkoutLosesOldest,
            n => Msg::WorkoutRoomFor { n },
        })),
        Offer::Start if r.kind.records_rower() => (Msg::WorkoutStart, Some(rower(RowerState::Connected))),
        Offer::Start => (Msg::WorkoutStart, r.gps.map(receiver).or(r.kind.wants_gps().then_some(Msg::WorkoutGpsOff))),
    };
    let does = r.offer.select().map(|select| match select {
        Select::Start => Icon::Go,
        Select::RetryRower => Icon::Accept,
        Select::ChooseRower => Icon::Open,
    });
    sheet.strip(Place::Start, does, None, None);
    sheet.band(sheet.free(), BAND, band);
    heading(&mut sheet, Place::Start, |l| locale.message(l, sport(r.kind)));
    if let Some(why) = why {
        sheet.fitted(&WORDS, NAME, band, |l| locale.message(l, name));
        sheet.fitted(&[SMALL], VALUE, band, |l| locale.message(l, why));
    } else {
        let edge = sheet.edge();
        sheet.centred(TITLE, i32::midpoint(BAND.start, BAND.end), (edge, band), |l| locale.message(l, name));
    }
    let heart = match (r.strap, r.bpm) {
        (_, Some(n)) => Msg::RecordInBpm { n: n.into() },
        (true, None) => Msg::WorkoutStrapLooking,
        (false, None) => Msg::WorkoutNoStrap,
    };
    sheet.marked(Icon::Heart, SMALL, BEFORE, paint, |l| locale.message(l, heart));
    sheet.fitted(&[NEAR, SMALL], AFTER, paint, |l| locale.message(l, if r.unarchived { Msg::WorkoutArchiveFailed } else { Msg::WorkoutDownSetUp }));
    sheet.done()
}

/// How a recording that the wearer did not stop, or that was not all saved, ended.
#[must_use]
pub fn compose_told(by: EndedBy, look: Look) -> (Glass, Short) {
    let mut sheet = Sheet::new(look);
    let (locale, paint) = (look.locale, sheet.base());
    let band = paint.reversed();
    let (why, kept) = match by {
        EndedBy::Full => (Msg::WorkoutLogFull, Msg::WorkoutSaved),
        EndedBy::Lost => (Msg::WorkoutSaveFailed, Msg::WorkoutIncomplete),
        EndedBy::Cut => (Msg::WorkoutCut, Msg::WorkoutPartKept),
    };
    sheet.strip(Place::Start, Some(Icon::Accept), None, None);
    sheet.band(sheet.free(), BAND, band);
    sheet.fitted(&WORDS, NAME, band, |l| locale.message(l, why));
    sheet.fitted(&[SMALL], VALUE, band, |l| locale.message(l, Msg::WorkoutRecordingEnded));
    sheet.fitted(&[NEAR, SMALL], AFTER, paint, |l| locale.message(l, kept));
    sheet.done()
}

#[must_use]
pub fn compose_ended(&Ended { kind, far, laps }: &Ended, look: Look) -> (Glass, Short) {
    let mut sheet = Sheet::new(look);
    let (locale, paint) = (look.locale, sheet.base());
    sheet.strip(Place::Start, Some(Icon::Accept), None, None);
    if let Some(m) = far.m {
        if !look.large {
            sheet.fitted_on(&WORDS, above, paint, |l| average(l, locale, kind, far.s, m));
        }
        sheet.figure_band(&FIGURES, |l| length(l, kind, m), unit(kind));
        sheet.fitted_on(&SECONDS, under, paint, |l| time(l, far.s));
    } else {
        if !look.large {
            sheet.fitted_on(&WORDS, above, paint, |l| locale.message(l, Msg::WorkoutDone));
        }
        sheet.figure_band(&FIGURES, |l| time(l, far.s), Msg::WorkoutTime);
        sheet.fitted_on(&[TITLE], under, paint, |l| locale.message(l, Msg::WorkoutLaps { n: laps }));
    }
    sheet.done()
}

#[cfg(test)]
mod tests {
    use super::{km, time, Line};

    #[test]
    fn figures_lose_a_place_as_they_grow() {
        let says = |of: fn(&mut Line, u32) -> Result<(), super::Overflow>, n| {
            let mut line = Line::new();
            of(&mut line, n).unwrap();
            line
        };
        for (s, want) in [(3_599, "59:59"), (3_600, "1:00:00")] {
            assert_eq!(says(time, s).as_str(), want);
        }
        for (m, want) in [(99_999, "99.99"), (100_000, "100.0")] {
            assert_eq!(says(km, m).as_str(), want);
        }
    }
}
