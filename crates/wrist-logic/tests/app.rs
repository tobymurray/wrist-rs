//! An app's own screens, keys, menu and conditions.

use wrist_logic::app::{shown, App, Came, Does, Go, Key, Now, Screen, ScreenId, Table, Visit, MENU_WAITS_MS, MOST_DEEP, MOST_ROWS, MOST_SCREENS};
use wrist_logic::pages::{LogicalButton, Press};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    Lap,
    Finish,
    ZoomIn,
    ZoomOut,
    Aim(i8),
    Choose,
}

const HEART: ScreenId = ScreenId(1);
const LAP: ScreenId = ScreenId(2);
const SPLITS: ScreenId = ScreenId(3);
const MAP: ScreenId = ScreenId(4);
/// A navigation screen of the app's own.
const WHEEL: ScreenId = ScreenId(5);

const RUN: Table<Cmd> = Table {
    screens: &[
        Screen::new(HEART),
        Screen::new(LAP),
        Screen::new(SPLITS),
        Screen { id: MAP, keys: &[(Key::Up, Does::Do(Cmd::ZoomIn)), (Key::Down, Does::Do(Cmd::ZoomOut))] },
    ],
    order: Some(&[HEART, LAP]),
    keys: &[(Key::Back, Does::Do(Cmd::Lap))],
    menu: &[Does::Go(Go::Nowhere), Does::Do(Cmd::Finish)],
};

/// Only a screen.
const PLAIN: Table<Cmd> = Table::scrolling(&[Screen::new(HEART)]);

fn screen<A: App>(visit: &Visit<A::Command>, app: &A) -> ScreenId {
    visit.up(app, 0).unwrap().screen
}

fn row<A: App>(visit: &Visit<A::Command>, app: &A) -> Option<usize> {
    visit.up(app, 0).unwrap().row
}

/// An app that decides as it goes: the map only with a fix, Back a lap only while recording, and
/// a navigation screen that opens whichever screen it is aimed at.
struct Trail {
    recording: bool,
    fix: bool,
    aim: usize,
}

const AIMS: [ScreenId; 3] = [HEART, SPLITS, MAP];

impl Trail {
    fn run(&mut self, command: Cmd) -> Go {
        if let Cmd::Aim(by) = command {
            self.aim = self.aim.wrapping_add_signed(by.into()) % AIMS.len();
        }
        match command {
            Cmd::Choose if AIMS[self.aim] != MAP || self.fix => Go::To(AIMS[self.aim]),
            Cmd::Finish => {
                self.recording = false;
                Go::Leave
            }
            _ => Go::Nowhere,
        }
    }

    fn press(&mut self, visit: &mut Visit<Cmd>, key: Key) -> Came<Cmd> {
        match visit.press(self, key, 0) {
            Came::Do(command) => {
                let go = self.run(command);
                visit.go(self, go, 0)
            }
            came => came,
        }
    }
}

impl App for Trail {
    type Command = Cmd;

    fn has(&self, screen: ScreenId) -> bool {
        match screen {
            WHEEL => true,
            MAP => self.fix,
            _ => RUN.has(screen),
        }
    }

    fn order(&self, at: usize) -> Option<ScreenId> {
        let order: &[ScreenId] = if self.recording { &[HEART, LAP] } else { &[HEART] };
        order.get(at).copied()
    }

    fn key(&self, screen: ScreenId, key: Key) -> Option<Does<Cmd>> {
        match (screen, key) {
            (WHEEL, Key::Up) => Some(Does::Do(Cmd::Aim(-1))),
            (WHEEL, Key::Down) => Some(Does::Do(Cmd::Aim(1))),
            (WHEEL, Key::Select) => Some(Does::Do(Cmd::Choose)),
            (HEART | LAP, Key::Back) if self.recording => Some(Does::Do(Cmd::Lap)),
            (HEART | LAP, Key::Select) => Some(Does::Go(Go::To(WHEEL))),
            (HEART, Key::HeldSelect) if self.recording => Some(Does::Do(Cmd::Finish)),
            _ => None,
        }
    }
}

