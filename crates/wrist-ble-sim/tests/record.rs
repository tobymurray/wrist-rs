//! The flight recorder's ring and lines: a capture's records kept and read back as they were, and
//! the goal records driving the core as the console's commands did.

use std::fmt::Write;
use std::path::Path;

use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, ScanGoal, Want};
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble::{AddrKind, BdAddr, PeerAddr};
use wrist_ble::Millis;
use wrist_ble_sim::capture;
use wrist_ble_sim::replay::replay;
use wrist_bluenrg2::shadow::record::{decode_answer, decode_goals, decode_passkey, encode_answer, encode_goals, encode_passkey, Dump, DumpEnd, Mark, Next, Record, Ring, GOALS_MAX, KEPT};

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

/// A capture's records as the watch's recorder writes them: these, and the goals the shadow
/// records after the timing and radio that change them.
fn recorded(text: &str) -> Vec<String> {
    let lines = trace_lines(text);
    let ms = |l: &str| Record::read(l).unwrap().ms;
    let mut goals = replay(text).kept.into_iter().filter(|k| k.contains(" G ") && !lines.contains(&k.as_str())).peekable();
    let mut out = Vec::new();
    for &line in &lines {
        out.push(line.to_string());
        while let Some(g) = goals.next_if(|g| ms(g) <= ms(line)) {
            out.push(g);
        }
    }
    out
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

/// Every capture's records, kept and read back, are the lines the capture held, less what marks
/// a dump's.
#[test]
fn a_captures_records_read_back_as_they_were() {
    for (name, text) in fixtures() {
        let lines: Vec<&str> =
            trace_lines(&text).into_iter().filter(|l| !Record::read(l).is_some_and(|t| t.mark() == Mark::Checkpoint)).map(|l| l.strip_suffix(" dump").unwrap_or(l)).collect();
        let mut ring = Ring::<{ 1 << 20 }>::NEW;
        for line in &lines {
            let t = Record::read(line).unwrap_or_else(|| panic!("{name}: {line}"));
            let mut bytes = t.bytes().to_vec();
            bytes.resize(usize::from(t.total), 0);
            ring.push(t.ms, t.kind, &bytes);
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
    let scan = ScanGoal { duration: Millis(0x0102_0304), duty: wrist_ble::ScanDuty::new(0x0640, 0x0140).unwrap() };
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([0x4D, 0x49, 0x53, 0x52, 0x48, 0xC2]) };
    let strap = Want { profile: &HEART_RATE, peer, priority: 0 };
    let goals = [
        Goals::OFF,
        Goals { radio_on: true, phone: PhoneGoal { discoverable: true, beside: false, link: Power::Cable }, power: Power::Battery, ..Goals::OFF },
        Goals { radio_on: true, phone: PhoneGoal { discoverable: false, beside: true, link: Power::Battery }, power: Power::Cable, ..Goals::OFF },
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

/// A recorded scan whose window is longer than its interval is not goals the core could be given.
#[test]
fn goals_with_a_scan_window_past_its_interval_are_not_read() {
    // Scan bit, a duration of 0, then the interval and window in slots.
    let scan = |interval: u8, window: u8| [0x40, 0, 0, 0, 0, interval, 0, window, 0];
    assert!(decode_goals(&scan(32, 16)).is_some());
    assert!(decode_goals(&scan(16, 32)).is_none());
}

/// A capture with its console commands written as the recorder writes the core's goals replays to
/// the same operations: a dump, which holds no console lines, drives the core as a capture does.
#[test]
fn the_recorders_goal_records_drive_the_core_as_the_commands_did() {
    let boot = Goals { radio_on: true, phone: PhoneGoal { discoverable: true, beside: false, link: Power::Cable }, power: Power::Cable, ..Goals::OFF };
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
            if let Some(t) = line.find("[trace] ").and_then(|i| Record::read(&line[i..])) {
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
    let notify = [0x01, 0x2C, 0xFD, 0x20, 0x01, 0x08, 0x13, 0x00, 0x16, 0x00, 0x01, 0x14, 0x00, 0x00, 0x00, 0x14, b'[', b'b'];
    assert_eq!(kept(b'c', &notify), NOTIFY_KEPT);
    assert_eq!(kept(b'e', &notify), KEPT);
    assert_eq!(kept(b'c', &[0x01, 0x83, 0xFC, 0x00]), KEPT);
    let mut ring = Ring::<256>::NEW;
    ring.push(5, b'c', &notify);
    assert_eq!(read_all(&ring, 0).0, ["[trace] 5 c 012CFD20010813001600 +8"]);
}

/// A dump that begins mid-session with a scan's goals is no start: the core catches up as for any
/// capture that begins with the chip up.
#[test]
fn a_dump_that_begins_with_a_scans_goals_is_caught_up() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let mut cut = String::from("33.100 [trace] 33100 G 03\n");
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

/// An answer's and a passkey's records: the digits little-endian, the answer's yes after them, the
/// passkey's link before them.
#[test]
fn answer_and_passkey_records_carry_their_digits() {
    let digits = wrist_ble::SixDigits::from_low_digits(913_004);
    assert_eq!(encode_answer(digits, true), [0x6C, 0xEE, 0x0D, 0x00, 1]);
    let link = wrist_ble::ConnHandle::new(0x0801);
    assert_eq!(encode_passkey(link, digits), [0x01, 0x08, 0x6C, 0xEE, 0x0D, 0x00]);
    assert_eq!(decode_answer(&encode_answer(digits, false)), Some((digits, false)));
    assert_eq!(decode_passkey(&encode_passkey(link, digits)), Some((link, digits)));
}

/// A dump's last line, as the watch writes it.
fn end_line(end: DumpEnd) -> String {
    let mut s = String::new();
    end.write(&mut s).unwrap();
    s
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
    ring.push(1, b'G', &[0x03]);
    ring.push(2, b'G', &[0x07]);
    ring.push(3, b't', &[1]);
    for i in 4..7u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0), [
        "[trace] 4 G 07 checkpoint",
        "[trace] 4 t 01 checkpoint",
        "[trace] 4 e 04040404040404040404 dump",
        "[trace] 5 e 05050505050505050505 dump",
        "[trace] 6 e 06060606060606060606 dump",
    ]);
    let mut dump = Dump::new(&ring, 0);
    while dump.next(&ring).is_some() {}
    let end = dump.end(&mut ring, 0, 0);
    assert_eq!((end.next, end.lost), (ring.end(), ring.align(0)));
    // A reader that lost nothing needs none; a selftest over before the oldest is said to be over.
    assert_eq!(dumped(&ring, ring.align(0)).len(), 3);
    ring.push(7, b't', &[0]);
    for i in 8..11u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0)[..3], ["[trace] 8 G 07 checkpoint", "[trace] 8 t 00 checkpoint", "[trace] 8 e 08080808080808080808 dump"]);
}

/// A dump that lost the bonds the driver read and the core's record of its pairing opens with
/// them, after the core's view.
#[test]
fn a_wrapped_ring_dumps_the_bonds_and_window_first() {
    let mut ring = Ring::<84>::NEW;
    ring.push(1, b'B', &[2]);
    ring.push(2, b'w', &[[0].as_slice(), &181_000u64.to_le_bytes()].concat());
    ring.push(3, b'v', &[0x01]);
    ring.push(4, b'B', &[1]);
    for i in 5..9u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0)[..3], ["[trace] 6 v 01 checkpoint", "[trace] 6 B 01 checkpoint", "[trace] 6 w 0008C3020000000000 checkpoint"]);
    // An empty record folds as empty: a closed window, and bonds that could not be read.
    ring.push(9, b'w', &[]);
    ring.push(9, b'B', &[]);
    for i in 10..14u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0)[1..3], ["[trace] 11 B checkpoint", "[trace] 11 w checkpoint"]);
}

/// Each kind of record is an input taken at its moment, or folded, its latest standing for all
/// before it; a new kind is ruled on here, so none that carries state is lost to a wrapped ring.
#[test]
fn every_kind_of_record_is_an_input_or_folded() {
    use wrist_bluenrg2::shadow::record::{FOLDED, RECORDS};
    // Commands, events, resets, boots, modes, lost reads, snapshots, timing and the radio (which
    // the goals fold), answers, passkeys, asks, hang-ups, refusals, gaps, failed starts, retries.
    let inputs = b"cerbmlsgoakidnxfyp";
    let mut ruled: Vec<u8> = inputs.iter().chain(&FOLDED).copied().collect();
    ruled.sort_unstable();
    let mut kinds: Vec<u8> = RECORDS.iter().map(|&(k, _)| k).collect();
    kinds.sort_unstable();
    assert_eq!(String::from_utf8(ruled).unwrap(), String::from_utf8(kinds).unwrap());
}

