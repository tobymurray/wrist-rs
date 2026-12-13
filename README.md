<p align="center">
  <img src="release/images/logo.svg" width="160" alt="The wrist-rs logo: a watch with a console prompt on its face">
</p>

# wrist-rs

Open-source Rust firmware for the UNA Watch: it shows the time, updates itself over USB,
and steps aside whenever you want the stock firmware back.

> [!IMPORTANT]
> wrist-rs is an independent project, not affiliated with or endorsed by UNA. Please don't
> contact UNA support about problems with it; [open an issue](https://github.com/tobymurray/wrist-rs/issues)
> here instead.

Installing replaces the watch's kernel, at your own risk. The installer runs only on the
stock firmware version named at the top of the [release notes](release/NOTES.md); a newer
stock version is not supported until they name it.

**[Download](https://tobymurray.github.io/wrist-rs/)** ·
[Releases](https://github.com/tobymurray/wrist-rs/releases) ·
[Install guide](release/INSTALL.md)

<img src="site/face.png" width="240" alt="The watch face: the day and date above the time in large digits, the battery's charge below, inside a ring">

## What it does

- Shows the time, the day and date, and the battery's charge.
- Lights the face when you press a button; Up and Down step to the battery, Bluetooth, sensor, workout and about pages.
  Left alone, a page goes back to the face within seconds; the sensor and workout pages and the strap list
  within minutes, the Bluetooth page not while a pairing waits on it, and the workout page not while it records.
- One daily alarm, set from the console or with `tools/wrist-time.py --alarm HH:MM`. It
  buzzes, lights the face and shows `ALARM` until any button or a minute stops it, follows
  daylight saving, says `MISSED` if the watch was down at its time, and survives restarts and
  updates.
- Keeps time through restarts and updates; [`tools/wrist-time.py`](tools/wrist-time.py) sets it from your computer,
  with the next daylight-saving changes.
- Installs updates over USB into a second slot, and goes back to the previous version if
  the watch restarts before the new one has run a while with the computer connected.
  `wrist-update.py --revert` puts the previous version back on purpose.
- Turns off everything the face doesn't use, and sleeps on battery.
- The console, updates and the clock (`wrist-time.py --ble`) over Bluetooth, for a computer it is
  bonded to. The radio stays off until you turn it on, on the Bluetooth page, which also confirms
  a pairing ([INSTALL.md](release/INSTALL.md#bluetooth)). The console's `ble scan` lists the
  Bluetooth LE devices around it, and `ble selftest` checks the radio against its driver's model
  with no device connected. A Bluetooth heart-rate strap, chosen from a list with Select on the
  sensor page or by `hr <address>` (as `ble scan` prints it) on the console, stays connected and
  shows its rate on the face and the sensor page. On battery the face takes a new rate with its
  redraw each minute, and every second for a short while after a press; on a cable and on the sensor page,
  every second. Above the date the face shows Bluetooth's rune
  only when the phone's link is news: blue linked, white while it connects or pairs, amber struck
  through when the radio stops after a fault. The Bluetooth page shows the same rune beside its
  state, and grey at rest, when the face shows none.
- Records a workout's heart rate from the strap into flash, started with Select on the
  workout page, lapped with Select, and stopped by holding Select and pressing it again; the face marks a recording with a dot,
  and [`tools/wrist-fit.py`](tools/wrist-fit.py) saves a workout as a FIT file.
- Never writes UNA's bootloader or shared library, so the stock firmware is always one recovery
  away. The installer records its outcome in a page the library leaves blank.

It runs on the watch's STM32U5A5, is built on [Embassy](https://embassy.dev), and needs the
original modules and LS012 display.

## Install, update and recover

[release/INSTALL.md](release/INSTALL.md) installs wrist-rs from the stock firmware, updates
it, and takes the watch back to stock.

## Build

```sh
cd apps/standalone-boot
cargo build --release
```

[BUILDING.md](BUILDING.md) covers the rest, [CONTRIBUTING.md](CONTRIBUTING.md) the rules a
change follows, and [HARDWARE.md](HARDWARE.md) what the firmware relies on about the board.

## Crates

Two crates are published on their own, for any project:

- [`fit-encoder`](crates/fit-encoder) ([crates.io](https://crates.io/crates/fit-encoder),
  [docs](https://docs.rs/fit-encoder)) writes FIT activity files, the format Garmin Connect,
  Strava and others import, as a stream: header first, CRC last, with no allocation.
- [`bluenrg2`](crates/bluenrg2) ([crates.io](https://crates.io/crates/bluenrg2),
  [docs](https://docs.rs/bluenrg2)) builds and decodes the packets of ST's BlueNRG-2
  Bluetooth coprocessor, the watch's radio.

[`exfat-append`](crates/exfat-append), not yet published, reads an exFAT volume over an async
block device, refuses any volume it does not expect, and appends files to a directory in an
order a reset cannot break, with every sector write checked first: the eMMC workout archive's
file system.

## License

AGPL-3.0-or-later; see [LICENSE](LICENSE). [`crates/bluenrg2`](crates/bluenrg2),
[`crates/fit-encoder`](crates/fit-encoder) and [`crates/exfat-append`](crates/exfat-append)
are MIT OR Apache-2.0, the vendored Embassy crates keep MIT OR Apache-2.0, ChaN's FatFs in
[`vendor/fatfs-r0.15`](vendor/fatfs-r0.15), built only for host tests, keeps its BSD-style
licence, and the other notices are in [release/NOTICES.md](release/NOTICES.md).
