//! A capture cut to a fixture.

use std::fmt::Write as _;
use std::path::Path;

use bluenrg2::addresses::holds;
use wrist_ble_sim::capture::{command, first_address, scrub_addresses, stamped, Command, Profile};
use wrist_flash::update::Transfer;
use wrist_flash::vectors::Target;
use wrist_ble::policy::goals::{Goals, Want};
use wrist_ble::policy::profile::{self, Kind};
use wrist_ble::{AddrKind, BdAddr, PeerAddr};
use wrist_bluenrg2::shadow::record::{encode_goals, GOALS_MAX};
use wrist_ble_sim::fixture::{fixture, keep};
use wrist_ble_sim::replay::{replay, Report};

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(path))
        .unwrap()
}

/// A capture from the watch, every byte that could be an address overwritten, and its fixture.
#[test]
fn a_capture_is_cut_as_before() {
    let capture = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/captures/cable.log");
    let out =
        std::process::Command::new(env!("CARGO_BIN_EXE_fixture")).arg(capture).output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), read("captures/cable-fixture.log"));
}

/// The same operations, though a console command falls a little apart from where it did: its
/// time on the watch is read from the trace lines around it.
#[test]
fn a_fixture_replays_as_its_capture() {
    let (capture, cut) =
        (replay(&read("captures/cable.log")), replay(&read("captures/cable-fixture.log")));
    let ops = |r: &Report| {
        format!(
            "{:?} {:?}",
            r.core_ops.iter().map(|o| o.1).collect::<Vec<_>>(),
            r.driver_ops.iter().map(|o| o.1).collect::<Vec<_>>()
        )
    };
    assert_eq!(ops(&capture), ops(&cut));
    assert_eq!(capture.tally, cut.tally);
    assert_eq!(capture.disagreements(), cut.disagreements());
}

#[test]
fn a_fixture_is_its_own_fixture() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let traces = std::fs::read_dir(fixtures.join("traces")).unwrap().map(|e| e.unwrap().path());
    for path in traces.chain([fixtures.join("captures/cable-fixture.log")]) {
        let trace = std::fs::read_to_string(&path).unwrap();
        assert_eq!(fixture(&trace), trace, "{}", path.display());
    }
}

/// No committed line holds an address outside a trace's packet.
#[test]
fn no_line_holds_an_address() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let traces = std::fs::read_dir(fixtures.join("traces")).unwrap().map(|e| e.unwrap().path());
    let captures = std::fs::read_dir(fixtures.join("captures")).unwrap().map(|e| e.unwrap().path());
    for path in traces.chain(captures) {
        let capture = std::fs::read_to_string(&path).unwrap();
        assert_eq!(first_address(&capture), None, "{}", path.display());
    }
}

/// On any line, by the rule the cut uses.
#[test]
fn an_address_on_any_line_is_found_as_the_cut_finds_it() {
    for line in ["1.000 [ble] bonded C2:3D:4E:5F:60:71", "1.000 >> usb ble forget C23D4E5F6071", "[ble] phone c2-3d-4e-5f-60-71 up"] {
        assert_eq!(first_address(&format!("1.000 == start\n{line}\n")), Some(line));
        assert!(holds(line) && scrub_addresses(line) != line);
    }
    for line in ["1.000 [pwr] CHG_STATUS F0 C0 55", "C2::3D:4E:5F:60:71"] {
        assert_eq!(first_address(line), None);
        assert!(!holds(line) && scrub_addresses(line) == line);
    }
    assert_eq!(first_address("1.000 [trace] 32285 e 043E1301000108010000000000000018000000480001"), None);
}

#[test]
fn an_address_in_a_mark_is_replaced() {
    for written in ["C2:3D:4E:5F:60:71", "c2-3d-4e-5f-60-71", "C23D4E5F6071", "C2_3D_4E_5F_60_71"] {
        let line = format!("12.345 == the phone {written} connects");
        assert_eq!(
            keep(&line).as_deref(),
            Some("12.345 == the phone <address> connects"),
            "{written}"
        );
    }
}

#[test]
fn a_mark_without_an_address_is_kept_as_written() {
    let mark = "12.345 == P1 try 2: phone B connect at 235.269, reason 13, 0x3E";
    assert_eq!(keep(mark).as_deref(), Some(mark));
}