/// A checkpoint holds the goals the shadow last recorded, whatever timing or radio changed them.
#[test]
fn a_checkpoint_holds_the_latest_goals() {
    let mut ring = Ring::<66>::NEW;
    ring.push(1, b'G', &[0x03]);
    ring.push(2, b'g', &[1, 0]);
    ring.push(2, b'G', &[0x1B]);
    for i in 4..7u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0)[0], "[trace] 4 G 1B checkpoint");
}

/// The core's view and phone link the lost records left open a dump after the goals; an empty
/// phone record is no link.
#[test]
fn a_checkpoint_holds_the_view_and_phone_link_after_the_goals() {
    let mut ring = Ring::<88>::NEW;
    ring.push(1, b'P', &[2; 38]);
    ring.push(2, b'v', &[0x00, 0x01]);
    ring.push(3, b'G', &[0x03]);
    ring.push(4, b'v', &[0x01]);
    for i in 5..9u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    let p = format!("[trace] 5 P {} checkpoint", "02".repeat(38));
    assert_eq!(dumped(&ring, 0)[..3], ["[trace] 5 G 03 checkpoint".to_string(), "[trace] 5 v 01 checkpoint".into(), p]);
    ring.push(9, b'P', &[]);
    for i in 10..14u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0)[2], "[trace] 10 P checkpoint");
}

/// Each slot's peripheral link the lost records left opens a dump after the view, the latest of
/// each; an empty one is no link.
#[test]
fn a_checkpoint_holds_each_peripheral_link_after_the_view() {
    let mut ring = Ring::<120>::NEW;
    ring.push(1, b'D', &[4; 33]);
    ring.push(2, b'C', &[1; 33]);
    ring.push(3, b'v', &[0x01]);
    ring.push(4, b'C', &[3; 33]);
    for i in 5..10u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    let link = |at: u64, kind: char, b: &str| format!("[trace] {at} {kind} {} checkpoint", b.repeat(33));
    assert_eq!(dumped(&ring, 0)[..3], ["[trace] 5 v 01 checkpoint".to_string(), link(5, 'C', "03"), link(5, 'D', "04")]);
    ring.push(10, b'C', &[]);
    for i in 11..17u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    assert_eq!(dumped(&ring, 0)[1..3], ["[trace] 12 C checkpoint".to_string(), link(12, 'D', "04")]);
}

/// A view and phone link refused while dumping are carried past the gap, the last of each, and
/// either one brings the other.
#[test]
fn a_view_and_phone_link_refused_while_dumping_are_carried_past_the_gap() {
    let mut ring = Ring::<90>::NEW;
    for i in 1..3u8 {
        ring.push(u64::from(i), b'e', &[i; 30]);
    }
    ring.hold();
    ring.push(3, b'v', &[0x01]);
    ring.push(4, b'P', &[2; 38]);
    ring.push(5, b'v', &[0x00]);
    assert_eq!(ring.release(6), 3);
    let (back, _) = read_all(&ring, 0);
    assert_eq!(back[back.len() - 3..], ["[trace] 6 x 03000000".to_string(), "[trace] 6 v 00".into(), format!("[trace] 6 P {}", "02".repeat(38))]);
    // The phone link refused alone still goes with the view it is read against.
    let mut ring = Ring::<120>::NEW;
    ring.push(1, b'v', &[0x01]);
    for i in 2..4u8 {
        ring.push(u64::from(i), b'e', &[i; 30]);
    }
    ring.hold();
    ring.push(4, b'P', &[2; 38]);
    assert_eq!(ring.release(6), 1);
    let (back, _) = read_all(&ring, 0);
    assert_eq!(back[back.len() - 3..], ["[trace] 6 x 01000000".to_string(), "[trace] 6 v 01".into(), format!("[trace] 6 P {}", "02".repeat(38))]);
}

/// Only the parts the refused records set are carried past the gap; the rest are already kept.
#[test]
fn only_what_was_refused_is_carried_past_the_gap() {
    let phone = format!("[trace] 6 P {}", "02".repeat(38));
    for (refused, carried) in [
        ((b'G', &[0x07][..]), vec!["[trace] 6 G 07".to_string()]),
        ((b't', &[1][..]), vec!["[trace] 6 t 01".to_string()]),
        ((b'v', &[0x01][..]), vec!["[trace] 6 v 01".to_string(), phone.clone()]),
        ((b'P', &[2; 38][..]), vec!["[trace] 6 v 00".to_string(), phone.clone()]),
    ] {
        let mut ring = Ring::<180>::NEW;
        ring.push(1, b'G', &[0x03]);
        ring.push(1, b't', &[0]);
        ring.push(1, b'v', &[0x00]);
        ring.push(1, b'P', &[2; 38]);
        for i in 2..4u8 {
            ring.push(u64::from(i), b'e', &[i; 30]);
        }
        ring.hold();
        ring.push(4, refused.0, refused.1);
        assert_eq!(ring.release(6), 1);
        let (back, _) = read_all(&ring, 0);
        let gap = back.iter().position(|l| l.contains(" x ")).expect("a gap");
        assert_eq!(back[gap + 1..], carried, "{}", char::from(refused.0));
    }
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

/// Battery timing, the goals the shadow records for it, and the advertising the driver moves to it.
const BATTERY: [&str; 6] = [
    "[trace] 75000 g 0100",
    "[trace] 75000 G 1B",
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
        let t = Record::read(line).unwrap();
        ring.push(t.ms, t.kind, t.bytes());
    }
    let dump = dumped(&ring, 0);
    assert_eq!(dump[..3], ["[trace] 70001 G 03 checkpoint", "[trace] 70001 t 01 checkpoint", "[trace] 70001 c 0181FC00 dump"]);
    let r = replay(&dump.join("\n"));
    assert_eq!(r.found, vec![]);
    // One that starts after it is told the selftest is over, which it knew.
    let mut ring = Ring::<114>::NEW;
    for line in trace_lines(&fixture).into_iter().chain(SELFTEST).chain(BATTERY) {
        let t = Record::read(line).unwrap();
        ring.push(t.ms, t.kind, t.bytes());
    }
    let dump = dumped(&ring, 0);
    assert_eq!(dump[..2], ["[trace] 75000 G 03 checkpoint", "[trace] 75000 t 00 checkpoint"]);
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
    ring.push(3, b'G', &[0x03]);
    ring.push(4, b't', &[1]);
    ring.push(5, b'G', &[0x07]);
    ring.push(6, b't', &[0]);
    ring.push(7, b'e', &[7; 10]);
    assert_eq!(ring.release(8), 5);
    let (back, _) = read_all(&ring, 0);
    assert_eq!(back[back.len() - 3..], ["[trace] 8 x 05000000", "[trace] 8 G 07", "[trace] 8 t 00"]);
    // Nothing after a refused record is kept until the ring is let go, so nothing overtakes it.
    let mut ring = Ring::<93>::NEW;
    for i in 0..3u8 {
        ring.push(u64::from(i), b'e', &[i; 10]);
    }
    ring.push(2, b't', &[0]);
    ring.hold();
    ring.push(3, b'G', &[0x43, 0, 0, 0, 0, 0, 0, 0, 0]);
    ring.push(4, b'G', &[0x07]);
    ring.push(5, b'o', &[0]);
    ring.push(5, b'G', &[0x06]);
    assert_eq!(ring.release(6), 4);
    let (back, _) = read_all(&ring, 0);
    assert_eq!(back[back.len() - 2..], ["[trace] 6 x 04000000", "[trace] 6 G 06"]);
}


