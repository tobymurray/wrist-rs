//! The faces, and the alarm that covers them.

use crate::glass::art::{Art, Dial, Sky};
use crate::glass::icons::Icon;
use crate::glass::lists::face;
use crate::glass::pages::{Short, Status};
use crate::glass::scheme::{Paint, Place};
use crate::glass::sheet::{Look, Sheet, BACK_ROW, HUGE, LARGE, SELECT_ROW, SMALL, TITLE};
use crate::glass::text::{Across, Glass, Line, Overflow};
use crate::glass::{HEIGHT, WIDTH};
use crate::l10n::{Clock, Msg, Sink};
use wrist_logic::record::LOW_PCT;
use wrist_logic::tuning::Worn;

const MIDDLE: i32 = HEIGHT.cast_signed() / 2;
/// Under [`Worn::Rail`]'s hours, and under its minutes.
const HOURS: i32 = 116;
const MINUTES: i32 = 200;
/// Across the top, what the wearer has to see to, or the name of the face they are choosing.
const CAP: core::ops::Range<i32> = 0..38;
const CAP_TEXT: i32 = 32;
/// The date's two lines on the strip, by their middles.
const WEEKDAY: i32 = 109;
const DAY: i32 = 133;
/// That an alarm is set.
const BELL: i32 = BACK_ROW;

#[must_use]
pub fn compose_face(worn: Worn, s: &Status, look: Look) -> (Glass, Short) {
    let (paint, base) = (look.scheme.alarm, look.scheme.base);
    let cap = if s.missed {
        Some((Msg::FaceMissed, paint))
    } else if s.see_bluetooth {
        Some((Msg::FaceBluetooth, base.reversed()))
    } else {
        // Last: the time not showing says it too.
        (s.clock.is_none() || s.date.is_some_and(|d| !d.named())).then_some((Msg::FaceSet, base.reversed()))
    };
    laid_out(worn, s, cap, look)
}

/// The face the wearer is on while they choose one, its name across the top.
#[must_use]
pub fn compose_choosing(worn: Worn, s: &Status, look: Look) -> (Glass, Short) {
    laid_out(worn, s, Some((face(worn), look.scheme.utilities)), look)
}

fn laid_out(worn: Worn, s: &Status, cap: Option<(Msg, Paint)>, look: Look) -> (Glass, Short) {
    let top = if cap.is_some() { CAP.end } else { 0 };
    let mut sheet = match worn {
        Worn::Rail => rail(s, look),
        Worn::Horizon => horizon(s, top, look),
        Worn::Swiss => swiss(s, top, look),
    };
    if let Some((msg, paint)) = cap {
        sheet.band(0..WIDTH.cast_signed(), CAP, paint);
        sheet.line(SMALL, CAP_TEXT, (Across::Middle(MIDDLE), paint), |l| look.locale.message(l, msg));
    }
    sheet.done()
}

fn two(part: Option<u8>) -> impl FnOnce(&mut Line) -> Result<(), Overflow> {
    move |l| match part {
        Some(n) => l.two_digits(n),
        None => l.push_verbatim("--"),
    }
}

fn rail<'a>(s: &Status, look: Look<'a>) -> Sheet<'a> {
    let mut sheet = Sheet::new(look);
    let locale = look.locale;
    let place = if s.recording { Place::Start } else { Place::Face };
    let strip = look.scheme.place(place);
    sheet.strip(place, s.recording.then_some(Icon::Go), None, None);
    let axis = sheet.axis();
    // The way back to a recording has the battery's row, so one running low takes the bell's.
    let low = s.recording && s.soc_pct.is_some_and(|pct| pct <= LOW_PCT);
    if low {
        battery(&mut sheet, BELL, s.soc_pct, strip);
    } else if !s.recording {
        battery(&mut sheet, SELECT_ROW, s.soc_pct, strip);
        // Its number only when it is low or not known; the glance always has it.
        match s.soc_pct {
            Some(pct) if pct > LOW_PCT => {}
            pct => sheet.on_strip(SMALL, SELECT_ROW + 19, strip, |l| match pct {
                Some(pct) => l.number(pct.into()),
                None => l.push_verbatim("--"),
            }),
        }
    }
    if !low && (s.alarm || s.missed) {
        sheet.icon(Icon::Bell, (axis, BELL), strip);
    }
    if let Some(date) = s.date.filter(|d| d.named()) {
        sheet.on_strip(SMALL, WEEKDAY, strip, |l| locale.weekday(l, date));
        sheet.on_strip(TITLE, DAY, strip, |l| l.number(date.day.into()));
    }
    let (edge, base) = (sheet.edge(), sheet.base());
    sheet.line(HUGE, HOURS, (edge, base), two(s.clock.map(|c| c.h)));
    sheet.line(HUGE, MINUTES, (edge, Paint { ink: look.scheme.second, ..base }), two(s.clock.map(|c| c.m)));
    sheet
}

/// The charge, once it is low.
fn low(s: &Status) -> Option<u8> {
    s.soc_pct.filter(|&pct| pct <= LOW_PCT)
}

