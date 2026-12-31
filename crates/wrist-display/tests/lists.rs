//! The lists of pages, sports and settings, by pressing Down round each, and the editors.

use std::collections::BTreeSet;

use wrist_ble::policy::status::PhoneStatus;
use wrist_display::glass::icons::Icon;
use wrist_display::glass::lists::{compose_edit, compose_list, compose_rows, Values};
use wrist_display::glass::pages::{Status, BUILT_IN, EN_GB};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::text::{Across, Glass, Placed};
use wrist_logic::pages::{Items, Kind, LogicalButton, Nav, Page, Press};
use wrist_logic::time::alarms::{Alarm, Days, Summary};
use wrist_logic::tuning::{Change, Scope, Setting, Tuning};
use wrist_logic::screens::Arrange;
use wrist_logic::wear::WearOrientation;
use wrist_logic::workout::{Activity, LAP};

mod rules;

use rules::{check, looks, pinned, repaints, SIDES};

const CARDIO: Scope = Scope::Sport(Kind::Cardio);

/// Everything GPS is set for.
fn scopes() -> impl Iterator<Item = Scope> {
    core::iter::once(Scope::Every).chain(Kind::ALL.into_iter().filter(|k| k.takes_gps()).map(Scope::Sport))
}

/// As supplied, with each named choice and with everything changed.
fn tunings() -> Vec<Tuning> {
    let mut all = vec![Tuning::default()];
    for scope in scopes() {
        let mut t = Tuning::default();
        for _ in 0..3 {
            t.apply(Change::NextMode(scope));
            all.push(t);
        }
        for s in Setting::ALL.into_iter().filter(|s| scope == Scope::Every || scope.takes(*s)) {
            for at in 0..u8::try_from(s.definition().choices.len()).unwrap() {
                t.apply(Change::Set(scope, s, at));
                all.push(t);
            }
        }
    }
    all
}

/// Every row of every list there is with `tuning`, by pressing Down round it.
fn rows(tuning: Tuning) -> Vec<(Page, Items, usize)> {
    let lists = [Page::SportPicker, Page::Utilities, Page::Settings].into_iter().chain(scopes().map(Page::Advanced)).chain(core::iter::once(Page::SetUp(Scope::Every))).chain(Kind::ALL.map(|k| Page::SetUp(Scope::Sport(k))));
    let lists = lists.chain([Page::Display]).chain(Kind::ALL.map(Page::Screens));
    let lists = lists.chain(Kind::ALL.into_iter().flat_map(|k| Activity::screens(k).iter().map(move |&id| Page::Screen(k, id))));
    let mut all = Vec::new();
    for page in lists {
        for gps in [true, false] {
            let mut nav = Nav::new();
            nav.tuned(tuning, gps);
            nav.take(page, 0);
            // Without the receiver, the settings every sport shares have no rows.
            let n = nav.rows().map_or(0, |(rows, _)| rows.len());
            for _ in 0..n {
                let (rows, at) = nav.rows().unwrap();
                all.push((page, rows, at));
                nav.pressed(Press { button: LogicalButton::Down, long: false }, 0, 0, None, None);
            }
        }
    }
    all
}

/// Every tuning in the first scheme, and some of them in the others: a colour moves nothing.
fn tried(look: Look) -> impl Iterator<Item = Tuning> {
    let plain = look.scheme.name == Scheme::ALL[0].name && look.scheme.base == Scheme::ALL[0].base;
    let mut all = tunings();
    let last = all.last_mut().unwrap();
    for kind in Kind::ALL {
        last.apply(Change::Arrange(kind, Activity::screens(kind)[1], Arrange::Earlier));
        last.apply(Change::Arrange(kind, Activity::screens(kind)[2], Arrange::Hide));
    }
    all.into_iter().rev().step_by(if plain { 1 } else { 9 })
}

fn values(tuning: Tuning, wear: WearOrientation, on: bool) -> Values {
    Values { alarms: if on { Summary::Next(Alarm::new(20, 8, Days::ONCE).unwrap()) } else { Summary::NoneDue }, phone: if on { PhoneStatus::Connected } else { PhoneStatus::Off }, strap: on, rower: on, wear, tuning, gps: on }
}

