//! The workout page's state: what a press on it does, why a start would be refused, the warning
//! a start gives once the log has room for only a few more, and the stop it asks the wearer to
//! confirm, each tied to the recording it was asked of.

use wrist_workout::Ending;
pub use wrist_workout::Loss;

use crate::pages::{LogicalButton, Press, Target, READ_MS};

/// How long the stop's confirmation or a start's warning waits for Select, once the Select that
/// asked is let go, before it is taken as no.
pub const CONFIRM_MS: u64 = 10_000;

/// With room for fewer workouts than this, a start warns first.
pub const WARN_BELOW: u32 = 5;

/// Whether a start with room for `left` more warns first.
#[must_use]
pub const fn warns(left: u32) -> bool {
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
pub enum Ended {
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
    Unseen(Ended),
    Seen,
}

impl Notice {
    /// After a recording ended by `why`, or by the wearer's stop, the log having `lost` some of it
    /// or not.
    #[must_use]
    pub const fn ended(why: Option<Ended>, lost: bool) -> Self {
        match why {
            _ if lost => Self::Unseen(Ended::Lost),
            Some(why) => Self::Unseen(why),
            None => Self::Seen,
        }
    }

    /// At boot, with how the log's `last` recording ended. If this was lost, a cut told before is
    /// told again.
    #[must_use]
    pub const fn at_boot(self, last: Option<Ending>) -> Self {
        match (self, last) {
            (Self::Open, Some(Ending::Open | Ending::ClosedAfterReset)) => Self::Unseen(Ended::Cut),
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
    pub const fn unseen(self) -> Option<Ended> {
        match self {
            Self::Unseen(why) => Some(why),
            Self::Open | Self::Seen => None,
        }
    }
}

/// What the page asks of the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Retry the PM5 already selected, without opening another scan.
    RetryRower,
    Start,
    Lap,
    /// Stop the recording with this id.
    Stop(u32),
    /// Record a route with the next start, or not, whichever it was not going to.
    Route,
}

/// What a press on the page did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    /// Nothing here: the press moves between pages as on any other.
    Pages,
    /// Kept by the page, the pages staying put, and the act it asks for, if any.
    Kept(Option<Act>),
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

/// A start tried while the page was up, and what it ran into.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tried {
    #[default]
    No,
    /// Refused for a reason [`refusal`] gives while it holds.
    Refused,
    /// The log failed it.
    LogFailed,
}

/// The stop's confirmation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Asked {
    #[default]
    No,
    /// Asked by a Select still held: it waits for as long as that is.
    Held,
    /// The Select that asked was let go at this time.
    Since(u64),
}

impl Asked {
    const fn showing(self, now_ms: u64) -> bool {
        match self {
            Self::No => false,
            Self::Held => true,
            Self::Since(at) => now_ms < at.saturating_add(CONFIRM_MS),
        }
    }
}

/// The workout page's own state, following the recording by its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// None recording, and the warning a start gave: when, and of how many more.
    Ready { tried: Tried, warned: Option<(u64, u32)> },
    /// Recording `id`, and the stop asked of it.
    Running { id: u32, asked: Asked },
}

impl Default for Page {
    fn default() -> Self {
        Self::new()
    }
}

impl Page {
    #[must_use]
    pub const fn new() -> Self {
        Self::Ready { tried: Tried::No, warned: None }
    }

    /// The page as it is with `recording` the id being recorded, if any: a stop asked of another
    /// recording, or a start tried or warned of before one began, goes.
    #[must_use]
    pub const fn following(self, recording: Option<u32>) -> Self {
        match (self, recording) {
            (Self::Running { id, asked }, Some(now)) if id == now => Self::Running { id, asked },
            (_, Some(id)) => Self::Running { id, asked: Asked::No },
            (Self::Ready { tried, warned }, None) => Self::Ready { tried, warned },
            (Self::Running { .. }, None) => Self::new(),
        }
    }

    /// The refusal the page shows, `now` what [`refusal`] gives at this draw.
    #[must_use]
    pub const fn shown(self, now: Option<Refusal>) -> Option<Refusal> {
        match self {
            Self::Ready { tried: Tried::Refused, .. } => now,
            Self::Ready { tried: Tried::LogFailed, .. } => match now {
                Some(r) => Some(r),
                None => Some(Refusal::Log),
            },
            Self::Ready { tried: Tried::No, .. } | Self::Running { .. } => None,
        }
    }

