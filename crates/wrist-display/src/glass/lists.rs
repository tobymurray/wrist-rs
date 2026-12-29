//! The list of sports: the heading, the row chosen on a band, and the rows either side.

use wrist_logic::pages::Kind;

use crate::glass::icons::Icon;
use crate::glass::pages::Short;
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet, NEAR, SMALL, TITLE};
use crate::glass::text::Glass;
use crate::l10n::Msg;

/// The band of the row chosen, in the middle of the glass.
const BAND: core::ops::Range<i32> = 84..156;
/// The heading's ground, at the top of the glass.
const CAP: core::ops::Range<i32> = 0..46;
/// The baselines, one for each line whatever its letters, so that nothing jumps as the rows go by.
const HEADING: i32 = 37;
const BEFORE: i32 = 71;
const AFTER: i32 = 186;
/// The row chosen, in its band.
const ALONE: i32 = 130;

const fn sport(kind: Kind) -> Msg {
    match kind {
        Kind::Cardio => Msg::SportCardio,
        Kind::Squash => Msg::SportSquash,
        Kind::Volleyball => Msg::SportVolleyball,
        Kind::Rowing => Msg::SportRowing,
    }
}

/// The heading, on a cap that is one with the strip so that it is not taken for a row.
fn heading(sheet: &mut Sheet) {
    let (paint, locale) = (sheet.look.scheme.place(Place::Start), sheet.look.locale);
    sheet.band(sheet.free(), CAP, paint);
    sheet.line(SMALL, HEADING, (sheet.edge(), paint), |l| locale.message(l, Msg::ListStart));
}

/// The sports with `chosen` chosen, between the ones before and after it, wrapping.
#[must_use]
pub fn compose_sports(chosen: Kind, look: Look) -> (Glass, Short) {
    const _: () = assert!(Kind::ALL.len() > 2, "a neighbour would repeat a sport");
    let mut sheet = Sheet::new(look);
    let (locale, base) = (look.locale, sheet.base());
    let at = Kind::ALL.iter().position(|&kind| kind == chosen).unwrap_or(0);
    sheet.strip(Place::Start, Some(Icon::Open), Some((at, Kind::ALL.len())), None);
    sheet.band(sheet.free(), BAND, base.reversed());
    heading(&mut sheet);
    sheet.fitted(&[TITLE, NEAR, SMALL], ALONE, base.reversed(), |l| locale.message(l, sport(chosen)));
    for (row, baseline) in [(chosen.previous(), BEFORE), (chosen.next(), AFTER)] {
        sheet.fitted(&[NEAR, SMALL], baseline, base, |l| locale.message(l, sport(row)));
    }
    sheet.done()
}
