//! The workout page's state: what a press on it does, why a start would be refused, the warning
//! a start gives once the log has room for only a few more, a recording's screens and menu
//! ([`Activity`]), and what it came to.

use wrist_workout::Ending;
pub use wrist_workout::Loss;

use crate::app::{App, Came, Does, Go, Key, ScreenId, Visit, MENU_WAITS_MS};
use crate::buttons::Pushed;
use crate::pages::{self, Kind, LogicalButton, Press, Taker, Target, READ_MS};
use crate::screens::{Chosen, Screens};
pub use wrist_workout::route;
use wrist_workout::record::{LapBy, Plan};
pub use wrist_workout::track::{average_s_km, AUTO_LAP_M};

/// How long a start's warning waits for a press before it is taken as no.
pub const CONFIRM_MS: u64 = MENU_WAITS_MS;

/// What a recording's screens can ask for of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Lap,
    Pause,
    Resume,
    Finish,
}

pub const OVERVIEW: ScreenId = ScreenId(1);
pub const LAP: ScreenId = ScreenId(2);

pub const RUN: ScreenId = ScreenId(3);
pub const HEART: ScreenId = ScreenId(4);
pub const WHOLE: ScreenId = ScreenId(5);
pub const CLOCK: ScreenId = ScreenId(6);
pub const LAPS: ScreenId = ScreenId(7);
pub const ROUTE: ScreenId = ScreenId(8);

const WORDS: [(ScreenId, &str); 8] =
    [(OVERVIEW, "overview"), (LAP, "lap"), (RUN, "pace"), (HEART, "heart"), (WHOLE, "distance"), (CLOCK, "clock"), (LAPS, "laps"), (ROUTE, "route")];

/// A screen's word on the console.
#[must_use]
pub const fn screen_word(id: ScreenId) -> &'static str {
    let mut at = 0;
    while at < WORDS.len() {
        if WORDS[at].0.0 == id.0 {
            return WORDS[at].1;
        }
        at += 1;
    }
    "unknown"
}

#[must_use]
pub fn screen_named(word: &str) -> Option<ScreenId> {
    WORDS.iter().find(|(_, w)| *w == word).map(|&(id, _)| id)
}

/// A recording as its screens and menu go by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "each is its own screen, there or not")]
pub struct Activity {
    pub kind: Kind,
    pub paused: bool,
    /// Something may give a heart rate.
    pub heart: bool,
    /// It measures a distance.
    pub far: bool,
    /// A lap has been marked.
    pub laps: bool,
    /// It records a route.
    pub route: bool,
    /// The screens the wearer chose for the sport.
    pub chosen: Chosen,
}

impl Activity {
    /// One of `kind` with nothing measured yet.
    #[must_use]
    pub const fn new(kind: Kind) -> Self {
        Self { kind, paused: false, heart: false, far: false, laps: false, route: false, chosen: Chosen::NONE }
    }

    /// The screens Up and Down go round for `kind` until others are chosen, those there is nothing
    /// for now included.
    #[must_use]
    pub const fn screens(kind: Kind) -> &'static [ScreenId] {
        match kind {
            Kind::Running | Kind::Walking => &[RUN, LAP, LAPS, HEART, WHOLE, ROUTE, CLOCK],
            Kind::Rowing => &[RUN, LAP, LAPS, HEART, WHOLE, CLOCK],
            Kind::Cardio => &[OVERVIEW, LAP, LAPS, WHOLE, ROUTE, CLOCK],
            Kind::Squash | Kind::Volleyball => &[OVERVIEW, LAP, LAPS, CLOCK],
        }
    }
}

impl App for Activity {
    type Command = Command;

    fn has(&self, screen: ScreenId) -> bool {
        Self::screens(self.kind).contains(&screen)
            && match screen {
                HEART => self.heart,
                WHOLE => self.far,
                LAPS => self.laps,
                ROUTE => self.route,
                _ => true,
            }
    }

    /// Those chosen, or the sport's own: with nothing to show on any chosen but laps, the sport's
    /// first is before them, as only a screen has the menu that ends a recording.
    fn order(&self, at: usize) -> Option<ScreenId> {
        let chosen = self.chosen.or_own(self.kind);
        if chosen.iter().any(|&id| id != LAPS && self.has(id)) {
            return chosen.get(at).copied();
        }
        Self::screens(self.kind).iter().take(1).chain(chosen).nth(at).copied()
    }

    fn key(&self, _: ScreenId, key: Key) -> Option<Does<Command>> {
        (key == Key::Back).then_some(Does::Do(Command::Lap))
    }

    fn row(&self, _: ScreenId, at: usize) -> Option<Does<Command>> {
        let rows: &[Does<Command>] = if self.paused {
            &[Does::Do(Command::Resume), Does::Do(Command::Finish)]
        } else {
            &[Does::Go(Go::Nowhere), Does::Do(Command::Pause), Does::Do(Command::Finish)]
        };
        rows.get(at).copied()
    }
}

/// The heart rate's zone from 1 to 5, by tenths of the highest.
#[must_use]
pub const fn zone(bpm: u16, highest: u8) -> u8 {
    match (bpm as u32 * 10).checked_div(highest as u32) {
        Some(0..=5) | None => 1,
        Some(6) => 2,
        Some(7) => 3,
        Some(8) => 4,
        Some(_) => 5,
    }
}

/// How long a recording has run, its pauses left out, by the seconds since its start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timer {
    paused_at: Option<u32>,
    paused_s: u32,
}

impl Timer {
    #[must_use]
    pub const fn paused(self) -> bool {
        self.paused_at.is_some()
    }

    #[must_use]
    pub const fn runs_s(self, elapsed_s: u32) -> u32 {
        let until = match self.paused_at {
            Some(at) => at,
            None => elapsed_s,
        };
        until.saturating_sub(self.paused_s)
    }

    pub fn pause(&mut self, elapsed_s: u32) {
        self.paused_at = self.paused_at.or(Some(elapsed_s));
    }

    pub fn resume(&mut self, elapsed_s: u32) {
        if let Some(at) = self.paused_at.take() {
            self.paused_s = self.paused_s.saturating_add(elapsed_s.saturating_sub(at));
        }
    }
}

/// Laps whose times are kept, for the screen that lists them.
pub const LAPS_KEPT: usize = 3;

/// The laps of a recording, by the seconds it has run ([`Timer::runs_s`]) and the metres so far, 0
/// where none are known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Laps {
    /// Marked so far.
    pub marked: u32,
    /// When the one under way began.
    pub began_s: u32,
    /// How long the latest took, the last one first.
    pub took_s: [u32; LAPS_KEPT],
    /// Where the one under way began.
    pub began_m: u32,
}

impl Laps {
    /// Those a sport marks by itself are each a whole kilometre: what came past it before this was
    /// asked is the next one's.
    pub fn mark(&mut self, elapsed_s: u32, metres: u32, by: LapBy) {
        self.took_s.rotate_right(1);
        self.took_s[0] = self.under_way_s(elapsed_s);
        self.began_s = elapsed_s;
        self.began_m = match by {
            LapBy::Wearer => metres,
            LapBy::Distance => metres - self.under_way_m(metres) % AUTO_LAP_M,
        };
        self.marked = self.marked.saturating_add(1);
    }

    /// The latest laps, the last one first: each one's number and how long it took.
    pub fn latest(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        (1..=self.marked).rev().zip(self.took_s)
    }

    /// How long the last one took.
    #[must_use]
    pub fn last_s(&self) -> Option<u32> {
        self.latest().next().map(|(_, took)| took)
    }

    /// The number of the lap under way, from 1.
    #[must_use]
    pub const fn number(self) -> u32 {
        self.marked.saturating_add(1)
    }

    /// How far the lap under way has come.
    #[must_use]
    pub const fn under_way_m(self, metres: u32) -> u32 {
        metres.saturating_sub(self.began_m)
    }

    /// The lap under way ends by itself, `plan` marking its own.
    #[must_use]
    pub const fn ends_itself(self, plan: Plan, metres: u32) -> bool {
        plan.auto_lap() && self.under_way_m(metres) >= AUTO_LAP_M
    }

    /// How long the lap under way has taken.
    #[must_use]
    pub const fn under_way_s(self, elapsed_s: u32) -> u32 {
        elapsed_s.saturating_sub(self.began_s)
    }
}

/// How far a recording has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Far {
    /// Its time, the pauses left out.
    pub s: u32,
    /// Its distance in metres, if it measures one, or once it has ended, measured any.
    pub m: Option<u32>,
}

/// What a recording came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    pub kind: Kind,
    pub far: Far,
    /// Laps marked.
    pub laps: u32,
}

/// A recording's time and laps, by the seconds since its start and the metres its recorder has
/// measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    plan: Plan,
    timer: Timer,
    laps: Laps,
}

impl Progress {
    #[must_use]
    pub fn new(plan: Plan) -> Self {
        Self { plan, timer: Timer::default(), laps: Laps::default() }
    }

    #[must_use]
    pub const fn plan(&self) -> Plan {
        self.plan
    }

    #[must_use]
    pub const fn laps(&self) -> Laps {
        self.laps
    }

    #[must_use]
    pub const fn paused(&self) -> bool {
        self.timer.paused()
    }

    pub fn pause(&mut self, elapsed_s: u32) {
        self.timer.pause(elapsed_s);
    }

