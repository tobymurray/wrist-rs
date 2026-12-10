//! What a press on the workout page does, and the stop it asks the wearer to confirm.

use crate::pages::{Button, Press};

/// How long the stop's confirmation waits for Select before it is taken as no.
pub const CONFIRM_MS: u64 = 5_000;

/// What the page asks of the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Start,
    Lap,
    Stop,
}

/// What a press on the page did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    /// Nothing here: the press moves between pages as on any other.
    Pages,
    /// Kept by the page, the pages staying put, and the act it asks for, if any.
    Kept(Option<Act>),
}

/// The workout page's own state: since when a stop has waited for its confirmation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Confirm {
    asked_at_ms: Option<u64>,
}

impl Confirm {
    #[must_use]
    pub const fn new() -> Self {
        Self { asked_at_ms: None }
    }

    /// The confirmation shown at `now_ms`: asked, not yet answered or timed out, and the
    /// workout still `recording`.
    #[must_use]
    pub const fn asking(self, now_ms: u64, recording: bool) -> bool {
        match self.ends_ms() {
            Some(ends) => recording && now_ms < ends,
            None => false,
        }
    }

    /// When the confirmation waiting stops.
    #[must_use]
    pub const fn ends_ms(self) -> Option<u64> {
        match self.asked_at_ms {
            Some(at) => Some(at.saturating_add(CONFIRM_MS)),
            None => None,
        }
    }

    /// `press` on the page at `now_ms` while a workout is `recording` or not: while the
    /// confirmation shows Select stops and any other press only takes it away, else a long
    /// Select asks for it and a short one starts a workout or marks a lap.
    pub fn press(&mut self, press: Press, recording: bool, now_ms: u64) -> Pressed {
        let asking = self.asking(now_ms, recording);
        self.asked_at_ms = None;
        if asking {
            return Pressed::Kept((press == Press { button: Button::Select, long: false }).then_some(Act::Stop));
        }
        match (press.button, press.long, recording) {
            (Button::Select, false, false) => Pressed::Kept(Some(Act::Start)),
            (Button::Select, false, true) => Pressed::Kept(Some(Act::Lap)),
            (Button::Select, true, true) => {
                self.asked_at_ms = Some(now_ms);
                Pressed::Kept(None)
            }
            _ => Pressed::Pages,
        }
    }

    /// Takes the confirmation away; true if it was showing at `now_ms`.
    pub fn cancel(&mut self, now_ms: u64, recording: bool) -> bool {
        let asking = self.asking(now_ms, recording);
        self.asked_at_ms = None;
        asking
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn short(button: Button) -> Press {
        Press { button, long: false }
    }

    const fn long(button: Button) -> Press {
        Press { button, long: true }
    }

    #[test]
    fn select_starts_or_laps_and_other_buttons_move_between_pages() {
        let mut c = Confirm::default();
        assert_eq!(c.press(short(Button::Select), false, 0), Pressed::Kept(Some(Act::Start)));
        assert_eq!(c.press(short(Button::Select), true, 0), Pressed::Kept(Some(Act::Lap)));
        for button in [Button::Up, Button::Down, Button::Back] {
            for recording in [false, true] {
                assert_eq!(c.press(short(button), recording, 0), Pressed::Pages, "{button:?}");
                assert_eq!(c.press(long(button), recording, 0), Pressed::Pages, "{button:?}");
            }
        }
        assert_eq!(c.press(long(Button::Select), false, 0), Pressed::Pages, "nothing to stop");
        assert!(!c.asking(0, false));
    }

    #[test]
    fn a_long_select_asks_and_select_confirms_the_stop() {
        let mut c = Confirm::default();
        assert_eq!(c.press(long(Button::Select), true, 1_000), Pressed::Kept(None));
        assert!(c.asking(1_000, true));
        assert_eq!(c.ends_ms(), Some(1_000 + CONFIRM_MS));
        assert_eq!(c.press(short(Button::Select), true, 1_000 + CONFIRM_MS - 1), Pressed::Kept(Some(Act::Stop)));
        assert!(!c.asking(1_000 + CONFIRM_MS - 1, true));
        assert_eq!(c.ends_ms(), None);
    }

    /// Back, any other button, or Select held again takes the confirmation away and does nothing
    /// else, the page staying.
    #[test]
    fn any_other_press_cancels_and_stays() {
        for press in [short(Button::Back), short(Button::Up), short(Button::Down), long(Button::Back), long(Button::Up), long(Button::Down), long(Button::Select)] {
            let mut c = Confirm::default();
            assert_eq!(c.press(long(Button::Select), true, 0), Pressed::Kept(None));
            assert_eq!(c.press(press, true, 10), Pressed::Kept(None), "{press:?}");
            assert!(!c.asking(10, true), "{press:?}");
            assert_eq!(c.press(short(Button::Select), true, 20), Pressed::Kept(Some(Act::Lap)), "{press:?}: asked afresh");
        }
    }

    #[test]
    fn an_unanswered_confirmation_times_out_as_no() {
        let mut c = Confirm::default();
        c.press(long(Button::Select), true, 0);
        assert!(c.asking(CONFIRM_MS - 1, true));
        assert!(!c.asking(CONFIRM_MS, true));
        assert_eq!(c.press(short(Button::Select), true, CONFIRM_MS), Pressed::Kept(Some(Act::Lap)));
    }

    /// A recording that ended while asked, by the console or a full log, leaves nothing to confirm.
    #[test]
    fn a_recording_ended_meanwhile_takes_the_confirmation_away() {
        let mut c = Confirm::default();
        c.press(long(Button::Select), true, 0);
        assert!(!c.asking(1, false));
        assert_eq!(c.press(short(Button::Select), false, 1), Pressed::Kept(Some(Act::Start)));
    }

    #[test]
    fn leaving_the_page_cancels() {
        let mut c = Confirm::default();
        assert!(!c.cancel(0, true));
        c.press(long(Button::Select), true, 0);
        assert!(c.cancel(1, true));
        assert!(!c.asking(1, true));
        assert_eq!(c.ends_ms(), None);
    }
}