#[test]
fn twelve_hex_digits_are_taken_for_an_address() {
    // A build id can't be told from an address written bare.
    assert_eq!(keep("1.000 == build 77df27bcf274").as_deref(), Some("1.000 == build <address>"));
}

#[test]
fn only_a_run_of_whole_bytes_is_an_address() {
    for mark in [
        "build 77df27bcf274a",
        "C2:3D:4E:5F:60",
        "C2:3D:4E:5F:60:7",
        "C2::3D:4E:5F:60:71",
    ] {
        let line = format!("1.000 == {mark}");
        assert_eq!(keep(&line).as_deref(), Some(&*line), "{mark}");
    }
    for (mark, scrubbed) in [
        ("x C2:3D:4E:5F:60:71:82y", "x <address>y"),
        ("C2:3D:4E:5F:60:71 then 0102030405060708", "<address> then <address>"),
        ("é0102030405060708é", "é<address>é"),
        ("C2 3D 4E 5F 60 71", "<address>"),
    ] {
        assert_eq!(
            keep(&format!("1.000 == {mark}")),
            Some(format!("1.000 == {scrubbed}")),
            "{mark}"
        );
    }
    assert_eq!(scrub_addresses("C23D4E5F6071"), "<address>");
    assert_eq!(scrub_addresses("C23D4E5F607"), "C23D4E5F607");
}

/// A goals record keeps each wanted sensor but its address.
#[test]
fn a_wanted_sensors_address_is_zeroed() {
    let strap = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0x71, 0x60, 0x5F, 0x4E, 0x3D, 0xC2]) };
    let mut g = Goals { radio_on: true, ..Goals::OFF };
    g.peripherals[1] = Some(Want { profile: profile::of(Kind::HeartRate).unwrap(), peer: strap, priority: 2 });
    let line = |g: &Goals| {
        let mut out = [0; GOALS_MAX];
        let n = encode_goals(g, &mut out);
        out[..n].iter().fold(String::from("2.000 [trace] 2000 G "), |s, b| s + &format!("{b:02X}"))
    };
    let kept = keep(&line(&g));
    g.peripherals[1] = Some(Want { peer: PeerAddr { addr: BdAddr::new([0; 6]), ..strap }, ..g.peripherals[1].unwrap() });
    assert_eq!(kept, Some(line(&g)));
}

/// A strap's retry, which the replay acts on, is kept.
#[test]
fn a_retry_is_kept() {
    assert_eq!(keep("1.000 [trace] 1000 p 01").as_deref(), Some("1.000 [trace] 1000 p 01"));
}

/// A record is kept as the replay reads it, and nothing after it.
#[test]
fn a_records_trailing_text_is_dropped() {
    assert_eq!(keep("1.000 [trace] 1000 o 01 C2:3D:4E:5F:60:71").as_deref(), Some("1.000 [trace] 1000 o 01"));
    assert_eq!(keep("1.000 [trace] 1000 i 0C001800 C2:3D:4E:5F:60:71").as_deref(), Some("1.000 [trace] 1000 i 0C001800"));
    assert_eq!(keep("1.000 [trace] 1000 l 01").as_deref(), Some("1.000 [trace] 1000 l 01"));
    assert_eq!(keep("1.000 [trace] 1000 r 01").as_deref(), Some("1.000 [trace] 1000 r 01"));
}

#[test]
fn the_operators_disconnect_is_kept() {
    assert_eq!(
        keep("  85.804 >> usb ble disconnect").as_deref(),
        Some("85.804 >> usb ble disconnect")
    );
    assert_eq!(
        keep("85.804 >> usb ble profile auto").as_deref(),
        Some("85.804 >> usb ble profile auto")
    );
    assert_eq!(keep("85.804 >> usb ble bonds"), None);
    assert_eq!(keep("85.804 >> usb ble forget C2:3D:4E:5F:60:71"), None);
}

#[test]
fn the_consoles_interval_ask_is_kept() {
    assert_eq!(
        keep("85.804 >> usb ble interval now 24 40").as_deref(),
        Some("85.804 >> usb ble interval now 24 40")
    );
    assert_eq!(keep("85.804 >> usb ble interval now 24"), None);
}

