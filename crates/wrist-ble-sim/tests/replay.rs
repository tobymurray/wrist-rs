//! The watch's own driver, captured with `ble-trace`, replayed through the core.

use std::fmt::Write as _;
use std::path::Path;

use wrist_ble::{Op, OpKind};
use wrist_ble::policy::engine::Omitted;
use wrist_ble::policy::goals::Power;
use wrist_bluenrg2::shadow::{Excuse, Unread};
use wrist_bluenrg2::shadow::DriverOp;
use wrist_ble_sim::capture::stamped;
use wrist_bluenrg2::shadow::record::Record;
use wrist_ble_sim::replay::{replay, Report, Who};
use wrist_flash::update::{Line, Refused, Said};
use wrist_flash::vectors::Target;

fn traces() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces");
    let mut all: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| (p.display().to_string(), std::fs::read_to_string(&p).unwrap()))
        .collect();
    all.sort();
    assert_ne!(all.len(), 0);
    all
}

/// Where the replay is known to differ from the watch, by fixture: the H10's dump refused records
/// while it held the ring, and says so.
const KNOWN: &[(&str, &[&str])] = &[("watch-dump-h10.log", &["1 records the watch did not keep while dumping: the core missed inputs there"])];

#[test]
fn the_core_acts_where_and_as_the_driver_did() {
    for (name, capture) in traces() {
        let report = replay(&capture);
        assert!(!report.core_ops.is_empty() && !report.driver_ops.is_empty(), "{name}: nothing replayed");
        let known = KNOWN.iter().find(|(f, _)| name.ends_with(f)).map_or(&[][..], |(_, d)| *d);
        assert_eq!(report.disagreements(), known, "{name}\n{}", report.render(false));
    }
}

/// Asks the core leaves out because the link is not yet open to them: the older driver's before
/// encryption, and one on a link the capture began inside, whose encryption the core never saw.
const NOT_OPEN: &[(&str, usize)] = &[("android14-comparison-unanswered.log", 3), ("android17-bond-not-recognised.log", 3), ("bluez-suite.log", 1)];

/// Each ask the driver made alone is one the core's rules leave out, and those that wait for the
/// link to open are the ones listed.
#[test]
fn the_asks_the_core_leaves_out_are_the_ones_its_rules_name() {
    let mut fits = 0;
    for (name, capture) in traces() {
        let report = replay(&capture);
        let not_open = report.excused.iter().filter(|(_, why)| *why == Excuse::Core(Omitted::NotOpen)).count();
        let listed = NOT_OPEN.iter().find(|(f, _)| name.ends_with(f)).map_or(0, |(_, n)| *n);
        assert_eq!(not_open, listed, "{name}\n{}", report.render(false));
        fits += report.excused.len() - not_open;
    }
    assert!(fits > 0, "a link that already fits is asked nothing");
}

#[test]
fn a_capture_that_begins_with_the_chip_up_is_taken_as_up() {
    let r = replay(&fixture("bluez-suite.log"));
    assert_eq!(r.disagreements(), Vec::<String>::new(), "{}", r.render(false));
    let (at, ops) = r.seeded.clone().expect("not seeded");
    let first = fixture("bluez-suite.log").lines().next().and_then(traced).map(|t| t.ms);
    assert_eq!(Some(at), first);
    assert!(ops.iter().all(|op| op.kind() == OpKind::Advertise), "{ops:?}");
    assert_eq!(r.resets, 1, "the update's reset");
    let kinds = |k: OpKind| (r.driver_ops.iter().filter(|(_, d)| d.kind() == k).count(), r.core_ops.iter().filter(|(_, op)| op.kind() == k).count());
    let (driver, core) = kinds(OpKind::Advertise);
    assert_eq!(driver, core);
    assert!(driver > 40, "{driver}");
    assert_eq!(kinds(OpKind::RequestSecurity), (1, 1));
}

#[test]
fn a_capture_that_begins_as_the_chip_comes_up_is_a_start() {
    let from = |name: &str, first: &str| fixture(name).lines().skip_while(|l| !l.ends_with(first)).flat_map(|l| [l, "\n"]).collect::<String>();
    let ready = from("bluez-suite.log", " b 04FF03010001");
    let watchdog = ready.replacen("04FF03010001", "04FF03010005", 1);
    for capture in [from("bluez-cable.log", " r"), ready.replacen("04FF03010001", "04ff03010001", 1), ready] {
        let r = replay(&capture);
        assert_eq!(r.seeded, None, "{}", r.render(false));
        assert_eq!(r.disagreements(), Vec::<String>::new(), "{}", r.render(false));
    }
    assert!(replay(&watchdog).seeded.is_some());
}

#[test]
fn only_a_disconnect_the_operator_asked_for_is_the_drivers_alone() {
    let with = fixture("bluez-cable.log");
    let without = with.lines().filter(|l| !l.ends_with(">> usb ble disconnect")).collect::<Vec<_>>().join("\n");
    assert_ne!(with, without);
    assert_eq!(replay(&with).disagreements(), Vec::<String>::new());
    assert_eq!(replay(&without).disagreements().len(), 1);
}

#[test]
fn the_cores_disagreements_are_listed_before_the_drivers() {
    let capture = fixture("android14-comparison-unanswered.log");
    // The driver's ask for parameters gone, so the core asks alone.
    let mut lines: Vec<&str> = capture.lines().filter(|l| !l.ends_with(" c 0181FD0A05080C0018000000F401")).collect();
    assert_eq!(lines.len() + 1, capture.lines().count());
    let at = lines.iter().position(|l| host_ms(l).is_some_and(|ms| ms > 355_211)).unwrap();
    lines.insert(at, "355.211 [trace] 945700 c 0195FC020408");
    let d = replay(&lines.join("\n")).disagreements();
    assert_eq!(d.len(), 2, "{d:?}");
    assert!(d[0].starts_with("10625") && d[0].contains(": the core asked") && d[1].starts_with("945700: the driver"), "{d:?}");
}

#[test]
fn an_ask_the_console_refuses_is_no_goal() {
    let capture = fixture("bluez-cable.log");
    let lines: Vec<&str> = capture.lines().take(64).collect();
    let last = lines.iter().filter_map(|l| host_ms(l)).max().unwrap();
    for ask in ["5 5", "24 12", "2000 2000", "6 x 6"] {
        let more = [format!("{}.{:03} >> usb ble interval now {ask}", (last + 1_000) / 1_000, (last + 1_000) % 1_000), format!("{}.000 == done", last / 1_000 + 10)];
        let all: Vec<&str> = lines.iter().copied().chain(more.iter().map(String::as_str)).collect();
        assert_eq!(replay(&all.join("\n")).disagreements(), Vec::<String>::new(), "{ask}");
    }
}

#[test]
fn a_core_that_acts_alone_is_a_disagreement() {
    let (name, capture) = &traces()[0];
    let without_driver = capture.lines().filter(|l| !l.contains(" c ")).collect::<Vec<_>>().join("\n");
    assert!(!replay(&without_driver).disagreements().is_empty(), "{name}");
}

