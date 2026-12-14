//! The flight recorder's ring and lines: a capture's records kept and read back as they were, and
//! the goal records driving the core as the console's commands did.

use std::fmt::Write;
use std::path::Path;

use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, ScanGoal, Want};
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble::{AddrKind, BdAddr, PeerAddr, Slots};
use wrist_ble::Millis;
use wrist_ble_sim::capture;
use wrist_ble_sim::replay::replay;
use wrist_bluenrg2::shadow::record::{decode_answer, decode_goals, decode_passkey, encode_answer, encode_goals, encode_passkey, Dump, Next, Ring, GOALS_MAX, KEPT};

fn fixtures() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces");
    let mut all: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| (p.display().to_string(), std::fs::read_to_string(&p).unwrap()))
        .collect();
    all.sort();
    all
}

fn trace_lines(text: &str) -> Vec<&str> {
    text.lines().filter_map(|l| l.find("[trace] ").map(|i| l[i..].trim_end())).collect()
}

fn read_all<const N: usize>(ring: &Ring<N>, mut at: u64) -> (Vec<String>, u64) {
    let mut out = Vec::new();
    let mut lost = 0;
    for _ in 0..1 << 16 {
        match ring.next(at) {
            Next::Record(r, after) => {
                let mut s = String::new();
                r.write(&mut s).unwrap();
                out.push(s);
                at = after;
            }
            Next::Lost(from) => {
                lost += from - at;
                at = from;
            }
            Next::End => return (out, lost),
        }
    }
    panic!("no end to the ring");
}

/// Every capture's records, kept and read back, are the lines the capture held.
#[test]
fn a_captures_records_read_back_as_they_were() {
    for (name, text) in fixtures() {
        let lines = trace_lines(&text);
        let mut ring = Ring::<{ 1 << 20 }>::NEW;
        for line in &lines {
            let t = capture::trace(line).unwrap_or_else(|| panic!("{name}: {line}"));
            let mut bytes = t.packet.clone().unwrap_or_default();
            if t.cut {
                let rest: usize = line.rsplit(" +").next().unwrap().parse().unwrap();
                bytes.resize(bytes.len() + rest, 0);
            }
            ring.push(t.ms, t.kind.as_bytes()[0], &bytes);
        }
        let (back, lost) = read_all(&ring, 0);
        assert_eq!(lost, 0, "{name}");
        assert_eq!(back, lines, "{name}");
    }
}

#[test]
fn a_full_ring_drops_its_oldest_records_and_says_how_much() {
    let mut ring = Ring::<80>::NEW;
    for i in 0..5u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    let (back, lost) = read_all(&ring, 0);
    assert_eq!(back, ["[trace] 2 e 02020202020202020202", "[trace] 3 e 03030303030303030303", "[trace] 4 e 04040404040404040404"]);
    assert_eq!(lost, 2 * 22);
    assert_eq!(ring.end(), 5 * 22);
    assert_eq!(ring.next(ring.end()), Next::End);
}

#[test]
fn a_long_packet_is_kept_to_its_first_bytes_and_counted() {
    let mut ring = Ring::<256>::NEW;
    ring.push(7, b'e', &[0xAB; KEPT + 9]);
    let (back, _) = read_all(&ring, 0);
    assert_eq!(back, [format!("[trace] 7 e {} +9", "AB".repeat(KEPT))]);
}

