//! The colours by what they are for. Drawing takes a [`Scheme`], never a colour of its own.
//!
//! Small text is the ink on the ground, or black on a place's colour, and no meaning rests on colour
//! alone.

use inscribed_disc::Abgr2222;
use wrist_logic::tuning::{Colours, Ground, Tuning};

const fn c(r: u8, g: u8, b: u8) -> Abgr2222 {
    Abgr2222::from_levels(r, g, b)
}

/// Where on the watch a screen is, which its strip's colour says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Face,
    Glances,
    Start,
    Utilities,
}

/// A colour, and the ink that reads on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Paint {
    pub ink: Abgr2222,
    pub ground: Abgr2222,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scheme {
    pub name: &'static str,
    /// The screen's ground, and what is written on it.
    pub base: Paint,
    /// A second large figure on the ground, told from the first by its place too.
    pub second: Abgr2222,
    pub face: Paint,
    pub glances: Paint,
    pub start: Paint,
    pub utilities: Paint,
    /// An alarm, the same in every scheme.
    pub alarm: Paint,
}

const DARK: Paint = Paint { ink: c(3, 3, 3), ground: c(0, 0, 0) };

const fn on(ground: Abgr2222) -> Paint {
    Paint { ink: c(0, 0, 0), ground }
}

const ALARM: Paint = Paint { ink: c(3, 3, 3), ground: c(3, 0, 0) };

pub const CORAL: Scheme = Scheme { name: "coral", base: DARK, second: c(3, 1, 0), face: on(c(3, 1, 0)), glances: on(c(0, 2, 3)), start: on(c(0, 3, 0)), utilities: on(c(3, 0, 3)), alarm: ALARM };

/// Places told apart with red-green or blue-yellow colour blindness.
pub const DISTINCT: Scheme =
    Scheme { name: "distinct", base: DARK, second: c(2, 1, 0), face: on(c(2, 1, 0)), glances: on(c(1, 2, 3)), start: on(c(3, 3, 0)), utilities: on(c(2, 0, 3)), alarm: ALARM };

impl Scheme {
    pub const ALL: [&'static Self; 2] = [&CORAL, &DISTINCT];

    /// The wearer's.
    #[must_use]
    pub fn of(tuning: &Tuning) -> Self {
        let scheme = match tuning.colours() {
            Colours::Coral => CORAL,
            Colours::Distinct => DISTINCT,
        };
        match tuning.ground() {
            Ground::Dark => scheme,
            Ground::White => scheme.white(),
        }
    }

    /// The same on a white ground.
    #[must_use]
    pub const fn white(self) -> Self {
        Self { base: self.base.reversed(), second: c(0, 1, 2), ..self }
    }

    #[must_use]
    pub const fn place(&self, place: Place) -> Paint {
        match place {
            Place::Face => self.face,
            Place::Glances => self.glances,
            Place::Start => self.start,
            Place::Utilities => self.utilities,
        }
    }
}

impl Paint {
    /// Its ink as the ground: a band that stands out from it.
    #[must_use]
    pub const fn reversed(self) -> Self {
        Self { ink: self.ground, ground: self.ink }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wrist_logic::tuning::{Change, Scope, Setting};

    /// Relative luminance, near enough to order the 64 colours.
    fn light(c: Abgr2222) -> u32 {
        2 * u32::from(c.r()) + 7 * u32::from(c.g()) + u32::from(c.b())
    }

    #[test]
    fn each_choice_of_colours_is_the_scheme_of_its_name() {
        let worn = (0..).zip(Setting::Colours.definition().choices).map(|(at, c)| {
            let mut tuning = Tuning::SUPPLIED;
            tuning.apply(Change::Set(Scope::Every, Setting::Colours, at));
            (c.word, Scheme::of(&tuning).name)
        });
        assert!(worn.eq(Scheme::ALL.map(|s| (s.name, s.name))));
    }

    #[test]
    fn no_two_places_share_a_colour_and_each_ink_stands_off_its_ground() {
        for scheme in Scheme::ALL.into_iter().flat_map(|s| [*s, s.white()]) {
            let places = [Place::Face, Place::Glances, Place::Start, Place::Utilities].map(|p| scheme.place(p));
            for (i, a) in places.iter().enumerate() {
                assert!(places[..i].iter().all(|b| b.ground != a.ground), "{}", scheme.name);
                assert_ne!(a.ground, scheme.alarm.ground, "{}: red is for alarms", scheme.name);
                assert_ne!(a.ground, scheme.base.ground, "{}: the strip is seen", scheme.name);
            }
            for p in places.into_iter().chain([scheme.base, scheme.alarm, Paint { ink: scheme.second, ..scheme.base }]) {
                assert!(light(p.ink).abs_diff(light(p.ground)) >= 7, "{}: {p:?}", scheme.name);
            }
        }
    }
}