    /// A start tried while recording is still `recording`, refused for `why`, if it was.
    pub fn tried(&mut self, recording: Option<u32>, why: Option<Refusal>) {
        *self = match (self.following(recording), why) {
            (Self::Ready { .. }, Some(Refusal::Log)) => Self::Ready { tried: Tried::LogFailed, warned: None },
            (Self::Ready { .. }, Some(Refusal::Clock | Refusal::Rower(_))) => {
                Self::Ready { tried: Tried::Refused, warned: None }
            }
            (page, _) => page,
        };
    }

    /// "Stop?" shown at `now_ms`, `recording` the id being recorded.
    #[must_use]
    pub const fn asking(self, now_ms: u64, recording: Option<u32>) -> bool {
        match self.following(recording) {
            Self::Running { asked, .. } => asked.showing(now_ms),
            Self::Ready { .. } => false,
        }
    }

    /// The room for more that a start's warning shown at `now_ms` gives, `recording` the id
    /// being recorded.
    #[must_use]
    pub const fn warning(self, now_ms: u64, recording: Option<u32>) -> Option<u32> {
        match self.following(recording) {
            Self::Ready { warned: Some((at, left)), .. } if Asked::Since(at).showing(now_ms) => Some(left),
            _ => None,
        }
    }

    /// When "Stop?" or a start's warning stops waiting, once its Select is let go.
    #[must_use]
    pub const fn ends_ms(self) -> Option<u64> {
        match self {
            Self::Running { asked: Asked::Since(at), .. } | Self::Ready { warned: Some((at, _)), .. } => {
                Some(at.saturating_add(CONFIRM_MS))
            }
            _ => None,
        }
    }

    /// Until when, at `now_ms`, "Stop?" or a start's warning keeps the face lit: its end, or
    /// while its Select is held, at least as long as the wait it would start being let go now.
    #[must_use]
    pub const fn lit_until_ms(self, now_ms: u64, recording: Option<u32>) -> Option<u64> {
        if !self.asking(now_ms, recording) && self.warning(now_ms, recording).is_none() {
            return None;
        }
        match self.ends_ms() {
            Some(ends) => Some(ends),
            None => Some(now_ms.saturating_add(CONFIRM_MS)),
        }
    }

    /// Every button let go at `now_ms`: a "Stop?" asked by a held Select starts waiting.
    pub fn released(&mut self, now_ms: u64) {
        if let Self::Running { asked: asked @ Asked::Held, .. } = self {
            *asked = Asked::Since(now_ms);
        }
    }

