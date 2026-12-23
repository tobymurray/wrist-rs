//! The flight recorder's codecs: every kind of record has one, the replay reads each record as its
//! encoder wrote it, and a dump's last line reads back as the watch writes it.

use std::fmt::Write as _;
use std::path::Path;

use proptest::prelude::*;
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, ScanGoal, Want, MAX_PERIPHERALS};
use wrist_ble::policy::profile::{CONCEPT2, HEART_RATE};
use wrist_ble::{
    AddrKind, BdAddr, ConnHandle, Instant, LeConnRole, LinkStatus, Millis, PeerAddr, ScanDuty,
    SixDigits, Snapshot, MAX_LINKS,
};
use wrist_ble_sim::capture;
use wrist_ble_sim::replay::replay;
use wrist_bluenrg2::shadow::record::{self, Codec, DumpEnd, Mark, MirrorDropped, Next, Record, Ring, GOALS_MAX, KEPT, LINE_MAX, RECORDS};
use wrist_bluenrg2::shadow::trace;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces").join(name),
    )
    .unwrap()
}

/// A record of `kind` from the fixtures, for the chip's packets, which no codec of ours writes.
fn captured(kind: u8) -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces");
    let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    names
        .iter()
        .flat_map(|p| {
            std::fs::read_to_string(p).unwrap().lines().map(str::to_string).collect::<Vec<_>>()
        })
        .find_map(|l| {
            let text = capture::stamped(&l).map_or(l.as_str(), |s| s.text).trim().to_string();
            record::Record::read(&text)
                .filter(|t| t.kind == kind && !t.cut() && !t.bytes().is_empty())
                .map(|t| t.bytes().to_vec())
        })
        .unwrap_or_else(|| panic!("no {} record in the fixtures", char::from(kind)))
}

/// A record its codec writes, for each codec: what the watch's recorder writes for that kind.
fn written(kind: u8, codec: Codec) -> Vec<u8> {
    let link = ConnHandle::new(0x0801);
    let digits = SixDigits::from_low_digits(913_004);
    match codec {
        Codec::Chip => captured(kind),
        Codec::Empty | Codec::Core => Vec::new(),
        Codec::Flag => record::encode_flag(false).to_vec(),
        Codec::Timing => record::encode_timing(Power::Battery, false).to_vec(),
        Codec::Interval => record::encode_interval(6, 12).to_vec(),
        Codec::Answer => record::encode_answer(digits, true).to_vec(),
        Codec::Passkey => record::encode_passkey(link, digits).to_vec(),
        Codec::Link => record::encode_link(link).to_vec(),
        Codec::Bonds => record::encode_bonds(Some(1), &mut [0]).to_vec(),
        Codec::Slot => record::encode_slot(0).to_vec(),
        Codec::Gap => record::encode_gap(1).to_vec(),
        Codec::Goals => {
            let mut out = [0; GOALS_MAX];
            let n = record::encode_goals(&Goals { radio_on: true, ..Goals::OFF }, &mut out);
            out[..n].to_vec()
        }
        Codec::Snapshot => {
            let mut out = [0; trace::SNAPSHOT_MAX];
            let n = trace::encode(
                &Snapshot {
                    at: Instant(0),
                    links: [None; MAX_LINKS],
                    advertising: true,
                    scanning: false,
                    initiating: false,
                    anchor: None,
                },
                &mut out,
            );
            out[..n].to_vec()
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    })
}

/// `bluez-cable.log` with more records before its end.
fn with_records(records: &[(u8, &[u8])]) -> String {
    let mut lines = String::new();
    for &(kind, bytes) in records {
        let _ = write!(lines, "\n11.900 [trace] 669100 {}", char::from(kind));
        if !bytes.is_empty() {
            let _ = write!(lines, " {}", hex(bytes));
        }
    }
    fixture("bluez-cable.log").replacen("\n17.234 == ", &format!("{lines}\n17.234 == "), 1)
}

/// A record of `kind`, where the replay reads it: a view only after a gap, which it stands for.
fn read_as(kind: u8, bytes: &[u8]) -> String {
    let gap = record::encode_gap(1);
    if kind == record::VIEW {
        with_records(&[(record::GAP, &gap), (kind, bytes)])
    } else {
        with_records(&[(kind, bytes)])
    }
}