/// A selftest that ended while a dump held the ring, its end refused, is over for the next dump's
/// replay too.
#[test]
fn a_selftest_ended_while_dumping_replays_as_the_watch_did() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let push = |ring: &mut Ring<240>, line: &str| {
        let t = Record::read(line).unwrap();
        ring.push(t.ms, t.kind, t.bytes());
    };
    // Full at the hold, so the selftest's end is refused, with room after for the gap and what
    // follows.
    let mut ring = Ring::<240>::NEW;
    for line in recorded(&fixture).iter().map(String::as_str).chain(SELFTEST[..5].iter().copied()) {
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
        let t = Record::read(line).unwrap();
        ring.push(t.ms, t.kind, t.bytes());
    };
    // The selftest's end lost with the snapshot that answered it, which the core then waits for.
    for (seen, unanswered) in [(SELFTEST.len(), 0), (5, 1)] {
        let mut ring = Ring::<101>::NEW;
        for line in recorded(&fixture).iter().map(String::as_str).chain(SELFTEST[..seen].iter().copied()) {
            push(&mut ring, line);
        }
        let mut lines = dumped(&ring, 0);
        let next = ring.end();
        for line in SELFTEST[seen..].iter().copied().chain(BATTERY).chain(["[trace] 76000 g 0100"]) {
            push(&mut ring, line);
        }
        let second = dumped(&ring, next);
        assert_eq!(second[..2], ["[trace] 75000 G 1B checkpoint", "[trace] 75000 t 00 checkpoint"], "{seen}");
        lines.extend(second);
        let r = replay(&lines.join("\n"));
        assert_eq!((r.found, r.unanswered_snapshots), (vec![], unanswered), "{seen}");
    }
}

/// A dump's or a checkpoint's mark, or a count of bytes not kept, on a record that kept none is
/// no packet.
#[test]
fn a_mark_alone_is_no_packet() {
    for (line, mark) in [("[trace] 5 x checkpoint", Mark::Checkpoint), ("[trace] 5 r dump", Mark::Dump), ("[trace] 5 x +3", Mark::Live)] {
        let t = Record::read(line).unwrap();
        assert_eq!((t.bytes(), t.mark()), (&[][..], mark), "{line}");
    }
}

/// A dump whose oldest record is a bring-up's goals, after a checkpoint, replays that bring-up.
#[test]
fn a_checkpoint_before_a_bring_up_is_no_start() {
    let fixture = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/watch-dump-cable.log")).unwrap();
    let bring_up = trace_lines(&fixture)[10..].join("\n");
    assert!(bring_up.starts_with("[trace] 26319 G 03\n[trace] 26319 r"));
    // The radio off, and on as a chip that restarted by itself leaves it.
    for checkpoint in ["G 02", "G 03"] {
        let r = replay(&format!("[trace] 26319 {checkpoint} checkpoint\n{bring_up}"));
        assert_eq!((r.found, r.seeded), (vec![], None), "{checkpoint}");
    }
    // As the ring holds it from the second bring-up's goals on.
    let mut ring = Ring::<1209>::NEW;
    for line in recorded(&fixture).iter().map(String::as_str) {
        let t = Record::read(line).unwrap();
        ring.push(t.ms, t.kind, t.bytes());
    }
    assert_eq!(dumped(&ring, 0)[..3], ["[trace] 26319 G 02 checkpoint", "[trace] 26319 G 03 dump", "[trace] 26319 r dump"]);
}


/// A line's text without its host stamp.
fn text_of(line: &str) -> &str {
    capture::stamped(line).map_or(line, |s| s.text).trim()
}

/// The watch's ring of a capture cut at its last line, `kept` beside the capture's records, that
/// holds only the last few: its dump, at the host's time of the cut.
fn wrapped(lines: &[&str], kept: &[String]) -> Vec<String> {
    wrapped_in::<52>(lines, kept)
}

/// [`wrapped`], in a ring of `N` bytes.
fn wrapped_in<const N: usize>(lines: &[&str], kept: &[String]) -> Vec<String> {
    let ms = |l: &str| Record::read(text_of(l)).map(|t| t.ms);
    let push = |ring: &mut Ring<N>, l: &str| {
        let t = Record::read(text_of(l)).unwrap();
        ring.push(t.ms, t.kind, t.bytes());
    };
    // The goals and a hang-up before the commands they bring at the same time; the core's view
    // and phone link after the inputs that changed them.
    let before = |k: &str, at: u64| {
        let t = Record::read(k).unwrap();
        t.ms < at || t.ms == at && matches!(t.kind, b'G' | b'd')
    };
    let mut ring = Ring::NEW;
    let mut kept = kept.iter().peekable();
    let mut last = 0;
    for &line in lines {
        let Some(at) = ms(line) else { continue };
        // A watch reset empties the ring.
        if at < last {
            ring = Ring::NEW;
            while kept.next_if(|k| ms(k).unwrap() >= last).is_some() {}
        }
        last = at;
        while let Some(k) = kept.next_if(|k| before(k, at)) {
            push(&mut ring, k);
        }
        push(&mut ring, line);
    }
    let stamp = capture::stamped(lines[lines.len() - 1]).map(|s| s.stamp);
    let mut dump = dumped(&ring, 0);
    dump.push(end_line(DumpEnd { next: ring.end(), at_ms: last, ..DumpEnd::default() }));
    dump.into_iter().map(|l| stamp.map_or_else(|| l.clone(), |s| format!("{s} {l}"))).collect()
}

/// A link's record that is the first after a gap that refused none of the view is no record the
/// replay cannot read.
#[test]
fn a_links_change_after_a_gap_that_left_no_view_is_read() {
    use wrist_bluenrg2::shadow::record::{CENTRALS, PHONES};
    for phone in PHONES {
        let mut ring = Ring::<64>::NEW;
        ring.push(1_000, b'G', &[3]);
        ring.push(1_000, b'v', &[0]);
        ring.hold();
        for ms in [2_000, 3_000, 4_000] {
            ring.push(ms, b'e', &[4, 0x0E, 1, 0]);
        }
        let held = dumped(&ring, 0);
        let next = ring.end();
        assert!(ring.release(4_500) > 0);
        for kind in [phone].into_iter().chain(CENTRALS) {
            ring.push(5_000, kind, &[]);
        }
        let r = replay(&[held, dumped(&ring, next)].concat().join("\n"));
        assert!(r.not_kept > 0);
        assert_eq!(r.unreadable_records, 0, "{}", char::from(phone));
    }
}

/// Every capture cut mid-session, its ring wrapped to the last few records, replays as the watch
/// did: the dump opens with the goals, the core's view and the phone's and strap's links the lost
/// ones left.
#[test]
fn a_wrapped_dump_replays_as_the_watch_did_wherever_it_is_cut() {
    let mut phone_across = false;
    let mut strap_across = false;
    for (name, text) in fixtures() {
        let lines: Vec<&str> = text.lines().collect();
        let watch = replay(&text);
        // What the watch's recorder writes beside these captures' records, and the operator's
        // hang-up they hold only as the console's line.
        let mut kept = watch.kept.clone();
        if watch.resets == 0 {
            kept.extend(watch.timeline.iter().filter(|e| e.what.ends_with(">> ble disconnect")).map(|e| format!("[trace] {} d", e.at)));
            kept.sort_by_key(|k| Record::read(k).unwrap().ms);
        }
        let traced: Vec<usize> = (0..lines.len()).filter(|&i| Record::read(text_of(lines[i])).is_some()).collect();
        for part in 1..60 {
            let cut = traced[traced.len() * part / 60];
            let dump = wrapped(&lines[..=cut], &kept);
            if !dump.iter().any(|l| l.ends_with(" checkpoint")) {
                continue;
            }
            let across = |kind: u8| dump.iter().any(|l| Record::read(text_of(l)).is_some_and(|t| t.kind == kind && t.mark() == Mark::Checkpoint && !t.bytes().is_empty()));
            phone_across |= across(b'P');
            strap_across |= across(b'C');
            let text = format!("{}\n{}", dump.join("\n"), lines[cut + 1..].join("\n"));
            let r = replay(&text);
            assert_eq!(r.found, vec![], "{name} cut at {}", lines[cut]);
        }
    }
    assert!(phone_across && strap_across);
}

