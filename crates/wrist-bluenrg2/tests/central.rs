//! The driver as the central: the commands it sends, and what the chip's answers tell the core.

use bluenrg2::{vendor, BleStatus};
use wrist_ble::{
    AddrKind, AttRef, BdAddr, BluetoothUuid, Cccd, CharRef, ConnHandle, ConnParams, DiscoverWhat, Duration,
    FailureKind, Op, OpKind, Outcome, ParamRange, Payload, PeerAddr, RadioEvent, ServiceRef,
};
use wrist_bluenrg2::client::Piece;
use wrist_bluenrg2::commands::{central, command_for, CONNECT_SCAN};
use wrist_bluenrg2::events::Translator;
use wrist_bluenrg2::ops::Ops;
use wrist_bluenrg2::INFO;

fn strap() -> ConnHandle {
    ConnHandle::new(0x0802)
}

fn phone() -> ConnHandle {
    ConnHandle::new(0x0801)
}

const HR: BluetoothUuid = BluetoothUuid::from_u16(0x180D);
const MEASUREMENT: BluetoothUuid = BluetoothUuid::from_u16(0x2A37);
const SERVICE: ServiceRef = ServiceRef { start: AttRef(0x10), end: AttRef(0x1F) };

fn hci(code: u8, params: &[u8]) -> Vec<u8> {
    let mut p = vec![0x04, code, u8::try_from(params.len()).unwrap()];
    p.extend(params);
    p
}

fn vendor_event(code: u16, params: &[u8]) -> Vec<u8> {
    hci(0xFF, &[&code.to_le_bytes()[..], params].concat())
}

/// LE Connection Complete with success: `link` in `role` (0 central, 1 peripheral), 50 ms.
fn connection(link: ConnHandle, role: u8) -> Vec<u8> {
    let h = link.raw().to_le_bytes();
    hci(0x3E, &[&[0x01, 0x00, h[0], h[1], role, 0x00][..], &[1, 2, 3, 4, 5, 6], &[40, 0, 0, 0, 0x90, 0x01, 0x00]].concat())
}

/// The phone and the strap linked.
fn linked() -> Translator {
    let mut t = Translator::new(INFO);
    t.event(&connection(phone(), 1));
    t.event(&connection(strap(), 0));
    t
}

fn params() -> ConnParams {
    ConnParams::new(40, 40, 0, 400, 4).unwrap()
}

// --- Roles and commands ---

#[test]
fn the_translator_knows_each_links_role() {
    let mut t = linked();
    assert_eq!(t.role(phone()), Some(wrist_ble::LeConnRole::Peripheral));
    assert_eq!(t.role(strap()), Some(wrist_ble::LeConnRole::Central));
    assert_eq!(t.role(ConnHandle::new(0x0803)), None);
    t.event(&hci(0x05, &[0x00, 0x02, 0x08, 0x13]));
    assert_eq!(t.role(strap()), None);
}

#[test]
fn a_connection_names_the_peer_the_scan_and_the_link_asked() {
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let c = central(&Op::Connect(peer, params()), &Translator::new(INFO)).unwrap();
    assert_eq!(c.opcode, 0xFC9C);
    let mut want = Vec::new();
    want.extend(CONNECT_SCAN.0.to_le_bytes());
    want.extend(CONNECT_SCAN.1.to_le_bytes());
    want.push(0x00);
    want.extend([1, 2, 3, 4, 5, 6]);
    want.push(0x01);
    want.extend([40, 0, 40, 0, 0, 0, 0x90, 0x01, 4, 0, 4, 0]);
    assert_eq!(c.params(), want.as_slice());
    let cancel = central(&Op::CancelConnect, &Translator::new(INFO)).unwrap();
    assert_eq!((cancel.opcode, cancel.params()), (0xFC9D, &[0x40][..]));
}