/// Every kind the recorder keeps has a codec, or is the chip's own packet, and the replay reads a
/// record of each through its codec: what the codec writes is read, and bytes it never writes are
/// not. The ring keeps no kind without a codec, and the replay reads none.
#[test]
fn every_kind_of_record_has_a_codec_the_replay_reads() {
    let mut kinds: Vec<u8> = RECORDS.iter().map(|&(k, _)| k).collect();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(kinds.len(), RECORDS.len(), "a kind in the table twice");
    for (kind, codec) in RECORDS {
        assert_eq!(record::codec(kind), Some(codec));
        let r = replay(&read_as(kind, &written(kind, codec)));
        assert_eq!(r.unreadable_records, 0, "{} ({codec:?})", char::from(kind));
        if !matches!(codec, Codec::Chip | Codec::Core) {
            let r = replay(&read_as(kind, &[0xFF; 3]));
            assert_eq!(r.unreadable_records, 1, "{} ({codec:?}) read bytes it never writes", char::from(kind));
        }
    }
    for kind in (0..=u8::MAX).filter(|&k| !RECORDS.iter().any(|&(r, _)| r == k) && k.is_ascii_alphabetic()) {
        assert_eq!(record::codec(kind), None);
        let mut ring = Ring::<64>::NEW;
        ring.push(1, kind, &[]);
        assert_eq!(ring.next(0), Next::End, "{}", char::from(kind));
        assert_eq!(replay(&with_records(&[(kind, &[])])).unreadable_records, 1, "{}", char::from(kind));
    }
}

fn digits() -> impl Strategy<Value = SixDigits> {
    (0..1_000_000u32).prop_map(SixDigits::from_low_digits)
}

fn link() -> impl Strategy<Value = ConnHandle> {
    (0..=0x0EFFu16).prop_map(ConnHandle::new)
}

fn power() -> impl Strategy<Value = Power> {
    prop_oneof![Just(Power::Cable), Just(Power::Battery)]
}

fn want() -> impl Strategy<Value = Want> {
    (prop_oneof![Just(&HEART_RATE), Just(&CONCEPT2)], any::<u8>(), any::<[u8; 6]>(), any::<u8>())
        .prop_map(|(profile, kind, addr, priority)| Want {
            profile,
            peer: PeerAddr { kind: AddrKind::new(kind), addr: BdAddr::new(addr) },
            priority,
        })
}

fn goals() -> impl Strategy<Value = Goals> {
    let scan = (any::<u32>(), 4..=0x4000u16, 4..=0x4000u16)
        .prop_filter_map("a window past its interval", |(d, i, w)| {
            Some(ScanGoal { duration: Millis(d), duty: ScanDuty::new(i, w)? })
        });
    (
        any::<[bool; 4]>(),
        power(),
        power(),
        proptest::option::of(scan),
        proptest::array::uniform3(proptest::option::of(want())),
    )
        .prop_map(
            |([radio_on, discoverable, beside, workout], link, power, scan, peripherals)| Goals {
                radio_on,
                phone: PhoneGoal { discoverable, beside, link },
                peripherals,
                power,
                workout,
                scan,
            },
        )
}

/// A snapshot as one reads back: its links first, each peer's address unknown, no anchor.
fn snapshot() -> impl Strategy<Value = Snapshot> {
    let status = (link(), any::<bool>(), proptest::option::of(any::<bool>())).prop_map(
        |(link, peripheral, encrypted)| LinkStatus {
            link,
            role: if peripheral { LeConnRole::Peripheral } else { LeConnRole::Central },
            peer: PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) },
            encrypted,
        },
    );
    (proptest::collection::vec(status, 0..=MAX_LINKS), any::<[bool; 3]>(), any::<u64>()).prop_map(
        |(found, [advertising, scanning, initiating], at)| {
            let mut links = [None; MAX_LINKS];
            for (slot, l) in links.iter_mut().zip(found) {
                *slot = Some(l);
            }
            Snapshot { at: Instant(at), links, advertising, scanning, initiating, anchor: None }
        },
    )
}

