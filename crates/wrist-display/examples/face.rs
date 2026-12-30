//! A page as the firmware draws it, as raw ABGR2222 bytes, to compare with `page dump`:
//!
//!     cargo run -p wrist-display --example face -- 09:11 2026-10-23 100 face.raw
//!     cargo run -p wrist-display --example face -- 09:11 2026-10-23 100 07:00 face.raw
//!     cargo run -p wrist-display --example face -- 09:11 2026-10-23 100 recording face.raw
//!     cargo run -p wrist-display --example face -- 09:11 2026-10-23 100 recording gps:fix:8 face.raw
//!     cargo run -p wrist-display --example face -- battery 100 usb battery.raw
//!     cargo run -p wrist-display --example face -- system mirrored system.raw
//!     cargo run -p wrist-display --example face -- system left L1 next system.raw
//!     cargo run -p wrist-display --example face -- about 0.1.0 5784ec72019b about.raw
//!     cargo run -p wrist-display --example face -- bluetooth pairing compare:042517 2 bt.raw
//!     cargo run -p wrist-display --example face -- bluetooth discoverable - old-key bt.raw
//!     cargo run -p wrist-display --example face -- bluetooth discoverable - lost-bond bt.raw
//!     cargo run -p wrist-display --example face -- bluetooth bonded-only - 2 bt.raw
//!     cargo run -p wrist-display --example face -- bluetooth secure - pair-by:14:32 bt.raw
//!     cargo run -p wrist-display --example face -- workout ready none 22044 - workout.raw
//!     cargo run -p wrist-display --example face -- workout ready 72 540 clock workout.raw
//!     cargo run -p wrist-display --example face -- workout ready 72 540 - gps:on workout.raw
//!     cargo run -p wrist-display --example face -- workout ready 72 540 - gps:fix:9 workout.raw
//!     cargo run -p wrist-display --example face -- workout warning 72 3 workout.raw
//!     cargo run -p wrist-display --example face -- workout running 72 125 2 workout.raw
//!     cargo run -p wrist-display --example face -- workout running 72 125 2 gps:searching:83 workout.raw
//!     cargo run -p wrist-display --example face -- workout stop 72 workout.raw
//!     cargo run -p wrist-display --example face -- restart 3 restart.raw
//!     cargo run -p wrist-display --example face -- restart now restart.raw
//!     cargo run -p wrist-display --example face -- restart turned restart.raw
//!     cargo run -p wrist-display --example face -- stress churn 7 stress.raw
//!
//! `-` for any reading draws it unset; a workout's strap is `none` chosen, `off` with the radio,
//! or a current heart rate; the receiver is `gps:starting`, `gps:searching:SECONDS`,
//! `gps:fix:SATELLITES` (0 for unsaid), `gps:lost:SECONDS` or `gps:silent`.

use wrist_ble::policy::phone::Ask;
use wrist_display::glass::pages::{
    compose, compose_about, compose_battery, compose_bluetooth, compose_restart, compose_system, compose_workout, render, About, Bluetooth, Clock, Date, KeyNotice, Admission, WindowEnd,
    NextRoute, Recording, Restart, Status, System, Workout, EN_GB, FACES,
};
use wrist_display::glass::peers::Sensor;
use wrist_display::glass::symbols::{Mark, Shape, Symbol};
use wrist_display::glass::text::Tint;
use wrist_display::l10n::Msg;
use wrist_display::panel::Rotation;
use wrist_display::glass::stress::{compose_stress, Stress};
use wrist_display::glass::{HEIGHT, WIDTH};
use wrist_logic::gnss::{Band, Gps, State as Gnss};
use wrist_logic::pages::Kind;
use wrist_logic::power::ChargeNow;
use wrist_logic::wear::WearOrientation;
use wrist_logic::workout::{Ended, Loss, Refusal};
use wrist_display::glass::sheet::{Look, Side};

fn arg(s: &str) -> Option<&str> {
    (s != "-").then_some(s)
}

