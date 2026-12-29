//! The lists of pages and of sports, drawn alike: the heading, the row chosen on a band with what it is
//! set to, and the rows either side.

use wrist_logic::pages::{Item, Kind, Page, Target};
use wrist_logic::time::alarms::Summary;
use wrist_logic::wear::WearOrientation;

use crate::glass::icons::Icon;
use crate::glass::pages::Short;
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet, NEAR, SMALL, TITLE};
use crate::glass::text::{Glass, Line, Overflow};
use crate::l10n::{Clock, Locale, Msg};

/// The band of the row chosen, in the middle of the glass.
const BAND: core::ops::Range<i32> = 84..156;
/// The heading's ground, at the top of the glass.
const CAP: core::ops::Range<i32> = 0..46;
/// The baselines, one for each line whatever its letters, so that nothing jumps as the rows go by.
const HEADING: i32 = 37;
const BEFORE: i32 = 71;
const AFTER: i32 = 186;
/// The row chosen, alone in its band or with something under it, and that.
const ALONE: i32 = 130;
const NAME: i32 = 116;
const VALUE: i32 = 143;

/// What the rows say things are set to.
#[derive(Clone, Copy, Debug)]
pub struct Values {
    pub alarms: Summary,
    /// The radio is on, and working.
    pub radio: bool,
    /// A heart strap was chosen.
    pub strap: bool,
    pub wear: WearOrientation,
}

const fn sport(kind: Kind) -> Msg {
    match kind {
        Kind::Cardio => Msg::SportCardio,
        Kind::Squash => Msg::SportSquash,
        Kind::Volleyball => Msg::SportVolleyball,
        Kind::Rowing => Msg::SportRowing,
    }
}

/// What a list calls `p`, as a row and as the heading over its own.
const fn page(p: Page) -> Msg {
    match p {
        Page::Utilities => Msg::ListUtilities,
        Page::Settings => Msg::ListSettings,
        Page::Bluetooth => Msg::ListBluetooth,
        Page::Picker(Target::HeartRate) | Page::Sensor => Msg::ListStrap,
        Page::Picker(Target::Rower) => Msg::ListRower,
        Page::System => Msg::ListWear,
        Page::About => Msg::ListAbout,
        Page::Alarms | Page::AlarmEditor => Msg::ListAlarms,
        // The last three are neither a row nor a list.
        Page::SportPicker | Page::Face | Page::Battery | Page::Workout => Msg::ListStart,
    }
}

const fn name(row: Item) -> Msg {
    match row {
        Item::Open(p) => page(p),
        Item::Sport(kind) => sport(kind),
    }
}

/// What `row` is set to, if there is something to say of it.
fn value(l: &mut Line, locale: &Locale, row: Item, v: Values) -> Result<bool, Overflow> {
    let msg = match row {
        Item::Open(Page::AlarmEditor) => match v.alarms {
            Summary::Next(alarm) => return locale.time(l, Clock::at(alarm.at)).map(|()| true),
            Summary::NoneSet => Msg::RecordNoAlarm,
            Summary::NoneDue => Msg::ListNoneDue,
        },
        Item::Open(Page::Bluetooth) => if v.radio { Msg::RecordOn } else { Msg::RecordOff },
        Item::Open(Page::Picker(Target::HeartRate)) => if v.strap { Msg::ListChosen } else { Msg::ListNoneChosen },
        Item::Open(Page::System) => match v.wear {
            WearOrientation::LeftWrist => Msg::SystemWearLeft,
            WearOrientation::RightWristMirrored => Msg::SystemWearRight,
            WearOrientation::Inverted180 => Msg::SystemWearInverted,
        },
        Item::Open(_) | Item::Sport(_) => return Ok(false),
    };
    locale.message(l, msg).map(|()| true)
}

const fn place(page: Page) -> Place {
    match page {
        Page::SportPicker => Place::Start,
        _ => Place::Utilities,
    }
}

/// The heading, on a cap that is one with the strip so that it is not taken for a row.
fn heading(sheet: &mut Sheet, up: Page) {
    let (paint, locale) = (sheet.look.scheme.place(place(up)), sheet.look.locale);
    sheet.band(sheet.free(), CAP, paint);
    sheet.headed(SMALL, HEADING, paint, |l| locale.message(l, page(up)));
}

/// The rows either side of the one at `marked` of `n`, wrapping, but never one row on both sides.
fn around(marked: usize, n: usize) -> (Option<usize>, Option<usize>) {
    ((n > 2 || marked == 1).then(|| (marked + n - 1) % n), (n > 2 || (n == 2 && marked == 0)).then(|| (marked + 1) % n))
}

/// `rows` of the list `up` with the one at `marked` chosen.
#[must_use]
pub fn compose_list(up: Page, rows: &[Item], marked: usize, values: &Values, look: Look) -> (Glass, Short) {
    let mut sheet = Sheet::new(look);
    let Some(&row) = rows.get(marked) else { return sheet.done() };
    let (locale, base) = (look.locale, sheet.base());
    sheet.strip(place(up), Some(Icon::Open), Some((marked, rows.len())), None);
    sheet.band(sheet.free(), BAND, base.reversed());
    heading(&mut sheet, up);
    let mut said = Line::new();
    let has = value(&mut said, locale, row, *values);
    sheet.fitted(&[TITLE, NEAR, SMALL], if has == Ok(false) { ALONE } else { NAME }, base.reversed(), |l| locale.message(l, name(row)));
    if has != Ok(false) {
        sheet.line(SMALL, VALUE, (sheet.edge(), base.reversed()), |l| {
            *l = said;
            has.map(|_| ())
        });
    }
    let (before, after) = around(marked, rows.len());
    for (at, baseline) in [(before, BEFORE), (after, AFTER)] {
        if let Some(at) = at {
            sheet.fitted(&[NEAR, SMALL], baseline, base, |l| locale.message(l, name(rows[at])));
        }
    }
    sheet.done()
}

#[cfg(test)]
mod tests {
    use super::around;

    #[test]
    fn a_row_is_on_one_side_of_the_one_marked() {
        assert_eq!(around(0, 1), (None, None));
        assert_eq!([0, 1].map(|at| around(at, 2)), [(None, Some(1)), (Some(0), None)]);
        assert_eq!([0, 1, 2].map(|at| around(at, 3)), [(Some(2), Some(1)), (Some(0), Some(2)), (Some(1), Some(0))]);
    }
}
