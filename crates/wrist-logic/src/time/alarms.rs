//! The alarms, at most one for each minute of the day, and [`Alarms::check`], which decides at
//! each check whether one rings.

use crate::pages::{LogicalButton, Press};
use crate::time::{civil_of_seconds, seconds_of, Civil};

/// Minutes in the calendar's day.
pub const DAY: u16 = 1440;
/// How far behind its minute a check may find an alarm and still ring it, as after a restart
/// across it.
pub const GRACE: u32 = 5;
/// The longest forward change of zone over an alarm's minute that still rings it at the change.
pub const LATE: u32 = 120;
/// The longest stretch a backward change repeats: a calendar further behind the last check was
/// set back.
pub const REPEAT: u32 = 60;

const MINUTES_A_DAY: u32 = DAY as u32;
/// 2000-01-01 00:00:00 in seconds since 1970.
const EPOCH: i64 = 946_684_800;

/// The days of the week an alarm repeats on, Monday in bit 0; none for one that rings once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Days(u8);

impl Days {
    pub const ONCE: Self = Self(0);
    pub const EVERY_DAY: Self = Self(0x7F);
    pub const WEEKDAYS: Self = Self(0x1F);
    pub const WEEKENDS: Self = Self(0x60);
    /// The choices the watch offers, in its order, and each one's word on the console.
    pub const CHOICES: [(Self, &'static str); 4] = [(Self::ONCE, "once"), (Self::EVERY_DAY, "daily"), (Self::WEEKDAYS, "weekdays"), (Self::WEEKENDS, "weekends")];

    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits <= Self::EVERY_DAY.0 { Some(Self(bits)) } else { None }
    }

    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Its word among [`Days::CHOICES`].
    #[must_use]
    pub fn word(self) -> Option<&'static str> {
        Self::CHOICES.into_iter().find(|&(d, _)| d == self).map(|(_, word)| word)
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::CHOICES.into_iter().find(|&(_, w)| w == word).map(|(d, _)| d)
    }

    /// An alarm on these days may ring on `day`, counted from 2000-01-01, a Saturday.
    const fn has(self, day: u32) -> bool {
        self.0 == 0 || self.0 >> ((day + 5) % 7) & 1 != 0
    }
}

/// A minute of the local calendar, counted from 2000.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Minute(u32);

impl Minute {
    const BITS: u32 = 26;
    const MAX: u32 = (1 << Self::BITS) - 1;

    /// `None` before 2000, or past what [`Checked`]'s register holds.
    #[must_use]
    pub fn of(c: Civil) -> Option<Self> {
        let minutes = (seconds_of(c) - EPOCH).div_euclid(60);
        u32::try_from(minutes).ok().filter(|&m| m <= Self::MAX).map(Self)
    }

    /// The minute's start.
    #[must_use]
    pub fn civil(self) -> Civil {
        civil_of_seconds(EPOCH + i64::from(self.0) * 60)
    }

