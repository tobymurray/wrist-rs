# Changelog

## Unreleased

- `spi::SpiTransport`, behind the `spi` feature: the SPI exchange over `embedded-hal-async`, as a
  bt-hci `Transport`, so its `ExternalController` sends commands and matches their replies.
  Tested against a simulated chip only.
- `VendorEvent::from_params`, ST's event in the parameters bt-hci's `EventPacket` holds.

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
