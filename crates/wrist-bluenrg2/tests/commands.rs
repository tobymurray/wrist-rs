//! The core's operations as BlueNRG-2 commands, held to the commands the watch's driver sent in
//! every capture (`crates/wrist-ble-sim/fixtures/traces`).

use std::collections::BTreeMap;
use std::path::Path;

use wrist_ble::{AddrKind, Admits, AdvInterval, AdvParams, BdAddr, BondOp, CharDecl, ConnHandle, ConnParams, DisconnectReason, LeConnRole, Op, OpKind, Payload, PeerAddr, ServerAttr, ServiceDecl, SixDigits, WriteAnswer, WriteAsk, WriteAt};
use wrist_bluenrg2::commands::{command, command_for, MAX_PARAMS};
use wrist_bluenrg2::events::Translator;
use wrist_bluenrg2::INFO;
use wrist_bluenrg2::gatt::Handles;
use wrist_bluenrg2::wake::ble::server::{device_information, services, RX, TX};

const NAME: &[u8] = b"UNA";

fn u16_at(p: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([p[i], p[i + 1]])
}

/// The operation a driver command carries out, read from its parameters; `None` for one the core
/// does not ask for (a scan, which the console starts), and for one only a link's history decodes.
fn op_of(opcode: u16, p: &[u8]) -> Option<Op> {
    let link = || ConnHandle::new(u16_at(p, 0));
    Some(match opcode {
        0xFC83 => {
            assert_eq!(&p[9..9 + NAME.len()], NAME);
            Op::Advertise(Some(AdvInterval::new(u16_at(p, 1), u16_at(p, 3)).unwrap().admitting(Admits::Anyone)))
        }
        0xFC8C => {
            assert_eq!(p[4..], [AddrKind::RANDOM.as_raw(), 0x03], "the static random address, the whitelist");
            Op::Advertise(Some(AdvInterval::new(u16_at(p, 0), u16_at(p, 2)).unwrap().admitting(Admits::Bonded)))
        }
        0xFC84 => {
            assert_eq!(p[..2], [AddrKind::RANDOM.as_raw(), 0x04], "the static random address, low duty cycle");
            let to = PeerAddr { kind: AddrKind::new(p[2]), addr: BdAddr::new(p[3..9].try_into().unwrap()) };
            Op::Advertise(Some(AdvInterval::new(u16_at(p, 9), u16_at(p, 11)).unwrap().admitting(Admits::One(to))))
        }
        0xFC81 => Op::Advertise(None),
        0xFD81 => Op::UpdateParams(
            link(),
            ConnParams::new(u16_at(p, 2), u16_at(p, 4), u16_at(p, 6), u16_at(p, 8), 4).unwrap(),
        ),
        0xFC8D => Op::RequestSecurity(link()),
        0xFC95 => Op::AllowRebond(link()),
        0xFCA5 => Op::ConfirmNumeric(link(), p[2] != 0),
        0xFC88 => Op::Passkey(link(), SixDigits::from_low_digits(u32::from_le_bytes([p[2], p[3], p[4], p[5]]))),
        0xFC93 => {
            assert_eq!(p[2], 0x13, "the driver only ever hangs up as the user");
            Op::Disconnect(link(), DisconnectReason::RemoteUserTerminatedConn)
        }
        0xFC92 => Op::Bonds(BondOp::Admit),
        0x202D if p == [1] => Op::Bonds(BondOp::Resolve),
        // The peer's address zeroed by the fixture tool.
        0xFC9C => {
            assert_eq!(p[5..11], [0; 6]);
            let peer = PeerAddr { kind: AddrKind::new(p[4]), addr: BdAddr::new([0; 6]) };
            Op::Connect(peer, ConnParams::new(u16_at(p, 12), u16_at(p, 14), u16_at(p, 16), u16_at(p, 18), u16_at(p, 20)).unwrap())
        }
        0xFC9D if p == [0x40] => Op::CancelConnect,
        0xFC97 | 0xFC9D => return None,
        _ => {
            assert!(wrist_bluenrg2::commands::Carrier::of(opcode, p).is_some(), "a command the fixture tool does not keep: {opcode:04X}");
            return None;
        }
    })
}

