//! The typed commands against ST's `bluenrg1_types.h` layouts, written out byte by byte.

use bluenrg2::bt_hci::cmd::{AsyncCmd, Cmd, SyncCmd};
use bluenrg2::bt_hci::transport::{PacketKind, PacketToController, WithIndicator};
use bluenrg2::bt_hci::{FromHciBytes, WriteHci};
use bluenrg2::cmd::*;
use bluenrg2::hal::{AnchorPeriod, FirmwareDetails, LinkStatus};
use bluenrg2::{
    access, command, evt_mask, gap_role, opcode, permission, props, AddrKind, Address,
    AuthenticationRequirement, BdAddr, BleStatus, ConnHandle, DisconnectReason, Duration, FixedPin,
    IdentityAddress, KeySizes, Opcode, Passkey, SecureConnections, SecurityLevel, Uuid,
    MAX_COMMAND,
};
use embassy_futures::block_on;

const PEER: Address = Address { kind: AddrKind::RANDOM, addr: BdAddr([1, 2, 3, 4, 5, 6]) };
const SERVICE: ServiceHandle = ServiceHandle::new(0x0102);
const CHAR: CharHandle = CharHandle::new(0x0304);
const UUID128: [u8; 16] = [
    0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFB, 0xFC, 0xFD, 0xFE, 0xFF,
];

fn link() -> ConnHandle {
    ConnHandle::new(0x0801)
}

fn slots<const US: u32>(n: u16) -> Duration<US> {
    Duration::from_u16(n)
}

fn value<const MAX: usize>(v: &[u8]) -> Value<'_, MAX> {
    Value::new(v).unwrap()
}

/// `cmd` is [`command`]'s packet of `opcode` and `params`, however it is written.
#[track_caller]
fn written<C: Cmd>(cmd: &C, opcode: u16, params: &[u8]) {
    let mut want = [0; MAX_COMMAND];
    let len = command(opcode, &[params], &mut want).unwrap();
    let want = &want[..len];
    assert_eq!(C::OPCODE, Opcode(opcode));
    assert_eq!(C::KIND, PacketKind::Cmd);
    let packet = WithIndicator::new(cmd);
    assert_eq!(packet.size(), len);
    let mut out = [0; MAX_COMMAND];
    let mut rest = &mut out[..];
    packet.write_hci(&mut rest).unwrap();
    let left = rest.len();
    assert_eq!(&out[..MAX_COMMAND - left], want);
    let mut out = [0; MAX_COMMAND];
    let mut rest = &mut out[..];
    block_on(packet.write_hci_async(&mut rest)).unwrap();
    let left = rest.len();
    assert_eq!(&out[..MAX_COMMAND - left], want);
}

/// Answered with a Command Complete holding `Return`.
#[track_caller]
fn sync<C: SyncCmd<Return = R>, R>(cmd: &C, opcode: u16, params: &[u8]) {
    written(cmd, opcode, params);
}

/// Answered with a Command Status.
#[track_caller]
fn status<C: AsyncCmd>(cmd: &C, opcode: u16, params: &[u8]) {
    written(cmd, opcode, params);
}

#[test]
fn hal_commands() {
    use opcode as op;
    sync::<_, u16>(&AciHalGetFwBuildNumber::new(), op::ACI_HAL_GET_FW_BUILD_NUMBER, &[]);
    sync::<_, FirmwareDetails>(
        &AciHalGetFirmwareDetails::new(),
        op::ACI_HAL_GET_FIRMWARE_DETAILS,
        &[],
    );
    sync::<_, ()>(
        &AciHalWriteConfigData::new(0x2E, value(&PEER.addr.0)),
        op::ACI_HAL_WRITE_CONFIG_DATA,
        &[0x2E, 6, 1, 2, 3, 4, 5, 6],
    );
    sync::<_, ()>(&AciHalSetTxPowerLevel::new(true, 4), op::ACI_HAL_SET_TX_POWER_LEVEL, &[1, 4]);
    sync::<_, LinkStatus>(&AciHalGetLinkStatus::new(), op::ACI_HAL_GET_LINK_STATUS, &[]);
    sync::<_, AnchorPeriod>(&AciHalGetAnchorPeriod::new(), op::ACI_HAL_GET_ANCHOR_PERIOD, &[]);
    sync::<_, u8>(&AciHalGetUpdaterVersion::new(), op::ACI_HAL_GET_UPDATER_VERSION, &[]);
    sync::<_, ()>(&AciUpdaterStart::new(), op::ACI_UPDATER_START, &[]);
}