#[test]
fn security_is_a_pairing_request_as_the_central_and_a_security_request_as_the_peripheral() {
    let t = linked();
    let strap = command_for(&Op::RequestSecurity(strap()), b"UNA", &t).unwrap();
    assert_eq!((strap.opcode, strap.params()), (0xFC9F, &[0x02, 0x08, 0x00][..]));
    let phone = command_for(&Op::RequestSecurity(phone()), b"UNA", &t).unwrap();
    assert_eq!((phone.opcode, phone.params()), (0xFC8D, &[0x01, 0x08][..]));
    // A link of a role unseen, as one a resync found, is held as the peripheral.
    let unseen = command_for(&Op::RequestSecurity(ConnHandle::new(0x0805)), b"UNA", &t).unwrap();
    assert_eq!(unseen.opcode, 0xFC8D);
}

#[test]
fn a_peripherals_request_is_answered_with_its_identifier() {
    let mut t = linked();
    assert_eq!(central(&Op::AnswerParamRequest(strap(), None), &t), None, "no request to answer");
    // Identifier 7, 180–220 ms, latency 0, 6 s.
    let e = t.event(&vendor_event(vendor::L2CAP_CONNECTION_UPDATE_REQ, &[0x02, 0x08, 7, 8, 0, 144, 0, 176, 0, 0, 0, 0x58, 0x02]));
    let range = ParamRange { interval_min: Duration::from_u16(144), interval_max: Duration::from_u16(176), latency: 0, timeout: Duration::from_u16(600) };
    assert_eq!(e, Some(RadioEvent::PeerParamRequest { link: strap(), range }));
    let c = central(&Op::AnswerParamRequest(strap(), None), &t).unwrap();
    assert_eq!(c.opcode, 0xFD82);
    assert_eq!(c.params(), &[0x02, 0x08, 144, 0, 176, 0, 0, 0, 0x58, 0x02, 0, 0, 0, 0, 7, 0]);
    // Accepted, with the link's own parameters, 200 ms, latency 1, 4 s: nothing for the chip to move.
    let kept = wrist_ble::LinkParams { interval: Duration::from_u16(160), latency: 1, timeout: Duration::from_u16(400) };
    let c = central(&Op::AnswerParamRequest(strap(), Some(kept)), &t).unwrap();
    assert_eq!(c.params(), &[0x02, 0x08, 160, 0, 160, 0, 1, 0, 0x90, 0x01, 0, 0, 0, 0, 7, 1]);
    // A newer request on the link replaces it; another link's stays.
    t.event(&connection(ConnHandle::new(0x0803), 0));
    t.event(&vendor_event(vendor::L2CAP_CONNECTION_UPDATE_REQ, &[0x03, 0x08, 3, 8, 0, 144, 0, 176, 0, 0, 0, 0x58, 0x02]));
    t.event(&vendor_event(vendor::L2CAP_CONNECTION_UPDATE_REQ, &[0x02, 0x08, 9, 8, 0, 144, 0, 176, 0, 0, 0, 0x58, 0x02]));
    let id = |l| central(&Op::AnswerParamRequest(l, None), &t).map(|c| c.params()[14]);
    assert_eq!((id(strap()), id(ConnHandle::new(0x0803))), (Some(9), Some(3)));
    // Gone with its link.
    t.event(&hci(0x05, &[0x00, 0x02, 0x08, 0x13]));
    assert_eq!(central(&Op::AnswerParamRequest(strap(), None), &t), None);
}

