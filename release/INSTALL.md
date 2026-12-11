# Start here

This guide puts wrist-rs on a watch running stock firmware, updates it, and takes the watch
back to stock. The [release notes](NOTES.md) say which stock version it needs and what is new.

## Before you start

You need:

- A UNA Watch with its original modules and LS012 display, running **the stock firmware
  version the [release notes](NOTES.md) name**, charged above 50 %.
- A USB-C **data** cable, and a Linux or macOS computer with Python 3.10 or newer.
- That stock version's `.ota` file, for the way back (below).

**Run the installer only on the stock version the release notes name**, not even its dry
run on another version: the dry run already erases and programs a page of flash that other
versions may use. Putting that version over a newer stock firmware through the recovery
below has not been tried.

Back up the whole of the watch's USB drive, and export what the stock apps can: going back
to stock is not promised to keep your data.

Download the `.ota` **before installing**: from UNA's
[releases](https://github.com/UNAWatch/una-sdk/releases), the one for the version the
watch runs now. From 1.7.0 on, UNA's [kernel releases](https://github.com/UNAWatch/una-kernel-public/releases)
carry the same file. Check its SHA-256 against the one that page shows, and stop if any
digit differs:

```sh
sha256sum UnaWatch-Kernel_VERSION.ota        # macOS: shasum -a 256 UnaWatch-Kernel_VERSION.ota
```

Check the download too: in the folder holding the zips and `SHA256SUMS`,
`sha256sum -c SHA256SUMS` (macOS: `shasum -a 256 -c SHA256SUMS`), and once more inside
the extracted package. `gh attestation verify wrist-rs-VERSION.zip --repo
tobymurray/wrist-rs` shows which workflow and commit built it.

## Stock to wrist-rs

<img src="images/stock-to-wrist-rs.svg" width="720" alt="From the stock firmware to wrist-rs: open Wrist-rs, its dry run reads Checking, then the image CRC; hold Select 3 s; Installing; wrist-rs">

1. Connect the data cable. Stock firmware shows the watch's storage as a USB drive (not
   `UNA BOOT`, which is the recovery's drive).
2. In `Apps/ImageInstaller/` on the watch, back up and then remove any older installer,
   `Install_*.uapp` or `wrist-rs-installer_*.uapp`, and any `ARM_INSTALL` and old logs.
   Copy the **Wrist-rs** app, the package's `first-install/Apps/ImageInstaller/`,
   into it: exactly `wrist-rs-installer_VERSION.uapp` and `image.bin`. Neither `app.bin`
   nor `image.bin` is an `.ota`. From the extracted package, with `WATCH` set to where the
   watch's drive is mounted:

   ```sh
   WATCH="/run/media/$USER/<drive>"    # macOS: WATCH="/Volumes/<drive>"
   mkdir -p "$WATCH/Apps/ImageInstaller"
   cp first-install/Apps/ImageInstaller/* "$WATCH/Apps/ImageInstaller/"
   ls "$WATCH/Apps/ImageInstaller"
   ```

3. Eject the drive safely, unplug, and restart the watch: stock finds a newly copied app
   only when it starts. Then open **Wrist-rs** from the launcher, on battery. It
   reads `Checking` while it runs its dry run, which checks the image and tests flash
   without replacing anything. A passing dry run shows eight hex digits, the wrist-rs
   image's CRC-32, and "Dry run passed": they should be the digits in `INSTALL-CRC.txt`.
   Anything else is a refusal
   ([`apps/image-installer/README.md`](../apps/image-installer/README.md), "What the
   screen says"). **Back** leaves without installing.

   <img src="images/installer-checking.png" width="160" alt="Checking: reading the wrist-rs image and testing flash, nothing is replaced">
   <img src="images/installer-ready.png" width="160" alt="The dry run passed: the wrist-rs image's CRC-32 in large digits, to compare with INSTALL-CRC.txt; Select lit amber">
   <img src="images/installer-no-image.png" width="160" alt="A refusal: No image, the wrist-rs image.bin is missing, empty or unreadable">
4. Plug in and copy `Apps/ImageInstaller/install.log` to your computer. Check it against
   `manifest.json`: the CRC and size, a plan within bank 1 pages 48 to 115, staging in
   bank 2 pages 128 to 195, `past stock` with `0 of 23 not blank`, a successful unlock
   test and flash test, and `dry run passed`. `Stock N` on the watch, or `past stock` with
   more than 0, means the stock firmware is larger than this installer allows: it is not the
   version the release notes name, and nothing was attempted.
   If the log is missing, anything mismatches, or it refused: stop, remove the installer's
   files from the watch, and keep the logs.
5. Only once the dry run is right: eject, unplug, and open **Wrist-rs** again. It
   runs the dry run again, and installs only from a dry run that passes in the same run. When it
   shows the CRC from `INSTALL-CRC.txt`, **press and hold Select**, which the screen
   marks in amber. The screen reads "Hold
   to install" and counts 3, 2, 1 while a ring fills; keep holding until it reads
   `Installing`, after 3 seconds. **The hold is the decision.** Letting go early cancels
   it.

   <img src="images/installer-hold.png" width="160" alt="Hold to install wrist-rs: the countdown at 2 over the CRC, the ring a little under half round">
6. The screen reads `Installing` for some seconds while it stages the image, then the watch
   restarts into wrist-rs. Do not interrupt its power. `Refused -N` means the stock
   firmware was not replaced: plug in, save `install.log` and `stage.log`, and stop. If no
   face appears after a few minutes, go back to stock (below).

   <img src="images/installer-installing.png" width="160" alt="Installing: replacing the stock firmware with wrist-rs, do not interrupt power">
   <img src="images/installer-refused.png" width="160" alt="Refused -3: stock is unchanged, keep install.log and stage.log">
7. Plug the cable back in. wrist-rs is a serial console, not a USB drive. Set up the tools
   (next), run `.venv/bin/python tools/wrist-cmd.py "boot;version"` until `boot` says
   **`state boot`**, check that the build is `manifest.json`'s `build_id`, and set the
   time.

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

The radio is off until you turn it on. Press Down from the face until the page reads
**BLUETOOTH**, then Select: it reads `discoverable` while it waits for a computer. Select
again turns it off, and the choice survives restarts and updates.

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

If a computer finds nothing and the watch was ever paired with UNA's phone app, force-stop the
app and send `ble disconnect` on the console.

An update over the air is kept once the new version has an encrypted link to the computer,
as an update over USB is once the computer connects; a restart before then brings the
previous version back. The loader is updated only over USB.

`ble bonds`, on the console, lists the bonded computers; `ble forget <address>` removes one.
Forget the watch on that computer too. The watch keeps 4 bonds: a fifth computer's pairing
fails until one is forgotten. If the face shows `see Bluetooth`, the Bluetooth page says why.
`forget & pair`: a computer has a key the watch no longer has; forget the watch in its
Bluetooth settings (`bluetoothctl remove <address>` on Linux) and pair again. `pair again`: a
computer lost its key for the watch and its pairing failed; pair again from it. The tools say
what to do, in one line, when they can't reach the watch.

## A heart-rate strap

With Bluetooth on, and the strap worn so that it advertises, press Down from the face to the
sensor page, after **BLUETOOTH**, then Select: the watch lists the heart-rate straps it hears,
nearest first. Up and Down move, Select chooses, and Back leaves without choosing. The rate
then shows on the face and, large, on the sensor page. Select there opens the list again with
your strap first; Select on it offers `forget it`, and `try again` once the watch has stopped
looking for it.

On the console, `ble scan` lists the devices around the watch, and `hr <address>` chooses
one as it lists it. `hr` shows the strap's state and reading, `hr retry` looks for it again
after it has stopped, and `hr off` forgets it.

The watch keeps the strap across resets and updates, and forgets it when its power is reset
(Select held 16 s, or a flat battery): choose it again then. It stops looking after about 5
minutes without finding the strap or hearing from it. A strap that a phone app holds stops
advertising, so the watch can't find it until the app lets go.

## Back to stock, and out of any failure

<img src="images/wrist-rs-to-stock.svg" width="600" alt="From wrist-rs back to the stock firmware: hold Select until the USB screen, 10 to 16 s, copy the .ota to UNA BOOT, unplug and choose Continue">

1. Have the checked `.ota` and your backup ready. Hold **Select** until the bootloader's
   USB screen, then let go: from wrist-rs, at about 7 seconds the watch counts down from 3
   (letting go then cancels), and at 10 it buzzes and shows **Restarting**; keep holding
   until the USB screen follows. From stock, or from a watch
   that does not respond, it takes about 16 seconds, when the watch's power resets.
   Connect the data cable: a drive called **`UNA BOOT`** appears.
2. Copy the `.ota` to the root of `UNA BOOT`, eject it safely, and unplug the cable: the
   menu takes **Continue** only once it is out. Choose **Continue**, which installs the file
   it finds, on battery. If the drive does not appear, try the hold again with a cable and
   port you know carry data. If the file is refused, check its source, size and SHA-256
   again.
3. Stock starts and reports its version. Compare apps, settings and data with your backup.
   The installer's files can stay in `Apps/ImageInstaller/`: it does nothing until it is
   opened and the hold confirms it.

The 16-second hold, which resets the watch's power, clears its clock and zone; the
3-second way from wrist-rs keeps them. **Factory Reset** is not this: it returns the watch
to its original firmware, losing every release since. Do not use it for recovery.
