//! The allocator against PM0257's own example and the refusals it predicts.

use wrist_ble::{Activities, AdvParams, Admitted, Anchor, CentralSlot, Change, ConnParams, Exclusion, Micros, Millis, ScanParams, SchedKind, Schedule};
use wrist_bluenrg2::{anchor, anchor_reading, native, Scheduler};

const MS: u64 = 1_000_000;

fn adv(units: u16) -> AdvParams {
    AdvParams { interval: wrist_ble::AdvInterval::new(units, units).unwrap(), admits: Some(wrist_ble::Admits::Anyone) }
}

/// An interval range in ms, quarters of a ms allowed; connection event length in 0.625 ms units.
fn link(min_ms: f32, max_ms: f32, ce: u16) -> ConnParams {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "small positive test values")]
    let u = |ms: f32| (ms / 1.25) as u16;
    ConnParams::new(u(min_ms), u(max_ms), 0, 3_200, ce).unwrap()
}

fn connect(a: &Activities, p: ConnParams) -> Result<Activities, SchedKind> {
    a.walk(&Scheduler, &[Change::Initiate(Some(p)), Change::Connected]).map_err(|(_, k)| k)
}

fn interval_ms(s: CentralSlot) -> f32 {
    f32::from(s.interval.as_u16()) * 1.25
}

#[test]
fn pm0257_figure_14_at_fixed_lengths() {
    let a = connect(&Activities::IDLE, link(100.0, 300.0, 32)).unwrap();
    assert_eq!(anchor(&a), Some(200 * MS));
    let a = connect(&a, link(250.0, 500.0, 80)).unwrap();
    let second = a.central[1].unwrap();
    assert_eq!(interval_ms(second), 400.0);
    let a = connect(&a, link(50.0, 150.0, 40)).unwrap();
    assert_eq!(anchor(&a), Some(100 * MS));
    assert_eq!(interval_ms(a.central[2].unwrap()), 100.0);
    let offsets: Vec<u32> = a.central.iter().flatten().map(|s| s.offset.0).collect();
    assert_eq!(offsets, [0, 21_500, 73_000]);
    // Slots of 20 and 50 ms with their guards leave 25.5 ms at offset 73: 26 ms does not fit.
    let b = connect(&Activities { central: [a.central[0], a.central[1], None, None, None, None, None, None], ..a }, link(50.0, 150.0, 42));
    assert_eq!(b, Err(SchedKind::LengthFailed));
}

/// PM0257 §4.2.2.
#[test]
fn a_slot_fits_a_gap_or_the_time_after_the_last() {
    let mut a = Activities::IDLE;
    for ce in [32, 80, 16] {
        a = connect(&a, link(100.0, 100.0, ce)).unwrap();
    }
    let a = a.walk(&Scheduler, &[Change::Close { slot: 1 }]).unwrap();
    assert_eq!(connect(&a, link(100.0, 100.0, 88)), Err(SchedKind::LengthFailed));
    let gap = connect(&a, link(100.0, 100.0, 80)).unwrap();
    assert_eq!(gap.central[1].map(|s| s.offset.0), Some(21_500));
    let after = connect(&a, link(100.0, 100.0, 16)).unwrap();
    assert_eq!(after.central[1].map(|s| s.offset.0), Some(21_500));
    let tail = connect(&gap, link(100.0, 100.0, 16)).unwrap();
    assert_eq!(tail.central[3].map(|s| s.offset.0), Some(84_500));
}

#[test]
fn a_slot_after_the_last_follows_the_latest_in_time() {
    let mut a = Activities::IDLE;
    for _ in 0..3 {
        a = connect(&a, link(100.0, 100.0, 16)).unwrap();
    }
    let a = a.walk(&Scheduler, &[Change::Close { slot: 1 }]).unwrap();
    let a = connect(&a, link(100.0, 100.0, 24)).unwrap();
    assert_eq!(a.central[1].map(|s| s.offset.0), Some(34_500));
    let a = connect(&a, link(100.0, 100.0, 24)).unwrap();
    assert_eq!(a.central[3].map(|s| s.offset.0), Some(51_000));
}