/// As the console takes it: the first two numbers, and only an interval it would ask for.
#[test]
fn only_an_interval_ask_the_console_takes_is_kept() {
    let ask = "85.804 >> usb ble interval now 24 40";
    for written in [
        "ble interval now 24 40 ; ble interval now 12 24",
        "ble interval now  +24\t40",
        "ble interval now24 40",
    ] {
        assert_eq!(keep(&format!("85.804 >> usb {written}")).as_deref(), Some(ask), "{written}");
    }
    for refused in ["5 5", "24 12", "2000 2000", "6 x 6", "70000 70000"] {
        assert_eq!(keep(&format!("85.804 >> usb ble interval now {refused}")), None, "{refused}");
    }
}

#[test]
fn every_command_kept_reads_back_as_itself() {
    for cmd in [
        "ble on",
        "ble off",
        "ble yes",
        "ble no",
        "ble disconnect",
        "ble profile auto",
        "ble profile cable",
        "ble profile battery",
        "ble interval now 6 1999",
        "update 345624 FE7A7220",
    ] {
        let c = command(cmd).unwrap_or_else(|| panic!("{cmd}"));
        assert_eq!(c.to_string(), cmd);
        assert_eq!(command(&c.to_string()), Some(c));
    }
    assert_eq!(command("ble profile"), None);
    assert_eq!(command("ble on now"), None);
    assert_eq!(command("update 5 1234"), Some(Command::Update(Transfer { target: Target::Application, len: 5, crc: 0x1234 })));
}

#[test]
fn a_command_is_trimmed_as_the_console_trims_it() {
    assert_eq!(command("ble on "), Some(Command::Radio(true)));
    assert_eq!(command("ble profile battery "), Some(Command::Profile(Profile::Battery)));
    assert_eq!(command("ble on  "), None);
    assert_eq!(command(" ble on"), None);
}

#[test]
fn a_transfers_bounds_are_kept() {
    for line in [
        "2524.936 [update] send 345624 bytes",
        "2529.546 [update] received 16492",
        "2625.693 [update] ok 345624 bytes, crc 0xFE7A7220, swap marked; reset to apply",
    ] {
        assert_eq!(keep(line).as_deref(), Some(line));
    }
    assert_eq!(
        keep("1.000 >> usb update 345624 FE7A7220").as_deref(),
        Some("1.000 >> usb update 345624 FE7A7220")
    );
    assert_eq!(keep("1.000 >> usb update now"), None);
}

/// Half an address, which [`scrub_addresses`] does not see, goes with the words around it.
#[test]
fn an_updates_line_is_kept_only_as_read() {
    for (line, kept) in [
        ("[update] received 164C23D4E5F607", "[update] ?"),
        ("[update] ok 345624 bytes, crc 0xC23D4E5F607", "[update] ok ?"),
        ("[update] error: transfer inC23D4E5F607", "[update] error: ?"),
        ("[update] error: the staging buffer is in use", "[update] error: the staging buffer is in use"),
        ("[update] error: a transfer is already in progress", "[update] error: a transfer is already in progress"),
        ("[update] abandoned", "[update] abandoned"),
    ] {
        assert_eq!(keep(&format!("1.000 {line}")), Some(format!("1.000 {kept}")));
    }
    assert_eq!(keep("1.000 [loader] send 40000 bytes"), None);
}

#[test]
fn only_an_update_the_console_takes_is_kept() {
    for refused in [
        "update 5 0x1234",
        "update 4294967296 1234",
        "update\t5 1234",
        "update 5 123456789",
        "update -5 1234",
    ] {
        assert_eq!(keep(&format!("1.000 >> usb {refused}")), None, "{refused}");
    }
    assert_eq!(
        keep("1.000 >> usb update +5 +00001234 more").as_deref(),
        Some("1.000 >> usb update 5 1234")
    );
    assert_eq!(
        keep("1.000 >> usb update 345624 fe7a7220").as_deref(),
        Some("1.000 >> usb update 345624 FE7A7220")
    );
}

#[test]
fn only_the_drivers_operations_are_kept() {
    assert_eq!(
        keep("1.000 [trace] 5 c 0193FC03010813").as_deref(),
        Some("1.000 [trace] 5 c 0193FC03010813")
    );
    assert_eq!(keep("1.000 [trace] 5 c 01030C00"), None);
    // Too short to name its operation, so too short to hold an address: kept, as unreadable.
    assert_eq!(keep("1.000 [trace] 5 c 0193").as_deref(), Some("1.000 [trace] 5 c 0193"));
}

