//! The heart rate's glance, and the picker of a strap or a rowing machine.

use wrist_logic::pages::Target;
use wrist_logic::record::{Kind, Label, Record, Standing, State};

use crate::glass::icons::Icon;
use crate::glass::lists::{choose, Choosing, VALUE};
use crate::glass::pages::{ChosenRow, Picker, PickerRow, PickerScan, Short};
use crate::glass::peers::Sensor;
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet, SMALL, NEAR, TITLE};
use crate::glass::text::Glass;
use crate::glass::widgets;
use crate::l10n::Msg;

/// The heart rate now, `at` its place among the glances, or why there is none and what helps.
#[must_use]
pub fn compose_sensor(s: &Sensor, at: Option<(usize, usize)>, look: Look) -> (Glass, Short) {
    const HEAD: i32 = 78;
    const BAND: core::ops::Range<i32> = 94..146;
    const HINT: i32 = 172;
    let mut sheet = Sheet::new(look);
    let (locale, paint) = (look.locale, sheet.base());
    sheet.strip(Place::Glances, Some(Icon::Open), at, None);
    if let Some(reading) = s.reading {
        let bpm = State::Number(reading.value.into());
        let standing = reading.stale_s.map_or(Standing::Fresh(bpm), |s| Standing::Stale(bpm, s));
        widgets::card(&mut sheet, &Record::new(Kind::HeartRate, Label::HeartRate, standing), s.state);
        return sheet.done();
    }
    sheet.marked(Icon::Heart, SMALL, HEAD, paint, |l| locale.message(l, Msg::RecordHeartRate));
    sheet.band(sheet.free(), BAND, paint.reversed());
    if let Some(state) = s.state {
        sheet.fitted(&[TITLE, NEAR, SMALL], 129, paint.reversed(), |l| locale.message(l, state));
    }
    if let Some(hint) = s.hint {
        sheet.fitted(&[NEAR, SMALL], HINT, paint, |l| locale.message(l, hint));
    }
    sheet.done()
}

/// The number after a sensor's name, which tells it from another of its make.
fn number(label: &str) -> Option<&str> {
    label.rsplit_once(' ').map(|(_, id)| id).filter(|id| id.contains(|c: char| c.is_ascii_digit()))
}

/// A label over two lines where it is long or has a [`number`]: at its last space that leaves
/// the first line room, or without one in halves.
fn parted(label: &str) -> (&str, &str) {
    /// A label no longer than this has room on one line, and a name of [`FIRST`] on the first of
    /// two, unless its letters are the widest.
    const WHOLE: usize = 12;
    const FIRST: usize = 14;
    if label.len() <= WHOLE && number(label).is_none() {
        return (label, "");
    }
    let spaces = || label.rmatch_indices(' ').map(|(at, _)| at);
    match spaces().find(|&at| at <= FIRST).or(spaces().next()) {
        Some(at) => (&label[..at], &label[at + 1..]),
        None => label.split_at_checked(label.len().div_ceil(2)).unwrap_or((label, "")),
    }
}

/// The sensors heard, or that none is; or the chosen one's page in their place.
#[must_use]
pub fn compose_picker(p: &Picker, look: Look) -> (Glass, Short) {
    let locale = look.locale;
    let title = match p.target {
        Target::HeartRate => Msg::ListStrap,
        Target::Rower => Msg::ListRower,
    };
    if let Some(page) = &p.page {
        let rows: &[ChosenRow] = if page.try_again { &[ChosenRow::TryAgain, ChosenRow::Forget] } else { &[ChosenRow::Forget] };
        let other = |at: usize| rows.get(at).map(|_| at);
        return choose(&Choosing {
            place: Place::Utilities,
            does: Some(Icon::Accept),
            count: None,
            around: (page.selected.checked_sub(1).and_then(other), other(page.selected + 1)),
            chosen: page.selected,
            head: &|l| locale.message(l, title),
            name: &|l, at| locale.message(l, if rows.get(at) == Some(&ChosenRow::TryAgain) { Msg::PickerTryAgain } else { Msg::PickerForget }),
            // Why Select did nothing, or what tells it from another of its make.
            value: &|l| {
                if p.held {
                    return locale.message(l, Msg::PickerHeld).map(|()| true);
                }
                let label = page.label.as_str();
                let sheet = Sheet::new(look);
                let says = match (number(label), parted(label)) {
                    (Some(number), _) => number,
                    _ if sheet.fits(SMALL, VALUE, sheet.edge(), |l| l.push_verbatim(label)) => label,
                    // An address: its end is what its maker did not choose.
                    (None, (_, end)) if label.contains(':') => end,
                    (None, (name, _)) if label.contains(' ') => name,
                    _ => label,
                };
                l.push_verbatim(says).map(|()| true)
            },
        }, look)
        .done();
    }
    let row = |at: usize| p.rows.get(at).copied().flatten();
    let looking = p.scan == PickerScan::Looking;
    if p.rows.iter().all(Option::is_none) {
        let (state, hint) = match p.scan {
            PickerScan::Looking => (Msg::PickerLooking, Msg::PickerWearIt),
            PickerScan::Done => (Msg::PickerNoneFound, Msg::PickerLookAgain),
            PickerScan::Off => (Msg::SensorRadioOff, Msg::PickerLookAgain),
            PickerScan::Refused => (Msg::PickerRefused, Msg::PickerRefusedWhy),
        };
        return choose(&Choosing {
            place: Place::Utilities,
            does: (!looking).then_some(Icon::Next),
            count: None,
            around: (None, None),
            chosen: 0,
            head: &|l| locale.message(l, title),
            name: &|l, _| locale.message(l, state),
            value: &|l| locale.message(l, hint).map(|()| true),
        }, look)
        .done();
    }
    let near = |by: isize| p.selected.checked_add_signed(by).filter(|&at| row(at).is_some());
    choose(&Choosing {
        place: Place::Utilities,
        does: Some(match p.scan {
            PickerScan::Off => Icon::Next,
            _ if matches!(row(p.selected), Some(PickerRow::Sensor { chosen: true, .. })) => Icon::Open,
            _ => Icon::Accept,
        }),
        count: None,
        around: (near(-1), near(1)),
        chosen: p.selected,
        head: &|l| {
            locale.message(l, match row(p.selected) {
                _ if looking => Msg::PickerLooking,
                Some(PickerRow::Sensor { chosen: true, .. }) => Msg::ListChosen,
                _ => title,
            })
        },
        name: &|l, at| match row(at) {
            Some(PickerRow::Sensor { label, .. }) if at == p.selected => l.push_verbatim(parted(label.as_str()).0),
            Some(PickerRow::Sensor { label, .. }) => l.push_verbatim(label.as_str()),
            None => Ok(()),
        },
        value: &|l| match row(p.selected) {
            Some(_) if p.held => locale.message(l, Msg::PickerHeld).map(|()| true),
            Some(_) if p.scan == PickerScan::Off => locale.message(l, Msg::PickerLookAgain).map(|()| true),
            Some(PickerRow::Sensor { label, .. }) => {
                let id = parted(label.as_str()).1;
                l.push_verbatim(id).map(|()| !id.is_empty())
            }
            None => Ok(false),
        },
    }, look)
    .done()
}