#[test]
fn a_retimed_link_may_keep_its_place() {
    let a = connect(&Activities::IDLE, link(35.0, 35.0, 4)).unwrap();
    let a = a.walk(&Scheduler, &[Change::Retime { slot: 0, params: link(35.0, 35.0, 8) }]).unwrap();
    assert_eq!(a.central[0].map(|s| (s.offset.0, s.ce_len.as_u16())), Some((0, 8)));
}

#[test]
fn a_link_beside_advertising_leaves_it_its_event() {
    let a = Activities { advertising: Some(adv(160)), ..Activities::IDLE };
    assert_eq!(connect(&a, link(105.0, 105.0, 140)), Err(SchedKind::LengthFailed));
    assert!(connect(&a, link(105.0, 105.0, 139)).is_ok());
}

/// PM0257 §4.2.2, case 3.
#[test]
fn a_shorter_anchor_holds_every_slot_already_placed() {
    let mut a = Activities::IDLE;
    for ce in [16, 160, 16] {
        a = connect(&a, link(200.0, 200.0, ce)).unwrap();
    }
    let a = a.walk(&Scheduler, &[Change::Close { slot: 1 }]).unwrap();
    assert_eq!(connect(&a, link(50.0, 100.0, 16)), Err(SchedKind::LengthFailed));
    let a = a.walk(&Scheduler, &[Change::Close { slot: 2 }]).unwrap();
    assert_eq!(anchor(&connect(&a, link(50.0, 100.0, 16)).unwrap()), Some(100 * MS));
}

#[test]
fn a_central_link_beside_advertising_takes_a_submultiple_of_it() {
    let at_100 = Activities { advertising: Some(adv(160)), ..Activities::IDLE };
    let a = connect(&at_100, link(30.0, 50.0, 4)).unwrap();
    assert_eq!(interval_ms(a.central[0].unwrap()), 35.0);
}

#[test]
fn refusals_beside_advertising_and_on_retiming() {
    let at_1022 = Activities { advertising: Some(adv(1636)), ..Activities::IDLE };
    assert_eq!(connect(&at_1022, link(400.0, 500.0, 4)), Err(SchedKind::NewIntervalFailed));

    let at_420 = connect(&Activities::IDLE, link(420.0, 420.0, 4)).unwrap();
    assert_eq!(Scheduler.admit(&at_420, &Change::Advertise(Some(adv(1636)))), Err(SchedKind::IntervalTooLarge));

    let at_500 = connect(&Activities::IDLE, link(500.0, 500.0, 4)).unwrap();
    assert!(Scheduler.admit(&at_500, &Change::Advertise(Some(adv(1592)))).is_ok());
    let at_35 = connect(&Activities::IDLE, link(35.0, 35.0, 4)).unwrap();
    assert!(Scheduler.admit(&at_35, &Change::Advertise(Some(adv(160)))).is_ok());

    let both = Activities { advertising: Some(adv(792)), ..at_500 };
    assert_eq!(both.walk(&Scheduler, &[Change::Retime { slot: 0, params: link(35.0, 35.0, 4) }]), Err((0, SchedKind::NewIntervalFailed)));
    let both = at_35.walk(&Scheduler, &[Change::Advertise(Some(adv(1560)))]).unwrap();
    assert_eq!(both.walk(&Scheduler, &[Change::Retime { slot: 0, params: link(500.0, 500.0, 4) }]), Err((0, SchedKind::IntervalTooLarge)));
    let alone = both.walk(&Scheduler, &[Change::Advertise(None), Change::Retime { slot: 0, params: link(500.0, 500.0, 4) }]).unwrap();
    assert_eq!(interval_ms(alone.central[0].unwrap()), 500.0);
}