/// `ACI_GAP_SET_DISCOVERABLE` recorded before the watch advertised the sync service, with it.
fn advertising_the_service(opcode: u16, params: &[u8]) -> Vec<u8> {
    let uuids = 7 + 1 + usize::from(params.get(7).copied().unwrap_or(0));
    if opcode != 0xFC83 || params.get(uuids) != Some(&0) {
        return params.to_vec();
    }
    [&params[..uuids], &SERVICE_AD, &params[uuids + 1..]].concat()
}

#[test]
fn every_command_the_driver_sent_is_what_its_operation_encodes_to() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../wrist-ble-sim/fixtures/traces");
    let mut checked: BTreeMap<u16, usize> = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            let f: Vec<&str> = line.split(' ').collect();
            if f.get(3) != Some(&"c") {
                continue;
            }
            let packet: Vec<u8> = (0..f[4].len() / 2).map(|i| u8::from_str_radix(&f[4][2 * i..2 * i + 2], 16).unwrap()).collect();
            let (opcode, params) = (u16_at(&packet, 1), &packet[4..]);
            assert_eq!(usize::from(packet[3]), params.len(), "{}: {line}", path.display());
            let Some(op) = op_of(opcode, params) else { continue };
            let c = command_for(&op, NAME, &Translator::new(INFO)).unwrap_or_else(|| panic!("{}: nothing for {op:?}", path.display()));
            let params = advertising_the_service(opcode, params);
            assert_eq!((c.opcode, c.params()), (opcode, &params[..]), "{}: {op:?}", path.display());
            *checked.entry(opcode).or_default() += 1;
        }
    }
    let kinds: Vec<u16> = checked.keys().copied().collect();
    assert_eq!(kinds, [0xFC81, 0xFC83, 0xFC8C, 0xFC8D, 0xFC92, 0xFC93, 0xFC95, 0xFC9C, 0xFC9D, 0xFCA5, 0xFD81], "{checked:?}");
}

#[test]
fn advertising_gives_its_interval_min_then_max() {
    let range = AdvParams { interval: wrist_ble::AdvInterval::new(160, 1636).unwrap(), admits: Some(Admits::Anyone) };
    let c = command(&Op::Advertise(Some(range)), NAME, |_| Some(LeConnRole::Peripheral), None).unwrap();
    assert_eq!(c.params()[..5], [0x00, 0xA0, 0x00, 0x64, 0x06]);
}

/// The name as the complete local name, then the sync service's UUID, then no connection interval.
#[test]
fn discoverable_advertising_carries_the_name_and_the_sync_service() {
    let open = AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits: Some(Admits::Anyone) };
    let c = command(&Op::Advertise(Some(open)), b"UNA", |_| Some(LeConnRole::Peripheral), None).unwrap();
    assert_eq!(c.params()[7..12], [4, 0x09, b'U', b'N', b'A']);
    assert_eq!(c.params()[12] as usize, SERVICE_AD.len() - 1);
    assert_eq!(c.params()[13..30], SERVICE_AD[1..]);
    assert_eq!(c.params()[30..], [0, 0, 0, 0]);
}

/// As `ACI_GAP_SET_UNDIRECTED_CONNECTABLE` took it on the watch: the intervals, the static random
/// address, the whitelist for scan and connection requests, and no name.
#[test]
fn advertising_to_bonded_centrals_filters_by_the_whitelist() {
    let bonded = AdvParams { interval: wrist_ble::AdvInterval::new(160, 1636).unwrap(), admits: Some(Admits::Bonded) };
    let c = command(&Op::Advertise(Some(bonded)), NAME, |_| Some(LeConnRole::Peripheral), None).unwrap();
    assert_eq!((c.opcode, c.params()), (0xFC8C, &[0xA0, 0x00, 0x64, 0x06, 0x01, 0x03][..]));
    let anyone = command(&Op::Advertise(Some(AdvParams { admits: Some(Admits::Anyone), ..bonded })), NAME, |_| Some(LeConnRole::Peripheral), None).unwrap();
    assert_eq!((anyone.opcode, anyone.params()[5..7].to_vec()), (0xFC83, vec![0x01, 0x00]), "discoverable, unfiltered");
}