#[test]
fn gatt_as_a_client_on_a_central_link() {
    let t = linked();
    let bytes = |op: Op| central(&op, &t).map(|c| (c.opcode, c.params().to_vec()));
    assert_eq!(bytes(Op::Discover(strap(), DiscoverWhat::Service(HR))), Some((0xFD13, vec![0x02, 0x08, 0x01, 0x0D, 0x18])));
    assert_eq!(bytes(Op::Discover(strap(), DiscoverWhat::Characteristic(SERVICE, MEASUREMENT))), Some((0xFD15, vec![0x02, 0x08, 0x10, 0x00, 0x1F, 0x00])));
    let found = CharRef { value: AttRef(0x12), cccd: None };
    assert_eq!(bytes(Op::Discover(strap(), DiscoverWhat::Cccd(SERVICE, found))), Some((0xFD17, vec![0x02, 0x08, 0x12, 0x00, 0x1F, 0x00])));
    let with = CharRef { cccd: Some(AttRef(0x13)), ..found };
    assert_eq!(bytes(Op::Subscribe(strap(), with, Cccd::Notify)), Some((0xFD21, vec![0x02, 0x08, 0x13, 0x00, 2, 1, 0])));
    assert_eq!(bytes(Op::Subscribe(strap(), with, Cccd::Off)), Some((0xFD21, vec![0x02, 0x08, 0x13, 0x00, 2, 0, 0])));
    assert_eq!(bytes(Op::Subscribe(strap(), found, Cccd::Notify)), None, "no descriptor to write");
    assert_eq!(bytes(Op::Read(strap(), AttRef(0x12))), Some((0xFD18, vec![0x02, 0x08, 0x12, 0x00])));
    assert_eq!(bytes(Op::Write(strap(), AttRef(0x15), Payload::new(&[1, 2]).unwrap())), Some((0xFD1C, vec![0x02, 0x08, 0x15, 0x00, 2, 1, 2])));
    // Not on the phone's link, where the watch serves.
    for op in [
        Op::Discover(phone(), DiscoverWhat::Service(HR)),
        Op::Discover(phone(), DiscoverWhat::Characteristic(SERVICE, MEASUREMENT)),
        Op::Discover(phone(), DiscoverWhat::Cccd(SERVICE, found)),
        Op::Subscribe(phone(), with, Cccd::Notify),
        Op::Read(phone(), AttRef(0x12)),
        Op::Write(phone(), AttRef(0x15), Payload::new(&[1, 2]).unwrap()),
    ] {
        assert_eq!(bytes(op), None, "{op:?}");
    }
}

// --- What the answers add up to ---

fn ended(ops: &mut Ops) -> Option<RadioEvent> {
    ops.ended()
}

/// `op` taken by `ops`, its pieces given in turn; the outcome it ended with.
fn run(op: Op, pieces: &[Piece]) -> Option<RadioEvent> {
    let mut ops = Ops::default();
    let id = ops.answered(&op, BleStatus::SUCCESS, u64::MAX).unwrap();
    assert_eq!(ended(&mut ops), None, "{op:?} ended before its procedure did");
    for &p in pieces {
        ops.piece(strap(), p);
    }
    let e = ended(&mut ops);
    if let Some(RadioEvent::Done(got, _)) = e {
        assert_eq!(got, id);
    }
    e
}

fn outcome(e: Option<RadioEvent>) -> Result<Outcome, FailureKind> {
    match e {
        Some(RadioEvent::Done(_, r)) => r.map_err(|f| f.kind),
        e => panic!("{e:?}"),
    }
}

#[test]
fn a_service_found_and_one_not() {
    let op = Op::Discover(strap(), DiscoverWhat::Service(HR));
    assert_eq!(outcome(run(op, &[Piece::Service { start: 0x10, end: 0x1F }, Piece::Complete(0)])), Ok(Outcome::Service(Some(SERVICE))));
    assert_eq!(outcome(run(op, &[Piece::Error(0x0A), Piece::Complete(0x0A)])), Ok(Outcome::Service(None)));
    assert_eq!(outcome(run(op, &[Piece::Complete(0)])), Ok(Outcome::Service(None)));
}

#[test]
fn the_first_service_found_is_the_one() {
    let op = Op::Discover(strap(), DiscoverWhat::Service(HR));
    let pieces = [Piece::Service { start: 0x10, end: 0x1F }, Piece::Service { start: 0x30, end: 0x3F }, Piece::Complete(0)];
    assert_eq!(outcome(run(op, &pieces)), Ok(Outcome::Service(Some(SERVICE))));
}

#[test]
fn a_128_bit_characteristic_is_matched_by_all_its_bytes() {
    let wanted = BluetoothUuid::from_u128(0x6E40_0003_B5A3_F393_E0A9_E50E_24DC_CA9E);
    let other = BluetoothUuid::from_u128(0x6E40_0002_B5A3_F393_E0A9_E50E_24DC_CA9E);
    let op = Op::Discover(strap(), DiscoverWhat::Characteristic(SERVICE, wanted));
    let decl = |value, u: BluetoothUuid| Piece::Declaration { declaration: value - 1, value, uuid: bluenrg2::Uuid::U128(u.to_u128().to_le_bytes()) };
    let pieces = [decl(0x12, other), decl(0x15, wanted), Piece::Complete(0)];
    assert_eq!(outcome(run(op, &pieces)), Ok(Outcome::Characteristic(Some(CharRef { value: AttRef(0x15), cccd: None }))));
}

