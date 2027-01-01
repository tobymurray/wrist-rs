# wrist-rs 0.8.0

| | |
|---|---|
| **Watch** | UNA Watch |
| **Install guide** | [INSTALL.md](INSTALL.md) |

A watch face for the UNA Watch that shows the time, the day and date, and the battery's charge, with workouts recorded from a Bluetooth heart-rate strap, a Concept2 rower or the GPS module, kept on the watch and fetched by a phone or a computer over Bluetooth, alarms, and the console and updates over Bluetooth, in place of the stock firmware. `manifest.json`, in the release zip, names this build's version and source commit.

## Updating from 0.7.0

- Install this release's `.ota` through the bootloader, as in [INSTALL.md](INSTALL.md#installing-an-ota). `wrist-update.py` can't send it to 0.7.0 or earlier, which refuse it, because the image is longer than they have room to take.
- Save your workouts first, with `tools/wrist-fit.py` from 0.7.0's source: installing an `.ota` erases the workout log.
- The install erases the settings and the alarms: the chosen strap, the wear and Bluetooth being on go back to their defaults, and every alarm is lost. Turn Bluetooth on, choose the strap and set the alarms again.
- The clock and time zone are kept, unless you hold Select for the full 16 seconds, which resets the watch's power. Phones and computers stay paired.
- `--revert` can't go back to 0.7.0. Later updates go over USB or Bluetooth as before.

## In this release

New since 0.7.0:

- Workouts are kept on the watch. Each finished workout goes into an archive on the watch's eMMC, with room for up to 4,096, fewer when they are long, and the watch makes the archive by itself on its first start if its place is blank. A return to the stock firmware may erase it.
- Workouts reach a computer without Rust or a copy of the source. `tools/wrist-sync.py`, in the release zip, saves them as FIT files over Bluetooth, and `drive on`, on the console, shows the newest 1,024 as a read-only USB drive ([INSTALL.md](INSTALL.md#workouts)).
- Workouts reach a phone. [Wristbridge](https://codeberg.org/bride_salon/Gadgetbridge/releases), an unofficial build of Gadgetbridge for Android, finds the watch, fetches each workout soon after it ends, and sets the watch's clock ([INSTALL.md](INSTALL.md#a-phone)). It needs this release: 0.7.0 doesn't sync with it.
- The watch serves the Current Time Service: a paired phone or computer that writes the time there sets the watch's clock and zone.
- Run and walk are sports, beside cardio, squash, volleyball and indoor rowing. Each shows pace, distance and time, the lap under way, the laps so far, the heart rate and its zone, the route and the time of day, on screens you can hide and put in order. *Auto lap*, for a run or a walk on a watch with the GPS module and off as supplied, marks a lap each kilometre.
- During a workout, Up and Down go round its screens, Back marks a lap, and Select opens a menu to keep going, pause or finish. Holding Back goes to the face and leaves it recording.
- On a watch with the GPS module, GPS is set for every sport in the settings and changed for a run, a walk or cardio in its *set up*: off, on foot or faster, and under *advanced* the band, *L1 and L5* or *L1 only*, which uses less battery. A run and a walk have it on unless you turn it off. The receiver looks for its fix from when the sport's page opens, and the page says when it is ready.
- Three faces, all new: *Rail*, the hours over the minutes beside a strip with the battery, the day and the date; *Horizon*, the time under the sun or moon on its way across the sky; and *Swiss*, a dial with hands. The face 0.7.0 had is gone. Under `display` in the settings are also a dark or white ground, colours that stay apart with colour blindness, and large text.
- The pages are arranged anew. From the face, Down opens the glances (heart rate, alarms, battery), Up the utilities (alarms, Bluetooth, settings) and Select the sports. Back goes back one step, and holding Back returns to the face. Holding Up or Down scrolls. While a workout records, Select on the face goes to it; otherwise holding Select there opens the last sport.
- A press that only moves between pages, rows or screens acts as the button goes down, where holding it there does no more than scroll or go back.
- The watch says on its own screen when a recording is not being saved, was cut short by a restart or a flat battery, or ended because the log filled, and warns half an hour before it fills.
- Your highest heart rate is a setting, and the heart screen's zones are parts of it.
- A workout has one name everywhere: on the console, on the drive and in its FIT file.
- A full log drops the oldest workout for a row too, as for every sport, with the warning before the start.
- `tools/watch-backup.py`, in the release zip, copies the stock firmware's whole drive before an install, checks the copy, and puts it back ([INSTALL.md](INSTALL.md#before-you-start)).
- A build from source has Bluetooth without asking for it.

## Limits

From the Bluetooth chip:

- Two phones or computers at once, and 4 paired in all. A fifth is refused until one is forgotten with `ble forget <address>`.

By choice, for now:

- The phone app is Wristbridge, for Android only and not in the app stores; Gadgetbridge itself doesn't know the watch. It fetches workouts and sets the clock: no notifications, settings or updates from the phone yet.
- Two connected devices don't share the console: it answers the one that has been connected longest.
- One strap at a time, and heart rate only: no RR intervals and no battery level. The watch doesn't pair with straps, so a Polar H10 in Secure mode sends its heart rate unencrypted.
- The watch stops looking for a strap after about 5 minutes, to save the battery.
- On battery the radio advertises about once a second and keeps an idle connection slow, so finding and answering take longer than on a cable.

Known gaps:

- A phone's connection can still occasionally be lost. The next try mostly works.
- After a phone or computer leaves, the watch calls to that one by itself, in turns with every paired device, so that it reconnects sooner. A phone that connects from a private address, as some Android phones do, gets no calls of its own.
- The calls to a device that left have not been tried with a PM5 connected.
- The PM5 is forgotten when the watch restarts.
- *Auto lap* as a setting has not been tried on a watch, on or off.
- After a spell out of a phone's range, Android can stop reconnecting though the watch is there. Turning the phone's Bluetooth off and on brings it back.
- Battery life is only roughly known. One night on the wrist took about 3 % of the charge in 11 hours by the watch's own gauge, which is coarse at that rate; with GPS on both bands a full charge should last about 10 hours, and on L1 alone about 18.
- macOS's Bluetooth settings may not list the watch: pair a Mac with `tools/wrist-ble.py --pair`.
- A strap that another app holds stops advertising, so the watch can't find it.
- When the archive fills, a new workout takes the place of the oldest, copied off or not, with no warning on the watch: copy off what matters to you. The console's `archive` says how much room is left before that.
- One recording ends when it fills the log, in about 9 hours with GPS or rowing and 98 with heart rate alone. What it holds is kept.
- The watch follows daylight saving for the two changes [`tools/wrist-time.py`](../tools/wrist-time.py) last sent, about a year. Run it again after that, after a change of zone, and after the power is reset. A phone that sets the clock replaces those changes: the zone then moves when the phone sends it.
- Alarms have no snooze.
- No stock apps, notifications, step counting or use of the watch's own heart-rate sensor.
