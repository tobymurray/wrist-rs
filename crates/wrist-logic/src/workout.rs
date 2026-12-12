//! The workout page's state: what a press on it does, why a start would be refused, the warning
//! a start gives once the log has room for only a few more, and the stop it asks the wearer to
//! confirm, each tied to the recording it was asked of.

use crate::pages::{Button, Press};

/// How long the stop's confirmation or a start's warning waits for Select, once the Select that
/// asked is let go, before it is taken as no.
pub const CONFIRM_MS: u64 = 10_000;

/// With room for fewer workouts than this, a start warns first.
pub const WARN_BELOW: u32 = 5;

/// The newest workouts whose sizes judge the room left.
pub const RECENT: usize = 4;

/// The sizes of the newest workouts, in the log's entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    sizes: [u32; RECENT],
    kept: usize,
}

impl Recent {
    #[must_use]
    pub const fn new() -> Self {
        Self { sizes: [0; RECENT], kept: 0 }
    }

    /// A workout newer than those kept, `entries` in size: the oldest kept goes once there are
    /// [`RECENT`].
    pub fn push(&mut self, entries: u32) {
        self.sizes.rotate_left(1);
        if let Some(newest) = self.sizes.last_mut() {
            *newest = entries;
        }
        self.kept = self.kept.saturating_add(1).min(RECENT);
    }

    /// Workouts that `headroom` entries hold, each the mean of those kept rounded up, or
    /// `typical` with none kept.
    #[must_use]
    pub fn room_left(&self, headroom: u32, typical: u32) -> u32 {
        let kept = self.sizes.get(RECENT.saturating_sub(self.kept)..).unwrap_or_default();
        let mean = match u64::try_from(kept.len()) {
            Ok(n @ 1..) => {
                let sum: u64 = kept.iter().map(|&s| u64::from(s)).sum();
                u32::try_from(sum.div_ceil(n)).unwrap_or(u32::MAX)
            }
            _ => typical,
        };
        headroom.checked_div(mean).unwrap_or(u32::MAX)
    }
}

/// Whether a start with room for `left` more warns first.
#[must_use]
pub const fn warns(left: u32) -> bool {
    left < WARN_BELOW
}

/// What the page asks of the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Start,
    Lap,
    /// Stop the recording with this id.
    Stop(u32),
}

/// What a press on the page did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    /// Nothing here: the press moves between pages as on any other.
    Pages,
    /// Kept by the page, the pages staying put, and the act it asks for, if any.
    Kept(Option<Act>),
}

/// Why a start is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The clock is not set.
    Clock,
    /// The log is not mounted, or failed the start.
    Log,
}

