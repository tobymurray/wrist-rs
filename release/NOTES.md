# wrist-rs 0.6.0

| | |
|---|---|
| **Stock firmware** | **1.7.0** only. The installer runs on no other version. |
| **Watch** | UNA Watch |
| **Install guide** | [INSTALL.md](INSTALL.md) |

A watch face for the UNA Watch that shows the time, the day and date, and the battery's charge, with a daily alarm, a Bluetooth heart-rate strap's reading, pages for the battery, Bluetooth, the strap and the build, and the console and updates over Bluetooth, in place of the stock firmware. `manifest.json`, in the release zip, names this build's version and source commit.

## In this release

New since 0.5.0:

- A Bluetooth heart-rate strap. With Bluetooth on, its rate shows on the face, grey once it is a few seconds old, and large on a new sensor page, between the Bluetooth and about pages, which otherwise says what the watch is doing and what you can do.
- On battery, to save it, the face takes a new heart rate with its redraw each minute, and every second for a short while after a press; the sensor page, and the face on a cable, update every second. On the console, `page hr cable|battery|auto` overrides this.
- Choosing a strap: on the sensor page, Select lists the heart-rate straps nearby, nearest first; Up and Down move, Select chooses, Back leaves. Your chosen strap leads the list, and Select on it offers `forget it`. On the console, `hr <address>` chooses one, as `ble scan` prints it, `hr` alone shows its state and reading, `hr retry` looks again after it has stopped, and `hr off` forgets it.
- The chosen strap is kept across resets and updates. Like the alarm, it is lost when the watch's power is reset: a 16-second hold of Select, or a flat battery.
- If the strap isn't found, or stops sending, for about 5 minutes, the watch stops looking, to save the battery, and the sensor page says so. Select on the sensor page, then on the strap, offers `try again`. In this release `try again` often doesn't bring the strap back: if it doesn't within a minute, choose the strap again from the list.
- A Polar H10 on firmware 4.3.2 or later, with Polar's Secure mode on, asks to pair when it connects. The watch declines and says so on the console; the strap stays connected and its heart rate arrives unencrypted, as it needs no encryption. Turning Secure mode off in Polar Flow stops the request. Pairing with straps is planned for later.
- A Polar H10 whose firmware update changes its Bluetooth address, as the update from 3.x to 4.x does, has to be chosen again.
- The face shows Bluetooth's symbol above the date only while a link is worth noticing: white while a computer connects or pairs, blue once the link is secure, amber and struck through after a fault. The Bluetooth page shows the same symbol over its state.
- The sensor page and the strap list stay up for 10 minutes before going back to the face, and the Bluetooth page stays as long as a pairing's digits wait on it. The other pages still go back after 10 s.
- When the radio fails to start, the watch tries again by itself, and after repeated failures holds it and tries again an hour later; the face shows `see Bluetooth`, and the Bluetooth page `failed` and the time of the next try. Select turns it off, and again starts it afresh.
- The watch keeps at most 4 bonds: a fifth computer's pairing is refused, and the console says to `ble forget` one first. A computer already bonded can pair again, replacing its own bond.
- `tools/wrist-update.py --revert`, or `tools/wrist-ble.py --revert` over Bluetooth, puts back the version the last update replaced ([INSTALL.md](INSTALL.md#updating)).
- `tools/wrist-ble.py --pair` now works on macOS too, with the cable in: it shows the watch's six digits and asks whether the Mac shows the same.
- wrist-rs no longer writes the backup registers where the stock firmware keeps its time zone, GPS fix, altitude and compass calibration. So an update from 0.5.0 forgets the time zone and turns Bluetooth off: run [`tools/wrist-time.py`](../tools/wrist-time.py) again, and turn Bluetooth on with Select on its page. The clock and the alarm are kept, though the console's `time` says the clock was never set (`last set : no record`). An update over the air from 0.5.0 is kept only once Bluetooth is back on and the computer reconnects, or a cable is plugged in.
- The installer's flash test now runs on a page opposite one that UNA's shared library leaves blank, rather than opposite library code.
- The loader is unchanged: no loader update is needed.

## Limits

- The watch takes one computer or phone connection at a time, beside a strap. While another device holds it, a bonded computer finds nothing; UNA's phone app, if the watch was ever paired with it, can be that device.
- No phone can use the watch over Bluetooth yet: there is no app, and phones' own Bluetooth settings don't connect to it.
- One strap at a time, heart rate only: no RR intervals, and nothing is recorded. A strap that another app holds stops advertising, so the watch can't find it; a Polar H10 serves two devices only with its two-connections setting on.
- macOS's Bluetooth settings may not list the watch: a Mac pairs, and pairs again, with `tools/wrist-ble.py --pair`, or by running the tool with the radio on and confirming the digits on the Bluetooth page ([INSTALL.md](INSTALL.md#bluetooth)).
- On battery the radio advertises about once a second and keeps an idle link slow, and a Linux computer takes about 9 s to secure each reconnection. The radio's cost on battery is not measured, nor a strap's: the watch's fuel gauge can't see a draw this small.
- The watch follows daylight saving for the two changes [`tools/wrist-time.py`](../tools/wrist-time.py) last sent, about a year. After that, after a change of zone, or after a 16-second hold of Select, which resets the power and clears the zone, the alarm and the chosen strap with the clock, run the tool again. It knows no zone names.
- One alarm, every day: no days of the week, no snooze, and no way yet to set it on the watch itself.
- A short press lights the face for 3 s, or turns off a light switched on from the console. Back and Select only light it, except on the Bluetooth and sensor pages and the strap list; Up and Down also move between pages.
- After a cable is pulled during an update, the next update can get no answer from the watch. Run it again.
- No stock apps, notifications, the watch's own sensors or activity storage.