#[test]
fn every_row_of_every_list_keeps_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |look_name, look| {
            for tuning in tried(look) {
                for (page, rows, at) in rows(tuning) {
                    for (wear, on) in WearOrientation::ALL.into_iter().zip([true, false, true]) {
                        let (glass, short) = compose_list(page, &rows, at, &values(tuning, wear, on), look);
                        let what = format!("{page:?} {:?}, {look_name}", rows[at]);
                        assert_eq!(short, 0, "{what} is cut");
                        check(&what, &glass, look);
                    }
                }
            }
        });
    }
}

#[test]
fn every_choice_of_every_setting_keeps_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |look_name, look| {
            for (tuning, scope, s) in tried(look).flat_map(|t| scopes().flat_map(move |scope| Setting::ALL.map(|s| (t, scope, s)))) {
                for draft in 0..s.definition().choices.len() {
                    let (glass, short) = compose_edit(scope, s, draft, &tuning, look);
                    let what = format!("{s:?} {draft} for {scope:?}, {look_name}");
                    assert_eq!(short, 0, "{what} is cut");
                    check(&what, &glass, look);
                }
            }
        });
    }
}

/// The page's words, the strip's icons and numbers left out.
fn words(glass: &Glass) -> Vec<String> {
    glass.lines().map(Placed::text).filter(|t| t.starts_with(|c: char| c.is_alphabetic() && c < '\u{E000}') || t.contains([' ', ':'])).map(str::to_owned).collect()
}

const LOOK: Look = Look::new(Side::Right, &EN_GB);

#[test]
fn a_list_reads_its_name_the_row_chosen_what_it_is_set_to_and_its_neighbours() {
    let mut tuning = Tuning::default();
    tuning.apply(Change::NextMode(CARDIO));
    let of = |page| -> Vec<Vec<String>> {
        let all = rows(tuning).into_iter().filter(|r| r.0 == page);
        let shown = all.map(|(page, rows, at)| compose_list(page, &rows, at, &values(tuning, WearOrientation::LeftWrist, true), LOOK).0);
        shown.map(|g| words(&g)).collect()
    };
    assert_eq!(of(Page::SportPicker)[..3], [vec!["start", "cardio", "GPS on foot", "row", "run"], vec!["start", "run", "GPS on foot", "cardio", "walk"], vec!["start", "walk", "GPS on foot", "run", "squash"]]);
    assert_eq!(of(Page::Utilities)[0], ["utilities", "alarms", "20:08", "settings", "Bluetooth"]);
    assert_eq!(of(Page::Settings)[0], ["settings", "GPS", "off", "about", "heart strap"]);
    assert_eq!(of(Page::SetUp(CARDIO))[0], ["cardio", "GPS", "on foot", "advanced", "heart strap"]);
    assert_eq!(of(Page::SetUp(CARDIO))[2], ["cardio", "screens", "heart strap", "advanced"]);
    assert_eq!(of(Page::Display)[0], ["display", "face", "rail", "text", "ground"]);
    assert_eq!(of(Page::Screens(Kind::Running))[1], ["screens", "lap", "2 of 7", "pace", "laps"]);
    assert_eq!(of(Page::SetUp(Scope::Sport(Kind::Running)))[2], ["run", "auto lap", "off", "heart strap", "screens"]);
    // Two rows are not three.
    assert_eq!(of(Page::SetUp(Scope::Every))[..2], [vec!["every sport", "GPS", "off", "advanced"], vec!["every sport", "advanced", "GPS"]]);
    assert_eq!(of(Page::SetUp(Scope::Sport(Kind::Rowing)))[0], ["row", "rower", "chosen", "screens", "heart strap"]);
    assert_eq!(of(Page::Advanced(CARDIO))[1], ["advanced", "band", "L1 and L5", "movement", "sky angle"]);
    assert_eq!(of(Page::Advanced(CARDIO))[2], ["advanced", "sky angle", "5 deg", "band", "min signal"]);
}

