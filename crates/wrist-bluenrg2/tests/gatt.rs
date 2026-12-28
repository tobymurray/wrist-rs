//! A declared GATT server as the chip's commands; the watch's own server in the bytes ble.rs sent
//! when it built each command by hand.

use bluenrg2::{evt_mask, permission, props};
use wrist_ble::{BluetoothUuid, Cccd, CharDecl, Check, ConnHandle, Permission, Props, ServerAttr, ServerTable, ServiceDecl, Write, WriteAnswer, Writes, ATT_MAX_VALUE};
use bluenrg2::hal::LinkStatus;
use wrist_bluenrg2::gatt::{add_char, add_service, answer_write, config_read, fingerprint, initial, read_config, records, service_changed, set_value, Handles, Part, MAX_CHARS};
use wrist_bluenrg2::wake::ble::server::{device_information, services, BATTERY_LEVEL, CONSOLE, CONTROL, CURRENT_TIME_VALUE, EVENTS, LOCAL_TIME, RX, TX};

static DIS: [CharDecl; 3] = device_information(b"0123456789abcdef0123456789abcdef-dirty");
static SERVER: [ServiceDecl; 5] = services(&DIS);

const NUS: [u8; 16] = [0x9E, 0xCA, 0xDC, 0x24, 0x0E, 0xE5, 0xA9, 0xE0, 0x93, 0xF3, 0xA3, 0xB5, 0x00, 0x00, 0x40, 0x6E];

fn nus(last: u8) -> Vec<u8> {
    let mut b = NUS.to_vec();
    b[12] = last;
    b
}

/// Each command in order, with the handles a chip might answer: services at 0x10, 0x20 and 0x30, each
/// characteristic three after the one before.
fn commands() -> (Vec<(u16, Vec<u8>)>, Handles) {
    let mut out = Vec::new();
    let mut handles = Handles::default();
    for (s, service) in SERVER.iter().enumerate() {
        let sh = 0x10 * (u16::try_from(s).unwrap() + 1);
        let c = add_service(service).unwrap();
        out.push((c.opcode, c.params().to_vec()));
        for (i, ch) in service.chars.iter().enumerate() {
            let chh = sh + 1 + 3 * u16::try_from(i).unwrap();
            let c = add_char(sh, ch).unwrap();
            out.push((c.opcode, c.params().to_vec()));
            if let Some(c) = initial(sh, chh, ch) {
                out.push((c.opcode, c.params().to_vec()));
            }
            assert!(handles.push(sh, chh, ch));
        }
    }
    (out, handles)
}

fn string(service: u16, ch: u16, uuid: u16, value: &[u8]) -> [(u16, Vec<u8>); 2] {
    let n = value.len().min(32);
    let [u0, u1] = uuid.to_le_bytes();
    let [s0, s1] = service.to_le_bytes();
    let [c0, c1] = ch.to_le_bytes();
    let len = u8::try_from(n).unwrap();
    [
        (0xFD04, vec![s0, s1, 0x01, u0, u1, len, 0, 0x02, 0x00, 0x00, 7, 0x01]),
        (0xFD06, [&[s0, s1, c0, c1, 0, len][..], &value[..n]].concat()),
    ]
}