#[test]
fn updater_commands() {
    use opcode as op;
    sync::<_, ()>(&AciHalUpdaterReboot::new(), op::ACI_HAL_UPDATER_REBOOT, &[]);
    sync::<_, u8>(&AciHalGetUpdaterBufsize::new(), op::ACI_HAL_GET_UPDATER_BUFSIZE, &[]);
    sync::<_, ()>(&AciHalUpdaterEraseBlueFlag::new(), op::ACI_HAL_UPDATER_ERASE_BLUE_FLAG, &[]);
    sync::<_, ()>(&AciHalUpdaterResetBlueFlag::new(), op::ACI_HAL_UPDATER_RESET_BLUE_FLAG, &[]);
    sync::<_, ()>(
        &AciHalUpdaterEraseSector::new(0x1004_0800),
        op::ACI_HAL_UPDATER_ERASE_SECTOR,
        &[0x00, 0x08, 0x04, 0x10],
    );
    sync::<_, ()>(
        &AciHalUpdaterProgDataBlk::new(0x1004_0800, Block::new(&[0xAA, 0xBB]).unwrap()),
        op::ACI_HAL_UPDATER_PROG_DATA_BLK,
        &[0x00, 0x08, 0x04, 0x10, 2, 0, 0xAA, 0xBB],
    );
    sync::<_, u32>(
        &AciHalUpdaterCalcCrc::new(0x1004_0800, 3),
        op::ACI_HAL_UPDATER_CALC_CRC,
        &[0x00, 0x08, 0x04, 0x10, 3],
    );
    sync::<_, u8>(&AciHalUpdaterHwVersion::new(), op::ACI_HAL_UPDATER_HW_VERSION, &[]);
}

#[test]
fn gap_setup_and_advertising_commands() {
    use opcode as op;
    sync::<_, ()>(&AciGapSetNonDiscoverable::new(), op::ACI_GAP_SET_NON_DISCOVERABLE, &[]);
    sync::<_, ()>(
        &AciGapSetDiscoverable::new(
            0x00,
            slots(0x0102),
            slots(0x0304),
            OwnAddress::Random,
            0x03,
            value(b"\x09hi"),
            value(&[0x03, 0x0D, 0x18]),
            slots(0x0506),
            slots(0x0708),
        ),
        op::ACI_GAP_SET_DISCOVERABLE,
        &[0, 2, 1, 4, 3, 1, 3, 3, 9, b'h', b'i', 3, 0x03, 0x0D, 0x18, 6, 5, 8, 7],
    );
    sync::<_, ()>(
        &AciGapSetDiscoverable::new(
            0x02,
            slots(0),
            slots(0),
            OwnAddress::NonResolvablePrivate,
            0x00,
            Value::EMPTY,
            Value::EMPTY,
            slots(0),
            slots(0),
        ),
        op::ACI_GAP_SET_DISCOVERABLE,
        &[2, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0],
    );
    sync::<_, ()>(&AciGapSetIoCapability::new(0x03), op::ACI_GAP_SET_IO_CAPABILITY, &[3]);
    let requirement = AuthenticationRequirement {
        bonding: true,
        mitm: true,
        secure_connections: SecureConnections::Only,
        keypress_notifications: false,
        key_size: KeySizes::new(7, 16).unwrap(),
        fixed_pin: FixedPin::Pin(Passkey::new(0x0001_0203).unwrap()),
        identity_address: IdentityAddress::StaticRandom,
    };
    sync::<_, ()>(
        &AciGapSetAuthenticationRequirement::new(requirement),
        op::ACI_GAP_SET_AUTHENTICATION_REQUIREMENT,
        &[1, 1, 2, 0, 7, 16, 0, 3, 2, 1, 0, 1],
    );
    sync::<_, ()>(
        &AciGapPassKeyResp::new(link(), Passkey::new(0x0001_0203).unwrap()),
        op::ACI_GAP_PASS_KEY_RESP,
        &[0x01, 0x08, 3, 2, 1, 0],
    );
    sync::<_, GapHandles>(
        &AciGapInit::new(GapRoles::PERIPHERAL | GapRoles::CENTRAL, Privacy::Controller, 8),
        op::ACI_GAP_INIT,
        &[5, 2, 8],
    );
    sync::<_, ()>(
        &AciGapUpdateAdvData::new(AdStructure::new(0x09, b"hi").unwrap()),
        op::ACI_GAP_UPDATE_ADV_DATA,
        &[4, 3, 0x09, b'h', b'i'],
    );
    sync::<_, ()>(&AciGapDeleteAdType::new(0x09), op::ACI_GAP_DELETE_AD_TYPE, &[0x09]);
}

