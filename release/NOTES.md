# wrist-rs 0.7.0

| | |
|---|---|
| **Watch** | UNA Watch |
| **Install guide** | [INSTALL.md](INSTALL.md) |

A watch face for the UNA Watch that shows the time, the day and date, and the battery's charge, with workouts recorded from a Bluetooth heart-rate strap or a Concept2 rower, alarms, and the console and updates over Bluetooth, in place of the stock firmware. `manifest.json`, in the release zip, names this build's version and source commit.

## Updating from 0.6.0

- Install this release's `.ota` through the bootloader, as in [INSTALL.md](INSTALL.md#installing-an-ota). `wrist-update.py` can't send it to 0.6.0 or earlier, which refuse it, because the watch's flash is laid out anew to make room. The `.ota` brings its own loader.
- On 0.6.0, holding Select restarts the watch after about 3 seconds, with no countdown. Keep holding until the USB screen, then let go.
- The clock and time zone are kept, unless you hold Select for the full 16 seconds, which resets the watch's power.
- The alarm, the chosen strap and Bluetooth being on are lost: set the alarm again, turn Bluetooth on, and choose the strap from the list.
- `--revert` can't go back to 0.6.0. Later updates go over USB or Bluetooth as before, and keep settings, alarms and workouts.

## In this release

New since 0.6.0:

- Workouts. Select on the face lists `WORKOUT`, for cardio, then squash, volleyball and indoor rowing, and Select opens one. Select starts it and marks laps; to stop, hold Select, then press it again. The clock must be set first. The face shows a dot while a workout records.
- Each workout records your heart rate every second from the strap, and still records without one. If the strap drops out during a workout, the watch goes on looking for it for longer than usual.
- Workouts save as FIT files, which other fitness software reads, with `tools/wrist-fit.py` over USB or Bluetooth. For now that tool needs a copy of the source and Rust installed: it is not in the release zip ([BUILDING.md](../BUILDING.md#on-the-watch)).
- Indoor rowing from a Concept2 PM5. Choose Connect on the PM5, then find it from the rowing page. A row records distance, speed, stroke rate and power, with heart rate from the strap or else the PM5. The PM5 is forgotten when the watch restarts.
- A route for cardio, on watches with the GPS module. Hold Select on the `WORKOUT` page to turn GPS on, then press Select to start. A hollow pin means it is searching, a solid pin that it knows where you are.
- Any number of alarms, one at most for each minute of the day, each once, every day, on weekdays or at weekends, set on the watch from a new alarms page.
- The watch can be worn on either wrist, or upside down with the picture turned. Select on the new system page changes it.
- Two phones or computers can be connected at once, beside a strap.
- Once the watch has paired with something, only paired devices can connect. To pair another, hold Select on the Bluetooth page: pairing stays open for 3 minutes, or until one pairs. Connected phones and computers are disconnected while it is open, and can connect again afterwards.
- After a phone or computer leaves, the watch calls to that one alone for 10 seconds, then to every paired device for 5, and so on, except while it looks for a strap and during a workout with one. The one that left then loses fewer reconnections near another device that is scanning.
- `try again` on a strap the watch has stopped looking for now brings it back.
- With 4 devices paired, one of them that pairs again under the same address but another address type now replaces its old bond, where it used to be refused.
- Turning Bluetooth off now leaves the radio asleep, which should draw less than holding it in reset did.
- Bluetooth apps can read the battery's charge.
- An Android app that had console output turned on gets it again when the phone reconnects.
- Settings and alarms are now kept through a flat battery or a 16-second hold of Select. The clock and time zone are not.
- Holding a button for 7 seconds starts a countdown, and at 10 the watch restarts. Letting go before then cancels it.
- The watch installs from an ordinary `.ota` file, from stock too: there is no installer app any more.

## Limits

From the Bluetooth chip:

- Two phones or computers at once, and 4 paired in all. A fifth is refused until one is forgotten with `ble forget`.

By choice, for now:

- There is no phone app for the watch. Android's Bluetooth settings pair with it but don't connect: use a BLE app such as nRF Connect ([INSTALL.md](INSTALL.md#bluetooth)).
- Two connected devices don't share the console: it answers the one that has been connected longest.
- One strap at a time, and heart rate only: no RR intervals and no battery level. The watch doesn't pair with straps, so a Polar H10 in Secure mode sends its heart rate unencrypted.
- The watch stops looking for a strap after about 5 minutes, to save the battery.
- On battery the radio advertises about once a second and keeps an idle connection slow, so finding and answering take longer than on a cable.

Known gaps:

- A phone's connection can still occasionally be lost. The next try mostly works.
- A phone that connects from a private address, as some Android phones do, gets no calls of its own when it leaves.
- The calls to a device that left have not been tried with a PM5 connected.
- How much battery the watch uses overnight has not been measured for this release.
- macOS's Bluetooth settings may not list the watch: pair a Mac with `tools/wrist-ble.py --pair`.
- A strap that another app holds stops advertising, so the watch can't find it.
- When the workout log fills, the oldest workouts go, saved or not, and the watch warns before you start. A row instead doesn't start, or stops, rather than drop a workout not yet saved.
- The watch follows daylight saving for the two changes [`tools/wrist-time.py`](../tools/wrist-time.py) last sent, about a year. Run it again after that, after a change of zone, and after the power is reset.
- Alarms have no snooze.
- No stock apps, notifications, step counting or use of the watch's own heart-rate sensor.
