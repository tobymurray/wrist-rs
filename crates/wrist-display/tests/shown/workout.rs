//! A workout's screens as they usually look, dark and light, worn on either wrist and in large
//! text: the pictures `examples/workouts.rs` writes, and the sums `drawn/workout.txt` keeps of
//! them.

use std::num::NonZeroU8;

use wrist_display::glass::pages::EN_GB;
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::text::Glass;
use wrist_display::glass::workout::{compose_ended, compose_ready, compose_told, compose_under_way, Ready, UnderWay};
use wrist_display::l10n::Clock;
use wrist_logic::app::{Key, ScreenId, Visit};
use wrist_logic::gnss::State as Gnss;
use wrist_logic::pages::Kind;
use wrist_logic::screens::Chosen;
use wrist_logic::workout::{Activity, Command, Ended, EndedBy, Far, Laps, Loss, Offer, Refusal, RowerState, route::{Route, Sketch}, CLOCK, HEART, LAP, LAPS, ROUTE, RUN, WHOLE};

pub const RUNNING: Activity = Activity { kind: Kind::Running, paused: false, heart: true, far: true, laps: true, route: true, chosen: Chosen::NONE };
const FIX: Option<Gnss> = Some(Gnss::Fixed { sats: NonZeroU8::new(9) });

/// A lap of a park.
pub fn park() -> Sketch {
    let mut route = Route::default();
    for s in 0..1_430_i32 {
        let turn = f64::from(s) / 1_430.0 * 5.6;
        let out = 0.0045 + 0.0011 * (turn * 3.0).sin() + 0.0006 * (turn * 7.0).cos();
        #[allow(clippy::cast_possible_truncation, reason = "half a kilometre")]
        route.record((450_000_000 + (out * turn.sin() * 1e7) as i32, -750_000_000 + (out * 1.9 * turn.cos() * 1e7) as i32));
    }
    route.sketch()
}

pub const NOW: u64 = 1_000;

/// Where the wearer is with `screen` up, and `row` of its menu marked.
pub fn on(activity: Activity, screen: ScreenId, row: Option<usize>) -> Visit<Command> {
    let mut visit = Visit::new();
    let downs = wrist_logic::app::shown(&activity).position(|id| id == screen).unwrap_or_else(|| panic!("{activity:?} has no {screen:?}"));
    (0..downs).for_each(|_| _ = visit.press(&activity, Key::Down, NOW));
    if let Some(row) = row {
        visit.press(&activity, Key::Select, NOW);
        (0..row).for_each(|_| _ = visit.press(&activity, Key::Down, NOW));
    }
    let up = visit.up(&activity, NOW).unwrap();
    assert_eq!((up.screen, up.row), (screen, row));
    visit
}

pub fn run() -> UnderWay {
    UnderWay {
        activity: RUNNING,
        visit: Visit::new(),
        now_ms: NOW,
        far: Far { s: 1_431, m: Some(4_278) },
        pace: Some(335),
        laps: Laps { marked: 4, began_s: 1_333, took_s: [331, 328, 340], began_m: 4_000 },
        bpm: Some(152),
        highest: 190,
        gps: FIX,
        clock: Some(Clock { h: 20, m: 48, s: 0 }),
        charge: Some(81),
        rower: None,
        route: park(),
        full_in: None,
        loss: None,
    }
}

