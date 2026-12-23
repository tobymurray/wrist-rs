# gatt-values

The values of standard Bluetooth GATT characteristics as types that hold only what the
specification allows, with their bytes both ways. A value read from bytes is checked, and a
refused write names the ATT error its service answers with. `no_std`, no allocation, no
dependencies, and no radio: use it with any Bluetooth stack.

- [Battery Service](https://www.bluetooth.com/specifications/specs/battery-service/) 1.1: Battery
  Level.
- [Current Time Service](https://www.bluetooth.com/specifications/specs/current-time-service-1-1/)
  1.1: Current Time and Local Time Information.

```rust
use gatt_values::battery::{self, Level};
use gatt_values::current_time::{AdjustReason, CurrentTime, DateTime, DstOffset, LocalTimeInformation, TimeZone, Weekday};

let level = Level::new(87).unwrap();
assert_eq!(<[u8; 1]>::from(level), [87]);
assert_eq!(Level::try_from(&[101][..]), Err(battery::Invalid::OutOfRange));

// A phone sets the time: 2026-12-23 14:05:09, a Wednesday, in UTC-5 without daylight saving.
let written = [0xEA, 0x07, 12, 23, 14, 5, 9, 3, 0, 0x02];
let now = CurrentTime::try_from(&written[..]).unwrap();
assert_eq!(now.time, DateTime::new(2026, 12, 23, 14, 5, 9).unwrap());
assert_eq!(now.time.weekday(), Weekday::Wednesday);
assert!(now.reason.contains(AdjustReason::EXTERNAL_REFERENCE));
assert_eq!(<[u8; 10]>::from(now), written);

let local = LocalTimeInformation::try_from(&[-20i8 as u8, 0][..]).unwrap();
assert_eq!(local, LocalTimeInformation { zone: TimeZone::new(-20), dst: Some(DstOffset::Standard) });
assert_eq!(local.utc_offset_minutes(), Some(-300));

// February 30th does not exist: the write is answered Data field ignored.
let refused = CurrentTime::try_from(&[0xEA, 0x07, 2, 30, 0, 0, 0, 0, 0, 0][..]);
assert_eq!(refused.map_err(|e| e.att_error()), Err(0x80));
```

Licensed under either of
[Apache License 2.0](https://github.com/tobymurray/wrist-rs/blob/main/crates/gatt-values/LICENSE-APACHE)
or [MIT](https://github.com/tobymurray/wrist-rs/blob/main/crates/gatt-values/LICENSE-MIT), at your
option.