/// A position inside a record is read from the next record, never from inside one.
#[test]
fn a_position_inside_a_record_is_read_from_the_next() {
    let mut ring = Ring::<256>::NEW;
    ring.push(1, b'e', &[0x61; 20]);
    ring.push(2, b'e', &[0x61; 20]);
    assert_eq!(ring.align(0), 0);
    for at in 1..=32 {
        assert_eq!(ring.align(at), 32, "{at}");
    }
    for at in 33..=68 {
        assert_eq!(ring.align(at), 64, "{at}");
    }
    let mut full = Ring::<80>::NEW;
    for i in 0..5u8 {
        full.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(full.align(0), 2 * 22);
}

#[test]
fn goals_are_read_back_as_they_were_written() {
    static CSC: wrist_ble::policy::profile::Profile = wrist_ble::policy::profile::Profile { kind: wrist_ble::policy::profile::Kind::Csc, ..HEART_RATE };
    let scan = ScanGoal { duration: Millis(0x0102_0304), interval: Slots::from_u16(0x0640), window: Slots::from_u16(0x0140) };
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([0x4D, 0x49, 0x53, 0x52, 0x48, 0xC2]) };
    let strap = Want { profile: &HEART_RATE, peer, priority: 0 };
    let goals = [
        Goals::OFF,
        Goals { radio_on: true, phone: PhoneGoal { discoverable: true, pairing_open: true, link: Power::Cable }, power: Power::Battery, ..Goals::OFF },
        Goals { radio_on: true, power: Power::Cable, workout: true, scan: Some(scan), ..Goals::OFF },
        Goals { radio_on: true, peripherals: [None, Some(strap), None], ..Goals::OFF },
        Goals { scan: Some(scan), peripherals: [Some(strap), Some(Want { priority: 2, ..strap }), Some(strap)], ..Goals::OFF },
    ];
    for g in goals {
        let mut bytes = [0; GOALS_MAX];
        let n = encode_goals(&g, &mut bytes);
        assert_eq!(format!("{:?}", decode_goals(&bytes[..n])), format!("{:?}", Some(g)));
    }
    // Truncated, trailing bytes, a slot past the last, and a kind with no profile.
    // Each kind by its own code, though only a kind with a profile reads back.
    let mut bytes = [0; GOALS_MAX];
    let n = encode_goals(&Goals { peripherals: [Some(Want { profile: &CSC, ..strap }), None, None], ..Goals::OFF }, &mut bytes);
    assert_eq!(bytes[3], 4);
    assert!(decode_goals(&bytes[..n]).is_none());
    let one = [0x80, 1, 0, 0, 0, 1, 2, 3, 4, 5, 6, 0];
    assert!(decode_goals(&one).is_some());
    for bad in [&[][..], &[0x80], &[0x40], &[0x00, 1], &one[..11], &[&one[..], &[0]].concat(), &[0x80, 1, 3, 0, 0, 1, 2, 3, 4, 5, 6, 0], &[0x80, 1, 0, 1, 0, 1, 2, 3, 4, 5, 6, 0]] {
        assert!(decode_goals(bad).is_none(), "{bad:?}");
    }
}

/// A capture with its console commands written as the recorder writes the core's goals replays to
/// the same operations: a dump, which holds no console lines, drives the core as a capture does.
#[test]
fn the_recorders_goal_records_drive_the_core_as_the_commands_did() {
    let boot = Goals { radio_on: true, phone: PhoneGoal { discoverable: true, pairing_open: true, link: Power::Cable }, power: Power::Cable, ..Goals::OFF };
    let mut checked = 0;
    for (name, text) in fixtures() {
        let mut last_ms = 0;
        let mut rewritten = String::new();
        let mut any = false;
        for line in text.lines() {
            let record = if line.contains(">> usb ble off") {
                Some("o 00".to_string())
            } else if line.contains(">> usb ble on") {
                let mut bytes = [0; GOALS_MAX];
                let n = encode_goals(&boot, &mut bytes);
                Some(bytes[..n].iter().fold("G ".to_string(), |mut s, b| {
                    write!(s, "{b:02X}").unwrap();
                    s
                }))
            } else {
                None
            };
            if let Some(t) = line.find("[trace] ").and_then(|i| capture::trace(&line[i..])) {
                last_ms = t.ms;
            }
            if let Some(r) = record {
                writeln!(rewritten, "[trace] {last_ms} {r}").unwrap();
                any = true;
            } else {
                rewritten.push_str(line);
                rewritten.push('\n');
            }
        }
        if !any {
            continue;
        }
        let (was, now) = (replay(&text), replay(&rewritten));
        assert_eq!(now.core_ops, was.core_ops, "{name}");
        assert_eq!(now.found, was.found, "{name}");
        checked += 1;
    }
    assert!(checked > 0);
}

#[test]
fn records_that_exactly_fill_the_ring_are_all_kept() {
    let mut ring = Ring::<66>::NEW;
    for i in 0..3u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(read_all(&ring, 0), (vec![
        "[trace] 0 e 00000000000000000000".to_string(),
        "[trace] 1 e 01010101010101010101".to_string(),
        "[trace] 2 e 02020202020202020202".to_string(),
    ], 0));
}