    /// `press`, made at `now_ms`, on the page with `recording` the id being recorded and `start`
    /// what a start would meet ([`start_check`]): while "Stop?" or a start's warning shows Select
    /// stops or starts and any other press only takes it away, else a long Select asks for the
    /// stop, held, and a short one marks a lap, or starts a workout, warning first with room for
    /// fewer than [`WARN_BELOW`]. A start refused for its rower asks to connect, retry or wait
    /// instead; any other refused start is asked for all the same, for the recorder to say why.
    /// With none recording and `route` offered, a long Select turns the route on or off.
    pub fn press(&mut self, press: Press, recording: Option<u32>, now_ms: u64, start: Result<u32, Refusal>, route: bool) -> Pressed {
        let select = press.button == LogicalButton::Select;
        *self = self.following(recording);
        match self {
            Self::Running { id, asked } => {
                let id = *id;
                let was = core::mem::take(asked);
                if was.showing(now_ms) {
                    return Pressed::Kept((select && !press.long).then_some(Act::Stop(id)));
                }
                match (select, press.long) {
                    (true, false) => Pressed::Kept(Some(Act::Lap)),
                    (true, true) => {
                        *asked = Asked::Held;
                        Pressed::Kept(None)
                    }
                    (false, _) => Pressed::Pages,
                }
            }
            Self::Ready { warned, .. } => {
                if warned.take().is_some_and(|(at, _)| Asked::Since(at).showing(now_ms)) {
                    return Pressed::Kept((select && !press.long).then_some(Act::Start));
                }
                match (select, press.long, start) {
                    (true, false, Err(Refusal::Rower(RowerState::Connecting))) => Pressed::Kept(None),
                    (true, false, Err(Refusal::Rower(RowerState::Failed))) => Pressed::Kept(Some(Act::RetryRower)),
                    (true, false, Err(Refusal::Rower(_))) => Pressed::Opens(Target::Rower),
                    (true, false, Ok(left)) if warns(left) => {
                        *warned = Some((now_ms, left));
                        Pressed::Kept(None)
                    }
                    (true, false, _) => Pressed::Kept(Some(Act::Start)),
                    (true, true, _) if route => Pressed::Kept(Some(Act::Route)),
                    _ => Pressed::Pages,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: Option<u32> = Some(7);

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

    fn asked_at(at: u64) -> Page {
        let mut p = Page::new();
        assert_eq!(p.press(long(LogicalButton::Select), ID, at, ROOM, false), Pressed::Kept(None));
        p
    }

    #[test]
    fn select_starts_or_laps_and_other_buttons_move_between_pages() {
        let mut p = Page::new();
        assert_eq!(p.press(short(LogicalButton::Select), None, 0, ROOM, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(p.press(short(LogicalButton::Select), ID, 0, ROOM, false), Pressed::Kept(Some(Act::Lap)));
        for button in [LogicalButton::Up, LogicalButton::Down, LogicalButton::Back] {
            for recording in [None, ID] {
                assert_eq!(p.press(short(button), recording, 0, ROOM, false), Pressed::Pages, "{button:?}");
                assert_eq!(p.press(long(button), recording, 0, ROOM, false), Pressed::Pages, "{button:?}");
            }
        }
        assert_eq!(p.press(long(LogicalButton::Select), None, 0, ROOM, false), Pressed::Pages, "nothing to stop");
        assert!(!p.asking(0, None));
    }

    /// A page that offers a route turns it on or off with a long Select while none is recorded,
    /// and only then; a warning showing takes the press as no.
    #[test]
    fn a_long_select_turns_the_route_on_or_off_before_a_start() {
        let mut p = Page::new();
        let select = long(LogicalButton::Select);
        assert_eq!(p.press(select, None, 0, ROOM, true), Pressed::Kept(Some(Act::Route)));
        assert_eq!(p.press(select, None, 0, ROOM, true), Pressed::Kept(Some(Act::Route)));
        assert_eq!(p.press(long(LogicalButton::Back), None, 0, ROOM, true), Pressed::Pages);
        assert_eq!(p.press(select, ID, 0, ROOM, true), Pressed::Kept(None), "asks for the stop");
        let mut p = Page::new();
        assert_eq!(p.press(short(LogicalButton::Select), None, 0, LITTLE, true), Pressed::Kept(None));
        assert_eq!(p.press(select, None, 1, LITTLE, true), Pressed::Kept(None), "the warning taken as no");
        assert_eq!(p.press(select, None, 2, LITTLE, true), Pressed::Kept(Some(Act::Route)));
    }

    #[test]
    fn missing_rower_opens_connection_picker_but_a_running_row_keeps_its_controls() {
        let mut page = Page::new();
        for state in [RowerState::Unselected, RowerState::RadioOff] {
            assert_eq!(page.press(short(LogicalButton::Select), None, 0, Err(Refusal::Rower(state)), false), Pressed::Opens(Target::Rower));
        }
        assert_eq!(page.warning(0, None), None);
        assert_eq!(page.press(short(LogicalButton::Select), ID, 1, Err(Refusal::Rower(RowerState::Unselected)), false), Pressed::Kept(Some(Act::Lap)));
        assert_eq!(page.press(long(LogicalButton::Select), ID, 2, Err(Refusal::Rower(RowerState::Unselected)), false), Pressed::Kept(None));
        assert!(page.asking(2, ID));
    }

    #[test]
    fn pending_connection_does_not_start_or_rescan_and_failure_retries_the_selection() {
        let mut page = Page::new();
        for now in [0, 100, 1_000, 10_000] {
            assert_eq!(page.press(short(LogicalButton::Select), None, now, Err(Refusal::Rower(RowerState::Connecting)), false), Pressed::Kept(None));
        }
        assert_eq!(page.press(short(LogicalButton::Select), None, 11_000, Err(Refusal::Rower(RowerState::Failed)), false), Pressed::Kept(Some(Act::RetryRower)));
        assert_eq!(page.press(short(LogicalButton::Select), None, 12_000, ROOM, false), Pressed::Kept(Some(Act::Start)));
        for why in [Refusal::Rower(RowerState::Connecting), Refusal::Rower(RowerState::Failed)] {
            assert_eq!(page.press(short(LogicalButton::Select), ID, 13_000, Err(why), false), Pressed::Kept(Some(Act::Lap)));
            assert_eq!(page.press(long(LogicalButton::Select), ID, 14_000, Err(why), false), Pressed::Kept(None));
            assert_eq!(page.press(short(LogicalButton::Select), ID, 15_000, Err(why), false), Pressed::Kept(Some(Act::Stop(7))));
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
    fn a_long_select_asks_and_select_confirms_the_stop() {
        let mut p = asked_at(1_000);
        assert!(p.asking(1_000, ID));
        assert!(p.asking(u64::MAX, ID), "while held");
        assert_eq!(p.ends_ms(), None, "no time out while held");
        p.released(3_000);
        assert_eq!(p.ends_ms(), Some(3_000 + CONFIRM_MS));
        p.released(5_000);
        assert_eq!(p.ends_ms(), Some(3_000 + CONFIRM_MS), "only the first release starts the wait");
        assert_eq!(p.press(short(LogicalButton::Select), ID, 3_000 + 9_000, ROOM, false), Pressed::Kept(Some(Act::Stop(7))));
        assert!(!p.asking(3_000 + 9_000, ID));
        assert_eq!(p.ends_ms(), None);
    }

    /// Held 3 s, let go, then Select made 9 s later stops, and 10 s later laps.
    #[test]
    fn the_wait_is_ten_seconds_from_the_release() {
        assert_eq!(CONFIRM_MS, 10_000);
        for (after, act) in [(CONFIRM_MS - 1_000, Act::Stop(7)), (CONFIRM_MS - 1, Act::Stop(7)), (CONFIRM_MS, Act::Lap)] {
            let mut p = asked_at(1_000);
            p.released(3_000);
            assert_eq!(p.asking(3_000 + after, ID), act == Act::Stop(7), "{after}");
            assert_eq!(p.press(short(LogicalButton::Select), ID, 3_000 + after, ROOM, false), Pressed::Kept(Some(act)), "{after}");
        }
    }

    #[test]
    fn the_light_follows_the_confirmation() {
        let mut p = Page::new();
        assert_eq!(p.lit_until_ms(0, ID), None, "nothing asked");
        p = asked_at(1_000);
        assert_eq!(p.lit_until_ms(1_000, ID), Some(1_000 + CONFIRM_MS));
        assert_eq!(p.lit_until_ms(60_000, ID), Some(60_000 + CONFIRM_MS), "still held");
        assert_eq!(p.lit_until_ms(60_000, None), None, "the recording ended");
        p.released(61_000);
        assert_eq!(p.lit_until_ms(61_000, ID), Some(61_000 + CONFIRM_MS));
        assert_eq!(p.lit_until_ms(61_000 + CONFIRM_MS - 1, ID), Some(61_000 + CONFIRM_MS));
        assert_eq!(p.lit_until_ms(61_000 + CONFIRM_MS, ID), None, "timed out");
        p.press(long(LogicalButton::Select), ID, 62_000, ROOM, false);
        p.press(short(LogicalButton::Back), ID, 62_500, ROOM, false);
        assert_eq!(p.lit_until_ms(62_500, ID), None, "cancelled");
        p.press(long(LogicalButton::Select), ID, 63_000, ROOM, false);
        p.press(short(LogicalButton::Select), ID, 63_500, ROOM, false);
        assert_eq!(p.lit_until_ms(63_500, ID), None, "confirmed");
    }

    #[test]
    fn a_release_alone_asks_nothing() {
        let mut p = Page::new().following(ID);
        p.released(0);
        assert!(!p.asking(0, ID));
        assert_eq!(p.ends_ms(), None);
        assert_eq!(p.press(short(LogicalButton::Select), ID, 1, ROOM, false), Pressed::Kept(Some(Act::Lap)));
    }

    /// Back, any other button, or Select held past a long press takes "Stop?" away and does
    /// nothing else, the page staying.
    #[test]
    fn any_other_press_cancels_and_stays() {
        for press in [short(LogicalButton::Back), short(LogicalButton::Up), short(LogicalButton::Down), long(LogicalButton::Back), long(LogicalButton::Up), long(LogicalButton::Down), long(LogicalButton::Select)] {
            for released in [false, true] {
                let mut p = asked_at(0);
                if released {
                    p.released(5);
                }
                assert_eq!(p.press(press, ID, 10, ROOM, false), Pressed::Kept(None), "{press:?}");
                assert!(!p.asking(10, ID), "{press:?}");
                assert_eq!(p.press(short(LogicalButton::Select), ID, 20, ROOM, false), Pressed::Kept(Some(Act::Lap)), "{press:?}: asked afresh");
            }
        }
    }

    #[test]
    fn an_unanswered_confirmation_times_out_as_no() {
        let mut p = asked_at(0);
        p.released(500);
        assert!(p.asking(500 + CONFIRM_MS - 1, ID));
        assert!(!p.asking(500 + CONFIRM_MS, ID));
        assert_eq!(p.press(short(LogicalButton::Select), ID, 500 + CONFIRM_MS, ROOM, false), Pressed::Kept(Some(Act::Lap)));
    }

    /// A recording that ended while asked, by the console or a full log, leaves nothing to confirm.
    #[test]
    fn a_recording_ended_meanwhile_takes_the_confirmation_away() {
        for released in [false, true] {
            let mut p = asked_at(0);
            if released {
                p.released(1);
            }
            assert!(!p.asking(1, None));
            assert_eq!(p.press(short(LogicalButton::Select), None, 1, ROOM, false), Pressed::Kept(Some(Act::Start)));
        }
    }

    /// Stopped from the console while "Stop?" waits, and a new recording started within its
    /// wait: the new one is not asked, and Select laps it.
    #[test]
    fn a_stop_question_does_not_outlive_its_recording() {
        let mut p = asked_at(1_000);
        p.released(1_500);
        assert!(!p.asking(2_000, None), "stopped at 2 s");
        let next = Some(8);
        assert!(!p.asking(4_000, next), "started again at 3.5 s");
        assert_eq!(p.lit_until_ms(4_000, next), None);
        assert_eq!(p.press(short(LogicalButton::Select), next, 5_000, ROOM, false), Pressed::Kept(Some(Act::Lap)));
    }

    #[test]
    fn a_start_is_refused_for_the_log_then_the_clock() {
        assert_eq!(refusal(false, true, None), Some(Refusal::Log));
        assert_eq!(refusal(false, false, None), Some(Refusal::Log));
        assert_eq!(refusal(true, false, None), Some(Refusal::Clock));
        assert_eq!(refusal(true, true, None), None);
    }

    /// A refusal shows only once a start was tried, and only while it still holds: the clock is
    /// set, and the page says Select starts again.
    #[test]
    fn a_refusal_shown_follows_what_holds_now() {
        let mut p = Page::new();
        assert_eq!(p.shown(Some(Refusal::Clock)), None, "nothing tried");
        p.tried(None, Some(Refusal::Clock));
        assert_eq!(p.shown(Some(Refusal::Clock)), Some(Refusal::Clock));
        assert_eq!(p.shown(None), None, "the clock set since");
        p.tried(None, Some(Refusal::Log));
        assert_eq!(p.shown(None), Some(Refusal::Log), "a failed write is not seen again");
        assert_eq!(p.shown(Some(Refusal::Clock)), Some(Refusal::Clock));
        p.tried(None, None);
        assert_eq!(p.shown(None), Some(Refusal::Log), "a start refused for being already recording changes nothing");
    }

    /// A start that succeeded, from the page or the console, leaves no refusal behind.
    #[test]
    fn a_recording_begun_clears_the_refusal() {
        let mut p = Page::new();
        p.tried(None, Some(Refusal::Clock));
        p.tried(ID, None);
        assert_eq!(p, Page::Running { id: 7, asked: Asked::No });
        assert_eq!(p.following(None).shown(Some(Refusal::Clock)), None, "stopped again: nothing tried");
        let mut q = Page::new();
        q.tried(None, Some(Refusal::Log));
        assert_eq!(q.following(ID).following(None), Page::new());
    }

    fn warned_at(at: u64) -> Page {
        let mut p = Page::new();
        assert_eq!(p.press(short(LogicalButton::Select), None, at, LITTLE, false), Pressed::Kept(None));
        p
    }

    /// With little room the first Select warns, starting nothing, and Select within the warning
    /// starts; with room it starts at once.
    #[test]
    fn a_select_with_little_room_warns_and_another_starts() {
        let mut p = warned_at(1_000);
        assert_eq!(p.warning(1_000, None), Some(4));
        assert!(!p.asking(1_000, None));
        assert_eq!(p.ends_ms(), Some(1_000 + CONFIRM_MS));
        assert_eq!(p.press(short(LogicalButton::Select), None, 1_000 + CONFIRM_MS - 1, LITTLE, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(p.warning(1_000 + CONFIRM_MS - 1, None), None, "answered");
        assert_eq!(p.ends_ms(), None);
        let mut q = Page::new();
        assert_eq!(q.press(short(LogicalButton::Select), None, 0, ROOM, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(q.warning(0, None), None);
    }

    /// Unanswered, the warning is taken as no, and the next Select warns again.
    #[test]
    fn an_unanswered_warning_times_out_and_warns_again() {
        let mut p = warned_at(0);
        assert_eq!(p.warning(CONFIRM_MS - 1, None), Some(4));
        assert_eq!(p.warning(CONFIRM_MS, None), None);
        assert_eq!(p.lit_until_ms(CONFIRM_MS, None), None);
        assert_eq!(p.press(short(LogicalButton::Select), None, CONFIRM_MS, LITTLE, false), Pressed::Kept(None));
        assert_eq!(p.warning(CONFIRM_MS, None), Some(4), "warned afresh");
        assert_eq!(p.ends_ms(), Some(2 * CONFIRM_MS));
    }

    /// Any other press takes the warning away and stays; the next Select warns again.
    #[test]
    fn any_other_press_cancels_the_warning_and_stays() {
        for press in [short(LogicalButton::Back), short(LogicalButton::Up), short(LogicalButton::Down), long(LogicalButton::Back), long(LogicalButton::Up), long(LogicalButton::Down), long(LogicalButton::Select)] {
            let mut p = warned_at(0);
            assert_eq!(p.press(press, None, 10, LITTLE, false), Pressed::Kept(None), "{press:?}");
            assert_eq!(p.warning(10, None), None, "{press:?}");
            assert_eq!(p.press(short(LogicalButton::Select), None, 20, LITTLE, false), Pressed::Kept(None), "{press:?}: warned afresh");
        }
    }

    /// The warning keeps the face lit to its end; a release, as Stop?'s held Select has, changes
    /// nothing.
    #[test]
    fn the_light_follows_the_warning() {
        let mut p = warned_at(2_000);
        assert_eq!(p.lit_until_ms(2_000, None), Some(2_000 + CONFIRM_MS));
        p.released(3_000);
        assert_eq!(p.lit_until_ms(3_000, None), Some(2_000 + CONFIRM_MS));
        assert_eq!(p.lit_until_ms(2_000 + CONFIRM_MS, None), None);
    }

    /// A start from the console while the page warns, or a refusal shown since, takes the warning
    /// away.
    #[test]
    fn a_warning_does_not_outlive_its_start() {
        let p = warned_at(0);
        assert_eq!(p.warning(1, ID), None);
        assert_eq!(p.lit_until_ms(1, ID), None);
        assert_eq!(p.following(ID).following(None), Page::new());
        let mut q = warned_at(0);
        q.tried(None, Some(Refusal::Clock));
        assert_eq!(q.warning(1, None), None);
        let mut r = warned_at(0);
        r.tried(None, Some(Refusal::Log));
        assert_eq!(r.warning(1, None), None);
        let mut kept = warned_at(0);
        kept.tried(None, None);
        assert_eq!(kept.warning(1, None), Some(4), "a start refused for being already recording changes nothing");
    }

    /// The warning shows the room it warned of: room freed while it shows, by an archive or a
    /// remount, neither changes the number nor stops the Select that answers it starting.
    #[test]
    fn a_warning_keeps_the_room_it_warned_of() {
        let mut p = warned_at(0);
        let roomier = Ok(WARN_BELOW + 2);
        assert_eq!(p.warning(5_000, None), Some(4));
        assert_eq!(p.press(short(LogicalButton::Select), None, 5_000, roomier, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(p.warning(5_000, None), None);
    }

    /// With room for at least [`WARN_BELOW`], or a start that will be refused, Select starts at
    /// once and the page never warns; a refused start is the recorder's to explain.
    #[test]
    fn a_page_never_warns_with_room_or_a_refusal() {
        for start in [Ok(WARN_BELOW), Ok(WARN_BELOW + 1), Ok(u32::MAX), Err(Refusal::Clock), Err(Refusal::Log)] {
            let mut p = Page::new();
            assert_eq!(p.press(short(LogicalButton::Select), None, 0, start, false), Pressed::Kept(Some(Act::Start)), "{start:?}");
            assert_eq!(p.warning(0, None), None, "{start:?}");
            assert_eq!(p.lit_until_ms(0, None), None, "{start:?}");
        }
        for left in 0..WARN_BELOW {
            let mut p = Page::new();
            assert_eq!(p.press(short(LogicalButton::Select), None, 0, Ok(left), false), Pressed::Kept(None), "{left}");
            assert_eq!(p.warning(0, None), Some(left));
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
        let unseen = Notice::Unseen(Ended::Cut);
        assert_eq!([false, true].map(|lit| unseen.pressed(lit, 9_000, Some(1_000))), [unseen, Notice::Seen]);
        assert_eq!([Notice::Open, unseen, Notice::Seen].map(Notice::unseen), [None, Some(Ended::Cut), None]);
        for other in [Notice::Open, Notice::Seen] {
            assert_eq!(other.pressed(true, 9_000, Some(1_000)), other);
        }
    }

    #[test]
    fn a_press_made_before_an_end_could_be_read_leaves_it_to_be_seen() {
        let unseen = Notice::Unseen(Ended::Full);
        assert_eq!(unseen.pressed(true, 9_000, None), unseen, "not up yet");
        assert_eq!(unseen.pressed(true, 900, Some(1_000)), unseen, "made before it");
        assert_eq!(unseen.pressed(true, 999 + READ_MS, Some(1_000)), unseen);
        assert_eq!(unseen.pressed(true, 1_000 + READ_MS, Some(1_000)), Notice::Seen);
    }

    #[test]
    fn a_recording_open_at_boot_was_cut_unless_its_end_is_known() {
        for cut in [Ending::Open, Ending::ClosedAfterReset] {
            assert_eq!(Notice::default().at_boot(Some(cut)), Notice::Unseen(Ended::Cut));
            for known in [Notice::Unseen(Ended::Full), Notice::Unseen(Ended::Cut), Notice::Seen] {
                assert_eq!(known.at_boot(Some(cut)), known);
            }
        }
        for other in [None, Some(Ending::Stopped), Some(Ending::Cut)] {
            assert_eq!(Notice::default().at_boot(other), Notice::Open);
        }
    }

    #[test]
    fn an_end_that_lost_some_says_so_whatever_ended_it() {
        for why in [None, Some(Ended::Full), Some(Ended::Lost)] {
            assert_eq!(Notice::ended(why, true), Notice::Unseen(Ended::Lost));
        }
        assert_eq!(Notice::ended(Some(Ended::Full), false), Notice::Unseen(Ended::Full));
        assert_eq!(Notice::ended(None, false), Notice::Seen);
    }

    #[test]
    fn fewer_than_five_warns() {
        assert_eq!(WARN_BELOW, 5);
        assert!(warns(0));
        assert!(warns(4));
        assert!(!warns(5));
    }
}