#[test]
fn initiating_excludes_advertising_and_another_initiation() {
    let a = Activities { initiating: Some(link(50.0, 50.0, 4)), ..Activities::IDLE };
    let r = Scheduler.admit(&a, &Change::Advertise(Some(adv(1592))));
    assert_eq!(r, Err(SchedKind::Excluded(Exclusion::NoAdvertiseWhileInitiating)));
    assert_eq!(native(r.unwrap_err()), 0x0C);
    let r = Scheduler.admit(&a, &Change::Initiate(Some(link(50.0, 50.0, 4))));
    assert_eq!(r, Err(SchedKind::Excluded(Exclusion::NoInitiateWhileInitiating)));
    assert_eq!(native(r.unwrap_err()), 0x46);
    assert_eq!([SchedKind::NoSlot, SchedKind::NewIntervalFailed, SchedKind::IntervalTooLarge, SchedKind::LengthFailed].map(native), [0x82, 0x84, 0x85, 0x86]);
}

#[test]
fn a_sized_link_leaves_advertising_room() {
    let sized = connect(&Activities::IDLE, link(35.0, 35.0, 4)).unwrap();
    assert!(Scheduler.admit(&sized, &Change::Advertise(Some(adv(160)))).is_ok());
}

#[test]
fn a_short_link_beside_a_long_one_shortens_the_time_base() {
    let slow = connect(&Activities::IDLE, link(4000.0, 4000.0, 2)).unwrap();
    assert_eq!(anchor(&connect(&slow, link(10.0, 10.0, 2)).unwrap()), Some(10 * MS));
}

#[test]
fn closing_every_link_resets_the_time_base() {
    let a = connect(&Activities::IDLE, link(35.0, 35.0, 4)).unwrap();
    assert!(connect(&a, link(500.0, 500.0, 4)).is_err());
    let a = a.walk(&Scheduler, &[Change::Close { slot: 0 }]).unwrap();
    assert_eq!(anchor(&a), None);
    assert!(connect(&a, link(500.0, 500.0, 4)).is_ok());
}

#[test]
fn links_beyond_the_chips_count_are_refused() {
    let mut a = Activities { peripheral: 1, ..Activities::IDLE };
    for _ in 0..7 {
        a = connect(&a, link(50.0, 50.0, 2)).unwrap();
    }
    assert_eq!(connect(&a, link(50.0, 50.0, 2)), Err(SchedKind::NoSlot));
    let two = Activities { peripheral: 2, ..Activities::IDLE };
    assert_eq!(Scheduler.admit(&two, &Change::PeripheralUp), Err(SchedKind::NoSlot));
    assert_eq!(Scheduler.admit(&Activities { peripheral: 1, ..Activities::IDLE }, &Change::PeripheralUp), Ok(Admitted::AS_ASKED));
}

fn scan(units: u16) -> ScanParams {
    ScanParams { duty: wrist_ble::ScanDuty::new(units, units).unwrap(), active: false, duration: Millis::secs(5) }
}

#[test]
fn a_scan_runs_beside_a_link_but_never_beside_an_initiation() {
    let a = connect(&Activities::IDLE, link(500.0, 500.0, 4)).unwrap();
    assert_eq!(a.central[0].map(interval_ms), Some(500.0));
    let a = a.walk(&Scheduler, &[Change::Scan(Some(scan(16)))]).unwrap();
    assert_eq!(Scheduler.admit(&a, &Change::Initiate(Some(link(50.0, 50.0, 4)))), Err(SchedKind::Excluded(Exclusion::NoInitiateWhileScanning)));
    let initiating = Activities { initiating: Some(link(50.0, 50.0, 4)), ..Activities::IDLE };
    assert_eq!(Scheduler.admit(&initiating, &Change::Scan(Some(scan(32)))), Err(SchedKind::Excluded(Exclusion::NoScanWhileInitiating)));
    assert!(Scheduler.admit(&initiating, &Change::Scan(None)).is_ok());
}

#[test]
fn a_first_link_beside_advertising_takes_a_submultiple_of_it() {
    let a = Activities { advertising: Some(adv(792)), ..Activities::IDLE };
    let a = connect(&a, link(30.0, 50.0, 4)).unwrap();
    assert_eq!(interval_ms(a.central[0].unwrap()), 50.0);
}