    pub fn resume(&mut self, elapsed_s: u32) {
        self.timer.resume(elapsed_s);
    }

    #[must_use]
    pub fn far(&self, elapsed_s: u32, metres: u32) -> Far {
        Far { s: self.timer.runs_s(elapsed_s), m: self.measures().then_some(metres) }
    }

    const fn measures(&self) -> bool {
        self.plan.gps() || self.plan.kind().records_rower()
    }

    /// The lap under way ends by itself at `metres`.
    #[must_use]
    pub const fn laps_itself(&self, metres: u32) -> bool {
        self.measures() && self.laps.ends_itself(self.plan, metres)
    }

    /// The lap under way has taken no time yet, so there is none to mark.
    #[must_use]
    pub const fn lap_just_began(&self, elapsed_s: u32) -> bool {
        self.laps.under_way_s(self.timer.runs_s(elapsed_s)) == 0
    }

    pub fn lap(&mut self, elapsed_s: u32, metres: u32, by: LapBy) {
        self.laps.mark(self.timer.runs_s(elapsed_s), metres, by);
    }

    /// As its screens go by it, a `strap` chosen or not, and the wearer's own order of them from
    /// `screens`.
    #[must_use]
    pub const fn activity(&self, strap: bool, screens: &Screens) -> Activity {
        let kind = self.plan.kind();
        let chosen = screens.list(kind);
        Activity { kind, paused: self.paused(), heart: strap || kind.records_rower(), far: self.measures(), laps: self.laps.marked > 0, route: self.plan.gps(), chosen }
    }

    /// `metres` is `None` if none were measured.
    #[must_use]
    pub fn ended(&self, elapsed_s: u32, metres: Option<u32>) -> Ended {
        let far = Far { s: self.timer.runs_s(elapsed_s), m: metres.filter(|_| self.measures()) };
        Ended { kind: self.plan.kind(), far, laps: self.laps.marked }
    }
}

/// With room for fewer workouts than this, a start warns first.
pub const WARN_BELOW: u32 = 5;

/// Whether a start with room for `left` more warns first.
#[must_use]
const fn warns(left: u32) -> bool {
    left < WARN_BELOW
}

/// With no more seconds than this left before a recording fills the log, the wearer is warned.
pub const LOW_S: u32 = 30 * 60;

/// The minutes to warn of with `left_s` seconds before the recording fills the log, rounded up;
/// `None` while there is time.
#[must_use]
pub const fn full_in(left_s: u32) -> Option<u32> {
    if left_s <= LOW_S { Some(left_s.div_ceil(60)) } else { None }
}

/// An end of a recording that the wearer is told of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndedBy {
    /// It filled the log.
    Full,
    /// The log could not keep all of it.
    Lost,
    /// A reset or a flat battery cut it.
    Cut,
}

/// What the wearer knows of the last recording's end, kept across a reset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Notice {
    /// It has not ended, as far as is known.
    #[default]
    Open,
    Unseen(EndedBy),
    Seen,
}

impl Notice {
    /// After a recording ended by `why`, or by the wearer's stop, the log having `lost` some of it
    /// or not.
    #[must_use]
    pub const fn ended(why: Option<EndedBy>, lost: bool) -> Self {
        match why {
            _ if lost => Self::Unseen(EndedBy::Lost),
            Some(why) => Self::Unseen(why),
            None => Self::Seen,
        }
    }

    /// At boot, with how the log's `last` recording ended. If this was lost, a cut told before is
    /// told again.
    #[must_use]
    pub const fn at_boot(self, last: Option<Ending>) -> Self {
        match (self, last) {
            (Self::Open, Some(Ending::Open | Ending::ClosedAfterReset)) => Self::Unseen(EndedBy::Cut),
            (known, _) => known,
        }
    }

    /// After a press made at `made_ms` with the face `lit` or not, this up since `shown_ms`: in the
    /// dark, or before [`READ_MS`], it was not read.
    #[must_use]
    pub const fn pressed(self, lit: bool, made_ms: u64, shown_ms: Option<u64>) -> Self {
        match (self, shown_ms) {
            (Self::Unseen(_), Some(at)) if lit && made_ms >= at.saturating_add(READ_MS) => Self::Seen,
            (left, _) => left,
        }
    }

    #[must_use]
    pub const fn unseen(self) -> Option<EndedBy> {
        match self {
            Self::Unseen(why) => Some(why),
            Self::Open | Self::Seen => None,
        }
    }
}

/// Since when the page has said why a recording ended, while it does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Told {
    shown_ms: Option<u64>,
}

impl Told {
    #[must_use]
    pub const fn new() -> Self {
        Self { shown_ms: None }
    }

    /// The page up at `now_ms`: what it says in place of all else, if anything.
    pub fn up(&mut self, notice: Notice, now_ms: u64) -> Option<EndedBy> {
        let why = notice.unseen();
        self.shown_ms = why.and(self.shown_ms.or(Some(now_ms)));
        why
    }

    /// The page left or covered.
    pub const fn away(&mut self) {
        self.shown_ms = None;
    }

    /// A press for `taker` with `up` up: what is left of `notice`, if the press does no more than
    /// see it, the page staying.
    #[must_use]
    pub fn pressed(self, notice: Notice, taker: Taker, up: pages::Page, pushed: Pushed) -> Option<Notice> {
        let sees = taker != Taker::Nobody && up.records() && notice.unseen().is_some();
        sees.then(|| notice.pressed(pushed.lit, pushed.made_ms, self.shown_ms))
    }
}

/// What the page asks of the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Retry the PM5 already selected, without opening another scan.
    RetryRower,
    Start,
    /// The lap under way ended at this uptime in ms, as the button went down.
    Lap(u64),
    Pause,
    Resume,
    /// Stop the recording with this id.
    Stop(u32),
    /// Turn the sport's GPS on or off.
    Route,
}

/// What a press on the page did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    /// Nothing here: the press moves between pages as on any other.
    Pages,
    /// Kept by the page, the pages staying put, and the act it asks for, if any.
    Kept(Option<Act>),
    /// Done with: back out of the page, whichever button it was.
    Leaves,
    /// Left for the picker of this target, to choose the sensor a start needs.
    Opens(Target),
}

/// Why a start is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The PM5 an indoor rowing start needs, as it stands: never [`RowerState::Connected`].
    Rower(RowerState),
    /// The clock is not set.
    Clock,
    /// The log is not mounted, or failed the start.
    Log,
}

/// The PM5 connection, independent of whether an activity is recording.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowerState {
    /// None chosen.
    #[default]
    Unselected,
    /// Chosen, with the radio off.
    RadioOff,
    /// Chosen, and not yet sending fresh status.
    Connecting,
    /// Sending fresh status.
    Connected,
    /// Chosen, and the radio stopped trying it.
    Failed,
}

impl RowerState {
    /// Before the freshness of its status is weighed ([`RowerState::fresh`]).
    #[must_use]
    pub const fn of(selected: bool, radio_on: bool, stopped: bool) -> Self {
        if !selected { Self::Unselected }
        else if !radio_on { Self::RadioOff }
        else if stopped { Self::Failed }
        else { Self::Connecting }
    }

    /// This state with the PM5's status `fresh` or not: connected only while it is.
    #[must_use]
    pub const fn fresh(self, fresh: bool) -> Self {
        match self {
            Self::Connected | Self::Connecting if fresh => Self::Connected,
            Self::Connected => Self::Connecting,
            state => state,
        }
    }

    /// Why a start that needs this rower is refused, if it is.
    #[must_use]
    pub const fn refusal(self) -> Option<Refusal> {
        match self {
            Self::Connected => None,
            state => Some(Refusal::Rower(state)),
        }
    }
}

/// Why a start would be refused now: the log not mounted, the clock not set, or the `rower` a
/// rowing start needs ([`None`] for a kind that records none) not ready.
#[must_use]
pub const fn refusal(mounted: bool, clock_set: bool, rower: Option<RowerState>) -> Option<Refusal> {
    match start_check(if mounted { Some(0) } else { None }, clock_set, rower) {
        Ok(_) => None,
        Err(why) => Some(why),
    }
}

/// What a start would meet now: the room `left` ([`None`] with the log not mounted), or why not.
///
/// # Errors
///
/// [`Refusal::Log`] with no room known, then [`Refusal::Clock`] with the clock not set, then the
/// rower's [`RowerState::refusal`].
pub const fn start_check(left: Option<u32>, clock_set: bool, rower: Option<RowerState>) -> Result<u32, Refusal> {
    match (left, rower) {
        (None, _) => Err(Refusal::Log),
        (Some(_), _) if !clock_set => Err(Refusal::Clock),
        (Some(left), Some(rower)) => match rower.refusal() {
            Some(why) => Err(why),
            None => Ok(left),
        },
        (Some(left), None) => Ok(left),
    }
}

/// What the page has said of a start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Start {
    #[default]
    Untried,
    /// The log failed one.
    LogFailed,
    /// Asked for at `at_ms`, with room for only `left` more.
    Warned { at_ms: u64, left: u32 },
}

/// What the page has to say of a start now, and what a short Select there does
/// ([`Offer::select`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Start,
    /// Though the log has room for only this many more.
    Anyway(u32),
    /// Though one was refused for this.
    Again(Refusal),
    /// None can start until this is seen to.
    Not(Refusal),
}