#[test]
fn no_hold_but_selects_is_an_apps() {
    for button in LogicalButton::ALL {
        for long in [false, true] {
            assert_eq!(Key::of(Press { button, long }).is_some(), !long || button == LogicalButton::Select, "{button:?} {long}");
        }
    }
}

#[test]
fn an_app_that_says_nothing_leaves_with_back_and_has_no_menu() {
    let mut visit = Visit::new();
    for key in [Key::Up, Key::Down, Key::Select, Key::HeldSelect] {
        assert_eq!(visit.press(&PLAIN, key, 0), Came::Nothing, "{key:?}");
    }
    assert_eq!(visit.press(&PLAIN, Key::Back, 0), Came::Left);
}

#[test]
fn an_app_with_no_screen_takes_no_press() {
    let none = Table { order: Some(&[]), ..RUN };
    let mut visit = Visit::new();
    assert_eq!(visit.up(&none, 0), None);
    for key in Key::ALL {
        assert_eq!(visit.press(&none, key, 0), Came::Nothing, "{key:?}");
    }
}

/// Up and Down go round any number of screens, and the place says where.
#[test]
fn up_and_down_go_round_one_screen_or_twelve() {
    for n in [1u16, 2, 5, 12] {
        let screens: Vec<Screen<Cmd>> = (0..n).map(|i| Screen::new(ScreenId(i))).collect();
        let app = Table::scrolling(&screens);
        let n = usize::from(n);
        let mut visit = Visit::new();
        for i in 0..n * 2 {
            assert_eq!(visit.up(&app, 0).unwrap().place, Some((i % n, n)));
            visit.press(&app, Key::Down, 0);
        }
        visit.press(&app, Key::Up, 0);
        assert_eq!(visit.up(&app, 0).unwrap().place, Some((n - 1, n)));
    }
}

/// [`RUN`] in the order given, as one the wearer chose would be.
const fn ordered(order: &[ScreenId]) -> Table<'_, Cmd> {
    Table { order: Some(order), ..RUN }
}

#[test]
fn the_order_is_kept_to_the_screens_the_app_has_each_once() {
    let ids = |order: &[ScreenId]| shown(&ordered(order)).collect::<Vec<_>>();
    assert_eq!(ids(&[MAP, HEART]), [MAP, HEART]);
    assert_eq!(ids(&[ScreenId(99), SPLITS]), [SPLITS], "one it does not have is skipped");
    assert_eq!(ids(&[LAP, HEART, LAP]), [LAP, HEART], "one there twice is shown once");
}

/// An alert or a trip to the face comes back to the same screen, whatever the order became.
#[test]
fn the_screen_is_remembered_by_its_number() {
    let mut visit = Visit::new();
    let app = ordered(&[HEART, LAP, SPLITS]);
    assert_eq!(visit.press(&app, Key::Down, 0), Came::Moved);
    assert_eq!(visit.press(&app, Key::Back, 0), Came::Do(Cmd::Lap));
    visit.away();
    assert_eq!(screen(&visit, &ordered(&[SPLITS, HEART, LAP])), LAP);
    assert_eq!(screen(&visit, &ordered(&[SPLITS, HEART])), SPLITS, "gone from it, the first");
}

#[test]
fn the_menu_has_the_buttons_until_it_closes() {
    let mut visit = Visit::new();
    assert_eq!(visit.press(&RUN, Key::Select, 0), Came::Moved);
    assert_eq!(row(&visit, &RUN), Some(0));
    assert_eq!(visit.now(&RUN, Key::Back, 0), Some(Now::CloseMenu), "no lap");
    assert_eq!(visit.press(&RUN, Key::Back, 0), Came::Moved);
    assert_eq!((row(&visit, &RUN), screen(&visit, &RUN)), (None, HEART));

    visit.press(&RUN, Key::Select, 0);
    assert_eq!(visit.press(&RUN, Key::Select, 0), Came::Moved, "keep going");
    assert_eq!(row(&visit, &RUN), None);

    for to_finish in [Key::Up, Key::Down] {
        visit.press(&RUN, Key::Select, 0);
        visit.press(&RUN, to_finish, 0);
        assert_eq!(visit.press(&RUN, Key::Select, 0), Came::Do(Cmd::Finish));
        assert_eq!(row(&visit, &RUN), None);
    }
    visit.press(&RUN, Key::Select, 0);
    visit.away();
    assert_eq!(row(&visit, &RUN), None, "closed by going to the face");
}