#[test]
fn only_a_reply_to_an_operation_is_kept_and_only_to_its_status() {
    let e = |p: &str| {
        keep(&format!("1.000 [trace] 5 e {p}")).map(|l| l["1.000 [trace] 5 e ".len()..].to_string())
    };
    assert_eq!(e("040F0440018DFC").as_deref(), Some("040F0440018DFC"));
    assert_eq!(e("040E050181FC0012").as_deref(), Some("040E040181FC00"));
    assert_eq!(e("040E0A01030C00010203040506"), None);
    assert_eq!(e("040F040001030C"), None);
    assert_eq!(e("040E0401"), None);
}

#[test]
fn a_connections_addresses_are_zeroed_and_reports_and_console_writes_dropped() {
    let e = |p: &str| {
        keep(&format!("1.000 [trace] 5 e {p}")).map(|l| l["1.000 [trace] 5 e ".len()..].to_string())
    };
    assert_eq!(
        e("043E13010001000100C23D4E5F607124000000480100").as_deref(),
        Some("043E1301000100010000000000000024000000480100"),
    );
    assert_eq!(
        e("043E1F0A0001000100C23D4E5F6071C23D4E5F6071C23D4E5F607124000000480100").as_deref(),
        Some("043E1F0A000100010000000000000000000000000000000000000024000000480100"),
    );
    assert_eq!(e("043E0B0A0001000100C23D").as_deref(), Some("043E0B0A00010001000000"));
    assert_eq!(e("043E0C02010001C23D4E5F607100"), None);
    assert_eq!(e("04FF06010C0100AB"), None);
    assert_eq!(e("04FF06030C0108DC00").as_deref(), Some("04FF06030C0108DC00"));
    assert_eq!(e("04050400010813").as_deref(), Some("04050400010813"));
    // Not an event the chip could send, so kept unreadable and cut short of any address.
    assert_eq!(e("02050400010813").as_deref(), Some("0205"));
    assert_eq!(e("0405").as_deref(), Some("0405"));
    assert_eq!(e("040500").as_deref(), Some("040500"));
    assert_eq!(e("043E00").as_deref(), Some("043E00"));
}

#[test]
fn the_drivers_lost_reads_and_snapshots_are_kept() {
    for line in [
        "1.000 [trace] 5 l",
        "1.000 [trace] 5 s",
        "1.000 [trace] 5 s 0001080102",
        "1.000 [trace] 5 s 00FF0E0100",
    ] {
        assert_eq!(keep(line).as_deref(), Some(line));
    }
    // A snapshot that is not one holds no address either: kept, as unreadable.
    for packet in ["00010801", "0801080102", "0001080103", "00000F0100"] {
        let line = format!("1.000 [trace] 5 s {packet}");
        assert_eq!(keep(&line), Some(line), "{packet}");
    }
    assert_eq!(keep("1.000 [trace] 5 m 01").as_deref(), Some("1.000 [trace] 5 m 01"));
    assert_eq!(keep("1.000 [trace] 5 m 00").as_deref(), Some("1.000 [trace] 5 m 00"));
    // Kept whatever its byte, as the other flags are, so an unreadable one is counted there too.
    assert_eq!(keep("1.000 [trace] 5 m 02").as_deref(), Some("1.000 [trace] 5 m 02"));
    assert_eq!(keep("1.000 [trace] 5 m").as_deref(), Some("1.000 [trace] 5 m"));
}

#[test]
fn a_cut_packet_keeps_what_the_trace_kept() {
    assert_eq!(
        keep("1.000 [trace] 5 e 04050400010813 +7").as_deref(),
        Some("1.000 [trace] 5 e 04050400010813 +7")
    );
    assert_eq!(keep("1.000 [trace] 5 r").as_deref(), Some("1.000 [trace] 5 r"));
}

