# The source catalogue: every message the face's pages show, in English.
#
# A Fluent subset (l10n/README.md).

-product = wrist-rs

## The face

# The date line before the clock has been set.
face-set-time = set time
# The time before the clock has been set, its digits as figure dashes (U+2012).
face-time-unset = ‒‒:‒‒
# A date the clock holds that is not a real day.
face-date-invalid = ?
# The charge in whole percent, 0 to 255.
charge-percent = { $pct } %
# The charge before the gauge has a reading, its digits as figure dashes.
charge-unset = ‒‒ %
# In place of the date while the alarm rings, in capitals like the pages' titles.
face-alarm-ringing = ALARM
# In place of the date after the alarm was found too late to ring, until a press.
face-alarm-missed = MISSED

## Alarms

# The page's title and its editor's list's, in capitals like the other pages' titles.
alarms-title = ALARMS
# The page with no alarm set, and under it what Select does.
alarms-none = none set
alarms-select-adds = Select adds one
alarms-select-sets = Select sets them
# The list's first row, which adds an alarm.
alarms-new = + new alarm
# After an alarm's time in a list: the days it rings on, or that it is off.
alarms-once = once
alarms-every-day = every day
alarms-weekdays = Mon-Fri
alarms-weekends = Sat-Sun
alarms-chosen-days = some days
alarms-off = off
# Under the list with an alarm under the cursor: how long until it rings.
alarms-in-minutes = in { $m } min
alarms-in-hours = in { $h } h { $m } min
alarms-in-days = in { $d } d { $h } h
# What Select on an alarm offers.
alarms-turn-off = turn off
alarms-turn-on = turn on
alarms-edit = edit
alarms-delete = delete
# Setting an alarm's time and days: the titles, and what the buttons do.
alarms-new-title = NEW ALARM
alarms-edit-title = EDIT ALARM
alarms-select-next = Select: next
alarms-select-saves = Select saves

## The lists of pages

# Their headings and their rows.
list-utilities = utilities
list-start = start
list-alarms = alarms
list-bluetooth = Bluetooth
list-settings = settings
list-strap = heart strap
list-rower = rower
list-wear = worn on
list-about = about
list-gps = GPS
list-advanced = advanced
# A row that gives up what a sport, or the default for them all, changes; and what is left then.
list-use-default = use default
list-as-every-sport = as every sport
list-as-supplied = as supplied
# Under the alarms, when there are some and none will ring.
list-none-due = none due
# Under the heart strap's row.
list-chosen = chosen
list-none-chosen = none chosen

# The sports, as rows and as the headings of their settings.
sport-cardio = cardio
sport-squash = squash
sport-volleyball = volleyball
sport-rowing = rowing
# The heading of the settings they all share.
sport-every = every sport

## Settings of a part of the watch

# GPS's settings and their choices: what the wearer is doing, the signals tracked, L1 alone taking
# less battery, how high in the sky a satellite must be, and how strong its signal.
tuning-movement = movement
tuning-on-foot = on foot
tuning-faster = faster
tuning-custom = custom
tuning-band = band
tuning-band-dual = L1 and L5
tuning-band-l1 = L1 only
tuning-horizon = min height
tuning-degrees = { $n } deg
tuning-signal = min signal
tuning-decibels = { $n } dB
# Under a choice: its cost to the battery, over two lines; and before the default, or on it.
tuning-battery = battery
tuning-cost = { $ua } uA
tuning-not-measured = not measured
tuning-default = default
tuning-the-default = the default

## System

# The page's title, in capitals like the other pages'.
system-title = SYSTEM
# How the watch is worn: on the left wrist, on the right wrist with the buttons' sides swapped,
# or upside down with the picture turned.
system-wear-left = left wrist
system-wear-right = right wrist
system-wear-inverted = upside down
# Under the wear: the corner of the picture whose button changes it, which moves with each change.
system-change-top-left = press top-left to change
system-change-top-right = press top-right to change
system-change-bottom-left = press bottom-left to change
system-change-bottom-right = press bottom-right to change

## About

about-title = ABOUT
about-product = { -product }

## Bluetooth

