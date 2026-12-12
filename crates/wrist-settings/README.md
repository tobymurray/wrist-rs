# Persistent preferences

`wrist-settings` owns no hardware. It uses `wrist-flash::nor::Flash`, with the same
16-byte, once-per-erase programming unit and 8192-byte erase pages as the workout
log. Firmware gives it only `layout::bank2::SETTINGS`: bank 2 pages 196–197,
`0x08388000`–`0x0838BFFF`, opposite unused bank 1 pages. No update partition or
UNA code is involved.

## Preference and live-state inventory

| Preference | Legacy backup words | Readers | Writers |
|---|---|---|---|
| Radio enabled | BKP29R `Flags.radio` | BLE startup and page | `ble on/off`, Select on Bluetooth page, including the fault/retry path |
| Chosen HR strap, including address type | BKP29R + BKP30R | BLE startup goals, strap picker, `hr` status | `hr <address>`, `hr off`, strap picker; `hr retry` changes no preference |
| Alarm minute and enabled | BKP4R | Alarm task, face and console | `alarm HH:MM/on/off` |
| Zone offset and next two UTC transitions | BKP24R–28R | RTC/display, alarm zone-jump handling, workout timestamps and FIT | `time zone`; `time set` deliberately clears it |

BKP4R's **spent/missed** bits remain live state. Ring-in-progress remains RAM only.
The RTC's validity and BKP29R/BKP31R's **time-setting source and timestamp** are not
preferences and never enter flash. Restoration does not start/set the RTC or write
its validity or provenance. Matching alarm configuration keeps its live flags.
Otherwise it is settled through the current alarm window (conservatively spent if
there is no clock); setting the clock still settles it using the existing logic.
This avoids replaying a ring after an ordinary reset, or ringing because settings
were restored. After a PMIC reset the face still asks to set the time.

The saved zone is a schedule; the backup zone is its live cursor. Automatic
transitions continue to update the calendar and backup cursor using the existing
code, without a flash write. Boot retains the cursor only when it equals the saved
schedule or a suffix reached by consuming its transitions. This prevents replaying
an already applied transition on normal resets/updates. A fresh `time set` durably
clears the schedule before moving the calendar; a following `time zone` saves the
host's new schedule. If setting the calendar subsequently fails, the clear remains
committed and the error is reported.

## Version 1 byte format

Each page has 102 slots of 80 bytes (five aligned quad-words); its final 32 bytes
are unused. All integers are little endian. Rust object layouts are never stored.
The envelope, slot size and CRC coverage are fixed for future payload versions;
a future design needing another envelope must preserve this reader's refusal rule.

| Byte offset | Bytes | Meaning |
|---|---|---|
| 0 | 4 | `WRST` |
| 4 | 2 | Payload version, currently 1 |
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
| 32 | 20 | Five explicitly encoded zone words (`Zone::encode`); zero when absent |
| 52 | 12 | Zero |
| 64 | 8 | `SETDONE!` |
| 72 | 4 | CRC-32/ISO-HDLC over bytes 0–63 (`wrist_flash::plan::crc32`) |
| 76 | 4 | Complement of CRC |

The final quad-word is programmed last, then all five are read back. A committed
record has the complete envelope and CRC, canonical field encodings, valid zone
offsets (−840 to +840 minutes), packed transitions and strictly increasing UTC
transition times. Invalid booleans, reserved data and invalid alarm minutes are
rejected. No partially decoded field is used.

Recovery scans both pages without writing. Among valid supported records it uses
serial arithmetic on the 64-bit sequence: a positive distance less than 2^63 is
newer, including MAX→0. Equal sequences with different values, or exactly half-range
separation, block writes. Legitimate records span at most 203 increments. Equal
sequence/value duplicates are harmless. A complete CRC-valid envelope with any
unsupported payload version **anywhere** blocks writes, even if it is older than a
supported record; its bytes are never silently erased. A supported record can still
supply preferences while the journal is read-only. With none, defaults are used.

