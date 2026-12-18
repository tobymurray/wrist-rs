# Changelog

## 0.2.2

- `addresses`, the device addresses written in a line of text, as ranges to scrub before a
  capture is shared.

## 0.2.1

- `command_status`, the Command Status event the chip answers a command with.

## 0.2.0

Breaking: `VendorEvent::NumericComparison`'s `value` is a `SixDigits`, not a `u32`. A value
past six digits keeps its six least significant ones, as the Core Specification shows it.

- `SixDigits`, six decimal digits, with `from_low_digits`; `Passkey` names it.