/// `ACI_GAP_SET_DIRECT_CONNECTABLE`: the static random address, low duty cycle, the central's
/// address, then the intervals.
#[test]
fn advertising_to_one_central_is_directed_to_its_address() {
    let to = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let one = wrist_ble::AdvInterval::new(160, 1636).unwrap().admitting(Admits::One(to));
    let c = command(&Op::Advertise(Some(one)), NAME, |_| Some(LeConnRole::Peripheral), None).unwrap();
    assert_eq!((c.opcode, c.params()), (0xFC84, &[0x01, 0x04, 0x00, 1, 2, 3, 4, 5, 6, 0xA0, 0x00, 0x64, 0x06][..]));
}

/// Whom advertising admits says both whether it takes a connection and whether the whitelist
/// decides who: only advertising to bonded centrals filters.
#[test]
fn only_advertising_to_bonded_centrals_filters() {
    let at = |admits| AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits };
    let read = |a: AdvParams| (a.connectable(), a.filters());
    let one = Admits::One(PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) });
    assert_eq!([None, Some(Admits::Anyone), Some(Admits::Bonded), Some(one)].map(|w| read(at(w))), [(false, false), (true, false), (true, true), (true, false)]);
}

/// The sync service's UUID as an incomplete list of 128-bit UUIDs, little-endian.
const SERVICE_AD: [u8; 18] =
    [0x11, 0x06, 0x94, 0x1C, 0xDE, 0x14, 0x29, 0x7E, 0xF6, 0x85, 0x18, 0x47, 0x71, 0x09, 0x01, 0x00, 0x8A, 0xE3];

/// As `ACI_GAP_UPDATE_ADV_DATA` took the name on the watch after the filtered start: the data's
/// length, then the name as the complete local name, which hosts then saw; then the sync service.
#[test]
fn the_name_and_service_go_on_air_after_advertising_that_carries_neither() {
    let c = wrist_bluenrg2::commands::data_on_air(b"UNA").unwrap();
    assert_eq!((c.opcode, &c.params()[..6]), (0xFC8E, &[23, 0x04, 0x09, b'U', b'N', b'A'][..]));
    assert_eq!(c.params()[6..], SERVICE_AD);
    let longest = [b'x'; wrist_bluenrg2::commands::MAX_NAME];
    assert_eq!(wrist_bluenrg2::commands::data_on_air(&longest).map(|c| c.params()[0]), Some(25), "the 31 bytes less flags and TX power");
    assert!(wrist_bluenrg2::commands::data_on_air(&[b'x'; wrist_bluenrg2::commands::MAX_NAME + 1]).is_none());
}

#[test]
fn the_whitelist_is_made_from_the_bonds_by_one_command() {
    let c = command(&Op::Bonds(BondOp::Admit), NAME, |_| None, None).unwrap();
    assert_eq!((c.opcode, c.params()), (0xFC92, &[][..]));
}

/// The last command is the one the shadow reads the operation back from.
#[test]
fn private_addresses_are_resolved_for_every_bond_with_its_identity_address_still_taken() {
    use wrist_bluenrg2::bonds::Listing;
    use wrist_bluenrg2::commands::resolving;
    let sent = |bonds: &Listing| -> Vec<(&str, u16, Vec<u8>)> { resolving(bonds).map(|(name, c)| (name, c.opcode, c.params().to_vec())).collect() };
    let two = Listing::new(&[2, 0, 1, 2, 3, 4, 5, 6, 1, 11, 12, 13, 14, 15, 0xC6]);
    let on = command(&Op::Bonds(BondOp::Resolve), NAME, |_| None, None).unwrap();
    assert_eq!(
        sent(&two),
        [
            ("off", 0x202D, vec![0]),
            ("list", 0xFCA9, vec![2, 0, 1, 2, 3, 4, 5, 6, 1, 11, 12, 13, 14, 15, 0xC6, 1]),
            ("mode", 0x204E, vec![0, 1, 2, 3, 4, 5, 6, 1]),
            ("mode", 0x204E, vec![1, 11, 12, 13, 14, 15, 0xC6, 1]),
            ("on", on.opcode, on.params().to_vec()),
        ]
    );
    let most = Listing::new(&[vec![0xFF], vec![0; 7 * Listing::CAPACITY]].concat());
    assert_eq!(sent(&most).iter().filter(|(name, ..)| *name == "list").count(), 1, "the longest listing fits a command");
}

