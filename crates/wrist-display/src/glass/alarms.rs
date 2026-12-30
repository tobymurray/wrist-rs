//! The alarms: the glance at the next, the list, what one offers, and one being set.

use wrist_logic::alarm_editor::{Choice, Draft, Field, Rows, Shown, View};
use wrist_logic::record::{Kind, Label, Record, Standing, State};
use wrist_logic::time::alarms::{Alarm, Days, Summary};

use crate::glass::icons::Icon;
use crate::glass::lists::{around, choose, Choosing};
use crate::glass::pages::Short;
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet};
use crate::glass::text::{Glass, Line, Overflow};
use crate::glass::widgets;
use crate::l10n::{Clock, Locale, Msg, Sink};

/// The hour, the minute, the days.
const STEPS: usize = 3;

const fn days_name(days: Days) -> Msg {
    match days {
        Days::ONCE => Msg::AlarmsOnce,
        Days::EVERY_DAY => Msg::AlarmsEveryDay,
        Days::WEEKDAYS => Msg::AlarmsWeekdays,
        Days::WEEKENDS => Msg::AlarmsWeekends,
        _ => Msg::AlarmsChosenDays,
    }
}

const fn rings_in(minutes: u32) -> Msg {
    match (minutes / 60, minutes % 60) {
        (0, m) => Msg::AlarmsInMinutes { m },
        (h, m) if h < 24 => Msg::AlarmsInHours { h, m },
        (h, _) => Msg::AlarmsInDays { d: h / 24, h: h % 24 },
    }
}

/// The next to ring and its days, or that there is none, `at` its place among the glances.
#[must_use]
pub fn compose_alarms(alarms: Summary, at: Option<(usize, usize)>, look: Look) -> (Glass, Short) {
    let mut sheet = Sheet::new(look);
    let (standing, detail) = match alarms {
        Summary::Next(alarm) => (Standing::Fresh(State::At(alarm.at)), days_name(alarm.days)),
        Summary::NoneSet => (Standing::Gone, Msg::RecordNoAlarm),
        Summary::NoneDue => (Standing::Gone, Msg::ListNoneDue),
    };
    sheet.strip(Place::Glances, Some(Icon::Open), at, None);
    widgets::card(&mut sheet, &Record::new(Kind::Alarm, Label::NextAlarm, standing), Some(detail));
    sheet.done()
}

/// Setting the alarms: the list, an alarm's choices, or its hour, its minute and its days in turn.
#[must_use]
pub fn compose_alarm_editor(view: &View, look: Look) -> (Glass, Short) {
    match *view {
        View::List(rows, minutes) => list(&rows, minutes, look),
        View::Chosen(alarm, chosen) => choices(alarm, chosen, look),
        View::Setting(draft) => setting(draft, look),
    }
}

/// An alarm's time and its days, or that it is off.
fn push_alarm(l: &mut Line, locale: &Locale, alarm: Alarm) -> Result<(), Overflow> {
    locale.time(l, Clock::at(alarm.at))?;
    l.push_verbatim(" ")?;
    locale.message(l, if alarm.on { days_name(alarm.days) } else { Msg::AlarmsOff })
}

fn list(rows: &Rows, minutes: Option<u32>, look: Look) -> (Glass, Short) {
    let locale = look.locale;
    let shown = [rows.before, Some(rows.marked), rows.after];
    let beside = |at: usize| shown[at].map(|_| at);
    choose(&Choosing {
        place: Place::Utilities,
        does: Some(Icon::Open),
        count: None,
        around: (beside(0), beside(2)),
        chosen: 1,
        head: &|l| locale.message(l, Msg::ListAlarms),
        name: &|l, at| match shown[at] {
            Some(Shown::Alarm(alarm)) => push_alarm(l, locale, alarm),
            _ => locale.message(l, Msg::AlarmsNew),
        },
        value: &|l| minutes.map_or(Ok(false), |m| locale.message(l, rings_in(m)).map(|()| true)),
    }, look)
    .done()
}

fn choices(alarm: Alarm, chosen: Choice, look: Look) -> (Glass, Short) {
    let locale = look.locale;
    let marked = Choice::ALL.iter().position(|&c| c == chosen).unwrap_or(0);
    choose(&Choosing {
        place: Place::Utilities,
        does: Some(if chosen == Choice::Edit { Icon::Open } else { Icon::Accept }),
        count: Some((marked, Choice::ALL.len())),
        around: around(marked, Choice::ALL.len()),
        chosen: marked,
        head: &|l| locale.message(l, Msg::ListAlarm),
        name: &|l, at| locale.message(l, match Choice::ALL.get(at) {
            Some(Choice::Turn) if alarm.on => Msg::AlarmsTurnOff,
            Some(Choice::Turn) => Msg::AlarmsTurnOn,
            Some(Choice::Edit) => Msg::AlarmsEdit,
            _ => Msg::AlarmsDelete,
        }),
        value: &|l| push_alarm(l, locale, alarm).map(|()| true),
    }, look)
    .done()
}

/// The hour or the minute large on the band, over it the alarm as it stands; then its days, a list
/// of what they can be.
fn setting(draft: Draft, look: Look) -> (Glass, Short) {
    let (locale, at) = (look.locale, Clock::at(draft.at));
    let (part, caption, step) = match draft.field {
        Field::Hour => (at.h, Msg::AlarmsHour, 0),
        Field::Minute => (at.m, Msg::AlarmsMinute, 1),
        Field::Days => return days(draft, at, look),
    };
    let mut sheet = Sheet::new(look);
    sheet.strip(Place::Utilities, Some(Icon::Next), Some((step, STEPS)), None);
    let alarm = |l: &mut Line| {
        locale.time(l, at)?;
        l.push_verbatim(" ")?;
        locale.message(l, days_name(draft.days))
    };
    sheet.figure(alarm, |l| l.two_digits(part), caption);
    sheet.done()
}

fn days(draft: Draft, at: Clock, look: Look) -> (Glass, Short) {
    let locale = look.locale;
    // Days chosen on the console alone are none of these: they stand by themselves.
    let marked = Days::CHOICES.iter().position(|&(days, _)| days == draft.days);
    choose(&Choosing {
        place: Place::Utilities,
        does: Some(Icon::Accept),
        // Large, the days either side take its place.
        count: (!look.large || marked.is_none()).then_some((STEPS - 1, STEPS)),
        around: marked.map_or((None, None), |at| around(at, Days::CHOICES.len())),
        chosen: marked.unwrap_or(Days::CHOICES.len()),
        head: &|l| locale.message(l, Msg::AlarmsDays),
        name: &|l, at| locale.message(l, days_name(Days::CHOICES.get(at).map_or(draft.days, |&(days, _)| days))),
        value: &|l| locale.time(l, at).map(|()| true),
    }, look)
    .done()
}
