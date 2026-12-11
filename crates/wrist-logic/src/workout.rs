//! What a press on the workout page does, and the stop it asks the wearer to confirm.

use crate::pages::{Button, Press};

/// How long the stop's confirmation waits for Select, once the Select that asked is let go,
/// before it is taken as no.
pub const CONFIRM_MS: u64 = 10_000;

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

/// The stop's confirmation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Asked {
    #[default]
    No,
    /// Asked by a Select still held: it waits for as long as that is.
    Held,
    /// The Select that asked was let go at this time.
    Since(u64),
}

/// The workout page's own state: whether a stop waits for its confirmation, and since when.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Confirm {
    asked: Asked,
}

impl Confirm {
    #[must_use]
    pub const fn new() -> Self {
        Self { asked: Asked::No }
    }

    /// The confirmation shown at `now_ms`: asked, not yet answered or timed out, and the
    /// workout still `recording`.
    #[must_use]
    pub const fn asking(self, now_ms: u64, recording: bool) -> bool {
        match self.asked {
            Asked::No => false,
            Asked::Held => recording,
            Asked::Since(at) => recording && now_ms < at.saturating_add(CONFIRM_MS),
        }
    }

    /// When the confirmation waiting stops, once its Select is let go.
    #[must_use]
    pub const fn ends_ms(self) -> Option<u64> {
        match self.asked {
            Asked::Since(at) => Some(at.saturating_add(CONFIRM_MS)),
            Asked::No | Asked::Held => None,
        }
    }

    /// Until when, at `now_ms`, the confirmation keeps the face lit: its end, or while its Select is
    /// held, at least as long as the wait it would start being let go now.
    #[must_use]
    pub const fn lit_until_ms(self, now_ms: u64, recording: bool) -> Option<u64> {
        if !self.asking(now_ms, recording) {
            return None;
        }
        match self.ends_ms() {
            Some(ends) => Some(ends),
            None => Some(now_ms.saturating_add(CONFIRM_MS)),
        }
    }

    /// Every button let go at `now_ms`: a confirmation asked by a held Select starts waiting.
    pub fn released(&mut self, now_ms: u64) {
        if self.asked == Asked::Held {
            self.asked = Asked::Since(now_ms);
        }
    }