/// A reset stays in its list with nothing left to do, and says so.
#[test]
fn a_reset_says_whether_anything_is_changed() {
    let screens = Page::Screens(Kind::Running);
    let last = |page, tuning| {
        let (page, all, at) = rows(tuning).into_iter().rfind(|r| r.0 == page).unwrap();
        let glass = compose_list(page, &all, at, &values(tuning, WearOrientation::LeftWrist, true), LOOK).0;
        let does = glass.lines().any(|l| l.text().starts_with(Icon::Accept.char()));
        (words(&glass)[1..3].to_vec(), does)
    };
    let run = Scope::Sport(Kind::Running);
    let changed = [(Page::Advanced(run), "reset GPS", Change::NextMode(run)), (Page::Advanced(Scope::Every), "reset GPS", Change::NextMode(Scope::Every)), (screens, "reset screens", Change::Arrange(Kind::Running, LAP, Arrange::Hide))];
    for (page, name, change) in changed {
        let mut tuning = Tuning::default();
        assert_eq!(last(page, tuning), (vec![name.to_owned(), "not changed".to_owned()], false));
        tuning.apply(change);
        assert_eq!(last(page, tuning), (vec![name.to_owned(), "changed".to_owned()], true));
    }
}

/// Moving the first screen earlier, or the last one later, does nothing, and has no tick beside it.
#[test]
fn a_screen_at_an_end_does_not_offer_to_go_past_it() {
    let run = Kind::Running;
    let ends = [Activity::screens(run)[0], *Activity::screens(run).last().unwrap()];
    let ticked = |id| {
        let all: Vec<_> = rows(Tuning::default()).into_iter().filter(|r| r.0 == Page::Screen(run, id)).collect();
        [0, 1].map(|at| compose_list(all[at].0, &all[at].1, at, &values(Tuning::default(), WearOrientation::LeftWrist, true), LOOK).0.lines().any(|l| l.text().starts_with(Icon::Accept.char())))
    };
    assert_eq!(ends.map(ticked), [[false, true], [true, false]]);
}

/// Large text says all that normal text does, and none of it smaller.
#[test]
fn large_text_leaves_nothing_out() {
    let large = Look { large: true, ..LOOK };
    for tuning in [Tuning::default(), tunings()[1]] {
        let lists = rows(tuning).into_iter().map(|(page, rows, at)| [LOOK, large].map(|look| compose_list(page, &rows, at, &values(tuning, WearOrientation::LeftWrist, true), look).0));
        let editors = Setting::ALL.into_iter().flat_map(|s| (0..s.definition().choices.len()).map(move |draft| [LOOK, large].map(|look| compose_edit(Scope::Every, s, draft, &tuning, look).0)));
        for [normal, large] in lists.chain(editors) {
            assert_eq!(words(&large), words(&normal));
            assert!(large.lines().zip(normal.lines()).all(|(l, n)| l.font.face.px >= n.font.face.px), "{:?}", words(&normal));
        }
    }
}

#[test]
fn no_two_choices_of_a_setting_read_alike() {
    for setting in Setting::ALL {
        let choices = setting.definition().choices.len();
        let read: BTreeSet<_> = (0..choices).map(|draft| words(&compose_edit(Scope::Every, setting, draft, &Tuning::default(), LOOK).0).remove(1)).collect();
        assert_eq!(read.len(), choices, "{setting:?}: {read:?}");
    }
}

#[test]
fn an_editor_says_whether_its_choice_is_the_default() {
    let mut tuning = Tuning::default();
    tuning.apply(Change::Set(Scope::Every, Setting::Horizon, 2));
    let says = |draft| words(&compose_edit(CARDIO, Setting::Horizon, draft, &tuning, LOOK).0);
    assert_eq!(says(2), ["sky angle", "10 deg", "the default", "battery", "not measured"]);
    assert_eq!(says(0)[1..3], ["0 deg", "default 10 deg"]);
}

#[test]
fn no_two_rows_of_a_list_read_alike() {
    for tuning in tunings() {
        for (page, rows, _) in rows(tuning).into_iter().filter(|r| r.2 == 0) {
            let read = |at| words(&compose_list(page, &rows, at, &values(tuning, WearOrientation::LeftWrist, true), LOOK).0).remove(1);
            let names: BTreeSet<_> = (0..rows.len()).map(read).collect();
            assert_eq!(names.len(), rows.len(), "{page:?}: {names:?}");
        }
    }
}

/// Scrolling changes what the lines say and never where they are.
#[test]
fn no_line_moves_as_the_rows_go_by() {
    let lines = |glass: &Glass| glass.lines().filter(|l| !matches!(l.across, Across::Middle(_))).map(|l| l.baseline).collect::<BTreeSet<_>>();
    let mut seen = BTreeSet::new();
    // With two rows, one of the neighbours is not there.
    for (page, rows, at) in rows(Tuning::default()).into_iter().filter(|r| r.1.len() > 2) {
        seen.insert(lines(&compose_list(page, &rows, at, &values(Tuning::default(), WearOrientation::LeftWrist, true), LOOK).0));
    }
    // The chosen row's name alone in its band, or over what it is set to.
    let rest = |chosen: &[i32]| [37, 71, 186].iter().chain(chosen).copied().collect::<BTreeSet<i32>>();
    assert_eq!(seen, [rest(&[116, 143]), rest(&[130])].into());
}