/// What a short Select does before a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Select {
    /// Starts one, or warns first ([`WARN_BELOW`]).
    Start,
    RetryRower,
    ChooseRower,
}

impl Offer {
    /// `None` for nothing.
    #[must_use]
    pub const fn select(self) -> Option<Select> {
        match self {
            Self::Start | Self::Anyway(_) | Self::Again(_) => Some(Select::Start),
            Self::Not(Refusal::Rower(RowerState::Failed)) => Some(Select::RetryRower),
            Self::Not(Refusal::Rower(RowerState::Unselected | RowerState::RadioOff)) => Some(Select::ChooseRower),
            Self::Not(Refusal::Rower(RowerState::Connecting | RowerState::Connected) | Refusal::Clock | Refusal::Log) => None,
        }
    }
}

/// Asked at `at_ms`, still waiting at `now_ms`.
const fn waiting(at_ms: u64, now_ms: u64) -> bool {
    now_ms < at_ms.saturating_add(CONFIRM_MS)
}

/// What the page follows: a recording, by its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recorded {
    /// None since boot, or the log is gone.
    None,
    Now(u32),
    /// None now: this was the last, and came to this.
    Over(u32, Ended),
}

/// The workout page's own state, following the recording by its id. All zero bytes when new, as
/// [`crate::maybe::Maybe`] is.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// None recording: a list of the start and the sport's set-up, which of them is marked.
    Ready { start: Start, on_set_up: bool },
    /// Recording `id`, and where the wearer is in it.
    Running { id: u32, visit: Visit<Command> },
    /// The recording ended: what it came to shows until the page is left.
    Ended(Ended),
}

impl Default for Page {
    fn default() -> Self {
        Self::new()
    }
}

impl Page {
    #[must_use]
    pub const fn new() -> Self {
        Self::Ready { start: Start::Untried, on_set_up: false }
    }

    /// The page as it is with `recorded`: a menu open over another recording, or a start tried or
    /// warned of before one began, is dropped, and a recording that ended shows what it came to.
    #[must_use]
    pub const fn following(self, recorded: Recorded) -> Self {
        match (self, recorded) {
            (Self::Running { id, visit }, Recorded::Now(now)) if id == now => Self::Running { id, visit },
            (_, Recorded::Now(id)) => Self::Running { id, visit: Visit::new() },
            (Self::Running { id, .. }, Recorded::Over(over, came)) if id == over => Self::Ended(came),
            (Self::Running { .. }, Recorded::Over(..) | Recorded::None) => Self::new(),
            (page, Recorded::Over(..) | Recorded::None) => page,
        }
    }

    /// What the page offers at `now_ms` while none is recorded, `start` what a start would meet
    /// ([`start_check`]).
    #[must_use]
    pub const fn offer(self, now_ms: u64, start: Result<u32, Refusal>) -> Offer {
        match (self, start) {
            (_, Err(why)) => Offer::Not(why),
            (Self::Ready { start: Start::Warned { at_ms, left }, .. }, _) if waiting(at_ms, now_ms) => Offer::Anyway(left),
            (Self::Ready { start: Start::LogFailed, .. }, _) => Offer::Again(Refusal::Log),
            _ => Offer::Start,
        }
    }

    /// The page would start a recording, with no end of the last left to see.
    #[must_use]
    pub const fn ready(self, recorded: Recorded, notice: Notice) -> bool {
        matches!(self.following(recorded), Self::Ready { .. }) && notice.unseen().is_none()
    }

    /// A start tried with `recorded` as it still is, refused for `why`, if it was. What
    /// [`start_check`] sees by itself needs no remembering.
    pub fn tried(&mut self, recorded: Recorded, why: Option<Refusal>) {
        *self = match (self.following(recorded), why) {
            (Self::Ready { on_set_up, .. }, Some(Refusal::Log)) => Self::Ready { start: Start::LogFailed, on_set_up },
            (Self::Ready { on_set_up, .. }, Some(Refusal::Clock | Refusal::Rower(_))) => Self::Ready { start: Start::Untried, on_set_up },
            (page, _) => page,
        };
    }

    /// The sport's set-up is marked, and not the start.
    #[must_use]
    pub const fn on_set_up(self) -> bool {
        matches!(self, Self::Ready { on_set_up: true, .. })
    }

    /// The page left: a recording's screen is remembered, its menu closed; before one, what it
    /// said of a start goes, and the row stays marked for the way back.
    pub fn left(&mut self) {
        match self {
            Self::Running { visit, .. } => visit.away(),
            Self::Ready { start, .. } => *start = Start::Untried,
            Self::Ended(_) => *self = Self::new(),
        }
    }

    /// Another page over this one, which comes back: as [`Page::left`], but what a recording came
    /// to stays.
    pub fn covered(&mut self) {
        if !matches!(self, Self::Ended(_)) {
            self.left();
        }
    }

    /// The wearer on the page afresh, its start marked. What the last recording came to was seen,
    /// if the page was covered and left from there.
    pub fn opened(&mut self) {
        if matches!(self, Self::Ended(_) | Self::Ready { .. }) {
            *self = Self::new();
        }
    }

    /// A warning gives way to what stands in the way of a start, whose outcome would be `start`
    /// ([`start_check`]).
    pub fn meets(&mut self, start: Result<u32, Refusal>) {
        if let (Self::Ready { start: said @ Start::Warned { .. }, .. }, Err(_)) = (self, start) {
            *said = Start::Untried;
        }
    }

    /// Where the wearer is in the recording, if there is one.
    #[must_use]
    pub const fn visit(self, recorded: Recorded) -> Option<Visit<Command>> {
        match self.following(recorded) {
            Self::Running { visit, .. } => Some(visit),
            Self::Ready { .. } | Self::Ended(_) => None,
        }
    }

    /// What a recording came to, while the page shows it.
    #[must_use]
    pub const fn ended(self, recorded: Recorded) -> Option<Ended> {
        match self.following(recorded) {
            Self::Ended(came) => Some(came),
            Self::Ready { .. } | Self::Running { .. } => None,
        }
    }

    /// When, after `now_ms`, the menu of a recording, an `activity`, or a start's warning stops
    /// waiting: the face stays lit until then.
    #[must_use]
    pub fn waits_until_ms(self, now_ms: u64, recorded: Recorded, activity: &Activity) -> Option<u64> {
        match self.following(recorded) {
            Self::Running { visit, .. } => visit.closes_ms(activity, now_ms),
            Self::Ready { start: Start::Warned { at_ms, .. }, .. } if waiting(at_ms, now_ms) => Some(at_ms.saturating_add(CONFIRM_MS)),
            Self::Ready { .. } | Self::Ended(_) => None,
        }
    }

    /// Whether a short press of `button` asks nothing of the recording and its hold does nothing
    /// here, so that it can be given as the button goes down ([`crate::buttons::Buttons::sample`]);
    /// `None` for the pages to say ([`crate::pages::Nav::at_once`]). One that only sees `notice`
    /// ([`Told::pressed`]) is. The rest as for [`Page::press`].
    #[must_use]
    #[allow(clippy::too_many_arguments, reason = "those of `press`, and the notice over it")]
    pub fn at_once(self, button: LogicalButton, notice: Notice, recorded: Recorded, activity: &Activity, now_ms: u64, start: Result<u32, Refusal>, route: bool) -> Option<bool> {
        if notice.unseen().is_some() {
            return Some(true);
        }
        let tried = |long| {
            let mut page = self;
            page.press(Press { button, long }, recorded, activity, now_ms, start, route)
        };
        let hold_is_free = !matches!(tried(true), Pressed::Kept(Some(_)) | Pressed::Opens(_));
        match tried(false) {
            _ if !hold_is_free => Some(false),
            Pressed::Pages => None,
            Pressed::Kept(act) => Some(act.is_none()),
            Pressed::Leaves | Pressed::Opens(_) => Some(true),
        }
    }