/// A trace line the replay can't read as a record stands as one it can't, with nothing of its
/// own, so the fixture's replay counts it as the capture's does.
#[test]
fn a_trace_line_the_replay_cannot_read_stays_unreadable() {
    for line in ["1.000 [trace] x r", "1.000 [trace] 5 e 04050", "1.000 [trace] 5 e 0405GG", "1.000 [trace]  5"] {
        assert_eq!(keep(line).as_deref(), Some("1.000 [trace] ?"), "{line}");
    }
    assert_eq!(keep("1.000 [trace] 5 q 0102").as_deref(), Some("1.000 [trace] 5 q"));
    assert_eq!(keep("1.000 [ble] connected"), None);
    let base = read("traces/bluez-cable.log");
    let with = |line: &str| replay(&base.replacen("\n17.234 == ", &format!("\n{line}\n17.234 == "), 1));
    for line in ["11.900 [trace] 669100 q 01", "11.900 [trace] 669100 e 04050"] {
        assert_eq!(with(line).unreadable_records, 1, "{line}");
        assert_eq!(with(&keep(line).unwrap()).unreadable_records, 1, "{line}");
    }
}

/// The mirror's count of lines it dropped, read or not, is kept with any address replaced, and the
/// replay counts one it cannot read.
#[test]
fn a_garbled_count_of_dropped_lines_is_kept_and_counted() {
    let garbled = "1.000 [ble] trace lines dropped 3[ble] phone C2:3D:4E:5F:60:71 connected";
    assert_eq!(keep(garbled).as_deref(), Some("1.000 [ble] trace lines dropped ?"));
    for odd in ["1.000 [ble] trace lines dropped 3[trace] 5000 e 043E130100010000C23D4E5F60712", "1.000 [ble] trace lines dropped 3C2:3D:4E:5F:60:71"] {
        assert_eq!(keep(odd).as_deref(), Some("1.000 [ble] trace lines dropped ?"), "{odd}");
    }
    assert_eq!(keep("1.000 [ble] dump next 40 at 0.007[trace] 5000 e 043E130100010000C23D4E5F60712").as_deref(), Some("1.000 [ble] dump next ?"));
    let base = read("traces/bluez-cable.log");
    let with = |line: &str| replay(&base.replacen("\n17.234 == ", &format!("\n{line}\n17.234 == "), 1));
    assert_eq!(with("11.900 [ble] trace lines dropped 3x").unreadable_records, 1);
    assert_eq!(with("11.900 [ble] trace lines dropped 3").unreadable_records, 0);
}

/// A `ble dump` line has no host stamp: it is kept, stamped with the watch's own milliseconds,
/// and so are the recorder's goal records and the dump's last line, one unread with none; other unstamped text is not.
#[test]
fn a_dumped_line_is_stamped_with_the_watchs_time() {
    assert_eq!(keep("[trace] 5 r").as_deref(), Some("0.005 [trace] 5 r"));
    assert_eq!(keep("[trace] 12345 G 03").as_deref(), Some("12.345 [trace] 12345 G 03"));
    assert_eq!(keep("[trace] 12345 g 0100").as_deref(), Some("12.345 [trace] 12345 g 0100"));
    assert_eq!(keep("[ble] dump next 4973").as_deref(), Some("[ble] dump next ?"));
    assert_eq!(keep("[ble] dump next 4973 at 12.345").as_deref(), Some("12.345 [ble] dump next 4973 at 12.345"));
}

#[test]
fn wall_clock_times_are_read_as_seconds_are() {
    assert_eq!(keep("09:27:15.813 >> usb ble off").as_deref(), Some("09:27:15.813 >> usb ble off"));
    assert_eq!(
        keep("09:27:15.870 [trace] 946160 r").as_deref(),
        Some("09:27:15.870 [trace] 946160 r")
    );
    assert_eq!(keep("9:27:15.813 >> usb ble off"), None);
}

#[test]
fn a_stamp_is_read_as_milliseconds() {
    let ms = |line: &str| stamped(line).map(|s| s.ms);
    assert_eq!(ms("09:27:16.421 x"), Some(((9 * 60 + 27) * 60 + 16) * 1_000 + 421));
    assert_eq!(ms("  85.804 x"), Some(85_804));
    for line in [
        "9:27:16.421 x",
        "09:27.421 x",
        "85.80 x",
        "85.8040 x",
        "85 x",
        ".804 x",
        "85.804",
        "1:02:03:04.000 x",
        "+85.804 x",
    ] {
        assert_eq!(ms(line), None, "{line}");
    }
    assert_eq!(ms("99999999999999999999999.000 x"), Some(u64::MAX));
}

