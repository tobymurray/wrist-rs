//! Every list, drawn alike: the heading, the row chosen on a band with
//! what it is set to, and the rows either side; and the editor of one setting, its heading and band
//! where a list has them.

use wrist_ble::policy::status::PhoneStatus;
use wrist_logic::app::ScreenId;
use wrist_logic::pages::{Item, Kind, Nav, Page, Selects, Target};
use wrist_logic::screens::Arrange;
use wrist_logic::time::alarms::Summary;
use wrist_logic::tuning::{Colours, Ground, Mode, Scope, Setting, TextSize, Tuning, Worn};
use wrist_logic::wear::WearOrientation;
use wrist_logic::workout::{HEART, LAP, LAPS, OVERVIEW, ROUTE, RUN, WHOLE};

use crate::glass::face::compose_choosing;
use crate::glass::icons::Icon;
use crate::glass::pages::{Short, Status};
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet, NEAR, SMALL, TITLE};
use crate::glass::text::{Glass, Line, Overflow};
use crate::l10n::{Clock, Locale, Msg};

/// The band of the row chosen, in the middle of the glass.
pub(super) const BAND: core::ops::Range<i32> = 84..156;
/// The same for large text, which has the glass to itself, and its lines.
const WIDE_BAND: core::ops::Range<i32> = 70..170;
const WIDE_NAME: i32 = 114;
const WIDE_VALUE: i32 = 151;
/// The heading's ground, at the top of the glass.
const CAP: core::ops::Range<i32> = 0..46;
/// The baselines, one for each line whatever its letters, so that nothing jumps as the rows go by.
const HEADING: i32 = 37;
pub(super) const BEFORE: i32 = 71;
pub(super) const AFTER: i32 = 186;
/// The row chosen, alone in its band or with something under it, and that.
const ALONE: i32 = 130;
pub(super) const NAME: i32 = 116;
pub(super) const VALUE: i32 = 143;
/// Under an editor's band.
const BATTERY: i32 = 178;
const COST: i32 = 201;

/// What the rows say things are set to.
#[derive(Clone, Copy, Debug)]
pub struct Values {
    pub alarms: Summary,
    /// The phone's link, the radio's state folded in, as the Bluetooth page has it.
    pub phone: PhoneStatus,
    /// A heart strap was chosen.
    pub strap: bool,
    pub wear: WearOrientation,
    pub tuning: Tuning,
    /// The watch has the GPS receiver.
    pub gps: bool,
}

pub(super) const fn sport(kind: Kind) -> Msg {
    match kind {
        Kind::Cardio => Msg::SportCardio,
        Kind::Running => Msg::SportRunning,
        Kind::Squash => Msg::SportSquash,
        Kind::Volleyball => Msg::SportVolleyball,
        Kind::Rowing => Msg::SportRowing,
    }
}

const fn setting(s: Setting) -> Msg {
    match s {
        Setting::Route => Msg::ListGps,
        Setting::Movement => Msg::TuningMovement,
        Setting::Band => Msg::TuningBand,
        Setting::Horizon => Msg::TuningHorizon,
        Setting::Signal => Msg::TuningSignal,
        Setting::MaxHeart => Msg::TuningMaxHeart,
        Setting::Face => Msg::LookFace,
        Setting::Ground => Msg::LookGround,
        Setting::Colours => Msg::LookColours,
        Setting::Text => Msg::LookText,
    }
}

fn choice(s: Setting, at: u8) -> Msg {
    let value = s.definition().choice(at).value;
    match s {
        Setting::Route => if value == 0 { Msg::RecordOff } else { Msg::RecordOn },
        Setting::Movement => match wrist_logic::tuning::Movement::of(value) {
            wrist_logic::tuning::Movement::OnFoot => Msg::TuningOnFoot,
            wrist_logic::tuning::Movement::Faster => Msg::TuningFaster,
        },
        Setting::Band => match wrist_logic::gnss::Band::from_u8(value) {
            wrist_logic::gnss::Band::Dual => Msg::TuningBandDual,
            wrist_logic::gnss::Band::L1 => Msg::TuningBandL1,
        },
        Setting::Horizon => Msg::TuningDegrees { n: value.into() },
        Setting::Signal => Msg::TuningDecibels { n: value.into() },
        Setting::MaxHeart => Msg::RecordInBpm { n: value.into() },
        Setting::Face => face(Worn::of(value)),
        Setting::Ground => match Ground::of(value) {
            Ground::Dark => Msg::LookDark,
            Ground::White => Msg::LookWhite,
        },
        Setting::Colours => match Colours::of(value) {
            Colours::Coral => Msg::LookCoral,
            Colours::Distinct => Msg::LookDistinct,
        },
        Setting::Text => match TextSize::of(value) {
            TextSize::Normal => Msg::LookNormal,
            TextSize::Large => Msg::LookLarge,
        },
    }
}

