//! The chip's values as the console words them.

use bluenrg2::{bonded_devices, AddrKind, Address, BdAddr, BootReason};
use wrist_bluenrg2::console::{address, boot_reason, interval, pairing_failed, parse_address, unanswered};
use wrist_bluenrg2::driver::Unanswered;

#[test]
fn every_boot_reason_is_described_apart() {
    assert_eq!(boot_reason(BootReason::UPDATER_BY_COMMAND), "the updater, by command");
    assert_eq!(boot_reason(BootReason::new(0x0A)), "a reason unknown");
    let known: Vec<_> = (0x01..=0x09).map(|r| boot_reason(BootReason::new(r))).collect();
    for (i, d) in known.iter().enumerate() {
        assert_ne!(*d, boot_reason(BootReason::new(0x0A)), "{:#04x}", i + 1);
        assert!(!known[..i].contains(d), "{d}");
    }
}

#[test]
fn an_address_parses_into_the_chips_byte_order() {
    let public = Address { kind: AddrKind::PUBLIC, addr: BdAddr::new([0x5F, 0x4E, 0x3D, 0x2C, 0x1B, 0x0A]) };
    let random = Address { kind: AddrKind::RANDOM, ..public };
    assert_eq!(parse_address("0A:1B:2C:3D:4E:5F"), Some(public));
    assert_eq!(parse_address(" 0a-1b-2c-3d-4e-5f "), Some(public));
    assert_eq!(parse_address("0A:1B:2C:3D:4E:5F (random)"), Some(random));
    assert_eq!(parse_address("0a-1b-2c-3d-4e-5f(random) "), Some(random));
    for bad in ["", "0A:1B:2C:3D:4E", "0A:1B:2C:3D:4E:5F:00", "0A:1B:2C:3D:4E:5", "0A:1B:2C:3D:4E:5G", "0A1B2C3D4E5F", "(random)",
        "0A:1B:2C:3D:4E:5F random", "0A:1B:2C:3D:4E:5F (public) (random)", "0A:1B:2C:3D:4E:5F (random) (random)", "+A:1B:2C:3D:4E:5F",
        "+1:+2:+3:+4:+5:+6", "0A:1B:2C:3D:4E: F"] {
        assert_eq!(parse_address(bad), None, "{bad:?}");
    }
}

#[test]
fn an_address_is_written_with_its_type_and_reads_back() {
    let public = Address { kind: AddrKind::PUBLIC, addr: BdAddr::new([0x5F, 0x4E, 0x3D, 0x2C, 0x1B, 0x0A]) };
    assert_eq!(address(public).to_string(), "0A:1B:2C:3D:4E:5F");
    assert_eq!(address(Address { kind: AddrKind::RANDOM, ..public }).to_string(), "0A:1B:2C:3D:4E:5F (random)");
    // A resolved identity's type prints as public or random.
    for (raw, kind) in [(2, AddrKind::PUBLIC), (3, AddrKind::RANDOM)] {
        let a = Address { kind: AddrKind::new(raw), ..public };
        assert_eq!(parse_address(&address(a).to_string()), Some(Address { kind, ..public }), "{raw}");
    }
    proptest::proptest!(|(kind in 0u8..2, bytes: [u8; 6])| {
        let a = Address { kind: AddrKind::new(kind), addr: BdAddr::new(bytes) };
        proptest::prop_assert_eq!(parse_address(&address(a).to_string()), Some(a));
    });
}

#[test]
fn a_bond_of_any_type_is_found_again_by_its_printed_form() {
    for (raw, kind) in [(0, AddrKind::PUBLIC), (1, AddrKind::RANDOM), (2, AddrKind::PUBLIC), (3, AddrKind::RANDOM)] {
        let reply = [1, raw, 0xE6, 0xD5, 0xC4, 0xB3, 0xA2, 0xC1];
        let bond = bonded_devices(&reply).next().unwrap();
        assert_eq!(bond.kind, kind);
        let printed = parse_address(&address(bond).to_string()).unwrap();
        assert!(bonded_devices(&reply).any(|bond| bond == printed), "{raw}");
    }
}