A torn, corrupt or ECC-failing slot is ignored and counted in the boot diagnostic.
Both corrected and double ECC errors are rejected through the existing guarded
bank 2 reader/NMI catch. Another committed slot remains usable. If there is no
usable record and any occupied/unreadable slot, recovery uses defaults and refuses
writes; it never resurrects backup preferences. There is intentionally no automatic
factory erase for damaged or future formats. Recovery then requires investigation
and an owner-approved repair or firmware supporting the stored version.

## Append, rollover and failure contract

Within one boot, changed values append five quad-words at a time; unchanged values
perform no erase/program. On a full page, erase the other page, verify its complete
blank contents one quad-word at a time, then program and verify the new record.
The page containing the previous committed record is untouched. It remains until a
later rollover, so interrupted erases/programs recover the last readable commit.

After *any* restart, do not append to recovered flash. The first changed value uses
an erase of the other page. An interrupted STM32 program can read all `FF` and still
have programmed ECC bits; scanning for a blank append position cannot establish
that it is writable. This policy also handles erased-looking torn imports. A
change after a restart costs one erase; repeated changes during that boot append.

Firmware serialises transactions with an async mutex, without holding the bank 2
owner across an await. Each write step performs at most one erase, one quad-word
program/read, or one 80-byte verification, then yields. Startup scanning runs before
the executor and preference consumers; pure recovery also exposes a one-slot step
for bounded polling. The shared bank 2 owner serialises individual operations with
workout operations. Bank 1 updates run synchronously on the same executor and cannot
overlap an individual bank 2 operation; they may occur between steps without
invalidating settings. The existing HAL handles controller ownership/cache cleanup.
No settings erase endangers bank 1 update data even if bank select is lost.

Console commands retain their syntax and page buttons retain their actions. BLE
requests still run through the existing queue; their eventual status/success output
follows the commit, not merely queue admission. On success `[settings] saved v1; longest step N us`
reports the longest storage step and precedes the normal response and live radio/strap/alarm/zone changes. Backup/RAM
preferences change only after readback. Errors print `[settings] not saved: ...`,
return failure to the caller and leave its previous live setting in place. A flash
or readback failure blocks subsequent writes until reset/recovery, including a failed
first import. A failure at the commit boundary has an inherently uncertain outcome:
the record might be complete even if the operation reported failure. A reboot may
therefore recover that new value; an error is never a promise that nothing reached
flash. Reset before acknowledgement can likewise recover either the previous record
or a complete new commit, never a torn payload. No-op requests can use an already
selected value even in a read-only journal.

## Migration and downgrade

On a completely blank journal, decode valid legacy flags, alarm configuration and
zone schedule, ignoring live flags/source, and commit one record (including explicit
empty/off values). Malformed legacy fields use their existing decoders' defaults;
invalid zone ordering is rejected. An interruption before that first commit either
leaves blank flash and permits retry, or leaves nonblank/unreadable data and fails
closed. In the latter case legacy settings need owner recovery; there is no safe
way to distinguish a torn first import from loss of every authoritative commit.

Once any usable flash record exists, it is authoritative even for `None`/off. Backup
registers are refreshed for current consumers and compatibility with older firmware.
An intentional `hr off`, `alarm off`, or zone clear therefore cannot be undone by
stale backup registers after a reset or a rollback to backup-only firmware and back.
Older firmware can use/change the mirrored values, but its changes **do not update
flash** and are discarded when this firmware returns. It also cannot restore them
after a PMIC reset. Alarm spent/missed and reachable zone-cursor changes are still
accepted as live state, so rollback does not itself rearm an unchanged alarm. These
are unavoidable downgrade limits without modifying the old firmware. Images from
before the current partition layout may use these pages for another purpose; such
downgrades are not settings-safe. UNA stock recovery erases the kernel-to-end area,
including settings: persistence is across wrist-rs updates, not stock reinstalls.

## Hardware evidence

[The 2026-12-12 scoped validation](../../release/validation/2026-12-12-settings.md)
records normal reset/update recovery, migration, rollover, concurrent workout/update
receives, and measured latency. Real PMIC reset and destructive flash/ECC fault tests
remain pending; host failure injection is the evidence for those cases.
