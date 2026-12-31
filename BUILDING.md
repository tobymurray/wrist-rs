# Building

## What you need

- [rustup](https://rustup.rs); [`rust-toolchain.toml`](rust-toolchain.toml) pins the compiler and target.
- An `objcopy`: the `llvm-tools` rustup component, `arm-none-eabi-objcopy`, or
  `cargo objcopy` from `cargo-binutils`.
- Python 3 with [`tools/requirements.txt`](tools/requirements.txt), for the host tools.
- For the release zip: Docker and UNA's kernel repository, as
  [release/README.md](release/README.md#build-locally) describes.

## The image

```sh
cd apps/standalone-boot
cargo build --release
rustup component add llvm-tools
"$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-objcopy -O binary \
    target/thumbv8m.main-none-eabihf/release/standalone-boot app.bin
```

`cargo build --release --features usb-log` also keeps `embassy-usb`'s own log of the link,
which the console's `usblog` prints. `--features ble-probe` adds `ble probe` to the console: the
chip's firmware and updater versions and its anchor period, one `key=value` line each. It also
adds `ble restart`, which resets the chip through its pin behind the driver's back, and `ble
restart updater`, which starts the chip's updater, so a check can watch the driver find the
restart and bring the chip back. `ble probe gatt services|records|values` fills the GATT table
until the chip refuses, to measure how much room is left; `ble off` then `ble on` after it puts
the image's own table back. `ble probe snapshot` prints the driver's snapshot of the chip,
and `ble probe security` sends the phone's unencrypted link another security request. `ble probe
stop` sends `ACI_GAP_SET_NON_DISCOVERABLE` twice in a row. `ble probe refuse <status>` and `ble
probe refuse scan <status>` answer the core's next command, or the next scan's start, with that
status without sending it, and `ble probe lose link` gives the core the next connection as a lost
read. Build a `ble-probe` image with `--profile probe` in place of `--release`, which may not fit
in flash; it goes into `target/…/probe`.

The console's `version` prints the image's version, build ID and CRC:

```text
[usb] standalone-boot VERSION+local build 4f1e9a07c3d2 crc 6D81FE53
```

The ID is 12 hex digits hashing the tracked files that go into the binaries, listed in
[release/build-inputs.txt](release/build-inputs.txt), with `-dirty` when one of them has
an uncommitted change, and then hashing the edits too. A commit that touches none of them,
such as a docs change, keeps the ID and the image's bytes. `python3 tools/firmware_build.py`
prints that hash, which is the ID of the release recipe's build.

A build that differs from the recipe's hashes how into its ID, and names it after the
version: each feature beyond the release's (`app_features` in
[release/toolchain.json](release/toolchain.json)), and `local` for any build
outside the recipe, since the binary holds the checkout's and Cargo's paths
([release/README.md](release/README.md#the-recipe) has the rest). So `cargo build --release` with no
features is `+no-emmc-write.local`, and the plain, `emmc-write` and `usb-log` builds have three IDs. The report's `[step] build` line also gives the
source hash, as `<ID> (<hash>+local)`. `WRIST_RELEASE_BUILD_ID=<name> cargo build
--release --features emmc-write` names a build with the release's features instead, and is refused with others.

The CRC is the CRC-32 of the image's own bytes in flash, computed once at boot (`crc
pending` for its first moments), and the same that `tools/wrist-update.py` prints when it
sends that app.bin, so it names exactly what the watch runs; `report` and the about page
show it too.
`python3 tools/test-build-id.py` checks all this, building the image several ways in a
clone of HEAD.

## The loader

```sh
cd apps/wrist-loader
cargo build --release
<objcopy> -O binary target/thumbv8m.main-none-eabihf/release/wrist-loader loader.bin
```

[apps/wrist-loader/LAYOUT.md](apps/wrist-loader/LAYOUT.md) has the flash map and the
update flows. The loader has no second slot, so replace it only when release notes ask,
with the stock firmware file at hand.

## Checks

Each tree is its own workspace; Clippy stays at zero warnings.

```sh
# Repository root
cargo test --workspace
cargo clippy --workspace --all-targets

# apps/standalone-boot, then apps/wrist-loader
cargo build --release
cargo clippy --release
```

`python3 tools/test-release.py`, which needs `pyelftools`, tests the release recipe.
`cargo run -p wrist-display --example pages -- target/pages` writes raw frames of the
pages on the host, which [`tools/wrist-frame.py`](tools/wrist-frame.py) `--raw` makes PNGs; the
[lists and widgets](crates/wrist-display/README.md) have examples of their own.

After editing [`l10n/`](l10n), `cargo run -p wrist-l10n-gen` regenerates the messages
and locale tables; `cargo test --workspace` fails until it has been run.

[`tools/extract_pinmap.py`](tools/extract_pinmap.py), which needs `pdftotext`, regenerates
[`crates/wrist-board/src/pins.rs`](crates/wrist-board/src/pins.rs) from the UNAcore schematic.

[`tools/fit-profile.py`](tools/fit-profile.py) regenerates fit-encoder's sports, sub-sports, swim
strokes and exercise categories from Garmin's FIT profile when Garmin updates it.

### The download page

```sh
rustup target add wasm32-unknown-unknown
mkdir -p target
gh api --paginate 'repos/tobymurray/wrist-rs/releases?per_page=100' > target/releases.json
rm -rf _site
python3 tools/build-site.py target/releases.json _site
python3 tools/build-simulator.py target/releases.json _site/simulator   # or --tree _site/simulator, for this checkout
python3 -m http.server -d _site
```

[`tools/test-simulator.py`](tools/test-simulator.py), which needs Node, checks the simulator's
frames against native builds. `site/simulator/current` is this tree's pages; a release is built
with the one in its tag, or else with the directory named for its series here.

## On the watch

The image is a serial console on USB: `/dev/ttyACM*` on Linux, where
[`tools/60-wrist-rs.rules`](tools/60-wrist-rs.rules) lets your user open it, and `/dev/cu.usbmodem*` on macOS.

```sh
python3 -m venv .venv && .venv/bin/pip install -r tools/requirements.txt
.venv/bin/python tools/wrist-update.py app.bin        # --loader loader.bin for the loader
.venv/bin/python tools/wrist-update.py --revert       # the version the last update replaced
.venv/bin/python tools/wrist-time.py
.venv/bin/python tools/wrist-cmd.py "boot;version"    # "help" lists the commands
```

Stop anything else holding the port first. After an update, wait until `boot` says
`state boot` before resetting, or the previous version comes back.
[`tools/wrist-crash.py`](tools/wrist-crash.py) decodes the crash record `power` shows, given the failing
build's release zip, `manifest.json` or image. The UNA Dev Tool hears the image's UART as well, under the conditions in
[HARDWARE.md](HARDWARE.md#debug-and-boot).

`workout list` on the console names the newest workouts in the log and the archive, and
`workout list all` every one, by eight hex digits, as the drive and the FIT files do, and labels
them cardio, running, squash, volleyball, or rowing.
`workout start running`, `squash` or `volleyball` starts one, as Select on the
sport's workout page does, opened from the sport list on the face's Select.
`tools/wrist-fit.py ID` saves one the log still has as a FIT file, ID being its first four digits or more,
rendered on this machine by `cargo run -p wrist-fit` from the log the watch sends,
and marks it saved once the file is whole. A full log drops its oldest workouts, wherever else they
are; once only a few more fit before one neither archived nor saved goes, Select on the workout page
warns first, and `workout list` says how many fit, how many such it dropped, where each is, and
which of those not archived are saved.
`workout mark given-up ID` lets one go without a copy.

While one records, Back marks a lap and Select opens a menu: `keep going`, `pause`, `finish`.
While paused nothing is recorded and the time stands still, and the menu is `resume`, `finish`. A
menu left open closes by itself. `workout lap`, `pause`, `resume` and `stop` do the same from the
console.

`disk` names the eMMC and what is on it. `drive usr` shows the host the stock firmware's files as
a read-only USB drive, to be backed up, and `drive on` the FIT files of wrist-rs's own archive,
once there is one; `drive off`, an eject, a pulled cable or no computer using it for a while ends
either.

A build with `--features emmc-write`, as releases are, makes the archive on the eMMC by itself,
in the `GUI` run ([HARDWARE.md](HARDWARE.md), "eMMC regions under stock"), if all of that run
reads and is blank. If not, the console says what is in the way, each boot looks again,
and `archive claim discard` makes the archive all the same. Each finished workout then
goes there from the log, saved or not, unless given up, and goes again if the archive has let go
of it or is another since. If a record that no longer reads stops that, `archive give up` loses
the record and goes on. Sensor captures have a part of the archive to themselves, so none costs a
workout its place.

A workout that still fails to go there after a few tries shows `archive failed` on the workout
page until it does or is marked saved or given up. `archive` then says how many tries have
failed and why the last did, which outlasts a restart, and `archive check`, in any build, reads
every record and lists those that are not as they were written.

Indoor rowing, chosen from the sport list, records from a Concept2 PM5. Choose Connect on the
PM5 and disconnect other apps from it first. With no PM5 chosen its workout page says `connect`:
Select opens the PM5 picker, turning Bluetooth on if it was off; there Up and Down move and
Select chooses. The page then says `finding PM5` until the PM5 sends fresh status; Select waits
instead of scanning again, and Back leaves the page with the connection still being made. Once it
says `PM5 ready`, Select starts, and the rest is as in the other workouts. If the PM5 stops
answering, the page says so, and before a start Select retries it. The settings' `rower` row opens
the picker to choose another PM5, retry it or forget it; while a row is recorded it can only be
retried. The choice lasts until reset. On the console, `ble scan` lists the PM5,
`ble pm5 <address> (random)` (or `(public)`, as printed) chooses it, `ble pm5 off` lets it go, and
`workout start rowing` starts a row.

A row records, each second, the distance since its start, speed, strokes a minute, the last
stroke's power and heart rate, from the strap or else the PM5. A measurement that did not
arrive stays missing, and a PM5 at rest reads zero speed, rate and power. The time is the
watch's, from the start to the finish, rests included and pauses left out; this does not download
the PM5's own workouts. A row takes more room a second in the same log as the other workouts, so
less fits.
`tools/wrist-fit.py` names its file `...-rowing-ID.fit`; `--dump-out FILE` also saves the raw
log.

Two commands test the watch without touching it. `press <up|down|back|select> [long]` hands
the button task a debounced press, and `press <up|down> hold [steps]` the steps of a held one,
eight a second. Neither can stand in for the hold to the restart, which still needs a hand, and
`power` counts these presses apart from real ones, a hold once. `page` says how long the last
press that changed the screen, real or not, took to do so: from when it was given (as the button
went down, once it was let go, or once held long enough) until the page began to be sent to the
panel, and until all of it was.
`press pin <tl|bl|tr|br> [long]` presses a button by where it sits on the case instead, and
gives whatever that button means for the current wear. `wear [left|mirrored|inverted]` shows
or sets the wear (left wrist, right wrist with the sides swapped, or turned half a turn), and
lists the button each role is on, as Select on the system page cycles it. A new wear is saved
with the settings and kept across restarts. `wear inverted` also turns the picture half a
turn. A hold resets into the bootloader whatever the wear.
`set` lists the GPS settings every sport shares, your highest heart rate and how the watch looks,
each with its default, its choices and what it costs the battery, if measured; `set cardio` lists a
sport's own.
`set cardio gps on` changes one, `set cardio gps default` gives that back, and `set cardio default`
all of them. They are the rows the watch has under GPS, `max heart` and `display`, from the same
definitions ([`tuning.rs`](crates/wrist-logic/src/tuning.rs)), and are kept across restarts. The receiver is
given them as a workout's page or its start powers it on, and one changed while it runs at once,
recording or not. The console says how it answered, as
`[gps] PAIR80 answered 0`: `PAIR80` for movement, `PAIR72` for the lowest satellite used and
`PAIR58` for the weakest signal. `set band L1` has it track L1 alone for less battery; a running
receiver is switched to another band without being turned off, its GNSS stopped and started
again around the band, and the `[gps] L1 setup done; tracking L1` line says which it tracks; a
workout's receiver line names each band it tracked.

`set face rail|horizon|swiss`, `set ground dark|white`, `set colours coral|distinct` and
`set text normal|large` are the rows under `display`: `distinct` tells the places apart with
red-green or blue-yellow colour blindness, and `large` makes words a size larger where they
fit. `set running screens` lists a sport's screens in their order, then those hidden, `set
running screens pace lap heart` shows those three in that order, and `set running screens
default` gives the sport its own again.

`page dump`
writes the frame last drawn, upright whatever the wear, one run-length row a line, and
[`tools/wrist-frame.py`](tools/wrist-frame.py) makes it a PNG. To compare it with the host's
render, pass the example what the watch was showing, with `horizon` or `swiss`, `white`,
`distinct` and `large` for a face and a look other than the ones supplied (it prints its usage for the other pages):

```sh
.venv/bin/python tools/wrist-cmd.py "press select"
.venv/bin/python tools/wrist-frame.py face.png --raw-out face.raw
cargo run -p wrist-display --example face -- 09:11 2026-10-23 100 host.raw
.venv/bin/python tools/wrist-frame.py --raw face.raw --compare host.raw face.png
```

`imu record start` keeps the accelerometer's samples at 50 Hz, with the step counter's count
every 4 s, for up to 28 minutes; `imu record stop` ends it, and
[`tools/wrist-imu-record.py`](tools/wrist-imu-record.py) saves it as CSV. The recording holds
the RAM an update is staged in until `imu record clear`.

```sh
.venv/bin/python tools/wrist-cmd.py "imu record start"
.venv/bin/python tools/wrist-cmd.py "imu record stop"
.venv/bin/python tools/wrist-imu-record.py walk
```

## Bluetooth

The image keeps the radio off until `ble on` on the console; `ble off`
turns it off again. That choice, the chosen strap and the alarms are kept in flash
([wrist-settings](crates/wrist-settings/README.md)); a power reset clears the clock and the
zone. The radio's choice is also noted in a backup register, so it holds through an update that
changes the settings' format, unless a power reset comes first. The console answers over the air only to a
bonded computer, over an encrypted link, and takes application updates but never the
loader. On battery the radio advertises about once a second, or as on the cable while
pairing is open, and keeps an idle link slow; `ble profile battery|cable|auto` forces one
timing for testing.

From Linux, with the watch also on USB, pairing needs no button: the tool confirms the
watch's number over the USB console.

```sh
.venv/bin/pip install -r tools/requirements-ble.txt
.venv/bin/python tools/wrist-cmd.py "ble on"
.venv/bin/python tools/wrist-ble.py --pair
.venv/bin/python tools/wrist-ble.py "ble;boot"
.venv/bin/python tools/wrist-ble.py --update app.bin   # waits, over the air, for state boot
.venv/bin/python tools/wrist-time.py --ble             # the clock, zone and --alarm, with no cable
```

[`tools/wrist-sync.py`](tools/wrist-sync.py) saves the watch's finished workouts as FIT files
over Bluetooth, over the sync service a phone uses
([PROTOCOL.md](crates/wrist-sync-proto/PROTOCOL.md)); it needs no Rust toolchain.

`wrist-time.py --ble` connects and secures the link before it sends the time on a second
boundary, then reads the clock back. A console tool gets either link from
[`tools/wrist_port.py`](tools/wrist_port.py)'s `open_link`.

An update that arrived over the air is kept once USB is configured or an encrypted
Bluetooth link is up. BlueZ keeps a bonded watch's services: after a build that changes
them, `bluetoothctl remove <address>` and pair again.

The watch can also scan for any Bluetooth LE device: `ble scan [s]` lists advertisers by
address, signal, name and services. `hr <address>`, as the scan prints it, keeps that heart-rate
strap chosen until `hr off`, reconnecting after a reset; `hr` alone shows its status and rate, and `hr retry`
looks for it again once it has stopped.

[`tools/ble-suite.py`](tools/ble-suite.py) runs the Bluetooth regression scenarios
unattended against a bonded watch on USB, judges each from the console, and writes its log
and `result.json` under `target/ble-suite/`; `--help` lists the scenarios and their options.
On battery timing, as `ble` reports it, it gives a reconnect longer to encrypt: a Linux
computer reopens the link at the watch's slow interval.
[`tools/hr-sim.py`](tools/hr-sim.py) plays a heart-rate strap from a Linux host, and
[`tools/hr-sim-bumble.py`](tools/hr-sim-bumble.py) one that misbehaves on request.

```sh
.venv/bin/python tools/ble-suite.py --image app.bin --soak-minutes 30   # app.bin: the running image
```

## Working on InscribedDisc

The face is drawn with [InscribedDisc](https://crates.io/crates/inscribed-disc), developed
in [tobymurray/watch-apps](https://github.com/tobymurray/watch-apps). To build against a
checkout beside this repository, uncomment its line under `[patch.crates-io]` in the root
[`Cargo.toml`](Cargo.toml).