#[test]
fn the_server_is_built_with_the_bytes_ble_rs_sent() {
    let (got, _) = commands();
    let mut want = vec![(0xFD02, vec![0x01, 0x0A, 0x18, 0x01, 7])];
    want.extend(string(0x10, 0x11, 0x2A29, b"wrist-rs"));
    want.extend(string(0x10, 0x14, 0x2A24, b"UNA Watch"));
    want.extend(string(0x10, 0x17, 0x2A26, b"0123456789abcdef0123456789abcdef-dirty"));
    want.push((0xFD02, [&[0x02][..], &nus(0x01), &[0x01, 6]].concat()));
    // RX: write and write without response, authenticated and encrypted writes, writes reported;
    // TX: notify, open, none reported; both variable.
    want.push((0xFD04, [&[0x20, 0x00, 0x02][..], &nus(0x02), &[244, 0, 0x0C, 0x28, 0x01, 7, 0x01]].concat()));
    want.push((0xFD04, [&[0x20, 0x00, 0x02][..], &nus(0x03), &[244, 0, 0x10, 0x00, 0x00, 7, 0x01]].concat()));
    // Battery Level: read and notify, open, none reported, one byte at most.
    want.push((0xFD02, vec![0x01, 0x0F, 0x18, 0x01, 4]));
    want.push((0xFD04, vec![0x30, 0x00, 0x01, 0x19, 0x2A, 1, 0, 0x12, 0x00, 0x00, 7, 0x01]));
    // Current Time and Local Time Information: write, authenticated and encrypted, each asked of
    // the firmware first.
    want.push((0xFD02, vec![0x01, 0x05, 0x18, 0x01, 5]));
    want.push((0xFD04, vec![0x40, 0x00, 0x01, 0x2B, 0x2A, 10, 0, 0x08, 0x28, 0x02, 7, 0x01]));
    want.push((0xFD04, vec![0x40, 0x00, 0x01, 0x0F, 0x2A, 2, 0, 0x08, 0x28, 0x02, 7, 0x01]));
    // Sync: as the console.
    let sync = |n: u128| wrist_sync_proto::SERVICE.wrapping_add(n << 96).to_le_bytes();
    want.push((0xFD02, [&[0x02][..], &sync(0), &[0x01, 6]].concat()));
    want.push((0xFD04, [&[0x50, 0x00, 0x02][..], &sync(1), &[244, 0, 0x0C, 0x28, 0x01, 7, 0x01]].concat()));
    want.push((0xFD04, [&[0x50, 0x00, 0x02][..], &sync(2), &[244, 0, 0x10, 0x00, 0x00, 7, 0x01]].concat()));
    assert_eq!(got, want);
}

#[test]
fn the_console_is_found_by_its_handles() {
    let (_, h) = commands();
    assert_eq!(h.get(RX), Some((0x20, 0x21)));
    assert_eq!(h.get(TX), Some((0x20, 0x24)));
    assert_eq!(h.find(0x22), Some((RX, Part::Value)));
    assert_eq!(h.find(0x25), Some((TX, Part::Value)));
    assert_eq!(h.find(0x26), Some((TX, Part::Config)));
    assert_eq!(h.find(0x23), None, "RX has no configuration descriptor");
    assert_eq!(h.find(0x21), None, "a declaration is neither");
    assert_eq!((h.value(RX), h.value(TX)), (Some(0x22), Some(0x25)));
    assert_eq!(h.find(0x12), Some((ServerAttr(0), Part::Value)));
    assert_eq!(h.get(BATTERY_LEVEL), Some((0x30, 0x31)));
    assert_eq!(h.find(0x33), Some((BATTERY_LEVEL, Part::Config)));
    assert_eq!(h.get(CURRENT_TIME_VALUE), Some((0x40, 0x41)));
    assert_eq!(h.get(LOCAL_TIME), Some((0x40, 0x44)));
    assert_eq!(h.config(LOCAL_TIME), None);
    assert_eq!(h.get(CONTROL), Some((0x50, 0x51)));
    assert_eq!(h.get(EVENTS), Some((0x50, 0x54)));
    assert_eq!(h.find(0x56), Some((EVENTS, Part::Config)));
    assert_eq!(h.get(ServerAttr(10)), None);
}

#[test]
fn txs_configuration_descriptor_is_read_back_from_the_chip() {
    let (_, h) = commands();
    assert_eq!(h.config(TX), Some(0x26));
    assert_eq!(h.config(RX), None, "RX has no configuration descriptor");
    assert_eq!(h.config(BATTERY_LEVEL), Some(0x33));
    assert_eq!(h.config(ServerAttr(10)), None);
    let (phone, other) = (ConnHandle::new(0x0804), ConnHandle::new(0x0805));
    let c = read_config(&h, TX, &links(&[(other, 0x02), (phone, 0x02)]), phone).unwrap();
    assert_eq!((c.opcode, c.params()), (0xFD2A, &[0x26, 0x00, 0x02, 0x00, 0x02, 0x00][..]), "the second link's two bytes");
    let c = read_config(&h, TX, &links(&[(phone, 0x05)]), phone).unwrap();
    assert_eq!(c.params()[2..4], [0x00, 0x00]);
    assert!(read_config(&h, TX, &links(&[(other, 0x02)]), phone).is_none(), "a link not among them");
    assert!(read_config(&h, TX, &links(&[(phone, 0x01)]), phone).is_none(), "nor one not connected");
    assert!(read_config(&h, RX, &links(&[(phone, 0x02)]), phone).is_none());
}