fn dump_end() -> impl Strategy<Value = DumpEnd> {
    let edge64 = prop_oneof![Just(0), Just(1), Just(999), Just(1000), Just(u64::MAX), any::<u64>()];
    let edge32 = prop_oneof![Just(0), Just(1), Just(u32::MAX), any::<u32>()];
    (edge64.clone(), edge64.clone(), edge64, edge32.clone(), edge32).prop_map(
        |(next, at_ms, lost, refused, dropped)| DumpEnd { next, at_ms, lost, refused, dropped },
    )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, failure_persistence: None, ..ProptestConfig::default() })]

    /// Each codec reads what it writes.
    #[test]
    fn every_record_reads_back_as_it_was_written(
        on: bool, (power, transfer) in (power(), any::<bool>()), min: u16, max: u16, (value, yes) in (digits(), any::<bool>()),
        (link, key) in (link(), digits()), bonds: Option<u8>, slot in 0..MAX_PERIPHERALS, refused: u32, g in goals(), s in snapshot(),
    ) {
        prop_assert_eq!(record::decode_flag(&record::encode_flag(on)), Some(on));
        prop_assert_eq!(record::decode_timing(&record::encode_timing(power, transfer)), Some((power, transfer)));
        prop_assert_eq!(record::decode_interval(&record::encode_interval(min, max)), Some((min, max)));
        prop_assert_eq!(record::decode_answer(&record::encode_answer(value, yes)), Some((value, yes)));
        prop_assert_eq!(record::decode_passkey(&record::encode_passkey(link, key)), Some((link, key)));
        prop_assert_eq!(record::decode_link(&record::encode_link(link)), Some(link));
        prop_assert_eq!(record::decode_bonds(record::encode_bonds(bonds, &mut [0])), Some(bonds));
        prop_assert_eq!(record::decode_slot(&record::encode_slot(slot)), Some(slot));
        prop_assert_eq!(record::decode_gap(&record::encode_gap(refused)), Some(refused));
        prop_assert_eq!(record::decode_empty(&[]), Some(()));
        let mut out = [0; GOALS_MAX];
        let n = record::encode_goals(&g, &mut out);
        prop_assert_eq!(format!("{:?}", record::decode_goals(&out[..n])), format!("{:?}", Some(g)));
        let mut out = [0; trace::SNAPSHOT_MAX];
        let n = trace::encode(&s, &mut out);
        prop_assert_eq!(trace::decode(s.at, &out[..n]), Some(s));
    }

    /// A dump's last line reads back as the watch writes it, whatever it holds.
    #[test]
    fn a_dumps_end_reads_back_as_it_was_written(end in dump_end()) {
        let mut line = String::new();
        end.write(&mut line).unwrap();
        prop_assert!(DumpEnd::is(&line));
        prop_assert_eq!(DumpEnd::read(&line), Some(end));
    }

    /// The mirror's count of lines it dropped reads back as the watch writes it.
    #[test]
    fn the_mirrors_dropped_lines_read_back_as_written(n: u32) {
        let mut line = String::new();
        MirrorDropped(n).write(&mut line).unwrap();
        prop_assert!(MirrorDropped::is(&line));
        prop_assert_eq!(MirrorDropped::read(&line), Some(MirrorDropped(n)));
    }

    /// A record's line reads back as the watch writes it, whatever its kind, bytes, count of bytes
    /// cut and mark; and is written again as it was.
    #[test]
    fn a_records_line_reads_back_as_it_was_written(
        ms: u64, kind in prop::sample::select(RECORDS.map(|(k, _)| k).to_vec()),
        bytes in prop::collection::vec(any::<u8>(), 0..=record::KEPT), cut in 0..=u16::MAX - 40, mark in 0..3usize,
    ) {
        let mut line = format!("[trace] {ms} {}", char::from(kind));
        if !bytes.is_empty() {
            let _ = write!(line, " {}", hex(&bytes));
        }
        if cut > 0 {
            let _ = write!(line, " +{cut}");
        }
        if let Some(word) = [Mark::Live, Mark::Dump, Mark::Checkpoint][mark].word() {
            let _ = write!(line, " {word}");
        }
        let r = Record::read(&line).unwrap();
        prop_assert_eq!((r.ms, r.kind, r.bytes(), r.total, r.cut(), r.mark()), (ms, kind, &bytes[..], u16::try_from(bytes.len()).unwrap() + cut, cut > 0, [Mark::Live, Mark::Dump, Mark::Checkpoint][mark]));
        let mut again = String::new();
        r.write(&mut again).unwrap();
        prop_assert_eq!(again, line);
    }
}

/// What a record's line is not is not read; text after its bytes and their count is no part of it.
#[test]
fn a_line_that_is_no_record_is_not_read() {
    for bad in ["[trace] x r", "[trace] 5 e 04050", "[trace] 5 e 0405GG", "[trace]  5", "[trace] 5", "[trace] 5 rr", "[trace] 5 e 0405 +x", "trace 5 r"] {
        assert_eq!(Record::read(bad), None, "{bad}");
    }
    let long = format!("[trace] 5 e {}", "00".repeat(record::KEPT + 1));
    assert_eq!(Record::read(&long), None);
    let r = Record::read("[trace] 5 o 01 C2:3D:4E:5F:60:71").unwrap();
    assert_eq!((r.bytes(), r.mark()), (&[1][..], Mark::Live));
    let r = Record::read("  [trace] 5 e 0405 +3 dump").unwrap();
    assert_eq!((r.bytes(), r.total, r.mark()), (&[4, 5][..], 5, Mark::Dump));
}