#[test]
fn a_characteristic_is_matched_by_its_uuid() {
    let op = Op::Discover(strap(), DiscoverWhat::Characteristic(SERVICE, MEASUREMENT));
    let decl = |declaration, value, uuid| Piece::Declaration { declaration, value, uuid: bluenrg2::Uuid::U16(uuid) };
    let pieces = [decl(0x11, 0x12, 0x2A38), decl(0x14, 0x15, 0x2A37), decl(0x17, 0x18, 0x2A39), Piece::Complete(0)];
    assert_eq!(outcome(run(op, &pieces)), Ok(Outcome::Characteristic(Some(CharRef { value: AttRef(0x15), cccd: None }))));
    assert_eq!(outcome(run(op, &[decl(0x11, 0x12, 0x2A38), Piece::Error(0x0A), Piece::Complete(1)])), Ok(Outcome::Characteristic(None)));
}

#[test]
fn a_cccd_is_the_first_before_the_next_declaration() {
    let found = CharRef { value: AttRef(0x12), cccd: None };
    let op = Op::Discover(strap(), DiscoverWhat::Cccd(SERVICE, found));
    let attr = |handle, uuid| Piece::Attribute { handle, uuid: bluenrg2::Uuid::U16(uuid) };
    let with = |h| Ok(Outcome::Characteristic(Some(CharRef { value: AttRef(0x12), cccd: Some(AttRef(h)) })));
    assert_eq!(outcome(run(op, &[attr(0x12, 0x2A37), attr(0x13, 0x2901), attr(0x14, 0x2902), Piece::Complete(0)])), with(0x14));
    // The value's own handle is no descriptor of its.
    assert_eq!(outcome(run(op, &[attr(0x12, 0x2902), attr(0x13, 0x2902), Piece::Complete(0)])), with(0x13));
    // The next characteristic's descriptor is not this one's.
    let later = [attr(0x13, 0x2803), attr(0x14, 0x2A38), attr(0x15, 0x2902), Piece::Complete(0)];
    assert_eq!(outcome(run(op, &later)), Ok(Outcome::Characteristic(None)));
}

#[test]
fn a_procedure_the_peer_refuses_or_never_answers_fails() {
    let op = Op::Discover(strap(), DiscoverWhat::Service(HR));
    assert_eq!(outcome(run(op, &[Piece::Error(0x05), Piece::Complete(0x05)])), Err(FailureKind::PeerRejected));
    assert_eq!(outcome(run(op, &[Piece::Timeout])), Err(FailureKind::Timeout));
    assert_eq!(outcome(run(op, &[Piece::Complete(0x41)])), Err(FailureKind::Unknown));
}

/// A firmware error naming a link ends the procedure there; one naming no link stays unread.
#[test]
fn a_firmware_error_on_a_link_ends_its_procedure() {
    const FW_ERROR: u16 = 0x0006;
    let mut t = linked();
    let mut ops = Ops::default();
    let id = ops.answered(&Op::Discover(strap(), DiscoverWhat::Service(HR)), BleStatus::SUCCESS, u64::MAX).unwrap();
    let feed = |t: &mut Translator, ops: &mut Ops, params: &[u8]| {
        let e = t.event(&vendor_event(FW_ERROR, params));
        if let Some((link, pieces)) = t.aside().gatt {
            pieces.into_iter().flatten().for_each(|p| ops.piece(link, p));
        }
        e
    };
    // The phone's link, a type ST gives no link, and data too short for a handle.
    for other in [[0x02, 0x02, 0x01, 0x08].as_slice(), &[0x04, 0x02, 0x02, 0x08], &[0x02, 0x01, 0x02]] {
        let e = feed(&mut t, &mut ops, other);
        let phone = other[2] == 0x01;
        assert_eq!(e, (!phone).then_some(RadioEvent::Unknown { raw_code: FW_ERROR }), "{other:02x?}");
        assert_eq!(ended(&mut ops), None, "{other:02x?}");
    }
    for kind in [0x01, 0x02, 0x03] {
        assert_eq!(feed(&mut t, &mut ops, &[kind, 0x02, 0x02, 0x08]), None);
    }
    let Some(RadioEvent::Done(got, Err(f))) = ended(&mut ops) else { panic!("the discovery did not end") };
    assert_eq!((got, f.kind, f.native), (id, FailureKind::Timeout, FW_ERROR));
}