    /// `press`, made at `now_ms`, on the page while a workout is `recording` or not: while the
    /// confirmation shows Select stops and any other press only takes it away, else a long
    /// Select asks for it, held, and a short one starts a workout or marks a lap.
    pub fn press(&mut self, press: Press, recording: bool, now_ms: u64) -> Pressed {
        let asking = self.asking(now_ms, recording);
        self.asked = Asked::No;
        if asking {
            return Pressed::Kept((press == Press { button: Button::Select, long: false }).then_some(Act::Stop));
        }
        match (press.button, press.long, recording) {
            (Button::Select, false, false) => Pressed::Kept(Some(Act::Start)),
            (Button::Select, false, true) => Pressed::Kept(Some(Act::Lap)),
            (Button::Select, true, true) => {
                self.asked = Asked::Held;
                Pressed::Kept(None)
            }
            _ => Pressed::Pages,
        }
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

    /// Asked by a long Select, the confirmation stays while it is held, waits from its release, and
    /// Select confirms.
    #[test]
    fn a_long_select_asks_and_select_confirms_the_stop() {
        let mut c = Confirm::default();
        assert_eq!(c.press(long(Button::Select), true, 1_000), Pressed::Kept(None));
        assert!(c.asking(1_000, true));
        assert!(c.asking(u64::MAX, true), "while held");
        assert_eq!(c.ends_ms(), None, "no time out while held");
        c.released(3_000);
        assert_eq!(c.ends_ms(), Some(3_000 + CONFIRM_MS));
        c.released(5_000);
        assert_eq!(c.ends_ms(), Some(3_000 + CONFIRM_MS), "only the first release starts the wait");
        assert_eq!(c.press(short(Button::Select), true, 3_000 + 9_000), Pressed::Kept(Some(Act::Stop)));
        assert!(!c.asking(3_000 + 9_000, true));
        assert_eq!(c.ends_ms(), None);
    }

    /// Held 3 s, let go, then Select made 9 s later stops, and 10 s later laps.
    #[test]
    fn the_wait_is_ten_seconds_from_the_release() {
        assert_eq!(CONFIRM_MS, 10_000);
        for (after, act) in [(CONFIRM_MS - 1_000, Act::Stop), (CONFIRM_MS - 1, Act::Stop), (CONFIRM_MS, Act::Lap)] {
            let mut c = Confirm::default();
            c.press(long(Button::Select), true, 1_000);
            c.released(3_000);
            assert_eq!(c.asking(3_000 + after, true), act == Act::Stop, "{after}");
            assert_eq!(c.press(short(Button::Select), true, 3_000 + after), Pressed::Kept(Some(act)), "{after}");
        }
    }

    /// The light lasts while Select is held and through the wait, and not past the confirmation.
    #[test]
    fn the_light_follows_the_confirmation() {
        let mut c = Confirm::default();
        assert_eq!(c.lit_until_ms(0, true), None, "nothing asked");
        c.press(long(Button::Select), true, 1_000);
        assert_eq!(c.lit_until_ms(1_000, true), Some(1_000 + CONFIRM_MS));
        assert_eq!(c.lit_until_ms(60_000, true), Some(60_000 + CONFIRM_MS), "still held");
        assert_eq!(c.lit_until_ms(60_000, false), None, "the recording ended");
        c.released(61_000);
        assert_eq!(c.lit_until_ms(61_000, true), Some(61_000 + CONFIRM_MS));
        assert_eq!(c.lit_until_ms(61_000 + CONFIRM_MS - 1, true), Some(61_000 + CONFIRM_MS));
        assert_eq!(c.lit_until_ms(61_000 + CONFIRM_MS, true), None, "timed out");
        c.press(short(Button::Back), true, 62_000);
        assert_eq!(c.lit_until_ms(62_000, true), None, "cancelled");
        c.press(long(Button::Select), true, 63_000);
        c.press(short(Button::Select), true, 63_500);
        assert_eq!(c.lit_until_ms(63_500, true), None, "confirmed");
    }

    /// A release with nothing asked starts nothing.
    #[test]
    fn a_release_alone_asks_nothing() {
        let mut c = Confirm::default();
        c.released(0);
        assert!(!c.asking(0, true));
        assert_eq!(c.ends_ms(), None);
        assert_eq!(c.press(short(Button::Select), true, 1), Pressed::Kept(Some(Act::Lap)));
    }

    /// Back, any other button, or Select held again takes the confirmation away and does nothing
    /// else, the page staying.
    #[test]
    fn any_other_press_cancels_and_stays() {
        for press in [short(Button::Back), short(Button::Up), short(Button::Down), long(Button::Back), long(Button::Up), long(Button::Down), long(Button::Select)] {
            for released in [false, true] {
                let mut c = Confirm::default();
                assert_eq!(c.press(long(Button::Select), true, 0), Pressed::Kept(None));
                if released {
                    c.released(5);
                }
                assert_eq!(c.press(press, true, 10), Pressed::Kept(None), "{press:?}");
                assert!(!c.asking(10, true), "{press:?}");
                assert_eq!(c.press(short(Button::Select), true, 20), Pressed::Kept(Some(Act::Lap)), "{press:?}: asked afresh");
            }
        }
    }

    #[test]
    fn an_unanswered_confirmation_times_out_as_no() {
        let mut c = Confirm::default();
        c.press(long(Button::Select), true, 0);
        c.released(500);
        assert!(c.asking(500 + CONFIRM_MS - 1, true));
        assert!(!c.asking(500 + CONFIRM_MS, true));
        assert_eq!(c.press(short(Button::Select), true, 500 + CONFIRM_MS), Pressed::Kept(Some(Act::Lap)));
    }

    /// A recording that ended while asked, by the console or a full log, leaves nothing to confirm.
    #[test]
    fn a_recording_ended_meanwhile_takes_the_confirmation_away() {
        for released in [false, true] {
            let mut c = Confirm::default();
            c.press(long(Button::Select), true, 0);
            if released {
                c.released(1);
            }
            assert!(!c.asking(1, false));
            assert_eq!(c.press(short(Button::Select), false, 1), Pressed::Kept(Some(Act::Start)));
        }
    }
}