/// Read from where no record starts, bytes that do not make a whole record are no record.
#[test]
fn bytes_that_are_no_whole_record_read_as_the_end() {
    // A length too short, a kind no record has, and a length past the newest byte.
    for (at_len, at_kind, bytes) in [(4u8, b'e', 0usize), (16, b'Z', 0), (40, b'e', 0)] {
        let mut ring = Ring::<256>::NEW;
        let mut payload = [0u8; 20];
        payload[0] = at_len;
        payload[9] = at_kind;
        ring.push(1, b'e', &payload[..20 - bytes]);
        assert_eq!(ring.next(12), Next::End, "{at_len} {at_kind}");
    }
    let mut ring = Ring::<256>::NEW;
    let mut payload = [0u8; 20];
    payload[0] = 16;
    payload[9] = b'e';
    ring.push(1, b'e', &payload);
    assert!(matches!(ring.next(12), Next::Record(r, 28) if r.bytes().len() == 4));
}

#[test]
fn a_length_longer_than_any_record_is_no_record() {
    let mut ring = Ring::<256>::NEW;
    let mut payload = [0u8; 20];
    payload[0] = 60;
    payload[9] = b'e';
    ring.push(1, b'e', &payload);
    for _ in 0..4 {
        ring.push(2, b'e', &[0; 30]);
    }
    assert_eq!(ring.next(12), Next::End);
}

/// A console notification keeps its command's header; every other record its first bytes.
#[test]
fn a_console_notification_keeps_only_its_header() {
    use wrist_bluenrg2::shadow::record::{kept, NOTIFY_KEPT};
    let notify = [0x01, 0x06, 0xFD, 0x20, 0x13, 0x00, 0x16, 0x00, 0x00, 0x1E, b'[', b'b'];
    assert_eq!(kept(b'c', &notify), NOTIFY_KEPT);
    assert_eq!(kept(b'e', &notify), KEPT);
    assert_eq!(kept(b'c', &[0x01, 0x83, 0xFC, 0x00]), KEPT);
    let mut ring = Ring::<256>::NEW;
    ring.push_kept(5, b'c', &notify, kept(b'c', &notify));
    assert_eq!(read_all(&ring, 0).0, ["[trace] 5 c 0106FD2013001600 +4"]);
}

/// A dump that begins mid-session with a scan's goals is no start: the core catches up as for any
/// capture that begins with the chip up.
#[test]
fn a_dump_that_begins_with_a_scans_goals_is_caught_up() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let mut cut = String::from("33.100 [trace] 33100 G 07\n");
    for line in fixture.lines() {
        if capture::stamped(line).is_some_and(|s| s.ms >= 33_113) {
            writeln!(cut, "{line}").unwrap();
        }
    }
    let r = replay(&cut);
    assert!(r.seeded.is_some());
    assert_eq!(r.found, vec![]);
}

#[test]
fn a_held_ring_keeps_what_it_has_and_counts_what_it_refused() {
    let mut ring = Ring::<66>::NEW;
    for i in 0..3u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    ring.hold();
    ring.push(3, b'e', &[3; 10]);
    ring.push(4, b'e', &[4; 10]);
    let (back, lost) = read_all(&ring, 0);
    assert_eq!((back.len(), lost), (3, 0));
    assert_eq!(ring.release(4), 2);
    assert_eq!(read_all(&ring, 0).0.last().map(String::as_str), Some("[trace] 4 x 02000000"));
    ring.push(5, b'e', &[5; 10]);
    assert_eq!(read_all(&ring, 0).0.last().map(String::as_str), Some("[trace] 5 e 05050505050505050505"));
}

/// Held, a ring with room for a record, to its last byte, still keeps it.
#[test]
fn a_held_ring_with_room_keeps_new_records() {
    let mut ring = Ring::<66>::NEW;
    ring.hold();
    for i in 0..3u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(read_all(&ring, 0).0.len(), 3);
    assert_eq!(ring.release(3), 0);
    assert_eq!(read_all(&ring, 0).0.len(), 3);
}

#[test]
fn a_held_ring_past_its_first_records_measures_room_from_its_oldest() {
    let mut ring = Ring::<78>::NEW;
    for i in 0..4u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    ring.hold();
    ring.push(9, b'r', &[]);
    assert_eq!(read_all(&ring, 0).0.last().map(String::as_str), Some("[trace] 9 r"));
    assert_eq!(ring.release(9), 0);
}