#[test]
fn a_subscription_ends_with_its_procedure_and_a_read_with_its_value() {
    let with = CharRef { value: AttRef(0x12), cccd: Some(AttRef(0x13)) };
    assert_eq!(outcome(run(Op::Subscribe(strap(), with, Cccd::Notify), &[Piece::Complete(0)])), Ok(Outcome::Done));
    let mut ops = Ops::default();
    ops.answered(&Op::Read(strap(), AttRef(0x12)), BleStatus::SUCCESS, u64::MAX).unwrap();
    ops.read(strap(), Payload::new(&[0x06, 0x48]).unwrap());
    ops.piece(strap(), Piece::Value);
    ops.piece(strap(), Piece::Complete(0));
    assert_eq!(outcome(ended(&mut ops)), Ok(Outcome::Value(Payload::new(&[0x06, 0x48]).unwrap())));
}

#[test]
fn a_response_is_for_the_procedure_on_its_own_link() {
    let mut ops = Ops::default();
    let other = ConnHandle::new(0x0803);
    ops.answered(&Op::Discover(other, DiscoverWhat::Service(HR)), BleStatus::SUCCESS, u64::MAX).unwrap();
    ops.answered(&Op::Disconnect(strap(), wrist_ble::DisconnectReason::RemoteUserTerminatedConn), BleStatus::SUCCESS, u64::MAX).unwrap();
    let id = ops.answered(&Op::Discover(strap(), DiscoverWhat::Service(HR)), BleStatus::SUCCESS, u64::MAX).unwrap();
    ops.piece(strap(), Piece::Complete(0));
    assert_eq!(ended(&mut ops), Some(RadioEvent::Done(id, Ok(Outcome::Service(None)))));
    assert_eq!(ended(&mut ops), None);
}

#[test]
fn each_response_the_client_reads_is_handed_on() {
    let mut t = linked();
    let first = |t: &mut Translator, code, params: &[u8]| {
        t.event(&vendor_event(code, params));
        t.aside().gatt.and_then(|(l, p)| (l == strap()).then_some(p[0])).flatten()
    };
    // Each 7 bytes: declaration, properties, value, a 16-bit UUID.
    let read_by_type = [0x02, 0x08, 7, 7, 0x11, 0x00, 0x10, 0x12, 0x00, 0x37, 0x2A];
    assert_eq!(first(&mut t, vendor::ATT_READ_BY_TYPE_RESP, &read_by_type), Some(Piece::Declaration { declaration: 0x11, value: 0x12, uuid: bluenrg2::Uuid::U16(0x2A37) }));
    // Format 1: handle and 16-bit UUID.
    let find_info = [0x02, 0x08, 1, 4, 0x13, 0x00, 0x02, 0x29];
    assert_eq!(first(&mut t, vendor::ATT_FIND_INFO_RESP, &find_info), Some(Piece::Attribute { handle: 0x13, uuid: bluenrg2::Uuid::U16(0x2902) }));
    assert_eq!(first(&mut t, vendor::GATT_ERROR_RESP, &[0x02, 0x08, 0x08, 0x10, 0x00, 0x0A]), Some(Piece::Error(0x0A)));
    assert_eq!(first(&mut t, vendor::GATT_PROC_TIMEOUT, &[0x02, 0x08]), Some(Piece::Timeout));
}