pub(super) const fn face(worn: Worn) -> Msg {
    match worn {
        Worn::Rail => Msg::LookRail,
        Worn::Horizon => Msg::LookHorizon,
        Worn::Swiss => Msg::LookSwiss,
    }
}

const fn mode(m: Mode) -> Msg {
    match m {
        Mode::Off => Msg::RecordOff,
        Mode::OnFoot => Msg::TuningOnFoot,
        Mode::Faster => Msg::TuningFaster,
        Mode::Custom => Msg::TuningCustom,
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
        Page::SetUp(_) => Msg::ListGps,
        Page::Advanced(_) => Msg::ListAdvanced,
        Page::Edit(_, s) => setting(s),
        Page::Display => Msg::ListDisplay,
        Page::Screens(_) => Msg::ListScreens,
        Page::Screen(_, id) => screen(id),
        // The last three are neither a row nor a list.
        Page::SportPicker | Page::Face | Page::Battery | Page::Workout => Msg::ListStart,
    }
}

const fn screen(id: ScreenId) -> Msg {
    match id {
        OVERVIEW => Msg::ScreenOverview,
        LAP => Msg::ScreenLap,
        LAPS => Msg::ScreenLaps,
        RUN => Msg::ScreenPace,
        HEART => Msg::RecordHeartRate,
        WHOLE => Msg::ScreenDistance,
        ROUTE => Msg::ScreenRoute,
        _ => Msg::ScreenClock,
    }
}

const fn arrange(how: Arrange) -> Msg {
    match how {
        Arrange::Show => Msg::ScreenShow,
        Arrange::Hide => Msg::ScreenHide,
        Arrange::Earlier => Msg::ScreenEarlier,
        Arrange::Later => Msg::ScreenLater,
    }
}

fn name(row: Item) -> Msg {
    match row {
        Item::Open(p) => page(p),
        Item::Sport(kind) => sport(kind),
        Item::Mode(_) => Msg::ListGps,
        Item::Setting(_, s) => setting(s),
        Item::UseDefault(_) | Item::OwnScreens(_) => Msg::ListUseDefault,
        Item::Choice(_, s, at) => choice(s, at),
        Item::Screen(_, id) => screen(id),
        Item::Arrange(_, _, how) => arrange(how),
        // The Bluetooth page words its own.
        Item::Radio | Item::Pairing => Msg::ListBluetooth,
    }
}

/// The wrist, or the way up.
pub(super) const fn worn(wear: WearOrientation) -> Msg {
    match wear {
        WearOrientation::LeftWrist => Msg::SystemWearLeft,
        WearOrientation::RightWristMirrored => Msg::SystemWearRight,
        WearOrientation::Inverted180 => Msg::SystemWearInverted,
    }
}