#[test]
fn gap_link_commands() {
    use opcode as op;
    status(&AciGapSlaveSecurityReq::new(link()), op::ACI_GAP_SLAVE_SECURITY_REQ, &[0x01, 0x08]);
    sync::<_, SecurityLevel>(
        &AciGapGetSecurityLevel::new(link()),
        op::ACI_GAP_GET_SECURITY_LEVEL,
        &[0x01, 0x08],
    );
    status(
        &AciGapTerminate::new(link(), DisconnectReason::RemoteUserTerminatedConn),
        op::ACI_GAP_TERMINATE,
        &[0x01, 0x08, 0x13],
    );
    sync::<_, ()>(&AciGapClearSecurityDb::new(), op::ACI_GAP_CLEAR_SECURITY_DB, &[]);
    sync::<_, ()>(&AciGapAllowRebond::new(link()), op::ACI_GAP_ALLOW_REBOND, &[0x01, 0x08]);
    status(
        &AciGapStartGeneralDiscoveryProc::new(
            slots(0x0102),
            slots(0x0304),
            OwnAddress::ResolvablePrivate,
            false,
        ),
        op::ACI_GAP_START_GENERAL_DISCOVERY_PROC,
        &[2, 1, 4, 3, 2, 0],
    );
    status(
        &AciGapCreateConnection::new(
            slots(0x0102),
            slots(0x0304),
            PEER,
            OwnAddress::Public,
            slots(0x0506),
            slots(0x0708),
            0x090A,
            slots(0x0B0C),
            slots(0x0D0E),
            slots(0x0F10),
        ),
        op::ACI_GAP_CREATE_CONNECTION,
        &[
            2, 1, 4, 3, 1, 1, 2, 3, 4, 5, 6, 0, 6, 5, 8, 7, 0x0A, 9, 0x0C, 0x0B, 0x0E, 0x0D, 0x10,
            0x0F,
        ],
    );
    sync::<_, ()>(&AciGapTerminateGapProc::new(0x02), op::ACI_GAP_TERMINATE_GAP_PROC, &[2]);
    status(
        &AciGapStartConnectionUpdate::new(
            link(),
            slots(0x0506),
            slots(0x0708),
            0x090A,
            slots(0x0B0C),
            slots(0x0D0E),
            slots(0x0F10),
        ),
        op::ACI_GAP_START_CONNECTION_UPDATE,
        &[1, 8, 6, 5, 8, 7, 0x0A, 9, 0x0C, 0x0B, 0x0E, 0x0D, 0x10, 0x0F],
    );
    sync::<_, ()>(
        &AciGapNumericComparisonConfirm::new(link(), true),
        op::ACI_GAP_NUMERIC_COMPARISON_CONFIRM,
        &[1, 8, 1],
    );
    sync::<_, ()>(
        &AciGapRemoveBondedDevice::new(PEER),
        op::ACI_GAP_REMOVE_BONDED_DEVICE,
        &[1, 1, 2, 3, 4, 5, 6],
    );
}

