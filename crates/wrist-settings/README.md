# Persistent preferences

`wrist-settings` keeps `Preferences` in a two-page journal on any `wrist-flash::nor::Flash`.
It owns no hardware; the firmware gives it `layout::bank2::SETTINGS`.

Only configuration is stored. The alarm's spent and missed flags, the clock's validity and
how it was set stay live state in the backup domain. At boot `Preferences::live_alarm` and
`Preferences::live_zone` keep that live state when it still matches the saved configuration,
so a reset neither rings an alarm again nor replays a zone change already applied.

## Record format

Each page holds `SLOTS` records of `RECORD_QUADS` quad-words; the rest of the page is unused.
Integers are little endian.

| Byte offset | Bytes | Meaning |
|---|---|---|
| 0 | 4 | `WRST` |
| 4 | 2 | Payload version, `VERSION` |
| 6 | 2 | Record size, 80 |
| 8 | 8 | Wrapping sequence number |
| 16 | 1 | Radio, 0 or 1 |
| 17 | 1 | Strap absent/public/random: 0/1/2 |
| 18 | 6 | Strap address, least significant byte first, zero when absent |
| 24 | 1 | Alarm present: 0/1 |
| 25 | 1 | Alarm enabled: 0/1 |
| 26 | 2 | Alarm minute, 0–1439; zero when absent |
| 28 | 1 | Zone present: 0/1 |
| 29 | 3 | Zero |
| 32 | 20 | `Zone::encode`; zero when absent |
| 52 | 12 | Zero |
| 64 | 8 | `SETDONE!` |
| 72 | 4 | CRC-32/ISO-HDLC over bytes 0–63 (`wrist_flash::plan::crc32`) |
| 76 | 4 | Complement of the CRC |

The last quad-word is programmed last, then the whole record is read back. A record is used
only when its envelope, CRC and every field are canonical.

## Recovery

Recovery reads both pages and writes nothing. The newest valid record by serial arithmetic
on the sequence wins. A valid record of another version anywhere, two records that cannot
be ordered, or occupied flash with no valid record makes the journal read-only. A completely
blank journal starts from the backup registers' legacy preferences.

## Writes

An unchanged value writes nothing. Within one boot a changed value is appended to the
current page. The first write after any restart, and a full page, erase the other page,
check it blank and write there, so the previous record survives until the next rollover:
a torn program can read as all `FF` and still carry ECC bits, so recovered flash is never
appended to. A flash or readback error makes the journal read-only until the next boot.

[The 2026-12-12 validation](../../release/validation/2026-12-12-settings.md) records the
first run on a watch.