/// The receiver from `gps:STATE`.
fn gnss(arg: &str) -> Option<Gnss> {
    let state = arg.strip_prefix("gps:")?;
    let (what, n) = state.split_once(':').map_or((state, None), |(w, n)| (w, Some(n.parse().expect("a number"))));
    Some(match (what, n) {
        ("starting", None) => Gnss::Starting,
        ("searching", Some(s)) => Gnss::Searching { s },
        ("fix", Some(sats)) => Gnss::Fixed { sats: core::num::NonZeroU8::new(u8::try_from(sats).expect("satellites")) },
        ("lost", Some(s)) => Gnss::Lost { s },
        ("silent", None) => Gnss::Silent,
        _ => panic!("gps:starting, gps:searching:S, gps:fix:SATS, gps:lost:S or gps:silent"),
    })
}

/// The strap as the workout page shows it.
fn strap(s: &str, recording: Recording) -> Workout {
    match s {
        "none" => Workout::of(&Sensor::NONE, recording),
        "off" => Workout { title: Kind::Cardio, rower: None, symbol: None, bpm: None, state: Some(Msg::SensorRadioOff), recording, unarchived: false, full_in: None, loss: None },
        bpm => Workout {
            title: Kind::Cardio,
            rower: None,
            symbol: Some(Symbol { shape: Shape::Heart, mark: Mark::Solid, tint: Tint::Ink }),
            bpm: Some(bpm.parse().expect("none, off or a heart rate")),
            state: None,
            recording,
            unarchived: false,
            full_in: None,
            loss: None,
        },
    }
}

/// The workout page's arguments, before the output path.
fn workout(form: &[String]) -> Workout {
    match form {
        [ready, s, room, refused, route @ ..] if ready == "ready" && route.len() <= 1 => {
            let refused = arg(refused).map(|r| match r {
                "clock" => Refusal::Clock,
                "log" => Refusal::Log,
                _ => panic!("clock or log"),
            });
            let unarchived = room == "unarchived";
            let room_s = arg(room).filter(|_| !unarchived).map(|r| r.parse().expect("seconds"));
            let route = route.first().map(|r| match r.as_str() {
                "gps:off" => NextRoute::Off,
                "gps:on" => NextRoute::On(None),
                looking => NextRoute::On(gnss(looking)),
            });
            strap(s, Recording::Ready { room_s, refused, route }).with_unarchived(unarchived)
        }
        [running, s, elapsed, laps, route @ .., full] if running == "running" && route.len() <= 1 && full.starts_with("full:") => {
            let full_in = full[5..].parse().expect("minutes");
            workout(&[&[running.clone(), s.clone(), elapsed.clone(), laps.clone()], route].concat()).with_full_in(Some(full_in))
        }
        [running, s, elapsed, laps, route @ .., saving] if running == "running" && route.len() <= 1 && ["not-saving", "part-saved"].contains(&saving.as_str()) => {
            let loss = if saving == "not-saving" { Loss::Now } else { Loss::Earlier };
            workout(&[&[running.clone(), s.clone(), elapsed.clone(), laps.clone()], route].concat()).with_loss(Some(loss))
        }
        [running, s, elapsed, laps, route @ ..] if running == "running" && route.len() <= 1 => {
            let route = route.first().map(|r| gnss(r).expect("gps:STATE"));
            let running = Recording::Running { elapsed_s: elapsed.parse().expect("seconds"), laps: laps.parse().expect("laps"), confirm: false, route };
            strap(s, running)
        }
        [warning, s, left] if warning == "warning" => strap(s, Recording::Warning { left: left.parse().expect("workouts") }),
        [stop, s] if stop == "stop" => strap(s, Recording::Running { elapsed_s: 0, laps: 0, confirm: true, route: None }),
        [ended, s, why] if ended == "ended" => {
            let why = match why.as_str() {
                "full" => Ended::Full,
                "lost" => Ended::Lost,
                "cut" => Ended::Cut,
                _ => panic!("full, lost or cut"),
            };
            strap(s, Recording::Ended(why))
        }
        _ => panic!("ready, warning, running, stop or ended, and its values"),
    }
}