#[test]
fn a_passkey_is_the_link_then_the_key() {
    let c = command(&Op::Passkey(ConnHandle::new(0x0801), SixDigits::from_low_digits(123_456)), NAME, |_| Some(LeConnRole::Peripheral), None).unwrap();
    assert_eq!((c.opcode, c.params()), (0xFC88, &[0x01, 0x08, 0x40, 0xE2, 0x01, 0x00][..]));
}

#[test]
fn six_digits_show_as_six_with_leading_zeros() {
    let shown = |n| SixDigits::from_low_digits(n).to_string();
    assert_eq!(shown(0), "000000");
    assert_eq!(shown(42), "000042");
    assert_eq!(shown(123_456), "123456");
    assert_eq!(shown(999_999), "999999");
    proptest::proptest!(|(n: u32)| {
        proptest::prop_assert_eq!(SixDigits::from_low_digits(n).to_string(), format!("{:06}", n % 1_000_000));
    });
}

#[test]
fn the_cores_six_digits_are_the_chips() {
    let agree = |n: u32| {
        let core = SixDigits::from_low_digits(n).get();
        assert_eq!(core, bluenrg2::SixDigits::from_low_digits(n).get(), "{n}");
        assert_eq!(bluenrg2::SixDigits::new(n).map(bluenrg2::SixDigits::get), (core == n).then_some(n), "{n}");
        core
    };
    assert_eq!(agree(999_999), 999_999);
    assert_eq!(agree(1_000_000), 0);
    assert_eq!(agree(1_234_567), 234_567);
    assert_eq!(agree(u32::MAX), 967_295);
    proptest::proptest!(|(n: u32)| {
        agree(n);
    });
}

#[test]
fn a_disconnect_says_why() {
    let c = command(&Op::Disconnect(ConnHandle::new(0x0801), DisconnectReason::AuthenticationFailure), NAME, |_| Some(LeConnRole::Peripheral), None).unwrap();
    assert_eq!(c.params(), [0x01, 0x08, 0x05]);
}

#[test]
fn what_no_command_here_carries_out_is_none() {
    let link = ConnHandle::new(0x0801);
    let params = ConnParams::new(12, 24, 0, 500, 4).unwrap();
    let quiet = AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits: None };
    assert_eq!(command(&Op::Advertise(Some(quiet)), NAME, |_| Some(LeConnRole::Peripheral), None), None);
    assert_eq!(command(&Op::UpdateParams(link, params), NAME, |_| None, None), None);
    assert_eq!(command(&Op::Scan(None), NAME, |_| Some(LeConnRole::Peripheral), None), None);
    assert_eq!(command(&Op::Disconnect(link, DisconnectReason::PairingWithUnitKeyNotSupported), NAME, |_| None, None), None);
    let long = [b'x'; 32];
    let open = AdvParams { admits: Some(wrist_ble::Admits::Anyone), ..quiet };
    assert_eq!(command(&Op::Advertise(Some(open)), &long, |_| Some(LeConnRole::Peripheral), None), None);
    // The advertisement holds 5 bytes of name beside the chip's flags and TX power (PM0257 Table 43)
    // and the sync service.
    let c = command(&Op::Advertise(Some(open)), &long[..5], |_| Some(LeConnRole::Peripheral), None).unwrap();
    assert_eq!(&c.params()[9..9 + 5], &long[..5]);
    assert_eq!(command(&Op::Advertise(Some(open)), &long[..6], |_| Some(LeConnRole::Peripheral), None), None);
}


static DIS: [CharDecl; 3] = device_information(b"c629fcd8e8e0");
static SERVER: [ServiceDecl; 5] = services(&DIS);

