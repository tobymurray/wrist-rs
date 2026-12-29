//! The face, hours over minutes beside the strip, and the alarm that covers it.

use crate::glass::icons::Icon;
use crate::glass::pages::{Short, Status};
use crate::glass::scheme::{Paint, Place};
use crate::glass::sheet::{Look, Sheet, BACK_ROW, HUGE, LARGE, SELECT_ROW, SMALL, TITLE};
use crate::glass::text::{Across, Glass, Line};
use crate::glass::{HEIGHT, WIDTH};
use crate::l10n::{Clock, Msg, Sink};
use wrist_logic::record::LOW_PCT;

const MIDDLE: i32 = HEIGHT.cast_signed() / 2;
/// Under the hours, and under the minutes.
const HOURS: i32 = 116;
const MINUTES: i32 = 200;
/// Across the top, what the wearer has to see to.
const CAP: core::ops::Range<i32> = 0..38;
const CAP_TEXT: i32 = 32;
/// The date's two lines on the strip, by their middles.
const WEEKDAY: i32 = 109;
const DAY: i32 = 133;
/// That an alarm is set.
const BELL: i32 = BACK_ROW;

#[must_use]
pub fn compose_face(s: &Status, look: Look) -> (Glass, Short) {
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

    let two = |part: Option<u8>| move |l: &mut Line| match part {
        Some(n) => l.two_digits(n),
        None => l.push_verbatim("--"),
    };
    let (edge, base) = (sheet.edge(), sheet.base());
    sheet.line(HUGE, HOURS, (edge, base), two(s.clock.map(|c| c.h)));
    sheet.line(HUGE, MINUTES, (edge, Paint { ink: look.scheme.second, ..base }), two(s.clock.map(|c| c.m)));

    let cap = if s.missed {
        Some((Msg::FaceMissed, look.scheme.alarm))
    } else if s.see_bluetooth {
        Some((Msg::FaceBluetooth, base.reversed()))
    } else {
        // Last: the time not showing says it too.
        (s.clock.is_none() || s.date.is_some_and(|d| !d.named())).then_some((Msg::FaceSet, base.reversed()))
    };
    if let Some((msg, paint)) = cap {
        sheet.band(0..WIDTH.cast_signed(), CAP, paint);
        sheet.line(SMALL, CAP_TEXT, (Across::Middle(MIDDLE), paint), |l| locale.message(l, msg));
    }
    sheet.done()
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