fn usage() -> ! {
    eprintln!("usage: face HH:MM YYYY-MM-DD PERCENT [ALARM-HH:MM|see-bluetooth] [recording [gps:STATE]] OUT.raw");
    eprintln!("       face battery PERCENT usb|cell [left] OUT.raw");
    eprintln!("       face system left|mirrored|inverted OUT.raw");
    eprintln!("       face about VERSION BUILD OUT.raw   ('-' for unset)");
    eprintln!("       face workout ready none|off|BPM ROOM-S|unarchived|- clock|log|- [gps:on|gps:off] OUT.raw");
    eprintln!("       face workout running none|off|BPM ELAPSED-S LAPS [gps:STATE] [full:MIN|not-saving|part-saved] OUT.raw");
    eprintln!("       face workout stop none|off|BPM OUT.raw");
    eprintln!("       face workout ended none|off|BPM full|lost|cut OUT.raw");
    eprintln!("       face restart now|turned|SECONDS OUT.raw");
    eprintln!("       face stress KIND STEP OUT.raw");
    std::process::exit(2);
}

/// `HH:MM` as a time of day.
fn hours_minutes(t: &str) -> wrist_display::l10n::Clock {
    let (h, m) = t.split_once(':').expect("HH:MM");
    wrist_display::l10n::Clock { h: h.parse().expect("hours"), m: m.parse().expect("minutes"), s: 0 }
}

