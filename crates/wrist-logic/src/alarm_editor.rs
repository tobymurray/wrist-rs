//! Setting the alarms on the watch: what the editor shows, and what each press does.

use crate::pages::{LogicalButton, Press};
use crate::picker::{window_start, ROWS};
use crate::time::alarms::{Alarm, Alarms, Days, DAY};

const NEW_AT: u16 = 7 * 60;
/// How far a short press moves the minute; a long one moves it by one.
const MINUTE_STEP: u16 = 5;

/// A row of the editor's list: adding an alarm, then each alarm by its minute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListRow {
    #[default]
    New,
    At(u16),
}

/// What Select on an alarm offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Off if it is on, else on.
    Turn,
    Edit,
    Delete,
}

impl Choice {
    pub const ALL: [Self; 3] = [Self::Turn, Self::Edit, Self::Delete];

    const fn by(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::Turn, true) | (Self::Delete, false) => Self::Edit,
            (Self::Edit, true) | (Self::Turn, false) => Self::Delete,
            (Self::Delete, true) | (Self::Edit, false) => Self::Turn,
        }
    }
}

/// What Up and Down change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Hour,
    Minute,
    Days,
}

/// An alarm being set, not yet kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Draft {
    /// The minute of the alarm it is an edit of.
    pub of: Option<u16>,
    pub at: u16,
    pub days: Days,
    pub field: Field,
}

impl Draft {
    const NEW: Self = Self { of: None, at: NEW_AT, days: Days::ONCE, field: Field::Hour };

    fn moved(self, up: bool, long: bool) -> Self {
        let (hour, minute) = (self.at / 60, self.at % 60);
        let step = |v: u16, by: u16, of: u16| if up { (v + by) % of } else { (v + of - by) % of };
        match (self.field, long) {
            (Field::Hour, false) => Self { at: step(hour, 1, 24) * 60 + minute, ..self },
            // To the next multiple, from a minute between two.
            (Field::Minute, false) => {
                let by = match (minute % MINUTE_STEP, up) {
                    (0, _) => MINUTE_STEP,
                    (past, true) => MINUTE_STEP - past,
                    (past, false) => past,
                };
                Self { at: hour * 60 + step(minute, by, 60), ..self }
            }
            (Field::Minute, true) => Self { at: hour * 60 + step(minute, 1, 60), ..self },
            (Field::Days, false) => {
                let n = Days::CHOICES.len();
                // Down goes on through the choices, as down a list; from days not among them, to the first.
                let next = Days::CHOICES.iter().position(|&(d, _)| d == self.days).map_or(0, |i| (i + if up { n - 1 } else { 1 }) % n);
                Self { days: Days::CHOICES[next].0, ..self }
            }
            (Field::Hour | Field::Days, true) => self,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Editor {
    List(ListRow),
    Chosen(u16, Choice),
    Setting(Draft),
}

/// What a press does to the alarms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Keep the alarm, in place of the one at this minute.
    Set(Alarm, Option<u16>),
    Delete(u16),
}

impl Change {
    pub fn apply(self, alarms: &mut Alarms) {
        match self {
            Self::Set(alarm, of) => {
                if let Some(of) = of {
                    alarms.remove(of);
                }
                alarms.set(alarm);
            }
            Self::Delete(at) => {
                alarms.remove(at);
            }
        }
    }
}

impl Editor {
    /// Straight to a new alarm while there is none.
    #[must_use]
    pub fn open(alarms: &Alarms) -> Self {
        if alarms.is_empty() { Self::Setting(Draft::NEW) } else { Self::List(ListRow::New) }
    }

    /// Where `press` leads, `None` out of the editor, and what it does to `alarms`.
    #[must_use]
    pub fn press(self, press: Press, alarms: &Alarms) -> (Option<Self>, Option<Change>) {
        use LogicalButton::{Back, Down, Select, Up};
        let stay = (Some(self), None);
        match (self, press.button, press.long) {
            // The console deleted it, and the page shows the list from its top.
            (Self::List(ListRow::At(at)) | Self::Chosen(at, _), ..) if alarms.get(at).is_none() => Self::List(ListRow::New).press(press, alarms),
            (Self::Setting(draft), Up | Down, long) => (Some(Self::Setting(draft.moved(press.button == Up, long))), None),
            (_, _, true) => stay,
            (Self::List(row), Up | Down, _) => (Some(Self::List(step(alarms, row, press.button == Down))), None),
            (Self::List(ListRow::New), Select, _) => (Some(Self::Setting(Draft::NEW)), None),
            (Self::List(ListRow::At(at)), Select, _) => (Some(Self::Chosen(at, Choice::Turn)), None),
            (Self::List(_), Back, _) => (None, None),
            (Self::Chosen(at, choice), Up | Down, _) => (Some(Self::Chosen(at, choice.by(press.button == Down))), None),
            (Self::Chosen(at, _), Back, _) => (Some(Self::List(ListRow::At(at))), None),
            (Self::Chosen(at, choice), Select, _) => {
                let Some(alarm) = alarms.get(at) else { return stay };
                match choice {
                    Choice::Turn => (Some(Self::List(ListRow::At(at))), Some(Change::Set(Alarm { on: !alarm.on, ..alarm }, None))),
                    Choice::Edit => (Some(Self::Setting(Draft { of: Some(at), at, days: alarm.days, field: Field::Hour })), None),
                    Choice::Delete => (Some(Self::List(after(alarms, at))), Some(Change::Delete(at))),
                }
            }
            (Self::Setting(draft), Select, _) => match draft.field {
                Field::Hour => (Some(Self::Setting(Draft { field: Field::Minute, ..draft })), None),
                Field::Minute => (Some(Self::Setting(Draft { field: Field::Days, ..draft })), None),
                Field::Days => {
                    let alarm = Alarm { at: draft.at, on: true, days: draft.days };
                    (Some(Self::List(ListRow::At(draft.at))), Some(Change::Set(alarm, draft.of)))
                }
            },
            (Self::Setting(draft), Back, _) => match (draft.field, draft.of) {
                (Field::Days, _) => (Some(Self::Setting(Draft { field: Field::Minute, ..draft })), None),
                (Field::Minute, _) => (Some(Self::Setting(Draft { field: Field::Hour, ..draft })), None),
                (Field::Hour, Some(of)) => (Some(Self::Chosen(of, Choice::Edit)), None),
                (Field::Hour, None) if alarms.is_empty() => (None, None),
                (Field::Hour, None) => (Some(Self::List(ListRow::New)), None),
            },
        }
    }
}

/// The row after `row`, or before it, wrapping.
fn step(alarms: &Alarms, row: ListRow, forward: bool) -> ListRow {
    let mut all = alarms.iter().map(|a| a.at);
    let found = match (row, forward) {
        (ListRow::New, true) => all.next(),
        (ListRow::New, false) => all.last(),
        (ListRow::At(at), true) => all.find(|&a| a > at),
        (ListRow::At(at), false) => all.take_while(|&a| a < at).last(),
    };
    found.map_or(ListRow::New, ListRow::At)
}

/// The row under the cursor once the alarm at `at` is deleted: the next, else the one before.
fn after(alarms: &Alarms, at: u16) -> ListRow {
    match step(alarms, ListRow::At(at), true) {
        ListRow::New => step(alarms, ListRow::At(at), false),
        next @ ListRow::At(_) => next,
    }
}

/// A row as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    New,
    Alarm(Alarm),
}

/// The rows a list shows, and which of them is the one marked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    pub rows: [Option<Shown>; ROWS],
    pub marked: Option<usize>,
}

