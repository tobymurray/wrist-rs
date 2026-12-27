//! The BlueNRG-2's packets as the core's events.

use wrist_ble::{
    AddrKind, BdAddr, Cccd, CharDecl, ConnHandle, Failure, FailureKind, Interval, LeConnRole, LinkParams,
    Micros, PairingEvent, PairingStep, Payload, PeerAddr, RadioEvent, ResetCause, ServiceDecl, Reason, Timeout,
};
use wrist_ble::{Lost, WriteAsk, WriteAt};
use wrist_bluenrg2::events::Translator;
use wrist_bluenrg2::shadow::Unread;
use wrist_bluenrg2::gatt::Handles;
use wrist_bluenrg2::wake::ble::server::{device_information, services, RX, TX};
use wrist_bluenrg2::INFO;

fn link() -> ConnHandle {
    ConnHandle::new(0x0801)
}

const PEER: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];

fn hci(code: u8, params: &[u8]) -> Vec<u8> {
    let mut p = vec![0x04, code, u8::try_from(params.len()).unwrap()];
    p.extend(params);
    p
}

fn le(sub: u8, params: &[u8]) -> Vec<u8> {
    hci(0x3E, &[&[sub], params].concat())
}

fn vendor(code: u16, params: &[u8]) -> Vec<u8> {
    hci(0xFF, &[&code.to_le_bytes()[..], params].concat())
}

/// LE Connection Complete with success: handle 0x0801, the role, a random peer, 30 ms, latency 2,
/// timeout 5 s.
fn connection(role: u8) -> Vec<u8> {
    le(0x01, &[&[0x00, 0x01, 0x08, role, 0x01][..], &PEER, &[24, 0, 2, 0, 0xF4, 0x01, 0x00]].concat())
}

fn event(t: &mut Translator, packet: &[u8]) -> Option<RadioEvent> {
    t.event(packet)
}

fn one(packet: &[u8]) -> Option<RadioEvent> {
    Translator::new(INFO).event(packet)
}

#[test]
fn a_central_connecting_is_a_peripheral_link_with_its_parameters() {
    let params = LinkParams { interval: Interval::from_u16(24), latency: 2, timeout: Timeout::from_u16(500) };
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new(PEER) };
    let params = Some(params);
    assert_eq!(one(&connection(0x01)), Some(RadioEvent::LinkUp { link: link(), role: LeConnRole::Peripheral, peer, params }));
    assert_eq!(one(&connection(0x00)), Some(RadioEvent::LinkUp { link: link(), role: LeConnRole::Central, peer, params }));
    let mut public = connection(0x01);
    public[8] = 0x00;
    assert!(matches!(one(&public), Some(RadioEvent::LinkUp { peer: PeerAddr { kind: AddrKind::PUBLIC, .. }, .. })));
}

#[test]
fn a_connection_without_its_timing_is_still_a_link() {
    let short = le(0x01, &[&[0x00, 0x01, 0x08, 0x01, 0x01][..], &PEER].concat());
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new(PEER) };
    assert_eq!(one(&short), Some(RadioEvent::LinkUp { link: link(), role: LeConnRole::Peripheral, peer, params: None }));
}

/// It ends the watch's own attempt, the driver's to report (`tests/central.rs`).
#[test]
fn a_connection_that_never_formed_is_no_event() {
    assert_eq!(one(&le(0x01, &[0x3E; 19])), None);
}

#[test]
fn an_update_gives_the_new_parameters_or_its_refusal() {
    let params = LinkParams { interval: Interval::from_u16(12), latency: 4, timeout: Timeout::from_u16(600) };
    assert_eq!(one(&le(0x03, &[0x00, 0x01, 0x08, 12, 0, 4, 0, 0x58, 0x02])), Some(RadioEvent::Params { link: link(), result: Ok(params) }));
    let refused = Failure { kind: FailureKind::PeerRejected, native: 0x3B };
    assert_eq!(one(&le(0x03, &[0x3B, 0x01, 0x08, 0, 0, 0, 0, 0, 0])), Some(RadioEvent::Params { link: link(), result: Err(refused) }));
}

