//! The watch's GATT server: the console where RX and TX say it is, the battery where Battery
//! Level says it is, and each service named.

use wrist_ble::policy::goals::{Goals, PhoneGoal, Power};
use wrist_ble::Lost;
use wrist_ble::{Cccd, CharDecl, ConnHandle, Instant, RadioEvent, ServerTable, ServiceDecl, WriteAt};
use wrist_bluenrg2::shadow::Shadow;
use gatt_values::battery::Level;
use wrist_bluenrg2::gatt::{Handles, FIRST_HANDLE};
use gatt_values::current_time::{CurrentTime, DateTime, Invalid};
use wrist_bluenrg2::wake::ble::server::{device_information, services, console_use, time_set, Battery, Changed, Subscription, TimeSet, BATTERY, BATTERY_LEVEL, CONSOLE, CURRENT_TIME_VALUE, LOCAL_TIME, RX, TX};
use wrist_bluenrg2::wake::ble::Transfer;
use wrist_bluenrg2::bonds::Listing;
use wrist_bluenrg2::INFO;
use bluenrg2::{AddrKind, Address, BdAddr};

static DIS: [CharDecl; 3] = device_information(b"0123456789ab");
static SERVICES: [ServiceDecl; 5] = services(&DIS);

#[test]
fn rx_and_tx_are_the_consoles_characteristics_in_the_table() {
    let table = ServerTable { services: &SERVICES };
    assert_eq!(table.get(RX), Some(&CONSOLE.chars[0]));
    assert_eq!(table.get(TX), Some(&CONSOLE.chars[1]));
}

#[test]
fn battery_level_is_the_battery_services_characteristic_in_the_table() {
    let table = ServerTable { services: &SERVICES };
    assert_eq!(table.get(BATTERY_LEVEL), Some(&BATTERY.chars[0]));
    assert_eq!(BATTERY.uuid, wrist_ble::BluetoothUuid::from_u16(0x180F));
    assert_eq!(BATTERY.chars[0].uuid, wrist_ble::BluetoothUuid::from_u16(0x2A19));
}

fn level(percent: u8) -> Level {
    Level::new(percent).unwrap()
}

fn battery_update(b: Battery, percent: u8, transfer: Transfer) -> Option<(u16, Vec<u8>)> {
    let h = Handles::expected(&ServerTable { services: &SERVICES }, FIRST_HANDLE).unwrap();
    b.update(level(percent), &h, transfer).map(|c| (c.opcode, c.params().to_vec()))
}

#[test]
fn battery_level_is_written_until_the_chip_takes_it() {
    let mut b = Battery::default();
    let write = |percent| Some((0xFD06, vec![25, 0, 26, 0, 0, 1, percent]));
    assert_eq!(battery_update(b, 57, Transfer::None), write(57), "the chip starts empty");
    assert_eq!(battery_update(b, 57, Transfer::None), write(57), "a write not taken is written again");
    b.took(level(57));
    assert_eq!(battery_update(b, 57, Transfer::None), None);
    assert_eq!(battery_update(b, 56, Transfer::None), write(56));
}

#[test]
fn battery_level_waits_through_an_image_transfer() {
    assert_eq!(battery_update(Battery::default(), 57, Transfer::Claimed), None);
    assert_eq!(battery_update(Battery::default(), 57, Transfer::Started), None);
}

#[test]
fn battery_level_needs_the_server() {
    assert_eq!(Battery::default().update(level(57), &Handles::default(), Transfer::None), None);
}

#[test]
fn the_console_is_used_by_writing_rx_or_subscribing_to_tx_and_not_by_the_battery() {
    let link = ConnHandle::new(0x0801);
    let write = |attr| RadioEvent::ServerWrite { link, attr, offset: 0, more: false, data: wrist_ble::Payload::new(b"x").unwrap() };
    let subscribe = |attr| RadioEvent::ServerSubscribe { link, attr, cccd: Cccd::Notify };
    assert_eq!(console_use(&write(RX)), Some(link));
    assert_eq!(console_use(&subscribe(TX)), Some(link));
    assert_eq!(console_use(&subscribe(BATTERY_LEVEL)), None);
    assert_eq!(console_use(&write(BATTERY_LEVEL)), None);
}