# The page's title, in capitals like the other pages'.
bluetooth-title = BLUETOOTH
# The phone's link: the radio held off, starting, up but not findable, findable, a phone linked
# but not yet secure, pairing with it, the link encrypted, and the radio held after a fault.
# Drawn after Bluetooth's symbol: keep them short.
bluetooth-off = off
bluetooth-starting = starting
bluetooth-on = on
bluetooth-discoverable = discoverable
bluetooth-connecting = connecting
bluetooth-pairing = pairing
bluetooth-secure = secure link
bluetooth-failed = failed
# In place of "discoverable" while only phones and computers already paired can connect.
bluetooth-bonded-only = bonded only
# How many phones and computers the watch keeps pairing keys for.
bluetooth-bonded = { $n } bonded
# In its place while a new phone or computer can pair, as a long press of Select allows for a few
# minutes: before the time of day that ends, or alone when the clock is not set.
bluetooth-pair-by = pair by
bluetooth-pairing-open = pairing open
# During a numeric comparison, under the six digits: Select if the phone shows the same
# number, Back if it doesn't.
bluetooth-select-matches = select: it matches
bluetooth-back-no-match = back: no match
# In the switch's place for a moment after a comparison ends, however it ended: Select is not
# yet the switch.
bluetooth-pairing-over = pairing over
# During passkey entry, under the six digits: type them on the phone.
bluetooth-type-passkey = type on the phone
# On the Bluetooth page, for a phone or computer refused for a pairing key the watch no longer has.
bluetooth-old-key = forget & pair
# On the Bluetooth page, for a phone or computer that lost its pairing key for the watch and
# failed to pair again.
bluetooth-lost-bond = pair again
# On the face, for either, and for the radio held after a fault.
bluetooth-see-page = see Bluetooth
# The radio held after a fault: before the time of day it is tried again by itself. Select, on
# the switch, turns it off; again, starts it afresh.
bluetooth-retry = retry

## The glyph row, on the face above the date: Bluetooth's symbol while the phone's link is
## news, then a heart for each sensor

# A sensor's reading: beside its symbol, and large on its page.
face-reading = { $value }

## A sensor

# The page's title: what the sensor measures, in capitals like the other pages' titles.
sensor-title-heart-rate = HEART RATE
# The title for a sensor of a kind without its own.
sensor-title = SENSOR
# Under the reading in large figures, while it is current: its unit.
sensor-unit-bpm = bpm
# Under the reading drawn grey, no longer current: how many seconds old it is.
sensor-age = { $s } s ago
# No sensor chosen.
sensor-none = none chosen
# Under it: how to choose one.
sensor-select-chooses = Select chooses one
# A sensor chosen, nothing else to say: Select opens the picker to change it or forget it.
sensor-select-changes = Select: change or forget
# A sensor chosen, the radio off; or held after a fault, its retry on the Bluetooth page.
sensor-radio-off = Bluetooth off
sensor-radio-held = Bluetooth stopped
# Looked for, not linked since it was chosen; during a workout, a few seconds each minute.
sensor-finding = looking for it
sensor-finding-slow = looking now and then
# What the wearer can do while it is looked for, or after it was not found: a strap another app
# holds stops advertising, so it looks the same as one switched off.
sensor-wear-it = wear it, or close other apps
# Linked, not yet sending.
sensor-connecting = connecting
# Sending, but dropping or falling quiet often.
sensor-unstable = signal unstable
# What the wearer can do about it, or after it kept dropping.
sensor-check-fit = check fit and battery
# Linked, with nothing to send: a sensor at rest.
sensor-idle = idle
# Linked, and nothing received for a while.
sensor-quiet = nothing received
# A heart-rate strap that says it is not touching the skin; no reading is shown.
sensor-no-contact = not touching skin
# The link was lost, and it is looked for again; how many tries so far.
sensor-reconnecting = lost: reconnecting
sensor-attempt = attempt { $n }
# Linked, but without the service it was chosen for, and looked at again shortly.
sensor-service-missing = service missing
sensor-looking-again = looking again
# Given up on until the wearer acts.
sensor-not-found = not found: stopped
sensor-kept-dropping = kept dropping: stopped
sensor-pairing-failed = couldn't pair: stopped
sensor-incompatible = not this kind of sensor
# Not linked while the radio is busy with something that comes first; it carries on after.
sensor-busy = radio busy
sensor-busy-hint = it carries on after

## Choosing a sensor

# The picker's title, in capitals like the pages' titles.
picker-title = CHOOSE
picker-rower-title = CHOOSE PM5
# While its scan runs, under the sensors heard so far.
picker-looking = looking
# The scan over, none heard; and what Select does then.
picker-none-found = none found
picker-look-again = Select looks again
# The scan could not run.
picker-refused = Bluetooth off or busy
# On the chosen sensor's page, Select on it from the list: connect to it again, or choose none.
picker-try-again = try again
picker-forget = forget it
# Under that page's rows.
picker-back-to-list = Back: the list
# Under the list: what Select does.
picker-select-chooses = Select chooses
# In that line's place, or "Back: the list"'s, once Select asked for another rower or to forget
# this one while a row is being recorded.
picker-held = not during a row

## A workout