/// A record whose bytes are replaced keeps its time, kind, mark and as many bytes cut.
#[test]
fn a_records_bytes_replaced_keep_the_rest() {
    let r = Record::read("[trace] 7 e 04FF3A0F +21 dump").unwrap().with_bytes(&[4, 0x0E]);
    let mut line = String::new();
    r.write(&mut line).unwrap();
    assert_eq!(line, "[trace] 7 e 040E +21 dump");
    let r = Record::read("[trace] 7 e 040E0581FC0012").unwrap().with_bytes(&[4, 0x0E, 4]);
    assert!(!r.cut());
}

/// The ring gives back each record as it kept it, cut as a console notification is; and one a
/// held ring refused, which the live mirror still carries; and none of a kind no record has.
#[test]
fn the_ring_gives_back_each_record_as_kept() {
    let mut ring = Ring::<64>::NEW;
    let notify = [0x01, 0x2C, 0xFD, 0x20, 0x01, 0x08, 0x13, 0x00, 0x16, 0x00, 0x01, 0x14, 0x00];
    let r = ring.push(5, record::COMMAND, &notify).unwrap();
    assert_eq!((r.bytes(), r.total, r.mark()), (&notify[..record::NOTIFY_KEPT], 13, Mark::Live));
    assert_eq!(ring.next(0), Next::Record(r, ring.end()));
    ring.hold();
    let refused = ring.push(6, record::EVENT, &[4; 40]).unwrap();
    assert_eq!((refused.ms, refused.bytes()), (6, &[4; 40][..]));
    assert_eq!(ring.next(ring.end()), Next::End);
    assert_eq!(ring.push(7, b'q', &[1]), None);
}

/// The ring says when its latest record was, refused or not, and of no record of a kind it does
/// not keep.
#[test]
fn the_ring_says_when_its_latest_record_was() {
    let mut ring = Ring::<64>::NEW;
    assert_eq!(ring.latest(), 0);
    ring.push(10, record::EVENT, &[4]);
    assert_eq!(ring.latest(), 10);
    ring.push(12, b'q', &[1]);
    assert_eq!(ring.latest(), 10);
    ring.hold();
    ring.push(11, record::EVENT, &[4; 40]);
    assert_eq!(ring.latest(), 11);
}

/// A phone's or a sensor's link with a handle past the largest is not read.
#[test]
fn a_link_past_the_largest_handle_is_not_read() {
    for (kind, at) in [(record::PHONES[0], 2), (record::CENTRALS[0], 0)] {
        for (handle, reads) in [(0x0EFF_u16, true), (0x0F00, false)] {
            let mut bytes = captured(kind);
            bytes[at..at + 2].copy_from_slice(&handle.to_le_bytes());
            assert_eq!(record::reads(kind, &bytes), reads, "{} {handle:#06X}", char::from(kind));
        }
    }
}

/// What a codec does not write is not read: a flag past 1, a slot past the last, bytes too many or
/// too few.
#[test]
fn bytes_no_codec_writes_are_not_read() {
    assert_eq!(record::decode_flag(&[2]), None);
    assert_eq!(record::decode_flag(&[]), None);
    assert_eq!(record::decode_timing(&[0, 2]), None);
    assert_eq!(record::decode_timing(&[2, 0]), None);
    assert_eq!(record::decode_interval(&[1, 2, 3]), None);
    assert_eq!(record::decode_bonds(&[1, 2]), None);
    assert_eq!(record::decode_slot(&record::encode_slot(MAX_PERIPHERALS)), None);
    assert_eq!(record::decode_slot(&record::encode_slot(usize::MAX)), None);
    assert_eq!(record::decode_gap(&[1, 0, 0]), None);
    assert_eq!(record::decode_empty(&[0]), None);
}

/// The dump's last line as captures already hold it.
#[test]
fn a_dumps_end_is_written_as_captures_hold_it() {
    let line = |end: DumpEnd| {
        let mut s = String::new();
        end.write(&mut s).unwrap();
        s
    };
    assert_eq!(
        line(DumpEnd { next: 40, at_ms: 7, ..DumpEnd::default() }),
        "[ble] dump next 40 at 0.007"
    );
    assert_eq!(
        line(DumpEnd { next: 18751, at_ms: 125_119, lost: 4096, refused: 3, dropped: 2 }),
        "[ble] dump next 18751 at 125.119, 4096 bytes lost, 3 records not kept while dumping, 2 lines dropped on the way"
    );
    assert_eq!(
        line(DumpEnd { next: 1, at_ms: 60_000, refused: 1, ..DumpEnd::default() }),
        "[ble] dump next 1 at 60.000, 1 records not kept while dumping"
    );
    for bad in [
        "[ble] dump next 40",
        "[ble] dump next 40 at 0.07",
        "[ble] dump next 40 at 0.007, 3 bytes gone",
        "[ble] dump next 40 at 0.007, 2 lines dropped on the way, 1 bytes lost",
        "[ble] dump next x at 0.007",
    ] {
        assert!(DumpEnd::is(bad) && DumpEnd::read(bad).is_none(), "{bad}");
    }
}