#[test]
fn each_service_has_the_name_a_failed_start_gives_it() {
    assert_eq!(SERVICES.map(|s| s.name), ["Device Information", "console", "battery", "current time", "sync"]);
}

const BOOTED: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x01];

fn connected(handle: u8) -> [u8; 22] {
    [0x04, 0x3E, 0x13, 0x01, 0x00, handle, 0x08, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0x24, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00]
}

fn encrypted(handle: u8) -> [u8; 7] {
    [0x04, 0x08, 0x04, 0x00, handle, 0x08, 0x01]
}

fn disconnected(handle: u8) -> [u8; 7] {
    [0x04, 0x05, 0x04, 0x00, handle, 0x08, 0x13]
}

fn up() -> Shadow<()> {
    let goals = Goals { radio_on: true, phone: PhoneGoal { discoverable: true, beside: false, link: Power::Cable }, power: Power::Cable, ..Goals::OFF };
    let mut s = Shadow::new(INFO, goals, ());
    s.set_goals(Instant(0), goals);
    s.boot(Instant(100), BOOTED);
    s.command(Instant(100), 0xFC83, &[0x00, 0xA0, 0x00, 0xA0, 0x00]);
    s
}


#[test]
fn the_descriptor_is_read_once_each_encrypted_link() {
    let (first, second) = (ConnHandle::new(0x0801), ConnHandle::new(0x0802));
    let (mut s, mut sub) = (up(), Subscription::default());
    s.event(Instant(200), &connected(0x01));
    assert_eq!(sub.due(s.state()), None, "not before encryption");
    s.event(Instant(300), &encrypted(0x01));
    assert_eq!(sub.due(s.state()), Some(first));
    assert_eq!(sub.due(s.state()), None);
    s.event(Instant(400), &disconnected(0x01));
    s.event(Instant(500), &connected(0x02));
    s.event(Instant(600), &encrypted(0x02));
    assert_eq!(sub.due(s.state()), Some(second));
}

fn subscribe(link: ConnHandle, cccd: Cccd) -> RadioEvent {
    RadioEvent::ServerSubscribe { link, attr: TX, cccd }
}

#[test]
fn the_console_is_the_encrypted_phone_links_subscription_by_write_or_bond() {
    let (first, second) = (ConnHandle::new(0x0801), ConnHandle::new(0x0802));
    let (mut s, mut sub) = (up(), Subscription::default());
    s.event(Instant(200), &connected(0x01));
    sub.saw(s.state(), &subscribe(first, Cccd::Notify));
    assert!(!sub.mirror(s.state()), "subscribed, not yet encrypted");
    s.event(Instant(300), &encrypted(0x01));
    assert!(sub.mirror(s.state()));
    sub.saw(s.state(), &subscribe(first, Cccd::Off));
    assert!(!sub.mirror(s.state()));
    sub.saw(s.state(), &subscribe(second, Cccd::Notify));
    assert!(!sub.mirror(s.state()), "another link's write");
    sub.saw(s.state(), &RadioEvent::ServerSubscribe { link: first, attr: RX, cccd: Cccd::Notify });
    assert!(!sub.mirror(s.state()), "another attribute's");
    sub.read(s.state(), first, Some(Cccd::Notify));
    assert!(!sub.mirror(s.state()), "a read not asked for");
    assert_eq!(sub.due(s.state()), Some(first));
    sub.read(s.state(), second, Some(Cccd::Notify));
    assert!(!sub.mirror(s.state()), "another link's descriptor");
    sub.read(s.state(), first, Some(Cccd::Notify));
    assert!(sub.mirror(s.state()), "the bond's");
    s.event(Instant(400), &disconnected(0x01));
    assert!(!sub.mirror(s.state()));
    s.event(Instant(500), &connected(0x02));
    s.event(Instant(600), &encrypted(0x02));
    assert_eq!(sub.due(s.state()), Some(second));
    sub.read(s.state(), first, Some(Cccd::Notify));
    assert!(!sub.mirror(s.state()), "an old link's read is not the new link's");
}