/// The watch's server built from 0x000C: Device Information there, the console at 0x0013 with RX
/// declared at 0x0014 and TX at 0x0016.
fn served() -> Handles {
    let mut h = Handles::default();
    for (s, at, decls) in [(&SERVER[0], 0x000C, &[0x000D, 0x000F, 0x0011][..]), (&SERVER[1], 0x0013, &[0x0014, 0x0016][..])] {
        for (c, &decl) in s.chars.iter().zip(decls) {
            assert!(h.push(at, decl, c));
        }
    }
    h
}

/// The chip's plain update of a value notifies every central subscribed to it (HARDWARE.md): a
/// notification is for one link, so its command names it.
#[test]
fn a_notification_names_the_one_link_it_is_for() {
    let h = served();
    let value = [b'x'; 243];
    for link in [0x0801u16, 0x0802] {
        let op = Op::Notify(ConnHandle::new(link), TX, Payload::new(&value).unwrap());
        let c = command(&op, NAME, |_| Some(LeConnRole::Peripheral), Some(&h)).unwrap();
        let [lo, hi] = link.to_le_bytes();
        // The link, the service, the characteristic, a notification, the value's length, its
        // offset and the length sent.
        assert_eq!((c.opcode, &c.params()[..12]), (0xFD2C, &[lo, hi, 0x13, 0x00, 0x16, 0x00, 0x01, 243, 0, 0, 0, 243][..]));
        assert_eq!(&c.params()[12..], &value[..]);
        assert_eq!(c.params().len(), MAX_PARAMS, "the longest command fills the buffer exactly");
    }
    let empty = Op::Notify(ConnHandle::new(0x0801), TX, Payload::EMPTY);
    assert_eq!(command(&empty, NAME, |_| None, Some(&h)).unwrap().params(), [0x01, 0x08, 0x13, 0x00, 0x16, 0x00, 0x01, 0, 0, 0, 0, 0]);
}

/// A value longer than one command carries is refused, not cut.
#[test]
fn a_notification_longer_than_its_command_carries_is_refused() {
    let h = served();
    let op = |len| Op::Notify(ConnHandle::new(0x0801), TX, Payload::new(&[b'x'; 244][..len]).unwrap());
    assert!(command(&op(243), NAME, |_| None, Some(&h)).is_some());
    assert_eq!(command(&op(244), NAME, |_| None, Some(&h)), None);
}

#[test]
fn a_notification_needs_the_characteristic_in_the_server() {
    let op = |attr| Op::Notify(ConnHandle::new(0x0801), attr, Payload::new(b"ok").unwrap());
    assert_eq!(command(&op(TX), NAME, |_| None, None), None, "no server built");
    assert_eq!(command(&op(ServerAttr(5)), NAME, |_| None, Some(&served())), None);
}

#[test]
fn a_write_is_answered_at_the_value_it_asked_to_write_with_its_data() {
    let ask = WriteAsk { link: ConnHandle::new(0x0802), attr: RX, at: WriteAt::Value, data: Payload::new(b"ok").unwrap() };
    let c = command(&ask.answer(WriteAnswer::Refuse(0x80)), NAME, |_| None, Some(&served())).unwrap();
    assert_eq!((c.opcode, c.params()), (0xFD26, &[0x02, 0x08, 0x15, 0x00, 1, 0x80, 2, b'o', b'k'][..]));
    assert_eq!(command(&ask.answer(WriteAnswer::Take), NAME, |_| None, None), None, "no server built");
}

#[test]
fn a_central_retimes_its_link_with_the_event_length_as_both_bounds() {
    let link = ConnHandle::new(0x0801);
    let params = ConnParams::new(12, 24, 2, 500, 6).unwrap();
    let c = command(&Op::UpdateParams(link, params), NAME, |_| Some(LeConnRole::Central), None).unwrap();
    assert_eq!((c.opcode, c.params()), (0xFC9E, &[0x01, 0x08, 12, 0, 24, 0, 2, 0, 0xF4, 0x01, 6, 0, 6, 0][..]));
}