/// The core's view and phone link, and a dump's mark, kept as the watch wrote them; a view that
/// is not one too, which holds no address either.
#[test]
fn a_view_phone_link_and_dump_mark_are_kept() {
    let phone = format!("1.000 [trace] 5 P {} checkpoint", "02".repeat(39));
    for line in ["1.000 [trace] 5 v 0001080101 checkpoint", &phone, "1.000 [trace] 5 c 0181FC00 dump", "1.000 [trace] 5 r dump", "1.000 [trace] 5 s dump"] {
        assert_eq!(keep(line).as_deref(), Some(line));
    }
    assert_eq!(keep("1.000 [trace] 5 v 09").as_deref(), Some("1.000 [trace] 5 v 09"));
}

/// A peripheral's empty link, its slot cleared, kept as it is; one too short for an address is too,
/// and one that is not a link but could hold an address is kept as unreadable bytes.
#[test]
fn a_peripheral_links_end_is_kept() {
    assert_eq!(keep("1.000 [trace] 5 C").as_deref(), Some("1.000 [trace] 5 C"));
    assert_eq!(keep("1.000 [trace] 5 E 0002").as_deref(), Some("1.000 [trace] 5 E 0002"));
    assert_eq!(keep("1.000 [trace] 5 E 000201C23D4E5F6071").as_deref(), Some("1.000 [trace] 5 E FFFFFF"));
    assert_eq!(keep("1.000 [trace] 5 E 000201C23D4E").as_deref(), Some("1.000 [trace] 5 E FFFFFF"));
    assert_eq!(keep("1.000 [trace] 5 E 000201C23D").as_deref(), Some("1.000 [trace] 5 E 000201C23D"));
}

/// The mirror's word of lines it dropped is kept, and reported as inputs the core missed.
#[test]
fn a_mirrors_dropped_lines_are_kept_and_reported() {
    let capture = read("captures/cable.log");
    let mut lines: Vec<&str> = capture.lines().collect();
    let at = lines.len() / 2;
    let stamp = stamped(lines[at]).map_or("0.000", |s| s.stamp).to_string();
    let notice = format!("{stamp} [ble] trace lines dropped 3");
    lines.insert(at, &notice);
    let dropped = lines.join("\n");
    assert!(fixture(&dropped).contains("[ble] trace lines dropped 3"));
    let r = replay(&fixture(&dropped));
    assert_eq!(r.mirror_dropped, replay(&fixture(&capture)).mirror_dropped + 3);
    assert!(r.disagreements().iter().any(|d| d.starts_with("3 records the live mirror dropped")), "{:?}", r.disagreements());
}

