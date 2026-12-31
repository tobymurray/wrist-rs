//! The buttons, sampled while one is down: a press as its button goes down where it only moves,
//! else on release ([`Buttons::sample`]), a long press while still held, Up or Down's press
//! repeated while held, and the hold that counts down to a reset into the bootloader.

use crate::pages::{LogicalButton, Press};
use crate::wear::{PhysicalButton, WearOrientation};

/// How often the buttons are sampled while one is down.
pub const SAMPLE_MS: u64 = 50;
/// Samples a button is held for a long press.
pub const LONG_SAMPLES: u32 = 20;
/// Samples a button is held for the reset into the bootloader, far past a long press.
pub const RESET_SAMPLES: u32 = 200;
/// Samples held before the countdown to the reset starts.
pub const COUNTDOWN_SAMPLES: u32 = 140;
const STEP_SAMPLES: u32 = 20;
/// Samples Up or Down is held before it scrolls.
pub const SCROLL_SAMPLES: u32 = 10;
/// Steps a second once it does.
pub const SCROLL_RATE: u32 = 8;
const SECOND_SAMPLES: u32 = 20;
const _: () = assert!(SECOND_SAMPLES as u64 * SAMPLE_MS == 1_000);
/// The most steps a hold gives before the countdown: its press as the button goes down, one as it
/// starts to scroll, and the repeats.
pub const SCROLL_MOST: u32 = 2 + steps(COUNTDOWN_SAMPLES - 1);
const _: () = assert!(SCROLL_SAMPLES < LONG_SAMPLES && SCROLL_RATE <= SECOND_SAMPLES);
const _: () = assert!(LONG_SAMPLES < COUNTDOWN_SAMPLES && COUNTDOWN_SAMPLES < RESET_SAMPLES);
const _: () = assert!(COUNTDOWN_SAMPLES.is_multiple_of(STEP_SAMPLES) && RESET_SAMPLES.is_multiple_of(STEP_SAMPLES));

/// What a sample of the buttons came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sampled {
    Nothing,
    /// A hold began, its press to come later if at all.
    Down,
    Press(Press),
    /// Up or Down still held, its short press given before: the same again.
    Repeat(LogicalButton),
    /// Held on towards the reset: the whole seconds left.
    Countdown(u32),
    /// Let go during the countdown: no press, and no reset.
    Cancelled,
    /// Held long enough to reset into the bootloader.
    Reset,
}

/// How far the hold under way has gone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    /// A release is a press, unless it was given as the button went down.
    #[default]
    Pressing,
    /// Repeating since [`SCROLL_SAMPLES`]. Once stopped, the button is still `given`, and another
    /// is a press of its own.
    Scrolling(LogicalButton),
    /// Given as a long press: its release is nothing.
    Long,
    /// In the countdown to the reset: letting go cancels it.
    Counting,
}

/// The buttons between samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buttons {
    /// Buttons seen released since boot: a stuck-low pin never counts as pressed.
    seen_up: u32,
    held: u32,
    held_for: u32,
    /// Those of `held` whose press was given as they went down: their release is nothing.
    given: u32,
    phase: Phase,
    /// One button alone since the hold began, and free to scroll all along.
    scrolls: bool,
    /// Samples each button has been down.
    down_for: [u32; PhysicalButton::ALL.len()],
    /// Samples the press last given was held before it was given.
    given_after: u32,
    /// Samples since the button of the press last given went down.
    given_down: u32,
}

impl Buttons {
    #[must_use]
    pub const fn new() -> Self {
        Self { seen_up: 0, held: 0, held_for: 0, given: 0, phase: Phase::Pressing, scrolls: false, down_for: [0; PhysicalButton::ALL.len()], given_after: 0, given_down: 0 }
    }

    /// How long before it was given the press last given was made: a short one went down then,
    /// a long one is made as it is given.
    #[must_use]
    pub const fn pressed_ms_ago(&self) -> u64 {
        self.given_after as u64 * SAMPLE_MS
    }

    /// How long before it was given the button of the press last given went down.
    #[must_use]
    pub const fn down_ms_ago(&self) -> u64 {
        self.given_down as u64 * SAMPLE_MS
    }

    /// A button deliberately down: sample again in [`SAMPLE_MS`].
    #[must_use]
    pub const fn held(&self) -> bool {
        self.held != 0
    }