/// The kind after `k`, every kind once: a new kind is placed here before it compiles.
fn kind_after(k: OpKind) -> Option<OpKind> {
    Some(match k {
        OpKind::Advertise => OpKind::Scan,
        OpKind::Scan => OpKind::Connect,
        OpKind::Connect => OpKind::CancelConnect,
        OpKind::CancelConnect => OpKind::Disconnect,
        OpKind::Disconnect => OpKind::UpdateParams,
        OpKind::UpdateParams => OpKind::AnswerParamRequest,
        OpKind::AnswerParamRequest => OpKind::RequestSecurity,
        OpKind::RequestSecurity => OpKind::AllowRebond,
        OpKind::AllowRebond => OpKind::ConfirmNumeric,
        OpKind::ConfirmNumeric => OpKind::Passkey,
        OpKind::Passkey => OpKind::Discover,
        OpKind::Discover => OpKind::Read,
        OpKind::Read => OpKind::Write,
        OpKind::Write => OpKind::Subscribe,
        OpKind::Subscribe => OpKind::Notify,
        OpKind::Notify => OpKind::AnswerWrite,
        OpKind::AnswerWrite => OpKind::Bonds,
        OpKind::Bonds => return None,
    })
}

/// The carrier after `c`, every carrier once: a new one is placed here before it compiles.
fn carrier_after(c: wrist_bluenrg2::commands::Carrier) -> Option<wrist_bluenrg2::commands::Carrier> {
    use wrist_bluenrg2::commands::Carrier as C;
    Some(match c {
        C::Advertise => C::AdvertiseToBonded,
        C::AdvertiseToBonded => C::AdvertiseToOne,
        C::AdvertiseToOne => C::StopAdvertising,
        C::StopAdvertising => C::Scan,
        C::Scan => C::EndScan,
        C::EndScan => C::Connect,
        C::Connect => C::CancelConnect,
        C::CancelConnect => C::Disconnect,
        C::Disconnect => C::AskParams,
        C::AskParams => C::SetParams,
        C::SetParams => C::AnswerParams,
        C::AnswerParams => C::AskSecurity,
        C::AskSecurity => C::Pair,
        C::Pair => C::AllowRebond,
        C::AllowRebond => C::Confirm,
        C::Confirm => C::Passkey,
        C::Passkey => C::DiscoverService,
        C::DiscoverService => C::DiscoverCharacteristics,
        C::DiscoverCharacteristics => C::DiscoverDescriptors,
        C::DiscoverDescriptors => C::Subscribe,
        C::Subscribe => C::Read,
        C::Read => C::Write,
        C::Write => C::AdmitBonds,
        C::AdmitBonds => C::ResolveBonds,
        C::ResolveBonds => return None,
    })
}