/// Each screen by what it is and its look.
pub fn shown() -> Vec<(String, Glass)> {
    let run = run();
    let at = |screen| UnderWay { visit: on(RUNNING, screen, None), ..run };
    let menu = |row| UnderWay { visit: on(RUNNING, RUN, Some(row)), ..run };
    let paused = Activity { paused: true, ..RUNNING };
    let bare = UnderWay { activity: Activity { heart: false, far: false, route: false, ..RUNNING }, far: Far { m: None, ..run.far }, bpm: None, ..run };
    let long = Far { s: 12_345, m: Some(42_195) };
    let squash = UnderWay { activity: Activity { kind: Kind::Squash, far: false, route: false, ..RUNNING }, far: Far { m: None, ..run.far }, gps: None, ..run };
    let rowing = Activity { kind: Kind::Rowing, route: false, ..RUNNING };
    let row = UnderWay { activity: rowing, rower: Some(RowerState::Connected), far: Far { s: 431, m: Some(1_850) }, pace: Some(236), gps: None, ..run };
    let ready = Ready { kind: Kind::Running, offer: Offer::Start, gps: Some(Gnss::Searching { s: 12 }), strap: true, bpm: Some(72), unarchived: false, on_set_up: false };
    let row_with = |offer| Ready { kind: Kind::Rowing, offer, gps: None, ..ready };
    let white = Scheme::ALL[0].white();
    let mut all = Vec::new();
    for (name, scheme, side, large) in [("dark", *Scheme::ALL[0], Side::Right, false), ("light", white, Side::Right, false), ("left", *Scheme::ALL[0], Side::Left, false), ("large", *Scheme::ALL[0], Side::Right, true)] {
        let look = Look { scheme, side, locale: &EN_GB, under: true, large };
        let readies = [
            ("start, finding GPS", ready),
            ("start", Ready { gps: FIX, ..ready }),
            ("start, no GPS or strap", Ready { gps: None, strap: false, bpm: None, ..ready }),
            ("start, a workout not archived", Ready { unarchived: true, ..ready }),
            ("start, its set-up marked", Ready { on_set_up: true, ..ready }),
            ("start, the clock not set", Ready { offer: Offer::Not(Refusal::Clock), ..ready }),
            ("start, the log full", Ready { offer: Offer::Anyway(0), ..ready }),
            ("start, room for a few", Ready { offer: Offer::Anyway(3), ..ready }),
            ("squash, start", Ready { kind: Kind::Squash, gps: None, ..ready }),
            ("rowing, no machine", row_with(Offer::Not(Refusal::Rower(RowerState::Unselected)))),
            ("rowing, finding it", row_with(Offer::Not(Refusal::Rower(RowerState::Connecting)))),
            ("rowing, start", row_with(Offer::Start)),
        ];
        let runs = [
            ("run", run),
            ("run, GPS lost", UnderWay { gps: Some(Gnss::Lost { s: 12 }), ..run }),
            ("run, a marathon", UnderWay { far: long, pace: Some(605), ..run }),
            ("run, paused", UnderWay { activity: paused, pace: None, ..run }),
            ("run, no GPS or strap", bare),
            ("run, the log nearly full", UnderWay { full_in: Some(30), ..run }),
            ("run, not saving", UnderWay { loss: Some(Loss::Now), ..run }),
            ("lap", at(LAP)),
            ("lap, ten minutes", UnderWay { laps: Laps { took_s: [605, 599, 612], ..run.laps }, ..at(LAP) }),
            ("laps", at(LAPS)),
            ("laps, one", UnderWay { laps: Laps { marked: 1, ..run.laps }, ..at(LAPS) }),
            ("laps, long ones", UnderWay { laps: Laps { marked: 42, took_s: [605, 4_210, 612], ..run.laps }, ..at(LAPS) }),
            ("heart", at(HEART)),
            ("whole", at(WHOLE)),
            ("whole, a marathon", UnderWay { far: long, ..at(WHOLE) }),
            ("route", at(ROUTE)),
            ("route, none yet", UnderWay { route: Sketch::EMPTY, gps: Some(Gnss::Searching { s: 9 }), ..at(ROUTE) }),
            ("clock", at(CLOCK)),
            ("clock, GPS failed", UnderWay { gps: Some(Gnss::Silent), ..at(CLOCK) }),
            ("menu", menu(0)),
            ("menu, pause", menu(1)),
            ("menu, paused", UnderWay { activity: paused, visit: on(paused, RUN, Some(0)), ..run }),
            ("squash", squash),
            ("squash, an hour", UnderWay { far: Far { s: 3_725, m: None }, bpm: Some(88), ..squash }),
            ("squash, not saving", UnderWay { loss: Some(Loss::Now), ..squash }),
            ("squash, no strap", UnderWay { activity: Activity { heart: false, ..squash.activity }, bpm: None, ..squash }),
            ("squash, paused", UnderWay { activity: Activity { paused: true, ..squash.activity }, ..squash }),
            ("rowing", row),
            ("rowing, machine lost", UnderWay { rower: Some(RowerState::Failed), ..row }),
            ("rowing, whole", UnderWay { visit: on(rowing, WHOLE, None), ..row }),
        ];
        let ended = [("run, ended", compose_ended(&Ended { kind: Kind::Running, far: run.far, laps: 4 }, look)), ("squash, ended", compose_ended(&Ended { kind: Kind::Squash, far: Far { s: 3_725, m: None }, laps: 1 }, look))];
        let told = [("log full", EndedBy::Full), ("save failed", EndedBy::Lost), ("restarted", EndedBy::Cut)].map(|(what, by)| (what, compose_told(by, look)));
        let screens = readies.iter().map(|(what, r)| (*what, compose_ready(r, look))).chain(runs.iter().map(|(what, r)| (*what, compose_under_way(r, look)))).chain(ended).chain(told);
        all.extend(screens.map(|(what, (glass, short))| {
            assert_eq!(short, 0, "{what}, {name} is cut");
            (format!("{what}, {name}"), glass)
        }));
    }
    all
}