#[test]
fn a_lone_link_retimes_once_a_scan_ends() {
    let a = connect(&Activities::IDLE, link(35.0, 35.0, 4)).unwrap();
    let retime = Change::Retime { slot: 0, params: link(500.0, 500.0, 4) };
    let scanning = Activities { scanning: Some(scan(160)), ..a };
    assert_eq!(scanning.walk(&Scheduler, &[retime]), Err((0, SchedKind::LengthFailed)));
    let a = scanning.walk(&Scheduler, &[Change::Scan(None), retime]).unwrap();
    assert_eq!(interval_ms(a.central[0].unwrap()), 500.0);
}

#[test]
fn a_phone_connecting_ends_advertising() {
    let a = Activities { advertising: Some(adv(160)), ..Activities::IDLE };
    let a = a.walk(&Scheduler, &[Change::PeripheralUp]).unwrap();
    assert_eq!((a.advertising, a.peripheral), (None, 1));
    assert!(connect(&a, link(50.0, 50.0, 4)).is_ok());
}

/// Each change to the radio and what the chip made of it: its status, and the period it then read
/// (HARDWARE.md).
#[test]
fn the_time_base_is_kept_until_nothing_runs() {
    let on = |i| Change::Advertise(Some(adv(i)));
    let listen = |i, w| Change::Scan(Some(duty(i, w)));
    let (stop, end, ok) = (Change::Advertise(None), Change::Scan(None), 0);
    let slow = Change::Retime { slot: 0, params: link(500.0, 500.0, 4) };
    let link = link(50.0, 50.0, 4);
    let (try_link, up, close) = (Change::Initiate(Some(link)), Change::Connected, Change::Close { slot: 0 });
    let cancel = Change::Initiate(None);
    let cells: [&[(Change, u16, u32)]; 17] = [
        &[(on(160), ok, 105_000), (listen(160, 144), ok, 105_000), (stop, ok, 105_000), (on(792), 0x85, 105_000), (end, ok, 0)],
        &[(on(160), ok, 105_000), (listen(160, 144), ok, 105_000), (stop, ok, 105_000), (on(1636), 0x85, 105_000), (end, ok, 0)],
        &[(on(1636), ok, 1_027_500), (listen(1636, 1473), ok, 1_027_500), (stop, ok, 1_027_500), (on(1592), 0x85, 1_027_500), (end, ok, 0)],
        &[(on(160), ok, 105_000), (listen(160, 144), ok, 105_000), (stop, ok, 105_000), (on(160), 0x86, 105_000), (end, ok, 0)],
        &[(on(160), ok, 105_000), (listen(80, 40), ok, 105_000), (stop, ok, 105_000), (on(152), 0x85, 105_000), (end, ok, 0)],
        &[(listen(80, 40), ok, 50_000), (on(152), ok, 50_000), (end, ok, 50_000), (stop, ok, 0), (on(160), ok, 105_000)],
        &[(listen(80, 40), ok, 50_000), (on(152), ok, 50_000), (stop, ok, 50_000), (end, ok, 0)],
        &[(listen(80, 40), ok, 50_000), (on(152), ok, 50_000), (end, ok, 50_000), (listen(320, 160), ok, 50_000), (end, ok, 50_000), (stop, ok, 0)],
        &[(listen(160, 144), ok, 100_000), (on(792), 0x86, 100_000), (end, ok, 0)],
        &[(listen(160, 144), ok, 100_000), (on(160), 0x85, 100_000), (end, ok, 0)],
        &[(on(792), ok, 500_000), (try_link, ok, 50_000), (up, ok, 50_000), (close, ok, 50_000), (stop, ok, 0)],
        &[(try_link, ok, 50_000), (up, ok, 50_000), (on(792), ok, 50_000), (close, ok, 50_000), (stop, ok, 0), (on(1592), ok, 1_000_000)],
        &[(try_link, ok, 50_000), (up, ok, 50_000), (listen(792, 713), ok, 50_000), (close, ok, 50_000), (on(1592), 0x86, 50_000), (end, ok, 0)],
        &[(on(792), ok, 500_000), (try_link, ok, 50_000), (cancel, ok, 50_000), (stop, ok, 0)],
        &[(try_link, ok, 50_000), (cancel, ok, 0)],
        &[(on(792), ok, 500_000), (try_link, ok, 50_000), (cancel, ok, 50_000), (listen(80, 40), ok, 50_000), (stop, ok, 50_000), (on(152), 0x86, 50_000), (end, ok, 0)],
        &[(try_link, ok, 50_000), (up, ok, 50_000), (slow, ok, 500_000), (close, ok, 0)],
    ];
    for (n, cell) in cells.iter().enumerate() {
        let mut a = Activities::IDLE;
        for (i, (change, status, period)) in cell.iter().enumerate() {
            let taken = a.walk(&Scheduler, &[*change]);
            assert_eq!(taken.map_or_else(|(_, kind)| native(kind), |_| ok), *status, "cell {n} step {i}");
            a = taken.unwrap_or(a);
            assert_eq!(anchor_reading(&a).map_or(0, |r| r.period.0), *period, "cell {n} step {i}");
        }
    }
}

