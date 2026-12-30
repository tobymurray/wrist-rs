//! A record drawn at one of four sizes: a mark on a strip, a line of a list, a card that is a
//! glance, and the page it opens. A state that is old, missing or still sought never passes for a
//! current value or a blank.

use wrist_logic::record::{Kind, Label, Record, Severity, Standing, State};

use crate::glass::icons::{Icon, SIZE};
use crate::glass::scheme::Paint;
use crate::glass::sheet::{tall, Sheet, BAR, CLOCK, GAP, HUGE, LARGE, SMALL, TITLE};
use crate::glass::text::{ink_width, Across, Font, Line, Overflow};
use crate::l10n::{Clock, Locale, Msg, Sink};

/// Between a row's two lines.
const BETWEEN: i32 = 8;
/// A list row's height.
pub const LINE_ROWS: i32 = 64;

const fn label(l: Label) -> Option<Msg> {
    Some(match l {
        Label::Battery => Msg::RecordBattery,
        Label::HeartRate => Msg::RecordHeartRate,
        Label::NextAlarm => Msg::RecordNextAlarm,
        Label::Bluetooth => Msg::RecordBluetooth,
        Label::Satellites => Msg::RecordSatellites,
        Label::Given(_) => return None,
    })
}

fn push_label(l: &mut Line, locale: &Locale, of: Label) -> Result<(), Overflow> {
    match (label(of), of) {
        (Some(msg), _) => locale.message(l, msg),
        (None, Label::Given(name)) => l.push_verbatim(name.as_str()),
        _ => Ok(()),
    }
}

const fn icon(kind: Kind) -> Option<Icon> {
    match kind {
        Kind::Battery => Some(Icon::Battery),
        Kind::HeartRate => Some(Icon::Heart),
        Kind::Alarm => Some(Icon::Bell),
        Kind::Number | Kind::Switch => None,
    }
}

/// An age in its largest whole unit.
const fn old(s: u32) -> Msg {
    match s {
        0..60 => Msg::RecordSecondsOld { n: s },
        60..3_600 => Msg::RecordMinutesOld { n: s / 60 },
        _ => Msg::RecordHoursOld { n: s / 3_600 },
    }
}

/// That there is none.
const fn none(kind: Kind) -> Msg {
    match kind {
        Kind::Alarm => Msg::RecordNoAlarm,
        _ => Msg::RecordNone,
    }
}

const fn shown(standing: Standing) -> Option<State> {
    match standing {
        Standing::Fresh(state) | Standing::Stale(state, _) => Some(state),
        Standing::Waiting | Standing::Gone => None,
    }
}

/// The state with its unit, in words.
fn push_state(l: &mut Line, locale: &Locale, kind: Kind, state: State) -> Result<(), Overflow> {
    match (kind, state) {
        (Kind::Battery, State::Number(n)) => locale.message(l, Msg::RecordInPercent { n }),
        (Kind::HeartRate, State::Number(n)) => locale.message(l, Msg::RecordInBpm { n }),
        (_, State::Number(n)) => l.number(n),
        (_, State::On(on)) => locale.message(l, if on { Msg::RecordOn } else { Msg::RecordOff }),
        (_, State::At(at)) => locale.time(l, Clock::at(at)),
    }
}

/// The digits of a state, or as many dashes as it usually has.
fn push_figure(l: &mut Line, locale: &Locale, kind: Kind, state: Option<State>) -> Result<(), Overflow> {
    match (kind, state) {
        (_, Some(State::Number(n))) => l.number(n),
        (Kind::Alarm, None) => l.push_verbatim("--:--"),
        (_, None) => l.push_verbatim("--"),
        (kind, Some(state)) => push_state(l, locale, kind, state),
    }
}

/// `line` with its ink within `room`.
fn narrower(font: Font, line: &Line, room: i32) -> bool {
    ink_width(&font, line) <= room
}

/// The same of words, at the size the look gives them.
fn worded(sheet: &Sheet, font: Font) -> i32 {
    tall(sheet.look.sized(font))
}

/// Under a figure: what it counts.
fn push_caption(l: &mut Line, locale: &Locale, r: &Record) -> Result<(), Overflow> {
    match r.kind {
        Kind::Battery => locale.message(l, Msg::RecordPercent),
        Kind::HeartRate => locale.message(l, Msg::RecordBpm),
        _ => push_label(l, locale, r.label),
    }
}

/// The first of `fonts`, largest first, that `f`'s text fits in `room` in; the last if none.
fn sized(room: i32, fonts: &[Font], f: impl Fn(&mut Line) -> Result<(), Overflow>) -> Font {
    let mut line = Line::new();
    let whole = f(&mut line).is_ok();
    fonts.iter().find(|&&font| whole && narrower(font, &line, room)).or(fonts.last()).copied().unwrap_or(SMALL)
}