/// Lines the mirror dropped before its first are the capture's lost head, and lines a dump gives
/// back are the ones it said it dropped, counted once.
#[test]
fn a_mirrors_dropped_lines_are_counted_once_and_only_in_the_capture() {
    let capture = fixture(&read("captures/cable.log"));
    let stamp = |l: &str| stamped(l).map_or("0.000", |s| s.stamp).to_string();
    let head = format!("{} [ble] trace lines dropped 4321\n{capture}", stamp(capture.lines().next().unwrap_or_default()));
    assert_eq!(replay(&head).mirror_dropped, replay(&capture).mirror_dropped);
    let lines: Vec<&str> = capture.lines().collect();
    let live: Vec<usize> = (0..lines.len()).filter(|&i| stamped(lines[i]).is_some_and(|s| s.text.starts_with("[trace] ") && !s.text.ends_with(" dump"))).collect();
    let dropped = &live[live.len() / 2..live.len() / 2 + 3];
    let mut out: Vec<String> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if i == live[live.len() / 2 + 3] {
            out.push(format!("{} [ble] trace lines dropped 3", stamp(l)));
        }
        if !dropped.contains(&i) {
            out.push((*l).to_string());
        }
    }
    let last = stamp(lines[live[live.len() - 1]]);
    out.extend(dropped.iter().filter_map(|&i| stamped(lines[i])).map(|s| format!("{last} {} dump", s.text.trim_end())));
    assert_eq!(replay(&out.join("\n")).mirror_dropped, replay(&capture).mirror_dropped + 3);
    let tail = &live[live.len() - 3..];
    let mut out: Vec<String> = (0..lines.len()).filter(|i| !tail.contains(i)).map(|i| lines[i].to_string()).collect();
    let end = stamp(lines[lines.len() - 1]);
    out.extend(tail.iter().filter_map(|&i| stamped(lines[i])).map(|s| format!("{end} {} dump", s.text.trim_end())));
    out.push(format!("{end} [ble] trace lines dropped 3"));
    out.push(format!("{end} [trace] {} e 0413050101080100", stamped(lines[tail[2]]).and_then(|s| wrist_bluenrg2::shadow::record::Record::read(s.text)).map_or(0, |t| t.ms + 1)));
    assert_eq!(replay(&out.join("\n")).mirror_dropped, replay(&capture).mirror_dropped);
    // A dump before the notice, of a line in the same millisecond as the mirror's last.
    let ms = |l: &str| stamped(l).and_then(|s| wrist_bluenrg2::shadow::record::Record::read(s.text)).map(|t| t.ms);
    let j = (0..live.len() - 1).find(|&j| ms(lines[live[j]]) == ms(lines[live[j + 1]])).expect("two records in one millisecond");
    let (carried, missing) = (live[j], live[j + 1]);
    let mut out: Vec<String> = lines[..=carried].iter().map(|l| (*l).to_string()).collect();
    out.push(format!("{} {} dump", stamp(lines[carried]), stamped(lines[missing]).map_or("", |s| s.text.trim_end())));
    out.push(format!("{} [ble] trace lines dropped 1", stamp(lines[carried])));
    out.push(format!("{} [trace] {} e 0413050101080100", stamp(lines[carried]), ms(lines[carried]).unwrap_or_default() + 1));
    assert_eq!(replay(&out.join("\n")).mirror_dropped, replay(&lines[..=carried].join("\n")).mirror_dropped + 1);
}

/// Each slot's phone link record is kept, whichever slot.
#[test]
fn every_phone_slots_record_is_kept() {
    for kind in wrist_bluenrg2::shadow::record::PHONES {
        let line = format!("[trace] 5000 {} 0201", char::from(kind));
        assert_eq!(keep(&line), Some(format!("5.000 {line}")));
    }
}

/// An initiation and the cancel of one are kept, the initiation's peer zeroed as the goals' is.
#[test]
fn an_initiations_peer_is_zeroed() {
    assert_eq!(
        keep("5.345 [trace] 5345 c 019CFC185000280000320C721A9EA001280028000000900104000400 dump").as_deref(),
        Some("5.345 [trace] 5345 c 019CFC18500028000000000000000001280028000000900104000400 dump")
    );
    assert_eq!(keep("15.353 [trace] 15353 c 019DFC0140").as_deref(), Some("15.353 [trace] 15353 c 019DFC0140"));
    assert_eq!(keep("15.353 [trace] 15353 c 019DFC0101"), None, "no procedure the core ends");
}

/// A cut vendor event the fixture keeps still says it was cut, so its fixture replays as its
/// capture does: the event not read, and counted as cut by the trace.
#[test]
fn a_cut_event_replays_from_its_fixture_as_from_its_capture() {
    // A GATT notification declaring 58 bytes, of which the trace kept 40 of 61.
    let mut p = vec![0x04, 0xFF, 58, 0x0F, 0x0C, 0x01, 0x08, 0x10, 0x00, 50];
    p.resize(40, 0xAA);
    let hex = p.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02X}");
        s
    });
    let capture = format!("11.900 [trace] 669100 e {hex} +21");
    let kept = keep(&capture).unwrap();
    assert_eq!(kept, capture);
    let base = read("traces/bluez-cable.log");
    let with = |line: &str| replay(&base.replacen("\n17.234 == ", &format!("\n{line}\n17.234 == "), 1));
    let (from_capture, from_fixture) = (with(&capture), with(&kept));
    assert_eq!(from_capture.cut_by_the_trace, 1);
    assert_eq!(from_fixture.cut_by_the_trace, 1);
    assert_eq!(from_fixture.unread.len(), from_capture.unread.len());
    assert_eq!(from_fixture.disagreements(), from_capture.disagreements());
}