#[test]
fn a_centrals_answer_to_the_watchs_request_is_one_event_accepted_or_not() {
    assert_eq!(one(&vendor(0x0800, &[0x01, 0x08, 0x01, 0x00])), Some(RadioEvent::ParamsAnswered { link: link(), accepted: false }));
    assert_eq!(one(&vendor(0x0800, &[0x01, 0x08, 0x00, 0x00])), Some(RadioEvent::ParamsAnswered { link: link(), accepted: true }));
    assert_eq!(one(&vendor(0x0800, &[0x01, 0x08, 0x01])), Some(RadioEvent::EventsLost(Lost::Malformed)), "malformed");
}

/// `ACI_L2CAP_PROC_TIMEOUT_EVENT`: the chip gave up on the central's answer.
#[test]
fn a_request_the_central_never_answers_ends_in_the_chips_timeout() {
    assert_eq!(one(&vendor(0x0801, &[0x01, 0x08, 0x00])), Some(RadioEvent::ParamsUnanswered { link: link() }));
    assert_eq!(one(&vendor(0x0801, &[0x01, 0x08, 0x02, 0x12, 0x34])), Some(RadioEvent::ParamsUnanswered { link: link() }));
}

#[test]
fn a_disconnection_ends_the_link_and_a_failed_one_is_unknown() {
    assert_eq!(one(&hci(0x05, &[0x00, 0x01, 0x08, 0x13])), Some(RadioEvent::LinkDown { link: link(), reason: Reason(0x13) }));
    assert_eq!(one(&hci(0x05, &[0x0C, 0x01, 0x08, 0x13])), Some(RadioEvent::Unknown { raw_code: 0x05 }));
}

/// ST's own codes from 0x40 are no HCI error's: shown as the chip gave them, not by HCI's names.
#[test]
fn a_reason_in_sts_range_keeps_its_code() {
    let down = one(&hci(0x05, &[0x00, 0x01, 0x08, 0x48])).unwrap();
    assert_eq!(format!("{down:?}"), "LinkDown { link: ConnHandle(2049), reason: Reason(0x48) }");
}

#[test]
fn encryption_is_on_only_when_it_succeeded_and_was_enabled() {
    assert_eq!(one(&hci(0x08, &[0x00, 0x01, 0x08, 0x01])), Some(RadioEvent::Encryption { link: link(), on: Ok(true) }));
    assert_eq!(one(&hci(0x08, &[0x00, 0x01, 0x08, 0x00])), Some(RadioEvent::Encryption { link: link(), on: Ok(false) }));
    assert_eq!(one(&hci(0x08, &[0x06, 0x01, 0x08, 0x01])), Some(RadioEvent::Encryption { link: link(), on: Err(Reason(0x06)) }));
}

#[test]
fn a_key_refresh_says_the_link_is_encrypted_only_when_it_succeeded() {
    assert_eq!(one(&hci(0x30, &[0x00, 0x01, 0x08])), Some(RadioEvent::Encryption { link: link(), on: Ok(true) }));
    assert_eq!(one(&hci(0x30, &[0x06, 0x01, 0x08])), Some(RadioEvent::Encryption { link: link(), on: Err(Reason(0x06)) }));
}

#[test]
fn a_data_length_change_gives_the_octets_and_the_time_each_way() {
    let p = le(0x07, &[0x01, 0x08, 251, 0, 0x48, 0x08, 27, 0, 0x48, 0x01]);
    let want = RadioEvent::DataLength { link: link(), tx: 251, rx: 27, tx_time: Micros(2120), rx_time: Micros(328) };
    assert_eq!(one(&p), Some(want));
}

#[test]
fn pairing_steps_come_from_the_gap_events() {
    let step = |step| Some(RadioEvent::Pairing(PairingEvent { link: link(), step }));
    assert_eq!(one(&vendor(0x0409, &[0x01, 0x08, 0x40, 0xE2, 0x01, 0x00])), step(PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(123_456))));
    assert_eq!(one(&vendor(0x0409, &[0x01, 0x08, 0x40])), Some(RadioEvent::EventsLost(Lost::Malformed)));
    assert_eq!(one(&vendor(0x0402, &[0x01, 0x08])), step(PairingStep::PasskeyWanted));
    assert_eq!(one(&vendor(0x0401, &[0x01, 0x08, 0x00, 0x00])), step(PairingStep::Complete));
    assert_eq!(one(&vendor(0x0401, &[0x01, 0x08, 0x01, 0x00])), step(PairingStep::TimedOut));
    assert_eq!(one(&vendor(0x0401, &[0x01, 0x08, 0x02, 0x0B])), step(PairingStep::Failed(Some(Reason(0x0B)))));
    assert_eq!(one(&vendor(0x0401, &[0x01, 0x08, 0x03, 0x00])), step(PairingStep::LocalKeyMissing));
    assert_eq!(one(&vendor(0x0401, &[0x01, 0x08, 0x04, 0x00])), step(PairingStep::PeerKeyMissing));
    assert_eq!(one(&vendor(0x0401, &[0x01, 0x08, 0x05, 0x00])), step(PairingStep::Failed(None)), "encryption not supported");
    assert_eq!(one(&vendor(0x0401, &[0x01, 0x08])), Some(RadioEvent::EventsLost(Lost::Malformed)));
}

