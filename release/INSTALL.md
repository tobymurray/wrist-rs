# Start here

This guide puts wrist-rs on a watch running stock firmware, updates it, and takes the watch
back to stock. The [release notes](NOTES.md) say what is new.

## Before you start

You need:

- A UNA Watch with its original modules and LS012 display, charged above 50 %: the
  bootloader refuses to install on a low battery.
- A USB-C **data** cable, and a Linux or macOS computer with Python 3.10 or newer.
- The stock firmware's `.ota`, for the way back (below).

Back up the whole of the watch's USB drive, and export what the stock apps can: going back
to stock is not promised to keep your data. [`tools/watch-backup.py`](../tools/watch-backup.py)
copies the drive exactly, and its `verify` reads the drive a second time to check the copy. With
the drive connected, find it with `lsblk` (`diskutil list` on macOS), then:

```sh
sudo python3 tools/watch-backup.py backup usr /dev/sdX watch-backup
sudo python3 tools/watch-backup.py verify watch-backup /dev/sdX
```

Download the stock `.ota` **before installing**: from UNA's
[kernel releases](https://github.com/UNAWatch/una-kernel-public/releases), or their
[earlier releases](https://github.com/UNAWatch/una-sdk/releases). Check its SHA-256 against
the one that page shows, and stop if any digit differs:

```sh
sha256sum UnaWatch-Kernel_VERSION.ota        # macOS: shasum -a 256 UnaWatch-Kernel_VERSION.ota
```

Check the download too: in the folder holding the zips and `SHA256SUMS`,
`sha256sum -c SHA256SUMS` (macOS: `shasum -a 256 -c SHA256SUMS`), and once more inside
the extracted package. `gh attestation verify wrist-rs-VERSION.zip --repo
tobymurray/wrist-rs` shows which workflow and commit built it.

## Installing an `.ota`

wrist-rs and the stock firmware both install through the watch's bootloader, from a file
copied to its drive. Each install replaces whatever firmware the watch runs, and wrist-rs's
settings and recordings with it.

<img src="images/install-ota.svg" width="600" alt="Installing an .ota: hold Select until the USB screen, 10 to 16 s, copy the .ota to UNA BOOT, unplug and choose Continue">

1. Hold **Select** until the bootloader's USB screen, then let go: from wrist-rs, at about
   7 seconds the watch counts down from 3 (letting go then cancels), and at 10 it buzzes and
   shows **Restarting**; keep holding until the USB screen follows. From stock, or from a
   watch that does not respond, it takes about 16 seconds, when the watch's power resets.
   Connect the data cable: a drive called **`UNA BOOT`** appears.
2. Remove any `.ota` already in the root of `UNA BOOT`. Copy the one to install there,
   eject the drive safely, and unplug the cable: the menu takes **Continue** only once it is
   out. Choose **Continue**, on battery. If the drive does not appear, try the hold again
   with a cable and port you know carry data. If the file is refused, check its SHA-256
   again.

The 16-second hold, which resets the watch's power, clears its clock and zone; the
shorter hold from wrist-rs keeps them. **Factory Reset** is not this: it returns the watch
to its original firmware, losing every release since. Do not use it for recovery.

## Stock to wrist-rs

Install the package's `wrist-rs-VERSION.ota` as above. The watch restarts into wrist-rs.
Plug the cable back in: wrist-rs is a serial console, not a USB drive. Set up the tools
(next), run `.venv/bin/python tools/wrist-cmd.py "boot;version"` until `boot` says
**`state boot`**, check that the build is `manifest.json`'s `build_id`, and set the time.
If no face appears after a few minutes, go back to stock (below).

## The tools

On Linux, let your user open the watch's port, and keep ModemManager off it:

```sh
sudo cp tools/60-wrist-rs.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

On macOS, allow the accessory when asked. Then, on either:

```sh
python3 -m venv .venv
.venv/bin/python -m pip install -r tools/requirements.txt
.venv/bin/python tools/wrist-time.py                   # sets the watch to this computer's time and zone
.venv/bin/python tools/wrist-cmd.py "boot;version"     # any console command; "help" lists them
```

`wrist-time.py` sends the local time and the zone's next two daylight-saving changes, which
the watch applies by itself. Run it again within a year, after a move to another zone, and
after the watch's power is reset (Select held 16 s, or a flat battery), which clears the
zone with the clock. `wrist-time.py
--print` shows what it would send, without a watch, and `--ble` sends it over Bluetooth
([Bluetooth](#bluetooth)).

The tools find the watch by its USB ID, 1209:d1a1, which is requested from pid.codes and
not yet assigned, so it may change in a later release. `--port` names the port instead
(`/dev/ttyACM0` on Linux, `/dev/cu.usbmodem*` on macOS). Close any other program using the
port first.

## Updating

```sh
.venv/bin/python tools/wrist-update.py app.bin
```

The tool checks the transfer's CRC, has the watch write its second slot and restart into
it, then waits for **`state boot`**. A failure before the restart leaves the current
version. After it, the new version is kept once it has run a while with the computer
connected; a restart before then brings the previous one back. Check `boot` and `version`
before trying again, rather than restarting a new version repeatedly.

A version that lays the watch's flash out differently, or is longer than the running one has room
for, can't be sent this way, and the watch refuses it: install its `.ota` instead
([Installing an `.ota`](#installing-an-ota)). 0.7.0 and 0.8.0 are two, from any earlier version.
0.6.0 and earlier restart after about 3 seconds of the hold, with no countdown.

To go back to the version the last update replaced, once the new one is kept:
`.venv/bin/python tools/wrist-update.py --revert`, or `tools/wrist-ble.py --revert` over
Bluetooth. The watch copies it back from its second slot, so nothing needs to be sent; it
then has to keep itself as an update does. Run it again to return. After the watch has put
a version back by itself, or after an install from stock, there is nothing to go back to,
and the watch says so.

The loader is separate, and only when the release notes ask for it:
`.venv/bin/python tools/wrist-update.py --loader loader.bin`. It has no second slot, so a
power cut while it is written needs the recovery below. Keep the cable in, and check
`boot;version` afterwards.

If the watch reports a crash, `power` shows its record, and [`tools/wrist-crash.py`](../tools/wrist-crash.py)
decodes it if this release wrote it: `.venv/bin/python tools/wrist-crash.py manifest.json
"<the [crash] line>"`. Keep the debug zip and `manifest.json` with any report.

## Bluetooth

The radio is off until you turn it on. From the face, press Up, then Down to `Bluetooth`, then
Select, and Select again on `turn on`: the row becomes `turn off`, over `no phone` while the
watch waits for a computer. Select there turns it off, and the choice survives restarts and
updates.

Once a computer has paired, the watch answers the computers it has paired with and no others,
and more than one can be connected at once. To pair another, press Down until `pair a phone` is
marked, then Select, or send `ble pairing open` on the console
(`.venv/bin/python tools/wrist-cmd.py "ble pairing open"` with the cable in). The row then reads
`stop pairing`, over `until` a time a few minutes on, unless `forget and pair` or `pair again` is
there. Until then, or until a computer pairs, any
computer can connect, one at a time: a paired one is disconnected, and connects again afterwards.
Pairing doesn't open while an update is arriving over Bluetooth. Select on `stop pairing`, or
`ble pairing close`, ends it sooner.
If the watch can't read which computers it has paired with, the console says so and it pairs
none until it reads them, trying again by itself. Until the first read, none can connect either;
opening pairing lets one already paired in meanwhile.
A paired computer that forgot the watch but still connects to it, with no other connected,
pairs again without this: the watch shows its digits as ever.

From Linux, with the cable in, pairing needs no button on the watch: the tool reads the
watch's number over the cable and confirms it.

```sh
.venv/bin/python -m pip install -r tools/requirements-ble.txt
.venv/bin/python tools/wrist-ble.py --pair
.venv/bin/python tools/wrist-ble.py "boot;version"     # any console command, over the air
.venv/bin/python tools/wrist-ble.py --update app.bin   # waits, over the air, for state boot
.venv/bin/python tools/wrist-ble.py --revert           # the version the last update replaced
.venv/bin/python tools/wrist-time.py --ble             # the clock, zone and --alarm, with no cable
```

A pairing started from the computer's own Bluetooth settings, as **UNA**, shows six digits
on the Bluetooth page: press Select if the computer shows the same six, Back if not.

macOS's Bluetooth settings may not list the watch. Pair a Mac with the tool instead: run
`.venv/bin/python tools/wrist-ble.py "ble"` with the radio on, and the Bluetooth page shows six
digits; press Select if the Mac shows the same six. With the cable in,
`.venv/bin/python tools/wrist-ble.py --pair` works on a Mac too: it shows the watch's six digits
and asks whether the Mac shows the same. Do either to pair again after the Mac forgets the watch.

For the console on Android, pair **UNA** in Bluetooth settings, then connect from a BLE app; for
workouts, see [A phone](#a-phone). In nRF Connect,
open **Bonded**, find **UNA**, and choose **Connect with autoConnect** from the menu beside
**Connect**. After turning Bluetooth back on, tap **Connect** again if the app stays
disconnected. If console output stops after reconnecting, open **Nordic UART Service** and
enable notifications on the **TX Characteristic** again. If the app already shows them as
enabled, turn them off and back on. An update that moves the characteristic can clear its
subscription even when the phone reconnects using the same bond.
If the watch reports an old key, forget **UNA** in Android's Bluetooth settings and pair again.

If a computer finds nothing and the watch was ever paired with UNA's phone app, force-stop the
app and send `ble disconnect` on the console.

An update over the air is kept once the new version has an encrypted link to the computer,
as an update over USB is once the computer connects; a restart before then brings the
previous version back. The loader is updated only over USB.

`ble bonds`, on the console, lists the bonded computers; `ble forget <address>` removes one.
Forget the watch on that computer too. The watch keeps 4 bonds: a fifth computer's pairing
fails until one is forgotten. If the face says `Bluetooth` across its top, that page says why.
`forget and pair`: a computer has a key the watch no longer has; forget the watch in its
Bluetooth settings (`bluetoothctl remove <address>` on Linux) and pair again. While only
paired computers can connect, one the watch has forgotten can't, and no new notice shows:
open pairing, forget the watch on that computer, and pair again. `pair again`: a
computer lost its key for the watch and its pairing failed; pair again from it. Either goes once
that computer has a secure link again, or when Bluetooth is turned off. The tools say
what to do, in one line, when they can't reach the watch.

## A phone

[Wristbridge](https://codeberg.org/bride_salon/Gadgetbridge/releases), for Android, fetches your workouts
and sets the watch's clock. It is an unofficial build of [Gadgetbridge](https://gadgetbridge.org),
which doesn't itself know the watch. It needs wrist-rs 0.8.0 or later.

1. Download the APK on the phone, check its SHA-256 against the one its release gives, and open it.
   Android asks you to allow installs from the browser or file manager you opened it with.
2. Turn the watch's Bluetooth on ([Bluetooth](#bluetooth)). If it has paired with a phone or computer
   before, choose `pair a phone` too.
3. In Wristbridge, allow nearby devices and location, which finding the watch needs. Open *Device
   discovery*, tap **UNA**, and choose to pair. The watch's Bluetooth page shows six digits: press
   Select if the phone shows the same six, Back if not. Allow Wristbridge to access the watch when
   Android asks. If no digits come on a watch that has paired before, pairing may have closed, a few
   minutes after it opened: choose `pair a phone` again. One paired with 4 phones or computers
   already refuses another until one is forgotten ([Bluetooth](#bluetooth)).

The first connection fetches every workout in the watch's archive, which takes a few minutes if
there are many. After that each one arrives soon after you finish it, while the phone is in
range. *Synchronize*, on the watch's card, asks for them at once.

To pass workouts on to other apps, turn on *Enable Health Connect Export* in Wristbridge's settings,
under *External Integrations*, *Health Connect*, and *Sync after device sync* to have it happen by
itself.

Let one app on the phone manage the watch: if Gadgetbridge has it too, remove it there, or the two
compete for the connection. Report problems with Wristbridge [to its own
project](https://codeberg.org/bride_salon/Gadgetbridge/issues), not to Gadgetbridge.

## A heart-rate strap

With Bluetooth on, and the strap worn so that it advertises, press Down on the face to the
sensor page, then Select: the watch lists the heart-rate straps it hears,
nearest first. Up and Down move, Select chooses, and Back leaves without choosing. The rate
then shows, large, on the sensor page. Select there opens the list again with
your strap first; Select on it offers `forget it`, and `try again` once the watch has stopped
looking for it.

On the console, `ble scan` lists the devices around the watch, and `hr <address>` chooses
one as it lists it. `hr` shows the strap's state and reading, `hr retry` looks for it again
after it has stopped, and `hr off` forgets it.

The watch keeps the strap across resets, updates and a flat battery; installing an `.ota` forgets
it. It stops looking after about 5 minutes without finding the strap or hearing from it. A strap
that a phone app holds stops advertising, so the watch can't find it until the app lets go.

## Workouts

A finished workout goes into the watch's own log, which drops the oldest as it fills. One recording
that fills it all, in about 9 hours with GPS or rowing and 98 with heart rate alone, ends there and
is kept: the watch warns half an hour before, and says why it ended until you press a button
with the screen lit. It also says when it can't save a recording, which it keeps trying to do, and
when a restart or a flat battery cut one short; what was saved by then is kept.

The archive, on the watch's eMMC, has room for many more. The watch makes it within a minute or so of
its first start, if its place is blank, and copies the log's workouts there, then each one you
finish. To check:

```sh
.venv/bin/python tools/wrist-cmd.py "archive claim" 60
```

It ends `claimed`, or `not claimed: it is an archive already`. If something else is in its place, the
watch leaves that alone. `archive claim discard` then puts the archive there, and what was there is
lost: your workouts, if the watch says it is, or may be, an archive, but for those still in the log.

To copy workouts off, with the cable in:

```sh
.venv/bin/python tools/wrist-cmd.py "drive on"
```

The watch's port goes away and comes back beside a read-only drive, **`WRIST-RS`**, whose `ACTIVITY`
folder has the newest 1,024 workouts as FIT files, each named by its start, its sport and the eight
digits `workout list` shows. If nothing mounts it, find it with `lsblk` and
`udisksctl mount -b /dev/sdX`. Once they are copied, unmount it (`udisksctl unmount -b /dev/sdX`;
eject it on macOS), then:

```sh
.venv/bin/python tools/wrist-cmd.py "drive off"
```

It answers `already` if the eject has ended the drive. A workout finished while the drive is on is
not on it, and may wait until it is off to be archived.

Or over Bluetooth, from a computer the watch has paired with ([Bluetooth](#bluetooth)):

```sh
.venv/bin/python tools/wrist-sync.py --out workouts
```

It saves the workouts not yet in that folder. With `--ack` it also tells the watch that they are
safely stored, and `workout list` then says `copied off`. An Android phone fetches them by itself
([A phone](#a-phone)).

When the archive is full, a new workout takes the place of the oldest, and the log soon drops its own
copies, so copy off what matters to you. `archive` says how much room is left, and
`.venv/bin/python tools/wrist-cmd.py --follow "archive check"` reads every record: after a minute or
more it ends `checked: … whole, 0 not` if nothing is wrong, and Ctrl-C stops listening.

The workout page shows `archive failed` while a finished workout could not be archived. The watch
tries again after the next one, or a restart. `archive` says why the last try failed: if that is
`Unread`, `archive give up` loses the record that does not read, unless the log still has it, and the
watch goes on.

## Back to stock, and out of any failure

If the watch still runs wrist-rs, copy your workouts off first ([Workouts](#workouts)): treat the
archive as lost once stock is back.

Install the stock `.ota` as above, from any state the watch is in. Stock starts and reports
its version. Compare apps, settings and data with your backup. To put back the whole drive as
`watch-backup.py` copied it, over everything now on it:

```sh
sudo python3 tools/watch-backup.py restore watch-backup /dev/sdX
```