/// `bluez-cable.log` with `events` from the chip once the phone's link is up.
fn cable_with(events: &[&str]) -> String {
    let capture = fixture("bluez-cable.log");
    let mut lines: Vec<String> = capture.lines().map(str::to_string).collect();
    let at = lines.iter().position(|l| l.ends_with(" e 04FF06000801080000")).unwrap();
    for (i, e) in events.iter().enumerate() {
        lines.insert(at + 1 + i, format!("11.814 [trace] {} e {e}", 669_052 + i));
    }
    lines.join("\n")
}

#[test]
fn a_malformed_packet_is_an_event_the_core_could_not_read() {
    let r = replay(&cable_with(&["04050400010F13"]));
    assert_eq!(r.unread, [(669_052, Unread::Malformed)], "{}", r.render(false));
    assert!(r.disagreements().contains(&"669052: an event the core could not read, its packet malformed".to_string()), "{:?}", r.disagreements());
}

/// One line for each, as the watch says each.
#[test]
fn each_event_the_core_could_not_read_is_a_disagreement_of_its_own() {
    let d = replay(&cable_with(&["04FF070E0C0108120000", "04FF070E0C0108120000"])).disagreements();
    assert_eq!(d.iter().filter(|d| d.ends_with("an event the core could not read, code 0x0C0E")).count(), 2, "{d:?}");
    let r = Report { lost: vec![5, 9], ..Report::default() };
    assert_eq!(r.disagreements(), ["5: an answer owed to the core found no room", "9: an answer owed to the core found no room"]);
}

/// The driver's passkey, recorded, is handed to the core, which gives it to the chip.
#[test]
fn a_recorded_passkey_is_given_by_the_core() {
    let capture = cable_with(&["04FF0402040108"]).replacen("\n17.234 == ", "\n11.900 [trace] 669100 k 01086CEE0D00\n17.234 == ", 1);
    let r = replay(&capture);
    let key = wrist_ble::SixDigits::from_low_digits(913_004);
    assert!(r.core_ops.iter().any(|(_, op)| matches!(op, Op::Passkey(_, k) if *k == key)), "{:?}", r.core_ops);
}

/// A recorded answer reaches the chip only for the digits it answers.
#[test]
fn a_recorded_answer_is_given_for_its_digits() {
    for (answer, given) in [("6CEE0D0001", true), ("6DEE0D0001", false)] {
        let capture = cable_with(&["04FF08090401086CEE0D00"]).replacen("\n17.234 == ", &format!("\n11.900 [trace] 669100 a {answer}\n17.234 == "), 1);
        let r = replay(&capture);
        assert_eq!(r.core_ops.iter().any(|(_, op)| matches!(op, Op::ConfirmNumeric(_, true))), given, "{answer}: {:?}", r.core_ops);
    }
}

/// The driver's refusal, recorded, refuses the comparison, in the capture and in a fixture cut from it.
#[test]
fn a_recorded_refusal_refuses_the_comparison_as_captured_and_as_cut() {
    let capture = cable_with(&["04FF08090401086CEE0D00"]).replacen("\n17.234 == ", "\n11.900 [trace] 669100 n 0108\n17.234 == ", 1);
    for c in [capture.clone(), wrist_ble_sim::fixture::fixture(&capture)] {
        let r = replay(&c);
        assert!(r.core_ops.iter().any(|(at, op)| *at < 669_200 && matches!(op, Op::ConfirmNumeric(_, false))), "{:?}", r.core_ops);
    }
}

/// The bonds the driver read and the wearer's window, recorded, decide whether the advertising
/// that follows takes bonded centrals only, in the capture and in a fixture cut from it.
/// `bluez-cable.log` with a comparison asked once the phone's link is up, and `records` just
/// before the link comes up, so the advertising after them is judged.
fn cable_recording(records: &[&str]) -> String {
    let capture = cable_with(&["04FF08090401086CEE0D00"]);
    let up = capture.lines().find(|l| l.ends_with(" e 04FF06000801080000")).unwrap();
    let stamp = up.strip_suffix("e 04FF06000801080000").unwrap();
    let lines: Vec<String> = records.iter().map(|r| format!("{stamp}{r}")).chain([up.to_string()]).collect();
    capture.replacen(up, &lines.join("\n"), 1)
}

/// The window as the shadow records it, ending at `ms` on the watch's clock, no whitelist made.
fn window(ms: u64) -> String {
    ms.to_le_bytes().iter().fold(String::from("w 00"), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    })
}

/// The advertising the core asks for first at or after `at`: whom it admits.
fn admits_from(r: &Report, at: u64) -> Option<wrist_ble::Admits> {
    r.core_ops.iter().find_map(|&(t, op)| match op {
        Op::Advertise(Some(a)) if t >= at => a.admits,
        _ => None,
    })
}

#[test]
fn recorded_bonds_and_pairing_decide_who_may_pair() {
    let (open, ended) = (window(669_051 + 180_000), window(669_051));
    for (records, locked) in [
        (&["B 01"][..], true),
        (&["B 00"], false),
        (&["B 01", &open], false),
        (&["B 01", &open, "w"], true),
        (&["B 01", &open, "B 02"], false),
        (&["B 01", &ended], true),
        (&["B 01", "w 01"], true),
        (&["B 01", "w 02"], true),
    ] {
        let capture = cable_recording(records);
        let up: u64 = capture.lines().find(|l| l.ends_with(" e 04FF06000801080000")).and_then(|l| l.split_whitespace().nth(2)?.parse().ok()).unwrap();
        for c in [capture.clone(), wrist_ble_sim::fixture::fixture(&capture)] {
            let r = replay(&c);
            assert_eq!(admits_from(&r, up), Some(if locked { wrist_ble::Admits::Bonded } else { wrist_ble::Admits::Anyone }), "{records:?}: {:?}", r.core_ops);
            assert_eq!(r.unreadable_records, 0, "{records:?}");
        }
    }
    // A read that failed closes the watch: nothing after it takes a connection.
    let capture = cable_recording(&["B"]);
    let at: u64 = capture.lines().find(|l| l.ends_with(" B")).and_then(|l| l.split_whitespace().nth(2)?.parse().ok()).unwrap();
    let r = replay(&capture);
    assert!(!r.core_ops.iter().any(|&(t, op)| t >= at && matches!(op, Op::Advertise(Some(a)) if a.connectable())), "{:?}", r.core_ops);
    assert_eq!(r.unreadable_records, 0);
    for bad in ["B 0100", "w 03", "w 0100", "w 0000000000000000", "w 030000000000000000", "w 00000000000000000000"] {
        assert_eq!(replay(&cable_recording(&[bad])).unreadable_records, 1, "{bad}");
    }
    // A window past any clock is read, and never ends.
    let r = replay(&after_a_reset(&on_battery(), &[], &cable_recording(&["B 01", "w 00FFFFFFFFFFFFFFFF"]), 60_000));
    assert_eq!(r.unreadable_records, 0);
}