#[test]
fn a_read_that_fails_is_asked_again_a_few_times() {
    let link = ConnHandle::new(0x0801);
    let (mut s, mut sub) = (up(), Subscription::default());
    s.event(Instant(200), &connected(0x01));
    s.event(Instant(300), &encrypted(0x01));
    for _ in 0..2 {
        assert_eq!(sub.due(s.state()), Some(link));
        assert_eq!(sub.due(s.state()), None, "one read at a time");
        sub.read(s.state(), link, None);
    }
    assert_eq!(sub.due(s.state()), Some(link));
    sub.read(s.state(), link, Some(Cccd::Notify));
    assert!(sub.mirror(s.state()));
    assert_eq!(sub.due(s.state()), None);

    s.event(Instant(400), &disconnected(0x01));
    s.event(Instant(500), &connected(0x02));
    s.event(Instant(600), &encrypted(0x02));
    let link = ConnHandle::new(0x0802);
    for _ in 0..3 {
        assert_eq!(sub.due(s.state()), Some(link));
        sub.read(s.state(), link, None);
    }
    assert_eq!(sub.due(s.state()), None, "a chip that never answers is not asked for ever");
}

#[test]
fn events_lost_have_the_descriptor_read_again() {
    let link = ConnHandle::new(0x0801);
    let (mut s, mut sub) = (up(), Subscription::default());
    s.event(Instant(200), &connected(0x01));
    s.event(Instant(300), &encrypted(0x01));
    assert_eq!(sub.due(s.state()), Some(link));
    sub.read(s.state(), link, Some(Cccd::Off));
    assert_eq!(sub.due(s.state()), None);
    sub.saw(s.state(), &RadioEvent::EventsLost(Lost::Driver));
    assert_eq!(sub.due(s.state()), Some(link), "a write may have been among them");
    sub.read(s.state(), link, Some(Cccd::Notify));
    assert!(sub.mirror(s.state()));
}

/// A chip that restarts gives its first link the first handle again: that link is a new one.
#[test]
fn a_link_on_a_handle_given_again_after_a_restart_is_new() {
    let first = ConnHandle::new(0x0801);
    let (mut s, mut sub) = (up(), Subscription::default());
    s.event(Instant(200), &connected(0x01));
    s.event(Instant(300), &encrypted(0x01));
    assert_eq!(sub.due(s.state()), Some(first));
    sub.read(s.state(), first, Some(Cccd::Notify));
    assert!(sub.mirror(s.state()));
    s.boot(Instant(1_000), &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05]);
    s.event(Instant(2_000), &connected(0x01));
    s.event(Instant(2_100), &encrypted(0x01));
    assert!(!sub.mirror(s.state()));
    assert_eq!(sub.due(s.state()), Some(first));
}

/// A write handed out after the read's reply, in the same drain, is newer than the read.
#[test]
fn a_write_after_the_reads_reply_outlives_the_read() {
    let link = ConnHandle::new(0x0801);
    for (write, bond) in [(Cccd::Notify, Cccd::Off), (Cccd::Off, Cccd::Notify)] {
        let (mut s, mut sub) = (up(), Subscription::default());
        s.event(Instant(200), &connected(0x01));
        s.event(Instant(300), &encrypted(0x01));
        assert_eq!(sub.due(s.state()), Some(link));
        sub.saw(s.state(), &subscribe(link, write));
        sub.read(s.state(), link, Some(bond));
        assert_eq!(sub.mirror(s.state()), write == Cccd::Notify, "the phone last wrote {write:?}");
    }
}