    /// The minute of its day, 0 to 1439.
    #[must_use]
    pub fn of_day(self) -> u16 {
        u16::try_from(self.0 % MINUTES_A_DAY).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Alarm {
    /// The minute of the local day, 0 to 1439.
    pub at: u16,
    pub on: bool,
    pub days: Days,
}

impl Alarm {
    /// On at `hour:minute`; `None` for a time that is not one.
    #[must_use]
    pub fn new(hour: u8, minute: u8, days: Days) -> Option<Self> {
        (hour < 24 && minute < 60).then_some(Self { at: u16::from(hour) * 60 + u16::from(minute), on: true, days })
    }

    #[must_use]
    pub fn hour(self) -> u8 {
        u8::try_from(self.at / 60).unwrap_or(0)
    }

    #[must_use]
    pub fn minute(self) -> u8 {
        u8::try_from(self.at % 60).unwrap_or(0)
    }

    /// Its latest minute at or before `now`.
    fn last(self, now: Minute) -> Option<u32> {
        let today = now.0 / MINUTES_A_DAY;
        (0..=7).filter_map(|back| today.checked_sub(back)).filter(|&day| self.days.has(day)).map(|day| day * MINUTES_A_DAY + u32::from(self.at)).find(|&m| m <= now.0)
    }

    /// The minute a check at `now` finds it due for, with every minute to `to` checked: the latest,
    /// or the only one of an alarm that rings once.
    fn due(self, to: u32, now: Minute) -> Option<u32> {
        if self.days == Days::ONCE { self.next(to).filter(|&m| m <= now.0) } else { self.last(now).filter(|&m| m > to) }
    }

    /// Its first minute after `after`.
    fn next(self, after: u32) -> Option<u32> {
        let today = after / MINUTES_A_DAY;
        (today..=today + 7).filter(|&day| self.days.has(day)).map(|day| day * MINUTES_A_DAY + u32::from(self.at)).find(|&m| m > after)
    }
}

/// How far the calendar has been checked, kept in one backup register: no alarm rings for a
/// minute up to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checked {
    pub to: Minute,
    /// An alarm was found too late to ring, and not yet seen: the face says so until a press.
    pub missed: bool,
}

impl Checked {
    pub const TAG: u32 = 0xA800_0000;
    const TAG_MASK: u32 = 0xF800_0000;
    const MISSED: u32 = 1 << Minute::BITS;

    #[must_use]
    pub const fn encode(self) -> u32 {
        Self::TAG | if self.missed { Self::MISSED } else { 0 } | self.to.0
    }

    /// `None` without the tag.
    #[must_use]
    pub const fn decode(w: u32) -> Option<Self> {
        if w & Self::TAG_MASK != Self::TAG {
            return None;
        }
        Some(Self { to: Minute(w & Minute::MAX), missed: w & Self::MISSED != 0 })
    }

    /// As the calendar is set to `now`: nothing up to `now` rings or is missed.
    #[must_use]
    pub fn settled(kept: Option<Self>, now: Minute) -> Self {
        Self { to: now, missed: kept.is_some_and(|c| c.missed) }
    }

    /// After `press`, with the face up or not: only the face says an alarm was missed, and a held
    /// Back may have only just brought it up.
    #[must_use]
    pub const fn pressed(self, press: Press, on_face: bool) -> Self {
        let brought = press.long && matches!(press.button, LogicalButton::Back);
        Self { missed: self.missed && (!on_face || brought), ..self }
    }

    /// The calendar at `now` was set back, rather than repeating an hour.
    const fn set_back(self, now: Minute) -> bool {
        self.to.0 > now.0 + REPEAT
    }
}

/// What a check found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Nothing,
    Ring,
    Missed,
}

/// Set in a repeated hour, for a minute checked the first time round: it rings there all the same.
const AGAIN: u16 = 1 << 9;
const PRESENT: u16 = 1 << 8;
const ON: u16 = 1 << 7;

/// The alarms in a word ([`Alarms::summary`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Summary {
    NoneSet,
    /// Every one is off or missed, or there is no clock to ring by.
    NoneDue,
    /// The next to ring, however many days away.
    Next(Alarm),
}

/// Every alarm, in the order of the day. Too large to pass about by value, and all zero bytes
/// while empty, so that a static of it takes no flash.
#[derive(Debug)]
pub struct Alarms {
    slots: [u16; DAY as usize],
    /// The [`Checked::to`] that [`AGAIN`] holds against.
    again: u32,
}

const fn pack(a: Alarm) -> u16 {
    PRESENT | if a.on { ON } else { 0 } | a.days.0 as u16
}

fn unpack(at: u16, w: u16) -> Option<Alarm> {
    (w & PRESENT != 0).then_some(Alarm { at, on: w & ON != 0, days: Days((w & 0x7F) as u8) })
}