/// A window recorded alone opens the watch at its moment, not at the next record.
#[test]
fn a_recorded_window_opens_the_watch_at_once() {
    let text = fixture("bluez-cable.log").replacen("5.207 [trace] 662405 c ", "5.206 [trace] 662380 B 01\n5.207 [trace] 662405 c ", 1);
    let text = text.replacen("42.703 == ", &format!("40.000 [trace] 697000 {}\n42.703 == ", window(697_000 + 180_000)), 1);
    let r = replay(&text);
    assert_eq!(admits_from(&r, 694_944), Some(wrist_ble::Admits::Bonded), "{:?}", r.core_ops);
    assert!(r.core_ops.contains(&(697_000, Op::Advertise(None))), "{:?}", r.core_ops);
    assert_eq!(admits_from(&r, 697_000), Some(wrist_ble::Admits::Anyone), "{:?}", r.core_ops);
}

/// Advertising the watch's core took back once the bonds were read, so that its driver never sent
/// it, is taken back here; advertising an older driver sent all the same still stands.
#[test]
fn advertising_withdrawn_at_the_first_read_replays_as_it_went() {
    let capture = fixture("bluez-cable.log");
    // One reply to the driver's commands marks a record that carries them.
    let up = capture[..capture.find("11.028 == ").unwrap()].replacen("657247 c 0181FC00\n", "657247 c 0181FC00\n0.201 [trace] 657248 e 040E040181FC00\n", 1);
    let sent = up.lines().find(|l| l.contains(" 662405 c ")).unwrap();
    let whitelist = "5.206 [trace] 662400 c 0192FC00\n5.206 [trace] 662401 e 040E040192FC00";
    let reply = "5.207 [trace] 662406 e 040E040183FC00";
    for (kept, driver, admits) in [
        ("B 04", format!("{whitelist}\n{sent}\n{reply}"), vec![wrist_ble::Admits::Anyone, wrist_ble::Admits::Bonded]),
        // The wearer opens pairing before the advertising the whitelist waited for is sent.
        ("B 04", format!("{whitelist}\n5.206 [trace] 662402 c 012D200101\n5.206 [trace] 662402 e 040E04012D2000\n5.206 [trace] 662402 w 01A2DA0C0000000000\n{sent}\n{reply}"), vec![wrist_ble::Admits::Anyone, wrist_ble::Admits::Bonded, wrist_ble::Admits::Anyone]),
        // The power changes before the advertising is sent, and its interval with it.
        ("B 00", format!("5.206 [trace] 662391 g 0100\n{}\n{reply}", sent.replacen("0183FC1100A000A000", "0183FC110064066406", 1)), vec![wrist_ble::Admits::Anyone; 2]),
        ("B 04", format!("{sent}\n{reply}"), vec![wrist_ble::Admits::Anyone]),
        ("B 00", format!("{sent}\n{reply}"), vec![wrist_ble::Admits::Anyone]),
        ("B", String::new(), vec![wrist_ble::Admits::Anyone]),
    ] {
        let r = replay(&format!("{}\n7.000 [trace] 664000 g 0000\n", up.replacen(sent, &format!("5.206 [trace] 662390 {kept}\n{driver}"), 1)));
        assert_eq!(r.disagreements(), Vec::<String>::new(), "{kept}: {}", r.render(true));
        let asked: Vec<_> = r.core_ops.iter().filter_map(|(_, op)| if let Op::Advertise(Some(a)) = op { a.admits } else { None }).collect();
        assert_eq!(asked, admits, "{kept}: {}", r.render(true));
    }
}

/// The driver's whitelist command, and the one that then resolves its centrals' private addresses,
/// are the core's `Bonds` operations, tallied on both sides.
#[test]
fn the_drivers_whitelist_is_the_cores_bonds_operation() {
    // Up to the radio's restart, after which the chip takes the list again.
    let capture = cable_recording(&["B 01"]);
    let capture = &capture[..capture.find("== radio off while connected").unwrap()];
    let advertise = capture.lines().find(|l| l.contains(" 694944 c ")).unwrap();
    let stamp = advertise.split(" c ").next().unwrap();
    let whitelist = format!("{stamp} c 0192FC00\n{stamp} e 040E040192FC00\n{stamp} c 012D200101\n{stamp} e 040E04012D2000\n{advertise}");
    let r = replay(&capture.replacen(advertise, &whitelist, 1));
    assert_eq!(r.tally.get("Bonds"), Some(&(2, 2)), "{}", r.render(false));
    assert!(r.driver_ops.iter().any(|&(at, op)| at == 694_944 && op == DriverOp::Other(OpKind::Bonds)));
}

/// In the capture and in a fixture cut from it.
#[test]
fn private_addresses_refused_at_any_command_are_refused_to_the_core() {
    let capture = cable_recording(&["B 01"]);
    let advertise = capture.lines().find(|l| l.contains(" 694944 c ")).unwrap();
    let stamp = advertise.split(" c ").next().unwrap();
    let taken = ["c 012D200100", "e 040E04012D2000", "c 01A9FC020001", "e 040E0401A9FC00", "c 014E20080001020304050601", "e 040E04014E2000", "c 012D200101", "e 040E04012D2000"];
    let asked = |steps: &[&str]| {
        let lines: Vec<String> = ["c 0192FC00", "e 040E040192FC00"].iter().chain(steps).map(|r| format!("{stamp} {r}")).collect();
        let capture = capture.replacen(advertise, &format!("{}\n{advertise}\n{stamp} e 040E040183FC00", lines.join("\n")), 1);
        [replay(&capture), replay(&wrist_ble_sim::fixture::fixture(&capture))]
            .map(|r| r.core_ops.iter().filter(|&&(at, op)| (694_944..700_000).contains(&at) && op == Op::Bonds(wrist_ble::BondOp::Resolve)).count())
    };
    assert_eq!(asked(&taken), [1, 1]);
    for (last, refused) in [(1, "e 040E04012D200C"), (3, "e 040E0401A9FC0C"), (5, "e 040E04014E200C")] {
        assert_eq!(asked(&[&taken[..last], &[refused]].concat()), [2, 2], "{refused}");
    }
}

/// A window recorded after a reset ends where the watch's did, on the watch's own clock, and the
/// replay records it as the watch did.
#[test]
fn a_recorded_window_ends_on_the_watchs_clock() {
    let until = 669_051 + 180_000;
    let then = cable_recording(&["B 01", &window(until)]);
    let r = replay(&after_a_reset(&on_battery(), &[], &then, 60_000));
    assert_eq!(r.resets, 1);
    let reset = r.timeline.iter().position(|e| e.what == "-- the watch reset").unwrap();
    let up = r.timeline[reset..].iter().find(|e| e.what.contains("LinkUp")).map(|e| e.at).unwrap();
    assert_eq!(admits_from(&r, up), Some(wrist_ble::Admits::Anyone), "{:?}", r.core_ops);
    let windows: Vec<&str> = r.kept.iter().filter_map(|k| k.split_once(" w ").map(|(_, w)| w)).filter(|w| w.len() > 2).collect();
    assert_eq!(windows, [&window(until)[2..]]);
}

