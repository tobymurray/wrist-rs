# Changelog

## Unreleased

- **Breaking:** `hal::LinkStatus::index` takes a `ConnHandle`.
- `spi::SpiTransport`, behind the `spi` feature: the SPI exchange over `embedded-hal-async`, as a
  bt-hci `Transport`, so its `ExternalController` sends commands and matches their replies.
  Tested against a simulated chip only.
- `Event::from_params` and `VendorEvent::from_params`, the event in the parameters bt-hci's
  `EventPacket` holds.
- `header_answered`, whether the chip gave an answer to a header or nothing drives the line.
- Commands for advertising data (`ACI_GAP_UPDATE_ADV_DATA`, `ACI_GAP_DELETE_AD_TYPE`), descriptors
  (`ACI_GATT_ADD_CHAR_DESC`, `ACI_GATT_SET_DESC_VALUE`), the answers to a permit request
  (`ACI_GATT_WRITE_RESP`, `ACI_GATT_ALLOW_READ`, `ACI_GATT_DENY_READ`) and the updater, by opcode
  and in `cmd`; `HCI_LE_SET_SCAN_RESPONSE_DATA`'s opcode.
- Hardware Error, Number Of Completed Packets and LE Long Term Key Request decode, as do ST's
  `GATT_WRITE_PERMIT_REQ`, `GATT_READ_PERMIT_REQ`, `GATT_READ_MULTI_PERMIT_REQ` and
  `GATT_PREPARE_WRITE_PERMIT_REQ`; `evt_mask` holds the bits that ask for these four. They came
  as `Unknown` or `LeUnknown` before.
- `cmd`: ST's commands as bt-hci commands, which its `ExternalController` sends and matches to
  their replies, with their parameters and return parameters typed. `ServiceHandle`,
  `CharHandle` and `DescHandle` are the chip's own services, characteristics and descriptors;
  `CharHandle::value` is the handle of its value.
- `BleStatus` converts from bt-hci's `Error`, which misnames ST's codes.
- `num_hci_cmd_pkts`, the commands the chip will take, on `Event::CommandComplete` and
  `Event::CommandStatus`; and bt-hci's `Opcode` at the crate root.
- `defmt::Format` for the crate's types, behind the `defmt` feature.
- `Hash` on `ConnTiming`, `SecurityLevel`, `AuthenticationRequirement`, `Uuid`, `Service`,
  `Characteristic`, their lists and the `hal` replies.

## 0.2.3

- `opcode::ACI_GATT_READ_HANDLE_VALUE`, a local attribute's value, and `handle_value`, the value
  in its reply. A client configuration descriptor reads as two bytes for each link.
- `hal::LinkStatus::index`, where a connection is among the links.

## 0.2.2

- `addresses`, the device addresses written in a line of text, as ranges to scrub before a
  capture is shared.

## 0.2.1

- `command_status`, the Command Status event the chip answers a command with.

## 0.2.0

Breaking: `VendorEvent::NumericComparison`'s `value` is a `SixDigits`, not a `u32`. A value
past six digits keeps its six least significant ones, as the Core Specification shows it.

- `SixDigits`, six decimal digits, with `from_low_digits`; `Passkey` names it.