/// A dump that wrapped past the bonds read at bring-up replays locked, as the watch was, and a
/// window it wrapped past ends where the watch's did, not a whole window after the dump's oldest
/// record. With the window open the core hangs up on the bonded phone, which the watch, locked,
/// did not.
#[test]
fn a_wrapped_dump_past_the_bonds_replays_locked() {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/bluez-cable.log")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let cut = lines.iter().position(|l| l.contains(" 680481 c ")).unwrap();
    let hang_up = 694_944;
    let until: u64 = 662_500 + 180_000;
    let window = until.to_le_bytes().iter().fold(String::from("[trace] 662500 w 00"), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    });
    for (ours, admits) in [(vec!["[trace] 662400 B 01".to_string()], wrist_ble::Admits::Bonded), (vec!["[trace] 662400 B 01".into(), window.clone()], wrist_ble::Admits::Anyone)] {
        let mut kept = replay(&text).kept;
        kept.extend(ours.iter().cloned());
        kept.sort_by_key(|k| Record::read(k).unwrap().ms);
        let dump = wrapped(&lines[..=cut], &kept);
        assert!(!dump.iter().any(|l| l.contains(" 662400 B ") || l.contains(" 662500 w ")), "{dump:?}");
        let r = replay(&format!("{}\n{}", dump.join("\n"), lines[cut + 1..].join("\n")));
        let next = r.core_ops.iter().find_map(|&(at, op)| match op {
            wrist_ble::Op::Advertise(Some(a)) if at >= hang_up => Some(a.admits),
            _ => None,
        });
        assert_eq!(next, Some(Some(admits)), "{ours:?}");
        if admits == wrist_ble::Admits::Anyone {
            assert!(r.found.iter().any(|d| d.core && d.to_string().contains("disconnected")), "{:?}", r.found);
        } else {
            assert_eq!(r.found, vec![]);
        }
        let windows: Vec<&String> = r.kept.iter().filter(|k| k.split_once(" w ").is_some_and(|(_, w)| w.len() > 2)).collect();
        assert_eq!(windows.len(), ours.len() - 1, "{windows:?}");
        assert!(windows.iter().all(|k| k.ends_with(&window[window.len() - 16..])), "{windows:?}");
    }
}