/// A connection attempt sets the period as it starts and leaves it to whatever still runs
/// (HARDWARE.md).
#[test]
fn an_attempt_without_a_link_leaves_the_period_it_set() {
    let tried = [Change::Advertise(Some(adv(792))), Change::Initiate(Some(link(30.0, 200.0, 4))), Change::Initiate(None)];
    let a = Activities::IDLE.walk(&Scheduler, &tried).unwrap();
    assert_eq!(anchor(&a), Some(125 * MS));
    assert_eq!(connect(&a, link(50.0, 50.0, 4)), Err(SchedKind::NewIntervalFailed));
    assert_eq!(anchor(&a.walk(&Scheduler, &[Change::Advertise(None)]).unwrap()), None);
}

#[test]
fn a_lone_link_retimed_during_an_attempt_keeps_the_period_it_set() {
    let a = connect(&Activities::IDLE, link(500.0, 500.0, 4)).unwrap();
    let a = a.walk(&Scheduler, &[Change::Initiate(Some(link(50.0, 50.0, 4))), Change::Retime { slot: 0, params: link(250.0, 250.0, 4) }]).unwrap();
    assert_eq!(anchor(&a), Some(50 * MS));
}

/// As measured on the watch (HARDWARE.md).
#[test]
fn advertising_off_a_scans_interval_is_too_large_shorter_or_longer() {
    let longer = Activities { scanning: Some(scan(160)), ..Activities::IDLE };
    assert_eq!(Scheduler.admit(&longer, &Change::Advertise(Some(adv(160)))), Err(SchedKind::IntervalTooLarge));
    let shorter = Activities { scanning: Some(scan(1600)), ..Activities::IDLE };
    assert_eq!(Scheduler.admit(&shorter, &Change::Advertise(Some(adv(160)))), Err(SchedKind::IntervalTooLarge));
}

/// Advertising first, a link made at 50 ms and re-timed to 500 ms keeps a 50 ms anchor, and
/// advertising off it is too large, shorter or longer (HARDWARE.md).
#[test]
fn advertising_off_a_links_anchor_is_too_large_shorter_or_longer() {
    let a = Activities::IDLE.walk(&Scheduler, &[Change::Advertise(Some(adv(792)))]).unwrap();
    let a = connect(&a, link(50.0, 50.0, 4)).unwrap();
    let a = a.walk(&Scheduler, &[Change::Retime { slot: 0, params: link(500.0, 500.0, 4) }, Change::Advertise(None)]).unwrap();
    assert_eq!(anchor(&a), Some(50 * MS));
    for (units, want) in [
        (48, Err(SchedKind::IntervalTooLarge)),
        (32, Err(SchedKind::IntervalTooLarge)),
        (160, Err(SchedKind::IntervalTooLarge)),
        (152, Ok(())),
        (792, Ok(())),
    ] {
        assert_eq!(Scheduler.admit(&a, &Change::Advertise(Some(adv(units)))).map(|_| ()), want, "{units}");
    }
}

/// Closing one link leaves the time base as it was (PM0257 §4.3), so the period stays the
/// one the closed link set.
#[test]
fn closing_one_link_keeps_the_anchor_it_set() {
    let mut a = Activities::IDLE;
    for (min, max, ce) in [(100.0, 300.0, 32), (250.0, 500.0, 80), (50.0, 150.0, 40)] {
        a = connect(&a, link(min, max, ce)).unwrap();
    }
    let a = a.walk(&Scheduler, &[Change::Close { slot: 2 }]).unwrap();
    assert_eq!(anchor(&a), Some(100 * MS));
}