/// Where the watch recorded the answers its core took, a console `ble yes` is not one: here the
/// line came before the comparison's timeout and the watch's core took it after.
#[test]
fn a_console_answer_counts_only_where_the_watch_recorded_none() {
    let numeric_then = |more: &[&str]| {
        let mut lines: Vec<String> = fixture("bluez-cable.log").lines().take(16).map(str::to_string).collect();
        lines.push("11.814 [trace] 669052 e 04FF08090401086CEE0D00".into());
        lines.extend(more.iter().map(ToString::to_string));
        lines.join("\n")
    };
    let confirmed = |c: &str| replay(c).core_ops.iter().any(|(_, op)| matches!(op, Op::ConfirmNumeric(_, true)));
    let late = ["40.800 [trace] 699000 g 0000", "40.850 >> usb ble yes", "40.900 [trace] 699060 a 6CEE0D0001", "45.000 == done"];
    assert!(!confirmed(&numeric_then(&late)), "the console line answered before the watch did");
    assert!(confirmed(&numeric_then(&["12.000 >> usb ble yes", "13.000 == done"])), "a capture with no answers recorded");
    assert!(confirmed(&numeric_then(&["12.000 >> usb ble yes", "12.100 [trace] 669400 a 01", "13.000 == done"])), "an older image's answer, unreadable");
}

/// A record of the watch's own the replay cannot read is no event of the chip's.
#[test]
fn a_record_the_replay_cannot_read_is_not_the_chips() {
    let records = ["p 0102", "g 0102", "g 010203", "o 02", "o 0001", "a 02", "a 01", "a 40420F0001", "k 010203", "k 01086CEE0D00FF", "k 0108", "k 010840420F00", "k 6CEE0D00", "n", "n 01", "n FFFF", "t 02", "i 010203", "G", "x 01", "m 02", "m"];
    let more = ["r 01", "l 01", "d 01", "f 01", "y 01", "c 01", "z 01", "o 0", "o 0G"];
    for record in records.into_iter().chain(more) {
        let capture = fixture("bluez-cable.log").replacen("\n17.234 == ", &format!("\n11.900 [trace] 669100 {record}\n17.234 == "), 1);
        let r = replay(&capture);
        assert_eq!((r.unread.len(), r.unreadable_records), (0, 1), "{record}");
        assert_eq!(r.disagreements(), ["1 of the watch's records the replay could not read"], "{record}");
    }
}

/// A traced retry the core refuses is nothing to the replay.
#[test]
fn a_refused_retry_replays_as_nothing() {
    let without = replay(&fixture("bluez-cable.log"));
    for slot in ["00", "01", "02"] {
        let capture = fixture("bluez-cable.log").replacen("\n17.234 == ", &format!("\n11.900 [trace] 669100 p {slot}\n17.234 == "), 1);
        let r = replay(&capture);
        assert_eq!((r.unreadable_records, r.disagreements()), (0, Vec::<String>::new()), "{slot}\n{}", r.render(false));
        assert_eq!(r.core_ops, without.core_ops, "{slot}");
    }
}

/// `first`, then `then` as if the watch had reset `gap_ms` after it: `then`'s host times carry
/// on from `first`'s, and its chip's milliseconds are its own.
fn after_a_reset(first: &str, between: &[&str], then: &str, gap_ms: u64) -> String {
    let stamp = |ms: u64| format!("{}.{:03}", ms / 1_000, ms % 1_000);
    let last = first.lines().filter_map(host_ms).max().unwrap();
    let mut out = first.to_string();
    for line in between {
        let _ = writeln!(out, "{} {line}", stamp(last + 1));
    }
    for line in then.lines() {
        let line = stamped(line).unwrap();
        let _ = writeln!(out, "{} {}", stamp(last + gap_ms + line.ms), line.text);
    }
    out
}

fn host_ms(line: &str) -> Option<u64> {
    stamped(line).map(|s| s.ms)
}

fn traced(line: &str) -> Option<Record> {
    Record::read(stamped(line)?.text)
}

/// (chip ms, host ms) of each trace line.
fn clock(capture: &str) -> Vec<(u64, u64)> {
    capture.lines().filter_map(|l| Some((traced(l)?.ms, host_ms(l)?))).collect()
}

/// A capture that ends forced to battery timing, which a reset puts back to auto, on the cable.
fn on_battery() -> String {
    let capture = fixture("bluez-battery.log");
    let end = capture.find("86.648 >> usb ble profile cable").unwrap();
    capture[..end].to_string()
}

/// A watch reset is a new epoch: the core starts again, with the goals the watch boots with, and
/// the timeline carries on where the host's clock puts it.
#[test]
fn a_watch_reset_starts_the_core_again() {
    let (first, then) = (on_battery(), fixture("mac-cable.log"));
    let capture = after_a_reset(&first, &[], &then, 60_000);
    let r = replay(&capture);
    assert_eq!(r.disagreements(), Vec::<String>::new(), "{}", r.render(false));
    assert_eq!(r.resets, 1);
    assert!(r.timeline.windows(2).all(|w| w[0].at <= w[1].at), "the timeline ran back");
    let (a, b) = (replay(&first), replay(&then));
    assert_eq!(r.core_ops.len(), a.core_ops.len() + b.core_ops.len());
    assert_eq!(r.driver_ops.len(), a.driver_ops.len() + b.driver_ops.len());
    // `then` falls 60 s after `first`'s last line, as the host saw it.
    let shift = r.driver_ops[a.driver_ops.len()].0 - b.driver_ops[0].0;
    for (whole, alone) in r.driver_ops[a.driver_ops.len()..].iter().zip(&b.driver_ops) {
        assert_eq!((whole.0 - shift, whole.1), *alone);
    }
    let (end, start) = (clock(&first)[clock(&first).len() - 1], clock(&then)[0]);
    let expected = end.0 + 60_000 + start.1 - start.0;
    assert!(shift.abs_diff(expected) <= 2, "shift {shift}, expected {expected}");
}

/// A heartbeat's uptime shows a reset that the chip's milliseconds alone would not: here the
/// capture after it starts later than the one before it ended.
#[test]
fn a_heartbeat_that_went_back_is_a_reset() {
    let (first, then) = (on_battery(), fixture("android14-pairing.log"));
    assert!(clock(&then)[0].0 > clock(&first).iter().map(|c| c.0).max().unwrap());
    let without = replay(&after_a_reset(&first, &[], &then, 60_000));
    assert_eq!(without.resets, 0);
    assert_ne!(without.disagreements(), Vec::<String>::new(), "battery timing kept, unnoticed");
    for heartbeat in ["[hb] 17  uptime 18 s  buttons 0  dropped 0", "[usb] uptime 18 s"] {
        let r = replay(&after_a_reset(&first, &[heartbeat], &then, 60_000));
        assert_eq!(r.resets, 1, "{heartbeat}");
        assert_eq!(r.disagreements(), Vec::<String>::new(), "{heartbeat}\n{}", r.render(false));
    }
}

