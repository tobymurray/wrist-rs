//! The buttons, sampled while one is down: a press on release, a long press while still held,
//! and the hold that counts down to a reset into the bootloader.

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
const _: () = assert!(LONG_SAMPLES < COUNTDOWN_SAMPLES && COUNTDOWN_SAMPLES < RESET_SAMPLES);
const _: () = assert!(COUNTDOWN_SAMPLES.is_multiple_of(STEP_SAMPLES) && RESET_SAMPLES.is_multiple_of(STEP_SAMPLES));

/// What a sample of the buttons came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sampled {
    Nothing,
    Press(Press),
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
    /// A release is a press.
    #[default]
    Pressing,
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
    phase: Phase,
    /// Samples each button has been down.
    down_for: [u32; PhysicalButton::ALL.len()],
    /// Samples the press last given was held before it was given.
    given_after: u32,
}

impl Buttons {
    #[must_use]
    pub const fn new() -> Self {
        Self { seen_up: 0, held: 0, held_for: 0, phase: Phase::Pressing, down_for: [0; PhysicalButton::ALL.len()], given_after: 0 }
    }

    /// How long before it was given the press last given was made: a short one went down then,
    /// a long one is made as it is given.
    #[must_use]
    pub const fn pressed_ms_ago(&self) -> u64 {
        self.given_after as u64 * SAMPLE_MS
    }

    /// A button deliberately down: sample again in [`SAMPLE_MS`].
    #[must_use]
    pub const fn held(&self) -> bool {
        self.held != 0
    }

    /// `down`, a bit for each button by its index ([`PhysicalButton::index`]), as sampled now. A
    /// press is given as what its button means worn as `wear`; the hold to the reset counts the
    /// buttons themselves, whatever they mean, so the way back to the bootloader never depends on
    /// a setting.
    pub fn sample(&mut self, down: u32, wear: WearOrientation) -> Sampled {
        let all = (1u32 << PhysicalButton::ALL.len()) - 1;
        self.seen_up |= !down & all;
        let deliberate = down & self.seen_up;
        let released = self.held & !deliberate;
        let (phase, down_for) = (self.phase, self.down_for);
        for (i, n) in self.down_for.iter_mut().enumerate() {
            *n = if deliberate & (1 << i) == 0 { 0 } else { n.saturating_add(1) };
        }
        self.held = deliberate;
        self.held_for = if deliberate == 0 { 0 } else { self.held_for.saturating_add(1) };
        if deliberate == 0 {
            self.phase = Phase::Pressing;
            if phase == Phase::Counting {
                return Sampled::Cancelled;
            }
        }
        if released != 0 && phase == Phase::Pressing {
            let Some(button) = chosen(released, wear) else { return Sampled::Nothing };
            self.given_after = down_for[button.index()];
            return Sampled::Press(Press { button: wear.map(button), long: false });
        }
        if self.held_for >= RESET_SAMPLES {
            return Sampled::Reset;
        }
        if self.held_for >= COUNTDOWN_SAMPLES && self.held_for.is_multiple_of(STEP_SAMPLES) {
            self.phase = Phase::Counting;
            return Sampled::Countdown((RESET_SAMPLES - self.held_for) / STEP_SAMPLES);
        }
        if self.held_for >= LONG_SAMPLES && self.phase == Phase::Pressing {
            self.phase = Phase::Long;
            self.given_after = 0;
            return chosen(deliberate, wear).map_or(Sampled::Nothing, |b| Sampled::Press(Press { button: wear.map(b), long: true }));
        }
        Sampled::Nothing
    }
}