#[test]
fn gatt_server_commands() {
    use opcode as op;
    sync::<_, ()>(&AciGattInit::new(), op::ACI_GATT_INIT, &[]);
    sync::<_, ServiceHandle>(
        &AciGattAddService::new(Uuid::U16(0x180D), ServiceType::Primary, 4),
        op::ACI_GATT_ADD_SERVICE,
        &[1, 0x0D, 0x18, 1, 4],
    );
    sync::<_, ServiceHandle>(
        &AciGattAddService::new(Uuid::U128(UUID128), ServiceType::Secondary, 5),
        op::ACI_GATT_ADD_SERVICE,
        &[&[2], &UUID128[..], &[2, 5]].concat(),
    );
    sync::<_, CharHandle>(
        &AciGattAddChar::new(
            SERVICE,
            Uuid::U16(0x2A37),
            0x0304,
            Properties::NOTIFY,
            Permissions::ENCRY_READ,
            EvtMask::ATTRIBUTE_WRITE,
            7,
            true,
        ),
        op::ACI_GATT_ADD_CHAR,
        &[2, 1, 1, 0x37, 0x2A, 4, 3, 0x10, 0x04, 0x01, 7, 1],
    );
    sync::<_, ()>(
        &AciGattUpdateCharValue::new(SERVICE, CHAR, 5, value(&[0xAA, 0xBB])),
        op::ACI_GATT_UPDATE_CHAR_VALUE,
        &[2, 1, 4, 3, 5, 2, 0xAA, 0xBB],
    );
    sync::<_, ()>(
        &AciGattUpdateCharValueExt::new(link(), SERVICE, CHAR, 1, 0x0506, 0x0708, value(&[0xAA])),
        op::ACI_GATT_UPDATE_CHAR_VALUE_EXT,
        &[1, 8, 2, 1, 4, 3, 1, 6, 5, 8, 7, 1, 0xAA],
    );
}

#[test]
fn descriptor_commands() {
    use opcode as op;
    let descriptor = |uuid| {
        AciGattAddCharDesc::new(
            SERVICE,
            CHAR,
            uuid,
            8,
            value(&[0xAA, 0xBB]),
            Permissions::ENCRY_READ,
            Access::READ | Access::WRITE,
            EvtMask::READ_PERMIT,
            7,
            true,
        )
    };
    sync::<_, DescHandle>(
        &descriptor(Uuid::U16(0x2908)),
        op::ACI_GATT_ADD_CHAR_DESC,
        &[2, 1, 4, 3, 1, 0x08, 0x29, 8, 2, 0xAA, 0xBB, 0x04, 0x03, 0x04, 7, 1],
    );
    sync::<_, DescHandle>(
        &descriptor(Uuid::U128(UUID128)),
        op::ACI_GATT_ADD_CHAR_DESC,
        &[&[2, 1, 4, 3, 2], &UUID128[..], &[8, 2, 0xAA, 0xBB, 0x04, 0x03, 0x04, 7, 1]].concat(),
    );
    sync::<_, ()>(
        &AciGattSetDescValue::new(SERVICE, CHAR, DescHandle::new(0x0506), 0x0708, value(&[0xAA])),
        op::ACI_GATT_SET_DESC_VALUE,
        &[2, 1, 4, 3, 6, 5, 8, 7, 1, 0xAA],
    );
}

#[test]
fn permit_commands() {
    use opcode as op;
    sync::<_, ()>(
        &AciGattWriteResp::new(link(), 0x0102, WriteAnswer::Allow, value(&[0xAA, 0xBB])),
        op::ACI_GATT_WRITE_RESP,
        &[1, 8, 2, 1, 0, 0, 2, 0xAA, 0xBB],
    );
    sync::<_, ()>(
        &AciGattWriteResp::new(link(), 0x0102, WriteAnswer::Refuse(0x80), value(&[0xAA])),
        op::ACI_GATT_WRITE_RESP,
        &[1, 8, 2, 1, 1, 0x80, 1, 0xAA],
    );
    sync::<_, ()>(&AciGattAllowRead::new(link()), op::ACI_GATT_ALLOW_READ, &[1, 8]);
    sync::<_, ()>(&AciGattDenyRead::new(link(), 0x08), op::ACI_GATT_DENY_READ, &[1, 8, 0x08]);
}