#[test]
fn events_lost_while_the_read_is_asked_have_it_read_again() {
    let link = ConnHandle::new(0x0801);
    let (mut s, mut sub) = (up(), Subscription::default());
    s.event(Instant(200), &connected(0x01));
    s.event(Instant(300), &encrypted(0x01));
    assert_eq!(sub.due(s.state()), Some(link));
    sub.saw(s.state(), &RadioEvent::EventsLost(Lost::Driver));
    sub.read(s.state(), link, Some(Cccd::Off));
    assert_eq!(sub.due(s.state()), Some(link), "a write may have been among them");
}

/// The console is one central's, the one linked longest: another's write of the descriptor is not
/// its subscription, and when the first leaves the console is the other's, as the chip holds it.
#[test]
fn the_console_is_the_central_linked_longest_and_the_next_ones_when_it_leaves() {
    let (first, second) = (ConnHandle::new(0x0801), ConnHandle::new(0x0802));
    let (mut s, mut sub) = (up(), Subscription::default());
    s.event(Instant(200), &connected(0x01));
    s.event(Instant(300), &encrypted(0x01));
    s.event(Instant(400), &connected(0x02));
    s.event(Instant(500), &encrypted(0x02));
    assert_eq!(sub.due(s.state()), Some(first));
    sub.read(s.state(), first, Some(Cccd::Notify));
    assert!(sub.mirror(s.state()));
    sub.saw(s.state(), &subscribe(second, Cccd::Off));
    assert!(sub.mirror(s.state()), "the second central's write");
    assert_eq!(sub.due(s.state()), None);
    s.event(Instant(600), &disconnected(0x01));
    assert!(!sub.mirror(s.state()), "the first central's subscription went with its link");
    assert_eq!(sub.due(s.state()), Some(second));
    sub.read(s.state(), second, Some(Cccd::Notify));
    assert!(sub.mirror(s.state()));
}

#[test]
fn a_time_written_whole_is_asked_of_the_clock_and_anything_else_refused() {
    // 2026-12-24 01:02:03, a Thursday, set by hand.
    let bytes = [0xEA, 0x07, 12, 24, 1, 2, 3, 4, 0, 0x01];
    let Some(Ok(TimeSet::Local(CurrentTime { time, .. }))) = time_set(CURRENT_TIME_VALUE, WriteAt::Value, &bytes) else { panic!() };
    assert_eq!(time, DateTime::new(2026, 12, 24, 1, 2, 3).unwrap());
    assert_eq!(time_set(CURRENT_TIME_VALUE, WriteAt::Value, &bytes[..9]), Some(Err(Invalid::Length)));
    assert_eq!(time_set(CURRENT_TIME_VALUE, WriteAt::Queued, &bytes), Some(Err(Invalid::Length)), "a piece of a long write");
    assert_eq!(time_set(CURRENT_TIME_VALUE, WriteAt::Value, &[0xEA, 0x07, 2, 30, 1, 2, 3, 0, 0, 0]), Some(Err(Invalid::Field)));
    assert_eq!(time_set(RX, WriteAt::Value, &bytes), None);
}

#[test]
fn a_zone_written_is_its_offset_with_daylight_saving_if_both_are_known() {
    assert_eq!(time_set(LOCAL_TIME, WriteAt::Value, &[0xEC, 4]), Some(Ok(TimeSet::Offset(-240))), "UTC-5:00 and an hour of daylight saving");
    assert_eq!(time_set(LOCAL_TIME, WriteAt::Value, &[22, 0]), Some(Ok(TimeSet::Offset(330))));
    assert_eq!(time_set(LOCAL_TIME, WriteAt::Value, &[0x80, 0]), Some(Err(Invalid::Unknown)));
    assert_eq!(time_set(LOCAL_TIME, WriteAt::Value, &[0, 0xFF]), Some(Err(Invalid::Unknown)));
    assert_eq!(time_set(LOCAL_TIME, WriteAt::Value, &[56, 4]), Some(Ok(TimeSet::Offset(900))), "UTC+15:00, which no zone is");
    assert_eq!(time_set(LOCAL_TIME, WriteAt::Value, &[56, 0]), Some(Ok(TimeSet::Offset(840))));
}