/// The links of an `ACI_HAL_GET_LINK_STATUS` reply holding `held`, each link's handle and state, the
/// rest idle.
fn links(held: &[(ConnHandle, u8)]) -> LinkStatus {
    let mut states = [0u8; 8];
    let mut handles = [0xFFFFu16; 8];
    for (i, &(link, state)) in held.iter().enumerate() {
        states[i] = state;
        handles[i] = link.raw();
    }
    let reply: Vec<u8> = states.iter().copied().chain(handles.iter().flat_map(|h| h.to_le_bytes())).collect();
    LinkStatus::decode(&reply).unwrap()
}

#[test]
fn a_configuration_read_back_is_the_descriptors_two_bytes() {
    assert_eq!(config_read(&[16, 0, 2, 0, 0x01, 0x00]), Some(Cccd::Notify));
    assert_eq!(config_read(&[16, 0, 2, 0, 0x00, 0x00]), Some(Cccd::Off));
    assert_eq!(config_read(&[16, 0, 2, 0, 0x02, 0x00]), Some(Cccd::Indicate));
    assert_eq!(config_read(&[16, 0, 1, 0, 0x01]), None, "one byte is no descriptor");
    assert_eq!(config_read(&[16, 0, 4, 0, 0x01, 0x00, 0x00, 0x00]), None, "nor are four");
    assert_eq!(config_read(&[16, 0]), None);
}

#[test]
fn a_value_fits_one_attribute_or_is_refused() {
    let full = [7u8; ATT_MAX_VALUE];
    let c = set_value(0x20, 0x24, &full).unwrap();
    assert_eq!(c.params()[..6], [0x20, 0x00, 0x24, 0x00, 0x00, 244]);
    assert_eq!(&c.params()[6..], &full[..]);
    assert_eq!(set_value(0x20, 0x24, &[7u8; ATT_MAX_VALUE + 1]), None);
    assert_eq!(initial(0x20, 0x24, &CONSOLE.chars[0]), None, "RX starts empty");
}

fn decl(props: Props, write: Option<Write>) -> CharDecl {
    CharDecl { uuid: BluetoothUuid::from_u16(0x2A00), props, write, max_len: 20, value: &[] }
}

fn write(writes: Writes, permission: Permission) -> Write {
    Write { writes, permission, check: Check::After }
}

#[test]
fn a_write_checked_before_it_lands_asks_the_firmware_and_one_after_tells_it() {
    let events = |check| add_char(1, &decl(Props::NONE, Some(Write { check, ..write(Writes::WithResponse, Permission::Open) }))).unwrap().params()[9];
    assert_eq!(events(Check::After), evt_mask::ATTRIBUTE_WRITE);
    assert_eq!(events(Check::Before), evt_mask::WRITE_PERMIT);
}

#[test]
fn a_write_is_taken_or_refused_with_the_data_it_asked_to_write() {
    let link = ConnHandle::new(0x0801);
    let c = answer_write(link, 0x41, &[1, 2, 3], WriteAnswer::Take).unwrap();
    assert_eq!((c.opcode, c.params()), (0xFD26, &[0x01, 0x08, 0x41, 0x00, 0, 0, 3, 1, 2, 3][..]));
    let c = answer_write(link, 0x41, &[], WriteAnswer::Refuse(0x80)).unwrap();
    assert_eq!(c.params(), [0x01, 0x08, 0x41, 0x00, 1, 0x80, 0]);
    assert!(answer_write(link, 0x41, &[0; ATT_MAX_VALUE + 1], WriteAnswer::Take).is_none());
}

#[test]
fn a_write_asks_for_the_permission_declared_and_a_read_for_none() {
    let security = |c: &CharDecl| add_char(1, c).map(|c| (c.params()[8], c.params()[9]));
    assert_eq!(security(&decl(Props::NONE, Some(write(Writes::WithResponse, Permission::Open)))), Some((0x00, 0x01)));
    assert_eq!(security(&decl(Props::NONE, Some(write(Writes::WithoutResponse, Permission::Encrypted)))), Some((0x20, 0x01)));
    assert_eq!(security(&decl(Props::NONE, Some(write(Writes::WithResponse, Permission::Authenticated)))), Some((permission::AUTHEN_WRITE | permission::ENCRY_WRITE, 0x01)));
    assert_eq!(security(&decl(Props::READ.with(Props::NOTIFY), None)), Some((0x00, 0x00)));
    assert_eq!(security(&decl(Props::READ, Some(write(Writes::Both, Permission::Authenticated)))), Some((permission::AUTHEN_WRITE | permission::ENCRY_WRITE, 0x01)));
}