/// Each of the core's operations of every kind, on a phone's link and on a peripheral's, is built
/// by the carrier the shadow reads it back as, of the operation's kind and read by the comparison
/// as the core's operation is; and every carrier builds one.
#[test]
fn each_operation_is_built_by_the_carrier_it_is_read_back_as() {
    use std::collections::HashSet;
    use wrist_ble::{AttRef, BluetoothUuid, Cccd, CharRef, DiscoverWhat, Duration, LinkParams, LinkStatus, Millis, ScanParams, ServiceRef};
    use wrist_bluenrg2::commands::Carrier;
    use wrist_bluenrg2::shadow::verdict::Act;
    use wrist_bluenrg2::shadow::DriverOp;
    let (phone, strap) = (ConnHandle::new(0x0801), ConnHandle::new(0x0802));
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let held = |link, role| Some(LinkStatus { link, role, peer, encrypted: None });
    let mut t = Translator::new(INFO);
    t.resynced(&[held(phone, LeConnRole::Peripheral), held(strap, LeConnRole::Central), None, None, None]);
    // The strap's parameter request, identifier 7, which an answer needs.
    let [lo, hi] = bluenrg2::vendor::L2CAP_CONNECTION_UPDATE_REQ.to_le_bytes();
    t.event(&[0x04, 0xFF, 15, lo, hi, 0x02, 0x08, 7, 8, 0, 144, 0, 176, 0, 0, 0, 0x58, 0x02]);
    let params = ConnParams::new(12, 24, 0, 500, 4).unwrap();
    let adv = AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits: Some(Admits::Anyone) };
    let scan = ScanParams { duty: wrist_ble::ScanDuty::new(80, 40).unwrap(), active: true, duration: Millis(5_000) };
    let service = ServiceRef { start: AttRef(0x10), end: AttRef(0x20) };
    let char = CharRef { value: AttRef(0x12), cccd: Some(AttRef(0x13)) };
    let uuid = BluetoothUuid::from_u16(0x180D);
    let samples = |kind: OpKind| -> Vec<Op> {
        match kind {
            OpKind::Advertise => vec![Op::Advertise(Some(adv)), Op::Advertise(Some(AdvParams { admits: Some(Admits::Bonded), ..adv })), Op::Advertise(Some(AdvParams { admits: Some(Admits::One(peer)), ..adv })), Op::Advertise(None)],
            OpKind::Scan => vec![Op::Scan(Some(scan)), Op::Scan(None)],
            OpKind::Connect => vec![Op::Connect(peer, params)],
            OpKind::CancelConnect => vec![Op::CancelConnect],
            OpKind::Disconnect => [phone, strap].map(|l| Op::Disconnect(l, DisconnectReason::RemoteUserTerminatedConn)).to_vec(),
            OpKind::UpdateParams => [phone, strap].map(|l| Op::UpdateParams(l, params)).to_vec(),
            OpKind::AnswerParamRequest => {
                let kept = LinkParams { interval: Duration::from_u16(160), latency: 1, timeout: Duration::from_u16(400) };
                vec![Op::AnswerParamRequest(strap, None), Op::AnswerParamRequest(strap, Some(kept))]
            }
            OpKind::RequestSecurity => [phone, strap].map(Op::RequestSecurity).to_vec(),
            OpKind::AllowRebond => vec![Op::AllowRebond(phone)],
            OpKind::ConfirmNumeric => vec![Op::ConfirmNumeric(phone, true), Op::ConfirmNumeric(phone, false)],
            OpKind::Passkey => vec![Op::Passkey(phone, SixDigits::from_low_digits(123_456))],
            OpKind::Discover => [DiscoverWhat::Service(uuid), DiscoverWhat::Characteristic(service, uuid), DiscoverWhat::Cccd(service, char)].map(|w| Op::Discover(strap, w)).to_vec(),
            OpKind::Read => vec![Op::Read(strap, char.value)],
            OpKind::Write => vec![Op::Write(strap, char.value, Payload::new(&[1]).unwrap())],
            OpKind::Subscribe => vec![Op::Subscribe(strap, char, Cccd::Notify)],
            // No carrier.
            OpKind::Notify | OpKind::AnswerWrite => vec![],
            OpKind::Bonds => vec![Op::Bonds(BondOp::Admit), Op::Bonds(BondOp::Resolve)],
        }
    };
    let mut built = HashSet::new();
    for op in std::iter::successors(Some(OpKind::Advertise), |&k| kind_after(k)).flat_map(samples) {
        let c = command_for(&op, NAME, &t).unwrap_or_else(|| panic!("nothing for {op:?}"));
        let carrier = Carrier::of(c.opcode, c.params()).unwrap_or_else(|| panic!("{op:?} as {:04X} is read as no carrier", c.opcode));
        assert_eq!((carrier.kind(), carrier.opcode().0), (op.kind(), c.opcode), "{op:?} as {carrier:?}");
        let read = DriverOp::of(carrier, c.params());
        assert_eq!((read.kind(), Act::of_driver(read)), (op.kind(), Act::of_core(&op)), "{op:?} read as {read:?}");
        assert!(Carrier::replies(c.opcode));
        built.insert(carrier);
    }
    assert_eq!(built, HashSet::from(Carrier::ALL), "a carrier no operation is built by");
    let codes: HashSet<_> = Carrier::ALL.iter().map(|c| c.opcode()).collect();
    assert_eq!(codes.len(), Carrier::ALL.len(), "two carriers one command");
    for (code, procedure) in codes.iter().filter(|(_, p)| p.is_some()) {
        assert!(!codes.contains(&(*code, None)), "{code:04X} read whatever the procedure {procedure:?}");
    }
    let listed: HashSet<_> = std::iter::successors(Some(Carrier::Advertise), |&c| carrier_after(c)).collect();
    assert_eq!(listed, HashSet::from(Carrier::ALL), "a carrier left out of the list");
}