#[test]
fn gatt_client_commands() {
    use opcode as op;
    status(
        &AciGattDiscAllPrimaryServices::new(link()),
        op::ACI_GATT_DISC_ALL_PRIMARY_SERVICES,
        &[1, 8],
    );
    status(
        &AciGattDiscPrimaryServiceByUuid::new(link(), Uuid::U16(0x180D)),
        op::ACI_GATT_DISC_PRIMARY_SERVICE_BY_UUID,
        &[1, 8, 1, 0x0D, 0x18],
    );
    status(
        &AciGattDiscAllCharOfService::new(link(), 0x0102, 0x0304),
        op::ACI_GATT_DISC_ALL_CHAR_OF_SERVICE,
        &[1, 8, 2, 1, 4, 3],
    );
    status(
        &AciGattDiscAllCharDesc::new(link(), 0x0102, 0x0304),
        op::ACI_GATT_DISC_ALL_CHAR_DESC,
        &[1, 8, 2, 1, 4, 3],
    );
    status(&AciGattReadCharValue::new(link(), 0x0102), op::ACI_GATT_READ_CHAR_VALUE, &[1, 8, 2, 1]);
    status(
        &AciGattWriteCharValue::new(link(), 0x0102, value(&[0xAA])),
        op::ACI_GATT_WRITE_CHAR_VALUE,
        &[1, 8, 2, 1, 1, 0xAA],
    );
    status(
        &AciGattWriteCharDesc::new(link(), 0x0102, value(&[1, 0])),
        op::ACI_GATT_WRITE_CHAR_DESC,
        &[1, 8, 2, 1, 2, 1, 0],
    );
    sync::<_, ()>(&AciGattConfirmIndication::new(link()), op::ACI_GATT_CONFIRM_INDICATION, &[1, 8]);
}

#[test]
fn l2cap_commands() {
    use opcode as op;
    status(
        &AciL2capConnectionParameterUpdateReq::new(
            link(),
            slots(0x0102),
            slots(0x0304),
            0x0506,
            slots(0x0708),
        ),
        op::ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_REQ,
        &[1, 8, 2, 1, 4, 3, 6, 5, 8, 7],
    );
    sync::<_, ()>(
        &AciL2capConnectionParameterUpdateResp::new(
            link(),
            slots(0x0102),
            slots(0x0304),
            0x0506,
            slots(0x0708),
            slots(0x090A),
            slots(0x0B0C),
            0x0D,
            true,
        ),
        op::ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_RESP,
        &[1, 8, 2, 1, 4, 3, 6, 5, 8, 7, 0x0A, 9, 0x0C, 0x0B, 0x0D, 1],
    );
}

/// The longest value a command takes fills its packet, and one byte more is refused.
#[test]
fn the_longest_values_fill_the_packet() {
    #[track_caller]
    fn fills<'a, const MAX: usize, C: Cmd>(bytes: &'a [u8], cmd: impl Fn(Value<'a, MAX>) -> C) {
        assert_eq!(Value::<MAX>::new(&bytes[..=MAX]), None);
        let params = WriteHci::size(cmd(value(&bytes[..MAX])).params());
        assert_eq!(params, usize::from(u8::MAX));
    }
    let bytes = [0xA5; 255];
    fills(&bytes, |v| AciHalWriteConfigData::new(0, v));
    fills(&bytes, |v| {
        AciGattAddCharDesc::new(
            SERVICE,
            CHAR,
            Uuid::U128(UUID128),
            227,
            v,
            Permissions::NONE,
            Access::NONE,
            EvtMask::NONE,
            7,
            false,
        )
    });
    fills(&bytes, |v| AciGattSetDescValue::new(SERVICE, CHAR, DescHandle::new(3), 0, v));
    fills(&bytes, |v| AciGattWriteResp::new(link(), 1, WriteAnswer::Allow, v));
    assert_eq!(Block::new(&bytes[..=Block::MAX]), None);
    let block = Block::new(&bytes[..Block::MAX]).unwrap();
    assert_eq!(block.get().len(), Block::MAX);
    assert_eq!(WriteHci::size(AciHalUpdaterProgDataBlk::new(0, block).params()), 255);
    fills(&bytes, |v| AciGattUpdateCharValue::new(SERVICE, CHAR, 0, v));
    fills(&bytes, |v| AciGattUpdateCharValueExt::new(link(), SERVICE, CHAR, 1, 0, 0, v));
    fills(&bytes, |v| AciGattWriteCharValue::new(link(), 1, v));
    fills(&bytes, |v| AciGattWriteCharDesc::new(link(), 1, v));
}