/// The same alarms, whatever is marked [`AGAIN`].
impl PartialEq for Alarms {
    fn eq(&self, other: &Self) -> bool {
        self.slots.iter().zip(&other.slots).all(|(a, b)| a & !AGAIN == b & !AGAIN)
    }
}

impl Eq for Alarms {}

impl Default for Alarms {
    fn default() -> Self {
        Self::new()
    }
}

impl Alarms {
    #[must_use]
    pub const fn new() -> Self {
        Self { slots: [0; DAY as usize], again: 0 }
    }

    pub fn clear(&mut self) {
        self.slots.fill(0);
    }

    pub fn copy_from(&mut self, other: &Self) {
        self.slots.copy_from_slice(&other.slots);
        self.again = other.again;
    }

    pub fn iter(&self) -> impl Iterator<Item = Alarm> + '_ {
        let mut slots = self.slots.iter();
        // Searches the bare words: built for size, an `Option<Alarm>` for each empty minute is far slower.
        core::iter::from_fn(move || {
            let &w = slots.find(|&&w| w & PRESENT != 0)?;
            unpack(DAY - 1 - u16::try_from(slots.len()).ok()?, w)
        })
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    #[must_use]
    pub fn get(&self, at: u16) -> Option<Alarm> {
        self.slots.get(usize::from(at)).and_then(|&w| unpack(at, w))
    }

    /// Keeps `alarm`, in place of any at its minute; false for a minute outside the day.
    pub fn set(&mut self, alarm: Alarm) -> bool {
        let Some(slot) = self.slots.get_mut(usize::from(alarm.at)) else { return false };
        *slot = pack(alarm);
        true
    }

    /// True when there was one at `at`.
    pub fn remove(&mut self, at: u16) -> bool {
        self.slots.get_mut(usize::from(at)).is_some_and(|w| core::mem::take(w) != 0)
    }

    /// The minute up to which the alarm at `at` has been checked.
    fn checked_to(&self, at: u16, to: u32) -> u32 {
        let again = to == self.again && self.slots.get(usize::from(at)).is_some_and(|w| w & AGAIN != 0);
        if again { to.saturating_sub(REPEAT) } else { to }
    }

    /// The check as the calendar shows `now`, any change of zone due applied first, `jumped` minutes after a forward change of zone
    /// moved it there (0 for any other check): what it found, and how far it has now checked,
    /// which the caller keeps before it rings. One that rings once is turned off as it is found.
    pub fn check(&mut self, kept: Option<Checked>, now: Minute, jumped: u16) -> (Found, Checked) {
        let Some(kept) = kept.filter(|c| !c.set_back(now)) else { return (Found::Nothing, Checked::settled(kept, now)) };
        let jumped = u32::from(jumped);
        let (mut rings, mut missed) = (false, false);
        for at in 0..DAY {
            let Some(alarm) = self.get(at).filter(|a| a.on) else { continue };
            let Some(due) = alarm.due(self.checked_to(at, kept.to.0), now) else { continue };
            let past = now.0 - due;
            // The change left the calendar on minute `now - jumped`, then showed `now`.
            let late = if past < jumped { if jumped <= LATE { 0 } else { past } } else { past - jumped };
            if late < GRACE {
                rings = true;
            } else {
                missed = true;
            }
            self.set(Alarm { on: alarm.days != Days::ONCE, ..alarm });
        }
        let to = kept.to.max(now);
        match (rings, missed) {
            (false, false) => (Found::Nothing, kept),
            // A ring clears what was missed before it.
            (true, _) => (Found::Ring, Checked { to, missed }),
            (false, true) => (Found::Missed, Checked { to, missed }),
        }
    }