/// Every kind's unreadable record is kept unreadable and with no address, so a fixture's replay
/// counts as many unreadable records as its capture's.
#[test]
fn an_unreadable_record_replays_from_its_fixture_as_from_its_capture() {
    use wrist_bluenrg2::shadow::record::{self, RECORDS};
    let base = read("traces/bluez-cable.log");
    let with = |line: &str| replay(&base.replacen("\n17.234 == ", &format!("\n{line}\n17.234 == "), 1));
    // An address where each codec's bytes could hold one, in bytes no codec reads.
    let garbage = ["FF", "FFC23D4E5F6071", "0102C23D4E5F607101", "FFFFFFFFC23D4E5F6071FFFF"];
    for (kind, _) in RECORDS {
        for bytes in garbage {
            let capture = format!("11.900 [trace] 669100 {} {bytes}", char::from(kind));
            let from_capture = with(&capture);
            if from_capture.unreadable_records == 0 && from_capture.unread.is_empty() {
                continue;
            }
            let kept = keep(&capture).unwrap_or_else(|| panic!("{capture} not kept"));
            assert!(!holds(&kept["11.900 [trace] 669100 ".len()..]) || kind == record::EVENT, "{kept}");
            let from_fixture = with(&kept);
            assert_eq!(from_fixture.unreadable_records, from_capture.unreadable_records, "{capture} kept as {kept}");
            assert_eq!(from_fixture.unread.len(), from_capture.unread.len(), "{capture} kept as {kept}");
        }
    }
}

/// A core record the core could not have written is counted unreadable, behind a gap or not;
/// one it wrote is read.
#[test]
fn a_core_record_that_is_not_one_is_unreadable() {
    use wrist_bluenrg2::shadow::record::{self, PHONES, CENTRALS};
    let base = read("traces/bluez-cable.log");
    let with = |lines: &str| replay(&base.replacen("\n17.234 == ", &format!("\n{lines}\n17.234 == "), 1));
    let gap = "11.900 [trace] 669100 x 01000000";
    for kind in [PHONES[0], PHONES[1], CENTRALS[0], CENTRALS[1], CENTRALS[2], record::PAIRING] {
        let bad = format!("11.900 [trace] 669100 {} 0102", char::from(kind));
        assert_eq!(with(&bad).unreadable_records, 1, "{bad}");
        assert_eq!(with(&format!("{gap}\n{bad}")).unreadable_records, 1, "{bad} behind a gap");
        let none = format!("11.900 [trace] 669100 {}", char::from(kind));
        assert_eq!(with(&format!("{gap}\n{none}")).unreadable_records, 0, "{none}");
    }
    let central = "11.900 [trace] 669100 C 0108000000000000000E00130010001100";
    let phone = format!("11.900 [trace] 669100 P {}", "00000108BA7A000000000000000000000100000089130000000000000000000018000000F40100");
    for line in [central, &phone] {
        assert_eq!(with(&format!("{gap}\n{line}")).unreadable_records, 0, "{line}");
    }
    // A phone's record cut short of what the core writes, though its link reads.
    let short = &phone[..phone.len() - 6];
    assert_eq!(with(&format!("{gap}\n{short}")).unreadable_records, 1, "{short}");
}

/// A dumped line with no host stamp that cannot be read stands, with no stamp, as one that cannot.
#[test]
fn an_unstamped_line_that_cannot_be_read_stays_unreadable() {
    for (line, kept) in [
        ("[trace] 669100 e 04050", "[trace] ?"),
        ("[ble] dump next 40 at 0.07", "[ble] dump next ?"),
        ("[ble] trace lines dropped 3x", "[ble] trace lines dropped ?"),
    ] {
        assert_eq!(keep(line).as_deref(), Some(kept), "{line}");
    }
    assert_eq!(keep("[ble] connected"), None);
    // Its replay is the capture's even where a host stamp before it set the clock ahead.
    let base = read("traces/watch-dump-cable.log");
    let capture = base.replacen("2.908 [trace] 2908 r\n", "2.908 [trace] 2908 r\n1.000 [ble] dump next 18751 at 125.119\n[trace] 669100 e 04050\n", 1);
    assert_ne!(capture, base);
    let (whole, kept) = (replay(&capture), replay(&wrist_ble_sim::fixture::fixture(&capture)));
    assert_eq!(kept.disagreements(), whole.disagreements());
    assert_eq!(kept.unreadable_records, whole.unreadable_records);
}
