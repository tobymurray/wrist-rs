# Persistent preferences

`wrist-settings` keeps `Preferences` in a two-page journal on any `wrist-flash::nor::Flash`.
It owns no hardware; the firmware gives it `layout::bank2::SETTINGS`.

Only configuration is stored. How far the alarms have been checked stays live state in the
backup domain, so a reset does not ring one again.

## Record format

Each page holds `SLOTS` records of `RECORD_QUADS` quad-words; the rest of the page is unused.
Integers are little endian.

| Byte offset | Bytes | Meaning |
|---|---|---|
| 0 | 4 | `WRST` |
| 4 | 4 | `VERSION` |
| 8 | 8 | Sequence number |
| 16 | 1 | Radio, 0 or 1 |
| 17 | 1 | Strap absent/public/random: 0/1/2 |
| 18 | 6 | Strap address, least significant byte first, zero when absent |
| 24 | 1 | Wear, `WearOrientation::to_u8`: 0 left wrist, 1 mirrored, 2 inverted |
| 25 | 1 | Zero |
| 26 | 4 | The GATT table every bond was last told of, `wrist_bluenrg2::gatt::fingerprint` |
| 30 | 2 | Zero |
| 32 | 24 | The settings, `Tuning::encode`: every sport's, then each sport's own, `Setting::SPORT`, a half-byte a setting, the low half first: its choice's place, from 1, or 0 where it changes nothing |
| 56 | 36 | Each sport's screens in the wearer's order, `Screens::encode`: a half-byte a screen, its number, 0 after the last; all 0 for a sport left as it is supplied |
| 92 | 4 | Zero |
| 96 | 8 | `SETDONE!` |
| 104 | 4 | CRC-32/ISO-HDLC over bytes 0–95 (`wrist_flash::plan::crc32`) |
| 108 | 4 | Complement of the CRC |

The last quad-word is programmed last, then the whole record is read back. A record is used
only when its envelope, CRC and every field are canonical, but for a sport's screens: one
the sport has not is left out, and the rest of the record stands. Another version is not a
record: change `VERSION` with the format, and a watch with the old one starts from what the
caller gives. A field that reads as its default when zero, as the wear does, extends the
format without a new version: older records read the same, and older firmware refuses a
record that sets it. A screen it does not know it only leaves out.

## Recovery and writes

Recovery reads both pages, writes nothing, and takes the record with the highest sequence,
or the caller's value when there is none. Every write takes a new sequence, numbered past any slot
recovery could not read; when it could read none, the first write erases both pages, and with
them what an image with another format reads.

A value flash is known to hold writes nothing. Within one boot a changed value is appended to
the current page. The first write after a restart, a full page and a retry after a failed write
erase the other page, check it blank and write there, so the last record survives until the
next rollover. Recovered flash is never appended to: a torn program can read as all `FF` and
still carry ECC bits.

## The alarms

`alarms` keeps the list in a journal of its own, `layout::bank2::ALARMS`, that recovers and
writes the same way. Its records follow one another, each as long as its list:

| Quad-word | Bytes | Meaning |
|---|---|---|
| first | 4 | `WRAL` |
| | 2 | `alarms::VERSION` |
| | 2 | How many alarms |
| | 8 | Sequence number |
| four alarms each, zero past the last | 2 | Minute of the day, 0–1439, ascending |
| | 1 | On, 0 or 1 |
| | 1 | Days it repeats on, Monday in bit 0; 0 rings once |
| last | 8 | `SETDONE!` |
| | 4 | CRC-32/ISO-HDLC over the quad-words before |
| | 4 | Complement of the CRC |

## The archive's failures

`failures` keeps how many tries to use the eMMC archive have failed, and the last, in a journal
of its own, `layout::bank2::FAILURES`, that recovers and writes the same way. A record is
`failures::RECORD_QUADS` quad-words:

| Byte offset | Bytes | Meaning |
|---|---|---|
| 0 | 4 | `WRAF` |
| 4 | 4 | `failures::VERSION` |
| 8 | 8 | Sequence number |
| 16 | 4 | How many |
| 20 | 4 | The last one's local time, seconds since 1970, 0 with the clock not set |
| 24 | 8 | Zero |
| 32 | 80 | What failed, printable ASCII, zero past its end |
| 112 | 8 | `SETDONE!` |
| 120 | 4 | CRC-32/ISO-HDLC over bytes 0–111 |
| 124 | 4 | Complement of the CRC |