#[test]
fn a_straps_address_is_dialled_only_as_the_type_it_was_given() {
    use wrist_bluenrg2::console::{parse_strap, StrapAddress};
    let static_form = BdAddr::new([0x82, 0x29, 0xEB, 0x7A, 0x5B, 0xD9]);
    let random = Address { kind: AddrKind::RANDOM, addr: static_form };
    let public = Address { kind: AddrKind::PUBLIC, addr: static_form };
    assert_eq!(parse_strap("D9:5B:7A:EB:29:82 (random)"), Ok(random));
    assert_eq!(parse_strap(" d9-5b-7a-eb-29-82(public) "), Ok(public));
    assert_eq!(parse_strap("D9:5B:7A:EB:29:82"), Err(StrapAddress::EitherType));
    // Below 0xC0 the address cannot be static random, so bare is public.
    let polar = Address { kind: AddrKind::PUBLIC, addr: BdAddr::new([0x01, 0x02, 0x03, 0x1A, 0x9E, 0xA0]) };
    assert_eq!(parse_strap("A0:9E:1A:03:02:01"), Ok(polar));
    assert_eq!(parse_strap("BF:9E:1A:03:02:01").map(|a| a.kind), Ok(AddrKind::PUBLIC));
    assert_eq!(parse_strap("C0:9E:1A:03:02:01"), Err(StrapAddress::EitherType));
    assert_eq!(parse_strap("7F:9E:1A:03:02:01").map(|a| a.kind), Ok(AddrKind::PUBLIC));
    assert_eq!(parse_strap("40:9E:1A:03:02:01").map(|a| a.kind), Ok(AddrKind::PUBLIC));
    for bad in ["", "(public)", "D9:5B:7A:EB:29:82 (random) (public)", "D9:5B:7A:EB:29:82 (public) (random)", "D9:5B:7A:EB:29 (public)", "D9:5B:7A:EB:29:82 public"] {
        assert_eq!(parse_strap(bad), Err(StrapAddress::Unreadable), "{bad:?}");
    }
}

#[test]
fn hr_takes_every_address_as_it_is_printed() {
    use wrist_bluenrg2::console::parse_strap;
    let scanned = Address { kind: AddrKind::PUBLIC, addr: BdAddr::new([0x03, 0x02, 0x01, 0x32, 0xA6, 0xDC]) };
    assert_eq!(address(scanned).to_string(), "DC:A6:32:01:02:03 (public)");
    proptest::proptest!(|(kind in 0u8..2, bytes: [u8; 6])| {
        let a = Address { kind: AddrKind::new(kind), addr: BdAddr::new(bytes) };
        proptest::prop_assert_eq!(parse_strap(address(a).as_str()), Ok(a));
    });
}

/// The pairing legend is the chip's names, every code ST names (05 too), and the bare code beyond.
#[test]
fn a_failed_pairing_reads_with_the_chips_names() {
    use bluenrg2::{PairingReason, PairingStatus};
    let text = |s, r: Option<u8>| pairing_failed(PairingStatus::new(s), r.map(PairingReason::new)).to_string();
    assert_eq!(text(0x02, Some(0x0B)), "status 02 FAILED, reason 0B SMP_SC_DHKEY_CHECK_FAILED");
    assert_eq!(text(0x05, Some(0x03)), "status 05 ENCRYPTION_NOT_SUPPORTED, reason 03 AUTH_REQ_CANNOT_BE_MET");
    assert_eq!(text(0x01, None), "status 01 TIMEOUT, reason none");
    assert_eq!(text(0x06, Some(0x7F)), "status 06, reason 7F");
}

/// One writer for an interval's length, from the same answer the scheduler uses.
#[test]
fn an_interval_reads_in_milliseconds_to_the_hundredth() {
    let ms = |units| interval(wrist_ble::Interval::from_u16(units)).to_string();
    assert_eq!(ms(39), "48.75 ms");
    assert_eq!(ms(24), "30.00 ms");
    assert_eq!(ms(6), "7.50 ms");
    assert_eq!(ms(9), "11.25 ms");
    assert_eq!(ms(3200), "4000.00 ms");
}