    /// `down` has a bit at each button's [`PhysicalButton::index`]; a press comes out as what its
    /// button means worn as `wear`, but the hold to the reset counts the buttons themselves.
    /// `scrolls`: a held Up or Down repeats, rather than being a long press; once false it is for
    /// the rest of the hold.
    ///
    /// `at_once`: a short press of this button now would only move, and a hold of it, but for
    /// Back's to the face and a scroll, do nothing. It is asked of a button that goes down alone,
    /// whose press is then given at once. The rest of that hold can be over another page, so all
    /// it still gives is the scroll, a held Back and the countdown.
    pub fn sample(&mut self, down: u32, wear: WearOrientation, scrolls: bool, at_once: impl FnOnce(LogicalButton) -> bool) -> Sampled {
        let all = (1u32 << PhysicalButton::ALL.len()) - 1;
        self.seen_up |= !down & all;
        let deliberate = down & self.seen_up;
        let released = self.held & !deliberate & !self.given;
        let began = self.held == 0 && deliberate.is_power_of_two();
        self.given &= deliberate;
        let (phase, down_for) = (self.phase, self.down_for);
        for (i, n) in self.down_for.iter_mut().enumerate() {
            *n = if deliberate & (1 << i) == 0 { 0 } else { n.saturating_add(1) };
        }
        self.scrolls = scrolls && deliberate.is_power_of_two() && (self.held == 0 || (self.scrolls && self.held == deliberate));
        self.held = deliberate;
        self.held_for = if deliberate == 0 { 0 } else { self.held_for.saturating_add(1) };
        if deliberate == 0 {
            self.phase = Phase::Pressing;
            if phase == Phase::Counting {
                return Sampled::Cancelled;
            }
        }
        // A step of the countdown, or the reset, is not put off by another button let go.
        if released != 0 && phase == Phase::Pressing && self.held_for < COUNTDOWN_SAMPLES {
            let Some(button) = chosen(released, wear) else { return Sampled::Nothing };
            self.given_after = down_for[button.index()];
            self.given_down = self.given_after;
            return Sampled::Press(Press { button: wear.map(button), long: false });
        }
        if began {
            if let Some(button) = chosen(deliberate, wear).map(|b| wear.map(b)).filter(|&b| at_once(b)) {
                self.given = deliberate;
                self.given_after = 0;
                self.given_down = 0;
                return Sampled::Press(Press { button, long: false });
            }
        }
        if self.held_for == 1 {
            return Sampled::Down;
        }
        if self.held_for >= RESET_SAMPLES {
            return Sampled::Reset;
        }
        if self.held_for >= COUNTDOWN_SAMPLES && self.held_for.is_multiple_of(STEP_SAMPLES) {
            self.phase = Phase::Counting;
            return Sampled::Countdown((RESET_SAMPLES - self.held_for) / STEP_SAMPLES);
        }
        if let Phase::Scrolling(button) = self.phase {
            if !self.scrolls {
                self.phase = Phase::Pressing;
            } else if steps(self.held_for) > steps(self.held_for - 1) {
                self.given_after = 0;
                return Sampled::Repeat(button);
            }
            return Sampled::Nothing;
        }
        if self.scrolls && self.held_for == SCROLL_SAMPLES && self.phase == Phase::Pressing {
            if let Some(button @ (LogicalButton::Up | LogicalButton::Down)) = chosen(deliberate, wear).map(|b| wear.map(b)) {
                self.phase = Phase::Scrolling(button);
                if core::mem::replace(&mut self.given, deliberate) != 0 {
                    self.given_after = 0;
                    return Sampled::Repeat(button);
                }
                self.given_after = SCROLL_SAMPLES;
                self.given_down = SCROLL_SAMPLES;
                return Sampled::Press(Press { button, long: false });
            }
        }
        // By its own time down: another held before it does not make it long.
        let back = 1 << wear.button_for(LogicalButton::Back).index();
        let due = (0..self.down_for.len()).filter(|&i| self.down_for[i] >= LONG_SAMPLES).map(|i| 1 << i).sum::<u32>();
        let long = chosen(due & (!self.given | back), wear).filter(|_| self.phase == Phase::Pressing);
        if let Some(button) = long {
            self.phase = Phase::Long;
            self.given_after = 0;
            self.given_down = self.down_for[button.index()] - 1;
            return Sampled::Press(Press { button: wear.map(button), long: true });
        }
        Sampled::Nothing
    }
}

/// The buttons, with when the hold under way began and whether the face was lit then.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hold {
    buttons: Buttons,
    from_ms: u64,
    lit: bool,
}

impl Hold {
    /// [`Buttons::held`].
    #[must_use]
    pub const fn held(&self) -> bool {
        self.buttons.held()
    }