#[test]
fn a_characteristic_is_declared_no_longer_than_a_value_can_be_set() {
    let long = |max_len| add_char(1, &CharDecl { max_len, ..decl(Props::NOTIFY, None) });
    assert!(long(244).is_some());
    assert!(long(245).is_none());
    assert!(long(u16::MAX).is_none());
}

#[test]
fn each_property_is_sent_as_the_chips_bit() {
    let bits = |p, w| add_char(1, &decl(p, w)).unwrap().params()[7];
    assert_eq!(bits(Props::READ, None), props::READ);
    assert_eq!(bits(Props::NONE, Some(write(Writes::WithoutResponse, Permission::Open))), props::WRITE_WITHOUT_RESPONSE);
    assert_eq!(bits(Props::NONE, Some(write(Writes::WithResponse, Permission::Open))), props::WRITE);
    assert_eq!(bits(Props::NONE, Some(write(Writes::Both, Permission::Open))), props::WRITE | props::WRITE_WITHOUT_RESPONSE);
    assert_eq!(bits(Props::NOTIFY, None), props::NOTIFY);
    assert_eq!(bits(Props::INDICATE, None), props::INDICATE);
    assert_eq!(bits(Props::NOTIFY, Some(write(Writes::WithResponse, Permission::Open))), props::WRITE | props::NOTIFY);
}

#[test]
fn a_service_counts_its_declaration_two_records_a_characteristic_and_each_descriptor() {
    static CHARS: [CharDecl; 3] = [
        CharDecl { uuid: BluetoothUuid::from_u16(1), props: Props::READ, write: None, max_len: 1, value: &[] },
        CharDecl { uuid: BluetoothUuid::from_u16(2), props: Props::NOTIFY, write: None, max_len: 1, value: &[] },
        CharDecl { uuid: BluetoothUuid::from_u16(3), props: Props::INDICATE, write: None, max_len: 1, value: &[] },
    ];
    let s = ServiceDecl { name: "test", uuid: BluetoothUuid::from_u32(0x1234_5678), chars: &CHARS };
    assert_eq!(records(&s), 1 + 2 + 3 + 3);
    let c = add_service(&s).unwrap();
    assert_eq!(c.params()[0], 0x02, "a 32-bit UUID goes as 128 bits");
    assert_eq!(c.params()[1..17], s.uuid.to_u128().to_le_bytes());
    assert_eq!(c.params()[17..], [0x01, 9]);
}

#[test]
fn the_handles_hold_what_fits() {
    let mut h = Handles::default();
    let c = decl(Props::NOTIFY, None);
    for i in 0..MAX_CHARS {
        assert!(h.push(1, 2 + 3 * u16::try_from(i).unwrap(), &c));
    }
    assert!(!h.push(1, 0x100, &c));
    assert_eq!(h.find(0x100 + 1), None);
    assert_eq!(h.find(1), None);
}

#[test]
fn service_changed_indicates_every_handle_to_the_one_link() {
    let c = service_changed(ConnHandle::new(0x0802)).unwrap();
    assert_eq!((c.opcode, c.params()), (0xFD2C, &[0x02, 0x08, 0x01, 0x00, 0x02, 0x00, 0x02, 4, 0, 0, 0, 4, 0x01, 0x00, 0xFF, 0xFF][..]));
}

static OTHER_DIS: [CharDecl; 3] = device_information(b"another build");

fn table(services: &[ServiceDecl]) -> u32 {
    fingerprint(&ServerTable { services: services.to_vec().leak() })
}

#[test]
fn the_fingerprint_follows_what_a_central_discovers_and_not_the_values() {
    assert_eq!(table(&SERVER), table(&services(&OTHER_DIS)), "a value");
    let mut fewer = SERVER;
    fewer[4].chars = &SERVER[4].chars[1..];
    assert_ne!(table(&fewer), table(&SERVER), "a characteristic gone");
    assert_ne!(table(&SERVER[..4]), table(&SERVER), "a service gone");
    assert_ne!(table(&[SERVER[1], SERVER[0]]), table(&[SERVER[0], SERVER[1]]), "the order");
    let mut chars = CONSOLE.chars.to_vec();
    chars[1].props = Props::INDICATE;
    assert_ne!(table(&[ServiceDecl { chars: chars.leak(), ..CONSOLE }]), table(&[CONSOLE]), "a property");
}

#[test]
fn the_fingerprint_is_fnv_1a() {
    let battery = ServiceDecl { name: "battery", uuid: BluetoothUuid::from_u16(0x180F), chars: &[] };
    assert_eq!(table(&[battery]), 0x088B_BEF8, "FNV-1a of 00 0F 18");
}
