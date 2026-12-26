//! The layout's rules, over every kind of record at every size, standing, scheme, ground and side.

use wrist_display::glass::icons::Icon;
use wrist_display::glass::pages::{compose_battery, BUILT_IN, EN_GB};
use wrist_display::glass::scene::Scene;
use wrist_display::glass::scheme::{Place, Scheme};
use wrist_display::glass::sheet::{Look, Sheet, Side, SMALL, STRIP};
use wrist_display::glass::text::{Across, Glass};
use wrist_display::glass::widgets;
use wrist_display::l10n::Msg;
use wrist_logic::picker::Name;
use wrist_logic::power::ChargeNow;
use wrist_logic::record::{Kind, Label, Record, Severity, Standing, State};

mod rules;

use rules::{check, ink, looks, pinned, repaints, SIDES};

const AGES_S: [Option<u32>; 8] = [None, Some(0), Some(6), Some(59), Some(60), Some(3_599), Some(3_600), Some(99 * 3_600)];

/// `state`, old by `age_s` if any.
fn aged(kind: Kind, label: Label, state: State, age_s: Option<u32>) -> Record {
    Record::new(kind, label, age_s.map_or(Standing::Fresh(state), |s| Standing::Stale(state, s)))
}

/// Every kind with its shortest, longest and usual states, each current, old, missing and sought.
fn records() -> Vec<Record> {
    let states: [(Kind, Label, &[State]); 5] = [
        (Kind::Number, Label::Satellites, &[State::Number(0), State::Number(148), State::Number(9_999), State::Number(99_999)]),
        (Kind::Switch, Label::Bluetooth, &[State::On(false), State::On(true)]),
        (Kind::Alarm, Label::NextAlarm, &[State::At(71), State::At(20 * 60 + 8)]),
        (Kind::Battery, Label::Battery, &[State::Number(0), State::Number(9), State::Number(100)]),
        (Kind::HeartRate, Label::HeartRate, &[State::Number(9), State::Number(72), State::Number(148)]),
    ];
    assert_eq!(states.map(|s| s.0), Kind::ALL);
    let mut all = Vec::new();
    for (kind, label, states) in states {
        let of = (kind == Kind::Battery).then_some(100);
        for name in [label, Label::Given(Name::of(b"i"))] {
            for &state in states {
                for age_s in AGES_S {
                    for severity in [Severity::Normal, Severity::Notice] {
                        all.push(Record { of, severity, ..aged(kind, name, state, age_s) });
                    }
                }
            }
            for standing in [Standing::Gone, Standing::Waiting] {
                all.push(Record { of, ..Record::new(kind, name, standing) });
            }
        }
    }
    all
}

/// `r` at each size: a card, its page, a row chosen and not, and marks on the face's strip.
fn sizes(r: &Record, look: Look) -> Vec<(&'static str, (Glass, u8))> {
    let sheet = |f: &dyn Fn(&mut Sheet)| {
        let mut s = Sheet::new(look);
        f(&mut s);
        s.done()
    };
    let details = [Msg::BatteryOnCell, Msg::BatteryCellMv { mv: 4_405 }];
    vec![
        ("card", sheet(&|s| {
            s.strip(Place::Glances, Some(Icon::Open), Some((11, 12)), Some(Icon::Go));
            widgets::card(s, r, None);
        })),
        ("card with a detail", sheet(&|s| {
            s.strip(Place::Start, Some(Icon::Go), Some((0, 2)), None);
            widgets::card(s, r, Some(details[0]));
        })),
        ("page", sheet(&|s| {
            s.strip(Place::Glances, None, None, None);
            widgets::page(s, r, details);
        })),
        ("lines", sheet(&|s| {
            s.strip(Place::Utilities, Some(Icon::Open), Some((8, 9)), None);
            for i in 0..3 {
                widgets::line(s, r, 24 + i * widgets::LINE_ROWS, i == 1);
            }
        })),
        ("marks", sheet(&|s| {
            s.strip(Place::Face, None, None, None);
            let paint = s.look.scheme.place(Place::Face);
            // A time takes two rows, so there is room for one.
            for &middle in if r.kind == Kind::Alarm { &[widgets::MARK][..] } else { &widgets::MARKS } {
                widgets::mark(s, r, middle, paint);
            }
        })),
    ]
}