fn bonds(addrs: &[u8]) -> Listing {
    let mut params = vec![u8::try_from(addrs.len()).unwrap()];
    for &a in addrs {
        params.extend([0, a, 0, 0, 0, 0, 0]);
    }
    Listing::new(&params)
}

fn bond(a: u8) -> Address {
    Address { kind: AddrKind::PUBLIC, addr: BdAddr([a, 0, 0, 0, 0, 0]) }
}

fn unknown(_: ConnHandle) -> Option<Address> {
    None
}

/// A link up and encrypted.
fn secure(s: &mut Shadow<()>, at: u64, handle: u8) {
    s.event(Instant(at), &connected(handle));
    s.event(Instant(at + 100), &encrypted(handle));
}

/// `link` indicated, taken by the chip and confirmed.
fn confirm(changed: &mut Changed, s: &Shadow<()>, link: ConnHandle) {
    changed.sent(s.state(), link);
    changed.confirmed(s.state(), link);
}

#[test]
fn service_changed_is_owed_only_for_a_table_other_than_the_one_stored() {
    let mut s = up();
    secure(&mut s, 200, 0x01);
    assert_eq!(Changed::new(7, 7).due(s.state(), unknown), None);
    assert_eq!(Changed::new(0, 7).due(s.state(), unknown), Some(ConnHandle::new(0x0801)));
}

#[test]
fn service_changed_goes_once_to_each_encrypted_link() {
    let (first, second) = (ConnHandle::new(0x0801), ConnHandle::new(0x0802));
    let (mut s, mut changed) = (up(), Changed::new(0, 7));
    s.event(Instant(200), &connected(0x01));
    assert_eq!(changed.due(s.state(), unknown), None, "not before encryption");
    s.event(Instant(300), &encrypted(0x01));
    assert_eq!(changed.due(s.state(), unknown), Some(first));
    assert_eq!(changed.due(s.state(), unknown), None);
    secure(&mut s, 400, 0x02);
    assert_eq!(changed.due(s.state(), unknown), Some(second));
    confirm(&mut changed, &s, second);
    assert_eq!(changed.due(s.state(), unknown), None, "confirmed, the link is not indicated again");
    s.event(Instant(600), &disconnected(0x01));
    secure(&mut s, 700, 0x01);
    assert_eq!(changed.due(s.state(), unknown), Some(first), "the same handle again is another link");
}

#[test]
fn a_bond_that_confirmed_is_not_indicated_again() {
    let link = ConnHandle::new(0x0801);
    let (mut s, mut changed) = (up(), Changed::new(0, 7));
    let pixel = |_: ConnHandle| Some(bond(1));
    secure(&mut s, 200, 0x01);
    assert_eq!(changed.due(s.state(), pixel), Some(link));
    s.event(Instant(400), &disconnected(0x01));
    secure(&mut s, 500, 0x01);
    assert_eq!(changed.due(s.state(), pixel), Some(link), "not confirmed");
    confirm(&mut changed, &s, link);
    assert!(!changed.settled(Some(&bonds(&[1, 2]))));
    s.event(Instant(700), &disconnected(0x01));
    secure(&mut s, 800, 0x01);
    assert_eq!(changed.due(s.state(), pixel), None, "confirmed, though another bond is yet to");
}