impl Rows {
    /// The editor's list with the cursor on `row`.
    #[must_use]
    pub fn list(alarms: &Alarms, row: ListRow) -> Self {
        let at = match row {
            ListRow::New => 0,
            ListRow::At(at) => 1 + alarms.iter().take_while(|a| a.at < at).count(),
        };
        Self::window(core::iter::once(Shown::New).chain(alarms.iter().map(Shown::Alarm)), alarms.len() + 1, Some(at))
    }

    /// The alarms alone, around the one at `next`, which rings next.
    #[must_use]
    pub fn overview(alarms: &Alarms, next: Option<u16>) -> Self {
        Self::window(alarms.iter().map(Shown::Alarm), alarms.len(), next.map(|next| alarms.iter().take_while(|a| a.at < next).count()))
    }

    /// The rows shown of `all`, `len` of them.
    fn window(all: impl Iterator<Item = Shown>, len: usize, marked: Option<usize>) -> Self {
        let start = window_start(len, marked.unwrap_or(0));
        let mut out = Self { rows: [None; ROWS], marked: marked.map(|m| m - start) };
        for (slot, row) in out.rows.iter_mut().zip(all.skip(start)) {
            *slot = Some(row);
        }
        out
    }
}

/// What the editor's page draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// The list, and the minutes until the marked alarm rings.
    List(Rows, Option<u32>),
    Chosen(Alarm, Choice),
    Setting(Draft),
}

impl Editor {
    /// `rings_in` gives the minutes until an alarm rings.
    #[must_use]
    pub fn view(self, alarms: &Alarms, rings_in: impl FnOnce(Alarm) -> Option<u32>) -> View {
        match self {
            Self::Setting(draft) => View::Setting(draft),
            Self::Chosen(at, choice) => match alarms.get(at) {
                Some(alarm) => View::Chosen(alarm, choice),
                None => View::List(Rows::list(alarms, ListRow::New), None),
            },
            Self::List(row) => {
                let alarm = if let ListRow::At(at) = row { alarms.get(at) } else { None };
                View::List(Rows::list(alarms, alarm.map_or(ListRow::New, |a| ListRow::At(a.at))), alarm.and_then(rings_in))
            }
        }
    }
}

const _: () = assert!(NEW_AT < DAY);