#[test]
fn a_procedure_ends_with_its_link() {
    let mut ops = Ops::default();
    ops.answered(&Op::Discover(strap(), DiscoverWhat::Service(HR)), BleStatus::SUCCESS, u64::MAX).unwrap();
    ops.saw(&RadioEvent::LinkDown { link: strap(), reason: wrist_ble::Reason::REMOTE_USER_TERMINATED_CONN });
    assert_eq!(outcome(ended(&mut ops)), Err(FailureKind::NotConnected));
}

#[test]
fn the_translator_hands_on_each_responses_pieces() {
    let mut t = linked();
    assert_eq!(t.event(&vendor_event(vendor::ATT_FIND_BY_TYPE_VALUE_RESP, &[0x02, 0x08, 1, 0x10, 0x00, 0x1F, 0x00])), None);
    let aside = t.aside();
    assert_eq!(aside.gatt.map(|(l, p)| (l, p[0], p[1])), Some((strap(), Some(Piece::Service { start: 0x10, end: 0x1F }), None)));
    t.event(&vendor_event(vendor::GATT_PROC_COMPLETE, &[0x02, 0x08, 0x00]));
    assert_eq!(t.aside().gatt.map(|(l, p)| (l, p[0])), Some((strap(), Some(Piece::Complete(0)))));
    t.event(&vendor_event(vendor::ATT_READ_RESP, &[0x02, 0x08, 2, 0x06, 0x48]));
    let aside = t.aside();
    assert_eq!((aside.read.map(|v| v.as_slice().to_vec()), aside.gatt.map(|(_, p)| p[0])), (Some(vec![0x06, 0x48]), Some(Some(Piece::Value))));
    // Asides are each packet's own.
    t.event(&connection(ConnHandle::new(0x0803), 0));
    assert!(t.aside().gatt.is_none());
}

#[test]
fn a_direct_connection_that_fails_ends_its_attempt_and_one_that_succeeds_does_not() {
    let mut t = linked();
    t.event(&vendor_event(vendor::GAP_PROC_COMPLETE, &[0x40, 0x00, 0x00]));
    assert_eq!(t.aside().connect_ended, Some(BleStatus::SUCCESS));
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let mut ops = Ops::default();
    ops.answered(&Op::Connect(peer, params()), BleStatus::SUCCESS, u64::MAX).unwrap();
    ops.connect_ended(BleStatus::SUCCESS);
    assert_eq!(ended(&mut ops), None);
    ops.connect_ended(BleStatus::CONNECTION_FAILED_TO_ESTABLISH);
    assert_eq!(outcome(ended(&mut ops)), Err(FailureKind::NotEstablished));
    assert!(OpKind::Connect.ends_with_event());
}

#[test]
fn the_phone_connecting_leaves_the_attempt_under_way() {
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let mut ops = Ops::default();
    let id = ops.answered(&Op::Connect(peer, params()), BleStatus::SUCCESS, u64::MAX).unwrap();
    let up = |link, role| RadioEvent::LinkUp { link, role, peer, params: None };
    ops.saw(&up(phone(), wrist_ble::LeConnRole::Peripheral));
    ops.connect_ended(BleStatus::CONNECTION_FAILED_TO_ESTABLISH);
    assert_eq!(ended(&mut ops), Some(RadioEvent::Done(id, Err(wrist_ble::Failure { kind: FailureKind::NotEstablished, native: 0x3E }))));
    ops.answered(&Op::Connect(peer, params()), BleStatus::SUCCESS, u64::MAX).unwrap();
    ops.saw(&up(strap(), wrist_ble::LeConnRole::Central));
    ops.connect_ended(BleStatus::CONNECTION_FAILED_TO_ESTABLISH);
    assert_eq!(ended(&mut ops), None, "the strap's link ended it");
}

#[test]
fn a_connection_complete_that_failed_ends_the_attempt_and_is_no_event() {
    let mut t = linked();
    assert_eq!(t.event(&hci(0x3E, &[0x01, 0x3E, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])), None);
    assert_eq!(t.aside().connect_ended, Some(BleStatus::CONNECTION_FAILED_TO_ESTABLISH));
    assert_eq!(t.role(strap()), Some(wrist_ble::LeConnRole::Central), "the links up stay up");
}

// --- Scans, and the role of a link that went ---