/// A heartbeat a moment behind the trace line before it is not a reset.
#[test]
fn a_heartbeat_behind_the_trace_by_its_rounding_is_not_a_reset() {
    let capture = fixture("mac-cable.log");
    let last = clock(&capture).iter().map(|c| c.0).max().unwrap();
    let r = replay(&after_a_reset(&capture, &[&format!("[hb] 9  uptime {} s  buttons 0  dropped 0", last / 1_000)], "", 0));
    assert_eq!(r.resets, 0);
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces").join(name)).unwrap()
}

/// The chip and every central end an unanswered comparison at that timeout (HARDWARE.md).
#[test]
fn the_comparison_counts_down_from_the_security_managers_timeout() {
    let r = replay(&fixture("bluez-comparison-unanswered.log"));
    let shown = r.timeline.iter().find(|e| e.who == Who::Status && e.what.starts_with("pairing(")).expect("no comparison shown");
    assert!(shown.what.ends_with(",30s)"), "{}", shown.what);
    let countdown: Vec<u64> = r.timeline.iter().filter(|e| e.who == Who::Status && e.what.starts_with("pairing(")).map(|e| e.at).collect();
    assert!(countdown.len() == 30 && countdown.windows(2).all(|w| w[1] - w[0] == 1_000), "{countdown:?}");
}

/// A security request waits on the rebond a lost bond needs, so the rebond cannot wait on it.
#[test]
fn the_rebond_a_lost_bond_needs_goes_out_past_the_security_request() {
    let r = replay(&fixture("android17-bond-not-recognised.log"));
    let core = r.core_ops.iter().find(|(_, op)| op.kind() == OpKind::AllowRebond).expect("the core never allowed the rebond").0;
    let driver = r.driver_ops.iter().find(|(_, d)| *d == DriverOp::Other(OpKind::AllowRebond)).expect("the driver never did").0;
    assert!(core.abs_diff(driver) <= 5, "core {core}, driver {driver}");
}

/// A capture stamped by the wall clock replays as one stamped in seconds.
#[test]
fn wall_clock_stamps_replay_as_seconds_do() {
    let on_the_clock = |c: &str| c.lines().next().and_then(stamped).is_some_and(|s| s.stamp.contains(':'));
    assert!(on_the_clock(&fixture("bluez-suite.log")));
    for (name, capture) in traces().into_iter().filter(|(_, c)| !on_the_clock(c)) {
        let restamped: String = capture
            .lines()
            .map(|line| match stamped(line) {
                Some(s) => {
                    let ms = (9 * 3600 + 27 * 60) * 1_000 + s.ms;
                    format!("{:02}:{:02}:{:02}.{:03} {}\n", ms / 3_600_000, ms / 60_000 % 60, ms / 1_000 % 60, ms % 1_000, s.text)
                }
                None => format!("{line}\n"),
            })
            .collect();
        assert_ne!(restamped, capture, "{name}: nothing restamped");
        let (a, b) = (replay(&capture), replay(&restamped));
        assert_eq!(format!("{:?}", a.core_ops), format!("{:?}", b.core_ops), "{name}");
        assert_eq!(format!("{:?}", a.driver_ops), format!("{:?}", b.driver_ops), "{name}");
        assert_eq!(a.disagreements(), b.disagreements(), "{name}");
    }
}

/// An image over the air is a transfer from its `[update] send` line to the line that ends it,
/// which ends the console's `interval now` ask on the watch as in the core: without the lines,
/// the core keeps the ask, makes it again after the settle and again when that goes unanswered,
/// and never makes the battery's.
#[test]
fn an_update_over_the_air_is_a_transfer() {
    let capture = fixture("bluez-update-on-battery.log");
    assert_eq!(replay(&capture).disagreements(), Vec::<String>::new());
    let without = capture.lines().filter(|l| !l.contains(" [update] ")).collect::<Vec<_>>().join("\n");
    let d = replay(&without).disagreements();
    assert!(d.len() == 3 && d[..2].iter().all(|d| d.contains("the core asked for 12-12 units")) && d[2].contains("the driver asked for 80-160 units"), "{d:?}");
}

/// The transfer lasts until the image's result, not until the line that says it is verified.
#[test]
fn an_update_over_the_air_lasts_until_its_result() {
    let capture = fixture("bluez-update-on-battery.log");
    let early = capture.replace("2625.693 [update] received and verified", "2622.500 [update] received and verified");
    assert_ne!(early, capture);
    assert_eq!(replay(&early).disagreements(), Vec::<String>::new());
}

/// An image's transfer ends with its link, with no console line to say so.
#[test]
fn a_transfer_ends_with_its_link() {
    let capture = fixture("bluez-update-on-battery.log");
    let sent: String = capture.lines().take_while(|l| !l.contains(" [update] received 32984")).flat_map(|l| [l, "\n"]).collect();
    let goals = |c: &str| replay(c).goals.unwrap();
    assert_eq!((goals(&sent).power, goals(&sent).phone.link), (Power::Battery, Power::Cable));
    // A hang-up, and one lost, which the driver's snapshot after it shows.
    for end in ["2534.000 [trace] 2481300 e 04050400430808\n", "2534.000 [trace] 2481300 l\n2534.000 [trace] 2481300 s 00\n"] {
        let gone = goals(&format!("{sent}{end}"));
        assert_eq!((gone.power, gone.phone.link), (Power::Battery, Power::Battery), "{end}");
    }
}

/// The watch says so when it abandons an image with a phone still linked, as when the console's
/// link goes and another phone's stays, or at `ble off`.
#[test]
fn an_abandoned_transfer_ends() {
    let capture = fixture("bluez-update-on-battery.log");
    let sent: String = capture.lines().take_while(|l| !l.contains(" [update] received 32984")).flat_map(|l| [l, "\n"]).collect();
    for off in ["", "2534.000 >> usb ble off\n"] {
        let goals = replay(&format!("{sent}{off}2534.010 [update] abandoned\n")).goals.unwrap();
        assert_eq!((goals.power, goals.phone.link), (Power::Battery, Power::Battery), "{off}");
    }
}

/// A capture that began with the phone linked, which nothing in it says, keeps the transfer.
#[test]
fn a_transfer_on_a_link_not_seen_come_up_is_kept() {
    let capture = "1.000 [trace] 1000 e 04FF06160C00000100\n1.100 >> usb ble profile battery\n1.200 [update] send 5 bytes\n1.300 [trace] 1300 e 04FF06160C00000100\n";
    let goals = replay(capture).goals.unwrap();
    assert_eq!((goals.power, goals.phone.link), (Power::Battery, Power::Cable));
}

/// A capture that records the watch's timing is replayed with it alone, whatever its console says.
#[test]
fn recorded_timing_is_the_only_answer() {
    let capture = cable_recording(&["g 0101"]);
    let goals = |c: &str| {
        let g = replay(c).goals.unwrap();
        (g.power, g.phone.link)
    };
    assert_eq!(goals(&capture), (Power::Battery, Power::Cable));
    for said in ["[update] ok 5 bytes, crc 0x00001234, swap marked; reset to apply", ">> usb ble profile cable"] {
        assert_eq!(goals(&format!("{capture}\n99.000 {said}")), (Power::Battery, Power::Cable), "{said}");
    }
}