# The page's title for a cardio workout, in capitals like the other pages' titles.
workout-title = WORKOUT
# The page's title for a game of squash.
workout-squash-title = SQUASH
# The page's title for volleyball.
workout-volleyball-title = VOLLEYBALL
workout-rowing-title = INDOOR ROWING
workout-connect-rower = connect rower
workout-rower-connected = PM5 connected
workout-rower-connecting = Connecting PM5
workout-rower-wait = please wait
workout-rower-back = Back: keep going
workout-rower-failed = PM5 unavailable
workout-rower-retry = Select: retry
# The strap's heart rate, in beats per minute.
workout-bpm = { $bpm } bpm
# No heart rate from the strap now, and nothing to say about the strap.
workout-no-heart-rate = no heart rate
# Before a workout: how long one records before the log drops one not yet copied off the
# watch, in hours and minutes.
workout-room = { $h } h { $m } min left
# In its place, a finished workout that could not be put in the watch's archive.
workout-archive-failed = archive failed
# Before a workout: what Select does.
workout-select-starts = Select starts
# Before a workout that can record a route: whether the next will, and that Down
# changes it; broken over two lines at a space.
workout-gps-off = GPS off, Down to edit
workout-gps-on = GPS on, Down to edit
workout-select-connects = Select: connect
# In its place after a start was refused: the clock not set, or the log not working.
workout-set-clock = set the clock
workout-log-failed = log failed
# During a workout: the laps marked so far.
workout-laps = { $n ->
    [one] { $n } lap
   *[other] { $n } laps
}
# During a workout: how to stop it.
workout-hold-to-stop = hold to stop
# In place of that, above the laps, once the recording nears the end of the log.
workout-full-in = log full in { $m } min
# In place of either while the watch cannot save what it records, and keeps trying.
workout-not-saving = not being saved
# Once it saves again, until the recording ends.
workout-part-not-saved = part not saved
# During a workout that records a route, under its time: the receiver powered and not yet heard.
workout-gps-starting = GPS starting
# Heard, and no fix yet: the minutes and seconds since it was powered; past an hour, the hours
# too, as the time above it has them, in a shorter word so that the line fits.
workout-gps-searching = GPS searching { $m }:{ NUMBER($s, minimumIntegerDigits: 2) }
workout-gps-searching-hours = GPS search { $h }:{ NUMBER($m, minimumIntegerDigits: 2) }:{ NUMBER($s, minimumIntegerDigits: 2) }
# A current fix, and the satellites it used; or a fix whose satellites the receiver did not say.
workout-gps-fix = GPS fix, { $sats ->
    [one] { $sats } satellite
   *[other] { $sats } satellites
}
workout-gps-fix-uncounted = GPS fix
# A fix lost: the minutes and seconds since its last position; past an hour, the hours too.
workout-gps-lost = GPS lost { $m }:{ NUMBER($s, minimumIntegerDigits: 2) }
workout-gps-lost-hours = GPS lost { $h }:{ NUMBER($m, minimumIntegerDigits: 2) }:{ NUMBER($s, minimumIntegerDigits: 2) }
# Powered for a while and nothing heard from it.
workout-gps-not-answering = GPS not answering
# After Select is held: the question, and what Select and Back answer, in lower case like the
# Bluetooth page's answers.
workout-stop = Stop?
workout-select-stops = select: stop
workout-back-keeps-going = back: keep going
# After Select, with room left in the log for only a few more workouts, each the mean size of the
# newest few: about how many, or none; that the log will drop the oldest, or one not yet copied
# off the watch, to make room; and what Select does now.
workout-room-for = About { $n } left
workout-room-none = Log full
workout-oldest-lost = upload or lose the oldest
workout-oldest-not-uploaded-lost = oldest not uploaded will be lost
workout-select-starts-anyway = select: start
# After a recording that ended by itself or was not all saved, until that is seen: "Log full" above,
# that the watch could not save it all, or that it restarted during it; what is kept; and how to
# close this.
workout-save-failed = Save failed
workout-cut = Restarted
workout-ended = recording ended, workout saved
workout-ended-lost = recording ended, incomplete
workout-ended-cut = recording ended, saved part kept
workout-select-closes = select: ok
# The whole screen while a held button counts down to resetting the watch into its bootloader,
# the seconds left drawn large below it; letting go stops it.
restarting-in = Restarting in
restarting-let-go = let go to cancel
# The whole screen as the reset comes, naming `PhysicalButton::POWER` by where it sits in the
# picture: upright, then turned half a turn for a watch worn upside down.
restarting = Restarting
restarting-keep-holding = for USB mode, hold top-right
restarting-keep-holding-turned = for USB mode, hold bottom-left

# What each thing the watch knows is called.
record-battery = battery
record-heart-rate = heart rate
record-next-alarm = next alarm
record-bluetooth = Bluetooth
record-satellites = satellites
# Under a charge's figure, and under a heart rate's.
record-percent = % charged
record-bpm = bpm
# The same in a line, the figure with it.
record-in-percent = { $n } %
record-in-bpm = { $n } bpm
record-on = on
record-off = off
# How old a value is once it is no longer current: seconds, minutes or hours.
record-seconds-old = { $n } s old
record-minutes-old = { $n } min old
record-hours-old = { $n } h old
# In place of a value: none known, or one being looked for.
record-none = no reading
record-no-alarm = none set
record-waiting = waiting
# A charge running low.
record-low = low
# What the watch runs on, under its charge.
battery-on-usb = on USB
battery-on-cell = on battery
# The cell's voltage in millivolts.
battery-cell-mv = { $mv } mV
