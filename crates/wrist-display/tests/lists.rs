//! The list of sports, with each chosen.

use std::collections::BTreeSet;

use wrist_display::glass::lists::compose_sports;
use wrist_display::glass::pages::{BUILT_IN, EN_GB};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::text::{Across, Glass, Placed};
use wrist_logic::pages::Kind;

mod rules;

use rules::{check, looks, pinned, repaints, SIDES};

#[test]
fn every_sport_keeps_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |look_name, look| {
            for sport in Kind::ALL {
                let (glass, short) = compose_sports(sport, look);
                let what = format!("{sport:?}, {look_name}");
                assert_eq!(short, 0, "{what} is cut");
                check(&what, &glass, look);
            }
        });
    }
}

/// The page's words, the strip's icons and numbers left out.
fn words(glass: &Glass) -> Vec<String> {
    glass.lines().map(Placed::text).filter(|t| t.starts_with(|c: char| c.is_alphabetic() && c < '\u{E000}')).map(str::to_owned).collect()
}

const LOOK: Look = Look::new(Side::Right, &EN_GB);

#[test]
fn the_list_reads_its_name_the_sport_chosen_and_its_neighbours() {
    let all = Kind::ALL.map(|sport| words(&compose_sports(sport, LOOK).0));
    assert_eq!(all, [
        ["start", "cardio", "rowing", "squash"],
        ["start", "squash", "cardio", "volleyball"],
        ["start", "volleyball", "squash", "rowing"],
        ["start", "rowing", "volleyball", "cardio"],
    ]);
}

/// Scrolling changes what the lines say and never where they are.
#[test]
fn no_line_moves_as_the_sports_go_by() {
    for sport in Kind::ALL {
        let (glass, _) = compose_sports(sport, LOOK);
        let lines: BTreeSet<_> = glass.lines().filter(|l| !matches!(l.across, Across::Middle(_))).map(|l| l.baseline).collect();
        assert_eq!(lines, [37, 71, 130, 186].into(), "{sport:?}");
    }
}

#[test]
fn the_list_is_drawn_as_it_was_last_seen_and_repainted_the_same() {
    let white = Scheme::ALL[0].white();
    let mut all = Vec::new();
    for (scheme, side) in [(Scheme::ALL[0], SIDES[0]), (&white, SIDES[1])] {
        for sport in Kind::ALL {
            all.push((format!("{side:?} {sport:?}"), compose_sports(sport, Look { scheme, side, locale: &EN_GB }).0));
        }
    }
    repaints(&all.iter().map(|(_, glass)| *glass).collect::<Vec<_>>());
    pinned("lists", all);
}