#[test]
fn every_unanswered_command_reads_apart() {
    assert_eq!(unanswered(Unanswered::NoReply), "no reply within 1 s");
    let all = [Unanswered::TooLong, Unanswered::NotTaken, Unanswered::NoReply, Unanswered::Restarted].map(unanswered);
    for (i, d) in all.iter().enumerate() {
        assert!(!d.is_empty() && !all[..i].contains(d), "{d}");
    }
}

#[test]
fn ble_scan_takes_seconds_then_an_interval_and_window_in_ms() {
    use wrist_bluenrg2::console::parse_scan;
    use wrist_bluenrg2::wake::ble::Scan;
    assert_eq!(parse_scan(""), Some((10, None)));
    assert_eq!(parse_scan(" 5 "), Some((5, None)));
    assert_eq!(parse_scan("5 100 50"), Some((5, Some(Scan { interval: 160, window: 80 }))));
    // The Core Specification's ends: 2.5 ms (3 here) and 10.24 s.
    assert_eq!(parse_scan("1 3 3"), Some((1, Some(Scan { interval: 4, window: 4 }))));
    assert_eq!(parse_scan("10 10240 10240"), Some((10, Some(Scan { interval: 0x4000, window: 0x4000 }))));
    for bad in ["0", "11", "x", "-1", "5 100", "5 100 101", "5 2 2", "5 10241 50", "5 100 2", "5 100 50 1", "5 a 50", "256"] {
        assert_eq!(parse_scan(bad), None, "{bad:?}");
    }
}

#[test]
fn a_scan_prints_each_advertiser_and_kind_once_and_no_more_than_it_has_lines_for() {
    use bluenrg2::LeAdvEventKind;
    use wrist_bluenrg2::console::{Seen, SCAN_LINES};
    let at = |i: usize| Address { kind: AddrKind::RANDOM, addr: BdAddr::new([u8::try_from(i).unwrap(), 0, 0, 0, 0, 0xC0]) };
    let mut seen = Seen::default();
    assert!(seen.first(at(0), LeAdvEventKind::AdvInd));
    assert!(!seen.first(at(0), LeAdvEventKind::AdvInd));
    assert!(!seen.first(at(0), LeAdvEventKind::AdvNonconnInd), "an advertisement of another type is the same kind");
    assert!(seen.first(at(0), LeAdvEventKind::ScanRsp));
    assert!(!seen.first(at(0), LeAdvEventKind::ScanRsp));
    assert!(seen.first(Address { kind: AddrKind::PUBLIC, ..at(0) }, LeAdvEventKind::AdvInd), "the type is part of the address");
    for i in 1..SCAN_LINES - 2 {
        assert!(seen.first(at(i), LeAdvEventKind::AdvInd), "{i}");
    }
    assert_eq!(seen.printed(), SCAN_LINES);
    assert!(!seen.first(at(SCAN_LINES), LeAdvEventKind::AdvInd));
    // Nothing printed is forgotten to make room, so none prints twice.
    for i in 0..SCAN_LINES - 2 {
        assert!(!seen.first(at(i), LeAdvEventKind::AdvInd), "{i}");
    }
    assert_eq!(seen.printed(), SCAN_LINES);
}

#[test]
fn ble_scan_says_the_longest_it_takes() {
    use wrist_bluenrg2::console::{parse_scan, write_scan_usage, SCAN_MAX_S};
    let mut usage = String::new();
    write_scan_usage(&mut usage).unwrap();
    assert_eq!(usage, "ble scan [seconds, 1 to 10 [interval ms window ms]]");
    assert_eq!(parse_scan(&SCAN_MAX_S.to_string()), Some((SCAN_MAX_S, None)));
    assert_eq!(parse_scan(&(SCAN_MAX_S + 1).to_string()), None);
}