#[test]
fn only_a_confirmation_of_an_indication_the_chip_took_counts() {
    let link = ConnHandle::new(0x0801);
    let (mut s, mut changed) = (up(), Changed::new(0, 7));
    let listed = bonds(&[1]);
    let pixel = |_: ConnHandle| Some(bond(1));
    s.event(Instant(200), &connected(0x01));
    changed.confirmed(s.state(), link);
    s.event(Instant(300), &encrypted(0x01));
    assert_eq!(changed.due(s.state(), pixel), Some(link));
    changed.confirmed(s.state(), link);
    assert!(!changed.settled(Some(&listed)), "the chip's own, ours refused");
    s.event(Instant(400), &disconnected(0x01));
    secure(&mut s, 500, 0x01);
    assert_eq!(changed.due(s.state(), pixel), Some(link));
    s.event(Instant(700), &disconnected(0x01));
    s.event(Instant(800), &connected(0x01));
    confirm(&mut changed, &s, link);
    assert!(!changed.settled(Some(&listed)), "another link on the same handle");
    s.event(Instant(900), &encrypted(0x01));
    assert_eq!(changed.due(s.state(), pixel), Some(link));
    confirm(&mut changed, &s, link);
    assert!(changed.settled(Some(&listed)));
}

#[test]
fn service_changed_is_owed_until_every_bond_is_told() {
    let (first, second) = (ConnHandle::new(0x0801), ConnHandle::new(0x0802));
    let (mut s, mut changed) = (up(), Changed::new(0, 7));
    let listed = bonds(&[1, 2]);
    let of = |l: ConnHandle| Some(bond(if l == first { 1 } else { 2 }));
    assert!(!changed.settled(None), "the bonds unread");
    secure(&mut s, 200, 0x01);
    assert_eq!(changed.due(s.state(), of), Some(first));
    confirm(&mut changed, &s, first);
    confirm(&mut changed, &s, first);
    assert!(!changed.settled(Some(&listed)), "the same bond twice");
    secure(&mut s, 400, 0x02);
    assert_eq!(changed.due(s.state(), of), Some(second));
    confirm(&mut changed, &s, second);
    assert!(!changed.settled(None), "the bonds unread");
    assert!(changed.settled(Some(&listed)));
    assert!(!changed.settled(Some(&listed)), "stored once");
    s.event(Instant(600), &disconnected(0x01));
    secure(&mut s, 700, 0x03);
    assert_eq!(changed.due(s.state(), unknown), None, "told: the table is stored");
}

#[test]
fn a_bond_forgotten_or_made_since_needs_no_telling() {
    let (mut s, mut changed) = (up(), Changed::new(0, 7));
    let link = ConnHandle::new(0x0801);
    secure(&mut s, 200, 0x01);
    assert_eq!(changed.due(s.state(), |_| Some(bond(1))), Some(link));
    confirm(&mut changed, &s, link);
    assert!(!changed.settled(Some(&bonds(&[1, 9]))));
    changed.listed(None, &bonds(&[1, 9]));
    assert!(!changed.settled(Some(&bonds(&[1, 9]))), "listed first: made before");
    changed.listed(Some(&bonds(&[1, 9])), &bonds(&[1, 9, 3]));
    assert!(!changed.settled(Some(&bonds(&[1, 9, 3]))));
    assert!(changed.settled(Some(&bonds(&[1, 3]))), "9 forgotten, 3 paired since");
}

#[test]
fn every_bond_the_chip_lists_can_be_told() {
    let mut changed = Changed::new(0, 7);
    let all: Vec<u8> = (1..=12).collect();
    changed.listed(Some(&bonds(&[])), &bonds(&all));
    assert!(changed.settled(Some(&bonds(&all))));
}

#[test]
fn nothing_owed_needs_no_store() {
    assert!(!Changed::new(7, 7).settled(Some(&bonds(&[]))));
    assert!(Changed::new(0, 7).settled(Some(&bonds(&[]))), "no bond holds a table");
}