/// What a face with no strip says besides the time and [`below`], one thing at a time.
fn aside(sheet: &mut Sheet, s: &Status, (x, y): (i32, i32), paint: Paint) {
    let (how, locale) = ((Across::Middle(x), paint), sheet.look.locale);
    match low(s) {
        _ if s.recording => sheet.icon(Icon::Go, (x, y), paint),
        Some(pct) => sheet.centred(SMALL, y, how, |l| locale.message(l, Msg::RecordInPercent { n: pct.into() })),
        _ if s.alarm || s.missed => sheet.icon(Icon::Bell, (x, y), paint),
        _ => {}
    }
}

fn minute(s: &Status) -> Option<u16> {
    s.clock.map(|c| u16::from(c.h) * 60 + u16::from(c.m))
}

/// The date in words, or in its place the charge once it is low in a recording, whose mark has
/// [`aside`]'s place; `None` with neither.
fn below(s: &Status, locale: &crate::l10n::Locale) -> Option<(Line, Result<(), Overflow>)> {
    let mut l = Line::new();
    let pushed = match (low(s).filter(|_| s.recording), s.date.filter(|d| d.named())) {
        (Some(pct), _) => locale.message(&mut l, Msg::RecordInPercent { n: pct.into() }),
        (None, Some(date)) => locale.weekday(&mut l, date).and_then(|()| l.push_verbatim(" ")).and_then(|()| l.number(date.day.into())),
        (None, None) => return None,
    };
    Some((l, pushed))
}

fn horizon<'a>(s: &Status, top: i32, look: Look<'a>) -> Sheet<'a> {
    /// The sky ends here, and the sea begins.
    const LINE: i32 = 98;
    const SEA: i32 = 172;
    let base = look.scheme.base;
    let mut sheet = Sheet::over(look, base);
    let sea = look.scheme.glances;
    sheet.band(0..WIDTH.cast_signed(), SEA..HEIGHT.cast_signed(), sea);
    sheet.band(0..WIDTH.cast_signed(), LINE - 2..LINE, base.reversed());
    if let Some(minute) = minute(s) {
        sheet.art(Art::Sky(Sky { minute, horizon: LINE - 2, top, paint: base, sun: look.scheme.face.ground }));
    }
    aside(&mut sheet, s, (MIDDLE, if top > 0 { 82 } else { 74 }), base);
    sheet.centred(LARGE, i32::midpoint(LINE, SEA), (Across::Middle(MIDDLE), base), |l| match s.clock {
        Some(c) => look.locale.time(l, c),
        None => l.push_verbatim("--:--"),
    });
    if let Some((says, pushed)) = below(s, look.locale) {
        sheet.line(TITLE, 208, (Across::Middle(MIDDLE), sea), |l| {
            *l = says;
            pushed
        });
    }
    sheet
}

fn swiss<'a>(s: &Status, top: i32, look: Look<'a>) -> Sheet<'a> {
    let base = look.scheme.base;
    // Larger words would meet the hands.
    let mut sheet = Sheet::over(Look { large: false, ..look }, base);
    let dial = Dial { minute: minute(s), top, paint: base, hub: look.scheme.face.ground };
    sheet.art(Art::Dial(dial));
    let at = dial.clear_of_the_hands(None);
    if let Some((says, pushed)) = below(s, look.locale) {
        sheet.centred(SMALL, at.1, (Across::Middle(at.0), base), |l| {
            *l = says;
            pushed
        });
    }
    aside(&mut sheet, s, dial.clear_of_the_hands(Some(at)), base);
    sheet
}

/// A battery as full as it is, its middle at `y` on the strip.
fn battery(sheet: &mut Sheet, y: i32, soc_pct: Option<u8>, paint: Paint) {
    const WIDE: i32 = 24;
    const TALL: i32 = 12;
    const RIM: i32 = 2;
    let left = sheet.axis() - WIDE / 2;
    let rows = y - TALL / 2..y + TALL / 2;
    sheet.band(left + WIDE..left + WIDE + RIM, rows.start + 3..rows.end - 3, paint.reversed());
    let inner = rows.start + RIM..rows.end - RIM;
    sheet.band(left..left + WIDE, rows, paint.reversed());
    let full = i32::from(soc_pct.unwrap_or(0).min(100)) * (WIDE - 2 * RIM) / 100;
    sheet.band(left + RIM + full..left + WIDE - RIM, inner, paint);
}

/// The alarm ringing, over whatever was up.
#[must_use]
pub fn compose_ringing(clock: Option<Clock>, look: Look) -> (Glass, Short) {
    let paint = look.scheme.alarm;
    let mut sheet = Sheet::over(look, paint);
    let how = (Across::Middle(MIDDLE), paint);
    let locale = look.locale;
    sheet.icon(Icon::Bell, (MIDDLE, 40), paint);
    sheet.line(TITLE, 78, how, |l| locale.message(l, Msg::AlertAlarm));
    sheet.centred(LARGE, MIDDLE, how, |l| match clock {
        Some(c) => locale.time(l, c),
        None => l.push_verbatim("--:--"),
    });
    sheet.line(SMALL, 188, how, |l| locale.message(l, Msg::AlertAnyButton));
    sheet.done()
}