/// The chip holds eight links in all, the phone's among them (PM0257 §4.4).
#[test]
fn a_phone_beside_seven_centrals_is_the_ninth_link_refused() {
    let mut a = Activities { peripheral: 1, ..Activities::IDLE };
    for _ in 0..7 {
        a = connect(&a, link(50.0, 50.0, 2)).unwrap();
    }
    assert_eq!(Scheduler.admit(&a, &Change::PeripheralUp), Err(SchedKind::NoSlot));
    let mut a = Activities::IDLE;
    for _ in 0..8 {
        a = connect(&a, link(50.0, 50.0, 2)).unwrap();
    }
    assert_eq!(Scheduler.admit(&a, &Change::PeripheralUp), Err(SchedKind::NoSlot));
}

/// PM0257 §4.2.2, case 3: a shorter anchor keeps a slot that ends with its guard exactly at the
/// new period, and a link fits the gap before it.
#[test]
fn a_slot_ending_with_its_guard_at_the_period_still_fits() {
    let mut a = Activities::IDLE;
    // 148 slots of 0.625 ms and five guards of 1.5 ms: 100 ms exactly.
    for ce in [30, 30, 30, 30, 28] {
        a = connect(&a, link(200.0, 200.0, ce)).unwrap();
    }
    let a = a.walk(&Scheduler, &[Change::Close { slot: 1 }]).unwrap();
    let b = connect(&a, link(50.0, 100.0, 30)).unwrap();
    assert_eq!(anchor(&b), Some(100 * MS));
    assert_eq!(b.central[1].map(|s| s.offset.0), Some(20_250));
}

/// A link's interval is a whole number of 1.25 ms (Core Specification Vol 6 Part B §4.5.1), so a
/// period that is not (advertising at 161 × 0.625 ms + 5 ms is 105.625 ms) is never one.
#[test]
fn a_period_off_the_interval_grid_is_never_a_links_interval() {
    let a = Activities { advertising: Some(adv(161)), ..Activities::IDLE };
    // Which code the chip gives for a range holding the period is unmeasured.
    assert!(connect(&a, link(100.0, 110.0, 4)).is_err());
    // §4.2.2: a multiple of it can be.
    let b = connect(&a, link(200.0, 250.0, 4)).unwrap().central[0].unwrap();
    assert_eq!(interval_ms(b), 211.25);
    // A submultiple must be on the grid too: 1027.5 ms / 4 = 256.875 ms is not.
    let at_1022 = Activities { advertising: Some(adv(1636)), ..Activities::IDLE };
    assert_eq!(Scheduler.admit(&at_1022, &Change::Initiate(Some(link(250.0, 260.0, 4)))), Err(SchedKind::NewIntervalFailed));
}

fn duty(interval: u16, window: u16) -> ScanParams {
    ScanParams { duty: wrist_ble::ScanDuty::new(interval, window).unwrap(), ..scan(interval) }
}

fn reading(period_us: u32, free_us: u32) -> Anchor {
    Anchor { period: Micros(period_us), max_free_slot: Micros(free_us) }
}

/// A scan alone sets the period to its own interval (HARDWARE.md).
#[test]
fn a_scan_alone_reads_its_own_interval() {
    let alone = |s| anchor_reading(&Activities { scanning: Some(s), ..Activities::IDLE });
    assert_eq!(alone(duty(320, 160)), Some(reading(200_000, 96_875)));
    assert_eq!(alone(duty(80, 40)), Some(reading(50_000, 21_875)));
    assert_eq!(alone(duty(160, 160)), Some(reading(100_000, 0)));
    assert_eq!(anchor_reading(&Activities::IDLE), None);
}