/// What `row` is set to, or does, if there is something to say of it.
fn value(l: &mut Line, locale: &Locale, row: Item, v: &Values) -> Result<bool, Overflow> {
    let msg = match row {
        Item::Open(Page::AlarmEditor) => match v.alarms {
            Summary::Next(alarm) => return locale.time(l, Clock::at(alarm.at)).map(|()| true),
            Summary::NoneSet => Msg::RecordNoAlarm,
            Summary::NoneDue => Msg::ListNoneDue,
        },
        Item::Open(Page::Bluetooth) => match v.phone {
            PhoneStatus::Off => Msg::RecordOff,
            PhoneStatus::Fault { .. } => Msg::BluetoothFailed,
            _ => Msg::RecordOn,
        },
        Item::Open(Page::Picker(Target::HeartRate)) => if v.strap { Msg::ListChosen } else { Msg::ListNoneChosen },
        Item::Open(Page::System) => worn(v.wear),
        Item::Open(Page::SetUp(scope)) | Item::Mode(scope) => mode(v.tuning.mode(scope)),
        Item::Sport(kind) if v.gps && Scope::Sport(kind).takes(Setting::Route) => {
            locale.message(l, Msg::ListGps)?;
            l.push_verbatim(" ")?;
            mode(v.tuning.mode(Scope::Sport(kind)))
        }
        Item::Setting(scope, s) => choice(s, v.tuning.choice(scope, s)),
        Item::UseDefault(Scope::Every) | Item::OwnScreens(_) => Msg::ListAsSupplied,
        Item::UseDefault(Scope::Sport(kind)) if kind.wants_gps() => Msg::TuningTheDefault,
        Item::UseDefault(Scope::Sport(_)) => Msg::ListAsEverySport,
        Item::Screen(kind, id) | Item::Arrange(kind, id, _) => match v.tuning.screens().place(kind, id) {
            Some(at) => {
                let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
                Msg::ScreenPlace { n: count(at + 1), of: count(v.tuning.screens().shown(kind).len()) }
            }
            None => Msg::ScreenHidden,
        },
        Item::Open(Page::Display) => choice(Setting::Face, v.tuning.choice(Scope::Every, Setting::Face)),
        Item::Open(_) | Item::Sport(_) | Item::Choice(..) | Item::Radio | Item::Pairing => return Ok(false),
    };
    locale.message(l, msg).map(|()| true)
}

const fn place(page: Page) -> Place {
    match page {
        Page::SportPicker | Page::SetUp(Scope::Sport(_)) | Page::Advanced(Scope::Sport(_)) | Page::Edit(Scope::Sport(_), _) | Page::Screens(_) | Page::Screen(..) => Place::Start,
        _ => Place::Utilities,
    }
}

/// A list with one of its rows chosen, whatever its rows are.
pub(super) struct Choosing<'a> {
    pub place: Place,
    /// What Select does with the row.
    pub does: Option<Icon>,
    /// The row chosen among how many.
    pub count: Option<(usize, usize)>,
    /// The rows before the one chosen and after it.
    pub around: (Option<usize>, Option<usize>),
    pub chosen: usize,
    pub head: &'a dyn Fn(&mut Line) -> Result<(), Overflow>,
    pub name: &'a dyn Fn(&mut Line, usize) -> Result<(), Overflow>,
    /// What the row chosen is set to, or does; `false` with nothing to say.
    pub value: &'a dyn Fn(&mut Line) -> Result<bool, Overflow>,
}

/// `c` laid out, for more to go under its rows.
pub(super) fn choose<'a>(c: &Choosing, look: Look<'a>) -> Sheet<'a> {
    let mut sheet = Sheet::new(look);
    let base = sheet.base();
    sheet.strip(c.place, c.does, c.count, None);
    // Large, the one chosen has the glass where the strip counts the rest.
    let alone = look.large && (c.count.is_some() || c.around == (None, None));
    let (band, on, under) = if alone { (WIDE_BAND, WIDE_NAME, WIDE_VALUE) } else { (BAND, NAME, VALUE) };
    sheet.band(sheet.free(), band, base.reversed());
    heading(&mut sheet, c.place, c.head);
    let mut said = Line::new();
    let has = (c.value)(&mut said);
    sheet.fitted(&[TITLE, NEAR, SMALL], if has == Ok(false) { ALONE } else { on }, base.reversed(), |l| (c.name)(l, c.chosen));
    if has != Ok(false) {
        sheet.fitted(&[SMALL], under, base.reversed(), |l| {
            *l = said;
            has.map(|_| ())
        });
    }
    let (before, after) = c.around;
    for (at, baseline) in [(before, BEFORE), (after, AFTER)] {
        if let Some(at) = at.filter(|_| !alone) {
            sheet.fitted(&[NEAR, SMALL], baseline, base, |l| (c.name)(l, at));
        }
    }
    sheet
}

/// The heading `f` pushes, on a cap that is one with the strip so that it is not taken for a row.
pub(super) fn heading(sheet: &mut Sheet, place: Place, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
    let paint = sheet.look.scheme.place(place);
    sheet.band(sheet.free(), CAP, paint);
    sheet.headed(SMALL, HEADING, paint, f);
}