#[test]
fn a_scan_is_a_general_discovery_ended_by_its_procedure() {
    let t = Translator::new(INFO);
    let p = wrist_ble::ScanParams { interval: Duration::from_u16(160), window: Duration::from_u16(96), active: true, duration: wrist_ble::Millis::secs(5) };
    let start = central(&Op::Scan(Some(p)), &t).unwrap();
    assert_eq!((start.opcode, start.params()), (0xFC97, &[160, 0, 96, 0, 0x01, 0x01][..]));
    let stop = central(&Op::Scan(None), &t).unwrap();
    assert_eq!((stop.opcode, stop.params()), (0xFC9D, &[0x02][..]));
    let mut t = Translator::new(INFO);
    // GAP_PROC_COMPLETE for the general discovery, then for a direct connection.
    assert_eq!(t.event(&vendor_event(0x0407, &[0x02, 0x00, 0x00])), Some(RadioEvent::ScanDone));
    assert_eq!(t.event(&vendor_event(0x0407, &[0x40, 0x00, 0x00])), None);
}

#[test]
fn a_link_is_held_as_its_role_until_the_next_one_goes_and_a_resync_names_them() {
    let mut t = linked();
    t.event(&hci(0x05, &[0x00, 0x02, 0x08, 0x13]));
    assert_eq!(t.role(strap()), None);
    assert_eq!(t.held_as(strap()), Some(wrist_ble::LeConnRole::Central), "the strap's end is a strap's");
    t.event(&hci(0x05, &[0x00, 0x01, 0x08, 0x13]));
    assert_eq!((t.held_as(strap()), t.held_as(phone())), (None, Some(wrist_ble::LeConnRole::Peripheral)));
    t.event(&connection(phone(), 0));
    assert_eq!(t.held_as(phone()), Some(wrist_ble::LeConnRole::Central), "a handle given again is the new link's");
    // A resync, after the links' events were lost, names each in the role it gives.
    let status = |link, role| Some(wrist_ble::LinkStatus { link, role, peer: PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) }, encrypted: None });
    let mut links = [None; wrist_ble::MAX_LINKS];
    (links[0], links[3]) = (status(strap(), wrist_ble::LeConnRole::Central), status(ConnHandle::new(0x0805), wrist_ble::LeConnRole::Peripheral));
    t.resynced(&links);
    assert_eq!(t.held_as(strap()), Some(wrist_ble::LeConnRole::Central));
    assert_eq!(t.held_as(ConnHandle::new(0x0805)), Some(wrist_ble::LeConnRole::Peripheral));
    assert_eq!(t.held_as(phone()), None, "gone with the lost events");
    // A request kept for a link the resync found, and let go for one it did not.
    t.event(&vendor_event(vendor::L2CAP_CONNECTION_UPDATE_REQ, &[0x02, 0x08, 7, 8, 0, 144, 0, 176, 0, 0, 0, 0x58, 0x02]));
    t.event(&vendor_event(vendor::L2CAP_CONNECTION_UPDATE_REQ, &[0x09, 0x08, 4, 8, 0, 144, 0, 176, 0, 0, 0, 0x58, 0x02]));
    t.resynced(&links);
    assert!(t.request(strap()).is_some());
    assert!(t.request(ConnHandle::new(0x0809)).is_none());
}

/// The chip holds two centrals: each link is a peripheral's until its own end.
#[test]
fn each_of_two_centrals_links_is_a_peripherals() {
    use wrist_ble::LeConnRole::Peripheral;
    let (first, second) = (phone(), ConnHandle::new(0x0803));
    let mut t = Translator::new(INFO);
    t.event(&connection(first, 1));
    t.event(&connection(second, 1));
    assert_eq!((t.role(first), t.role(second)), (Some(Peripheral), Some(Peripheral)));
    t.event(&hci(0x05, &[0x00, 0x03, 0x08, 0x13]));
    assert_eq!((t.role(first), t.role(second), t.held_as(second)), (Some(Peripheral), None, Some(Peripheral)));
    t.event(&connection(second, 1));
    t.event(&hci(0x05, &[0x00, 0x01, 0x08, 0x13]));
    assert_eq!((t.role(first), t.role(second)), (None, Some(Peripheral)));
}
