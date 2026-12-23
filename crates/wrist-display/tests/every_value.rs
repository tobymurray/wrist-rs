//! Every value each slot can hold fits it, to the pixel, in every built-in locale and both
//! typefaces, without touching another line, so no locale's data or translation can cut a line.

use wrist_logic::alarm_editor::{Choice, Draft, Field, ListRow, Rows, View};
use wrist_logic::time::alarms::{Alarm, Alarms, Days};
use wrist_display::glass::pages::{compose, compose_about, compose_alarm_editor, compose_alarms, compose_battery, compose_sports, compose_system, About, Battery, Clock, Date, Faces, Short, Status, ATKINSON, BUILT_IN, POPPINS};
use wrist_display::glass::peers::Row;
use wrist_display::glass::text::{Glass, Placed};
use wrist_logic::pages::Kind;
use wrist_logic::wear::WearOrientation;

const FAMILIES: [&Faces; 2] = [&POPPINS, &ATKINSON];

fn days_in(year: u16, month: u8) -> u8 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn whole(what: &str, (glass, short): (Glass, Short)) {
    assert_eq!(short, 0, "{what}: {glass:?}");
    let mut rows: Vec<_> = glass.lines().map(Placed::ink_rows).filter(|r| !r.is_empty()).collect();
    rows.sort_unstable_by_key(|r| r.start);
    assert!(rows.windows(2).all(|p| p[0].end <= p[1].start), "{what}: lines overlap: {glass:?}");
}

#[test]
fn every_date_fits_the_face() {
    for (faces, l) in FAMILIES.iter().flat_map(|f| BUILT_IN.iter().map(move |l| (f, l))) {
        let mut combos = std::collections::HashSet::new();
        for year in 2000..2028 {
            for month in 1..=12 {
                for day in 1..=days_in(year, month) {
                    let d = Date { year, month, day };
                    let status = Status { clock: Some(Clock { h: 23, m: 59, s: 0 }), date: Some(d), soc_pct: Some(100), ..Status::default() };
                    whole(&format!("{} {} {year}-{month}-{day}", faces.name, l.tag), compose(&status, l, faces));
                    combos.insert((d.weekday(), day, month));
                }
            }
        }
        // Every real (weekday, day, month): 7 for each of the 366 days a year can have.
        assert_eq!(combos.len(), 7 * 366);
        let not_a_day = Status { date: Some(Date { year: 2026, month: 13, day: 1 }), ..Status::default() };
        whole(&format!("{} {} not a day", faces.name, l.tag), compose(&not_a_day, l, faces));
    }
}

#[test]
fn every_time_and_charge_fits_the_face() {
    for (faces, l) in FAMILIES.iter().flat_map(|f| BUILT_IN.iter().map(move |l| (f, l))) {
        for h in 0..24 {
            for m in 0..60 {
                let status = Status { clock: Some(Clock { h, m, s: 0 }), date: None, soc_pct: None, ..Status::default() };
                whole(&format!("{} {} {h}:{m}", faces.name, l.tag), compose(&status, l, faces));
            }
        }
        for pct in 0..=u8::MAX {
            let status = Status { soc_pct: Some(pct), ..Status::default() };
            whole(&format!("{} {} {pct} %", faces.name, l.tag), compose(&status, l, faces));
        }
    }
}

#[test]
fn every_alarm_fits_the_face_below_the_widest_lines() {
    for (faces, l) in FAMILIES.iter().flat_map(|f| BUILT_IN.iter().map(move |l| (f, l))) {
        for h in 0..24 {
            for m in 0..60 {
                for (ringing, missed) in [(false, false), (true, false), (false, true)] {
                    let status = Status {
                        clock: Some(Clock { h: 23, m: 59, s: 0 }),
                        date: Some(Date { year: 2026, month: 9, day: 30 }),
                        soc_pct: Some(u8::MAX),
                        alarm: Some(Clock { h, m, s: 0 }),
                        ringing,
                        missed,
                        see_bluetooth: false,
                        row: Row::default(),
                        recording: ringing,
                        route: ringing.then_some(wrist_logic::gnss::State::Silent),
                    };
                    let name = format!("{} {} alarm {h}:{m} ringing {ringing} missed {missed}", faces.name, l.tag);
                    whole(&name, compose(&status, l, faces));
                }
            }
        }
    }
}