/// The longest structure is all the advertising data there is.
#[test]
fn an_advertising_structure_counts_its_value() {
    let bytes = [0xA5; 30];
    assert_eq!(AdStructure::new(0x09, &bytes), None);
    let longest = AdStructure::new(0x09, &bytes[..AdStructure::MAX]).unwrap();
    assert_eq!((longest.ad_type(), longest.value()), (0x09, &bytes[..29]));
    let want = [&[31, 30, 0x09], &bytes[..29]].concat();
    written(&AciGapUpdateAdvData::new(longest), opcode::ACI_GAP_UPDATE_ADV_DATA, &want);
    let empty = AdStructure::new(0x09, &[]).unwrap();
    written(&AciGapUpdateAdvData::new(empty), opcode::ACI_GAP_UPDATE_ADV_DATA, &[2, 1, 0x09]);
}

/// What each reply type reads is what its `decode` does.
#[test]
fn replies_are_read_as_their_decoders_do() {
    fn reply<'a, T: FromHciBytes<'a>>(p: &'a [u8]) -> Option<T> {
        T::from_hci_bytes_complete(p).ok()
    }
    let p: Vec<u8> = (1..=24).collect();
    assert_eq!(reply(&p[..14]), FirmwareDetails::decode(&p));
    assert_eq!(reply(&p[..8]), AnchorPeriod::decode(&p));
    assert_eq!(reply(&p), LinkStatus::decode(&p));
    assert_eq!(reply(&p[..2]), SecurityLevel::decode(&p));
    assert!(reply::<LinkStatus>(&p).is_some());
    let h: GapHandles = reply(&p[..6]).unwrap();
    assert_eq!(
        (h.service, h.device_name, h.appearance),
        (ServiceHandle::new(0x0201), CharHandle::new(0x0403), CharHandle::new(0x0605))
    );
    assert_eq!(
        (h.service.raw(), h.device_name.raw(), h.device_name.value()),
        (0x0201, 0x0403, 0x0404)
    );
    assert_eq!(reply::<GapHandles>(&p[..5]), None);
    assert_eq!(reply::<DescHandle>(&p[..2]).unwrap().raw(), 0x0201);
}

#[test]
fn a_refusal_keeps_sts_code() {
    for code in 1..=u8::MAX {
        let refused = bluenrg2::bt_hci::param::Status::from(code).to_result().unwrap_err();
        assert_eq!(BleStatus::from(refused), BleStatus::new(code));
    }
}

#[test]
fn a_command_and_its_parameters_say_the_same() {
    let params = AciGapInitParams {
        roles: GapRoles::PERIPHERAL,
        privacy: Privacy::Disabled,
        device_name_len: 7,
    };
    let cmd = AciGapInit::from(params);
    assert_eq!(cmd, AciGapInit::new(GapRoles::PERIPHERAL, Privacy::Disabled, 7));
    assert_eq!(*cmd.params(), params);
    assert_eq!(value::<4>(&[1, 2]).get(), [1, 2]);
}

/// Each mask's bits are its module's, alone and together, in a `const` too.
#[test]
fn masks_hold_sts_bits() {
    const OPEN: Properties = Properties::READ.union(Properties::NOTIFY);
    assert_eq!(OPEN, Properties::READ | Properties::NOTIFY);
    assert_eq!(OPEN.into_inner(), props::READ | props::NOTIFY);
    assert_eq!(Properties::new(0x12), OPEN);
    // One bit in both, still set.
    assert_eq!(OPEN | Properties::READ, OPEN);
    assert_eq!(Permissions::AUTHEN_WRITE.into_inner(), permission::AUTHEN_WRITE);
    assert_eq!(EvtMask::NONE.into_inner(), evt_mask::NONE);
    assert_eq!(EvtMask::WRITE_PERMIT.into_inner(), evt_mask::WRITE_PERMIT);
    assert_eq!(EvtMask::READ_PERMIT.into_inner(), evt_mask::READ_PERMIT);
    assert_eq!(Access::SIGNED_WRITE.into_inner(), access::SIGNED_WRITE);
    assert_eq!(GapRoles::OBSERVER.into_inner(), gap_role::OBSERVER);
}