/// Of the buttons in `buttons`, the one a chord counts as: by what they mean worn as `wear`, in
/// [`LogicalButton::ALL`]'s order, so the same chord means the same however the watch is worn.
fn chosen(buttons: u32, wear: WearOrientation) -> Option<PhysicalButton> {
    LogicalButton::ALL.into_iter().map(|role| wear.button_for(role)).find(|b| buttons & (1 << b.index()) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wear::WearOrientation::{self, Inverted180, LeftWrist, RightWristMirrored};

    const TOP_RIGHT: u32 = 1 << 3;
    const BOTTOM_RIGHT: u32 = 1 << 2;

    /// Samples `down` `n` times, collecting what each came to.
    fn hold(b: &mut Buttons, down: u32, n: u32) -> Vec<Sampled> {
        (0..n).map(|_| b.sample(down, LeftWrist)).filter(|s| *s != Sampled::Nothing).collect()
    }

    fn armed() -> Buttons {
        let mut b = Buttons::new();
        assert_eq!(b.sample(0, LeftWrist), Sampled::Nothing);
        b
    }

    #[test]
    fn a_short_press_is_given_on_release() {
        let mut b = armed();
        assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES - 1), []);
        assert!(b.held());
        assert_eq!(b.sample(0, LeftWrist), Sampled::Press(Press { button: LogicalButton::Select, long: false }));
        assert!(!b.held());
    }

    /// A long press comes while the button is still down, once, and its release is nothing.
    #[test]
    fn a_long_press_is_given_while_held_and_its_release_is_not_a_press() {
        let mut b = armed();
        assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES), [Sampled::Press(Press { button: LogicalButton::Select, long: true })]);
        assert_eq!(hold(&mut b, TOP_RIGHT, COUNTDOWN_SAMPLES - LONG_SAMPLES - 1), []);
        assert_eq!(b.sample(0, LeftWrist), Sampled::Nothing);
        assert_eq!(hold(&mut b, TOP_RIGHT, 1), []);
        assert_eq!(b.sample(0, LeftWrist), Sampled::Press(Press { button: LogicalButton::Select, long: false }), "the next press is its own");
        assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES).len(), 1);
        assert_eq!(b.pressed_ms_ago(), 0, "a long press is made as it is given");
    }

    #[test]
    fn a_press_let_go_from_a_chord_is_made_when_it_went_down() {
        let mut b = armed();
        assert_eq!(hold(&mut b, BOTTOM_RIGHT, 5), []);
        assert_eq!(hold(&mut b, BOTTOM_RIGHT | TOP_RIGHT, 3), []);
        assert_eq!(b.sample(BOTTOM_RIGHT, LeftWrist), Sampled::Press(Press { button: LogicalButton::Select, long: false }));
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
                assert_eq!(b.sample(down, LeftWrist), Sampled::Countdown(left), "{down:#b}");
                assert_eq!(hold(&mut b, down, STEP_SAMPLES - 1), [], "{down:#b}");
            }
            assert_eq!(b.sample(down, LeftWrist), Sampled::Reset, "{down:#b}");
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
            assert_eq!(b.sample(0, LeftWrist), Sampled::Cancelled, "let go {at} samples in");
            assert_eq!(b.sample(0, LeftWrist), Sampled::Nothing);
            assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES), [Sampled::Press(Press { button: LogicalButton::Select, long: true })]);
            assert_eq!(b.sample(0, LeftWrist), Sampled::Nothing, "a long press let go before the countdown is no cancel");
        }
    }

    /// One button of a chord let go just as the long press was due is a short press; the other,
    /// held on, is still a long press, and letting it go in the countdown cancels it.
    #[test]
    fn a_chord_let_go_into_the_countdown_cancels() {
        let mut b = armed();
        assert_eq!(hold(&mut b, BOTTOM_RIGHT | TOP_RIGHT, LONG_SAMPLES - 1), []);
        assert_eq!(b.sample(BOTTOM_RIGHT, LeftWrist), Sampled::Press(Press { button: LogicalButton::Select, long: false }));
        assert_eq!(b.sample(BOTTOM_RIGHT, LeftWrist), Sampled::Press(Press { button: LogicalButton::Back, long: true }));
        assert_eq!(hold(&mut b, BOTTOM_RIGHT, COUNTDOWN_SAMPLES - LONG_SAMPLES - 1), [Sampled::Countdown(3)]);
        assert_eq!(b.sample(0, LeftWrist), Sampled::Cancelled);
    }

    /// One button of a chord let go in the countdown leaves it running.
    #[test]
    fn a_chord_half_let_go_in_the_countdown_counts_on() {
        let mut b = armed();
        assert_eq!(hold(&mut b, BOTTOM_RIGHT | TOP_RIGHT, COUNTDOWN_SAMPLES).len(), 2);
        assert_eq!(b.sample(BOTTOM_RIGHT, LeftWrist), Sampled::Nothing);
        assert_eq!(hold(&mut b, BOTTOM_RIGHT, STEP_SAMPLES - 1), [Sampled::Countdown(2)]);
        assert_eq!(b.sample(0, LeftWrist), Sampled::Cancelled);
    }

    /// A pin low from boot is not a button held: it neither presses nor resets.
    #[test]
    fn a_button_down_from_boot_counts_only_once_seen_released() {
        let mut b = Buttons::new();
        assert_eq!(hold(&mut b, TOP_RIGHT, RESET_SAMPLES * 2), []);
        assert!(!b.held());
        assert_eq!(b.sample(0, LeftWrist), Sampled::Nothing);
        assert_eq!(hold(&mut b, TOP_RIGHT, LONG_SAMPLES), [Sampled::Press(Press { button: LogicalButton::Select, long: true })]);
    }

    /// Each button's press comes out as what it means in the orientation of that sample, short
    /// or long.
    #[test]
    fn a_press_means_what_its_button_does_worn_that_way() {
        for wear in WearOrientation::ALL {
            for button in PhysicalButton::ALL {
                let bit = 1 << button.index();
                let want = wear.map(button);
                let mut b = armed();
                assert_eq!(b.sample(bit, wear), Sampled::Nothing);
                assert_eq!(b.sample(0, wear), Sampled::Press(Press { button: want, long: false }), "{wear:?} {button:?}");
                let long: Vec<_> = (0..LONG_SAMPLES).map(|_| b.sample(bit, wear)).filter(|s| *s != Sampled::Nothing).collect();
                assert_eq!(long, [Sampled::Press(Press { button: want, long: true })], "{wear:?} {button:?}");
            }
        }
        let mut b = armed();
        assert_eq!(b.sample(TOP_RIGHT, Inverted180), Sampled::Nothing);
        assert_eq!(b.sample(0, Inverted180), Sampled::Press(Press { button: LogicalButton::Down, long: false }));
        assert_eq!(b.sample(TOP_RIGHT, RightWristMirrored), Sampled::Nothing);
        assert_eq!(b.sample(0, RightWristMirrored), Sampled::Press(Press { button: LogicalButton::Up, long: false }));
    }

    /// Any button held resets in any orientation, after the same countdown.
    #[test]
    fn the_hold_to_the_reset_is_the_same_however_the_watch_is_worn() {
        for wear in WearOrientation::ALL {
            for button in PhysicalButton::ALL {
                let bit = 1 << button.index();
                let mut b = armed();
                let seen: Vec<_> = (0..RESET_SAMPLES).map(|_| b.sample(bit, wear)).filter(|s| *s != Sampled::Nothing).collect();
                assert_eq!(seen.len(), 5, "{wear:?} {button:?}: the long press and three steps, then the reset");
                assert_eq!(seen[1..], [Sampled::Countdown(3), Sampled::Countdown(2), Sampled::Countdown(1), Sampled::Reset], "{wear:?} {button:?}");
            }
        }
    }

    /// A chord let go in one sample, or held to a long press, counts as the same role in every
    /// orientation: Back over Select, as before orientations.
    #[test]
    fn a_chord_means_the_same_role_however_the_watch_is_worn() {
        for wear in WearOrientation::ALL {
            let bits = [LogicalButton::Back, LogicalButton::Select].map(|r| 1 << wear.button_for(r).index());
            let chord = bits[0] | bits[1];
            let mut b = armed();
            assert_eq!(hold(&mut b, chord, 3).len(), 0);
            assert_eq!(b.sample(0, wear), Sampled::Press(Press { button: LogicalButton::Back, long: false }), "{wear:?}");
            assert_eq!(b.pressed_ms_ago(), 3 * SAMPLE_MS, "{wear:?}");
            let long: Vec<_> = (0..LONG_SAMPLES).map(|_| b.sample(chord, wear)).filter(|s| *s != Sampled::Nothing).collect();
            assert_eq!(long, [Sampled::Press(Press { button: LogicalButton::Back, long: true })], "{wear:?}");
        }
    }
}
