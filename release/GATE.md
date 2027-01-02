# Release gate

A release needs, recorded in [`gate.json`](gate.json): this checklist run on a watch and written up as
numbered installs in the owner's validation records, their decisions, and a look at the
candidate's GitHub run. The checklist writes a watch's flash, so only the watch's owner
runs it.

## Install and verify

Nothing else on the computer may touch the watch's drive or port during the run: check for
a leftover logger or watcher first (`ps aux | grep -iE 'watch|serial|ttyACM|usbmodem'`).

Use one candidate throughout: `wrist-rs-VERSION.zip` from a CI run or the local recipe
([README.md](README.md)), with its debug zip. Keep each step's console output; every step
that writes flash is a numbered install in the validation records, failures included.
`cmd` below is `.venv/bin/python tools/wrist-cmd.py`, set up as in [INSTALL.md](INSTALL.md)
(the package's `START-HERE.md`), "The tools".

[`tools/gate.py`](../tools/gate.py), run from a checkout at the candidate's commit, walks
this checklist: it does the console and drive work, checks what it can read, asks for each
press, hold and unplug, and keeps every step's output under one directory. The presses that
turn the radio on and off from the Bluetooth page, in steps 19, 23 and 28, it gives itself with
the console's `press`, and it reads the row with `cmd page`: step 8 proves the buttons themselves. Its `gate.log`,
named as it starts, holds all it shows: `tail -f` it to follow the run elsewhere. Before step 3's
build it finds out what later steps need of the computer and the phone, and does not start
without it: for step 25 on macOS, that the terminal may read the watch's drive, and for section
G with a phone on `adb`, that Wristbridge is there and Gadgetbridge is not enabled. On macOS it
keeps the computer awake while it runs. It runs
the sections in the order below: A, C, D when it runs, E, F, G, then B.

### Prepare

1. Beside the zips, `sha256sum -c SHA256SUMS` (macOS: `shasum -a 256 -c SHA256SUMS`).
   Note `build_id`, `image_crc32` and `round_trip_fingerprint` from `manifest.json`.
2. Download a stock `.ota` and check it as INSTALL.md says. Charge the watch above 50 %, and set its clock with
   `.venv/bin/python tools/wrist-time.py`, so step 5 can tell it survived the updates.
3. Build a second copy of the image that names itself `gate-test` in place of the build
   ID, for step 12, with the release's features, `app_features` in
   [`toolchain.json`](toolchain.json):

   ```sh
   cd apps/standalone-boot
   WRIST_RELEASE_BUILD_ID=gate-test cargo build --release \
     --features "$(jq -r '.app_features | join(",")' ../../release/toolchain.json)"
   <objcopy> -O binary target/thumbv8m.main-none-eabihf/release/standalone-boot gate-test.bin
   ```

### A. Update from the build on the watch

The watch runs an earlier wrist-rs with this flash layout
([LAYOUT.md](../apps/wrist-loader/LAYOUT.md)) and room for the candidate. 0.6.0 and earlier have
another layout, and 0.7.0 too little room ([INSTALL.md](INSTALL.md#updating)): they refuse the
candidate's `app.bin`, so install its `.ota` first, as in step 15.

Bluetooth stays off on the watch until section E (`cmd "ble off"`, or `turn off` on its Bluetooth
page as in step 23): a bonded phone in range sets the zone under step 5, and its link keeps step 12's
`gate-test`.

4. First `cmd "power sleep"`: note a `[crash]` line other than `no retained failure`, whose
   `build` names the image that wrote it, then `cmd "power sleep clear-crash"`. Then the refusals: `.venv/bin/python tools/wrist-update.py --loader app.bin` and
   `.venv/bin/python tools/wrist-update.py wrist-rs-VERSION.ota` each
   exit at once with one line and send nothing. Then `.venv/bin/python tools/wrist-update.py
   app.bin`. Expect `[update] ok`, a restart and `state boot`. `cmd "boot;version"`:
   `state boot`, and the build is `build_id`. Once more, pulling
   the cable at about half way and plugging it back in: the next `update` is accepted. Once
   more, killing the tool half way: about 5 s later the console prints `[update] error: no
   data for 5 s; transfer abandoned`, answers `version`, and the next `update` is accepted.
5. The face (`cmd "set face"` reads `rail`): the hours over the minutes, the battery, the day and
   date on the strip, and the minute rolls over on time. The time survived the update.
   `.venv/bin/python tools/wrist-time.py` prints `[rtc] set` and `[rtc] zone …, N change(s) kept`; `cmd time` shows the zone and
   its changes, and still shows them after `reset`. Then a forced change: with `T` fifteen
   seconds ahead as UTC seconds since 1970 (`date +%s`), `cmd "time zone <offset> T
   <offset+60>"`; within 10 s of `T` the face is an hour ahead, the console says
   `[rtc] zone change applied`, and `cmd time` shows the new zone and the calendar an hour on. On USB the watch looks for a due change every 10 s, on
   battery as the minute turns, which is when real changes fall. The same from
   `<offset+60>` to `<offset>` goes back an hour once, and not again in the minute after: `cmd time` shows the zone and the calendar back. Finish with [`tools/wrist-time.py`](../tools/wrist-time.py). After step 13's 16 s hold, step 16's `cmd
   time` shows no zone record.
6. `cmd report 10`, under `[step] park`: SDMMC1 now off, the unused lines analog, RTC
   alarm A off, unused SRAM off in Stop with the SRAM bits of
   [`apps/standalone-boot/src/mmio.rs`](../apps/standalone-boot/src/mmio.rs) and
   [`crates/wrist-flash/src/sram.rs`](../crates/wrist-flash/src/sram.rs) set in `PWR_CR2` and `PWR_CR4`, the compass
   reset to suspend, and `HAPTIC_RST_N (PF2) low, output`: the vibration motor's
   driver in reset. `cmd imu`: counting, carried on, with `steps on`. Under `-- clocks on --`: `ICACHE_CR_EN` set, and
   `RCC_AHB1ENR_BKPSRAMEN` and `RCC_AHB2ENR1_SDMMC1EN` clear (`mmio.rs`).
7. `cmd modules`: each of `view`, `link1` and `link2` reads `expected`. With no alarm on at 12:00, ringing or
   missed (`cmd alarm`), `cmd "set face swiss;time set <today> 11:59:45;page"` wears the Swiss face just before
   12:00 and clears `page`'s maxima. `cmd "page lag 30;time"` before 12:00, wait fifteen seconds, then
   `cmd "page;time"` after 12:00: the page is `face` both times, the probe is still `armed until`, and the longest
   time a task kept the executor is 5 ms at most, `over 5 ms 0 times`. That face and minute are the dearest to
   draw. Put the clock and the zone back with `tools/wrist-time.py`, and the face.
   `cmd "page bus"`: the bus keeps the data window, and `failed 0`.
   The vibration motor: `cmd haptic` ends with the probe, `CHIP_ID 13 (DRV2625 rev 3)`, each
   register as written and `PF2 low`. Wearing the watch, `cmd "haptic alarm"`: a buzz about
   twice a second, felt on the wrist. Within the minute, `cmd "haptic stop"`: the buzzing
   stops and the console says `alarm stopped after … ms`, ending `PF2 low`.
8. Buttons. A short press of each of Up, Down, Back and Select lights the face. `cmd "page
   light on"`, then a short press: the light goes off, and the next press lights the face
   for 3 s. Pages: from the face, Down shows the glances: the heart rate, the alarms, then the
   battery (the charge and its level, `on USB`), and Down again the first; Up goes the other way.
   Up from the face lists the utilities: alarms, Bluetooth and settings; in the settings, `worn on`
   opens the system page (`left wrist`) and `about`
   the version and `build_id` in upper case. `display` there, then `face`: Down shows each face in
   turn, and Back leaves the one worn as it was; on `ground` Select makes the watch white, and again
   dark. Back goes back one step, with the row opened still marked, and holding Back a second returns
   to the face. Select on the face opens the sport list (`[page] sports`).
   Left on the battery, the face comes back within 30 s.
   Hold Down on the face: the first glance comes at once, and after half a second they go by, eight
   a second, until it is let go. Then the same setting an alarm's minute, and held on, the countdown
   starts at 7 s; let go to cancel. `cmd "press down hold 5"` does five steps. Hold Up on the face:
   the utilities are up at once, before the half second. With `ble`, Select held a second on the face
   opens the last sport, without the list first, and held on Bluetooth in the utilities opens its
   page and does not open pairing. On a watch with the GPS module,
   `cmd "set cardio gps on"`; after the next reset `cmd "set cardio gps"` still says
   `gps on, default off`; then `cmd "set cardio default"`. The alarm, worn:
   `cmd "alarm test"` rings it, `[alarm] ringing`, the face lit and showing `alarm`, the motor
   buzzing; a short press of Down stops both, `[alarm] dismissed by short press Down after … s;
   face lit for 3 s, page unchanged` and `[haptic] alarm stopped after … ms`, and the page up before is back. Hold Back until
   the watch restarts, then let go: it comes back to the face with the time still right, and
   `report`'s `RCC_CSR` at handoff names `PIN`, with no `IWDG` or `WWDG` (`SFT` reads set too,
   as at 0.3.0's and 0.3.1's gates). Select held on through a restart would stop in the
   bootloader instead.

### C. The update safety net

12. `.venv/bin/python tools/wrist-update.py gate-test.bin --no-reset`, then unplug. Hold
    Back until the watch restarts: the loader swaps `gate-test` in, and it starts on battery
    with no computer to keep it. Once the face is back, about, last in the settings, shows `GATE-TEST`;
    wait 30 s, then hold Back until it restarts again: the loader puts the previous image
    back. Plug in. `cmd version` shows `build_id`, not `gate-test`, and `boot` shows `state
    boot`.

### D. Stock and back, through the bootloader

Run this section when the candidate's `round_trip_fingerprint` is not `gate.json`'s, or
when INSTALL.md's "Installing an `.ota`" changes. Otherwise the round trip of
`round_trip_release` stands: the loader, and how the recipe packs it, are the ones it ran.

13. Copy off any workouts worth keeping (INSTALL.md, "Workouts"): this section loses them.
    Then back to stock, in two holds of Select that do different things. First the power reset,
    which clears the clock and the zone for step 16 to check: unplug, hold Select about
    16 s, until the screen blanks and the watch restarts by itself, then let go; wrist-rs
    starts, its face reading `set time`. Then into the bootloader, as in INSTALL.md
    ("Installing an `.ota`"): with the cable in, hold Select through the countdown from 7 s
    and the buzz and Restarting screen at about 10 s, until the screen titled Bootloader
    appears, and let go there; held on to 16 s, it resets the power again. Install the stock
    `.ota`. Stock starts and reports its version. A run that starts at step 14 skips step
    16's zone check.
14. From stock, into the bootloader (Select held about 16 s), and a copy of the candidate's
    `.ota` with one byte of its payload changed, under the candidate's name: the bootloader
    refuses it and installs nothing. Note what it shows.
15. Still in the bootloader, the candidate's `.ota` itself: the watch comes up in wrist-rs,
    and `cmd "boot;version"` says `state boot` and the build.
16. Set the time first, since step 13's power reset cleared it, then repeat steps 5 and 6.
17. Back to stock again through the bootloader, as in step 13's second hold, with no power
    reset: nothing after it checks the clock.
18. From stock, the candidate's `.ota` again, as in step 14 but unchanged: wrist-rs,
    `state boot`, the build.

### E. Bluetooth

`ble` below is `.venv/bin/python tools/wrist-ble.py`, with `tools/requirements-ble.txt`
installed, on a computer with Bluetooth on.

Before step 19 turns the radio on, turn Bluetooth off on every phone, and every other computer,
paired with the watch: the console answers only the one connected longest, so one that connects
first takes it from this computer. Step 22 and section G have the phone connected. With one phone
on `adb`, `gate.py` turns that phone's Bluetooth off and on itself, asks when the phone does not
take it, and leaves it at the end as it found it, or says that it could not; `--no-phone` leaves the phone to you.

19. `cmd ble` reads `off (chip asleep)`, as the radio was left. From the face
    (`cmd "press back long"`, even with the page up: its minute without a press then starts whole),
    Up, Down and Select open the Bluetooth page, by the
    buttons or `cmd "press up"`, `cmd "press down"` and `cmd "press select"`, which log `[page]
    utilities, on` its first row, `[page] utilities, on bluetooth` and `[page] bluetooth, on radio`;
    after `[page] bluetooth, on pairing` instead, which a pairing key in trouble gives, Up
    (`cmd "press up"`) marks the radio's row. `cmd page` then reads `[glass] page bluetooth` and, first
    under `Bluetooth`, that row, within 5 s, as `turn on`.
    Select on it, only then: within 30 s `cmd page` reads the row `turn off`, over
    `no phone`, or `phone linked` when a bonded computer nearby reconnects at once (BlueZ
    does), and `cmd ble` reads `advertising as UNA` (`advertising as UNA to bonded centrals` on
    a watch that keeps a bond). `cmd reset`: once it is back, `cmd ble` reads the
    same again.
20. `ble ping` answers `pong`. If this computer isn't bonded yet: on Linux, `ble --pair`
    first, which opens pairing on the watch itself; on macOS, on a watch that keeps another
    computer's bond, `cmd "ble pairing open"` (or `pair a phone` on the Bluetooth page) first, then
    the ping starts a pairing, and the Bluetooth page shows six digits to confirm with Select.
    `cmd "ble bonds"` lists at least one.
    Then pair afresh, the computer's answer coming seconds after the watch's. On Linux,
    with the watch removed from this computer's devices (`bluetoothctl remove`): `ble --pair
    --watch-answer select --host-answer yes --host-delay 4 --switch` prints `the radio is
    still on` for a Select just after the pairing and `the radio is off` for one 3 s later,
    and ends `paired, bonded and trusted`. On macOS, with the watch forgotten there and
    `cmd "ble pairing open"` sent: `ble ping`, Select on the watch's digits, and the Mac's
    dialog left a few seconds; the page reads `pairing`, with nothing for Select to do, until the
    dialog is accepted, then `pairing over`, and a Select then leaves `cmd ble` reading
    `connected` or `advertising`.
21. `ble "boot;version"` answers `state boot` and the build. `.venv/bin/python tools/wrist-time.py --ble` prints
    `[rtc] set` and reads the clock back within 0.25 s.
    Unplug, then `ble --update app.bin`: it ends `kept: state boot`. Still unplugged, the
    soak over the air alone, where the watch sleeps as it does on battery: `.venv/bin/python
    tools/ble-suite.py --air --scenarios console,soak --soak-minutes 30 --gap 120` ends
    `PASSED`. Record its `gauge:` line, the mean of the gauge's AvgCurrent and the drop in
    charge and RepCap. Plug back in: `cmd "boot;version"`, `state boot` and the build.
22. Two centrals and a strap: a heart-rate strap worn and chosen on the sensor page, and this
    computer and a phone both bonded, the phone's Bluetooth on again and disconnected in its
    app, and any other bonded device's Bluetooth off. `cmd reset`, so that the counts start
    again; once the strap is found, `cmd "ble status"` shows `peers=hr:live(…)`. Ask it every
    few seconds to the end of the step: the strap reads `hr:live` throughout. `ble ping
    --listen 150` answers `pong`, the computer first because the console answers the central connected
    longest. While it holds the link, connect the phone from its app
    ([INSTALL.md](INSTALL.md#bluetooth)): `phone=connected+connected` for a minute. The computer
    leaves as the command ends, `phone=connected`. Disconnect the phone, connect it again and
    disconnect it, then `ble ping` brings the computer back: `pong`. With both gone, `cmd ble` reads
    `advertising as UNA to bonded centrals`, and its counts `failures none`, `chip restarts none`,
    `alarms none` and `phone hang-ups` with no reason but `13`.
23. On the Bluetooth page, opened as in step 19, Select on `turn off`, only when `cmd page` reads
    that row, by the button or `cmd "press select"`: within 30 s `cmd page` reads the row `turn on`,
    over `now off`, `cmd ble` reads `off (chip asleep)`, and `ble ping` says no watch is found. The radio
    stays off for section F.

### F. The archive

24. `cmd "archive claim" 60` ends `[archive] claimed`, or `not claimed: it is an archive already`
    on a watch that has one. `cmd "workout start"`, and half a minute later
    `cmd "workout stop" 10`: `[archive] workout … kept as …` for that workout. `cmd reset`: once
    it is back, `cmd "workout list all"` has that workout, `archived as` that number.
25. `cmd "drive on"`: a read-only drive, `WRIST-RS`, whose `ACTIVITY` folder has the workout's
    FIT file, whole. Unmount it (eject it on macOS), then `cmd "drive off"`: `cmd drive` reads
    `off`.
26. `cmd --follow "archive check"` ends `[archive] checked: … whole, 0 not`, as many whole as
    `cmd "workout list all"` has archived and `cmd "archive captures"` lists, which may take a
    minute or more; Ctrl-C then.

### G. Phone sync

A phone keeps the watch connected in [Wristbridge](https://codeberg.org/bride_salon/Gadgetbridge), set up
as [INSTALL.md](INSTALL.md#a-phone) says. The APK is the signed one the release is to give people:
write its version, the commit under *About* and its SHA-256 into the validation records. No other
app on the phone manages the watch: Gadgetbridge, if it has it, is disabled.

With one phone on `adb`, `gate.py` does what it can of the phone's part itself, asks you when the
phone does not link or fetch, checks that no Gadgetbridge is enabled, and saves the APK's version
and SHA-256 with step 27; `--no-phone` leaves all of it to you. The commit under *About* is by hand
either way.

27. Turn Bluetooth on (`cmd "ble on"`, or as in step 19), on the phone too, and connect the watch in Wristbridge. Once it
    has stopped fetching, `cmd "workout list all"` ends each workout `archived as` a number with
    `copied off`, step 24's among them. Unplug, start a workout on the watch, and finish it half a
    minute later: Wristbridge lists it within a minute of `finish`. Plug back in: `cmd "workout
    list all"` has it, `archived as` a number and `copied off`.
28. With the phone still connected, ask `cmd "ble status"` every few seconds for a minute:
    `phone=connected` each time, and `cmd ble` counts no more `phone hang-ups` than before. A phone that
    connects and leaves, over and over, fails this. Then, beside the phone, `.venv/bin/python
    tools/wrist-sync.py --out FOLDER WORKOUT`, a new folder and the newest workout's eight digits,
    saves its FIT file, whole; delete the file, and the same command saves the same bytes again. `cmd
    "ble status"` reads `phone=connected`, and `cmd ble` counts `failures none`, `chip restarts none` and
    `alarms none`. Turn Bluetooth off as in step 23: it stays off for section B.

### B. On battery, last

The gate's one long wait, so it runs after every other section: once it starts, the
rest is unplugging, waiting and plugging back in.

9. Unplug for at least ten minutes; an hour or a night gives better figures. The face
   keeps time, and a short press lights it.
10. Plug back in. The console comes back within a few seconds. If it has not within a
    minute, record the failure; holding Back until the watch restarts, with the cable in,
    brings USB back up.
11. `cmd power`: the input is external, and the last stretch on battery shows its length,
    mean current, charge at each end and the gauge's time to empty; `unanswered input
    reads in a row 0; Stop follows the input`. `stop2_wakes` counts from boot: its rise since
    a `cmd power` just before step 9's unplug, divided by that length in minutes, is the wake
    rate on battery (step 21's update on battery adds its own): expect about thirty-six a minute, from
    the time driver every 2 s, the watchdog's feed every 16 s and the minute's redraw.
    `PWR_INT_L` reads high, and `input interrupts` has gone up by two, the unplug and the
    plug. Under `[lptim]`: `alarms handled over 5 ms late 0`, `Stop entered with one
    unacknowledged 0` and `waits over 2 ms: DIEROK 0, CMPOK 0`; a late alarm is a press
    whose light comes on late. `[crash] no
    retained failure`: nothing panicked or faulted since step 4, through every restart (a
    record resolves with [`tools/wrist-crash.py`](../tools/wrist-crash.py) and this release's zip). Record the mean
    current, the time to empty and the wake rate; a meter in series with the cell gives the
    real floor, if you have one.
    Then the alarm on battery, after those figures, since its ring adds wakes: `cmd "alarm
    HH:MM"` two or three minutes ahead, by the watch's clock, answers `rings in 2 min` (or
    3). Unplug and wear the watch: at that minute it buzzes and the face shows `alarm`, and a
    short press stops it. Plug back in: `cmd alarm` reads `HH:MM off, once` and more `RTC interrupts this boot` than before, `cmd power` `[crash] no retained
    failure`. `cmd "alarm del
    HH:MM"` deletes it.

### Record

29. Write each install into the validation records, with its output; failures too.
30. On `main`, add anything learned to HARDWARE.md.
31. In [`gate.json`](gate.json): the install numbers, `image_crc32` as step 1 noted it, and
    `round_trip_validated` true only if steps 4 to 12 and 19 to 28 passed, and 13 to 18 when
    they ran.
    After a round trip: `round_trip_release` as this version and `round_trip_fingerprint` as
    step 1 noted it.

## Owner decisions

- **`license_distribution_approved`**: wrist-rs is AGPL-3.0-or-later, and each release's
  source, at the commit in its manifest, stays public. The `.ota` is encrypted with the key
  UNA publishes for its bootloader ([NOTICES.md](NOTICES.md)).
- **`notices_reviewed`**: the open items in [NOTICES.md](NOTICES.md).
- **`github_candidate_run_verified`**: the candidate's CI run passed, and its archive
  hashes, attestation and downloads check out without private access.

## Publishing

Commit [`gate.json`](gate.json), tag that commit `vA.B.C` and push the tag. Review the tag's CI run,
then run the firmware workflow on the tag with `publish` set.

The tag's image is the gated one byte for byte: the build ID hashes only what goes into the
binaries ([`build-inputs.txt`](build-inputs.txt)), and `gate.json`, the docs and the
release notes are not among it, so the tag's commit rebuilds the same `loader.bin` and
`app.bin`, with the same CRC; the `.ota` also carries the version it is built as. The recipe
and the publish job refuse a release whose `image_crc32` is not `gate.json`'s. A commit
after the gate that changes an input changes the image, and the gate runs again on the new
candidate.

A loader change is validated on its own, recovery included: the loader has no second
slot.
