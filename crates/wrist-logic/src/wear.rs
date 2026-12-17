//! How the watch is worn: which of the case's four buttons means Up, Down, Select and Back.

use crate::pages::LogicalButton;

/// A button by where it sits on the case, held upright with the face to the wearer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhysicalButton {
    TopLeft,
    BottomLeft,
    BottomRight,
    TopRight,
}

impl PhysicalButton {
    pub const ALL: [Self; 4] = [Self::TopLeft, Self::BottomLeft, Self::BottomRight, Self::TopRight];
    /// `SW2`, the button the bootloader's USB mode needs (`HARDWARE.md`, "Power and reset domain").
    pub const POWER: Self = Self::TopRight;

    /// From the image's button index.
    #[must_use]
    pub const fn from_index(i: usize) -> Option<Self> {
        if i < Self::ALL.len() {
            Some(Self::ALL[i])
        } else {
            None
        }
    }

    /// The image's button index: its bit in a sample of the pins.
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// As the console takes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::TopLeft => "tl",
            Self::BottomLeft => "bl",
            Self::BottomRight => "br",
            Self::TopRight => "tr",
        }
    }

    /// The switch and where it sits, for the console's log.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::TopLeft => "SW1/top-left",
            Self::BottomLeft => "SW3/bottom-left",
            Self::BottomRight => "SW4/bottom-right",
            Self::TopRight => "SW2/top-right",
        }
    }

    /// `tl`, `bl`, `br` or `tr`, in any case.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.name().eq_ignore_ascii_case(word))
    }
}

/// How the watch is worn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WearOrientation {
    /// On the left wrist, upright: the buttons as the case labels them.
    #[default]
    LeftWrist,
    /// On the right wrist, upright: the sides swapped, so Select and Back are on the outer edge
    /// and Up stays above Down.
    RightWristMirrored,
    /// Turned half a turn: both axes swapped, so each button keeps its role where it sits as
    /// seen on the turned picture.
    Inverted180,
}

impl WearOrientation {
    pub const ALL: [Self; 3] = [Self::LeftWrist, Self::RightWristMirrored, Self::Inverted180];

    /// What `button` means worn this way.
    #[must_use]
    pub const fn map(self, button: PhysicalButton) -> LogicalButton {
        use LogicalButton::{Back, Down, Select, Up};
        use PhysicalButton::{BottomLeft, BottomRight, TopLeft, TopRight};
        match (self, button) {
            (Self::LeftWrist, TopLeft) | (Self::RightWristMirrored, TopRight) | (Self::Inverted180, BottomRight) => Up,
            (Self::LeftWrist, BottomLeft) | (Self::RightWristMirrored, BottomRight) | (Self::Inverted180, TopRight) => Down,
            (Self::LeftWrist, TopRight) | (Self::RightWristMirrored, TopLeft) | (Self::Inverted180, BottomLeft) => Select,
            (Self::LeftWrist, BottomRight) | (Self::RightWristMirrored, BottomLeft) | (Self::Inverted180, TopLeft) => Back,
        }
    }

    /// The button that means `logical` worn this way.
    #[must_use]
    pub fn button_for(self, logical: LogicalButton) -> PhysicalButton {
        let mut found = PhysicalButton::TopLeft;
        for b in PhysicalButton::ALL {
            if self.map(b) == logical {
                found = b;
            }
        }
        found
    }