#[test]
fn a_comparison_number_reaches_the_core_as_six_digits() {
    let mut p = vec![0x01, 0x08];
    p.extend(1_234_567u32.to_le_bytes());
    let Some(RadioEvent::Pairing(PairingEvent { step: PairingStep::Numeric(value), .. })) = one(&vendor(0x0409, &p)) else { panic!() };
    assert_eq!(value.get(), 234_567);
}

/// The chip's bond-lost event names no link, so none is guessed here: the core places it.
#[test]
fn a_lost_bond_is_passed_on_whatever_the_links() {
    let mut t = Translator::new(INFO);
    let lost = vendor(0x0405, &[]);
    assert_eq!(event(&mut t, &lost), Some(RadioEvent::BondLost));
    event(&mut t, &connection(0x01));
    assert_eq!(event(&mut t, &lost), Some(RadioEvent::BondLost));
}

#[test]
fn the_mtu_comes_from_the_exchange() {
    assert_eq!(one(&vendor(0x0C03, &[0x01, 0x08, 220, 0])), Some(RadioEvent::Mtu(link(), 220)));
    assert_eq!(one(&vendor(0x0C03, &[0x01, 0x08])), Some(RadioEvent::EventsLost(Lost::Malformed)));
}

#[test]
fn the_chip_starting_is_ready_and_any_other_reset_is_named() {
    assert_eq!(one(&vendor(0x0001, &[0x01])), Some(RadioEvent::Ready(INFO)));
    for (reason, cause) in [
        (0x05, ResetCause::Watchdog),
        (0x06, ResetCause::Lockup),
        (0x07, ResetCause::Brownout),
        (0x08, ResetCause::Crash),
        (0x02, ResetCause::Updater),
        (0x03, ResetCause::Updater),
        (0x04, ResetCause::Updater),
        (0x09, ResetCause::Other),
    ] {
        assert_eq!(one(&vendor(0x0001, &[reason])), Some(RadioEvent::ChipReset(cause)), "reason {reason}");
    }
    assert_eq!(one(&vendor(0x0001, &[])), Some(RadioEvent::ChipReset(ResetCause::Other)));
}

#[test]
fn a_start_before_the_chips_identity_is_read_is_a_reset_from_power_on() {
    let mut t = Translator::default();
    assert_eq!(event(&mut t, &vendor(0x0001, &[0x01])), Some(RadioEvent::ChipReset(ResetCause::PowerOn)));
    assert_eq!(event(&mut t, &vendor(0x0001, &[0x05])), Some(RadioEvent::ChipReset(ResetCause::Watchdog)));
}

static DIS: [CharDecl; 3] = device_information(b"c629fcd8e8e0");
static SERVER: [ServiceDecl; 3] = services(&DIS);

/// The watch's server built from 0x000C: RX's value at 0x0015, TX's at 0x0017 and its
/// configuration descriptor at 0x0018.
fn served() -> Handles {
    let mut h = Handles::default();
    for (s, at, decls) in [(&SERVER[0], 0x000C, &[0x000D, 0x000F, 0x0011][..]), (&SERVER[1], 0x0013, &[0x0014, 0x0016][..])] {
        for (c, &decl) in s.chars.iter().zip(decls) {
            assert!(h.push(at, decl, c));
        }
    }
    h
}