    /// A [`check`](Self::check), so that one due rings first, then the edit `f`: none it sets
    /// rings before its next minute.
    pub fn change(&mut self, kept: Option<Checked>, now: Minute, jumped: u16, f: impl FnOnce(&mut Self)) -> (Found, Checked) {
        let (found, after) = self.check(kept, now, jumped);
        // In a repeated hour the minutes ahead may be checked already, and stay so for the alarms
        // that `f` leaves alone.
        let mut before = [0; REPEAT as usize];
        for (w, m) in before.iter_mut().zip(now.0 + 1..=after.to.0) {
            *w = self.slots[usize::from(Minute(m).of_day())];
        }
        f(self);
        if self.again != after.to.0 {
            self.slots.iter_mut().for_each(|w| *w &= !AGAIN);
            self.again = after.to.0;
        }
        for (was, m) in before.into_iter().zip(now.0 + 1..=after.to.0) {
            let at = Minute(m).of_day();
            let slot = &mut self.slots[usize::from(at)];
            if *slot != was && unpack(at, *slot).is_some_and(|a| a.on && a.days.has(m / MINUTES_A_DAY)) {
                *slot |= AGAIN;
            }
        }
        (found, Checked { to: after.to.max(now), ..after })
    }

    /// As the calendar is set from `before` to `now`. A step on of less than [`GRACE`] leaves the
    /// minutes it passed to the next check.
    #[must_use]
    pub fn calendar_set(&mut self, kept: Option<Checked>, before: Option<Minute>, now: Minute) -> Checked {
        match (kept, before) {
            (Some(kept), Some(before)) if (before.0..before.0 + GRACE).contains(&now.0) => kept,
            _ => {
                self.slots.iter_mut().for_each(|w| *w &= !AGAIN);
                Checked::settled(kept, now)
            }
        }
    }

    /// Minutes from `now` to the next check that could act, the calendar unmoved: 0 while a check
    /// now would, `None` while every alarm is off.
    #[must_use]
    pub fn next_check(&self, kept: Checked, now: Minute) -> Option<u32> {
        if kept.set_back(now) {
            return Some(0);
        }
        self.iter().filter(|a| a.on).filter_map(|a| a.next(self.checked_to(a.at, kept.to.0))).min().map(|m| m.saturating_sub(now.0))
    }

    /// The alarm to ring next and the minutes from `now` until it does, the calendar unmoved.
    #[must_use]
    pub fn next_ring(&self, kept: Checked, now: Minute) -> Option<(Alarm, u32)> {
        self.iter().filter_map(|a| self.minutes_to_ring(a, kept, now).map(|m| (a, m))).min_by_key(|&(_, m)| m)
    }

    /// What there is to say of them all in a word: `at` is the last check and the minute now,
    /// `None` without a clock.
    #[must_use]
    pub fn summary(&self, at: Option<(Checked, Minute)>) -> Summary {
        match at.and_then(|(kept, now)| self.next_ring(kept, now)) {
            Some((alarm, _)) => Summary::Next(alarm),
            None if self.is_empty() => Summary::NoneSet,
            None => Summary::NoneDue,
        }
    }

    /// Minutes from `now` until `alarm`, one of these, rings, the calendar unmoved: `None` while
    /// it is off, or if it rings once and the next check finds it missed.
    #[must_use]
    pub fn minutes_to_ring(&self, alarm: Alarm, kept: Checked, now: Minute) -> Option<u32> {
        if !alarm.on {
            return None;
        }
        let to = if kept.set_back(now) { now.0 } else { self.checked_to(alarm.at, kept.to.0) };
        let at = match alarm.due(to, now) {
            Some(m) if now.0 - m < GRACE => m,
            Some(_) if alarm.days == Days::ONCE => return None,
            _ => alarm.next(to.max(now.0))?,
        };
        Some(at.saturating_sub(now.0))
    }
}

/// `H:MM` or `HH:MM` on the 24-hour clock, with surrounding whitespace ignored.
#[must_use]
pub fn parse_hhmm(text: &str) -> Option<(u8, u8)> {
    let (h, m) = text.trim().split_once(':')?;
    let digits = |s: &str, n: core::ops::RangeInclusive<usize>| n.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(h, 1..=2) || !digits(m, 2..=2) {
        return None;
    }
    let (h, m): (u8, u8) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}