/// The period advertising's and the free slot no more than the chip's, as measured on the watch
/// (HARDWARE.md).
#[test]
fn a_scan_beside_advertising_keeps_its_anchor_and_takes_room() {
    for (units, period, scans) in [
        (160, 105_000, [((160, 144), 0), ((320, 160), 35_625), ((80, 40), 60_625), ((1600, 160), 35_625)]),
        (1636, 1_027_500, [((1636, 1473), 87_500), ((320, 160), 908_125), ((80, 40), 983_125), ((1600, 160), 908_125)]),
    ] {
        let advertising = Activities { advertising: Some(adv(units)), ..Activities::IDLE };
        for ((interval, window), chip) in scans {
            let a = anchor_reading(&Activities { scanning: Some(duty(interval, window)), ..advertising }).unwrap();
            assert_eq!(a.period.0, period, "{units} {interval}");
            assert!(a.max_free_slot.0 <= chip, "{units} {interval}");
        }
    }
    let cable = Activities { advertising: Some(adv(160)), scanning: Some(duty(160, 144)), ..Activities::IDLE };
    assert_eq!(anchor_reading(&cable), Some(reading(105_000, 0)));
}

/// A scan beside a strap's link is taken, keeps its anchor, and takes the room advertising and a
/// re-time need until it ends (HARDWARE.md).
#[test]
fn a_scan_beside_a_central_link_takes_its_room() {
    let strap = Activities::IDLE.walk(&Scheduler, &[Change::Advertise(Some(adv(792)))]).unwrap();
    let strap = connect(&strap, link(50.0, 50.0, 4)).unwrap();
    let strap = strap.walk(&Scheduler, &[Change::Retime { slot: 0, params: link(500.0, 500.0, 4) }]).unwrap();
    assert_eq!(anchor_reading(&strap), Some(reading(50_000, 28_125)));
    for ((interval, window), chip) in [((792, 713), 0), ((320, 160), 1_250), ((80, 40), 1_250), ((1600, 160), 1_250)] {
        let scan = Change::Scan(Some(duty(interval, window)));
        let a = strap.walk(&Scheduler, &[scan]).unwrap();
        let read = anchor_reading(&a).unwrap();
        assert_eq!(read.period.0, 50_000);
        assert!(read.max_free_slot.0 <= chip, "{interval}");
        assert_eq!(Scheduler.admit(&a, &Change::Advertise(Some(adv(1592)))), Err(SchedKind::LengthFailed));
        assert_eq!(a.walk(&Scheduler, &[Change::Retime { slot: 0, params: link(50.0, 50.0, 4) }]), Err((0, SchedKind::LengthFailed)));
        let ended = a.walk(&Scheduler, &[Change::Scan(None)]).unwrap();
        assert_eq!(anchor_reading(&ended), Some(reading(50_000, 28_125)));
        assert!(Scheduler.admit(&ended, &Change::Advertise(Some(adv(1592)))).is_ok());
    }
}

/// New advertising replaces the old rather than joining its period.
#[test]
fn advertising_retimed_alone_takes_any_interval() {
    let cable = Activities { advertising: Some(adv(160)), ..Activities::IDLE };
    assert!(Scheduler.admit(&cable, &Change::Advertise(Some(adv(1636)))).is_ok());
}

/// The free slot read, the room advertising is admitted to and the room a link joins are one
/// answer, in whole slots.
#[test]
fn the_three_answers_agree() {
    let a = connect(&Activities::IDLE, link(100.0, 100.0, 64)).unwrap();
    let a = connect(&a, link(100.0, 100.0, 65)).unwrap();
    assert_eq!(anchor_reading(&a), Some(reading(100_000, 14_375)));
    assert_eq!(Scheduler.admit(&a, &Change::Advertise(Some(adv(792)))), Err(SchedKind::LengthFailed));
    assert!(connect(&a, link(100.0, 100.0, 23)).is_ok());
    assert_eq!(connect(&a, link(100.0, 100.0, 24)), Err(SchedKind::LengthFailed));

    let roomier = connect(&Activities::IDLE, link(100.0, 100.0, 64)).unwrap();
    let roomier = connect(&roomier, link(100.0, 100.0, 64)).unwrap();
    assert_eq!(anchor_reading(&roomier), Some(reading(100_000, 15_000)));
    assert!(Scheduler.admit(&roomier, &Change::Advertise(Some(adv(792)))).is_ok());
}