/// A map zooms by Up and Down, so its menu has the way on that they no longer give.
#[test]
fn a_screen_that_takes_up_and_down_can_still_be_left() {
    let app = ordered(&[MAP, HEART]);
    let mut visit = Visit::new();
    assert_eq!(visit.press(&app, Key::Up, 0), Came::Do(Cmd::ZoomIn));
    assert_eq!(visit.press(&app, Key::Down, 0), Came::Do(Cmd::ZoomOut));
    assert_eq!(visit.menu(&app, 0).collect::<Vec<_>>(), [Does::Go(Go::Nowhere), Does::Do(Cmd::Finish), Does::Go(Go::Next)]);
    assert_eq!(visit.menu(&ordered(&[MAP]), 0).count(), 2, "the only screen shown needs none");
    for key in [Key::Select, Key::Up, Key::Select] {
        visit.press(&app, key, 0);
    }
    assert_eq!(screen(&visit, &app), HEART);
    assert_eq!(visit.menu(&app, 0).count(), 2);
}

/// A menu is for the screen it was opened on and the row it marks, and closes once either goes or
/// it has waited long enough.
#[test]
fn a_menu_goes_with_its_screen_its_row_and_its_time() {
    let mut visit = Visit::new();
    visit.press(&RUN, Key::Select, 1_000);
    visit.press(&RUN, Key::Down, 2_000);
    let row = |app: &Table<Cmd>, now| visit.up(app, now).unwrap().row;
    let ends = 2_000 + MENU_WAITS_MS;
    assert_eq!((row(&RUN, ends - 1), row(&RUN, ends)), (Some(1), None));
    assert_eq!((visit.closes_ms(&RUN, ends - 1), visit.closes_ms(&RUN, ends)), (Some(ends), None));
    assert_eq!(row(&Table { menu: &[Does::Do(Cmd::Finish), Does::Go(Go::Nowhere)], ..RUN }, 2_000), Some(0), "the row, wherever it is now");
    let without = Table { menu: &[Does::Go(Go::Nowhere), Does::Do(Cmd::Lap)], ..RUN };
    assert_eq!(row(&without, 2_000), None);
    assert_eq!(row(&ordered(&[LAP, SPLITS]), 2_000), None, "another screen up");
    let mut late = visit;
    assert_eq!((late.press(&RUN, Key::Select, ends), late.up(&RUN, ends).unwrap().row), (Came::Moved, Some(0)), "opened afresh");
    assert_eq!(visit.press(&without, Key::Back, 2_000), Came::Do(Cmd::Lap), "closed, so Back is the app's");
}

/// Held Select is the app's to take, and does nothing in the menu.
#[test]
fn a_held_select_does_nothing_until_taken() {
    let holds = Table { keys: &[(Key::HeldSelect, Does::Do(Cmd::ZoomIn))], ..RUN };
    let mut visit = Visit::new();
    assert_eq!(visit.press(&RUN, Key::HeldSelect, 0), Came::Nothing);
    assert_eq!(visit.press(&holds, Key::HeldSelect, 0), Came::Do(Cmd::ZoomIn));
    visit.press(&holds, Key::Select, 0);
    assert_eq!(visit.press(&holds, Key::HeldSelect, 0), Came::Nothing);
    assert_eq!(row(&visit, &holds), Some(0));
}

/// The same button on the same screen does what the app says as things stand.
#[test]
fn what_a_key_does_may_depend_on_the_app() {
    let mut trail = Trail { recording: true, fix: false, aim: 0 };
    let mut visit = Visit::new();
    assert_eq!(visit.now(&trail, Key::Back, 0), Some(Now::Does(Does::Do(Cmd::Lap))));
    assert_eq!(visit.up(&trail, 0).unwrap().place, Some((0, 2)));
    trail.recording = false;
    assert_eq!(visit.now(&trail, Key::Back, 0), Some(Now::Does(Does::Go(Go::Back))));
    assert_eq!(visit.up(&trail, 0).unwrap().place, Some((0, 1)));
    trail.recording = true;
    assert_eq!(trail.press(&mut visit, Key::HeldSelect), Came::Left, "its answer to a command moves too");
    assert!(!trail.recording);
}