/// A dump whose oldest record is inside the chip's bring-up, the reset that began it lost, replays
/// the bring-up as the watch did rather than as a chip already up.
#[test]
fn a_dump_that_opens_inside_a_bring_up_replays_as_the_watch_did() {
    let mut inside = 0;
    for (name, text) in fixtures() {
        let watch = replay(&text);
        if watch.resets > 0 {
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        let kind = |l: &str| Record::read(text_of(l)).map(|t| char::from(t.kind).to_string());
        for start in (0..lines.len()).filter(|&i| kind(lines[i]).as_deref() == Some("r")) {
            let Some(boot) = (start..lines.len()).find(|&i| kind(lines[i]).as_deref() == Some("b")) else { continue };
            for cut in boot..(boot + 4).min(lines.len()) {
                for dump in [wrapped_in::<64>(&lines[..=cut], &watch.kept), wrapped_in::<96>(&lines[..=cut], &watch.kept)] {
                    let first = dump.iter().find_map(|l| Record::read(text_of(l)).filter(|t| t.mark() != Mark::Checkpoint).map(|t| char::from(t.kind).to_string()));
                    if !dump.iter().any(|l| l.ends_with(" checkpoint")) || !matches!(first.as_deref(), Some("m" | "b")) {
                        continue;
                    }
                    inside += 1;
                    let r = replay(&format!("{}\n{}", dump.join("\n"), lines[cut + 1..].join("\n")));
                    assert_eq!(r.found, vec![], "{name} cut at {}: {dump:?}", lines[cut]);
                }
            }
        }
    }
    assert!(inside > 0);
}

/// Dumps alone, the first boot's whole and the next one's wrapped and cut anywhere, replay the
/// next boot as the watch did: it starts from its checkpoint as the first boot would, whether the
/// reset is seen on the dump or on a heartbeat before it.
#[test]
fn a_wrapped_dump_after_a_watch_reset_replays_as_the_watch_did() {
    let mut cuts = 0;
    for (name, text) in fixtures() {
        let watch = replay(&text);
        if watch.resets == 0 {
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        let traced: Vec<usize> = (0..lines.len()).filter(|&i| Record::read(text_of(lines[i])).is_some()).collect();
        let ms = |i: usize| Record::read(text_of(lines[i])).unwrap().ms;
        let Some(boot) = traced.windows(2).filter(|w| ms(w[1]) < ms(w[0])).map(|w| w[1]).next_back() else { continue };
        let after: Vec<usize> = traced.iter().copied().filter(|&i| i > boot).collect();
        for part in 1..20 {
            let cut = after[after.len() * part / 20];
            let dump = wrapped(&lines[..=cut], &watch.kept);
            if !dump.iter().any(|l| l.ends_with(" checkpoint")) {
                continue;
            }
            cuts += 1;
            let first: Vec<String> = lines[..boot].iter().map(|&l| if Record::read(text_of(l)).is_some() { format!("{l} dump") } else { l.to_string() }).collect();
            let whole = replay(&[first.join("\n"), lines[boot..].join("\n")].join("\n"));
            let hb = format!("{} [hb] 1  uptime 1 s  buttons 0  dropped 0", capture::stamped(lines[boot]).unwrap().stamp);
            for seen in [None, Some(&hb)] {
                let r = replay(&[first.join("\n")].into_iter().chain(seen.cloned()).chain([dump.join("\n"), lines[cut + 1..].join("\n")]).collect::<Vec<_>>().join("\n"));
                assert_eq!(r.found, whole.found, "{name} cut at {}, reset seen on {seen:?}", lines[cut]);
            }
        }
    }
    assert!(cuts > 0);
}

/// A dump typed during a `ble-trace` capture, from a ring that wrapped and one that did not: the
/// capture tool keeps only the lines the live mirror did not carry, so the capture replays as it
/// did without the dump, the record the mirror dropped counted as missed.
#[test]
fn a_dump_typed_during_a_capture_replays_as_the_capture() {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/bluez-cable.log")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let at = lines.len() / 2;
    let traced: Vec<usize> = (0..at).filter(|&i| Record::read(text_of(lines[i])).is_some()).collect();
    let dropped = traced[traced.len() - 2];
    let carried: Vec<&str> = lines[..at].iter().enumerate().filter(|&(i, _)| i != dropped).map(|(_, &l)| l).collect();
    let live = replay(&[carried.join("\n"), lines[at..].join("\n")].join("\n"));
    let stamp = capture::stamped(lines[at]).unwrap().stamp;
    let before = lines[..at].join("\n");
    let records: Vec<_> = trace_lines(&before).into_iter().map(|l| Record::read(l).unwrap()).collect();
    let fill = |ring: &mut dyn FnMut(u64, u8, &[u8])| {
        ring(records[0].ms - 1, b'G', &[0x03]);
        for t in &records {
            ring(t.ms, t.kind, t.bytes());
        }
    };
    let (mut whole, mut last) = (Ring::<4096>::NEW, Ring::<256>::NEW);
    fill(&mut |ms, kind, bytes| {
        whole.push(ms, kind, bytes);
    });
    fill(&mut |ms, kind, bytes| {
        last.push(ms, kind, bytes);
    });
    let mirrored: Vec<&str> = carried.iter().map(|&l| text_of(l)).collect();
    let uptime = records[records.len() - 1].ms;
    for (dump, wrapped) in [(dumped(&whole, 0), false), (dumped(&last, 0), true)] {
        assert_eq!(dump.iter().any(|l| l.ends_with(" checkpoint")), wrapped);
        let mut typed: Vec<String> = dump.iter().filter(|l| !mirrored.contains(&l.trim_end_matches(" dump"))).map(|l| format!("{stamp} {l}")).collect();
        typed.push(format!("{stamp} {}", end_line(DumpEnd { next: 0, at_ms: uptime, ..DumpEnd::default() })));
        let r = replay(&[carried.join("\n"), typed.join("\n"), lines[at..].join("\n")].join("\n"));
        assert_eq!((r.found, r.resets, r.mirror_dropped), (live.found.clone(), live.resets, 1), "{wrapped}");
    }
}

/// Two dumps typed during a `ble-trace` capture, the first refusing records while it held a full
/// ring: the second's gap and what its release carried are the mirror's records already, whether
/// it comes after more of them or at once, or starts past the gap; a record the mirror dropped at
/// the release's time is still counted, a later dump reads two releases, and without a mirror
/// the gap is still the core's.
#[test]
fn a_dumps_release_read_by_the_next_dump_replays_as_the_capture() {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/bluez-cable.log")).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    let traced: Vec<usize> = (0..lines.len()).filter(|&i| Record::read(text_of(lines[i])).is_some()).collect();
    let (a, b, c) = (traced[traced.len() / 3], traced[traced.len() / 3 + 6], traced[traced.len() / 3 + 9]);
    // The goals the shadow records again among the records refused, which the release carries.
    let goals = format!("{} [trace] {} G 03", capture::stamped(lines[b - 1]).unwrap().stamp, Record::read(text_of(lines[b - 1])).unwrap().ms);
    lines.insert(b, &goals);
    let (b, c) = (b + 1, c + 1);
    let live = replay(&lines.join("\n"));
    let released = Record::read(text_of(lines[b - 1])).unwrap().ms + 1;
    let push = |ring: &mut Ring<256>, l: &str| {
        if let Some(t) = Record::read(text_of(l)) {
            ring.push(t.ms, t.kind, t.bytes());
        }
    };
    let mirrored: Vec<&str> = lines.iter().map(|&l| text_of(l)).collect();
    let typed = |dump: Vec<String>, at: usize, closing: String| {
        let stamp = capture::stamped(lines[at]).unwrap().stamp;
        let mut out: Vec<String> = dump.iter().filter(|l| !mirrored.contains(&l.trim_end_matches(" dump"))).map(|l| format!("{stamp} {l}")).collect();
        out.push(format!("{stamp} {closing}"));
        out.join("\n")
    };
    let at = |next: u64| end_line(DumpEnd { next, at_ms: released, ..DumpEnd::default() });
    // The ring's first dump and its release; where the gap went; the ring and the capture to then.
    let first = |early: Option<&str>, dropped: Option<&str>| {
        let mut ring = Ring::<256>::NEW;
        lines[..a].iter().chain(&early).for_each(|l| push(&mut ring, l));
        ring.hold();
        let dump = dumped(&ring, 0);
        let mut read = Dump::new(&ring, 0);
        while read.next(&ring).is_some() {}
        let next = ring.end();
        lines[a..b].iter().for_each(|l| push(&mut ring, l));
        let gap = ring.end();
        let end = read.end(&mut ring, released, 0);
        let refused = end.refused;
        assert!(refused > 0);
        if let Some(l) = dropped {
            push(&mut ring, l);
        }
        let closing = end_line(end);
        let capture = [lines[..a].join("\n"), typed(dump.clone(), a, closing.clone()), lines[a..b].join("\n")].join("\n");
        (ring, next, gap, capture, [dump, vec![closing]].concat(), refused)
    };
    let (mut ring, next, gap, before, alone, refused) = first(None, None);
    let at_once = [before.clone(), typed(dumped(&ring, next), b, at(ring.end())), lines[b..].join("\n")].join("\n");
    lines[b..c].iter().for_each(|l| push(&mut ring, l));
    let later = |ring: &Ring<256>, since: u64, before: &str| [before.to_string(), lines[b..c].join("\n"), typed(dumped(ring, since), c, at(ring.end())), lines[c..].join("\n")].join("\n");
    // Read again by a third dump.
    let again = later(&ring, next, &before).replacen(&lines[c..].join("\n"), &[typed(dumped(&ring, next), c, at(ring.end())), lines[c..].join("\n")].join("\n"), 1);
    for capture in [at_once, later(&ring, next, &before), later(&ring, gap + 16, &before), again] {
        let report = replay(&capture);
        assert_eq!((report.found, report.mirror_dropped, report.not_kept), (live.found.clone(), 0, 0));
    }
    let dropped = format!("[trace] {released} G 02");
    let (mut ring, next, _, before, _, _) = first(None, Some(&dropped));
    lines[b..c].iter().for_each(|l| push(&mut ring, l));
    assert_eq!(replay(&later(&ring, next, &before)).mirror_dropped, 1);
    // A view the mirror dropped before the hold, read by both dumps, at the time a dump that
    // refused nothing ended.
    let ms = Record::read(text_of(lines[a - 1])).unwrap().ms;
    let early = format!("[trace] {ms} v 00");
    let (mut early_ring, early_next, _, early_before, ..) = first(Some(&early), None);
    lines[b..c].iter().for_each(|l| push(&mut early_ring, l));
    let early_before = format!("{early_before}\n{}", end_line(DumpEnd { next: early_next, at_ms: ms, ..DumpEnd::default() }));
    assert_eq!(replay(&later(&early_ring, 0, &early_before)).mirror_dropped, 2);
    // Without a live mirror, the gap is the core's.
    let alone = [alone, dumped(&ring, next), vec![at(ring.end())]].concat();
    assert_eq!(replay(&alone.join("\n")).not_kept, refused);
    // A second refusing dump, then a third reading both releases.
    let (mut ring, next, _, before, _, _) = first(None, None);
    ring.hold();
    let read = Dump::new(&ring, ring.end());
    push(&mut ring, lines[b]);
    push(&mut ring, &goals);
    let second = released + 1;
    let closing = end_line(DumpEnd { next, ..read.end(&mut ring, second, 0) });
    lines[b + 1..c].iter().for_each(|l| push(&mut ring, l));
    let third = later(&ring, next, &format!("{before}\n{closing}"));
    let report = replay(&third);
    assert_eq!((report.found, report.mirror_dropped, report.not_kept), (live.found.clone(), 0, 0));
    // A dump whose oldest record is the gap: its checkpoint, at the gap's time, holds goals from
    // before it, the one the mirror dropped.
    let early = format!("[trace] {} G 01", Record::read(text_of(lines[a - 1])).unwrap().ms);
    let (mut ring, _, _, before, ..) = first(Some(&early), None);
    let mut end = b;
    while !dumped(&ring, 0).iter().find(|l| !l.ends_with(" checkpoint")).is_some_and(|l| l.contains(" x ")) {
        push(&mut ring, lines[end]);
        end += 1;
    }
    let capture = [before, lines[b..end].join("\n"), typed(dumped(&ring, 0), end, at(ring.end())), lines[end..].join("\n")].join("\n");
    assert_eq!(replay(&capture).mirror_dropped, 1);
    // A later boot's goals the mirror dropped, at the earlier boot's release time.
    let (_, _, _, before, ..) = first(None, None);
    let mut ring = Ring::NEW;
    let goals = format!("[trace] {released} G 02");
    let end = (0..lines.len()).find(|&i| Record::read(text_of(lines[i])).is_some_and(|t| t.ms > released)).unwrap();
    lines[..end].iter().chain([&goals.as_str()]).chain(&lines[end..c]).for_each(|l| push(&mut ring, l));
    let boot = [before, lines[b..].join("\n"), lines[..c].join("\n"), typed(dumped(&ring, 0), c, at(ring.end())), lines[c..].join("\n")].join("\n");
    assert_eq!(replay(&boot).mirror_dropped, 1);
}

/// A phone that connects while a dump holds a wrapped ring: the records refused are lost, and the
/// next dump's view and phone link after the gap, and after the selftest it carries, catch the
/// core up to the link.
#[test]
fn a_link_up_lost_to_a_held_ring_is_caught_up_after_the_gap() {
    let mut gaps = 0;
    for (name, text) in fixtures() {
        let watch = replay(&text);
        if watch.resets > 0 {
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        let mut kept = watch.kept.clone();
        kept.sort_by_key(|k| Record::read(k).unwrap().ms);
        // Each record with the line it came from, the watch's own beside the capture's.
        let mut records: Vec<(usize, String)> = Vec::new();
        let mut kept = kept.iter().peekable();
        for (i, &line) in lines.iter().enumerate() {
            let Some(t) = Record::read(text_of(line)) else { continue };
            while let Some(k) = kept.next_if(|k| Record::read(k).unwrap().ms < t.ms || k.contains(" G ") && Record::read(k).unwrap().ms == t.ms) {
                records.push((i, k.clone()));
            }
            records.push((i, text_of(line).to_string()));
        }
        let push = |ring: &mut Ring<2048>, l: &str| {
            let t = Record::read(l).unwrap();
            ring.push(t.ms, t.kind, t.bytes());
        };
        for up in (1..records.len()).filter(|&j| records[j].1.contains(" e 043E1301")) {
            let resume = (up + 4).min(records.len() - 1);
            let mut ring = Ring::<2048>::NEW;
            records[..up - 1].iter().for_each(|(_, r)| push(&mut ring, r));
            let first = dumped(&ring, 0);
            let next = ring.end();
            ring.hold();
            records[up - 1..resume].iter().for_each(|(_, r)| push(&mut ring, r));
            let ms = Record::read(&records[resume - 1].1).unwrap().ms;
            // A selftest's end refused too, carried past the gap before the view.
            push(&mut ring, &format!("[trace] {ms} t 00"));
            if ring.release(ms) == 0 {
                continue;
            }
            gaps += 1;
            let stamp = capture::stamped(lines[records[up - 1].0]).unwrap().stamp;
            let dumps: Vec<String> = first.into_iter().chain(dumped(&ring, next)).map(|l| format!("{stamp} {l}")).collect();
            let r = replay(&format!("{}\n{}", dumps.join("\n"), lines[records[resume].0..].join("\n")));
            // Before the gap, the console's answers and hang-ups these captures hold as lines only.
            let held = Record::read(&records[up - 1].1).unwrap().ms;
            let after: Vec<_> = r.found.iter().filter(|d| d.at >= held).collect();
            assert!(after.is_empty(), "{name}, link up at {}: {after:?}", records[up].1);
        }
    }
    assert!(gaps > 0);
}

/// A dump wrapped past the bonds asks for the whitelist where the whole capture does after its
/// cut, with a phone linked across the cut or not: the core's record of its pairing says the list
/// was made, which the view a dump is caught up to cannot.
#[test]
fn a_wrapped_dump_makes_the_whitelist_where_the_capture_does() {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/bluez-cable.log")).unwrap();
    let text = text.replacen("5.207 [trace] 662405 c ", "5.206 [trace] 662380 B 01\n5.207 [trace] 662405 c ", 1);
    let live = replay(&text);
    let lists = |r: &wrist_ble_sim::replay::Report, after: u64| -> Vec<u64> { r.core_ops.iter().filter(|&&(at, op)| at > after && op.kind() == wrist_ble::OpKind::Bonds).map(|&(at, _)| at).collect() };
    assert_ne!(lists(&live, 0), [0u64; 0]);
    let lines: Vec<&str> = text.lines().collect();
    let mut linked = false;
    for cut in (0..lines.len()).filter(|&i| Record::read(text_of(lines[i])).is_some()) {
        let dump = wrapped(&lines[..=cut], &live.kept);
        if !dump.iter().any(|l| l.ends_with(" B 01 checkpoint")) {
            continue;
        }
        linked |= dump.iter().any(|l| l.contains(" P 0") && l.ends_with(" checkpoint"));
        let after = Record::read(text_of(lines[cut])).unwrap().ms;
        let r = replay(&format!("{}\n{}", dump.join("\n"), lines[cut + 1..].join("\n")));
        assert_eq!(lists(&r, after), lists(&live, after), "cut at {}", lines[cut]);
    }
    assert!(linked);
}

/// Corrupt bytes in the records of a wrapped ring's dump do not panic the replay, in a first boot or
/// a later one.
#[test]
fn a_corrupt_dump_is_still_replayed() {
    let mut tried = std::collections::BTreeMap::new();
    for (name, text) in fixtures() {
        let lines: Vec<&str> = text.lines().collect();
        let watch = replay(&text);
        let traced: Vec<usize> = (0..lines.len()).filter(|&i| Record::read(text_of(lines[i])).is_some()).collect();
        for part in [6, 9] {
            let dump: Vec<String> = wrapped(&lines[..=traced[traced.len() * part / 12]], &watch.kept).iter().map(|l| text_of(l).to_string()).collect();
            let later = dump.iter().filter_map(|l| Record::read(l)).map(|t| t.ms).max().unwrap() + 60_000;
            for (i, line) in dump.iter().enumerate() {
                let Some(t) = Record::read(line) else { continue };
                let packet = t.bytes();
                // A few of each kind, to keep the test short.
                let tried: &mut u32 = tried.entry((t.kind, t.mark() == Mark::Checkpoint)).or_default();
                if packet.is_empty() || *tried == 3 {
                    continue;
                }
                *tried += 1;
                for (at, run, value) in (0..packet.len()).flat_map(|at| [(at, 1, 0), (at, 1, 0xFF), (at, 8, 0xFF)]) {
                    let mut bytes = packet.to_vec();
                    bytes.iter_mut().skip(at).take(run).for_each(|b| *b = value);
                    let mut corrupt = dump.clone();
                    corrupt[i].clear();
                    t.with_bytes(&bytes).write(&mut corrupt[i]).unwrap();
                    for boot in ["", "[trace] 9999999999 G 03\n"] {
                        let capture = format!("{boot}{}\n[trace] {later} g 01", corrupt.join("\n"));
                        assert!(std::panic::catch_unwind(|| replay(&capture)).is_ok(), "{name}: {}", corrupt[i]);
                    }
                }
            }
        }
    }
    assert!(b"PCwvGB".iter().all(|&k| tried.get(&(k, true)).is_some_and(|&n| n > 0)), "{tried:?}");
}

/// A phone's link that came up after the record of it was taken is no record of a link.
#[test]
fn a_link_newer_than_its_record_is_not_read() {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/bluez-cable.log")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let kept = replay(&text).kept;
    let is_link = |l: &String| l.contains(" P 0") && l.ends_with(" checkpoint");
    let dump = (0..lines.len()).filter(|&i| Record::read(text_of(lines[i])).is_some()).map(|cut| wrapped(&lines[..=cut], &kept)).find(|d| d.iter().any(is_link)).unwrap();
    let i = dump.iter().position(is_link).unwrap();
    let link = Record::read(text_of(&dump[i])).unwrap();
    for (since, unreadable) in [(link.ms, 0), (link.ms + 1, 1)] {
        let mut bytes = link.bytes().to_vec();
        bytes[wrist_ble::policy::phone::PHONE_SINCE].copy_from_slice(&since.to_le_bytes());
        let mut dump = dump.clone();
        dump[i].clear();
        link.with_bytes(&bytes).write(&mut dump[i]).unwrap();
        assert_eq!(replay(&dump.join("\n")).unreadable_records, unreadable, "{since}");
    }
}

/// `bluez-cable.log` with a bond kept, which the driver read once its chip was up, and the core's
/// own records of it.
fn bonded() -> (String, Vec<String>) {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces/bluez-cable.log")).unwrap();
    let text = text.replacen("5.207 [trace] 662405 c ", "5.206 [trace] 662380 B 01\n5.207 [trace] 662405 c ", 1);
    let kept = replay(&text).kept;
    (text, kept)
}

/// The operations by which `r`'s core decided who may connect, from `at` on.
fn admitting(r: &wrist_ble_sim::replay::Report, at: u64) -> Vec<(u64, wrist_ble::Op)> {
    r.core_ops.iter().filter(|&&(t, op)| t >= at && matches!(op.kind(), wrist_ble::OpKind::Bonds | wrist_ble::OpKind::Advertise)).copied().collect()
}

/// A dump whose ring wrapped before a bring-up it holds whole asks for the advertising and the
/// whitelist where the bring-up did, and not again for the view from before it.
#[test]
fn a_dump_that_holds_a_bring_up_does_not_redo_it() {
    let (text, kept) = bonded();
    let live = replay(&text);
    let lines: Vec<&str> = text.lines().collect();
    let mut held = 0;
    for cut in (0..lines.len()).filter(|&i| Record::read(text_of(lines[i])).is_some()) {
        for dump in [wrapped_in::<256>(&lines[..=cut], &kept), wrapped_in::<512>(&lines[..=cut], &kept)] {
            let Some(reset) = dump.iter().filter_map(|l| Record::read(text_of(l))).find(|t| t.kind == b'r') else { continue };
            if reset.mark() == Mark::Checkpoint || !dump.iter().any(|l| l.contains(" v ") && l.ends_with(" checkpoint")) {
                continue;
            }
            held += 1;
            let r = replay(&format!("{}\n{}", dump.join("\n"), lines[cut + 1..].join("\n")));
            assert_eq!(admitting(&r, reset.ms), admitting(&live, reset.ms), "cut at {}", lines[cut]);
        }
    }
    assert!(held > 0);
}

/// Of what a checkpoint says stood before a bring-up, the wearer's window lasts through it, and the
/// whitelist, which the chip forgot, is made again.
#[test]
fn a_checkpoint_before_a_bring_up_keeps_its_window_alone() {
    use wrist_ble::{Admits, Op, OpKind};
    let (text, _) = bonded();
    let until = 660_000_u64 + 180_000;
    let window = until.to_le_bytes().iter().fold(String::from("01"), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    });
    for oldest in ["[trace] 660256 r\n", "[trace] 662376 b "] {
        let (ms, rest) = (Record::read(oldest).unwrap().ms, &text[text.find(oldest).unwrap()..]);
        let first = |w: &str| {
            let checkpoint = ["G 03", "v 00", "B 01", w].map(|r| format!("[trace] {ms} {r} checkpoint")).join("\n");
            admitting(&replay(&format!("{checkpoint}\n{rest}")), 0)[0].1
        };
        assert_eq!(first("w 01").kind(), OpKind::Bonds, "{oldest}");
        let anyone = first(&format!("w {window}"));
        assert!(matches!(anyone, Op::Advertise(Some(a)) if a.admits == Some(Admits::Anyone)), "{oldest}: {anyone:?}");
    }
}

/// Bonds read while a dump held a full ring, and the whitelist the watch then made there, are
/// carried past the gap together: the replay's core does not make the list again, whether the
/// view went with them or not; it does where the watch had yet to.
#[test]
fn bonds_carried_past_a_gap_with_their_whitelist_do_not_remake_it() {
    let (text, kept) = bonded();
    // At rest, advertising to bonded centrals.
    let quiet = 700_000;
    let lines: Vec<&str> = text.lines().filter(|l| Record::read(text_of(l)).is_some_and(|t| t.ms < quiet)).collect();
    let mut all: Vec<String> = lines.iter().map(|l| text_of(l).to_string()).chain(kept.into_iter().filter(|k| Record::read(k).unwrap().ms < quiet)).collect();
    all.sort_by_key(|l| Record::read(l).unwrap().ms);
    let push = |ring: &mut Ring<4096>, l: &str| {
        let t = Record::read(l).unwrap();
        ring.push(t.ms, t.kind, t.bytes());
    };
    let carried: [&[&[u8]]; 3] = [&[&[], &[1]], &[&[]], &[]];
    for (view, whitelist) in carried.into_iter().flat_map(|w| [(false, w), (true, w)]) {
        let made = whitelist.contains(&&[1][..]);
        let mut ring = Ring::<4096>::NEW;
        for l in &all {
            push(&mut ring, l);
        }
        while ring.end() < 4096 {
            ring.push(quiet, b'e', &[4, 0x0E, 4, 1, 0, 0, 0]);
        }
        let first = dumped(&ring, 0);
        let next = ring.end();
        ring.hold();
        ring.push(700_100, b'B', &[2]);
        if view {
            ring.push(700_150, b'v', &[0]);
            ring.push(700_200, b'v', &[1]);
        }
        for w in whitelist {
            ring.push(700_200, b'w', w);
        }
        assert!(ring.release(700_300) > 0);
        ring.push(701_000, b'e', &[4, 0x0E, 4, 1, 0, 0, 0]);
        let second = dumped(&ring, next);
        assert!(second.iter().any(|l| l.contains(" B 02")), "{second:?}");
        assert_eq!(second.iter().any(|l| l.contains(" v ")), view);
        let r = replay(&[first, second].concat().join("\n"));
        let lists = admitting(&r, 700_000).iter().filter(|&&(_, op)| op == wrist_ble::Op::Bonds(wrist_ble::BondOp::Admit)).count();
        // One made in catching up to the view is not compared.
        assert_eq!((lists, r.found.is_empty()), (usize::from(!made && !view), made || view), "view {view}, whitelist {whitelist:?}: {:?} {:?}", admitting(&r, 700_000), r.found);
    }
}

type Lines = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

struct Keeps(Lines);

fn keep(lines: &Lines, at: u64, kind: u8, bytes: &[u8]) {
    let mut line = String::new();
    Record::new(at, kind, bytes, KEPT).write(&mut line).unwrap();
    lines.borrow_mut().push(line);
}

impl wrist_bluenrg2::shadow::Observer for Keeps {
    fn kept(&mut self, at: wrist_ble::Instant, kind: u8, bytes: &[u8]) {
        keep(&self.0, at.0, kind, bytes);
    }
}

/// Answered with a Command Status, as they end with an event: connect, update a link, discover a
/// service, characteristics and descriptors, and write a descriptor.
const ANSWERED_BY_STATUS: [u16; 6] = [0xFC9C, 0xFC9E, 0xFD13, 0xFD15, 0xFD17, 0xFD21];

/// A watch whose core drives a chip that takes every command at once, and what its recorder writes.
struct Watch {
    shadow: wrist_bluenrg2::shadow::Shadow<Keeps>,
    lines: Lines,
    bonds: wrist_bluenrg2::bonds::Listing,
    ids: u16,
    translator: wrist_bluenrg2::events::Translator,
}

impl Watch {
    /// Up from 1 s with two bonds read, a second phone taken `beside` the first.
    fn up(beside: bool) -> Self {
        Self::wanting(Goals { radio_on: true, phone: PhoneGoal { beside, ..Goals::OFF.phone }, ..Goals::OFF })
    }

    /// Up from 1 s with two bonds read.
    fn wanting(goals: Goals) -> Self {
        use wrist_bluenrg2::shadow::{Mode, Shadow};
        let lines = Lines::default();
        let mut shadow = Shadow::new(wrist_bluenrg2::INFO, Goals::OFF, Keeps(lines.clone()));
        assert!(shadow.set_mode(Mode::Drive));
        let bonds = wrist_bluenrg2::bonds::Listing::new(&[2, 0, 7, 9, 9, 9, 9, 0x40, 0, 8, 9, 9, 9, 9, 0x40]);
        let mut w = Self { shadow, lines, bonds, ids: 0, translator: wrist_bluenrg2::events::Translator::new(wrist_bluenrg2::INFO) };
        let at = wrist_ble::Instant(1_000);
        w.shadow.set_goals(at, goals);
        assert!(w.shadow.chip_action().is_some());
        keep(&w.lines, 1_000, b'r', &[]);
        w.shadow.resetting();
        keep(&w.lines, 1_000, b'm', &[1]);
        let boot = [0x04, 0xFF, 0x03, 0x01, 0x00, 0x01];
        keep(&w.lines, 1_100, b'b', &boot);
        w.shadow.boot(wrist_ble::Instant(1_100), &boot);
        keep(&w.lines, 1_100, b'B', &[2]);
        w.shadow.bonds(wrist_ble::Instant(1_100), 2);
        w.drive(1_100);
        w
    }

    fn event(&mut self, at: u64, packet: &[u8]) {
        keep(&self.lines, at, b'e', packet);
        let _ = self.translator.event(packet);
        self.shadow.event(wrist_ble::Instant(at), packet);
    }

    fn command(&mut self, at: u64, c: &wrist_bluenrg2::commands::Command) {
        let mut packet = [0; bluenrg2::MAX_COMMAND];
        let n = bluenrg2::command(c.opcode, &[c.params()], &mut packet).unwrap();
        keep(&self.lines, at, b'c', &packet[..n]);
        self.shadow.command(wrist_ble::Instant(at), c.opcode, c.params());
        let [lo, hi] = c.opcode.to_le_bytes();
        let answer = if ANSWERED_BY_STATUS.contains(&c.opcode) { [0x04, 0x0F, 0x04, 0x00, 0x01, lo, hi] } else { [0x04, 0x0E, 0x04, 0x01, lo, hi, 0x00] };
        self.event(at, &answer);
    }

    fn drive(&mut self, at: u64) {
        use wrist_ble::{BondOp, Op, OpId, OpKind, Outcome, RadioEvent};
        use wrist_bluenrg2::commands::{command_for, data_on_air, resolving, Name};
        const NAME: Name = Name::new(b"UNA").unwrap();
        while let Some(op) = self.shadow.issue() {
            if op == Op::Bonds(BondOp::Resolve) {
                let bonds = self.bonds;
                resolving(&bonds).for_each(|(_, c)| self.command(at, &c));
            } else {
                self.command(at, &command_for(&op, NAME, &self.translator).unwrap());
            }
            self.ids += 1;
            let id = OpId(self.ids);
            self.shadow.submitted(wrist_ble::Instant(at), Ok(id));
            if !op.kind().ends_with_event() && !matches!(op.kind(), OpKind::Discover | OpKind::Subscribe) {
                self.shadow.reported(wrist_ble::Instant(at), RadioEvent::Done(id, Ok(Outcome::Done)));
            }
            if matches!(op, Op::Advertise(Some(a)) if a.filters()) {
                self.command(at, &data_on_air(NAME));
            }
        }
    }

    /// Runs to `ms`, the strap, if one is linked, sending readings.
    fn worn_to(&mut self, ms: u64) {
        let live = self.shadow.state().peers[0].is_some_and(|p| p.machine.link().is_some());
        let mut at = self.shadow.now().0;
        while live && at + 10_000 < ms {
            at += 10_000;
            self.run_to(at);
            self.event(at, &[0x04, 0xFF, 0x09, 0x0F, 0x0C, 0x01, 0x08, 0x10, 0x00, 0x02, 0x00, 0x42]);
            self.drive(at);
        }
        self.run_to(ms);
    }

    fn run_to(&mut self, ms: u64) {
        while let Some(at) = self.shadow.next().filter(|t| t.0 <= ms) {
            self.shadow.advance(at);
            self.drive(at.0);
        }
    }

    /// The strap wanted links from `ms`, is set up as an H10 was, and is re-timed.
    fn strap_live(&mut self, ms: u64) {
        use wrist_ble::{AttRef, CharRef, OpId, Outcome, RadioEvent, ServiceRef};
        let found = |cccd| Some(Outcome::Characteristic(Some(CharRef { value: AttRef(0x10), cccd })));
        let setup = [
            ("043E1301000108000005090909094028000000900100", None),
            ("04FF09050C0108010E001300", None),
            ("04FF08110C01080614000A", Some(Outcome::Service(Some(ServiceRef { start: AttRef(0x0E), end: AttRef(0x13) })))),
            ("04FF14060C0108070E0F00101000372A1200021300382A", None),
            ("04FF08110C01080813000A", found(None)),
            ("04FF12040C0108010C11000229120003281300382A", None),
            ("04FF05100C010800", found(Some(AttRef(0x11)))),
            ("04FF05100C010800", Some(Outcome::Done)),
            ("043E0A03000108900100005802", None),
        ];
        for ((packet, ends), at) in setup.into_iter().zip(ms..) {
            let bytes: Vec<u8> = (0..packet.len()).step_by(2).map(|i| u8::from_str_radix(&packet[i..i + 2], 16).unwrap()).collect();
            self.run_to(at);
            self.event(at, &bytes);
            if let Some(outcome) = ends {
                self.shadow.reported(wrist_ble::Instant(at), RadioEvent::Done(OpId(self.ids), Ok(outcome)));
            }
            self.drive(at);
        }
        let stage = self.shadow.state().peers[0].unwrap().machine.stage;
        assert!(matches!(stage, wrist_ble::policy::peripheral::Stage::Live { .. }), "{stage:?}");
    }

    /// Phone `n` links from `ms`, on a private address if `private`, encrypts, and leaves 20 s on.
    fn visit(&mut self, ms: u64, link: u8, n: u8, private: bool) {
        self.run_to(ms);
        let (kind, top) = if private { (1, 0x59) } else { (0, 0x40) };
        self.event(ms, &[0x04, 0x3E, 0x13, 0x01, 0x00, link, 0x08, 0x01, kind, n, 9, 9, 9, 9, top, 0x64, 0x00, 0x04, 0x00, 0x58, 0x02, 0x01]);
        self.drive(ms);
        self.run_to(ms + 200);
        self.event(ms + 200, &[0x04, 0x08, 0x04, 0x00, link, 0x08, 0x01]);
        self.drive(ms + 200);
        self.worn_to(ms + 20_000);
        self.event(ms + 20_000, &[0x04, 0x05, 0x04, 0x00, link, 0x08, 0x13]);
        self.drive(ms + 20_000);
    }
}

/// A watch that advertises in turns replays as it went, whole and from a ring that wrapped at any
/// record, a phone whose address the dump lacks linked there or not.
#[test]
fn a_dump_of_advertising_in_turns_replays_as_the_watch_did() {
    for beside in [false, true] {
        let mut w = Watch::up(beside);
        assert!(!w.shadow.takes_turns(wrist_ble::Instant(5_000)));
        w.visit(5_000, 1, 7, false);
        assert!(w.shadow.takes_turns(wrist_ble::Instant(25_000)));
        w.visit(61_000, 2, 8, false);
        w.visit(120_000, 3, 9, true);
        w.visit(170_000, 4, 7, false);
        w.run_to(230_000);
        let lines = w.lines.borrow().clone();
        assert!(lines.iter().filter(|l| l.contains(" c 0184FC")).count() > 5);
        let whole = replay(&lines.join("\n"));
        assert_eq!(whole.disagreements(), [""; 0], "{}", whole.render(true));
        let directed = |op: &wrist_ble::Op| matches!(op, wrist_ble::Op::Advertise(Some(a)) if matches!(a.admits, Some(wrist_ble::Admits::One(_))));
        assert_eq!(whole.core_ops.iter().filter(|(_, op)| directed(op)).count(), lines.iter().filter(|l| l.contains(" c 0184FC")).count());
        let mut linked = 0;
        for cut in 0..lines.len() {
            let mut ring = Ring::<256>::NEW;
            for l in &lines[..=cut] {
                let t = Record::read(l).unwrap();
                ring.push(t.ms, t.kind, t.bytes());
            }
            let dump = dumped(&ring, 0);
            if !dump.iter().any(|l| l.contains(" v ") && l.ends_with(" checkpoint")) {
                continue;
            }
            linked += u32::from(dump.iter().any(|l| l.contains(" P 0") && l.ends_with(" checkpoint")));
            let r = replay(&[&dump[..], &lines[cut + 1..]].concat().join("\n"));
            assert_eq!(r.disagreements(), [""; 0], "beside {beside}, cut at {}\n{}", lines[cut], r.render(true));
            let after = Record::read(&lines[cut]).unwrap().ms;
            assert_eq!(admitting(&r, after + 1), admitting(&whole, after + 1), "beside {beside}, cut at {}", lines[cut]);
        }
        assert!(linked > 0);
    }
}

/// Firmware from before advertising took turns replays as it went: its phone leaves, bonded and at
/// its identity address, and is not waited for.
#[test]
fn a_dump_from_before_the_turns_takes_none() {
    let (text, _) = bonded();
    let text = text.replacen("662380 B 01\n", "662380 B 01\n5.206 [trace] 662390 w 01\n", 1);
    let known = text.replace("0108010000000000000018", "0108010007090909094018");
    assert_ne!(known, text);
    let (was, now) = (replay(&text), replay(&known));
    assert_eq!((now.disagreements(), admitting(&now, 0)), (was.disagreements(), admitting(&was, 0)));
}

fn beside_a_strap() -> Watch {
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([5, 9, 9, 9, 9, 0x40]) };
    Watch::wanting(Goals { radio_on: true, peripherals: [Some(Want { profile: &HEART_RATE, peer, priority: 0 }), None, None], ..Goals::OFF })
}

fn directions(lines: &[String]) -> usize {
    lines.iter().filter(|l| l.contains(" c 0184FC")).count()
}

/// The dump of a ring that wrapped at `lines[cut]`, then the lines after it; `None` if any of the
/// strap's setup or its search is left in it, which a replay does not follow.
fn wrapped_past_setup(lines: &[String], cut: usize) -> Option<Vec<String>> {
    let mut ring = Ring::<512>::NEW;
    for l in &lines[..=cut] {
        let t = Record::read(l).unwrap();
        ring.push(t.ms, t.kind, t.bytes());
    }
    let dump = [dumped(&ring, 0), lines[cut + 1..].to_vec()].concat();
    let past = dump[0].ends_with(" checkpoint") && !dump.iter().any(|l| l.contains(" c 0113FD") || l.contains(" c 019EFC") || l.contains(" C 00") && !l.ends_with(" checkpoint"));
    past.then_some(dump)
}

/// Wherever a ring wraps past the strap's setup, its dump replays as the watch went.
fn replays_wherever_it_wraps(lines: &[String]) {
    let mut replayed = 0;
    for cut in 0..lines.len() {
        let Some(dump) = wrapped_past_setup(lines, cut) else { continue };
        let r = replay(&dump.join("\n"));
        assert_eq!(r.disagreements(), [""; 0], "cut at {}\n{}", lines[cut], r.render(true));
        replayed = replayed.max(directions(&dump));
    }
    assert!(replayed > 2);
}

#[test]
fn a_dump_of_turns_beside_a_strap_replays_as_the_watch_did() {
    let mut w = beside_a_strap();
    w.strap_live(3_000);
    w.worn_to(60_000);
    w.visit(65_000, 2, 7, false);
    w.worn_to(132_000);
    assert!(w.shadow.takes_turns(wrist_ble::Instant(132_000)));
    let taken = directions(&w.lines.borrow());
    w.event(132_000, &[0x04, 0x05, 0x04, 0x00, 0x01, 0x08, 0x08]);
    w.drive(132_000);
    w.run_to(140_000);
    let lines = w.lines.borrow().clone();
    assert_eq!((taken, directions(&lines)), (4, 4), "none while it is sought");
    replays_wherever_it_wraps(&lines);
}

/// A strap never found, sought until the search stops.
#[test]
fn a_dump_of_turns_with_the_search_stopped_replays_as_the_watch_did() {
    use wrist_ble::policy::peripheral::{Stage, StopReason};
    let mut w = beside_a_strap();
    w.run_to(400_000);
    assert_eq!(w.shadow.state().peers[0].unwrap().machine.stage, Stage::Stopped(StopReason::NotFound));
    w.visit(400_000, 2, 7, false);
    w.run_to(470_000);
    let lines = w.lines.borrow().clone();
    let stopped = lines.iter().rposition(|l| l.contains(" C 0")).unwrap();
    assert_eq!(directions(&lines[stopped..]), 4);
    replays_wherever_it_wraps(&lines);
}