/// [`LINE_MAX`] is the longest line a dump can write.
#[test]
fn the_longest_lines_of_a_dump_fit() {
    let mut end = String::new();
    DumpEnd { next: u64::MAX, at_ms: u64::MAX, lost: u64::MAX, refused: u32::MAX, dropped: u32::MAX }.write(&mut end).unwrap();
    let mut line = String::new();
    record::Record::new(u64::MAX, record::COMMAND, &vec![0xFF; 1 << 16], KEPT).write(&mut line).unwrap();
    line.push_str(" checkpoint");
    assert_eq!(end.len().max(line.len()) + "\r\n".len(), LINE_MAX);
}

/// The replay reads a dump's last line as the watch writes it: when it was printed, the bytes it
/// lost, and that its release wrote a gap; and a line it cannot read is reported.
#[test]
fn the_replay_reads_a_dumps_end_as_the_watch_writes_it() {
    let line = |end: DumpEnd| {
        let mut s = String::new();
        end.write(&mut s).unwrap();
        s
    };
    let capture = format!(
        "1.000 [trace] 1000 G 03 dump\n1.000 {}\n2.000 >> usb ble profile battery",
        line(DumpEnd { next: 30, at_ms: 60_000, ..DumpEnd::default() })
    );
    let r = replay(&capture);
    assert_eq!((r.dumps, r.unreadable_records), (1, 0));
    assert_eq!(
        r.timeline.iter().find(|e| e.what.ends_with(">> ble profile battery")).unwrap().at,
        61_000,
        "printed at its uptime"
    );
    let fixture = fixture("watch-dump-cable.log");
    let lost = format!(
        "{fixture}{}\n",
        line(DumpEnd { next: 18751, at_ms: 125_119, lost: 4096, refused: 0, dropped: 5 })
    );
    assert_eq!((replay(&lost).dump_lost, replay(&lost).unreadable_records), (4096, 0));
    let unread = format!("{fixture}[ble] dump next 18751 at 125.119, 4096 bytes went\n");
    assert_eq!((replay(&unread).dumps, replay(&unread).unreadable_records), (1, 1));
}

/// A fixture keeps a dump's last line, stamped with its uptime when it has no host stamp, so its
/// replay reads the dump as the capture's does; and it keeps each record by its codec.
#[test]
fn a_fixture_keeps_what_the_replay_reads_of_a_dump() {
    let end = DumpEnd { next: 18751, at_ms: 125_119, lost: 4096, ..DumpEnd::default() };
    let mut line = String::new();
    end.write(&mut line).unwrap();
    let capture = format!("{}{line}\n", fixture("watch-dump-cable.log"));
    let (whole, kept) = (replay(&capture), replay(&wrist_ble_sim::fixture::fixture(&capture)));
    assert_eq!((kept.dumps, kept.dump_lost), (whole.dumps, whole.dump_lost));
    assert_eq!((whole.dumps, whole.dump_lost), (1, 4096));
    assert_eq!(wrist_ble_sim::fixture::keep(&line), Some(format!("125.119 {line}")));
    let unread = "1.000 [ble] dump next 18751 at 125.11, 4096 bytes lost";
    assert_eq!(wrist_ble_sim::fixture::keep(unread).as_deref(), Some("1.000 [ble] dump next ?"), "kept for the replay to count unreadable");
    assert_eq!(replay(&format!("{}1.000 [ble] dump next ?\n", fixture("watch-dump-cable.log"))).unreadable_records, 1);
    let mut dropped = String::new();
    MirrorDropped(7).write(&mut dropped).unwrap();
    assert_eq!(wrist_ble_sim::fixture::keep(&format!("1.000 {dropped}")), Some(format!("1.000 {dropped}")));
    // Each flag kept as the replay reads it, whatever its byte.
    for kind in ["m", "o", "t"] {
        assert_eq!(wrist_ble_sim::fixture::keep(&format!("1.000 [trace] 1000 {kind} 02")), Some(format!("1.000 [trace] 1000 {kind} 02")));
    }
}