#[test]
fn every_record_at_every_size_keeps_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |look_name, look| {
            for r in records() {
                for (size, (glass, short)) in sizes(&r, look) {
                    let what = format!("{size} of {r:?}, {look_name}");
                    assert_eq!(short, 0, "{what} is cut");
                    check(&what, &glass, look);
                }
            }
        });
    }
}

#[test]
fn every_state_is_drawn_whole() {
    for side in SIDES {
        let look = Look::new(side, &EN_GB);
        let states = (0..=999).map(|n| (Kind::HeartRate, Label::HeartRate, State::Number(n)));
        let times = (0..24 * 60).map(|m| (Kind::Alarm, Label::NextAlarm, State::At(m)));
        for (kind, label, state) in states.chain(times) {
            let r = aged(kind, label, state, Some(61));
            for (size, (glass, short)) in sizes(&r, look) {
                assert_eq!(short, 0, "{size} of {state:?}");
                check(&format!("{size} of {state:?}"), &glass, look);
            }
        }
        for pct in 0..=100 {
            for external in [None, Some(false), Some(true)] {
                let (glass, short) = compose_battery(ChargeNow::of(pct), external, Some((2, 3)), look);
                assert_eq!(short, 0, "{pct} %");
                check(&format!("{pct} %"), &glass, look);
                assert!(glass.lines().any(|l| l.text() == pct.to_string()), "{pct} % is read");
                let on_usb = glass.lines().any(|l| l.text().contains("on USB"));
                assert_eq!(on_usb, external == Some(true), "{pct} % on external power says so");
            }
        }
    }
}

#[test]
fn no_number_is_ever_drawn_in_part() {
    for n in [0, 9, 99, 148, 999, 1_000, 9_999, 99_999, 1_234_567, u32::MAX] {
        let r = aged(Kind::Number, Label::Satellites, State::Number(n), None);
        for (size, (glass, _)) in sizes(&r, Look::new(Side::Right, &EN_GB)) {
            let read: Vec<_> = glass.lines().map(|l| l.text().to_owned()).collect();
            let whole = read.contains(&n.to_string());
            assert!(whole || size == "marks" && read.iter().any(|l| l == "..."), "{size} of {n}: {read:?}");
        }
    }
}

#[test]
fn a_name_too_long_ends_in_an_ellipsis_and_costs_nothing_else() {
    for side in SIDES {
        let look = Look::new(side, &EN_GB);
        for name in ["WWWWWWWWWWWWWWWWWWWW", "Polar H10 A1B2C3D4", "a name with no end t"] {
            let r = aged(Kind::HeartRate, Label::Given(Name::of(name.as_bytes())), State::Number(142), None);
            for (size, (glass, _)) in sizes(&r, look) {
                check(&format!("{size} of {name}"), &glass, look);
                for l in glass.lines().filter(|l| l.text().len() > 3 && name.starts_with(&l.text()[..3])) {
                    assert!(l.text() == name || l.text().ends_with("...") || l.text().ends_with('\u{2026}'), "{size}: {:?}", l.text());
                }
                assert!(glass.lines().any(|l| l.text().contains("142")), "{size} of {name} keeps its state");
            }
        }
    }
}

/// What is read of `r` at `size`, a line at a time.
fn read(r: &Record, size: &str) -> Vec<String> {
    let all = sizes(r, Look::new(Side::Right, &EN_GB));
    let (_, (glass, _)) = all.iter().find(|s| s.0 == size).expect("a size");
    glass.lines().map(|l| l.text().to_owned()).collect()
}