/// A navigation screen of the app's own, in no list, opens another by a condition of its own, and
/// Back goes one step at a time.
#[test]
fn an_app_may_bring_its_own_navigation_screen() {
    let mut trail = Trail { recording: true, fix: false, aim: 0 };
    let mut visit = Visit::new();
    trail.press(&mut visit, Key::Down);
    assert_eq!(trail.press(&mut visit, Key::Select), Came::Moved);
    let up = visit.up(&trail, 0).unwrap();
    assert_eq!((up.screen, up.place), (WHEEL, None));
    trail.press(&mut visit, Key::Down);
    trail.press(&mut visit, Key::Down);
    assert_eq!(trail.press(&mut visit, Key::Select), Came::Nothing, "no map without a fix");
    trail.fix = true;
    assert_eq!(trail.press(&mut visit, Key::Select), Came::Moved);
    visit.away();
    assert_eq!(screen(&visit, &trail), MAP, "remembered from the face");
    for back in [WHEEL, LAP] {
        assert_eq!(trail.press(&mut visit, Key::Back), Came::Moved);
        assert_eq!(screen(&visit, &trail), back);
    }
}

/// A screen the app stops having gives way to the one it was opened from.
#[test]
fn a_screen_that_goes_gives_way_to_the_one_under_it() {
    let mut trail = Trail { recording: true, fix: true, aim: 2 };
    let mut visit = Visit::new();
    trail.press(&mut visit, Key::Select);
    trail.press(&mut visit, Key::Select);
    assert_eq!(screen(&visit, &trail), MAP);
    trail.fix = false;
    assert_eq!(screen(&visit, &trail), WHEEL);
    assert_eq!(trail.press(&mut visit, Key::Back), Came::Moved);
    assert_eq!(screen(&visit, &trail), HEART);
    trail.fix = true;
    assert_eq!(screen(&visit, &trail), HEART, "it does not come back by itself");
}

/// However screens open each other, Back is out of the app in a bounded number of presses.
#[test]
fn the_way_back_is_bounded() {
    let screens: Vec<Screen<Cmd>> = (0..40).map(|i| Screen::new(ScreenId(i))).collect();
    let app = Table { order: Some(&[ScreenId(0)]), ..Table::scrolling(&screens) };
    let mut visit = Visit::new();
    for id in 1..40 {
        assert_eq!(visit.go(&app, Go::To(ScreenId(id)), 0), Came::Moved);
        assert_eq!(screen(&visit, &app), ScreenId(id));
    }
    let backs = (0..100).take_while(|_| visit.press(&app, Key::Back, 0) != Came::Left).count();
    assert_eq!(backs, MOST_DEEP);

    for id in [1, 2, 1, 2, 1] {
        visit.go(&app, Go::To(ScreenId(id)), 0);
    }
    assert_eq!(visit.press(&app, Key::Back, 0), Came::Moved);
    assert_eq!(screen(&visit, &app), ScreenId(0), "two that open each other make one step");
    visit.go(&app, Go::To(ScreenId(1)), 0);
    visit.go(&app, Go::To(ScreenId(2)), 0);
    assert_eq!(visit.go(&app, Go::Leave, 0), Came::Left);
    assert_eq!(screen(&visit, &app), ScreenId(0));
}

/// A menu or an order that never ends is cut, not waited for.
#[test]
fn a_list_without_end_is_cut() {
    struct Endless;
    impl App for Endless {
        type Command = u8;
        fn has(&self, _: ScreenId) -> bool {
            true
        }
        fn order(&self, at: usize) -> Option<ScreenId> {
            u16::try_from(at).ok().map(ScreenId)
        }
        fn row(&self, _: ScreenId, _: usize) -> Option<Does<u8>> {
            Some(Does::Do(1))
        }
    }
    assert_eq!(Visit::new().menu(&Endless, 0).count(), MOST_ROWS);
    assert_eq!(shown(&Endless).count(), MOST_SCREENS);
}
