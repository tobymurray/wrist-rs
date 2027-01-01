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

Installing replaces the watch's kernel, at your own risk.

**[Download](https://tobymurray.github.io/wrist-rs/)** ·
[Releases](https://github.com/tobymurray/wrist-rs/releases) ·
[Install guide](release/INSTALL.md)

<img src="site/face.png" width="240" alt="The watch face: the hours over the minutes in large digits, and a strip down the right side with the battery, the day and an alarm's bell">

## What it does

- Wears the face you choose. *Rail* shows the time, the hours over the minutes, and on a strip
  beside the buttons the battery's level, the day and the date, and a bell while an alarm is due
  within a day. The charge is a number there once it runs low, and always on the battery's glance;
  while a workout records, the way back to it has the battery's place, and one running low takes
  the bell's. *Horizon* has the time under the sun, or at night the moon, on its way across the
  sky, and *Swiss* is a dial with hands. Under `display` in the settings each is seen while it is
  chosen; under it are a dark or a white ground, colours that tell the places apart with red-green
  or blue-yellow colour blindness, and large text, each changed in its row.
- Lights the face as a button goes down. A press that only moves between pages, rows or screens
  acts then too, unless holding that button there does more than scroll or go back to the face; any
  other acts once it is let go. From the face, Down opens the glances (heart rate, alarms,
  battery), Up the utilities (alarms, Bluetooth, settings) and Select the sports. The settings hold GPS for every sport (on a watch with its module), the heart strap, the rower,
  your highest heart rate, how the watch looks and is worn, and the version. Up and Down go round
  each of them, eight steps a second when held; Select opens the row marked, Back goes back one
  step, and holding Back returns to the face. Every page but the *Horizon* and *Swiss* faces has a
  strip beside Select and Back, on whichever side they are worn, that shows what Select does, in
  one colour for glances, one for sports and one for utilities. An arrow before a list's name says
  Back goes to another page rather than to the face. While a workout records, Select on the face
  goes straight to it; otherwise holding Select there opens the last sport. Left alone, a glance
  returns to the face after 30 seconds, and a list or a page of the settings after a minute. The
  heart rate, a sensor list, setting an alarm and a workout not yet started stay up for ten
  minutes, and a recording for as long as it runs. An alarm or a pairing covers whatever is up,
  then gives it back, except a sensor list, whose search it ends.
- Can be worn on either wrist. Select on the system page changes the wear from the left wrist
  to the right, with the buttons' sides swapped, then upside down, with both sides and ends
  swapped and the picture turned half a turn, then back. Each change moves Select, and the strip
  is drawn beside it; Back still goes back to the settings. The console's `wear` does
  the same. Holding any button still resets into the bootloader whatever the wear. The setting
  survives restarts.
- Any number of alarms, each once, every day, on weekdays or at weekends. Alarms under the
  utilities, or Select on their glance, adds one, or lists them in the order of the day to edit,
  turn off or delete: Up and Down change the hour, then the minute, then the days. The console and
  `tools/wrist-time.py --alarm HH:MM` set them too. An alarm buzzes, lights the face
  and shows `alarm` until any button or a minute stops it, follows daylight saving, says
  `missed` if the watch was down at its time, and survives restarts and updates.
- Keeps time through restarts and updates; [`tools/wrist-time.py`](tools/wrist-time.py) sets it from your computer,
  with the next daylight-saving changes.
- Installs updates over USB into a second slot, and goes back to the previous version if
  the watch restarts before the new one has run a while with the computer connected.
  `wrist-update.py --revert` puts the previous version back on purpose.
- Turns off everything the face doesn't use, and sleeps on battery.
- The console, updates and the clock (`wrist-time.py --ble`) over Bluetooth, for a computer it is
  bonded to. The radio stays off until you turn it on, on the Bluetooth page, which also confirms
  a pairing ([INSTALL.md](release/INSTALL.md#bluetooth)). Once the watch keeps a bond, only
  bonded computers can connect; *pair a phone* on the Bluetooth page, or `ble pairing open` on the
  USB console, lets a new one pair for a few minutes, disconnecting the others meanwhile.
  The console's `ble scan` lists the
  Bluetooth LE devices around it, and `ble selftest` checks the radio against its driver's model
  with no device connected. A Bluetooth heart-rate strap, chosen from a list with Select on the
  heart rate or under the settings, or by `hr <address>` (as `ble scan` prints it) on the console, stays connected and
  shows its rate on its own glance, every second. The face says `Bluetooth` across its top
  when that page has something to tell: a pairing key that no longer matches, or a radio
  stopped after a fault.
- Records a workout's heart rate from the strap into flash, started with Select on the
  sport's page. Up and Down then go round its screens, Back marks a lap, with a buzz, and Select
  opens a menu to keep going, pause or finish; what it came to shows once it ends. Holding Back
  goes to the face and leaves it recording, with the way back to it on the face; on *Horizon* and
  *Swiss* a battery running low is shown in its place.
  [`tools/wrist-fit.py`](tools/wrist-fit.py) saves a workout as a FIT file. FIT records the
  workout kinds as cardio training, running, walking, squash under racket, volleyball
  with the generic sub-sport, and indoor rowing. A row also records distance, speed, stroke rate
  and power from a Concept2 PM5 chosen on its workout page or under the settings;
  [BUILDING.md](BUILDING.md#on-the-watch) explains the controls.
  *set up*, under *start* on a sport's page, has its sensors, its screens, to hide, show and
  put in order, and, on a watch with the GPS module, *auto lap* for a run and a walk, and for
  those and cardio GPS off, on foot or faster. Advanced, its last row, has the rest of the
  receiver's settings, and its finer ones make GPS *custom*; a sport keeps only what it changes
  from the settings every sport shares, and *reset GPS* gives that up, but for *auto lap*. A run
  and a walk have GPS on unless it is turned off
  there. One of the finer settings is the band: the receiver tracks L1 and L5 unless *L1 only* is
  chosen, which uses less battery. Holding Select on the sport's page is a shortcut to GPS on or
  off. With GPS on, the receiver looks for its fix from when that page opens until you leave it,
  and the page says when it is ready; the route goes in the FIT file, and the receiver is powered
  down when the workout ends.
  A run or a walk shows its pace, distance and time on one screen, and has others for the lap
  under way, the laps so far, the heart rate and its zone, the whole workout, the route and the
  time of day. With *auto lap* on, it marks laps by distance itself. Without GPS the time
  leads instead, and without a strap there is no heart screen. Zones are parts of the *max heart*
  in the settings.
  From the console, use `workout start gps` to opt in, `set` for the settings and `gps` to check
  the receiver.
- Keeps each finished workout in an archive on the watch's eMMC, and shows them to a computer as
  a read-only USB drive of FIT files ([INSTALL.md](release/INSTALL.md#workouts)).
- Sends each finished workout to an Android phone running
  [Wristbridge](https://codeberg.org/bride_salon/Gadgetbridge), an unofficial build of Gadgetbridge
  ([INSTALL.md](release/INSTALL.md#a-phone)).
- Never writes UNA's bootloader or shared library, so the stock firmware is always one recovery
  away.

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

These crates are published on their own, for any project:

- [`fit-encoder`](crates/fit-encoder) ([crates.io](https://crates.io/crates/fit-encoder),
  [docs](https://docs.rs/fit-encoder)) writes FIT activity files, the format Garmin Connect,
  Strava and others import, as a stream: header first, CRC last, with no allocation.
- [`bluenrg2`](crates/bluenrg2) ([crates.io](https://crates.io/crates/bluenrg2),
  [docs](https://docs.rs/bluenrg2)) builds and decodes the packets of ST's BlueNRG-2
  Bluetooth coprocessor, the watch's radio.
- [`gatt-values`](crates/gatt-values) ([crates.io](https://crates.io/crates/gatt-values),
  [docs](https://docs.rs/gatt-values)) reads and writes the values of standard Bluetooth
  characteristics, such as battery level and current time, refusing what the specifications do
  not allow.

## License

AGPL-3.0-or-later; see [LICENSE](LICENSE). [`crates/bluenrg2`](crates/bluenrg2),
[`crates/fit-encoder`](crates/fit-encoder) and [`crates/gatt-values`](crates/gatt-values) are
MIT OR Apache-2.0, the vendored Embassy crates
keep MIT OR Apache-2.0, and the other notices are in [release/NOTICES.md](release/NOTICES.md).