/// Records the watch did not keep while dumping are reported beside the verdicts.
#[test]
fn records_not_kept_while_dumping_are_reported() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let with_gap = format!("{fixture}69.300 [trace] 69300 x 03000000\n");
    let r = replay(&with_gap);
    assert_eq!(r.not_kept, 3);
    assert!(wrist_ble_sim::fixture::keep("[trace] 69300 x 03000000").is_some());
}

/// A dump's own word on the bytes it lost, and a gap record that cannot be read, are reported.
#[test]
fn a_dumps_losses_and_a_bad_gap_record_are_reported() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let capture = format!("{fixture}69.300 [trace] 69300 x 0300\n[ble] dump next 18751 at 125.119, 4096 bytes lost\n");
    let r = replay(&capture);
    assert_eq!((r.dump_lost, r.not_kept, r.unreadable_records), (4096, 0, 1));
}

/// A capture caught up from its first dump's lost head reports only the losses after it.
#[test]
fn only_the_first_dumps_lost_head_is_caught_up_from() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let mut late = String::new();
    for line in fixture.lines() {
        if capture::stamped(line).is_some_and(|s| s.ms >= 33_113) {
            writeln!(late, "{line}").unwrap();
        }
    }
    let first = format!("{late}[ble] dump next 18751 at 70.000, 4096 bytes lost\n");
    assert_eq!(replay(&first).dump_lost, 0);
    let second = format!("{first}[ble] dump next 20000 at 80.000, 100 bytes lost\n");
    assert_eq!(replay(&second).dump_lost, 100);
}

/// A dump in a later boot than the one caught up from is no lost head to excuse.
#[test]
fn a_later_boots_dump_loss_is_reported() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let mut late = String::new();
    for line in fixture.lines() {
        if capture::stamped(line).is_some_and(|s| s.ms >= 33_113) {
            writeln!(late, "{line}").unwrap();
        }
    }
    let capture = format!("{late}[trace] 100 r\n[ble] dump next 18751 at 70.000, 4096 bytes lost\n");
    let r = replay(&capture);
    assert_eq!((r.resets, r.dump_lost), (1, 4096));
}

/// An answer's and a passkey's records: the digits little-endian, the answer's yes after them.
#[test]
fn answer_and_passkey_records_carry_their_digits() {
    let digits = wrist_ble::SixDigits::from_low_digits(913_004);
    assert_eq!(encode_answer(digits, true), [0x6C, 0xEE, 0x0D, 0x00, 1]);
    assert_eq!(encode_passkey(digits), [0x6C, 0xEE, 0x0D, 0x00]);
    assert_eq!(decode_answer(&encode_answer(digits, false)), Some((digits, false)));
    assert_eq!(decode_passkey(&encode_passkey(digits)), Some(digits));
}

fn dumped<const N: usize>(ring: &Ring<N>, since: u64) -> Vec<String> {
    let mut dump = Dump::new(ring, since);
    std::iter::from_fn(|| dump.next(ring))
        .map(|r| {
            let mut s = String::new();
            r.write(&mut s).unwrap();
            s
        })
        .collect()
}

/// A dump that lost the records holding the core's goals and a selftest's start opens with them,
/// at its oldest record's time.
#[test]
fn a_wrapped_ring_dumps_the_last_goals_first() {
    let mut ring = Ring::<66>::NEW;
    ring.push(1, b'G', &[0x07]);
    ring.push(2, b'G', &[0x03]);
    ring.push(3, b't', &[1]);
    for i in 4..7u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0), [
        "[trace] 4 G 03 checkpoint",
        "[trace] 4 t 01 checkpoint",
        "[trace] 4 e 04040404040404040404",
        "[trace] 5 e 05050505050505050505",
        "[trace] 6 e 06060606060606060606",
    ]);
    let mut dump = Dump::new(&ring, 0);
    while dump.next(&ring).is_some() {}
    assert_eq!((dump.at(), dump.lost()), (ring.end(), ring.align(0)));
    // A reader that lost nothing needs none; a selftest over before the oldest is said to be over.
    assert_eq!(dumped(&ring, ring.align(0)).len(), 3);
    ring.push(7, b't', &[0]);
    for i in 8..11u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0)[..3], ["[trace] 8 G 03 checkpoint", "[trace] 8 t 00 checkpoint", "[trace] 8 e 08080808080808080808"]);
}