/// What stands under a reading, and whether on a band: its age or that there is none, else that it
/// is low, else the `detail` given or a heart rate's name.
fn remark(r: &Record, detail: Option<Msg>) -> Option<(Msg, bool)> {
    match (r.standing, r.severity) {
        (Standing::Stale(_, s), _) => Some((old(s), true)),
        (Standing::Waiting, _) => Some((Msg::RecordWaiting, false)),
        // An alarm's detail says why there is none to ring.
        (Standing::Gone, _) => Some((detail.filter(|_| r.kind == Kind::Alarm).unwrap_or(none(r.kind)), false)),
        (Standing::Fresh(_), Severity::Notice) => Some((Msg::RecordLow, true)),
        (Standing::Fresh(_), Severity::Normal) => detail.or(if r.kind == Kind::HeartRate { label(r.label) } else { None }).map(|msg| (msg, false)),
    }
}

/// The middles of two marks on one strip, as far apart as the round edge lets three digits be.
pub const MARKS: [i32; 2] = [81, 139];
/// The middle of one mark alone, all there is room for with a time.
pub const MARK: i32 = 113;

/// How far a remark's band reaches past its text, above and below.
const BAND: i32 = 6;
/// More above a remark that follows a caption, whose tails would meet its band.
const TAILS: i32 = 4;
/// [`BAND`] for a switch's state.
const SWITCH_BAND: i32 = 16;

/// A figure over what it counts, a level if it is a part of a whole, and what there is to say of
/// it, the group in the middle of the glass.
fn reading(sheet: &mut Sheet, r: &Record, sizes: &[Font], details: &[Msg]) {
    let details = if sheet.look.large { &details[..details.len().min(1)] } else { details };
    let (paint, locale, edge) = (sheet.base(), sheet.look.locale, sheet.edge());
    let room = sheet.measure().len().try_into().unwrap_or(0);
    let state = shown(r.standing);
    let words = r.kind == Kind::Switch;
    let sizes = match r.kind {
        Kind::Alarm => &[CLOCK],
        Kind::Switch => &[TITLE],
        _ => sizes,
    };
    let first = remark(r, details.first().copied());
    let lines = match r.kind {
        Kind::Switch | Kind::Alarm | Kind::Number => details.len().max(first.iter().count()),
        // Room for a remark even without one, so no line moves up or down when it comes.
        Kind::Battery | Kind::HeartRate => details.len().max(1),
    };
    let under = i32::try_from(lines).unwrap_or(1);
    let level = if r.of.is_some() { GAP + BAR } else if under > 0 { TAILS } else { 0 };
    let all = tall(sizes[0]) + if words { SWITCH_BAND } else { 0 } + GAP + worded(sheet, TITLE) + level + under * (GAP + worded(sheet, SMALL));
    let mut y = 120 - all / 2 + tall(sizes[0]);

    let font = sized(room, sizes, |l| push_figure(l, locale, r.kind, state));
    let on = words && state == Some(State::On(true));
    if words {
        // Filled while on, and only its edges otherwise.
        let rows = y - worded(sheet, TITLE) - SWITCH_BAND..y + SWITCH_BAND;
        sheet.band(sheet.free(), rows.clone(), paint.reversed());
        if !on {
            sheet.band(sheet.free(), rows.start + 3..rows.end - 3, paint);
        }
    }
    let ink = if on { paint.reversed() } else { paint };
    sheet.line(font, y, (edge, ink), |l| push_figure(l, locale, r.kind, state));

    y += GAP + worded(sheet, TITLE) + if words { SWITCH_BAND } else { 0 };
    let caption = sized(room, &[TITLE, SMALL], |l| push_caption(l, locale, r));
    match icon(r.kind).filter(|_| r.kind == Kind::HeartRate) {
        Some(icon) => sheet.marked(icon, caption, y, paint, |l| push_caption(l, locale, r)),
        None => sheet.line(caption, y, (edge, paint), |l| push_caption(l, locale, r)),
    }

    if let Some(of) = r.of {
        y += GAP;
        let columns = sheet.measure();
        sheet.band(columns.start..columns.end, y + BAR - 2..y + BAR, paint.reversed());
        if let Some(State::Number(n)) = state {
            let wide = u32::try_from(columns.end - columns.start).unwrap_or(0);
            let full = i32::try_from(n.min(of) * wide / of.max(1)).unwrap_or(0);
            sheet.band(columns.start..columns.start + full, y..y + BAR, paint.reversed());
        }
        y += BAR;
    } else {
        y += TAILS;
    }

    for (msg, banded) in first.into_iter().chain(details.iter().skip(1).map(|&msg| (msg, false))) {
        y += GAP + worded(sheet, SMALL);
        if banded {
            sheet.band(sheet.free(), y - worded(sheet, SMALL) - BAND..y + BAND, paint.reversed());
        }
        // The first detail is still said, where there is room, after what took its place.
        let with = details.first().filter(|&&detail| detail != msg).copied();
        let both = |l: &mut Line| {
            locale.message(l, msg)?;
            with.map_or(Ok(()), |detail| {
                l.push_verbatim(", ")?;
                locale.message(l, detail)
            })
        };
        let paint = if banded { paint.reversed() } else { paint };
        if sheet.fits(SMALL, y, edge, both) {
            sheet.line(SMALL, y, (edge, paint), both);
        } else {
            sheet.line(SMALL, y, (edge, paint), |l| locale.message(l, msg));
        }
    }
}

