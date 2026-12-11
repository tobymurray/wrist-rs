//! The buttons, sampled while one is down: a press on release, a long press while still held,
//! and the hold that resets into the bootloader.

use crate::pages::{Button, Press};

/// How often the buttons are sampled while one is down.
pub const SAMPLE_MS: u64 = 50;
/// Samples a button is held for a long press.
pub const LONG_SAMPLES: u32 = 20;
/// Samples a button is held for the reset into the bootloader, far past a long press.
pub const RESET_SAMPLES: u32 = 200;
const _: () = assert!(LONG_SAMPLES < RESET_SAMPLES);

/// What a sample of the buttons came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sampled {
    Nothing,
    Press(Press),
    /// Held long enough to reset into the bootloader.
    Reset,
}

/// The buttons between samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buttons {
    /// Buttons seen released since boot: a stuck-low pin never counts as pressed.
    seen_up: u32,
    held: u32,
    held_for: u32,
    /// The hold under way has been given as a long press, so its release is not a press.
    long_given: bool,
}

impl Buttons {
    #[must_use]
    pub const fn new() -> Self {
        Self { seen_up: 0, held: 0, held_for: 0, long_given: false }
    }

    /// A button deliberately down: sample again in [`SAMPLE_MS`].
    #[must_use]
    pub const fn held(&self) -> bool {
        self.held != 0
    }

    /// `down`, a bit for each button by its index, as sampled now.
    pub fn sample(&mut self, down: u32) -> Sampled {
        let all = (1u32 << Button::ALL.len()) - 1;
        self.seen_up |= !down & all;
        let deliberate = down & self.seen_up;
        let released = self.held & !deliberate;
        let long_given = self.long_given;
        self.held = deliberate;
        self.held_for = if deliberate == 0 { 0 } else { self.held_for.saturating_add(1) };
        if deliberate == 0 {
            self.long_given = false;
        }
        if released != 0 && !long_given {
            return press(released, false);
        }
        if self.held_for >= RESET_SAMPLES {
            return Sampled::Reset;
        }
        if self.held_for == LONG_SAMPLES && !self.long_given {
            self.long_given = true;
            return press(deliberate, true);
        }
        Sampled::Nothing
    }
}

fn press(buttons: u32, long: bool) -> Sampled {
    match Button::from_index(buttons.trailing_zeros() as usize) {
        Some(button) => Sampled::Press(Press { button, long }),
        None => Sampled::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SELECT: u32 = 1 << 3;
    const BACK: u32 = 1 << 2;

    /// Samples `down` `n` times, collecting what each came to.
    fn hold(b: &mut Buttons, down: u32, n: u32) -> Vec<Sampled> {
        (0..n).map(|_| b.sample(down)).filter(|s| *s != Sampled::Nothing).collect()
    }

    fn armed() -> Buttons {
        let mut b = Buttons::new();
        assert_eq!(b.sample(0), Sampled::Nothing);
        b
    }

    #[test]
    fn a_short_press_is_given_on_release() {
        let mut b = armed();
        assert_eq!(hold(&mut b, SELECT, LONG_SAMPLES - 1), []);
        assert!(b.held());
        assert_eq!(b.sample(0), Sampled::Press(Press { button: Button::Select, long: false }));
        assert!(!b.held());
    }

    /// A long press comes while the button is still down, once, and its release is nothing.
    #[test]
    fn a_long_press_is_given_while_held_and_its_release_is_not_a_press() {
        let mut b = armed();
        assert_eq!(hold(&mut b, SELECT, LONG_SAMPLES), [Sampled::Press(Press { button: Button::Select, long: true })]);
        assert_eq!(hold(&mut b, SELECT, RESET_SAMPLES - LONG_SAMPLES - 1), []);
        assert_eq!(b.sample(0), Sampled::Nothing);
        assert_eq!(hold(&mut b, SELECT, 1), []);
        assert_eq!(b.sample(0), Sampled::Press(Press { button: Button::Select, long: false }), "the next press is its own");
    }

    /// Held on past the long press, any button resets, ten seconds in.
    #[test]
    fn a_hold_resets_however_it_began() {
        for down in [SELECT, BACK, SELECT | BACK] {
            let mut b = armed();
            let got = hold(&mut b, down, RESET_SAMPLES);
            assert_eq!(got.len(), 2, "{down:#b}: {got:?}");
            assert!(matches!(got[0], Sampled::Press(Press { long: true, .. })));
            assert_eq!(got[1], Sampled::Reset);
        }
        assert_eq!(u64::from(RESET_SAMPLES) * SAMPLE_MS, 10_000);
    }

    /// A pin low from boot is not a button held: it neither presses nor resets.
    #[test]
    fn a_button_down_from_boot_counts_only_once_seen_released() {
        let mut b = Buttons::new();
        assert_eq!(hold(&mut b, SELECT, RESET_SAMPLES * 2), []);
        assert!(!b.held());
        assert_eq!(b.sample(0), Sampled::Nothing);
        assert_eq!(hold(&mut b, SELECT, LONG_SAMPLES), [Sampled::Press(Press { button: Button::Select, long: true })]);
    }
}