/// The rows either side of the one at `marked` of `n`, wrapping, but never one row on both sides.
pub(super) fn around(marked: usize, n: usize) -> (Option<usize>, Option<usize>) {
    ((n > 2 || marked == 1).then(|| (marked + n - 1) % n), (n > 2 || (n == 2 && marked == 0)).then(|| (marked + 1) % n))
}

/// What the row that opened `up` is called, or whose settings these are.
const fn title(up: Page) -> Msg {
    match up {
        Page::SetUp(Scope::Sport(kind)) => sport(kind),
        Page::SetUp(Scope::Every) => Msg::SportEvery,
        _ => page(up),
    }
}

/// The page `nav` has up, whose rows are the pages' own: a list, or a setting's choices with the
/// one marked as it would be, worn while it is ([`Nav::trying`]).
#[must_use]
pub fn compose_rows(nav: &Nav, values: &Values, status: &Status, look: Look) -> (Glass, Short) {
    let Some((rows, at)) = nav.rows() else { return Sheet::new(look).done() };
    let tried = nav.trying(values.tuning);
    let look = Look { under: look.under, ..Look::of(&tried, look.side, look.locale) };
    match nav.page() {
        Page::Edit(_, Setting::Face) => compose_choosing(tried.face(), status, look),
        Page::Edit(scope, setting) => compose_edit(scope, setting, at, &values.tuning, look),
        up => compose_list(up, &rows, at, values, look),
    }
}

/// `rows` of the list `up` with the one at `marked` chosen.
#[must_use]
pub fn compose_list(up: Page, rows: &[Item], marked: usize, values: &Values, look: Look) -> (Glass, Short) {
    let Some(&row) = rows.get(marked) else { return Sheet::new(look).done() };
    let locale = look.locale;
    let does = match row.selects(&values.tuning) {
        Selects::Opens(_) => Icon::Open,
        Selects::Steps(_) => Icon::Next,
        Selects::Takes(_) | Selects::Radio | Selects::Pairing => Icon::Accept,
    };
    choose(&Choosing {
        place: place(up),
        does: Some(does),
        count: Some((marked, rows.len())),
        around: around(marked, rows.len()),
        chosen: marked,
        head: &|l| locale.message(l, title(up)),
        name: &|l, at| rows.get(at).map_or(Ok(()), |&row| locale.message(l, name(row))),
        value: &|l| value(l, locale, row, values),
    }, look)
    .done()
}

/// Choosing `s` for `scope`, on its choice `on`: its default under it, and what it costs
/// the battery.
#[must_use]
pub fn compose_edit(scope: Scope, s: Setting, on: usize, tuning: &Tuning, look: Look) -> (Glass, Short) {
    let up = Page::Edit(scope, s);
    let draft = u8::try_from(on).unwrap_or(0);
    let (d, locale, default) = (s.definition(), look.locale, tuning.default_of(scope, s));
    let mut sheet = choose(&Choosing {
        place: place(up),
        does: Some(Icon::Accept),
        count: Some((on, d.choices.len())),
        around: (None, None),
        chosen: on,
        head: &|l| locale.message(l, title(up)),
        name: &|l, _| locale.message(l, choice(s, draft)),
        value: &|l| {
            if draft == default {
                return locale.message(l, Msg::TuningTheDefault).map(|()| true);
            }
            locale.message(l, Msg::TuningDefault)?;
            l.push_verbatim(" ")?;
            locale.message(l, choice(s, default)).map(|()| true)
        },
    }, look);
    let cost = d.choice(draft).cost_ua;
    // Large text has room for one line, and "not measured" alone would not say of what.
    if d.free() || look.large && cost.is_none() {
        return sheet.done();
    }
    let how = (sheet.edge(), sheet.base());
    if !look.large {
        sheet.line(SMALL, BATTERY, how, |l| locale.message(l, Msg::TuningBattery));
    }
    sheet.line(SMALL, COST, how, |l| match cost {
        Some(ua) => locale.message(l, Msg::TuningCost { ua }),
        None => locale.message(l, Msg::TuningNotMeasured),
    });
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