    /// `press`, made at `now_ms`, on the page for `activity`'s sport, with `start` what a start
    /// would meet ([`start_check`]). While one is recorded it goes to its screens and menu
    /// ([`Activity`]), and once it ended any press leaves. Before one a short Select does as
    /// [`Page::offer`] says, and while a warning shows any other press only takes it away. With
    /// `route` offered, a long Select turns the route on or off.
    pub fn press(&mut self, press: Press, recorded: Recorded, activity: &Activity, now_ms: u64, start: Result<u32, Refusal>, route: bool) -> Pressed {
        let select = press.button == LogicalButton::Select;
        *self = self.following(recorded);
        self.meets(start);
        match self {
            Self::Running { id, visit } => {
                let Some(key) = Key::of(press) else { return if press.button == LogicalButton::Back { Pressed::Pages } else { Pressed::Kept(None) } };
                match visit.press(activity, key, now_ms) {
                    Came::Do(Command::Lap) => Pressed::Kept(Some(Act::Lap(now_ms))),
                    Came::Do(Command::Pause) => Pressed::Kept(Some(Act::Pause)),
                    Came::Do(Command::Resume) => Pressed::Kept(Some(Act::Resume)),
                    Came::Do(Command::Finish) => Pressed::Kept(Some(Act::Stop(*id))),
                    Came::Nothing | Came::Moved => Pressed::Kept(None),
                    Came::Left => Pressed::Pages,
                }
            }
            // Out of the page by any button, so that a press too many does not start another.
            Self::Ended(_) => {
                *self = Self::new();
                if press.button == LogicalButton::Back && press.long { Pressed::Pages } else { Pressed::Leaves }
            }
            Self::Ready { on_set_up: on_set_up @ true, .. } => {
                if matches!(press.button, LogicalButton::Up | LogicalButton::Down) && !press.long {
                    *on_set_up = false;
                    return Pressed::Kept(None);
                }
                Pressed::Pages
            }
            Self::Ready { .. } => {
                let offer = self.offer(now_ms, start);
                let warned = self.waits_until_ms(now_ms, Recorded::None, activity).is_some();
                if select && !press.long {
                    return match (offer.select(), offer, start) {
                        (Some(Select::Start), Offer::Start | Offer::Again(_), Ok(left)) if warns(left) => {
                            *self = Self::Ready { start: Start::Warned { at_ms: now_ms, left }, on_set_up: false };
                            Pressed::Kept(None)
                        }
                        (Some(Select::Start), ..) => {
                            *self = Self::new();
                            Pressed::Kept(Some(Act::Start))
                        }
                        (Some(Select::RetryRower), ..) => Pressed::Kept(Some(Act::RetryRower)),
                        (Some(Select::ChooseRower), ..) => Pressed::Opens(Target::Rower),
                        (None, ..) => Pressed::Kept(None),
                    };
                }
                if warned {
                    *self = Self::new();
                    return Pressed::Kept(None);
                }
                if matches!(press.button, LogicalButton::Up | LogicalButton::Down) && !press.long {
                    if let Self::Ready { on_set_up, .. } = self {
                        *on_set_up = true;
                    }
                    return Pressed::Kept(None);
                }
                if select && route { Pressed::Kept(Some(Act::Route)) } else { Pressed::Pages }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buttons::{Hold, Sampled, COUNTDOWN_SAMPLES, SAMPLE_MS};
    use crate::wear::{PhysicalButton, WearOrientation};

    const ID: Recorded = Recorded::Now(7);
    const NONE: Recorded = Recorded::None;
    const CAME: Ended = Ended { kind: Kind::Cardio, far: Far { s: 66, m: None }, laps: 2 };
    /// [`ID`] once it ended.
    const OVER: Recorded = Recorded::Over(7, CAME);

    /// Room enough to start at once.
    const ROOM: Result<u32, Refusal> = Ok(WARN_BELOW);

    /// Room for few enough that a start warns first.
    const LITTLE: Result<u32, Refusal> = Ok(4);

    const fn short(button: LogicalButton) -> Press {
        Press { button, long: false }
    }

    const fn long(button: LogicalButton) -> Press {
        Press { button, long: true }
    }

    /// The menu opened at `at` on Finish.
    fn finishing(at: u64) -> Page {
        let mut p = Page::new();
        for button in [LogicalButton::Select, LogicalButton::Up] {
            assert_eq!(p.press(short(button), ID, KIND, at, ROOM, false), Pressed::Kept(None));
        }
        assert_eq!(row(p, at), Some(2));
        p
    }

    const KIND: &Activity = &of(Kind::Cardio);

    const fn of(kind: Kind) -> Activity {
        Activity { kind, paused: false, heart: true, far: true, laps: true, route: true, chosen: Chosen::NONE }
    }

    /// The room a warning showing at `now` gives.
    fn warning(p: Page, now: u64) -> Option<u32> {
        match p.offer(now, ROOM) {
            Offer::Anyway(left) => Some(left),
            _ => None,
        }
    }

    fn row(p: Page, now: u64) -> Option<usize> {
        p.visit(ID)?.up(KIND, now)?.row
    }

    fn screen(p: Page, now: u64) -> ScreenId {
        p.visit(ID).unwrap().up(KIND, now).unwrap().screen
    }

    #[test]
    fn every_screen_has_a_word_of_its_own() {
        for id in (1..=u16::try_from(WORDS.len()).unwrap()).map(ScreenId) {
            assert_eq!(screen_named(screen_word(id)), Some(id));
            assert!(!["unknown", "default", "screens", ""].contains(&screen_word(id)), "{id:?}");
        }
        assert_eq!((screen_word(ScreenId(99)), screen_named("unknown")), ("unknown", None));
        assert!(Kind::ALL.iter().flat_map(|&k| Activity::screens(k)).all(|&id| screen_word(id) != "unknown"));
    }

    #[test]
    fn back_laps_on_every_screen_and_up_and_down_go_round_them() {
        for kind in Kind::ALL.map(of) {
            let (kind, mut p) = (&kind, Page::new());
            let shown = Activity::screens(kind.kind);
            assert!(!shown.is_empty() && shown.iter().all(|id| kind.has(*id)), "{kind:?}");
            for (i, &id) in shown.iter().chain(shown).enumerate() {
                let up = p.visit(ID).unwrap().up(kind, 0).unwrap();
                assert_eq!((up.screen, up.place), (id, Some((i % shown.len(), shown.len()))), "{kind:?}");
                assert_eq!(p.press(short(LogicalButton::Back), ID, kind, 0, ROOM, false), Pressed::Kept(Some(Act::Lap(0))));
                assert_eq!(p.press(short(LogicalButton::Down), ID, kind, 0, ROOM, false), Pressed::Kept(None));
            }
        }
    }

    #[test]
    fn the_menu_keeps_going_first_and_finishes_last() {
        let mut p = Page::new();
        assert_eq!(p.press(short(LogicalButton::Select), ID, KIND, 0, ROOM, false), Pressed::Kept(None));
        assert_eq!(row(p, 0), Some(0));
        assert_eq!(p.press(short(LogicalButton::Select), ID, KIND, 0, ROOM, false), Pressed::Kept(None), "keep going");
        assert_eq!(row(p, 0), None);
        let mut p = finishing(0);
        assert_eq!(p.press(short(LogicalButton::Back), ID, KIND, 0, ROOM, false), Pressed::Kept(None), "closes it, no lap");
        assert_eq!(row(p, 0), None);
        let mut p = finishing(0);
        assert_eq!(p.press(short(LogicalButton::Select), ID, KIND, 0, ROOM, false), Pressed::Kept(Some(Act::Stop(7))));
        assert_eq!(row(p, 0), None);
    }

    #[test]
    fn no_hold_finishes_or_laps() {
        for button in [LogicalButton::Up, LogicalButton::Down, LogicalButton::Select] {
            let mut p = Page::new().following(ID);
            assert_eq!(p.press(long(button), ID, KIND, 0, ROOM, false), Pressed::Kept(None), "{button:?}");
            assert_eq!(row(p, 0), None);
        }
        assert_eq!(Page::new().press(long(LogicalButton::Back), ID, KIND, 0, ROOM, false), Pressed::Pages);
    }

    /// Left open, the menu closes [`MENU_WAITS_MS`] after the last press, so that a Select made
    /// later opens it afresh rather than finishing, and the face is lit for as long.
    #[test]
    fn a_menu_left_open_closes_and_finishes_nothing() {
        let mut p = finishing(1_000);
        let ends = 1_000 + CONFIRM_MS;
        assert_eq!(CONFIRM_MS, 10_000);
        assert_eq!((row(p, ends - 1), row(p, ends)), (Some(2), None));
        assert_eq!((p.waits_until_ms(ends - 1, ID, KIND), p.waits_until_ms(ends, ID, KIND)), (Some(ends), None));
        let mut late = p;
        assert_eq!(late.press(short(LogicalButton::Select), ID, KIND, ends, ROOM, false), Pressed::Kept(None));
        assert_eq!(row(late, ends), Some(0), "opened afresh");
        let mut lap = p;
        assert_eq!(lap.press(short(LogicalButton::Back), ID, KIND, ends, ROOM, false), Pressed::Kept(Some(Act::Lap(ends))));
        assert_eq!(p.press(short(LogicalButton::Down), ID, KIND, ends - 1, ROOM, false), Pressed::Kept(None));
        assert_eq!(p.waits_until_ms(ends, ID, KIND), Some(ends - 1 + CONFIRM_MS), "each press starts it again");
    }

    /// Ended by the console or a full log, or another begun since: its menu is gone, and the
    /// next has its own first screen.
    #[test]
    fn a_menu_does_not_outlive_its_recording() {
        let p = finishing(0);
        assert_eq!((p.visit(NONE), p.waits_until_ms(1, NONE, KIND)), (None, None));
        let mut ended = p;
        assert_eq!(ended.press(short(LogicalButton::Select), OVER, KIND, 1, ROOM, false), Pressed::Leaves);
        let mut next = p;
        assert_eq!(next.visit(Recorded::Now(8)).unwrap().up(KIND, 1).unwrap().row, None);
        assert_eq!(next.press(short(LogicalButton::Back), Recorded::Now(8), KIND, 1, ROOM, false), Pressed::Kept(Some(Act::Lap(1))));
    }

    #[test]
    fn a_page_left_keeps_the_screen_and_not_the_menu() {
        let mut p = Page::new();
        p.press(short(LogicalButton::Down), ID, KIND, 0, ROOM, false);
        p.press(short(LogicalButton::Select), ID, KIND, 0, ROOM, false);
        p.left();
        assert_eq!((screen(p, 1), row(p, 1), p.waits_until_ms(1, ID, KIND)), (LAP, None, None));
        let mut warned = warned_at(0);
        warned.left();
        assert_eq!(warned, Page::new());
    }

    #[test]
    fn laps_time_themselves() {
        let mut laps = Laps::default();
        assert_eq!((laps.number(), laps.under_way_s(35), laps.last_s()), (1, 35, None));
        laps.mark(40, 0, LapBy::Wearer);
        laps.mark(100, 0, LapBy::Wearer);
        assert_eq!((laps.marked, laps.number(), laps.under_way_s(130), laps.last_s()), (2, 3, 30, Some(60)));
        laps.mark(100, 0, LapBy::Wearer);
        assert_eq!((laps.last_s(), laps.under_way_s(99)), (Some(0), 0));
        assert!(laps.latest().eq([(3, 0), (2, 60), (1, 40)]));
        (0..5).for_each(|at| laps.mark(200 + at, 0, LapBy::Wearer));
        assert!(laps.latest().eq([(8, 1), (7, 1), (6, 1)]), "the latest that are kept");
    }

    #[test]
    fn select_starts_and_back_moves_between_pages() {
        let mut p = Page::new();
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 0, ROOM, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(p.press(short(LogicalButton::Back), NONE, KIND, 0, ROOM, false), Pressed::Pages);
        for button in [LogicalButton::Up, LogicalButton::Down, LogicalButton::Back] {
            assert_eq!(p.press(long(button), NONE, KIND, 0, ROOM, false), Pressed::Pages, "{button:?}");
        }
        assert_eq!(p.press(long(LogicalButton::Select), NONE, KIND, 0, ROOM, false), Pressed::Pages, "no route offered");
    }

    /// The start and the set-up are a list's two rows: Up and Down only mark the other, at once, and
    /// a Select on the set-up is the pages' to open.
    #[test]
    fn up_and_down_mark_the_set_up_and_select_opens_it() {
        for button in [LogicalButton::Up, LogicalButton::Down] {
            let mut p = Page::new();
            for on_set_up in [true, false, true] {
                assert_eq!(p.at_once(button, Notice::Seen, NONE, KIND, 0, ROOM, true), Some(true));
                assert_eq!(p.press(short(button), NONE, KIND, 0, ROOM, true), Pressed::Kept(None));
                assert_eq!(p.on_set_up(), on_set_up);
            }
            for press in [short(LogicalButton::Select), long(LogicalButton::Select), short(LogicalButton::Back)] {
                assert_eq!(p.press(press, NONE, KIND, 0, LITTLE, true), Pressed::Pages, "{press:?} starts nothing and turns no route on");
            }
            p.left();
            assert!(p.on_set_up(), "on the way back");
            assert!(!p.following(ID).on_set_up());
            p.opened();
            assert_eq!(p, Page::new(), "afresh");
        }
    }

    /// A start that fails once the other row is marked neither moves the mark nor is lost by it.
    #[test]
    fn a_start_refused_is_still_said_after_a_look_at_the_other_row() {
        let mut p = Page::new();
        p.press(short(LogicalButton::Down), NONE, KIND, 0, ROOM, true);
        p.tried(NONE, Some(Refusal::Log));
        assert!(p.on_set_up());
        for on_set_up in [false, true, false] {
            p.press(short(LogicalButton::Up), NONE, KIND, 0, ROOM, true);
            assert_eq!((p.on_set_up(), p.offer(0, ROOM)), (on_set_up, Offer::Again(Refusal::Log)));
        }
        p.left();
        assert_eq!(p.offer(0, ROOM), Offer::Start);
    }

    /// Down on a warning only takes it away.
    #[test]
    fn a_warning_is_answered_before_the_other_row_is_marked() {
        let mut p = warned_at(0);
        assert_eq!(p.press(short(LogicalButton::Down), NONE, KIND, 1, LITTLE, true), Pressed::Kept(None));
        assert_eq!(p, Page::new());
    }

    /// A page that offers a route turns it on or off with a long Select while none is recorded,
    /// and only then; a warning showing takes the press as no.
    #[test]
    fn a_long_select_turns_the_route_on_or_off_before_a_start() {
        let mut p = Page::new();
        let select = long(LogicalButton::Select);
        assert_eq!(p.press(select, NONE, KIND, 0, ROOM, true), Pressed::Kept(Some(Act::Route)));
        assert_eq!(p.press(select, NONE, KIND, 0, ROOM, true), Pressed::Kept(Some(Act::Route)));
        assert_eq!(p.press(long(LogicalButton::Back), NONE, KIND, 0, ROOM, true), Pressed::Pages);
        assert_eq!(p.press(select, ID, KIND, 0, ROOM, true), Pressed::Kept(None), "not while recording");
        let mut p = Page::new();
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 0, LITTLE, true), Pressed::Kept(None));
        assert_eq!(p.press(select, NONE, KIND, 1, LITTLE, true), Pressed::Kept(None), "the warning taken as no");
        assert_eq!(p.press(select, NONE, KIND, 2, LITTLE, true), Pressed::Kept(Some(Act::Route)));
    }

    #[test]
    fn missing_rower_opens_connection_picker_but_a_running_row_keeps_its_controls() {
        let mut page = Page::new();
        for state in [RowerState::Unselected, RowerState::RadioOff] {
            assert_eq!(page.press(short(LogicalButton::Select), NONE, KIND, 0, Err(Refusal::Rower(state)), false), Pressed::Opens(Target::Rower));
        }
        assert_eq!(warning(page, 0), None);
        assert_eq!(page.press(short(LogicalButton::Back), ID, KIND, 1, Err(Refusal::Rower(RowerState::Unselected)), false), Pressed::Kept(Some(Act::Lap(1))));
        assert_eq!(page.press(long(LogicalButton::Select), ID, KIND, 2, Err(Refusal::Rower(RowerState::Unselected)), false), Pressed::Kept(None));
    }

    #[test]
    fn pending_connection_does_not_start_or_rescan_and_failure_retries_the_selection() {
        let mut page = Page::new();
        for now in [0, 100, 1_000, 10_000] {
            assert_eq!(page.press(short(LogicalButton::Select), NONE, KIND, now, Err(Refusal::Rower(RowerState::Connecting)), false), Pressed::Kept(None));
        }
        assert_eq!(page.press(short(LogicalButton::Select), NONE, KIND, 11_000, Err(Refusal::Rower(RowerState::Failed)), false), Pressed::Kept(Some(Act::RetryRower)));
        assert_eq!(page.press(short(LogicalButton::Select), NONE, KIND, 12_000, ROOM, false), Pressed::Kept(Some(Act::Start)));
        for why in [Refusal::Rower(RowerState::Connecting), Refusal::Rower(RowerState::Failed)] {
            assert_eq!(page.press(short(LogicalButton::Back), ID, KIND, 13_000, Err(why), false), Pressed::Kept(Some(Act::Lap(13_000))));
            for button in [LogicalButton::Select, LogicalButton::Up] {
                assert_eq!(page.press(short(button), ID, KIND, 14_000, Err(why), false), Pressed::Kept(None));
            }
            assert_eq!(page.press(short(LogicalButton::Select), ID, KIND, 15_000, Err(why), false), Pressed::Kept(Some(Act::Stop(7))));
        }
    }

    #[test]
    fn rower_state_requires_fresh_data_and_reports_a_stopped_connection() {
        for (radio_on, stopped) in [(false, false), (true, true), (true, false)] {
            assert_eq!(RowerState::of(false, radio_on, stopped), RowerState::Unselected);
        }
        assert_eq!(RowerState::of(true, false, true), RowerState::RadioOff);
        assert_eq!(RowerState::of(true, true, false), RowerState::Connecting);
        assert_eq!(RowerState::of(true, true, true), RowerState::Failed);
        for state in [RowerState::Unselected, RowerState::RadioOff, RowerState::Connecting, RowerState::Failed] {
            assert_eq!(state.refusal(), Some(Refusal::Rower(state)));
            assert_eq!(state.fresh(true), if state == RowerState::Connecting { RowerState::Connected } else { state });
            assert_eq!(state.fresh(false), state);
        }
        assert_eq!(RowerState::Connected.fresh(false), RowerState::Connecting);
        assert_eq!(RowerState::Connected.fresh(true), RowerState::Connected);
        assert_eq!(RowerState::Connected.refusal(), None);
    }

    /// The log and the clock refuse first; only then does the rower, and only for a kind that
    /// records one.
    #[test]
    fn a_start_checks_the_log_the_clock_then_the_rower() {
        use RowerState::{Connected, Connecting, Failed, RadioOff, Unselected};
        for rower in [None, Some(Unselected), Some(RadioOff), Some(Connecting), Some(Connected), Some(Failed)] {
            assert_eq!(start_check(None, true, rower), Err(Refusal::Log));
            assert_eq!(start_check(Some(9), false, rower), Err(Refusal::Clock));
            assert_eq!(start_check(Some(9), true, rower), rower.and_then(RowerState::refusal).map_or(Ok(9), Err));
            assert_eq!(refusal(true, true, rower), start_check(Some(0), true, rower).err());
        }
        assert_eq!(start_check(Some(9), true, None), Ok(9), "a kind without a rower needs none");
    }

    #[test]
    fn a_start_is_refused_for_the_log_then_the_clock() {
        assert_eq!(refusal(false, true, None), Some(Refusal::Log));
        assert_eq!(refusal(false, false, None), Some(Refusal::Log));
        assert_eq!(refusal(true, false, None), Some(Refusal::Clock));
        assert_eq!(refusal(true, true, None), None);
    }

    /// What stands in a start's way shows as soon as it does, and goes once it is seen to. What
    /// only the log could say stays until another start.
    #[test]
    fn the_page_offers_what_select_does() {
        let mut p = Page::new();
        for why in [Refusal::Clock, Refusal::Log] {
            assert_eq!((p.offer(0, Err(why)), p.offer(0, Err(why)).select()), (Offer::Not(why), None));
            assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 0, Err(why), false), Pressed::Kept(None));
        }
        assert_eq!(p.offer(0, ROOM), Offer::Start);
        p.tried(NONE, Some(Refusal::Log));
        assert_eq!((p.offer(0, ROOM), p.offer(0, Err(Refusal::Clock))), (Offer::Again(Refusal::Log), Offer::Not(Refusal::Clock)));
        p.tried(NONE, None);
        assert_eq!(p.offer(0, ROOM), Offer::Again(Refusal::Log), "a start refused for being already recording changes nothing");
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 0, ROOM, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(p.offer(0, ROOM), Offer::Start);
        p.tried(NONE, Some(Refusal::Clock));
        assert_eq!(p.offer(0, ROOM), Offer::Start, "the clock set since");
    }

    /// Tried again after a refusal, a start with little room warns, and shows it.
    #[test]
    fn a_warning_takes_the_place_of_a_refusal() {
        let mut p = Page::new();
        p.tried(NONE, Some(Refusal::Log));
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 0, LITTLE, false), Pressed::Kept(None));
        assert_eq!(p.offer(0, LITTLE), Offer::Anyway(4));
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 1, LITTLE, false), Pressed::Kept(Some(Act::Start)));
    }

    /// The rower lost while the page warns: Select sees to it, as the page says.
    #[test]
    fn a_warning_gives_way_to_what_stands_in_the_way() {
        let mut p = warned_at(0);
        let gone = Err(Refusal::Rower(RowerState::Unselected));
        assert_eq!(p.offer(1, gone), Offer::Not(Refusal::Rower(RowerState::Unselected)));
        for (button, does) in [(LogicalButton::Up, Pressed::Kept(None)), (LogicalButton::Down, Pressed::Kept(None)), (LogicalButton::Back, Pressed::Pages)] {
            let mut p = p;
            assert_eq!(p.press(short(button), NONE, KIND, 1, gone, false), does);
            assert_eq!(p.on_set_up(), button != LogicalButton::Back, "{button:?} has no warning to take away");
        }
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 1, gone, false), Pressed::Opens(Target::Rower));
        assert_eq!(p.offer(1, ROOM), Offer::Start, "and it does not come back");
    }

    /// An alarm over what a recording came to gives it back, and Select there starts no other. Once
    /// the wearer has gone elsewhere from under it, the page is a start's again.
    #[test]
    fn what_a_recording_came_to_outlasts_being_covered() {
        let mut p = finishing(0).following(OVER);
        p.covered();
        assert!(p.ended(NONE) == Some(CAME) && !p.ready(NONE, Notice::Seen));
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 0, ROOM, false), Pressed::Leaves);
        let mut p = finishing(0).following(OVER);
        p.covered();
        p.opened();
        assert!(p.ready(NONE, Notice::Seen));
        let mut p = finishing(0);
        p.covered();
        p.opened();
        assert_eq!(p.ended(OVER), Some(CAME), "one that ended elsewhere was not seen yet");
        let mut p = warned_at(0);
        p.covered();
        assert_eq!(warning(p, 1), None);
    }

    /// A start that succeeded, from the page or the console, leaves no refusal behind.
    #[test]
    fn a_recording_begun_clears_the_refusal() {
        let mut p = Page::new();
        p.tried(NONE, Some(Refusal::Log));
        p.tried(ID, None);
        assert_eq!(p, Page::Running { id: 7, visit: Visit::new() });
        let ready = |p: Page, recorded| p.ready(recorded, Notice::Seen);
        assert_eq!((ready(p, ID), ready(p, OVER), ready(Page::new(), NONE), ready(Page::new(), ID)), (false, false, true, false));
        p.left();
        assert_eq!(p.following(OVER), Page::Ended(CAME));
        assert_eq!(p.following(NONE), Page::new(), "the log gone with it");
        assert_eq!(p.following(Recorded::Over(6, CAME)), Page::new(), "not another's");
    }

    #[test]
    fn a_recording_comes_to_its_time_distance_and_laps() {
        let mut run = Progress::new(Plan::new(Kind::Running, true).with_auto_lap(true));
        assert_eq!(run.activity(false, &Screens::SUPPLIED), Activity { far: true, route: true, ..Activity::new(Kind::Running) });
        assert!(!run.laps_itself(999) && run.laps_itself(1_000));
        assert!(!Progress::new(Plan::new(Kind::Running, false).with_auto_lap(true)).laps_itself(1_000), "without GPS");
        run.lap(300, 1_000, LapBy::Distance);
        run.pause(400);
        assert_eq!(run.activity(true, &Screens::SUPPLIED), Activity { paused: true, ..of(Kind::Running) });
        run.resume(460);
        assert_eq!(run.ended(500, Some(1_300)), Ended { kind: Kind::Running, far: Far { s: 440, m: Some(1_300) }, laps: 1 });
        assert_eq!(run.ended(500, None).far, Far { s: 440, m: None }, "it never had a fix");
        assert_eq!((run.laps().last_s(), run.plan().gps(), run.paused()), (Some(300), true, false));
        let row = Progress::new(Kind::Rowing.into());
        assert_eq!(row.activity(false, &Screens::SUPPLIED), Activity { heart: true, far: true, ..Activity::new(Kind::Rowing) }, "the machine may have a belt");
        assert_eq!(Progress::new(Kind::Cardio.into()).far(9, 0), Far { s: 9, m: None });
    }

    fn warned_at(at: u64) -> Page {
        let mut p = Page::new();
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, at, LITTLE, false), Pressed::Kept(None));
        p
    }

    /// With little room the first Select warns, starting nothing, and Select within the warning
    /// starts; with room it starts at once.
    #[test]
    fn a_select_with_little_room_warns_and_another_starts() {
        let mut p = warned_at(1_000);
        assert_eq!(warning(p, 1_000), Some(4));
        assert_eq!(p.waits_until_ms(1_000, NONE, KIND), Some(1_000 + CONFIRM_MS));
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 1_000 + CONFIRM_MS - 1, LITTLE, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(warning(p, 1_000 + CONFIRM_MS - 1), None, "answered");
        assert_eq!(p.waits_until_ms(1_000 + CONFIRM_MS - 1, NONE, KIND), None);
        let mut q = Page::new();
        assert_eq!(q.press(short(LogicalButton::Select), NONE, KIND, 0, ROOM, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(warning(q, 0), None);
    }

    /// Unanswered, the warning is taken as no, and the next Select warns again.
    #[test]
    fn an_unanswered_warning_times_out_and_warns_again() {
        let mut p = warned_at(0);
        assert_eq!(warning(p, CONFIRM_MS - 1), Some(4));
        assert_eq!(warning(p, CONFIRM_MS), None);
        assert_eq!(p.waits_until_ms(CONFIRM_MS, NONE, KIND), None);
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, CONFIRM_MS, LITTLE, false), Pressed::Kept(None));
        assert_eq!(warning(p, CONFIRM_MS), Some(4), "warned afresh");
        assert_eq!(p.waits_until_ms(CONFIRM_MS, NONE, KIND), Some(2 * CONFIRM_MS));
    }

    /// Any other press takes the warning away and stays; the next Select warns again.
    #[test]
    fn any_other_press_cancels_the_warning_and_stays() {
        for press in [short(LogicalButton::Back), short(LogicalButton::Up), short(LogicalButton::Down), long(LogicalButton::Back), long(LogicalButton::Up), long(LogicalButton::Down), long(LogicalButton::Select)] {
            let mut p = warned_at(0);
            assert_eq!(p.press(press, NONE, KIND, 10, LITTLE, false), Pressed::Kept(None), "{press:?}");
            assert_eq!(warning(p, 10), None, "{press:?}");
            assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 20, LITTLE, false), Pressed::Kept(None), "{press:?}: warned afresh");
        }
    }

    /// The warning keeps the face lit to its end.
    #[test]
    fn the_light_follows_the_warning() {
        let p = warned_at(2_000);
        assert_eq!(p.waits_until_ms(2_000, NONE, KIND), Some(2_000 + CONFIRM_MS));
        assert_eq!(p.waits_until_ms(3_000, NONE, KIND), Some(2_000 + CONFIRM_MS));
        assert_eq!(p.waits_until_ms(2_000 + CONFIRM_MS, NONE, KIND), None);
    }

    /// A start from the console while the page warns, or a refusal shown since, takes the warning
    /// away.
    #[test]
    fn a_warning_does_not_outlive_its_start() {
        let p = warned_at(0);
        assert_eq!(p.waits_until_ms(1, ID, KIND), None);
        assert_eq!(warning(p.following(ID).following(NONE), 1), None);
        let mut q = warned_at(0);
        q.tried(NONE, Some(Refusal::Clock));
        assert_eq!(warning(q, 1), None);
        let mut r = warned_at(0);
        r.tried(NONE, Some(Refusal::Log));
        assert_eq!(warning(r, 1), None);
        let mut kept = warned_at(0);
        kept.tried(NONE, None);
        assert_eq!(warning(kept, 1), Some(4), "a start refused for being already recording changes nothing");
    }

    /// The warning shows the room it warned of: room freed while it shows, by an archive or a
    /// remount, neither changes the number nor stops the Select that answers it starting.
    #[test]
    fn a_warning_keeps_the_room_it_warned_of() {
        let mut p = warned_at(0);
        let roomier = Ok(WARN_BELOW + 2);
        assert_eq!(warning(p, 5_000), Some(4));
        assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 5_000, roomier, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(warning(p, 5_000), None);
    }

    /// With room for at least [`WARN_BELOW`] Select starts at once.
    #[test]
    fn a_page_warns_only_with_little_room() {
        for start in [Ok(WARN_BELOW), Ok(WARN_BELOW + 1), Ok(u32::MAX)] {
            let mut p = Page::new();
            assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 0, start, false), Pressed::Kept(Some(Act::Start)), "{start:?}");
            assert_eq!(p, Page::new(), "{start:?}");
        }
        for left in 0..WARN_BELOW {
            let mut p = Page::new();
            assert_eq!(p.press(short(LogicalButton::Select), NONE, KIND, 0, Ok(left), false), Pressed::Kept(None), "{left}");
            assert_eq!(warning(p, 0), Some(left));
        }
    }

    #[test]
    fn a_start_meets_the_log_then_the_clock_then_its_room() {
        assert_eq!(start_check(None, true, None), Err(Refusal::Log));
        assert_eq!(start_check(None, false, None), Err(Refusal::Log));
        assert_eq!(start_check(Some(3), false, None), Err(Refusal::Clock));
        assert_eq!(start_check(Some(3), true, None), Ok(3));
    }

    #[test]
    fn the_last_half_hour_warns_in_minutes_rounded_up() {
        assert_eq!(LOW_S, 1_800);
        assert_eq!([u32::MAX, 1_801].map(full_in), [None; 2]);
        assert_eq!([1_800, 1_741, 1_740, 61, 60, 1, 0].map(full_in), [30, 30, 29, 2, 1, 1, 0].map(Some));
    }

    #[test]
    fn a_press_in_the_dark_leaves_an_end_to_be_seen() {
        let unseen = Notice::Unseen(EndedBy::Cut);
        assert_eq!([false, true].map(|lit| unseen.pressed(lit, 9_000, Some(1_000))), [unseen, Notice::Seen]);
        assert_eq!([Notice::Open, unseen, Notice::Seen].map(Notice::unseen), [None, Some(EndedBy::Cut), None]);
        for other in [Notice::Open, Notice::Seen] {
            assert_eq!(other.pressed(true, 9_000, Some(1_000)), other);
        }
    }

    /// A button held for `samples` from `from_ms`, each press lighting the face: what is left of an
    /// end up since boot.
    fn held_over_an_end(down: PhysicalButton, mut lit: bool, from_ms: u64, samples: u32) -> (Notice, u32) {
        let (mut hold, mut told, mut left, mut given) = (Hold::default(), Told::new(), Notice::Unseen(EndedBy::Full), 0);
        told.up(left, 0);
        hold.sample(0, WearOrientation::LeftWrist, 0, lit, |_| true, |_| true);
        for n in 0..samples {
            let now = from_ms + u64::from(n) * SAMPLE_MS;
            let (came, pushed) = hold.sample(1 << down.index(), WearOrientation::LeftWrist, now, lit, |from| from == from_ms, |_| true);
            if matches!(came, Sampled::Press(_) | Sampled::Repeat(_)) {
                (lit, given) = (true, given + 1);
                left = told.pressed(left, Taker::Workout, pages::Page::Workout, pushed).unwrap_or(left);
            }
        }
        (left, given)
    }

    #[test]
    fn a_hold_begun_in_the_dark_leaves_an_end_to_be_seen_though_its_press_lights_the_face() {
        for role in [LogicalButton::Up, LogicalButton::Down, LogicalButton::Back] {
            let button = WearOrientation::LeftWrist.button_for(role);
            let (left, given) = held_over_an_end(button, false, 9_000, COUNTDOWN_SAMPLES - 1);
            assert!(given > 1, "{role:?} gives more than its press");
            assert_eq!(left, Notice::Unseen(EndedBy::Full), "{role:?}");
            assert_eq!(held_over_an_end(button, true, 9_000, 1), (Notice::Seen, 1), "{role:?}");
        }
    }

    #[test]
    fn a_hold_begun_before_an_end_could_be_read_leaves_it_as_it_scrolls() {
        let down = WearOrientation::LeftWrist.button_for(LogicalButton::Down);
        let (left, given) = held_over_an_end(down, true, 0, COUNTDOWN_SAMPLES - 1);
        assert!(given > 1);
        assert_eq!(left, Notice::Unseen(EndedBy::Full));
    }

    #[test]
    fn a_press_on_the_page_that_says_an_end_only_sees_it() {
        let (unseen, mut told) = (Notice::Unseen(EndedBy::Cut), Told::new());
        let read = Pushed::at(1_000 + READ_MS, true);
        let workout = |told: Told, notice| told.pressed(notice, Taker::Workout, pages::Page::Workout, read);
        assert_eq!(workout(told, unseen), Some(unseen), "not up yet, and still the page's");
        assert_eq!((told.up(unseen, 1_000), told.up(unseen, 9_000)), (Some(EndedBy::Cut), Some(EndedBy::Cut)));
        assert_eq!(workout(told, unseen), Some(Notice::Seen), "up since the first");
        assert_eq!(told.pressed(unseen, Taker::Pages, pages::Page::Workout, read), Some(Notice::Seen), "a held Back");
        assert_eq!(told.pressed(unseen, Taker::Nobody, pages::Page::Workout, read), None);
        assert_eq!(told.pressed(unseen, Taker::Pages, pages::Page::Face, read), None);
        for other in [Notice::Open, Notice::Seen] {
            assert_eq!(workout(told, other), None);
        }
        told.away();
        assert_eq!(workout(told, unseen), Some(unseen));
        told.up(unseen, 1_000);
        assert_eq!(told.up(Notice::Seen, 2_000), None);
        assert_eq!(told, Told::new());
    }

    #[test]
    fn an_end_to_be_seen_takes_every_press_as_its_button_goes_down_and_starts_nothing() {
        let unseen = Notice::Unseen(EndedBy::Lost);
        for button in LogicalButton::ALL {
            assert_eq!(Page::new().at_once(button, unseen, NONE, KIND, 0, ROOM, true), Some(true), "{button:?}");
        }
        assert_eq!([unseen, Notice::Open, Notice::Seen].map(|n| Page::new().ready(NONE, n)), [false, true, true]);
    }

    #[test]
    fn a_press_made_before_an_end_could_be_read_leaves_it_to_be_seen() {
        let unseen = Notice::Unseen(EndedBy::Full);
        assert_eq!(unseen.pressed(true, 9_000, None), unseen, "not up yet");
        assert_eq!(unseen.pressed(true, 900, Some(1_000)), unseen, "made before it");
        assert_eq!(unseen.pressed(true, 999 + READ_MS, Some(1_000)), unseen);
        assert_eq!(unseen.pressed(true, 1_000 + READ_MS, Some(1_000)), Notice::Seen);
    }

    #[test]
    fn a_recording_open_at_boot_was_cut_unless_its_end_is_known() {
        for cut in [Ending::Open, Ending::ClosedAfterReset] {
            assert_eq!(Notice::default().at_boot(Some(cut)), Notice::Unseen(EndedBy::Cut));
            for known in [Notice::Unseen(EndedBy::Full), Notice::Unseen(EndedBy::Cut), Notice::Seen] {
                assert_eq!(known.at_boot(Some(cut)), known);
            }
        }
        for other in [None, Some(Ending::Stopped), Some(Ending::Cut)] {
            assert_eq!(Notice::default().at_boot(other), Notice::Open);
        }
    }

    #[test]
    fn an_end_that_lost_some_says_so_whatever_ended_it() {
        for why in [None, Some(EndedBy::Full), Some(EndedBy::Lost)] {
            assert_eq!(Notice::ended(why, true), Notice::Unseen(EndedBy::Lost));
        }
        assert_eq!(Notice::ended(Some(EndedBy::Full), false), Notice::Unseen(EndedBy::Full));
        assert_eq!(Notice::ended(None, false), Notice::Seen);
    }

    #[test]
    fn fewer_than_five_warns() {
        assert_eq!(WARN_BELOW, 5);
        assert!(warns(0));
        assert!(warns(4));
        assert!(!warns(5));
    }

    #[test]
    fn a_pause_is_resumed_from_the_menu_and_changes_its_rows() {
        let mut p = Page::new();
        let select = short(LogicalButton::Select);
        p.press(select, ID, KIND, 0, ROOM, false);
        p.press(short(LogicalButton::Down), ID, KIND, 0, ROOM, false);
        assert_eq!(p.press(select, ID, KIND, 0, ROOM, false), Pressed::Kept(Some(Act::Pause)));
        let paused = &Activity { paused: true, ..*KIND };
        p.press(select, ID, paused, 0, ROOM, false);
        assert_eq!(p.press(select, ID, paused, 0, ROOM, false), Pressed::Kept(Some(Act::Resume)), "first, to be quick");
    }

    #[test]
    fn a_run_has_no_screen_there_is_nothing_for() {
        let run = Activity { laps: false, route: false, ..of(Kind::Running) };
        let shown = |a: &Activity| crate::app::shown(a).map(|id| id.0).collect::<std::vec::Vec<_>>();
        assert_eq!(shown(&run), [RUN, LAP, HEART, WHOLE, CLOCK].map(|id| id.0));
        assert_eq!(shown(&Activity { heart: false, ..run }), [RUN, LAP, WHOLE, CLOCK].map(|id| id.0));
        assert_eq!(shown(&Activity { heart: false, far: false, ..run }), [RUN, LAP, CLOCK].map(|id| id.0));
        assert_eq!(shown(&Activity { laps: true, ..run }), [RUN, LAP, LAPS, HEART, WHOLE, CLOCK].map(|id| id.0));
        let mut screens = crate::screens::Screens::default();
        screens.set(Kind::Running, &[ROUTE, HEART, RUN]);
        let theirs = Activity { route: true, chosen: screens.list(Kind::Running), ..run };
        assert_eq!(shown(&theirs), [ROUTE, HEART, RUN].map(|id| id.0));
        assert_eq!(shown(&Activity { route: false, ..theirs }), [HEART, RUN].map(|id| id.0), "without what there is nothing for");
        screens.set(Kind::Running, &[ROUTE]);
        let only = Activity { chosen: screens.list(Kind::Running), ..run };
        assert_eq!(shown(&only), [RUN.0], "and its first while there is nothing for any chosen");
        screens.set(Kind::Running, &[LAPS]);
        let laps = Activity { chosen: screens.list(Kind::Running), ..run };
        assert_eq!((shown(&laps), shown(&Activity { laps: true, ..laps })), (std::vec![RUN.0], std::vec![RUN.0, LAPS.0]), "which the first lap leaves up");
        assert_eq!(shown(&Activity { route: true, ..run }), [RUN, LAP, HEART, WHOLE, ROUTE, CLOCK].map(|id| id.0));
    }

    #[test]
    fn a_timer_leaves_its_pauses_out() {
        let mut t = Timer::default();
        assert_eq!(t.runs_s(60), 60);
        t.pause(60);
        t.pause(70);
        assert_eq!((t.paused(), t.runs_s(500)), (true, 60));
        t.resume(500);
        t.resume(600);
        assert_eq!((t.paused(), t.runs_s(510)), (false, 70));
    }

    #[test]
    fn a_run_laps_itself_each_kilometre_from_the_last_lap() {
        let mut laps = Laps::default();
        let [run, walk, cardio] = [Kind::Running, Kind::Walking, Kind::Cardio].map(|kind| Plan::new(kind, true).with_auto_lap(true));
        assert!(!laps.ends_itself(run, 999) && laps.ends_itself(run, 1_002));
        assert!(!laps.ends_itself(walk, 999) && laps.ends_itself(walk, 1_002));
        assert!(!laps.ends_itself(cardio, 5_000));
        laps.mark(330, 1_002, LapBy::Distance);
        assert_eq!((laps.last_s(), laps.under_way_m(1_100)), (Some(330), 100));
        laps.mark(400, 1_200, LapBy::Wearer);
        assert!(!laps.ends_itself(run, 2_199) && laps.ends_itself(run, 2_200));
        laps.mark(900, 4_250, LapBy::Distance);
        assert_eq!(laps.under_way_m(4_250), 50, "one lap for a gap of more than one kilometre");
    }

    #[test]
    fn a_run_of_ten_kilometres_has_ten_laps() {
        let run = Plan::new(Kind::Running, true).with_auto_lap(true);
        for m_s in 2..=7 {
            let mut laps = Laps::default();
            for s in 0..=10_000_u32.div_ceil(m_s) {
                if laps.ends_itself(run, s * m_s) {
                    laps.mark(s, s * m_s, LapBy::Distance);
                }
            }
            assert_eq!(laps.marked, 10, "{m_s} m/s");
        }
    }

    #[test]
    fn a_run_that_does_not_lap_itself_has_only_the_wearers_laps() {
        let mut run = Progress::new(Plan::new(Kind::Running, true));
        for s in 1..=2_000 {
            assert!(!run.laps_itself(s * 3), "{s}");
            if s % 700 == 0 {
                run.lap(s, s * 3, LapBy::Wearer);
            }
        }
        let laps = run.laps();
        assert_eq!((laps.marked, laps.last_s(), laps.under_way_m(6_000)), (2, Some(700), 1_800));
    }

    #[test]
    fn zones_are_tenths_of_the_highest() {
        assert_eq!([0, 113, 114, 133, 152, 170, 171, 250].map(|bpm| zone(bpm, 190)), [1, 1, 2, 3, 4, 4, 5, 5]);
    }

    /// What a finished workout came to shows until a press, which leaves the page: Select pressed
    /// again does not start another.
    #[test]
    fn a_workout_that_ends_with_its_page_up_says_what_it_came_to() {
        let ended = finishing(0).following(OVER);
        assert_eq!((ended.ended(NONE), ended.ended(Recorded::Now(8)), Page::new().ended(NONE)), (Some(CAME), None, None));
        for button in LogicalButton::ALL {
            for long in [false, true] {
                let mut p = ended;
                let came = if (button, long) == (LogicalButton::Back, true) { Pressed::Pages } else { Pressed::Leaves };
                assert_eq!(p.press(Press { button, long }, NONE, KIND, 1, ROOM, false), came, "{button:?} {long}");
                assert_eq!(p, Page::new());
            }
        }
        let mut left = finishing(0);
        left.left();
        assert_eq!(left.following(ID).ended(OVER), Some(CAME), "even from the face, once back on the page");
    }

    /// Paused from the console with the menu open on Pause, a Select opens the menu again and does
    /// not finish, though Finish now has Pause's place.
    #[test]
    fn a_menu_changed_under_the_wearer_finishes_nothing() {
        let mut p = Page::new();
        let select = short(LogicalButton::Select);
        p.press(select, ID, KIND, 0, ROOM, false);
        p.press(short(LogicalButton::Down), ID, KIND, 0, ROOM, false);
        let paused = &Activity { paused: true, ..*KIND };
        assert_eq!(p.press(select, ID, paused, 1, ROOM, false), Pressed::Kept(None));
        assert_eq!(p.visit(ID).unwrap().up(paused, 1).unwrap().row, Some(0));
    }

    /// Back as the kilometre turns, or twice in one second or one pause, marks one lap.
    #[test]
    fn a_lap_of_no_time_is_not_marked() {
        let mut p = Progress::new(Plan::new(Kind::Running, true));
        assert!(p.lap_just_began(0) && !p.lap_just_began(1));
        p.lap(300, 1_000, LapBy::Distance);
        assert!(p.lap_just_began(300) && !p.lap_just_began(301));
        p.pause(310);
        assert!(!p.lap_just_began(400));
        p.lap(400, 1_020, LapBy::Wearer);
        assert!(p.lap_just_began(500));
    }

    #[test]
    fn a_lap_is_timed_as_its_button_went_down() {
        let mut p = Page::new();
        assert_eq!(p.press(short(LogicalButton::Back), ID, KIND, 5_400, ROOM, false), Pressed::Kept(Some(Act::Lap(5_400))));
    }

    /// Screens, the menu's rows and the menu itself come as the button goes down; a lap, a pause,
    /// a finish and a start wait for the release, as does a Select whose hold is the route's.
    #[test]
    fn only_a_press_that_asks_something_of_the_recording_waits() {
        use LogicalButton::{Back, Down, Select, Up};
        let running = Page::new().following(ID);
        let quick = |p: Page, b, id, start, route| p.at_once(b, Notice::Seen, id, KIND, 0, start, route);
        for button in [Up, Down, Select] {
            assert_eq!(quick(running, button, ID, ROOM, false), Some(true), "{button:?}");
        }
        assert_eq!(quick(running, Back, ID, ROOM, false), Some(false), "a lap");
        let menu = finishing(0);
        assert_eq!([Up, Down, Back, Select].map(|b| quick(menu, b, ID, ROOM, false)), [Some(true), Some(true), Some(true), Some(false)]);

        let ready = Page::new();
        assert_eq!([Up, Down, Back].map(|b| quick(ready, b, NONE, ROOM, true)), [Some(true), Some(true), None], "the other row, and the pages' Back");
        assert_eq!([Back, Select].map(|b| quick(Page::Ready { start: Start::Untried, on_set_up: true }, b, NONE, ROOM, true)), [None; 2], "the pages'");
        assert_eq!(quick(ready, Select, NONE, ROOM, false), Some(false), "a start");
        assert_eq!(quick(ready, Select, NONE, Err(Refusal::Rower(RowerState::Unselected)), false), Some(true), "the picker");
        assert_eq!(quick(ready, Select, NONE, Err(Refusal::Rower(RowerState::Unselected)), true), Some(false), "its hold is the route's");
        assert_eq!(quick(ready, Select, NONE, LITTLE, false), Some(true), "a warning");

        let ended = running.following(OVER);
        assert_eq!(ended.ended(NONE), Some(CAME));
        assert_eq!([Up, Down, Back, Select].map(|b| quick(ended, b, NONE, ROOM, true)), [Some(true); 4], "out of it");
    }
}