/// A USB `update` sends its image over the cable, not the phone's link, so it is no transfer.
#[test]
fn an_update_over_usb_is_no_transfer() {
    let capture = fixture("bluez-update-on-battery.log");
    let send = capture.lines().find(|l| l.contains(" [update] send ")).unwrap();
    let at = stamped(send).unwrap().stamp;
    let over_usb = capture.replace(send, &format!("{at} >> usb update 345624 FE7A7220\n{send}"));
    let d = replay(&over_usb).disagreements();
    assert!(d.len() == 3 && d[..2].iter().all(|d| d.contains("the core asked for 12-12 units")) && d[2].contains("the driver asked for 80-160 units"), "{d:?}");
}

/// A USB `update` the watch refused before sending leaves no mark on a later image over the air.
#[test]
fn a_refused_usb_update_does_not_hide_a_later_transfer() {
    let capture = fixture("bluez-update-on-battery.log");
    let mut lines: Vec<&str> = capture.lines().collect();
    lines.insert(1, "2500.000 >> usb update 999999999 0");
    lines.insert(2, "2500.050 [update] error: length out of range for this target");
    assert_eq!(replay(&lines.join("\n")).disagreements(), Vec::<String>::new());
}

/// Each start the firmware refuses before its `send` line clears the console's update.
#[test]
fn every_refusal_before_send_clears_the_usb_update() {
    let capture = fixture("bluez-update-on-battery.log");
    for why in Refused::ALL {
        let mut lines: Vec<&str> = capture.lines().collect();
        lines.insert(1, "2500.000 >> usb update 345624 FE7A7220");
        let refusal = format!("2500.050 {}", Line { target: Target::Application, said: Said::Error(why.as_str()) });
        lines.insert(2, &refusal);
        assert_eq!(replay(&lines.join("\n")).disagreements(), Vec::<String>::new(), "{why:?}");
    }
}

/// A line cut short, or run into another, still starts or ends a transfer, the console's own too.
#[test]
fn an_updates_line_counts_when_cut() {
    let capture = fixture("bluez-update-on-battery.log");
    let after_usb = |ok: &str| capture.replacen('\n', &format!("\n2500.000 >> usb update 345624 FE7A7220\n2500.010 [update] send 345624 bytes\n2500.020 [update] {ok}\n"), 1);
    for (what, cut) in [
        ("send", capture.replace("send 345624 bytes", "send 3456")),
        ("ok", capture.replace("ok 345624 bytes", "ok 3456")),
        ("usb ok", after_usb("ok 345624 bytes, crc 0xFE7A7220, swap marked; reset to apply")),
        ("usb ok, cut", after_usb("ok 3456")),
    ] {
        assert_ne!(cut, capture, "{what}");
        assert_eq!(replay(&cut).disagreements(), Vec::<String>::new(), "{what}");
    }
}

/// The loader's image comes over USB alone.
#[test]
fn a_line_of_the_loaders_ends_no_transfer() {
    let capture = fixture("bluez-update-on-battery.log").replacen("[update] received", "[loader] ok", 1);
    assert!(capture.contains(" [loader] ok "));
    assert_eq!(replay(&capture).disagreements(), Vec::<String>::new());
}

/// A heartbeat, or an answer to `uptime`, garbled after its uptime still shows the reset.
#[test]
fn a_cut_heartbeat_shows_a_reset() {
    let resets = |beat: &str| replay(&format!("1.000 [trace] 9000 e 04FF06160C00000100\n2.000 {beat}")).resets;
    assert_eq!(["[hb] 1  uptime 1 s  butt", "[usb] uptime 1 s [hb] 5", "[hb] 1  uptime 1"].map(resets), [1, 1, 0]);
}

/// A profile changed during a transfer keeps the transfer's timing: the replay's goal for it is
/// the transfer, not the profile alone.
#[test]
fn a_profile_changed_during_a_transfer_keeps_it() {
    let capture = fixture("bluez-update-on-battery.log");
    let mut lines: Vec<&str> = capture.lines().collect();
    let at = lines.iter().position(|l| l.contains(" [update] received 16492")).unwrap();
    lines.insert(at + 1, "2530.000 >> usb ble profile battery");
    assert_eq!(replay(&lines.join("\n")).disagreements(), Vec::<String>::new());
}

/// An `update` the console does not take as one marks no USB update, so the image over the air
/// after it is a transfer.
#[test]
fn an_update_the_console_rejects_does_not_hide_a_later_transfer() {
    let capture = fixture("bluez-update-on-battery.log");
    let mut lines: Vec<&str> = capture.lines().collect();
    lines.insert(1, "2500.000 >> usb update 5 0x1234");
    lines.insert(2, "2500.050 [usb] unknown command: update 5 0x1234");
    assert_eq!(replay(&lines.join("\n")).disagreements(), Vec::<String>::new());
}

/// A USB `update` refused while an image comes over the air leaves that transfer running.
#[test]
fn a_usb_update_refused_during_a_transfer_leaves_it() {
    let capture = fixture("bluez-update-on-battery.log");
    for refused in ["2530.050 [update] error: the staging buffer is in use", "2530.050 [update] error: a transfer is already in progress"] {
        let mut lines: Vec<&str> = capture.lines().collect();
        let at = lines.iter().position(|l| l.contains(" [update] received 16492")).unwrap();
        lines.insert(at + 1, "2530.000 >> usb update 5 1234");
        lines.insert(at + 2, refused);
        assert_eq!(replay(&lines.join("\n")).disagreements(), Vec::<String>::new(), "{refused}");
    }
}

/// On the console's cable, `ble profile auto` is cable timing.
#[test]
fn a_profile_put_back_to_auto_is_cable_timing() {
    let capture = fixture("mac-battery.log");
    let auto = capture.replace(">> usb ble profile cable\n", ">> usb ble profile auto\n");
    assert_ne!(auto, capture);
    assert_eq!(replay(&auto).disagreements(), Vec::<String>::new());
}

/// A length the watch's `usize` can't hold makes no USB update.
#[test]
fn an_update_too_long_for_the_watch_is_no_usb_update() {
    let capture = fixture("bluez-update-on-battery.log");
    let mut lines: Vec<&str> = capture.lines().collect();
    lines.insert(1, "2500.000 >> usb update 4294967296 1234");
    assert_eq!(replay(&lines.join("\n")).disagreements(), Vec::<String>::new());
}

/// Progress over the air between the console's `update` and its refusal leaves the transfer.
#[test]
fn progress_before_a_usb_refusal_leaves_the_transfer() {
    let capture = fixture("bluez-update-on-battery.log");
    let mut lines: Vec<&str> = capture.lines().collect();
    let at = lines.iter().position(|l| l.contains(" [update] received 16492")).unwrap();
    for (i, line) in ["2529.600 >> usb update 5 1234", "2529.601 [update] received 16493", "2529.602 [update] error: the staging buffer is in use"].into_iter().enumerate() {
        lines.insert(at + 1 + i, line);
    }
    assert_eq!(replay(&lines.join("\n")).disagreements(), Vec::<String>::new());
}