/// The Bluetooth page for the link's word, the prompt and the bonded count or notice.
fn bluetooth(link: &str, prompt: &str, bonded: &str) -> (wrist_display::glass::text::Glass, wrist_display::glass::pages::Short) {
    let ask = arg(prompt).map(|p| match p.split_once(':') {
        Some(("compare", v)) => Ask::Compare(wrist_ble::SixDigits::from_low_digits(v.parse().expect("six digits"))),
        Some(("passkey", v)) => Ask::Passkey(wrist_ble::SixDigits::from_low_digits(v.parse().expect("six digits"))),
        _ => panic!("compare:NNNNNN or passkey:NNNNNN"),
    });
    let phone = {
        use wrist_ble::policy::status::{PhoneStatus, Unreachable};
        let since = wrist_ble::Millis(0);
        match link {
            "off" => PhoneStatus::Off,
            "starting" => PhoneStatus::Unreachable { reason: Unreachable::Starting, since },
            "on" => PhoneStatus::Unreachable { reason: Unreachable::Hidden, since },
            "discoverable" | "bonded-only" => PhoneStatus::Discoverable { interval_ms: None },
            "connecting" => PhoneStatus::Securing,
            "pairing" => PhoneStatus::Pairing { ask, left: since },
            "secure" => PhoneStatus::Connected,
            "failed" => PhoneStatus::Fault {
                cause: wrist_ble::policy::chip::FaultCause::StartFailed,
                retry_at: wrist_ble::Instant(0),
            },
            _ => panic!("off, starting, on, discoverable, bonded-only, connecting, pairing, secure or failed"),
        }
    };
    let key = match bonded {
        "old-key" => Some(KeyNotice::OldKey),
        "lost-bond" => Some(KeyNotice::LostBond),
        _ => None,
    };
    // A held radio's retry, `retry:HH:MM`, in place of the count.
    let retry = bonded.strip_prefix("retry:").map(hours_minutes);
    // The wearer's pairing window, `pair-by:HH:MM`, in place of the count.
    let by = bonded.strip_prefix("pair-by:").map(hours_minutes);
    let pairing = match by {
        Some(by) => Admission::Until(WindowEnd::At(by)),
        None if link == "bonded-only" => Admission::Locked,
        None => Admission::Open,
    };
    let bonded = arg(bonded).filter(|_| key.is_none() && retry.is_none() && by.is_none()).map(|n| n.parse().expect("a count"));
    compose_bluetooth(&Bluetooth { phone, bonded, key, retry, pairing }, &EN_GB, FACES)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let recording = args.first().is_some_and(|a| a != "workout") && args.iter().any(|a| a == "recording");
    let route = args.iter().filter(|_| recording).find_map(|a| gnss(a));
    args.retain(|a| !recording || (a != "recording" && !a.starts_with("gps:")));
    let stress = matches!(args.first().map(String::as_str), Some("stress"));
    let (glass, short) = match args.as_slice() {
        [page, kind, step, _] if page == "stress" => compose_stress(
            Stress::parse(kind).expect("glyphs, churn, edge, full or pages"),
            step.parse().expect("a step"),
            FACES,
        ),
        [page, soc, input, look @ .., _] if page == "battery" => {
            let soc_pct = arg(soc).map(|s| s.parse().expect("a percentage"));
            let side = if look.iter().any(|l| l == "left") { Side::Left } else { Side::Right };
            compose_battery(ChargeNow { pct: soc_pct, unanswered_s: None }, arg(input).map(|s| s == "usb"), Some((2, 3)), Look::new(side, &EN_GB))
        }
        [page, form @ .., _] if page == "workout" => compose_workout(&workout(form), &EN_GB, FACES),
        [page, when, _] if page == "restart" => {
            let (r, rotation) = match when.as_str() {
                "now" => (Restart::Now, Rotation::Upright),
                "turned" => (Restart::Now, Rotation::Half),
                s => (Restart::In(s.parse().expect("now, turned or seconds")), Rotation::Upright),
            };
            compose_restart(r, rotation, &EN_GB, FACES)
        }
        [page, wear, band @ .., _] if page == "system" && band.len() <= 2 => {
            let wear = WearOrientation::parse(wear).expect("left, mirrored or inverted");
            let later = band.get(1).is_some_and(|n| n == "next");
            let gps = band.first().map(|b| {
                let chosen = Band::parse(b).expect("L1+L5 or L1");
                Gps { chosen, tracking: later.then(|| chosen.other()) }
            });
            compose_system(&System { wear, gps }, &EN_GB, FACES)
        }
        [page, version, build, _] if page == "about" => compose_about(&About { version, build, crc: None }, &EN_GB, FACES),
        [page, link, prompt, bonded, _] if page == "bluetooth" => bluetooth(link, prompt, bonded),
        [time, date, soc, _] | [time, date, soc, _, _] => {
            let nums = |s: &str, sep| -> Vec<u16> { s.split(sep).map(|n| n.parse().expect("a number")).collect() };
            let byte = |n: u16| u8::try_from(n).expect("a field under 256");
            let clock = arg(time).map(|t| {
                let t = nums(t, ':');
                Clock { h: byte(t[0]), m: byte(t[1]), s: 0 }
            });
            let date = arg(date).map(|d| {
                let d = nums(d, '-');
                Date { year: d[0], month: byte(d[1]), day: byte(d[2]) }
            });
            let soc_pct = arg(soc).map(|s| s.parse().expect("a percentage"));
            let see_bluetooth = args.len() == 5 && args[3] == "see-bluetooth";
            let alarm = args.get(3).filter(|_| args.len() == 5 && !see_bluetooth).and_then(|a| arg(a)).map(|t| {
                let t = nums(t, ':');
                Clock { h: byte(t[0]), m: byte(t[1]), s: 0 }
            });
            compose(&Status { clock, date, soc_pct, alarm, ringing: false, missed: false, see_bluetooth, row: wrist_display::glass::peers::Row::default(), recording, route }, &EN_GB, FACES)
        }
        _ => usage(),
    };
    assert!(stress || short == 0, "a line did not fit");
    let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
    assert!(render(&mut fb, &glass));
    std::fs::write(args.last().expect("an output path"), fb).expect("write the frame");
}
