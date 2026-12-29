//! The lists of pages and of sports, by pressing Down round each.

use std::collections::BTreeSet;

use wrist_display::glass::lists::{compose_list, Values};
use wrist_display::glass::pages::{BUILT_IN, EN_GB};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::text::{Across, Glass, Placed};
use wrist_logic::pages::{Items, LogicalButton, Nav, Page, Press};
use wrist_logic::time::alarms::{Alarm, Days, Summary};
use wrist_logic::wear::WearOrientation;

mod rules;

use rules::{check, looks, pinned, repaints, SIDES};

/// Each list with each of its rows chosen.
fn rows() -> Vec<(Page, Items, usize)> {
    let mut all = Vec::new();
    for page in [Page::SportPicker, Page::Utilities, Page::Settings] {
        let mut nav = Nav::new();
        nav.take(page, 0);
        for _ in 0..nav.rows().unwrap().0.len() {
            let (rows, at) = nav.rows().unwrap();
            all.push((page, rows, at));
            nav.pressed(Press { button: LogicalButton::Down, long: false }, 0, 0, None, None);
        }
    }
    all
}

fn values(wear: WearOrientation, on: bool) -> Values {
    Values { alarms: if on { Summary::Next(Alarm::new(20, 8, Days::ONCE).unwrap()) } else { Summary::NoneDue }, radio: on, strap: on, wear }
}

#[test]
fn every_row_of_every_list_keeps_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |look_name, look| {
            for (page, rows, at) in rows() {
                for (wear, on) in WearOrientation::ALL.into_iter().flat_map(|w| [(w, true), (w, false)]) {
                    let (glass, short) = compose_list(page, &rows, at, &values(wear, on), look);
                    let what = format!("{page:?} {:?}, {look_name}", rows[at]);
                    assert_eq!(short, 0, "{what} is cut");
                    check(&what, &glass, look);
                }
            }
        });
    }
}

/// The page's words, the strip's icons and numbers left out.
fn words(glass: &Glass) -> Vec<String> {
    glass.lines().map(Placed::text).filter(|t| t.starts_with(|c: char| c.is_alphabetic() && c < '\u{E000}') || t.contains(':')).map(str::to_owned).collect()
}

const LOOK: Look = Look::new(Side::Right, &EN_GB);

#[test]
fn a_list_reads_its_name_the_row_chosen_what_it_is_set_to_and_its_neighbours() {
    let all = |page, on| -> Vec<Vec<String>> {
        let all = rows().into_iter().filter(|r| r.0 == page);
        all.map(|(page, rows, at)| words(&compose_list(page, &rows, at, &values(WearOrientation::LeftWrist, on), LOOK).0)).collect()
    };
    assert_eq!(all(Page::SportPicker, true)[..2], [["start", "cardio", "rowing", "squash"], ["start", "squash", "cardio", "volleyball"]]);
    assert_eq!(all(Page::Utilities, true)[..2], [["utilities", "alarms", "20:08", "settings", "Bluetooth"], ["utilities", "Bluetooth", "on", "alarms", "settings"]]);
    assert_eq!(all(Page::Utilities, false)[..2], [["utilities", "alarms", "none due", "settings", "Bluetooth"], ["utilities", "Bluetooth", "off", "alarms", "settings"]]);
    assert_eq!(all(Page::Settings, true)[0], ["settings", "heart strap", "chosen", "about", "rower"]);
}

#[test]
fn no_two_rows_of_a_list_read_alike() {
    let mut seen = BTreeSet::new();
    for (page, rows, at) in rows() {
        let read = words(&compose_list(page, &rows, at, &values(WearOrientation::LeftWrist, true), LOOK).0);
        assert!(seen.insert((read[0].clone(), read[1].clone())), "{read:?}");
    }
}

/// Scrolling changes what the lines say and never where they are.
#[test]
fn no_line_moves_as_the_rows_go_by() {
    let lines = |glass: &Glass| glass.lines().filter(|l| !matches!(l.across, Across::Middle(_))).map(|l| l.baseline).collect::<BTreeSet<_>>();
    let mut seen = BTreeSet::new();
    for (page, rows, at) in rows() {
        seen.insert(lines(&compose_list(page, &rows, at, &values(WearOrientation::LeftWrist, true), LOOK).0));
    }
    // The chosen row's name alone in its band, or over what it is set to.
    let rest = |chosen: &[i32]| [37, 71, 186].iter().chain(chosen).copied().collect::<BTreeSet<i32>>();
    assert_eq!(seen, [rest(&[116, 143]), rest(&[130])].into());
}

#[test]
fn only_a_list_over_another_page_has_the_arrow() {
    let icons = |under| {
        let (page, rows, at) = rows()[0];
        let (glass, _) = compose_list(page, &rows, at, &values(WearOrientation::LeftWrist, true), Look { under, ..LOOK });
        glass.lines().filter(|l| l.text().starts_with(|c| c >= '\u{E000}')).count()
    };
    assert_eq!(icons(true), icons(false) + 1);
}

#[test]
fn a_list_is_drawn_as_it_was_last_seen_and_repainted_the_same() {
    let white = Scheme::ALL[0].white();
    let mut all = Vec::new();
    for (scheme, side, under) in [(Scheme::ALL[0], SIDES[0], false), (&white, SIDES[1], true)] {
        for (page, rows, at) in rows() {
            let look = Look { scheme, side, locale: &EN_GB, under };
            all.push((format!("{side:?} {page:?} {:?}", rows[at]), compose_list(page, &rows, at, &values(WearOrientation::LeftWrist, true), look).0));
        }
    }
    repaints(&all.iter().map(|(_, glass)| *glass).collect::<Vec<_>>());
    pinned("lists", all);
}