    /// The wear after this one in [`WearOrientation::ALL`], the first again after the last.
    #[must_use]
    pub const fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    /// As the console takes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::LeftWrist => "left",
            Self::RightWristMirrored => "mirrored",
            Self::Inverted180 => "inverted",
        }
    }

    /// `left`, `mirrored` or `inverted`, in any case.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.name().eq_ignore_ascii_case(word))
    }

    /// The picture is turned half a turn.
    #[must_use]
    pub const fn rotated(self) -> bool {
        matches!(self, Self::Inverted180)
    }

    /// Where `button` sits in the picture as drawn for this wear.
    #[must_use]
    pub const fn as_drawn(self, button: PhysicalButton) -> PhysicalButton {
        use PhysicalButton::{BottomLeft, BottomRight, TopLeft, TopRight};
        match (self.rotated(), button) {
            (false, b) => b,
            (true, TopLeft) => BottomRight,
            (true, BottomRight) => TopLeft,
            (true, BottomLeft) => TopRight,
            (true, TopRight) => BottomLeft,
        }
    }

    /// Where the button that means `logical` sits in the picture as drawn for this wear.
    #[must_use]
    pub fn drawn_for(self, logical: LogicalButton) -> PhysicalButton {
        self.as_drawn(self.button_for(logical))
    }

    /// A byte to keep it in.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// From [`WearOrientation::to_u8`]; anything else is the default.
    #[must_use]
    pub const fn from_u8(b: u8) -> Self {
        match b {
            1 => Self::RightWristMirrored,
            2 => Self::Inverted180,
            _ => Self::LeftWrist,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LogicalButton::{Back, Down, Select, Up};
    use PhysicalButton::{BottomLeft, BottomRight, TopLeft, TopRight};
    use WearOrientation::{Inverted180, LeftWrist, RightWristMirrored};

    /// Each orientation's roles for top-left, bottom-left, top-right and bottom-right.
    const TABLES: [(WearOrientation, [LogicalButton; 4]); 3] = [
        (LeftWrist, [Up, Down, Select, Back]),
        (RightWristMirrored, [Select, Back, Up, Down]),
        (Inverted180, [Back, Select, Down, Up]),
    ];

    #[test]
    fn each_orientation_maps_every_button_as_its_table_says() {
        for (wear, table) in TABLES {
            for (button, want) in [TopLeft, BottomLeft, TopRight, BottomRight].into_iter().zip(table) {
                assert_eq!(wear.map(button), want, "{wear:?} {button:?}");
            }
        }
    }

    #[test]
    fn each_orientation_gives_every_role_to_exactly_one_button() {
        for wear in WearOrientation::ALL {
            for logical in LogicalButton::ALL {
                let n = PhysicalButton::ALL.into_iter().filter(|&b| wear.map(b) == logical).count();
                assert_eq!(n, 1, "{wear:?} {logical:?}");
                assert_eq!(wear.map(wear.button_for(logical)), logical, "{wear:?} {logical:?}");
            }
        }
    }

    #[test]
    fn worn_on_the_left_each_index_keeps_its_role() {
        for i in 0..4 {
            let physical = PhysicalButton::from_index(i).unwrap();
            assert_eq!(physical.index(), i);
            assert_eq!(LeftWrist.map(physical), LogicalButton::ALL[i]);
        }
        assert_eq!(PhysicalButton::from_index(4), None);
        assert_eq!(WearOrientation::default(), LeftWrist);
    }

    #[test]
    fn mirrored_swaps_sides_and_inverted_swaps_both_axes() {
        let side = |b| match b {
            TopLeft => TopRight,
            TopRight => TopLeft,
            BottomLeft => BottomRight,
            BottomRight => BottomLeft,
        };
        for b in PhysicalButton::ALL {
            assert_eq!(RightWristMirrored.map(side(b)), LeftWrist.map(b), "{b:?}");
            assert_eq!(Inverted180.map(Inverted180.as_drawn(b)), LeftWrist.map(b), "{b:?}");
            assert_eq!(Inverted180.as_drawn(Inverted180.as_drawn(b)), b, "{b:?}");
            assert_eq!(LeftWrist.as_drawn(b), b);
            assert_eq!(RightWristMirrored.as_drawn(b), b);
        }
        assert!(Inverted180.rotated() && !LeftWrist.rotated() && !RightWristMirrored.rotated());
    }

    #[test]
    fn next_visits_every_wear_and_comes_back() {
        let mut wear = LeftWrist;
        let mut seen = Vec::new();
        for _ in WearOrientation::ALL {
            seen.push(wear);
            wear = wear.next();
        }
        assert_eq!(seen, WearOrientation::ALL);
        assert_eq!(wear, LeftWrist);
    }

    /// Select is drawn top-right on the left wrist and turned, top-left on the right wrist.
    #[test]
    fn select_is_drawn_where_the_wear_puts_it() {
        for (wear, corner) in [(LeftWrist, TopRight), (RightWristMirrored, TopLeft), (Inverted180, TopRight)] {
            assert_eq!(wear.drawn_for(Select), corner, "{wear:?}");
        }
        for wear in WearOrientation::ALL {
            for logical in LogicalButton::ALL {
                assert_eq!(wear.as_drawn(wear.drawn_for(logical)), wear.button_for(logical), "{wear:?} {logical:?}");
            }
        }
    }

    #[test]
    fn names_and_bytes_round_trip() {
        for wear in WearOrientation::ALL {
            assert_eq!(WearOrientation::parse(wear.name()), Some(wear));
            assert_eq!(WearOrientation::from_u8(wear.to_u8()), wear);
        }
        assert_eq!(WearOrientation::parse("INVERTED"), Some(Inverted180));
        assert_eq!(WearOrientation::from_u8(0xFF), LeftWrist);
        for b in PhysicalButton::ALL {
            assert_eq!(PhysicalButton::parse(b.name()), Some(b));
        }
        assert_eq!(PhysicalButton::parse("TR"), Some(TopRight));
        assert_eq!(PhysicalButton::parse("up"), None);
    }
}