#[test]
fn connectable_advertising_requires_a_peripheral_slot() {
    let limited = SchedKind::Excluded(Exclusion::NoConnectableAdvertisingWithoutPeripheralSlot);
    let connectable = Change::Advertise(Some(adv(160)));
    let broadcast = Change::Advertise(Some(AdvParams { admits: None, ..adv(160) }));
    for peripheral in [0, 1] {
        let activity = Activities { peripheral, ..Activities::IDLE };
        assert!(Scheduler.admit(&activity, &connectable).is_ok());
        assert_eq!(Scheduler.admit(&activity, &Change::PeripheralUp), Ok(Admitted::AS_ASKED));
    }
    let limit = Activities { peripheral: 2, ..Activities::IDLE };
    let mut full = Activities { peripheral: 1, ..Activities::IDLE };
    for _ in 0..7 {
        full = connect(&full, link(105.0, 105.0, 4)).unwrap();
    }
    for activity in [limit, full] {
        assert_eq!(Scheduler.admit(&activity, &connectable), Err(limited));
        assert!(Scheduler.admit(&activity, &broadcast).is_ok());
        assert_eq!(Scheduler.admit(&activity, &Change::PeripheralUp), Err(SchedKind::NoSlot));
    }
    assert_eq!(native(limited), 0x0C);
}

/// HARDWARE.md: six and seven links beside advertising every 100 ms, and eight.
#[test]
fn advertising_holds_the_last_links_place_against_a_link_out_but_not_one_in() {
    let out = Change::Initiate(Some(link(105.0, 105.0, 4)));
    let connectable = Change::Advertise(Some(adv(160)));
    let mut six = Activities { peripheral: 1, ..Activities::IDLE };
    for _ in 0..5 {
        six = connect(&six, link(105.0, 105.0, 4)).unwrap();
    }
    let seven = connect(&six, link(105.0, 105.0, 4)).unwrap();
    let eight = connect(&seven, link(105.0, 105.0, 4)).unwrap();

    let beside = connect(&six.walk(&Scheduler, &[connectable]).unwrap(), link(105.0, 105.0, 4)).unwrap();
    assert!(beside.advertising.is_some(), "the seventh forms and advertising runs on");

    let held = SchedKind::Excluded(Exclusion::NoInitiateInAdvertisingsPlace);
    for full in [beside, seven.walk(&Scheduler, &[connectable]).unwrap()] {
        assert_eq!(Scheduler.admit(&full, &out), Err(held));
        assert_eq!(Scheduler.admit(&full, &Change::PeripheralUp), Ok(Admitted::AS_ASKED));
    }
    assert_eq!(native(held), 0x41);
    assert!(Scheduler.admit(&seven, &out).is_ok());

    assert_eq!(Scheduler.admit(&eight, &out), Err(SchedKind::NoSlot));
    assert_eq!(Scheduler.admit(&eight, &connectable), Err(SchedKind::Excluded(Exclusion::NoConnectableAdvertisingWithoutPeripheralSlot)));
}

#[test]
fn the_first_wide_range_uses_the_advertising_anchor_when_one_exists() {
    let params = link(30.0, 200.0, 4);
    for (advertising, interval) in [(None, 115.0), (Some(adv(1636)), 171.25)] {
        let start = Activities { advertising, ..Activities::IDLE };
        let linked = connect(&start, params).unwrap();
        assert_eq!(interval_ms(linked.central[0].unwrap()), interval);
    }
}

#[test]
fn retiming_a_lone_link_beside_advertising_keeps_its_anchor() {
    let linked = connect(&Activities::IDLE, link(35.0, 35.0, 4)).unwrap();
    let retimed = linked
        .walk(&Scheduler, &[Change::Advertise(Some(adv(1560))), Change::Retime { slot: 0, params: link(490.0, 490.0, 4) }])
        .unwrap();
    assert_eq!(anchor(&retimed), Some(35 * MS));
    assert_eq!(interval_ms(retimed.central[0].unwrap()), 490.0);
}
