# The source catalogue: every message the face's pages show, in English.
#
# A Fluent subset (l10n/README.md).

-product = wrist-rs

## The face

# Across the top of the face, in about eight letters: a missed alarm, a clock not set, and
# Bluetooth, whose page says what is wrong.
face-missed = missed
face-set = set time
face-bluetooth = Bluetooth
# A ringing alarm: its word over the time, and under it that any press ends it.
alert-alarm = alarm
alert-any-button = any button stops

## Alarms

# The list's first row, which adds an alarm.
alarms-new = new alarm
# The part of an alarm being set, and the days it rings on, or that it is off, which follow its
# time in a list.
alarms-hour = hour
alarms-minute = minute
alarms-days = rings
alarms-once = once
alarms-every-day = daily
alarms-weekdays = Mon-Fri
alarms-weekends = Sat-Sun
alarms-chosen-days = custom
alarms-off = off
# Under the alarm marked in the list: how long until it rings.
alarms-in-minutes = in { $m } min
alarms-in-hours = in { $h } h { $m } min
alarms-in-days = in { $d } d { $h } h
# What Select on an alarm offers.
alarms-turn-off = turn off
alarms-turn-on = turn on
alarms-edit = edit
alarms-delete = delete

## The lists of pages

# Their headings and their rows.
list-utilities = utilities
list-start = start
list-alarms = alarms
list-alarm = alarm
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

# How the watch is worn: on the left wrist, on the right wrist with the buttons' sides swapped,
# or upside down with the picture turned.
system-wear-left = left wrist
system-wear-right = right wrist
system-wear-inverted = upside down

## About

about-product = { -product }

## Bluetooth

# What Select does to the radio, and to pairing.
bluetooth-turn-on = turn on
bluetooth-turn-off = turn off
bluetooth-pair-new = pair a phone
bluetooth-stop-pairing = stop pairing
bluetooth-no-phone = no phone
# Under a pairing's digits.
bluetooth-same = same code?
# The phone's link, under what Select does to the radio.
bluetooth-off = now off
bluetooth-starting = starting
bluetooth-connecting = connecting
bluetooth-pairing = pairing
bluetooth-secure = phone linked
bluetooth-failed = failed
# How many phones and computers the watch keeps pairing keys for.
bluetooth-bonded = { $n } paired
# In its place while a new phone or computer can pair, which the row allows for a few minutes:
# before the time of day that ends, or alone when the clock is not set.
bluetooth-pair-by = until
bluetooth-pairing-open = open now
# In the rows' place for a moment after a comparison ends, over the phone's link: Select is not
# yet a row's.
bluetooth-pairing-over = pairing over
# During passkey entry, under the six digits: type them on the phone.
bluetooth-type-passkey = type this
# On the Bluetooth page, for a phone or computer refused for a pairing key the watch no longer has.
bluetooth-old-key = forget and pair
# On the Bluetooth page, for a phone or computer that lost its pairing key for the watch and
# failed to pair again.
bluetooth-lost-bond = pair again
# On the sensor page, for the radio held after a fault: that page says when it is tried again.
bluetooth-see-page = see Bluetooth
# The radio held after a fault: before the time of day it is tried again by itself. Select
# turns it off; again, starts it afresh.
bluetooth-retry = retry

## A sensor

# No sensor chosen.
sensor-none = no strap
# Under it: how to choose one.
sensor-select-chooses = choose one
# A sensor chosen, nothing else to say: Select opens the picker to change it or forget it.
sensor-select-changes = change it
# A sensor chosen, the radio off; or held after a fault, its retry on the Bluetooth page.
sensor-radio-off = Bluetooth off
sensor-radio-held = Bluetooth failed
# Looked for, not linked since it was chosen.
sensor-finding = finding strap
# What the wearer can do while it is looked for: a strap another app holds stops advertising, so
# it looks the same as one switched off.
sensor-wear-it = wear it
# Linked, not yet sending.
sensor-connecting = connecting
# Sending, but dropping or falling quiet often.
sensor-unstable = weak signal
# What the wearer can do about it.
sensor-check-fit = check its fit
# Linked, with nothing to send: a sensor at rest.
sensor-idle = idle
# Linked, and nothing received for a while.
sensor-quiet = no reading
# A heart-rate strap that says it is not touching the skin; no reading is shown.
sensor-no-contact = not on skin
# The link was lost, and it is looked for again; how many tries so far.
sensor-reconnecting = reconnecting
sensor-attempt = attempt { $n }
# Linked, but without the service it was chosen for, and looked at again shortly.
sensor-service-missing = no heart rate
sensor-looking-again = looking again
# Given up on until the wearer acts.
sensor-not-found = not found
sensor-kept-dropping = kept dropping
sensor-pairing-failed = can't pair
sensor-incompatible = not a strap
# Not linked while the radio is busy with something that comes first; it carries on after.
sensor-busy = radio busy
sensor-busy-hint = please wait

## Choosing a sensor

# While its scan runs: what helps, under the second until a sensor is heard; the second is then
# the heading over those heard.
picker-wear-it = wear or wake it
picker-looking = looking
# The scan over, none heard; and what Select does then, or once the radio is off.
picker-none-found = none found
picker-look-again = look again
# The scan could not run.
picker-refused = can't look
picker-refused-why = off or busy
# On the chosen sensor's page, Select on it from the list: connect to it again, or choose none.
# The first is also what to do about a sensor given up on.
picker-try-again = try again
picker-forget = forget it
# Under the row chosen, once Select asked for another rower or to forget this one while a row is
# being recorded.
picker-held = not during a row

## A workout

# The page's title for a cardio workout.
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
# After Select is held: the question, and what Select and Back answer.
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
restarting-in = restart in
restarting-let-go = let go to stop
# The whole screen as the reset comes, naming `PhysicalButton::POWER` by where it sits in the
# picture: upright, then turned half a turn for a watch worn upside down.
restarting = restarting
restarting-for-usb = for USB mode
restarting-hold-top-right = hold top right
restarting-hold-bottom-left = hold bottom left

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