/// Why a start would be refused now: the log not mounted, or the clock not set.
#[must_use]
pub const fn refusal(mounted: bool, clock_set: bool) -> Option<Refusal> {
    match (mounted, clock_set) {
        (false, _) => Some(Refusal::Log),
        (true, false) => Some(Refusal::Clock),
        (true, true) => None,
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

/// The stop's confirmation, or a start's warning.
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
    /// None recording, and the warning a start gave.
    Ready { tried: Tried, warned: Asked },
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
        Self::Ready { tried: Tried::No, warned: Asked::No }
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
            (Self::Ready { .. }, Some(Refusal::Log)) => Self::Ready { tried: Tried::LogFailed, warned: Asked::No },
            (Self::Ready { .. }, Some(Refusal::Clock)) => Self::Ready { tried: Tried::Refused, warned: Asked::No },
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

    /// A start's warning shown at `now_ms`, `recording` the id being recorded.
    #[must_use]
    pub const fn warning(self, now_ms: u64, recording: Option<u32>) -> bool {
        match self.following(recording) {
            Self::Ready { warned, .. } => warned.showing(now_ms),
            Self::Running { .. } => false,
        }
    }

    /// When "Stop?" or a start's warning stops waiting, once its Select is let go.
    #[must_use]
    pub const fn ends_ms(self) -> Option<u64> {
        match self {
            Self::Running { asked: Asked::Since(at), .. } | Self::Ready { warned: Asked::Since(at), .. } => {
                Some(at.saturating_add(CONFIRM_MS))
            }
            _ => None,
        }
    }

    /// Until when, at `now_ms`, "Stop?" or a start's warning keeps the face lit: its end, or
    /// while its Select is held, at least as long as the wait it would start being let go now.
    #[must_use]
    pub const fn lit_until_ms(self, now_ms: u64, recording: Option<u32>) -> Option<u64> {
        if !self.asking(now_ms, recording) && !self.warning(now_ms, recording) {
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

    /// `press`, made at `now_ms`, on the page with `recording` the id being recorded: while
    /// "Stop?" or a start's warning shows Select stops or starts and any other press only takes
    /// it away, else a long Select asks for the stop, held, and a short one marks a lap, or
    /// starts a workout unless `warn` has it warn first.
    pub fn press(&mut self, press: Press, recording: Option<u32>, now_ms: u64, warn: bool) -> Pressed {
        let select = press.button == Button::Select;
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
                if core::mem::take(warned).showing(now_ms) {
                    return Pressed::Kept((select && !press.long).then_some(Act::Start));
                }
                match (select, press.long, warn) {
                    (true, false, false) => Pressed::Kept(Some(Act::Start)),
                    (true, false, true) => {
                        *warned = Asked::Since(now_ms);
                        Pressed::Kept(None)
                    }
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

    const fn short(button: Button) -> Press {
        Press { button, long: false }
    }

    const fn long(button: Button) -> Press {
        Press { button, long: true }
    }

    fn asked_at(at: u64) -> Page {
        let mut p = Page::new();
        assert_eq!(p.press(long(Button::Select), ID, at, false), Pressed::Kept(None));
        p
    }

    #[test]
    fn select_starts_or_laps_and_other_buttons_move_between_pages() {
        let mut p = Page::new();
        assert_eq!(p.press(short(Button::Select), None, 0, false), Pressed::Kept(Some(Act::Start)));
        assert_eq!(p.press(short(Button::Select), ID, 0, false), Pressed::Kept(Some(Act::Lap)));
        for button in [Button::Up, Button::Down, Button::Back] {
            for recording in [None, ID] {
                assert_eq!(p.press(short(button), recording, 0, false), Pressed::Pages, "{button:?}");
                assert_eq!(p.press(long(button), recording, 0, false), Pressed::Pages, "{button:?}");
            }
        }
        assert_eq!(p.press(long(Button::Select), None, 0, false), Pressed::Pages, "nothing to stop");
        assert!(!p.asking(0, None));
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
        assert_eq!(p.press(short(Button::Select), ID, 3_000 + 9_000, false), Pressed::Kept(Some(Act::Stop(7))));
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
            assert_eq!(p.press(short(Button::Select), ID, 3_000 + after, false), Pressed::Kept(Some(act)), "{after}");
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
        p.press(long(Button::Select), ID, 62_000, false);
        p.press(short(Button::Back), ID, 62_500, false);
        assert_eq!(p.lit_until_ms(62_500, ID), None, "cancelled");
        p.press(long(Button::Select), ID, 63_000, false);
        p.press(short(Button::Select), ID, 63_500, false);
        assert_eq!(p.lit_until_ms(63_500, ID), None, "confirmed");
    }

    #[test]
    fn a_release_alone_asks_nothing() {
        let mut p = Page::new().following(ID);
        p.released(0);
        assert!(!p.asking(0, ID));
        assert_eq!(p.ends_ms(), None);
        assert_eq!(p.press(short(Button::Select), ID, 1, false), Pressed::Kept(Some(Act::Lap)));
    }

    /// Back, any other button, or Select held past a long press takes "Stop?" away and does
    /// nothing else, the page staying.
    #[test]
    fn any_other_press_cancels_and_stays() {
        for press in [short(Button::Back), short(Button::Up), short(Button::Down), long(Button::Back), long(Button::Up), long(Button::Down), long(Button::Select)] {
            for released in [false, true] {
                let mut p = asked_at(0);
                if released {
                    p.released(5);
                }
                assert_eq!(p.press(press, ID, 10, false), Pressed::Kept(None), "{press:?}");
                assert!(!p.asking(10, ID), "{press:?}");
                assert_eq!(p.press(short(Button::Select), ID, 20, false), Pressed::Kept(Some(Act::Lap)), "{press:?}: asked afresh");
            }
        }
    }

    #[test]
    fn an_unanswered_confirmation_times_out_as_no() {
        let mut p = asked_at(0);
        p.released(500);
        assert!(p.asking(500 + CONFIRM_MS - 1, ID));
        assert!(!p.asking(500 + CONFIRM_MS, ID));
        assert_eq!(p.press(short(Button::Select), ID, 500 + CONFIRM_MS, false), Pressed::Kept(Some(Act::Lap)));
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
            assert_eq!(p.press(short(Button::Select), None, 1, false), Pressed::Kept(Some(Act::Start)));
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
        assert_eq!(p.press(short(Button::Select), next, 5_000, false), Pressed::Kept(Some(Act::Lap)));
    }

    #[test]
    fn a_start_is_refused_for_the_log_then_the_clock() {
        assert_eq!(refusal(false, true), Some(Refusal::Log));
        assert_eq!(refusal(false, false), Some(Refusal::Log));
        assert_eq!(refusal(true, false), Some(Refusal::Clock));
        assert_eq!(refusal(true, true), None);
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
        assert_eq!(p.press(short(Button::Select), None, at, true), Pressed::Kept(None));
        p
    }

    /// With little room the first Select warns, starting nothing, and Select within the warning
    /// starts; with room it starts at once.
    #[test]
    fn a_select_with_little_room_warns_and_another_starts() {
        let mut p = warned_at(1_000);
        assert!(p.warning(1_000, None));
        assert!(!p.asking(1_000, None));
        assert_eq!(p.ends_ms(), Some(1_000 + CONFIRM_MS));
        assert_eq!(p.press(short(Button::Select), None, 1_000 + CONFIRM_MS - 1, true), Pressed::Kept(Some(Act::Start)));
        assert!(!p.warning(1_000 + CONFIRM_MS - 1, None), "answered");
        assert_eq!(p.ends_ms(), None);
        let mut q = Page::new();
        assert_eq!(q.press(short(Button::Select), None, 0, false), Pressed::Kept(Some(Act::Start)));
        assert!(!q.warning(0, None));
    }

    /// Unanswered for ten seconds, the warning is taken as no, and the next Select warns again.
    #[test]
    fn an_unanswered_warning_times_out_and_warns_again() {
        let mut p = warned_at(0);
        assert!(p.warning(CONFIRM_MS - 1, None));
        assert!(!p.warning(CONFIRM_MS, None));
        assert_eq!(p.lit_until_ms(CONFIRM_MS, None), None);
        assert_eq!(p.press(short(Button::Select), None, CONFIRM_MS, true), Pressed::Kept(None));
        assert!(p.warning(CONFIRM_MS, None), "warned afresh");
        assert_eq!(p.ends_ms(), Some(2 * CONFIRM_MS));
    }

    /// Any other press takes the warning away and stays; the next Select warns again.
    #[test]
    fn any_other_press_cancels_the_warning_and_stays() {
        for press in [short(Button::Back), short(Button::Up), short(Button::Down), long(Button::Back), long(Button::Up), long(Button::Down), long(Button::Select)] {
            let mut p = warned_at(0);
            assert_eq!(p.press(press, None, 10, true), Pressed::Kept(None), "{press:?}");
            assert!(!p.warning(10, None), "{press:?}");
            assert_eq!(p.press(short(Button::Select), None, 20, true), Pressed::Kept(None), "{press:?}: warned afresh");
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
        assert!(!p.warning(1, ID));
        assert_eq!(p.lit_until_ms(1, ID), None);
        assert_eq!(p.following(ID).following(None), Page::new());
        let mut q = warned_at(0);
        q.tried(None, Some(Refusal::Clock));
        assert!(!q.warning(1, None));
        let mut r = warned_at(0);
        r.tried(None, Some(Refusal::Log));
        assert!(!r.warning(1, None));
        let mut kept = warned_at(0);
        kept.tried(None, None);
        assert!(kept.warning(1, None), "a start refused for being already recording changes nothing");
    }

    #[test]
    fn the_room_left_is_the_headroom_over_the_newest_workouts_mean() {
        let mut r = Recent::new();
        assert_eq!(r.room_left(1_000, 300), 3, "none kept: the typical size");
        assert_eq!(r.room_left(1_000, 0), u32::MAX);
        r.push(100);
        assert_eq!(r.room_left(1_000, 300), 10);
        r.push(201);
        assert_eq!(r.room_left(1_000, 300), 6, "a mean of 150.5 rounded up");
        assert_eq!(r.room_left(150, 300), 0);
        assert_eq!(r.room_left(151, 300), 1);
        for _ in 0..RECENT {
            r.push(50);
        }
        assert_eq!(r.room_left(1_000, 300), 20, "the oldest gone");
        r.push(250);
        assert_eq!(r.room_left(1_000, 300), 10, "the newest four: 50, 50, 50 and 250");
        r.push(0);
        r.push(0);
        r.push(0);
        r.push(0);
        assert_eq!(r.room_left(1_000, 300), u32::MAX, "workouts of no size");
        r.push(u32::MAX);
        r.push(u32::MAX);
        assert_eq!(r.room_left(u32::MAX, 300), 1, "the sum does not overflow");
    }

    #[test]
    fn fewer_than_five_warns() {
        assert_eq!(WARN_BELOW, 5);
        assert!(warns(0));
        assert!(warns(4));
        assert!(!warns(5));
    }
}