/// The whole of a glance, beside its strip.
pub fn card(sheet: &mut Sheet, r: &Record, detail: Option<Msg>) {
    reading(sheet, r, &[HUGE, LARGE, CLOCK, TITLE, SMALL], detail.as_slice());
}

/// What a glance opens: the same with all there is to say of it.
pub fn page(sheet: &mut Sheet, r: &Record, details: [Msg; 2]) {
    reading(sheet, r, &[CLOCK, TITLE, SMALL], &details);
}

/// A row of a list from `top`: what it is called, and under it its state, with its age once that is
/// old. The row chosen is on a band.
pub fn line(sheet: &mut Sheet, r: &Record, top: i32, chosen: bool) {
    let (standing, locale, edge) = (r.standing, sheet.look.locale, sheet.edge());
    let paint = if chosen { sheet.base().reversed() } else { sheet.base() };
    if chosen {
        sheet.band(sheet.free(), top..top + LINE_ROWS, paint);
    }
    let name = top + (LINE_ROWS - worded(sheet, TITLE) - BETWEEN - worded(sheet, SMALL)) / 2 + worded(sheet, TITLE);
    sheet.fitted(&[TITLE, SMALL], name, paint, |l| push_label(l, locale, r.label));
    let under = name + BETWEEN + worded(sheet, SMALL);
    // Where they do not all fit the unit goes, then how old it is, but never that it is old.
    let aged = |form: u8| {
        move |l: &mut Line| match standing {
            Standing::Fresh(state) => push_state(l, locale, r.kind, state),
            Standing::Stale(state, s) => {
                if form == 0 { push_state(l, locale, r.kind, state) } else { push_figure(l, locale, r.kind, Some(state)) }?;
                l.push_verbatim(if form == 2 { " ?" } else { ", " })?;
                if form == 2 { Ok(()) } else { locale.message(l, old(s)) }
            }
            Standing::Waiting => locale.message(l, Msg::RecordWaiting),
            Standing::Gone => locale.message(l, none(r.kind)),
        }
    };
    let form = (0..2).find(|&form| sheet.fits(SMALL, under, edge, aged(form))).unwrap_or(2);
    sheet.line(SMALL, under, (edge, paint), aged(form));
}

/// On a strip in `paint`, its middle on row `middle`: what it is as an icon and its state under it,
/// a time as hours over minutes. One that is old has a question mark for its icon.
pub fn mark(sheet: &mut Sheet, r: &Record, middle: i32, paint: Paint) {
    const UNDER: i32 = 6;
    /// An icon's room.
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    const ICON: i32 = SIZE as i32;
    let (standing, x, locale) = (r.standing, sheet.axis(), sheet.look.locale);
    let state = shown(standing);
    let rows = if matches!(state, Some(State::At(_))) { 2 } else { 1 };
    let mut y = middle - rows * (UNDER + worded(sheet, SMALL)) / 2;
    let how = (Across::Middle(x), paint);
    match (standing, icon(r.kind)) {
        (Standing::Stale(..), _) => sheet.centred(TITLE, y, how, |l| l.push_verbatim("?")),
        (_, Some(icon)) => sheet.icon(icon, (x, y), paint),
        (_, None) => {}
    }
    y += ICON / 2 + UNDER + worded(sheet, SMALL);
    match state {
        Some(State::At(at)) => {
            let at = Clock::at(at);
            sheet.line(SMALL, y, how, |l| l.two_digits(at.h));
            sheet.line(SMALL, y + UNDER + worded(sheet, SMALL), how, |l| l.two_digits(at.m));
        }
        Some(State::On(on)) => sheet.line(SMALL, y, how, |l| locale.message(l, if on { Msg::RecordOn } else { Msg::RecordOff })),
        Some(State::Number(n)) => {
            let mut line = Line::new();
            let _ = line.number(n);
            let across = Across::Middle(sheet.beside_axis(ink_width(&SMALL, &line)));
            // Never the part of a number that fits.
            if sheet.fits(SMALL, y, across, |l| l.number(n)) {
                sheet.line(SMALL, y, (across, paint), |l| l.number(n));
            } else {
                sheet.line(SMALL, y, how, |l| l.push_verbatim("..."));
            }
        }
        None => sheet.line(SMALL, y, how, |l| l.push_verbatim("--")),
    }
}