#[test]
fn what_is_old_missing_or_sought_says_so_at_every_size() {
    let r = |standing| Record::new(Kind::HeartRate, Label::HeartRate, standing);
    let bpm = State::Number(72);
    let has = |lines: &[String], text: &str| lines.iter().any(|l| l.contains(text));
    for size in ["card", "card with a detail", "page", "lines"] {
        assert!(!has(&read(&r(Standing::Fresh(bpm)), size), "old"), "{size}");
        for (age_s, says) in [(6, "6 s old"), (60, "1 min old"), (3_599, "59 min old"), (7_200, "2 h old")] {
            let lines = read(&r(Standing::Stale(bpm, age_s)), size);
            assert!(has(&lines, says) && has(&lines, "72"), "{size}: {lines:?}");
        }
        assert!(has(&read(&r(Standing::Gone), size), "no reading"), "{size}");
        assert!(has(&read(&r(Standing::Waiting), size), "waiting"), "{size}");
    }
    assert!(!read(&r(Standing::Fresh(bpm)), "marks").iter().any(|l| l == "?"));
    assert!(read(&r(Standing::Stale(bpm, 6)), "marks").iter().any(|l| l == "?"));
    assert!(read(&r(Standing::Gone), "marks").iter().any(|l| l == "--"));
}

#[test]
fn a_value_that_ages_or_comes_moves_nothing_else() {
    let at = |standing| {
        let all = sizes(&Record::new(Kind::HeartRate, Label::HeartRate, standing), Look::new(Side::Right, &EN_GB));
        let (glass, _) = all[0].1;
        glass.lines().map(|l| l.baseline).collect::<Vec<_>>()
    };
    let fresh = at(Standing::Fresh(State::Number(72)));
    assert_eq!(fresh, at(Standing::Stale(State::Number(72), 90)));
    assert_eq!(fresh, at(Standing::Fresh(State::Number(148))));
    assert_eq!(fresh.len(), at(Standing::Waiting).len());
}

#[test]
fn repainting_what_changed_leaves_what_a_whole_render_draws() {
    let mut frames = Vec::new();
    looks(&EN_GB, &mut |_, look| {
        for r in records().iter().step_by(11) {
            frames.extend(sizes(r, look).into_iter().map(|(_, (glass, _))| glass));
        }
    });
    repaints(&frames);
}

/// The strip stands beside Select and Back, wherever the wear puts them.
#[test]
fn the_strip_is_on_the_side_select_is_worn() {
    use wrist_logic::wear::WearOrientation::{LeftWrist, Inverted180, RightWristMirrored};
    assert_eq!([LeftWrist, RightWristMirrored, Inverted180].map(Side::worn), [Side::Right, Side::Left, Side::Right]);
}

#[test]
fn a_level_that_moves_repaints_only_between_its_ends() {
    for look in SIDES.map(|side| Look::new(side, &EN_GB)) {
        let page = |pct| Scene::of(&compose_battery(ChargeNow::of(pct), Some(false), None, look).0);
        let changed = |from, to| (0..240).filter(|&x| page(to).changed_columns(Some(&page(from)))[x]).collect::<Vec<_>>();
        // The two digits and the level's end, of a level drawn across the whole glass.
        let step = changed(52, 53);
        assert!((1..130).contains(&step.len()), "{step:?}");
        assert_eq!((step, changed(52, 52)), (changed(53, 52), Vec::new()));
    }
}

#[test]
fn every_widget_is_drawn_as_it_was_last_seen() {
    let mut all = Vec::new();
    for side in SIDES {
        let look = Look::new(side, &EN_GB);
        for (kind, label, state) in [
            (Kind::Number, Label::Satellites, State::Number(9_999)),
            (Kind::Switch, Label::Bluetooth, State::On(false)),
            (Kind::Switch, Label::Bluetooth, State::On(true)),
            (Kind::Alarm, Label::NextAlarm, State::At(20 * 60 + 8)),
            (Kind::Battery, Label::Battery, State::Number(100)),
            (Kind::Battery, Label::Battery, State::Number(37)),
            (Kind::HeartRate, Label::HeartRate, State::Number(72)),
            (Kind::HeartRate, Label::HeartRate, State::Number(148)),
        ] {
            let of = (kind == Kind::Battery).then_some(100);
            for standing in [Standing::Fresh(state), Standing::Stale(state, 61), Standing::Waiting, Standing::Gone] {
                for severity in [Severity::Normal, Severity::Notice] {
                    let r = Record { of, severity, ..Record::new(kind, label, standing) };
                    all.extend(sizes(&r, look).into_iter().map(|(size, (g, _))| (format!("{side:?} {size} {kind:?} {standing:?} {severity:?}"), g)));
                }
            }
        }
        for scheme in Scheme::ALL.into_iter().flat_map(|s| [*s, s.white()]) {
            let page = compose_battery(ChargeNow::of(37), None, Some((2, 3)), Look { scheme: &scheme, ..look }).0;
            all.push((format!("{side:?} battery in {} on {:?}", scheme.name, scheme.base.ground), page));
        }
        for icon in Icon::ALL {
            let mut s = Sheet::new(look);
            s.strip(Place::Glances, Some(icon), Some((0, 3)), Some(icon));
            all.push((format!("{side:?} strip {icon:?}"), s.done().0));
        }
        for (pct, external, place) in [(100, Some(true), Some((2, 3))), (37, Some(false), Some((2, 3))), (5, None, None)] {
            all.push((format!("{side:?} battery {pct} {external:?} {place:?}"), compose_battery(ChargeNow::of(pct), external, place, look).0));
        }
    }
    pinned("widgets", all);
}