/// The radio and the timing change only their own bits of the goals before them.
#[test]
fn a_checkpoint_holds_the_radio_and_timing_after_the_goals() {
    let mut ring = Ring::<66>::NEW;
    ring.push(1, b'G', &[0x07]);
    ring.push(2, b'o', &[1]);
    ring.push(3, b'g', &[1, 0]);
    for i in 4..7u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0)[0], "[trace] 4 G 1F checkpoint");
}

/// A selftest after the fixture's last advertising: it stops and restarts it, then gives the chip
/// back and the driver takes a snapshot.
const SELFTEST: [&str; 7] = [
    "[trace] 70000 t 01",
    "[trace] 70001 c 0181FC00",
    "[trace] 70002 e 040E040181FC00",
    "[trace] 70003 c 0183FC1100A000A00001000409554E410000000000",
    "[trace] 70005 e 040E040183FC00",
    "[trace] 70100 t 00",
    "[trace] 70101 s 01",
];

/// Battery timing, and the advertising the driver moves to it.
const BATTERY: [&str; 5] = [
    "[trace] 75000 g 0100",
    "[trace] 75000 c 0181FC00",
    "[trace] 75001 e 040E040181FC00",
    "[trace] 75002 c 0183FC11006406640601000409554E410000000000",
    "[trace] 75004 e 040E040183FC00",
];

/// A dump that starts inside a selftest replays the selftest's commands as its own, not the core's.
#[test]
fn a_dump_inside_a_selftest_replays_as_the_watch_did() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    // Room for the selftest's own records only.
    let mut ring = Ring::<113>::NEW;
    for line in trace_lines(&fixture).into_iter().chain(SELFTEST) {
        let t = capture::trace(line).unwrap();
        ring.push(t.ms, t.kind.as_bytes()[0], &t.packet.unwrap_or_default());
    }
    let dump = dumped(&ring, 0);
    assert_eq!(dump[..3], ["[trace] 70001 G 07 checkpoint", "[trace] 70001 t 01 checkpoint", "[trace] 70001 c 0181FC00"]);
    let r = replay(&dump.join("\n"));
    assert_eq!(r.found, vec![]);
    // One that starts after it is told the selftest is over, which it knew.
    let mut ring = Ring::<101>::NEW;
    for line in trace_lines(&fixture).into_iter().chain(SELFTEST).chain(BATTERY) {
        let t = capture::trace(line).unwrap();
        ring.push(t.ms, t.kind.as_bytes()[0], &t.packet.unwrap_or_default());
    }
    let dump = dumped(&ring, 0);
    assert_eq!(dump[..2], ["[trace] 75000 G 07 checkpoint", "[trace] 75000 t 00 checkpoint"]);
    let r = replay(&dump.join("\n"));
    assert_eq!((r.found, r.unanswered_snapshots), (vec![], 0));
}

#[test]
fn a_record_past_49_days_keeps_its_time() {
    let fifty_days = 50 * 24 * 3600 * 1000;
    let mut ring = Ring::<64>::NEW;
    ring.push(fifty_days, b'e', &[1]);
    assert_eq!(read_all(&ring, 0).0, [format!("[trace] {fifty_days} e 01")]);
}

/// The goals and selftest records refused while a dump held the ring follow its gap record.
#[test]
fn a_selftest_ended_while_dumping_is_carried_past_the_gap() {
    let mut ring = Ring::<66>::NEW;
    for i in 0..3u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    ring.hold();
    let end = ring.end();
    assert_eq!((ring.release(3), ring.end()), (0, end));
    ring.hold();
    ring.push(3, b'G', &[0x07]);
    ring.push(4, b't', &[1]);
    ring.push(5, b'G', &[0x03]);
    ring.push(6, b't', &[0]);
    ring.push(7, b'e', &[7; 10]);
    assert_eq!(ring.release(8), 5);
    let (back, _) = read_all(&ring, 0);
    assert_eq!(back[back.len() - 3..], ["[trace] 8 x 05000000", "[trace] 8 G 03", "[trace] 8 t 00"]);
    // Nothing after a refused record is kept until the ring is let go, so nothing overtakes it.
    let mut ring = Ring::<93>::NEW;
    for i in 0..3u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    ring.push(2, b't', &[0]);
    ring.hold();
    ring.push(3, b'G', &[0x47, 0, 0, 0, 0, 0, 0, 0, 0]);
    ring.push(4, b'G', &[0x03]);
    ring.push(5, b'o', &[0]);
    assert_eq!(ring.release(6), 3);
    let (back, _) = read_all(&ring, 0);
    assert_eq!(back[back.len() - 2..], ["[trace] 6 x 03000000", "[trace] 6 G 02"]);
}