    /// [`Buttons::sample`] at `now_ms`, the face `lit` or not, and what a press or a step given was
    /// ([`Pushed`]). `scrolls` is asked of when the hold began, and `at_once` only if it may.
    pub fn sample(&mut self, down: u32, wear: WearOrientation, now_ms: u64, lit: bool, scrolls: impl FnOnce(u64) -> bool, at_once: impl FnOnce(LogicalButton) -> bool) -> (Sampled, Pushed) {
        if !self.held() {
            (self.from_ms, self.lit) = (now_ms, lit);
        }
        let free = scrolls(self.from_ms);
        let sampled = self.buttons.sample(down, wear, free, |button| free && at_once(button));
        let pushed = match sampled {
            Sampled::Repeat(_) => Pushed::step(now_ms),
            _ => Pushed {
                down_ms: now_ms.saturating_sub(self.buttons.down_ms_ago()),
                made_ms: now_ms.saturating_sub(self.buttons.pressed_ms_ago()),
                lit: self.lit,
            },
        };
        (sampled, pushed)
    }
}

/// When a press's button went down, and when the press was made ([`Buttons::pressed_ms_ago`]),
/// which for a long one is after its wait. `lit`: the face was as the hold began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pushed {
    pub down_ms: u64,
    pub made_ms: u64,
    pub lit: bool,
}

impl Pushed {
    /// A press with no hold, the face `lit` or not.
    #[must_use]
    pub const fn at(now_ms: u64, lit: bool) -> Self {
        Self { down_ms: now_ms, made_ms: now_ms, lit }
    }

    /// A hold's next step ([`Sampled::Repeat`]): never `lit`, however the face is by then.
    #[must_use]
    pub const fn step(now_ms: u64) -> Self {
        Self::at(now_ms, false)
    }
}

/// Repeats due `held_for` samples into a hold.
const fn steps(held_for: u32) -> u32 {
    held_for.saturating_sub(SCROLL_SAMPLES) * SCROLL_RATE / SECOND_SAMPLES
}