#[test]
fn only_a_list_over_another_page_has_the_arrow() {
    let icons = |under| {
        let (page, rows, at) = rows(Tuning::default())[0];
        let (glass, _) = compose_list(page, &rows, at, &values(Tuning::default(), WearOrientation::LeftWrist, true), Look { under, ..LOOK });
        glass.lines().filter(|l| l.text().starts_with(|c| c >= '\u{E000}')).count()
    };
    assert_eq!(icons(true), icons(false) + 1);
}

#[test]
fn a_list_is_drawn_as_it_was_last_seen_and_repainted_the_same() {
    let white = Scheme::ALL[0].white();
    let mut all = Vec::new();
    for (scheme, side, under, large) in [(*Scheme::ALL[0], SIDES[0], false, false), (white, SIDES[1], true, false), (*Scheme::ALL[0], SIDES[0], true, true)] {
        for (set, tuning) in [("as supplied", Tuning::default()), ("GPS on foot", tunings()[1])] {
            // How the watch looks and a sport's screens have nothing of GPS's.
            for (page, rows, at) in rows(tuning).into_iter().filter(|r| tuning == Tuning::default() || !matches!(r.0, Page::Display | Page::Screens(_) | Page::Screen(..))) {
                let look = Look { scheme, side, locale: &EN_GB, under, large };
                let glass = compose_list(page, &rows, at, &values(tuning, WearOrientation::LeftWrist, true), look).0;
                all.push((format!("{}{side:?} {page:?} {:?}, {set}", if large { "large " } else { "" }, rows[at]), glass));
            }
        }
    }
    for s in Setting::ALL.into_iter().filter(|s| !s.switches()) {
        for draft in 0..s.definition().choices.len() {
            all.push((format!("{s:?} {draft}"), compose_edit(CARDIO, s, draft, &tunings()[1], LOOK).0));
        }
    }
    repaints(&all.iter().map(|(_, glass)| *glass).collect::<Vec<_>>());
    pinned("lists", all);
}

#[test]
fn bluetooths_row_says_what_its_page_does() {
    let faults = PhoneStatus::Fault { cause: wrist_ble::policy::chip::FaultCause::StartFailed, retry_at: wrist_ble::Instant(0) };
    for (phone, says) in [(PhoneStatus::Off, "off"), (faults, "failed"), (PhoneStatus::Securing, "on"), (PhoneStatus::Connected, "on")] {
        let values = Values { phone, ..values(Tuning::default(), WearOrientation::LeftWrist, true) };
        let (glass, _) = compose_list(Page::Utilities, &[wrist_logic::pages::Item::Open(Page::Bluetooth)], 0, &values, Look::new(Side::Right, &EN_GB));
        assert!(glass.lines().any(|l| l.text() == says), "{phone:?}: {says}");
    }
}

/// Tried on the glass as it is chosen, with the arrow of the page Back goes to.
#[test]
fn a_look_being_chosen_is_drawn_in_it() {
    let mut nav = Nav::new();
    nav.take(Page::Edit(Scope::Every, Setting::Text), 0);
    let supplied = values(Tuning::default(), WearOrientation::LeftWrist, true);
    let page = |nav: &Nav, under| compose_rows(nav, &supplied, &Status::default(), Look { under, ..LOOK }).0;
    let mut large = Tuning::default();
    large.apply(Change::Set(Scope::Every, Setting::Text, 1));
    for (choice, tried) in [(0, Tuning::default()), (1, large)] {
        for under in [false, true] {
            let look = Look { under, ..Look::of(&tried, LOOK.side, LOOK.locale) };
            assert_eq!(page(&nav, under), compose_edit(Scope::Every, Setting::Text, choice, &supplied.tuning, look).0, "{choice} {under}");
        }
        assert_ne!(page(&nav, false), page(&nav, true));
        nav.pressed(Press { button: LogicalButton::Down, long: false }, 0, 0, None, None);
    }
}