/// A selftest that ended while a dump held the ring, its end refused, is over for the next dump's
/// replay too.
#[test]
fn a_selftest_ended_while_dumping_replays_as_the_watch_did() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let push = |ring: &mut Ring<232>, line: &str| {
        let t = capture::trace(line).unwrap();
        ring.push(t.ms, t.kind.as_bytes()[0], &t.packet.unwrap_or_default());
    };
    // Full at the hold, so the selftest's end is refused, with room after for the gap and what
    // follows.
    let mut ring = Ring::<232>::NEW;
    for line in trace_lines(&fixture).into_iter().chain(SELFTEST[..5].iter().copied()) {
        push(&mut ring, line);
    }
    let mut lines = dumped(&ring, 0);
    let next = ring.end();
    ring.hold();
    for line in &SELFTEST[5..] {
        push(&mut ring, line);
    }
    assert_eq!(ring.release(70_200), 2);
    for line in BATTERY {
        push(&mut ring, line);
    }
    lines.extend(dumped(&ring, next));
    let r = replay(&lines.join("\n"));
    assert_eq!((r.found, r.not_kept), (vec![], 2));
}


/// A dump from where the last ended, which lost records since, is moved to the goals they left,
/// and told of a selftest's end only if it saw the start and not the end.
#[test]
fn a_dump_that_lost_records_since_the_last_replays_as_the_watch_did() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let push = |ring: &mut Ring<101>, line: &str| {
        let t = capture::trace(line).unwrap();
        ring.push(t.ms, t.kind.as_bytes()[0], &t.packet.unwrap_or_default());
    };
    // The selftest's end lost with the snapshot that answered it, which the core then waits for.
    for (seen, unanswered) in [(SELFTEST.len(), 0), (5, 1)] {
        let mut ring = Ring::<101>::NEW;
        for line in trace_lines(&fixture).into_iter().chain(SELFTEST[..seen].iter().copied()) {
            push(&mut ring, line);
        }
        let mut lines = dumped(&ring, 0);
        let next = ring.end();
        for line in SELFTEST[seen..].iter().copied().chain(BATTERY).chain(["[trace] 76000 g 0100"]) {
            push(&mut ring, line);
        }
        let second = dumped(&ring, next);
        assert_eq!(second[..2], ["[trace] 75000 G 1F checkpoint", "[trace] 75000 t 00 checkpoint"], "{seen}");
        lines.extend(second);
        let r = replay(&lines.join("\n"));
        assert_eq!((r.found, r.unanswered_snapshots), (vec![], unanswered), "{seen}");
    }
}

/// A checkpoint mark, or a count of bytes not kept, on a record that kept none is no packet.
#[test]
fn a_mark_alone_is_no_packet() {
    for (line, checkpoint) in [("[trace] 5 x checkpoint", true), ("[trace] 5 x +3", false)] {
        let t = capture::trace(line).unwrap();
        assert_eq!((t.packet, t.checkpoint), (None, checkpoint), "{line}");
    }
}

/// A dump whose oldest record is a bring-up's goals, after a checkpoint, replays that bring-up.
#[test]
fn a_checkpoint_before_a_bring_up_is_no_start() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let bring_up = trace_lines(&fixture)[10..].join("\n");
    assert!(bring_up.starts_with("[trace] 26319 G 07\n[trace] 26319 r"));
    // The radio off, and on as a chip that restarted by itself leaves it.
    for checkpoint in ["G 06", "G 07"] {
        let r = replay(&format!("[trace] 26319 {checkpoint} checkpoint\n{bring_up}"));
        assert_eq!((r.found, r.seeded), (vec![], None), "{checkpoint}");
    }
    // As the ring holds it from the second bring-up's goals on.
    let mut ring = Ring::<1183>::NEW;
    for line in trace_lines(&fixture) {
        let t = capture::trace(line).unwrap();
        ring.push(t.ms, t.kind.as_bytes()[0], &t.packet.unwrap_or_default());
    }
    assert_eq!(dumped(&ring, 0)[..3], ["[trace] 26319 G 06 checkpoint", "[trace] 26319 G 07", "[trace] 26319 r"]);
}