#[test]
fn every_reading_fits_the_battery_page() {
    for (faces, l) in FAMILIES.iter().flat_map(|f| BUILT_IN.iter().map(move |l| (f, l))) {
        for pct in 0..=u8::MAX {
            let b = Battery { soc_pct: Some(pct), cell_mv: None, external: None };
            whole(&format!("{} {} {pct} %", faces.name, l.tag), compose_battery(&b, l, faces));
        }
        for mv in 0..=u32::from(u16::MAX) {
            for external in [Some(true), Some(false), None] {
                let b = Battery { soc_pct: None, cell_mv: Some(mv), external };
                let (glass, short) = compose_battery(&b, l, faces);
                assert_eq!(short, 0, "{} {} {mv} mV", faces.name, l.tag);
                if mv.is_multiple_of(1111) {
                    whole(&format!("{} {} {mv} mV", faces.name, l.tag), (glass, short));
                }
            }
        }
    }
}

#[test]
fn every_wear_fits_the_system_page() {
    for (faces, l) in FAMILIES.iter().flat_map(|f| BUILT_IN.iter().map(move |l| (f, l))) {
        for wear in WearOrientation::ALL {
            whole(&format!("{} {} {}", faces.name, l.tag, wear.name()), compose_system(wear, l, faces));
        }
    }
}

#[test]
fn every_alarm_fits_its_pages() {
    let days = Days::CHOICES.map(|(d, _)| d).into_iter().chain(Days::from_bits(1));
    for (faces, l) in FAMILIES.iter().flat_map(|f| BUILT_IN.iter().map(move |l| (f, l))) {
        for days in days.clone() {
            for at in 0..1440 {
                for on in [true, false] {
                    let name = format!("{} {} {at} {on} {days:?}", faces.name, l.tag);
                    let alarm = Alarm { at, on, days };
                    let mut all = Alarms::new();
                    // Between two others, on each line in turn.
                    for near in [(at + 1439) % 1440, (at + 1) % 1440] {
                        all.set(Alarm { at: near, on: true, days: Days::EVERY_DAY });
                    }
                    all.set(alarm);
                    whole(&name, compose_alarms(&Rows::overview(&all, Some(at)), l, faces));
                    whole(&name, compose_alarm_editor(&View::List(Rows::list(&all, ListRow::At(at)), Some(u32::from(at))), l, faces));
                    whole(&name, compose_alarm_editor(&View::Chosen(alarm, Choice::Turn), l, faces));
                    for (of, field) in [(None, Field::Hour), (Some(at), Field::Minute), (None, Field::Days)] {
                        whole(&name, compose_alarm_editor(&View::Setting(Draft { of, at, days, field }), l, faces));
                    }
                }
            }
        }
        // To a week and a change of zone.
        for minutes in 0..=9 * 1440 {
            whole(&format!("{} {} in {minutes}", faces.name, l.tag), compose_alarm_editor(&View::List(Rows::default(), Some(minutes)), l, faces));
        }
        whole(&format!("{} {} none", faces.name, l.tag), compose_alarms(&Rows::default(), l, faces));
    }
}

#[test]
fn every_sport_fits_the_sport_picker() {
    for (faces, l) in FAMILIES.iter().flat_map(|f| BUILT_IN.iter().map(move |l| (f, l))) {
        for sport in Kind::ALL {
            whole(&format!("{} {} {sport:?}", faces.name, l.tag), compose_sports(sport, l, faces));
        }
    }
}

#[test]
fn the_about_page_fits() {
    for (faces, l) in FAMILIES.iter().flat_map(|f| BUILT_IN.iter().map(move |l| (f, l))) {
        for build in ["5784ec72019b", "5784ec72019b-dirty", "888888888888-dirty"] {
            for crc in [None, Some(0x8888_8888), Some(0xDDDD_DDDD)] {
                whole(&format!("{} {} {build} {crc:?}", faces.name, l.tag), compose_about(&About { version: "100.100.100", build, crc }, l, faces));
            }
        }
        // A feature build outside the recipe.
        let version = "0.3.0+ble.local";
        whole(&format!("{} {} {version}", faces.name, l.tag), compose_about(&About { version, build: "5784ec72019b", crc: None }, l, faces));
    }
}