/// `ACI_GATT_ATTRIBUTE_MODIFIED` on link 0x0801.
fn write(attr: u16, offset: u16, data: &[u8]) -> Vec<u8> {
    let len = u16::try_from(data.len()).unwrap().to_le_bytes();
    vendor(0x0C01, &[&[0x01, 0x08][..], &attr.to_le_bytes(), &offset.to_le_bytes(), &len, data].concat())
}

#[test]
fn a_write_to_the_server_is_a_value_written_or_a_subscription() {
    let mut t = Translator::new(INFO);
    assert_eq!(event(&mut t, &write(0x0015, 0, b"ping")), None, "nothing served yet");
    assert_eq!(t.server(), None);
    t.serve(served());
    assert_eq!(t.server(), Some(&served()));
    let value = |offset, more, data: &[u8]| Some(RadioEvent::ServerWrite { link: link(), attr: RX, offset, more, data: Payload::new(data).unwrap() });
    assert_eq!(event(&mut t, &write(0x0015, 0, b"ping")), value(0, false, b"ping"));
    assert_eq!(event(&mut t, &write(0x0015, 0x8012, b"ng")), value(0x12, true, b"ng"));
    assert_eq!(event(&mut t, &write(0x0015, 0, &[b'x'; 244])), value(0, false, &[b'x'; 244]));
    assert_eq!(event(&mut t, &write(0x0015, 0, &[b'x'; 245])), Some(RadioEvent::EventsLost(Lost::TooLong)), "a piece no payload holds");
    for (data, cccd) in [(&[0x01, 0x00][..], Cccd::Notify), (&[0x02, 0x00], Cccd::Indicate), (&[0x03, 0x00], Cccd::Notify), (&[0x00, 0x00], Cccd::Off), (&[], Cccd::Off)] {
        assert_eq!(event(&mut t, &write(0x0018, 0, data)), Some(RadioEvent::ServerSubscribe { link: link(), attr: TX, cccd }), "{data:02x?}");
    }
    assert_eq!(event(&mut t, &write(0x0009, 0, &[0x02, 0x00])), None, "a handle outside the server");
    assert_eq!(event(&mut t, &write(0x0016, 0, b"x")), None, "a declaration");
    event(&mut t, &vendor(0x0001, &[0x01]));
    assert_eq!(t.server(), None, "a chip that started again serves nothing");
    assert_eq!(event(&mut t, &write(0x0015, 0, b"ping")), None);
}

#[test]
fn a_request_to_write_is_asked_of_the_firmware_with_its_data() {
    let mut t = Translator::new(INFO);
    let ask = |attr: u16, data: &[u8]| vendor(0x0C13, &[&[0x01, 0x08][..], &attr.to_le_bytes(), &[u8::try_from(data.len()).unwrap()], data].concat());
    assert_eq!(event(&mut t, &ask(0x0015, b"ping")), None, "nothing served yet");
    t.serve(served());
    let asked = |at, data: &[u8]| Some(RadioEvent::ServerWriteAsked(WriteAsk { link: link(), attr: RX, at, data: Payload::new(data).unwrap() }));
    assert_eq!(event(&mut t, &ask(0x0015, b"ping")), asked(WriteAt::Value, b"ping"));
    let prepared = vendor(0x0C18, &[0x01, 0x08, 0x15, 0x00, 0x12, 0x00, 2, b'n', b'g']);
    assert_eq!(event(&mut t, &prepared), asked(WriteAt::Queued, b"ng"));
    let first = vendor(0x0C18, &[0x01, 0x08, 0x15, 0x00, 0x00, 0x00, 2, b'p', b'i']);
    assert_eq!(event(&mut t, &first), asked(WriteAt::Queued, b"pi"), "a long write's first piece is no whole value");
    assert_eq!(event(&mut t, &ask(0x0018, &[0x01, 0x00])), None, "a configuration descriptor");
    assert_eq!(event(&mut t, &ask(0x0009, b"x")), None, "a handle outside the server");
}

#[test]
fn lost_events_are_reported() {
    assert_eq!(one(&vendor(0x0002, &[0; 8])), Some(RadioEvent::EventsLost(Lost::Chip)));
}