/// The chip's reply to the driver's security request reaches the core: refused for good, the
/// pairing fails at once and the link is asked for parameters; refused otherwise, it waits.
#[test]
fn a_security_request_the_chip_refuses_for_good_fails_the_pairing_at_once() {
    for (status, fails) in [("40", true), ("0C", false)] {
        let mut capture: String = fixture("bluez-update-on-battery.log")
            .lines()
            .filter(|l| !l.contains(" e 04FF0601") && !l.contains(" e 040804"))
            .take_while(|l| !l.contains("[update] send"))
            .flat_map(|l| {
                let reply = if l.ends_with(" c 018DFC024308") { format!("2515.300 [trace] 2462560 e 040F04{status}018DFC\n") } else { String::new() };
                [format!("{l}\n"), reply]
            })
            .collect();
        capture.push_str("2600.000 [trace] 2510000 e 04FF020404\n");
        let r = replay(&capture);
        let asked = r.core_ops.iter().any(|(_, op)| op.kind() == OpKind::UpdateParams);
        assert_eq!(asked, fails, "status {status}\n{}", r.render(false));
        assert_eq!(r.disagreements(), [] as [String; 0], "status {status}");
    }
}

/// A USB `update` the console never answered, its command lost, hides no image over the air of
/// another length.
#[test]
fn an_unanswered_usb_update_does_not_hide_a_later_transfer() {
    let capture = fixture("bluez-update-on-battery.log");
    let mut lines: Vec<&str> = capture.lines().collect();
    lines.insert(1, "2500.000 >> usb update 5 1234");
    lines.insert(2, "2500.001 [usb] rx overflow: a packet was lost");
    assert_eq!(replay(&lines.join("\n")).disagreements(), Vec::<String>::new());
}

/// While a USB `update` waits, an error only an image already sent can print is the image's
/// over the air, and ends its transfer.
#[test]
fn an_error_after_a_send_ends_the_transfer_while_a_usb_update_waits() {
    let capture = fixture("bluez-update-on-battery.log");
    let mut lines: Vec<&str> = capture.lines().collect();
    let verified = lines.iter().position(|l| l.contains(" [update] received and verified ")).unwrap();
    lines[verified] = "2625.693 [update] error: transfer incomplete";
    lines.remove(verified + 1);
    lines.truncate(verified + 2);
    let at = lines.iter().position(|l| l.contains(" [update] received 16492")).unwrap();
    lines.insert(at + 1, "2530.000 >> usb update 5 1234");
    let r = replay(&lines.join("\n"));
    assert_eq!(r.disagreements(), Vec::<String>::new());
    let battery = |op: &Op| matches!(op, Op::UpdateParams(_, p) if p.interval_min().as_u16() == 80);
    assert!(r.core_ops.last().is_some_and(|(_, op)| battery(op)), "the core asks the battery's timing once the transfer ends\n{}", r.render(false));
}

/// A USB `update` sent and answered leaves the next image over the air its transfer, even one of
/// the same length.
#[test]
fn a_usb_update_answered_leaves_the_next_transfer() {
    let capture = fixture("bluez-update-on-battery.log");
    let mut lines: Vec<&str> = capture.lines().collect();
    for (i, line) in ["2500.000 >> usb update 345624 1234", "2500.001 [update] send 345624 bytes", "2500.002 [update] error: crc mismatch; nothing written"].into_iter().enumerate() {
        lines.insert(1 + i, line);
    }
    assert_eq!(replay(&lines.join("\n")).disagreements(), Vec::<String>::new());
}

/// What a trace line is: `c`, `e`, `l`, `r` or `s`.
fn kind(line: &str) -> Option<u8> {
    traced(line).map(|t| t.kind)
}

/// The core told a lost read of the driver's on the watch (`ble probe lose link`, the connection
/// withheld from it) resyncs from the driver's snapshot in the replay too; without them it never
/// learns of the link.
#[test]
fn the_drivers_lost_read_and_snapshot_are_the_cores() {
    let with = fixture("bluez-lost-read.log");
    let r = replay(&with);
    assert_eq!(r.disagreements(), Vec::<String>::new(), "{}", r.render(false));
    assert_eq!(r.core_ops.iter().filter(|(_, op)| op.kind() == OpKind::UpdateParams).count(), 1);
    let without: String = with.lines().filter(|l| !matches!(kind(l), Some(b'l' | b's'))).flat_map(|l| [l, "\n"]).collect();
    assert_eq!(with.lines().count(), without.lines().count() + 2);
    assert_eq!(replay(&without).disagreements().len(), 2);
}

/// A snapshot traced as failed leaves the core without the link, and one it did not ask for is
/// not its; one the replay can't read is a record it could not.
#[test]
fn a_failed_snapshot_of_the_drivers_is_none() {
    let with = fixture("bluez-lost-read.log");
    let taken = with.lines().find(|l| kind(l) == Some(b's')).unwrap();
    let failed = taken.rsplit_once(' ').unwrap().0;
    let r = replay(&with.replace(taken, failed));
    // and its retry is never answered.
    assert_eq!((r.disagreements().len(), r.unread.len(), r.unanswered_snapshots), (3, 0, 1));
    // The core asks again only after its retry, so a snapshot straight after is none of its.
    let r = replay(&with.replace(taken, &format!("{failed}\n{taken}")));
    assert_eq!((r.disagreements().len(), r.unasked_snapshots), (4, 1));    assert_eq!(replay(&with.replace(taken, &format!("{failed} 08"))).unreadable_records, 1);
}

/// The chip's own report of lost events in the driver's lost read's place.
fn chip_lost(capture: &str) -> String {
    let lost = capture.lines().find(|l| kind(l) == Some(b'l')).unwrap();
    capture.replace(lost, &format!("{} e 04FF0A02000100000000000000", lost.strip_suffix(" l").unwrap()))
}

fn snapshots(r: &Report) -> usize {
    r.timeline.iter().filter(|e| e.who == Who::Core && e.what == "snapshot").count()
}

/// A driven core resyncs from the driver's snapshot whoever saw the events lost, the chip or the
/// driver; a core the driver doesn't drive is answered by the shadow, once.
#[test]
fn a_driven_cores_snapshots_are_the_drivers_however_the_loss_was_seen() {
    let driven = chip_lost(&fixture("bluez-lost-read.log"));
    let r = replay(&driven);
    assert_eq!((r.disagreements(), snapshots(&r)), (Vec::<String>::new(), 1), "{}", r.render(false));
    let taken = driven.lines().find(|l| kind(l) == Some(b's')).unwrap();
    let r = replay(&driven.replace(taken, ""));
    assert_eq!((snapshots(&r), r.unanswered_snapshots), (0, 1));
    let fresh = fixture("bluez-lost-read.log");
    let r = replay(&after_a_reset(&driven.replace(taken, ""), &[], &fresh, 5_000));
    assert_eq!((r.resets, r.unanswered_snapshots), (1, 1));
    // A legacy watch traces no snapshot of the driver's.
    let legacy = driven.replace(" m 01", " m 00").replace(taken, "");
    assert_ne!(legacy, driven);
    let r = replay(&legacy);
    assert_eq!((r.disagreements().len(), snapshots(&r)), (2, 1));
}