/// The button a chord counts as: the first of [`LogicalButton::ALL`]'s roles among `buttons`.
fn chosen(buttons: u32, wear: WearOrientation) -> Option<PhysicalButton> {
    LogicalButton::ALL.into_iter().map(|role| wear.button_for(role)).find(|b| buttons & (1 << b.index()) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wear::WearOrientation::{self, Inverted180, LeftWrist, RightWristMirrored};

    const TOP_RIGHT: u32 = 1 << 3;
    const BOTTOM_RIGHT: u32 = 1 << 2;

    fn told(s: Sampled) -> bool {
        !matches!(s, Sampled::Nothing | Sampled::Down)
    }

    /// Samples `down` `n` times, collecting what each came to.
    fn hold(b: &mut Buttons, down: u32, n: u32) -> Vec<Sampled> {
        (0..n).map(|_| b.sample(down, LeftWrist, false, |_| false)).filter(|&s| told(s)).collect()
    }

    fn armed() -> Buttons {
        let mut b = Buttons::new();
        assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Nothing);
        b
    }

    #[test]
    fn a_hold_keeps_when_it_began_and_the_light_it_found() {
        let mut hold = Hold::default();
        let mut at = |now, down, lit, free, at_once| {
            let mut began = None;
            let came = hold.sample(down, LeftWrist, now, lit, |from| { began = Some(from); free }, |_| at_once);
            (came, began.unwrap())
        };
        at(1_000, 0, true, true, true);
        assert_eq!(at(2_000, BOTTOM_LEFT, false, false, true).0.0, Sampled::Down, "not at once on a page not free to scroll");
        assert_eq!(at(2_050, BOTTOM_LEFT, true, false, true).1, 2_000);
        let ((came, pushed), began) = at(2_100, 0, true, false, true);
        assert_eq!((came, began), (DOWN, 2_000));
        assert_eq!(pushed, Pushed { down_ms: 2_000, made_ms: 2_000, lit: false });
        assert_eq!(at(3_000, BOTTOM_LEFT, true, true, true), ((DOWN, Pushed::at(3_000, true)), 3_000), "the next hold's own");
    }

    #[test]
    fn a_press_not_given_at_once_is_given_on_release() {
        let mut b = armed();
        assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES - 1), []);
        assert!(b.held());
        assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Press(Press { button: LogicalButton::Select, long: false }));
        assert!(!b.held());
    }

    /// A long press comes while the button is still down, once, and its release is nothing.
    #[test]
    fn a_long_press_is_given_while_held_and_its_release_is_not_a_press() {
        let mut b = armed();
        assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES), [Sampled::Press(Press { button: LogicalButton::Select, long: true })]);
        assert_eq!(hold(&mut b, TOP_RIGHT, COUNTDOWN_SAMPLES - LONG_SAMPLES - 1), []);
        assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Nothing);
        assert_eq!(hold(&mut b, TOP_RIGHT, 1), []);
        assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Press(Press { button: LogicalButton::Select, long: false }), "the next press is its own");
        assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES).len(), 1);
        assert_eq!(b.pressed_ms_ago(), 0, "a long press is made as it is given");
    }

    #[test]
    fn a_press_let_go_from_a_chord_is_made_when_it_went_down() {
        let mut b = armed();
        assert_eq!(hold(&mut b, BOTTOM_RIGHT, 5), []);
        assert_eq!(hold(&mut b, BOTTOM_RIGHT | TOP_RIGHT, 3), []);
        assert_eq!(b.sample(BOTTOM_RIGHT, LeftWrist, false, |_| false), Sampled::Press(Press { button: LogicalButton::Select, long: false }));
        assert_eq!(b.pressed_ms_ago(), 3 * SAMPLE_MS);
    }

    /// Held on past the long press, any button counts down from seven seconds in, a step each
    /// second, and resets ten seconds in.
    #[test]
    fn a_hold_counts_down_and_resets_however_it_began() {
        for down in [TOP_RIGHT, BOTTOM_RIGHT, TOP_RIGHT | BOTTOM_RIGHT] {
            let mut b = armed();
            assert_eq!(hold(&mut b, down, COUNTDOWN_SAMPLES - 1).len(), 1, "{down:#b}: the long press alone");
            for left in [3, 2, 1] {
                assert_eq!(b.sample(down, LeftWrist, false, |_| false), Sampled::Countdown(left), "{down:#b}");
                assert_eq!(hold(&mut b, down, STEP_SAMPLES - 1), [], "{down:#b}");
            }
            assert_eq!(b.sample(down, LeftWrist, false, |_| false), Sampled::Reset, "{down:#b}");
        }
        assert_eq!(u64::from(COUNTDOWN_SAMPLES) * SAMPLE_MS, 7_000);
        assert_eq!(u64::from(STEP_SAMPLES) * SAMPLE_MS, 1_000);
        assert_eq!(u64::from(RESET_SAMPLES) * SAMPLE_MS, 10_000);
    }

    /// Let go during the countdown, the hold is cancelled with no press; the next hold is its own.
    #[test]
    fn letting_go_during_the_countdown_cancels_it() {
        for (at, given) in [(COUNTDOWN_SAMPLES, 2), (RESET_SAMPLES - 1, 4)] {
            let mut b = armed();
            assert_eq!(hold(&mut b, TOP_RIGHT, at).len(), given, "the long press and the countdown's steps");
            assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Cancelled, "let go {at} samples in");
            assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Nothing);
            assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES), [Sampled::Press(Press { button: LogicalButton::Select, long: true })]);
            assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Nothing, "a long press let go before the countdown is no cancel");
        }
    }

    /// One button of a chord let go just as the long press was due is a short press; the other,
    /// held on, is still a long press, and letting it go in the countdown cancels it.
    #[test]
    fn a_chord_let_go_into_the_countdown_cancels() {
        let mut b = armed();
        assert_eq!(hold(&mut b, BOTTOM_RIGHT | TOP_RIGHT, LONG_SAMPLES - 1), []);
        assert_eq!(b.sample(BOTTOM_RIGHT, LeftWrist, false, |_| false), Sampled::Press(Press { button: LogicalButton::Select, long: false }));
        assert_eq!(b.sample(BOTTOM_RIGHT, LeftWrist, false, |_| false), Sampled::Press(Press { button: LogicalButton::Back, long: true }));
        assert_eq!(hold(&mut b, BOTTOM_RIGHT, COUNTDOWN_SAMPLES - LONG_SAMPLES - 1), [Sampled::Countdown(3)]);
        assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Cancelled);
    }

    /// One button of a chord let go in the countdown leaves it running.
    #[test]
    fn a_chord_half_let_go_in_the_countdown_counts_on() {
        let mut b = armed();
        assert_eq!(hold(&mut b, BOTTOM_RIGHT | TOP_RIGHT, COUNTDOWN_SAMPLES).len(), 2);
        assert_eq!(b.sample(BOTTOM_RIGHT, LeftWrist, false, |_| false), Sampled::Nothing);
        assert_eq!(hold(&mut b, BOTTOM_RIGHT, STEP_SAMPLES - 1), [Sampled::Countdown(2)]);
        assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Cancelled);
    }

    /// A pin low from boot is not a button held: it neither presses nor resets.
    #[test]
    fn a_button_down_from_boot_counts_only_once_seen_released() {
        let mut b = Buttons::new();
        assert_eq!(hold(&mut b, TOP_RIGHT, RESET_SAMPLES * 2), []);
        assert!(!b.held());
        assert_eq!(b.sample(0, LeftWrist, false, |_| false), Sampled::Nothing);
        assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES), [Sampled::Press(Press { button: LogicalButton::Select, long: true })]);
    }

    #[test]
    fn a_press_means_what_its_button_does_worn_that_way() {
        for wear in WearOrientation::ALL {
            for button in PhysicalButton::ALL {
                let bit = 1 << button.index();
                let want = wear.map(button);
                let mut b = armed();
                assert_eq!(b.sample(bit, wear, false, |_| false), Sampled::Down);
                assert_eq!(b.sample(0, wear, false, |_| false), Sampled::Press(Press { button: want, long: false }), "{wear:?} {button:?}");
                let long: Vec<_> = (0..LONG_SAMPLES).map(|_| b.sample(bit, wear, false, |_| false)).filter(|&s| told(s)).collect();
                assert_eq!(long, [Sampled::Press(Press { button: want, long: true })], "{wear:?} {button:?}");
            }
        }
        let mut b = armed();
        assert_eq!(b.sample(TOP_RIGHT, Inverted180, false, |_| false), Sampled::Down);
        assert_eq!(b.sample(0, Inverted180, false, |_| false), Sampled::Press(Press { button: LogicalButton::Down, long: false }));
        assert_eq!(b.sample(TOP_RIGHT, RightWristMirrored, false, |_| false), Sampled::Down);
        assert_eq!(b.sample(0, RightWristMirrored, false, |_| false), Sampled::Press(Press { button: LogicalButton::Up, long: false }));
    }

    #[test]
    fn the_hold_to_the_reset_is_the_same_however_the_watch_is_worn() {
        for wear in WearOrientation::ALL {
            for button in PhysicalButton::ALL {
                let bit = 1 << button.index();
                let mut b = armed();
                let seen: Vec<_> = (0..RESET_SAMPLES).map(|_| b.sample(bit, wear, false, |_| false)).filter(|&s| told(s)).collect();
                assert_eq!(seen.len(), 5, "{wear:?} {button:?}: the long press and three steps, then the reset");
                assert_eq!(seen[1..], [Sampled::Countdown(3), Sampled::Countdown(2), Sampled::Countdown(1), Sampled::Reset], "{wear:?} {button:?}");
            }
        }
    }

    /// Back wins over Select whichever of their pins is lower.
    #[test]
    fn a_chord_means_the_same_role_however_the_watch_is_worn() {
        for wear in WearOrientation::ALL {
            let bits = [LogicalButton::Back, LogicalButton::Select].map(|r| 1 << wear.button_for(r).index());
            let chord = bits[0] | bits[1];
            let mut b = armed();
            assert_eq!(hold(&mut b, chord, 3).len(), 0);
            assert_eq!(b.sample(0, wear, false, |_| false), Sampled::Press(Press { button: LogicalButton::Back, long: false }), "{wear:?}");
            assert_eq!(b.pressed_ms_ago(), 3 * SAMPLE_MS, "{wear:?}");
            let long: Vec<_> = (0..LONG_SAMPLES).map(|_| b.sample(chord, wear, false, |_| false)).filter(|&s| told(s)).collect();
            assert_eq!(long, [Sampled::Press(Press { button: LogicalButton::Back, long: true })], "{wear:?}");
        }
    }

    /// What holding `down` for `n` samples comes to, by the sample it came at, free to scroll.
    fn scroll(b: &mut Buttons, down: u32, wear: WearOrientation, n: u32) -> Vec<(u32, Sampled)> {
        (1..=n).map(|at| (at, b.sample(down, wear, true, |_| false))).filter(|&(_, s)| told(s)).collect()
    }

    const DOWN: Sampled = Sampled::Press(Press { button: LogicalButton::Down, long: false });
    const BOTTOM_LEFT: u32 = 1 << 1;

    /// The press half a second in, then eight a second until the countdown, whichever way the
    /// watch is worn; its release is nothing.
    #[test]
    fn a_held_up_or_down_repeats_until_the_countdown() {
        for wear in WearOrientation::ALL {
            for button in [LogicalButton::Up, LogicalButton::Down] {
                let bit = 1 << wear.button_for(button).index();
                let mut b = armed();
                let seen = scroll(&mut b, bit, wear, RESET_SAMPLES);
                assert_eq!(seen[0], (SCROLL_SAMPLES, Sampled::Press(Press { button, long: false })), "{wear:?}");
                let repeats: Vec<_> = seen.iter().filter(|(_, s)| *s == Sampled::Repeat(button)).map(|(at, _)| *at).collect();
                assert_eq!(seen.len(), 1 + repeats.len() + 4, "{wear:?} {button:?}: nothing else but the countdown");
                assert_eq!(repeats.len() + 2, SCROLL_MOST as usize, "one given as it went down gives one more");
                assert_eq!(repeats.iter().filter(|&&at| at <= SCROLL_SAMPLES + SECOND_SAMPLES).count(), 8);
                assert!(repeats.windows(2).all(|w| (2..=3).contains(&(w[1] - w[0]))));
                assert_eq!(seen[1 + repeats.len()], (COUNTDOWN_SAMPLES, Sampled::Countdown(3)));
                assert_eq!(seen.last(), Some(&(RESET_SAMPLES, Sampled::Reset)));
            }
        }
    }

    #[test]
    fn a_scroll_let_go_gives_nothing_more() {
        let mut b = armed();
        assert_eq!(scroll(&mut b, BOTTOM_LEFT, LeftWrist, SCROLL_SAMPLES), [(SCROLL_SAMPLES, DOWN)]);
        assert_eq!(b.pressed_ms_ago(), 500, "made when it went down");
        assert_eq!(b.sample(0, LeftWrist, true, |_| false), Sampled::Nothing);
        assert_eq!(scroll(&mut b, BOTTOM_LEFT, LeftWrist, SCROLL_SAMPLES - 1), []);
        assert_eq!(b.sample(0, LeftWrist, true, |_| false), DOWN, "a shorter press is one press, on release");
    }

    #[test]
    fn select_and_back_do_not_scroll() {
        for bit in [TOP_RIGHT, BOTTOM_RIGHT] {
            let mut b = armed();
            let seen = scroll(&mut b, bit, LeftWrist, COUNTDOWN_SAMPLES - 1);
            assert!(matches!(seen[..], [(LONG_SAMPLES, Sampled::Press(Press { long: true, .. }))]), "{seen:?}");
        }
    }

    /// A long press comes at its own button's time, whatever joined it and however long that is held.
    #[test]
    fn a_long_press_is_not_put_off_by_a_button_that_joined_it() {
        let long = |button| [Sampled::Press(Press { button, long: true })];
        for joins in 1..LONG_SAMPLES {
            let mut b = armed();
            assert_eq!(hold(&mut b, TOP_RIGHT, joins), []);
            assert_eq!(hold(&mut b, TOP_RIGHT | BOTTOM_RIGHT, LONG_SAMPLES - joins), long(LogicalButton::Select), "{joins}");
            assert_eq!(b.down_ms_ago(), u64::from(LONG_SAMPLES - 1) * SAMPLE_MS);
            assert_eq!(hold(&mut b, TOP_RIGHT | BOTTOM_RIGHT, LONG_SAMPLES), []);
        }
    }

    /// A press is of the page its own button went down on, not the one the hold began on.
    #[test]
    fn a_press_went_down_when_its_own_button_did() {
        let mut b = armed();
        assert_eq!(hold(&mut b, BOTTOM_LEFT, 8), []);
        assert_eq!(hold(&mut b, BOTTOM_LEFT | TOP_RIGHT, 3), []);
        assert_eq!(hold(&mut b, BOTTOM_LEFT, 1), [Sampled::Press(Press { button: LogicalButton::Select, long: false })]);
        assert_eq!((b.down_ms_ago(), b.pressed_ms_ago()), (3 * SAMPLE_MS, 3 * SAMPLE_MS));
        assert_eq!(hold(&mut b, BOTTOM_LEFT, 8), [Sampled::Press(Press { button: LogicalButton::Down, long: true })]);
        assert_eq!((b.down_ms_ago(), b.pressed_ms_ago()), (19 * SAMPLE_MS, 0));

        let mut b = armed();
        assert_eq!(hold(&mut b, BOTTOM_LEFT, 5), []);
        assert_eq!(hold(&mut b, BOTTOM_LEFT | TOP_RIGHT, 3), []);
        assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES - 3).len(), 2);
        assert_eq!((b.down_ms_ago(), b.pressed_ms_ago()), (19 * SAMPLE_MS, 0));
    }

    /// A chord never scrolls, not even once it is down to one button, and a second button stops
    /// a scroll for good, its own press as any other.
    #[test]
    fn a_chord_does_not_scroll() {
        let mut b = armed();
        assert_eq!(scroll(&mut b, BOTTOM_LEFT | TOP_RIGHT, LeftWrist, 3), []);
        assert!(matches!(b.sample(BOTTOM_LEFT, LeftWrist, true, |_| false), Sampled::Press(Press { button: LogicalButton::Select, long: false })));
        let seen = scroll(&mut b, BOTTOM_LEFT, LeftWrist, COUNTDOWN_SAMPLES - 5);
        assert_eq!(seen, [(LONG_SAMPLES - 4, Sampled::Press(Press { button: LogicalButton::Down, long: true }))]);

        let mut b = armed();
        scroll(&mut b, BOTTOM_LEFT, LeftWrist, SCROLL_SAMPLES + 5);
        assert_eq!(scroll(&mut b, BOTTOM_LEFT | TOP_RIGHT, LeftWrist, 5), []);
        assert_eq!(b.sample(BOTTOM_LEFT, LeftWrist, true, |_| false), Sampled::Press(Press { button: LogicalButton::Select, long: false }));
        assert_eq!(scroll(&mut b, BOTTOM_LEFT, LeftWrist, 40), []);
        assert_eq!(b.sample(0, LeftWrist, true, |_| false), Sampled::Nothing);
    }

    #[test]
    fn a_button_that_stops_a_scroll_is_a_press_however_it_is_let_go() {
        for at_once in [false, true] {
            let scrolling = || {
                let mut b = armed();
                for _ in 0..SCROLL_SAMPLES + 5 {
                    b.sample(BOTTOM_LEFT, LeftWrist, true, |_| at_once);
                }
                b
            };
            let select = |long| Sampled::Press(Press { button: LogicalButton::Select, long });

            let mut b = scrolling();
            assert_eq!(scroll(&mut b, BOTTOM_LEFT | TOP_RIGHT, LeftWrist, 3), []);
            assert_eq!(b.sample(0, LeftWrist, true, |_| false), select(false), "both at once");

            let mut b = scrolling();
            assert_eq!(scroll(&mut b, TOP_RIGHT, LeftWrist, 3), [], "from one to the other");
            assert_eq!(b.sample(0, LeftWrist, true, |_| false), select(false));

            let mut b = scrolling();
            assert_eq!(scroll(&mut b, BOTTOM_LEFT | TOP_RIGHT, LeftWrist, 2 * LONG_SAMPLES), [(LONG_SAMPLES, select(true))]);
            assert_eq!(b.sample(0, LeftWrist, true, |_| false), Sampled::Nothing);
        }
    }

    /// Another page came up under the finger, or a ring: no scroll for the rest of the hold.
    #[test]
    fn a_hold_once_stopped_does_not_scroll_again() {
        let mut b = armed();
        scroll(&mut b, BOTTOM_LEFT, LeftWrist, 3);
        assert_eq!(b.sample(BOTTOM_LEFT, LeftWrist, false, |_| false), Sampled::Nothing);
        assert_eq!(scroll(&mut b, BOTTOM_LEFT, LeftWrist, COUNTDOWN_SAMPLES - 5), [(LONG_SAMPLES - 4, Sampled::Press(Press { button: LogicalButton::Down, long: true }))]);

        let mut b = armed();
        scroll(&mut b, BOTTOM_LEFT, LeftWrist, SCROLL_SAMPLES);
        assert_eq!(b.sample(BOTTOM_LEFT, LeftWrist, false, |_| false), Sampled::Nothing);
        assert_eq!(scroll(&mut b, BOTTOM_LEFT, LeftWrist, COUNTDOWN_SAMPLES - SCROLL_SAMPLES - 1), [(COUNTDOWN_SAMPLES - SCROLL_SAMPLES - 1, Sampled::Countdown(3))]);
    }

    /// Worn another way in the middle of a hold, it scrolls on the way it began.
    #[test]
    fn a_scroll_keeps_its_way() {
        let mut b = armed();
        scroll(&mut b, BOTTOM_LEFT, LeftWrist, SCROLL_SAMPLES);
        let seen = scroll(&mut b, BOTTOM_LEFT, Inverted180, SECOND_SAMPLES);
        assert_eq!(seen.len(), 8);
        assert!(seen.iter().all(|(_, s)| *s == Sampled::Repeat(LogicalButton::Down)));
    }

    /// What holding `down` for `n` samples comes to, by the sample it came at, its press given as
    /// it goes down.
    fn at_once(b: &mut Buttons, down: u32, scrolls: bool, n: u32) -> Vec<(u32, Sampled)> {
        (1..=n).map(|at| (at, b.sample(down, LeftWrist, scrolls, |_| true))).filter(|&(_, s)| told(s)).collect()
    }

    const fn short(button: LogicalButton) -> Sampled {
        Sampled::Press(Press { button, long: false })
    }

    #[test]
    fn a_press_given_as_it_goes_down_is_given_once() {
        for (bit, button) in [(TOP_RIGHT, LogicalButton::Select), (BOTTOM_LEFT, LogicalButton::Down), (BOTTOM_RIGHT, LogicalButton::Back)] {
            let mut b = armed();
            for _ in 0..2 {
                assert_eq!(at_once(&mut b, bit, false, LONG_SAMPLES - 1), [(1, short(button))]);
                assert_eq!(b.pressed_ms_ago(), 0);
                assert_eq!(b.sample(0, LeftWrist, false, |_| true), Sampled::Nothing, "{button:?} let go");
            }
        }
    }

    /// The page may have changed under the finger: Back's hold is the face's from any, and no
    /// other is given.
    #[test]
    fn held_on_only_back_is_still_a_long_press() {
        for (bit, button) in [(TOP_RIGHT, LogicalButton::Select), (BOTTOM_LEFT, LogicalButton::Down), (BOTTOM_RIGHT, LogicalButton::Back)] {
            let mut b = armed();
            let seen = at_once(&mut b, bit, false, RESET_SAMPLES);
            let long = seen.iter().filter(|(_, s)| matches!(s, Sampled::Press(Press { long: true, .. }))).count();
            assert_eq!(long, usize::from(button == LogicalButton::Back), "{seen:?}");
            assert_eq!(seen[0], (1, short(button)));
            assert_eq!(seen[1 + long..].iter().map(|s| s.1).collect::<Vec<_>>(), [3, 2, 1].map(Sampled::Countdown).into_iter().chain([Sampled::Reset]).collect::<Vec<_>>());
        }
    }

    #[test]
    fn one_given_as_it_goes_down_scrolls_from_half_a_second() {
        let mut b = armed();
        let seen = at_once(&mut b, BOTTOM_LEFT, true, COUNTDOWN_SAMPLES - 1);
        assert_eq!(seen[..2], [(1, DOWN), (SCROLL_SAMPLES, Sampled::Repeat(LogicalButton::Down))]);
        assert!(seen[1..].iter().all(|(_, s)| *s == Sampled::Repeat(LogicalButton::Down)));
        assert_eq!(seen.len(), SCROLL_MOST as usize);
        assert_eq!(b.sample(0, LeftWrist, true, |_| true), Sampled::Nothing);
    }

    /// The next button down before the last is let go: each is one press.
    #[test]
    fn a_press_overlapping_the_last_is_not_lost() {
        let mut b = armed();
        assert_eq!(at_once(&mut b, BOTTOM_LEFT, true, 2), [(1, DOWN)]);
        assert_eq!(at_once(&mut b, BOTTOM_LEFT | TOP_RIGHT, true, 2), []);
        assert_eq!(at_once(&mut b, TOP_RIGHT, true, 2), [], "the first let go, given before");
        assert_eq!(b.sample(0, LeftWrist, true, |_| true), short(LogicalButton::Select));
    }

    /// Whatever the first is held for, the second is short: by its own time down.
    #[test]
    fn a_press_beside_a_longer_hold_is_its_own_length() {
        for (first, both, second) in [(8, 4, 10), (8, 13, 0)] {
            let mut b = armed();
            assert_eq!(at_once(&mut b, BOTTOM_LEFT, false, first), [(1, DOWN)]);
            assert_eq!(at_once(&mut b, BOTTOM_LEFT | TOP_RIGHT, false, both), []);
            assert_eq!(at_once(&mut b, TOP_RIGHT, false, second), []);
            let left = if second == 0 { BOTTOM_LEFT } else { 0 };
            assert_eq!(b.sample(left, LeftWrist, false, |_| true), short(LogicalButton::Select), "{first} {both} {second}");
        }
    }

    /// Whatever else is tapped, a hold already given counts down and resets on its samples.
    #[test]
    fn a_tap_during_a_hold_does_not_put_off_the_reset() {
        for lets_go in [COUNTDOWN_SAMPLES, COUNTDOWN_SAMPLES + STEP_SAMPLES, RESET_SAMPLES] {
            let mut b = armed();
            let mut told = Vec::new();
            for n in 1..=RESET_SAMPLES {
                let tapped = (lets_go - 3..lets_go).contains(&n);
                let s = b.sample(BOTTOM_LEFT | if tapped { TOP_RIGHT } else { 0 }, LeftWrist, false, |_| true);
                if matches!(s, Sampled::Countdown(_) | Sampled::Reset) {
                    told.push((n, s));
                }
            }
            let steps = (COUNTDOWN_SAMPLES..RESET_SAMPLES).step_by(STEP_SAMPLES as usize).map(|n| (n, Sampled::Countdown((RESET_SAMPLES - n) / STEP_SAMPLES)));
            assert_eq!(told, steps.chain([(RESET_SAMPLES, Sampled::Reset)]).collect::<Vec<_>>(), "{lets_go}");
        }
    }

    /// Asked only as a button goes down alone: a page that comes to allow it under the finger
    /// gives nothing twice.
    #[test]
    fn a_hold_or_a_chord_is_not_given_late() {
        let mut b = armed();
        assert_eq!(b.sample(TOP_RIGHT, LeftWrist, false, |_| false), Sampled::Down);
        assert_eq!(at_once(&mut b, TOP_RIGHT, false, 3), []);
        assert_eq!(b.sample(0, LeftWrist, false, |_| true), short(LogicalButton::Select));
        assert_eq!(at_once(&mut b, TOP_RIGHT | BOTTOM_LEFT, false, 3), []);
        assert_eq!(b.sample(0, LeftWrist, false, |_| true), DOWN);
        // Down from boot it is no button.
        assert_eq!(at_once(&mut Buttons::new(), TOP_RIGHT, false, 3), []);
    }
}