#[test]
fn replies_reports_and_events_the_core_has_no_use_for_are_none() {
    for p in [
        hci(0x0E, &[0x01, 0x83, 0xFC, 0x00]),
        hci(0x0F, &[0x00, 0x01, 0x81, 0xFD]),
        le(0x02, &[0x01, 0x00, 0x00, 0x01, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x00, 0xC0]),
        vendor(0x0404, &[0x01, 0x08]),
        vendor(0x0407, &[0x01, 0x00, 0x00]),
        vendor(0x0C01, &[0x01, 0x08, 0x0E, 0x00, 0x00, 0x00, 0x01, 0x00, b'x']),
        vendor(0x0C16, &[0x01, 0x08, 0x02, 0x00]),
        vendor(0x0C17, &[0x01, 0x08]),
    ] {
        assert_eq!(one(&p), None, "{p:02X?}");
    }
}

#[test]
fn anything_else_is_unknown_by_its_code() {
    // An indication waits for a confirmation no operation sends.
    assert_eq!(one(&vendor(0x0C0E, &[0x01, 0x08, 0x12, 0x00, 0x00])), Some(RadioEvent::Unknown { raw_code: 0x0C0E }));
    assert_eq!(one(&vendor(0x0C0F, &[0x01, 0x08])), Some(RadioEvent::EventsLost(Lost::Malformed)), "malformed");
    assert_eq!(one(&le(0x14, &[0x01, 0x08, 0x01])), Some(RadioEvent::Unknown { raw_code: 0x3E14 }));
    assert_eq!(one(&hci(0x1A, &[0x01])), Some(RadioEvent::Unknown { raw_code: 0x1A }));
    assert_eq!(one(&hci(0x10, &[0x01])), Some(RadioEvent::Unknown { raw_code: 0x10 }));
    assert_eq!(one(&hci(0x13, &[0x01, 0x01, 0x08, 0x01, 0x00])), Some(RadioEvent::Unknown { raw_code: 0x13 }));
    assert_eq!(one(&le(0x05, &[0x01, 0x08, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])), Some(RadioEvent::Unknown { raw_code: 0x3E05 }));
    assert_eq!(one(&[0x04, 0x05]), Some(RadioEvent::EventsLost(Lost::Malformed)), "too short to read");
}

#[test]
fn a_handle_above_0x0eff_is_no_link() {
    for packet in [
        &[0x04, 0x05, 0x04, 0x00, 0x01, 0x0F, 0x13][..],
        &[0x04, 0x3E, 0x13, 0x01, 0x00, 0x01, 0xF8, 0x01, 0x00, 1, 2, 3, 4, 5, 6, 24, 0, 0, 0, 0xF4, 0x01, 0x00][..],
        &[0x04, 0xFF, 0x04, 0x02, 0x04, 0xFF, 0xFF][..],
    ] {
        assert!(matches!(one(packet), None | Some(RadioEvent::Unknown { .. } | RadioEvent::EventsLost(Lost::Malformed))), "{packet:02x?}");
    }
}

#[test]
fn a_notification_is_the_peers_value() {
    let e = one(&vendor(0x0C0F, &[0x01, 0x08, 0x12, 0x00, 0x02, 0x06, 0x48]));
    let RadioEvent::Notification { link, att, data } = e.expect("an event") else { panic!("{e:?}") };
    assert_eq!((link.raw(), att, data.as_slice()), (0x0801, wrist_ble::AttRef(0x12), &[0x06, 0x48][..]));
    let notification = |len: u8| vendor(0x0C0F, &[&[0x01, 0x08, 0x12, 0x00, len][..], &vec![b'x'; usize::from(len)]].concat());
    assert!(matches!(one(&notification(244)), Some(RadioEvent::Notification { data, .. }) if data.as_slice() == [b'x'; 244]));
    assert_eq!(one(&notification(245)), Some(RadioEvent::EventsLost(Lost::TooLong)), "a value no payload holds");
}

/// Of the events lost, the event alone says which was a packet the core could not read.
#[test]
fn only_a_malformed_packet_is_lost_unread() {
    for (why, unread) in [(Lost::Chip, None), (Lost::Driver, None), (Lost::Malformed, Some(Unread::Malformed)), (Lost::TooLong, None)] {
        assert_eq!(Unread::of(&RadioEvent::EventsLost(why)), unread, "{why:?}");
    }
    assert_eq!(Unread::of(&RadioEvent::Unknown { raw_code: 0x0C13 }), Some(Unread::Unknown(0x0C13)));
    assert_eq!(Unread::of(&RadioEvent::ScanDone), None);
}