/// Words on the strip end 3 columns from its inner edge, and moved off its axis so far that they
/// do, on either side.
#[test]
fn the_strip_holds_as_much_on_either_side() {
    let lines = ["i", "11", "100", "1000", "wii", "wiii", "wil", "will", "wide", "www", "10000", "wider", "wwww", "100000"];
    let held = SIDES.map(|side| {
        let mut sheet = Sheet::new(Look::new(side, &EN_GB));
        lines.map(|words| {
            let mut one = Sheet::new(sheet.look);
            one.line(SMALL, 120, (Across::Middle(120), sheet.base()), |l| l.push_verbatim(words));
            let wide = one.done().0.lines().next().and_then(ink).map(|(columns, _)| columns).unwrap();
            let x = sheet.beside_axis(wide.end - wide.start);
            let fits = [sheet.axis(), x].map(|x| sheet.fits(SMALL, 120, Across::Middle(x), |l| l.push_verbatim(words)));
            // Towards the round edge.
            let out = if side == Side::Right { x - sheet.axis() } else { sheet.axis() - x };
            if fits[1] {
                sheet.line(SMALL, 120, (Across::Middle(x), sheet.base()), |l| l.push_verbatim(words));
            }
            (wide.end - wide.start, fits, out)
        })
    });
    assert_eq!(held[0], held[1]);
    for (wide, [on_axis, moved], out) in held[0] {
        // The axis is 20 from the inner edge.
        assert_eq!(on_axis, wide <= 34, "{wide} wide");
        assert_eq!((out > 0, on_axis || !moved || wide <= STRIP), (!on_axis, true), "{wide} wide, moved {out}");
    }
}

#[test]
fn each_line_cut_short_is_said_to_be() {
    let mut sheet = Sheet::new(Look::new(Side::Right, &EN_GB));
    let how = (sheet.edge(), sheet.base());
    for (i, words) in ["fits", "far too long for the glass", "fits", "nor does this at any size"].into_iter().enumerate() {
        sheet.line(SMALL, 90 + 24 * i32::try_from(i).unwrap(), how, |l| l.push_verbatim(words));
    }
    assert_eq!(sheet.done().1, 0b1010);
}

/// However its text begins.
#[test]
fn an_icon_is_as_far_from_any_text_it_leads() {
    let apart = |side, words| {
        let mut sheet = Sheet::new(Look::new(side, &EN_GB));
        sheet.marked(Icon::Heart, SMALL, 120, sheet.base(), |l| l.push_verbatim(words));
        let (glass, short) = sheet.done();
        assert_eq!(short, 0);
        let [icon, text] = [0, 1].map(|i| ink(glass.lines().nth(i).unwrap()).unwrap().0);
        text.start - icon.end
    };
    for side in SIDES {
        let all = ["bpm", "jam", "100", "Will", "4", "Tea"].map(|words| apart(side, words));
        assert!(all.iter().all(|a| *a == all[0] && *a > 0), "{side:?}: {all:?}");
    }
}

#[test]
fn a_page_with_none_beside_it_has_no_number() {
    let numbers = |at| {
        let mut sheet = Sheet::new(Look::new(Side::Right, &EN_GB));
        sheet.strip(Place::Glances, None, at, None);
        sheet.done().0.lines().map(|l| l.text().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!((numbers(None), numbers(Some((0, 1)))), (vec![], vec![]));
    assert_eq!(numbers(Some((0, 2))), ["1", "2"]);
}