/// A capture or a watch reset that shows no start is taken as driven, as the watch boots.
#[test]
fn a_start_the_capture_missed_is_taken_as_driven() {
    let driven = chip_lost(&fixture("bluez-lost-read.log"));
    let unmarked: String = driven.lines().filter(|l| kind(l) != Some(b'm')).flat_map(|l| [l, "\n"]).collect();
    assert_eq!(replay(&unmarked).disagreements(), Vec::<String>::new());
    let ready = driven.lines().position(|l| l.ends_with(" b 04FF03010001")).unwrap();
    let first: Vec<&str> = driven.lines().collect();
    let then: Vec<&str> = first[ready..].to_vec();
    let r = replay(&after_a_reset(&(first.join("\n") + "\n"), &[], &then.join("\n"), 5_000));
    assert_eq!((r.resets, r.disagreements()), (1, Vec::<String>::new()), "{}", r.render(false));
}

/// `ble selftest` in a capture: the chip held from `t 01` to `t 00` (stopped, restarted through
/// the driver's start, advertising again), then the snapshot the core asked for. Without its
/// records the same packets are the driver acting alone.
#[test]
fn a_selftest_holding_the_chip_replays_as_the_cores_lost_read() {
    let capture = fixture("bluez-cable.log");
    let advertise = "c 0183FC1100A000A00001000409554E410000000000";
    let snapshot = wrist_ble::Snapshot {
        at: wrist_ble::Instant(0),
        links: [None; wrist_ble::MAX_LINKS],
        advertising: true,
        scanning: false,
        initiating: false,
        anchor: Some(wrist_ble::Anchor { period: wrist_ble::Micros(105_000), max_free_slot: wrist_ble::Micros(86_875) }),
    };
    let mut bytes = [0; wrist_bluenrg2::shadow::trace::SNAPSHOT_MAX];
    let len = wrist_bluenrg2::shadow::trace::encode(&snapshot, &mut bytes);
    let hex = bytes[..len].iter().fold(String::new(), |mut h, b| {
        let _ = write!(h, "{b:02X}");
        h
    });
    let block = [
        "7.000 [trace] 664000 t 01".to_string(),
        "7.001 [trace] 664001 c 0181FC00".into(),
        "7.002 [trace] 664002 r".into(),
        "7.500 [trace] 664500 e 04FF03010001".into(),
        format!("7.600 [trace] 664600 {advertise}"),
        "7.700 [trace] 664700 t 00".into(),
        format!("7.701 [trace] 664701 s {hex}"),
    ];
    let lines: Vec<&str> = capture.lines().collect();
    let with: Vec<&str> = lines[..8].iter().copied().chain(block.iter().map(String::as_str)).chain(lines[8..].iter().copied()).collect();
    let r = replay(&with.join("\n"));
    assert_eq!(r.disagreements(), Vec::<String>::new(), "{}", r.render(false));
    let without: Vec<&str> = with.iter().copied().filter(|l| !l.contains(" t 0")).collect();
    assert_ne!(replay(&without.join("\n")).disagreements(), Vec::<String>::new());
}

/// A dump's lines are printed long after their records, so the host's clock is set against the
/// watch's by the dump's last line, which says when it was printed, and not by its records.
#[test]
fn a_console_line_after_a_dump_falls_when_the_dump_was_printed() {
    let capture = "1.000 [trace] 1000 G 03 dump\n1.000 [trace] 2000 o 01 dump\n1.000 [ble] dump next 30 at 60.000\n2.000 >> usb ble profile battery";
    let r = replay(capture);
    let typed = r.timeline.iter().find(|e| e.what.ends_with(">> ble profile battery")).expect("the console's line");
    assert_eq!(typed.at, 61_000);
}

/// Lines the mirror dropped before the host had the console again after a reset are the new
/// boot's lost head, not inputs the core missed.
#[test]
fn a_mirrors_dropped_lines_after_a_reset_are_the_new_boots_head() {
    let (first, then) = (on_battery(), fixture("mac-cable.log"));
    let notice = replay(&after_a_reset(&first, &["[ble] trace lines dropped 7"], &then, 60_000));
    assert_eq!((notice.resets, notice.mirror_dropped), (1, replay(&after_a_reset(&first, &[], &then, 60_000)).mirror_dropped));
}

/// A dump taken while a strap is sought: each initiation and each cancel of one tallied on both
/// sides, and the cancels not taken for a scan's end.
#[test]
fn a_sought_strap_is_tallied_as_its_connects_and_cancels() {
    let r = replay(&fixture("watch-dump-strap-sought.log"));
    for kind in ["Connect", "CancelConnect"] {
        let (driver, core) = r.tally.get(kind).copied().unwrap_or_default();
        assert!(driver > 0 && driver == core, "{kind}: driver {driver}, core {core}\n{}", r.render(false));
    }
    assert_eq!(r.tally.get("Scan"), None, "{}", r.render(false));
}

/// What a fixture's replay comes to: its tally, counts, disagreements, excuses and the core's
/// records, everything but the timeline.
fn outcome(name: &str, r: &Report) -> String {
    let mut s = format!("== {name}\n");
    for (kind, (driver, core)) in &r.tally {
        let _ = writeln!(s, "{kind} {driver} {core}");
    }
    let _ = writeln!(
        s,
        "unread {} unreadable {} cut {} resets {} lost {} unasked {} unanswered {} not-kept {} dump-lost {} dumps {} again {} mirror-dropped {}",
        r.unread.len(),
        r.unreadable_records,
        r.cut_by_the_trace,
        r.resets,
        r.lost.len(),
        r.unasked_snapshots,
        r.unanswered_snapshots,
        r.not_kept,
        r.dump_lost,
        r.dumps,
        r.dumped_again,
        r.mirror_dropped
    );
    let _ = writeln!(s, "seeded {:?}", r.seeded);
    for d in r.disagreements() {
        let _ = writeln!(s, "disagrees {d}");
    }
    for (at, why) in &r.excused {
        let _ = writeln!(s, "excused {at} {why:?}");
    }
    for k in &r.kept {
        let _ = writeln!(s, "{k}");
    }
    // A profile's parser is a function, whose address differs from build to build.
    let goals = format!("{:?}", r.goals);
    let _ = writeln!(s, "goals {}", goals.split("parse: ").map(|p| p.trim_start_matches(|c: char| c.is_ascii_alphanumeric())).collect::<Vec<_>>().join("parse: _"));
    s
}

/// Every fixture replays to what `fixtures/replayed.txt` holds; `BLESS=1` writes it again.
#[test]
fn every_fixture_replays_as_it_did() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/replayed.txt");
    let now: String = traces().iter().map(|(name, capture)| outcome(Path::new(name).file_name().unwrap().to_str().unwrap(), &replay(capture))).collect();
    if std::env::var_os("BLESS").is_some() {
        std::fs::write(&path, &now).unwrap();
    }
    let was = std::fs::read_to_string(&path).unwrap();
    for (now, was) in now.lines().zip(was.lines()) {
        assert_eq!(now, was);
    }
    assert_eq!(now.lines().count(), was.lines().count());
}
