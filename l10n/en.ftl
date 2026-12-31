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
# The rows that give up what was changed of GPS's settings, or of a sport's screens; and whether
# anything was.
list-reset-gps = reset GPS
list-reset-screens = reset screens
list-changed = changed
list-not-changed = not changed
# Under the alarms, when there are some and none will ring.
list-none-due = none due
# Under the heart strap's row and the rower's.
list-chosen = chosen
list-none-chosen = none chosen

# The sports, as rows and as the headings of their settings.
sport-cardio = cardio
sport-running = run
sport-walking = walk
sport-squash = squash
sport-volleyball = volleyball
sport-rowing = row
# The heading of the settings they all share.
sport-every = every sport

## How the watch looks

list-display = display
look-face = face
look-rail = rail
look-horizon = horizon
look-swiss = Swiss
look-ground = ground
look-dark = dark
look-white = white
look-colours = colours
look-coral = coral
# Colours that tell the places apart with red-green or blue-yellow colour blindness.
look-distinct = distinct
look-text = text
look-normal = normal
look-large = large

## A sport's screens, chosen and put in order

list-screens = screens
screen-overview = overview
screen-lap = lap
screen-laps = laps
screen-pace = pace
screen-distance = distance
screen-route = route
screen-clock = clock
# What can be done with one.
screen-show = show
screen-hide = hide
screen-earlier = earlier
screen-later = later
# Where it is among those shown.
screen-place = { $n } of { $of }
screen-hidden = hidden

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
tuning-horizon = sky angle
tuning-degrees = { $n } deg
tuning-signal = min signal
tuning-decibels = { $n } dB
# Whether a run or a walk marks a lap by itself each kilometre, on or off.
tuning-auto-lap = auto lap
# The wearer's highest heart rate, which the zones are parts of.
tuning-max-heart = max heart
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
# A sensor chosen, or pairing marked, the radio off; or held after a fault, its retry on the
# Bluetooth page.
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

workout-km = km
# Under the pace.
workout-min-km = min/km
# A rowing machine's.
workout-metres = m
workout-split = per 500 m
# Before the average pace, and before the last lap's time.
workout-average = avg
workout-last = last
workout-zone = zone { $n }
# No heart rate from the strap now.
workout-no-reading = no reading
workout-paused = paused
workout-pause = pause
workout-resume = resume
# Under a time: what it is of.
workout-lap-time = this lap
workout-time = time
workout-time-of-day = time of day
# The heading of what a workout that ended came to.
workout-done = done
# The start page: what Select does, or that it cannot yet; what the receiver and the strap are
# doing; and the row that opens the sport's settings.
workout-start = start
workout-start-anyway = start anyway
workout-not-yet = not yet
# Under "start anyway", with the log full.
workout-loses-oldest = loses the oldest
workout-gps-looking = finding GPS
workout-gps-ready = GPS ready
workout-gps-lost = GPS lost
workout-gps-silent = GPS failed
workout-gps-off = no GPS
workout-strap-looking = looking
workout-no-strap = no strap
workout-set-up = set up
# The rowing machine: Select connects it, there is none, it is sought, it is ready, it
# was not found.
workout-connect = connect
workout-no-rower = no rower
workout-rower-looking = finding PM5
workout-rower-ready = PM5 ready
workout-rower-failed = PM5 not found
# While rowing.
workout-rower-lost = PM5 lost
# On the start page: a machine being looked for.
workout-rower-wait = please wait
# On the start page, a finished workout that could not be put in the watch's archive.
workout-archive-failed = archive failed
# On the start page after a start was refused: the clock not set, or the log not working.
workout-set-clock = set the clock
workout-log-failed = log failed
# During a workout: the laps marked so far.
workout-laps = { $n ->
    [one] { $n } lap
   *[other] { $n } laps
}
# During a workout, over the figure, once the recording nears the end of the log.
workout-full-in = full in { $m } min
# While the watch cannot save what it records, and keeps trying.
workout-not-saving = not saving
# Once it saves again, until the recording ends.
workout-part-not-saved = part lost
# The lap under way, over its own time.
workout-lap = lap { $n }
# The menu Select opens during a workout.
workout-keep-going = keep going
workout-finish = finish
workout-mark-lap = mark a lap
workout-next-screen = next screen
# After Select, with room left in the log for only a few more workouts, each the mean size of the
# newest few: about how many.
workout-room-for = about { $n } left
# After a recording that ended by itself or was not all saved, until that is seen: that the log is
# full, that the watch could not save it all, or that it restarted during it; and what is kept.
workout-log-full = log full
workout-save-failed = save failed
workout-cut = restarted
workout-recording-ended = recording ended
workout-saved = workout saved
workout-incomplete = incomplete
workout-part-kept = saved part kept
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
