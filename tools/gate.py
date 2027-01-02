#!/usr/bin/env python3
"""Walk release/GATE.md against one candidate: the console and drive work done here, checks
read from the watch's output, and a prompt for each press, hold and unplug it does not give itself.

    tools/gate.py CANDIDATE_DIR [--ota stock.ota] [--steps 4-12] [--round-trip] [--port P] [--no-phone]

CANDIDATE_DIR holds wrist-rs-VERSION.zip and SHA256SUMS, as CI's artifact unpacks. Run it
from a checkout at the candidate's commit. Every step's output goes under
target/gate-BUILD_ID-TIME/ (or --out), with summary.md at the end. Section D runs when the
candidate's round-trip fingerprint is not gate.json's, or with --round-trip.
The battery stretch, section B (steps 9 to 11), runs last, after sections C to G.
With one phone on adb, its Bluetooth and its app are driven from here too, unless --no-phone,
and its Bluetooth is left as it was found.
"""
import argparse
import contextlib
from datetime import datetime, timedelta, timezone
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import threading
import time
import zipfile
import zlib

try:
    from termios import error as TermiosError
except ImportError:
    TermiosError = OSError

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))

import firmware_build  # noqa: E402
import wrist_port  # noqa: E402
import wrist_pwr  # noqa: E402


def glances(root=ROOT):
    """The pages Down steps through from the face, by console name: wrist-logic's `GLANCES`."""
    pages = (root / 'crates/wrist-logic/src/pages.rs').read_text()
    listed = re.search(r'pub const GLANCES: &\[Page\] = &\[([^\]]*)\]', pages)[1]
    return [name.lower() for name in re.findall(r'Page::(\w+)', listed)]


def register_bits(root=ROOT):
    """The bit constants in the image's mmio.rs and wrist-flash's sram.rs, by name: `1 << 27`,
    `0b11 << 4` and the like."""
    text = ''.join((root / p).read_text() for p in ('apps/standalone-boot/src/mmio.rs', 'crates/wrist-flash/src/sram.rs'))
    bits = {}
    for name, value in re.findall(r'pub const (\w+): u32 = ([0-9a-fA-FxXbB_ <|]+);', text):
        a, _, b = value.replace('_', '').partition('<<')
        bits[name] = int(a.strip(), 0) << int(b or '0')
    return bits


def register(text, name):
    m = re.search(rf'^\s*{name}\s*= (0x[0-9A-Fa-f]+)', text, re.M)
    return int(m[1], 16) if m else None


def park_checks(report, bits=None):
    """GATE.md step 6's clocks and SRAM bits, from `report`."""
    bits = register_bits() if bits is None else bits
    want = lambda prefix: sum(v for k, v in bits.items() if k.startswith(prefix))
    has = lambda name, mask: (v := register(report, name)) is not None and v & mask == mask
    clear = lambda name, bit: (v := register(report, name)) is not None and not v & bits[f'{name}_{bit}']
    return [(has('PWR_CR2', want('PWR_CR2_')), 'PWR_CR2 holds the SRAM bits'),
            (has('PWR_CR4', want('PWR_CR4_')), 'PWR_CR4 holds the SRAM bits'),
            (has('ICACHE_CR', bits['ICACHE_CR_EN']), 'ICACHE_CR_EN set'),
            (clear('RCC_AHB1ENR', 'BKPSRAMEN'), 'RCC_AHB1ENR_BKPSRAMEN clear'),
            (clear('RCC_AHB2ENR1', 'SDMMC1EN'), 'RCC_AHB2ENR1_SDMMC1EN clear')]


def wake_rate(power, before):
    """Stop 2 wakes a minute over the last stretch on battery, or None. `stop2_wakes` counts
    from boot, so the stretch's are its rise since `before`, read on USB just before it."""
    stretch = re.search(r'last on battery: (?:(\d+) d )?(?:(\d+) h)? ?(?:(\d+) min)?,', power)
    wakes, earlier = (re.search(r'stop2_wakes=(\d+)', t) for t in (power, before))
    if not (stretch and wakes and earlier):
        return None
    d, h, m = (int(v or 0) for v in stretch.groups())
    minutes = (d * 24 + h) * 60 + m
    return (int(wakes[1]) - int(earlier[1])) / minutes if minutes else None


SOAK_MINUTES = 30


def soak_gauge(out):
    """Step 21: the soak's `gauge:` line, the figures to record."""
    m = re.search(r'^\s*gauge: (.*)$', out, re.M)
    return f'gauge: {m[1] if m else "no reading"}'


BOTH_LINKED_S = 60
PHONE_JOINS_WITHIN_S = 60
STATUS_EVERY_S = 1
READINGS_APART_S = 15
PHONE_HOLDS_S = 60
# Step 27, with a phone on adb: how long it has to fetch what the archive holds.
FETCHES_WITHIN_S = 300
# Before starting: how long the archive's drive has to mount.
DRIVE_SHOWS_WITHIN_S = 60
FETCH_READ_EVERY_S = 10
WRISTBRIDGE = 'io.github.tobymurray.wristbridge'
GADGETBRIDGE = 'nodomain.freeyourgadget.gadgetbridge'


def links(text):
    """Each `ble status` line in `text`, as how many centrals have a secure link and whether
    the heart-rate strap is live."""
    return [(m[1].split('+').count('connected'), 'hr:live(' in m[2])
            for m in re.finditer(r'^\[ble\] status phone=(\S+) peers=(.*?) radio=', text, re.M)]


def both_linked_for(seen):
    """The longest stretch, in seconds, that `seen`, (when, centrals, strap live) in order, has two centrals linked,
    with no READINGS_APART_S without a reading."""
    longest, since, last = 0, None, None
    for at, centrals, _ in seen:
        if last is not None and at - last > READINGS_APART_S:
            since = None
        last = at
        since = None if centrals < 2 else at if since is None else since
        longest = max(longest, 0 if since is None else at - since)
    return longest


def clean_counts(text):
    """(ok, what) for each count of `ble`'s that is none on a radio with nothing wrong."""
    return [(bool(re.search(rf'^\[ble\] counts: (?:.*; )?{name} none(?:;|$)', text, re.M)), f'`ble` counts no {name}')
            for name in ('failures', 'chip restarts', 'alarms')]


def only_hang_ups(text):
    """Whether every central's link that `ble` counts ended with the central hanging up, reason 13."""
    return bool(re.search(r'^\[ble\] counts: (?:.*; )?phone hang-ups 13 x\d+(?:;|$)', text, re.M))



def hang_ups(text):
    """Step 28: how many centrals' links `ble` counts as ended, for any reason, or None."""
    m = re.search(r'^\[ble\] counts: (?:.*; )?phone hang-ups ([^;\n]*)', text, re.M)
    return sum(map(int, re.findall(r' x(\d+)', m[1]))) if m else None


SLOTS = ('view', 'link1', 'link2')


def module_checks(text):
    """Step 7: each slot's record, as the image compared it with what it expects."""
    return [(bool(re.search(rf'^\[mod\] {slot} .*: expected \(', text, re.M)), f'{slot} record expected')
            for slot in SLOTS]


# RM0456 11.8.50, as main.rs's `report_reset_cause` names them.
RESET_FLAGS = [(31, 'LPWR'), (30, 'WWDG'), (29, 'IWDG'), (28, 'SFT'), (27, 'BOR'), (26, 'PIN'), (25, 'OBL')]


def handoff_reset_flags(report):
    """The reset flags in `RCC_CSR` as the image found it, from `report`'s handoff block, or
    None. The boot log names them too, but it is gone before USB is up."""
    handoff = report.partition('-- RCC at handoff')[2].partition('-- RCC now')[0]
    csr = register(handoff, 'RCC_CSR')
    return None if csr is None else [name for bit, name in RESET_FLAGS if csr & 1 << bit]


def haptic_pin(report):
    """Step 6: `HAPTIC_RST_N` as `report` reads it, (level, an output), or None."""
    m = re.search(r'HAPTIC_RST_N \(PF2\) (low|high), (output|NOT an output)', report)
    return (m[1], m[2] == 'output') if m else None


def haptic_pin_check(report):
    """Step 6: PF2 low and an output, as (passed, what), saying what was read."""
    pin = haptic_pin(report)
    read = 'no PF2 line' if pin is None else f'{pin[0]}, {"an output" if pin[1] else "NOT an output"}'
    return pin == ('low', True), f'HAPTIC_RST_N (PF2) low, an output: the haptic driver in reset (read {read})'


def haptic_probe(text):
    """Step 7: the bare `haptic`'s probe line, as (passed, what) for each check."""
    m = re.search(r'^\[haptic\] probe: (.*)$', text, re.M)
    line = m[1] if m else ''
    return [(bool(re.match(r'CHIP_ID 13 \(DRV2625 rev 3\)', line)), 'probe: CHIP_ID 13, a DRV2625'),
            (bool(m) and '(wrote' not in line and '=--' not in line, 'probe: each register reads back as written'),
            (line.endswith('; PF2 low') and 'failed at' not in line, 'probe: no failure, PF2 low after')]


def haptic_stopped(text):
    """Step 7: the milliseconds the alarm rang before `haptic stop` ended it, PF2 low after,
    or None."""
    m = re.search(r'^\[haptic\] alarm stopped after (\d+) ms.*; PF2 low$', text, re.M)
    return int(m[1]) if m else None


def alarm_set(text, at):
    """Step 11: `alarm HH:MM`'s answer rings at `at` in two or three minutes."""
    return bool(re.search(rf'^\[alarm\] {at} on, once; rings in [23] min$', text, re.M))


def rtc_interrupts(text):
    """The bare `alarm`'s count of RTC interrupts this boot, or None."""
    m = re.search(r'^\[alarm\] alarm A .*; (\d+) RTC interrupts this boot$', text, re.M)
    return int(m[1]) if m else None


def alarm_rang(before, after, at):
    """Step 11: the alarm at `at` rang on battery, as (passed, what) for each check."""
    count = rtc_interrupts(before), rtc_interrupts(after)
    return [(bool(re.search(rf'^\[alarm\] {at} off, once$', after, re.M)), f'alarm {at} turned off by its ring'),
            (None not in count and count[1] > count[0], f'RTC interrupts this boot {count[0]} before, {count[1]} after'),
            ('[crash] no retained failure' in after, 'no panic or fault retained after the ring')]


def press(button, then, kind='short'):
    """A real `kind` press of `button` in the console's log, then `then`: an injected one
    says so, and does not count."""
    return rf'\[button\] {kind} press {button}\b[\s\S]*?{re.escape(then)}'


def glass(text):
    """`page`'s answer, as (the page up, the words on the glass in the order drawn, icons apart)."""
    page = re.search(r'^\[glass\] page ([\w-]+)', text, re.M)
    words = re.findall(r'^\[glass\]\s+\d+ \(baseline \d+, \d+ px\) "(.*)"', text, re.M)
    return page and page[1], [w for w in words if w and w[0] < '\ue000']


def radio_row(text):
    """The Bluetooth page's radio row while it is the one marked, as (what it reads, the line
    under it), from `page`'s answer; None on another page, or with the pairing row marked. The
    row marked is drawn before the other, and its line after it."""
    page, words = glass(text)
    at = next((i for i, word in enumerate(words) if word in ('turn on', 'turn off')), None)
    if page != 'bluetooth' or at is None or {'pair a phone', 'stop pairing'} & set(words[:at]):
        return None
    return words[at], ''.join(words[at + 1:at + 2])


def seen(text):
    """What `page`'s answer read, for a check's record: the radio row, or the page up and its words."""
    if row := radio_row(text):
        return f'{row[0]}, over {row[1] or "nothing"}'
    page, words = glass(text)
    return f'the {page} page, reading {", ".join(words) or "nothing"}' if page else 'no answer to `page`'


def said(text):
    """The last the console said of a press, in its answer."""
    return next((l for l in reversed(text.splitlines()) if l.startswith(('[button]', '[alarm]', '[page]'))), 'no answer')


# From the face, by the console's `press`: each button, and the `[page]` line its move logs.
TO_BLUETOOTH = [('up', 'utilities'), ('down', 'utilities, on bluetooth'), ('select', 'bluetooth, on ')]


def retry(action, timeout, interval=0.5, now=time.monotonic, sleep=time.sleep):
    """(action's value, None), or (None, the last OSError) once `timeout` s have passed with
    each try failing. A drive's mount point can appear before its filesystem takes a write."""
    end = now() + timeout
    while True:
        try:
            return action(), None
        except OSError as e:
            if now() >= end:
                return None, e
            sleep(interval)


def until(done, timeout, interval=0.5, now=time.monotonic, sleep=time.sleep):
    """Whether `done()` came true within `timeout` s."""
    end = now() + timeout
    while not (ok := done()) and now() < end:
        sleep(interval)
    return bool(ok)


def writable(path):
    """Whether a file can be made and removed at the root of `path`."""
    probe = path / '.gate-probe'
    try:
        probe.write_bytes(b'')
        probe.unlink()
        return True
    except OSError:
        return False


def ota_problem(ota):
    """Why `--ota` cannot serve section D, or None."""
    if ota is None:
        return 'section D runs: pass --ota with a stock .ota'
    if not ota.is_file():
        return f'--ota {ota} not found'
    if ota.suffix != '.ota':
        return f'{ota.name} is not an .ota'
    if not ota.name.startswith('UnaWatch-Kernel_'):
        return f'{ota.name} is not a stock .ota, UnaWatch-Kernel_VERSION.ota'
    return None


def started(text):
    """Step 24: the name of the workout just started, or None."""
    m = re.search(r'^\[workout\] ([0-9a-f]{8}) \(.*\) started at ', text, re.M)
    return m[1] if m else None


def archived(text, workout):
    """Step 24: the archive's number for `workout`, or None."""
    m = re.search(rf'^\[archive\] workout {workout} kept as (\d+) in ', text, re.M)
    return m[1] if m else None


def workouts(text):
    """Steps 24 to 26: the names of the archived workouts that read in a `workout list`, by archive number, in its order."""
    return {n: name for name, n in re.findall(r'^\[workout\] ([0-9a-f]{8}) .*, archived as (\d+)(?:, copied off)?\s*$', text, re.M)}


def fetched(text):
    """Step 27: whether a `workout list` has archived workouts, every one copied off."""
    return bool(workouts(text)) and set(workouts(text).values()) == copied_off(text)


def copied_off(text):
    """Step 27: the names of the archived workouts that a `workout list` says were copied off the watch."""
    return set(re.findall(r'^\[workout\] ([0-9a-f]{8}) .*, archived as \d+, copied off\s*$', text, re.M))


def captures(text):
    """Step 26: the numbers `archive captures` gives, but for those that do not read."""
    return [n for n, what in re.findall(r'^\[archive\] capture (\d+): (.*?)\s*$', text, re.M) if what != 'does not read']


def checked(text):
    """Step 26: how many records `archive check` found whole, and how many not, or None if it did not end."""
    m = re.search(r'^\[archive\] checked: (\d+) whole, (\d+) not\s*$', text, re.M)
    return (int(m[1]), int(m[2])) if m else None


def face_worn(text):
    """Step 7: the face `set` says is worn, or None."""
    m = re.search(r'^\[set\] face (\w+),', text, re.M)
    return m[1] if m else None


def noon_free(text):
    """Step 7: whether `alarm` answered, with none on at 12:00, ringing or missed, which would be over the dial."""
    return '(BKP4R ' in text and not re.search(r'^\[alarm\] 12:00 on|ringing|one missed', text, re.M)


def calendar(text):
    """The date and time `time` reads, or None."""
    m = re.search(r'^\s*calendar set.*\b(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)\b', text, re.M)
    return datetime.strptime(m[1], '%Y-%m-%d %H:%M:%S') if m else None


def clock(text):
    """The hour and minute `time` reads, as HH:MM, or None."""
    read = calendar(text)
    return f'{read.hour:02}:{read.minute:02}' if read else None


def zone_read(text):
    """The zone `time` reads, in minutes east of UTC, or None."""
    m = re.search(r'^\s*zone\s*:\s*(?:(UTC)|([-+])(\d\d):(\d\d))\s*$', text, re.M)
    if not m:
        return None
    return 0 if m[1] else (-1 if m[2] == '-' else 1) * (int(m[3]) * 60 + int(m[4]))


def calendar_in(text, zone, now=time.time):
    """Whether `time`'s calendar is within a minute of the time now in `zone`, minutes east of UTC."""
    read = calendar(text)
    want = datetime.fromtimestamp(now(), timezone.utc).replace(tzinfo=None) + timedelta(minutes=zone)
    return read is not None and abs((read - want).total_seconds()) <= 60


def turned_noon(swiss, armed, text):
    """Step 7: whether `page` showed the Swiss face, no alarm ringing, before 12:00 and after it, the probe armed across it."""
    return (face_worn(swiss) == 'swiss' and '[alarm] ringing' not in swiss and '[glass] page face' in swiss
            and 'executor-latency probe armed' in armed and clock(armed) == '11:59'
            and '[glass] page face' in text and 'armed until' in text and clock(text) == '12:00')


def lateness(text):
    """Step 7: the longest `page` says the executor was late, in ms, and its times over 5 ms, or None."""
    m = re.search(r'executor late by at most ([\d.]+) ms at \d+ ms, over 5 ms (\d+) times', text)
    return (float(m[1]), int(m[2])) if m else None


def fit_problem(data):
    """Why `data` is not a whole FIT file, or None."""
    if len(data) < 14 or data[8:12] != b'.FIT':
        return 'no FIT header'
    want = data[0] + int.from_bytes(data[4:8], 'little') + 2
    if len(data) != want:
        return f'{len(data)} bytes, not {want}'
    crc = 0
    for byte in data:
        crc ^= byte
        for _ in range(8):
            crc = crc >> 1 ^ (0xA001 if crc & 1 else 0)
    return 'its CRC does not hold' if crc else None


def damaged(ota):
    """`ota` with one byte of its payload changed, which the bootloader's payload CRC refuses."""
    data = bytearray(ota)
    data[64 + (len(data) - 64) // 2] ^= 1
    return bytes(data)


# The holds of Select in section D: they do different things, and each says what it is for.
POWER_RESET = ('the power reset, which clears the clock and the zone (step 16 checks it): unplug the cable, '
               'hold Select about 16 s, until the screen blanks and the watch restarts by itself, then let go; '
               'wrist-rs starts, its face reading `set time`')
INTO_BOOTLOADER = ('into the bootloader, to put stock back: plug the cable in, then from wrist-rs\'s face hold '
                   'Select through the countdown from 7 s and the buzz and Restarting screen at about 10 s, until the '
                   'screen titled Bootloader '
                   'appears, and let go there '
                   '(held on to 16 s it resets the power instead)')
FROM_STOCK = ('into the bootloader from stock: plug the cable in, then hold Select about 16 s, until the screen '
              'titled Bootloader appears, and let go there')


def volumes():
    user = os.environ.get('USER', '')
    for base in [Path('/Volumes'), Path('/run/media') / user, Path('/media') / user, Path('/media')]:
        if base.is_dir():
            yield from (p for p in base.iterdir() if p.is_dir())


def unreadable(folder):
    """Why this program may not list `folder`, or None: macOS withholds a removable volume from a
    terminal without that access, and such a folder globs as empty."""
    try:
        os.listdir(folder)
    except OSError as e:
        return f'{e}; on macOS, allow the terminal Removable Volumes under Privacy & Security, Files and Folders, then restart the terminal'
    return None


def kept_awake(run=subprocess.Popen, which=shutil.which):
    """Hold a Mac awake for as long as this program runs: asleep, it stalls every wait."""
    if sys.platform == 'darwin' and (caffeinate := which('caffeinate')):
        run([caffeinate, '-dims', '-w', str(os.getpid())])


# The watch's drives: the bootloader's, stock's and the archive's.
WATCH_LABELS = ('UNA BOOT', 'UNA WATCH', 'WRIST-RS')


def unmounted_parts(tree):
    """From `lsblk -J --tree -o PATH,LABEL,MOUNTPOINT,TYPE,TRAN`, the labelled partitions, and disks
    without any, nothing has mounted, as (device, label, the watch's): the watch's when its label is
    one of WATCH_LABELS on a USB disk."""
    found = []
    for disk in tree.get('blockdevices', []):
        usb = disk.get('tran') == 'usb'
        for part in disk.get('children') or [disk]:
            label = part.get('label')
            if part.get('type') in ('part', 'disk') and label and not part.get('mountpoint'):
                found.append((part['path'], label, usb and label in WATCH_LABELS))
    return found


def unmounted():
    """unmounted_parts on Linux, read from lsblk; empty elsewhere."""
    if not sys.platform.startswith('linux') or not shutil.which('lsblk'):
        return []
    # --tree: with PATH among the columns, util-linux 2.42 lists partitions flat, off their disks.
    out = subprocess.run(['lsblk', '-J', '--tree', '-o', 'PATH,LABEL,MOUNTPOINT,TYPE,TRAN'], capture_output=True, text=True)
    try:
        return unmounted_parts(json.loads(out.stdout))
    except ValueError:
        return []


class Phone:
    """An Android phone on adb, for the steps that want its Bluetooth on or off and its app open."""

    def __init__(self, serial, adb='adb', run=subprocess.run):
        self.serial, self.adb, self.run = serial, adb, run
        # Its Bluetooth as it was before the first switch here, or None before one.
        self.found = None
        # Whether the first switch here could not read it, so that what it was is not known.
        self.unread = False

    def sh(self, *args):
        """What a shell command on the phone prints, or None when adb fails."""
        try:
            done = self.run([self.adb, '-s', self.serial, 'shell', *args], capture_output=True, text=True, timeout=30)
        except (OSError, subprocess.SubprocessError):
            return None
        return done.stdout if done.returncode == 0 else None

    def bluetooth(self):
        """Whether the phone's Bluetooth is on, or None when it does not say."""
        # 2 is on, turned on in airplane mode.
        return {'1': True, '2': True, '0': False}.get((self.sh('settings', 'get', 'global', 'bluetooth_on') or '').strip())

    def set_bluetooth(self, on, wait=15):
        """Turn Bluetooth on or off; whether the phone then reads it so. A phone that does not say how it is stays as it is."""
        if (was := self.bluetooth()) is None:
            self.unread = self.unread or self.found is None
            return False
        if self.found is None:
            self.found = was
        self.sh('svc', 'bluetooth', 'enable' if on else 'disable')
        return until(lambda: self.bluetooth() is on, wait)

    def restore(self):
        """Put Bluetooth back as the first switch here found it; whether it is so."""
        return not self.unread and (self.found is None or self.bluetooth() is self.found or self.set_bluetooth(self.found))

    def enabled(self, package):
        """Whether `package`, or a build named under it, is installed and enabled, or None when the phone does not say."""
        listed = self.sh('pm', 'list', 'packages', '-e', package)
        return None if listed is None else any(line == f'package:{package}' or line.startswith(f'package:{package}.') for line in listed.split())

    def open(self, package):
        self.sh('monkey', '-p', package, '-c', 'android.intent.category.LAUNCHER', '1')

    def build(self, package):
        """The installed app's version, version code and its APK's SHA-256, each None when the phone does not give it."""
        info = self.sh('dumpsys', 'package', package) or ''
        path = next((line[8:] for line in (self.sh('pm', 'path', package) or '').split() if line.startswith('package:')), None)
        name, code = re.search(r'versionName=(\S+)', info), re.search(r'versionCode=(\d+)', info)
        return (name and name[1], code and code[1], ((self.sh('sha256sum', path) or '').split() or [None])[0] if path else None)


def phone_on_adb(run=subprocess.run, which=shutil.which):
    """The one phone adb lists as ready, or None: with none, or several, the phone's part is done by hand."""
    if not (adb := which('adb')):
        return None
    try:
        listed = run([adb, 'devices'], capture_output=True, text=True, timeout=30).stdout
    except (OSError, subprocess.SubprocessError):
        return None
    ready = [line.split('\t')[0] for line in listed.splitlines() if line.endswith('\tdevice')]
    return Phone(ready[0], adb, run) if len(ready) == 1 else None


class Tee:
    """`stream`, with a copy of what it is sent in `log`."""

    def __init__(self, stream, log):
        self.stream, self.log = stream, log

    def write(self, text):
        self.log.write(text)
        self.log.flush()
        return self.stream.write(text)

    def flush(self):
        self.stream.flush()


class Dropped(Exception):
    """The console's port has gone since the group of presses began."""


class Listener:
    """The console `open_port` opens, read in the background, and opened again when its port goes."""

    def __init__(self, open_port):
        self.open_port = open_port
        self.port = None
        self.drops = self.begun_at = 0
        self.buf, self.lock = [], threading.Lock()
        self.live, self.stop = threading.Event(), threading.Event()
        self.thread = threading.Thread(target=self.read, daemon=True)
        self.thread.start()

    def read(self):
        while self.opened():
            try:
                with contextlib.closing(self.port):
                    while not self.stop.is_set():
                        self.add(self.port.read(4096).decode('utf-8', 'replace'))
            except Exception as e:
                self.live.clear()
                self.drops += 1
                self.add(f'\n[gate.py] {time.strftime("%H:%M:%S")} the console closed: {e}\n')

    def opened(self):
        """Whether the port was opened, tried until it is or `close` is called."""
        while not self.stop.is_set():
            try:
                self.port = self.open_port()
                self.live.set()
                return True
            # pyserial's search can raise a TypeError for a device that goes during it.
            except Exception:
                self.stop.wait(0.5)
        return False

    def add(self, text):
        with self.lock:
            self.buf.append(text)

    def text(self):
        with self.lock:
            return ''.join(self.buf)

    def begin(self, timeout):
        """Whether the port is open within `timeout` s; `unbroken` counts from here."""
        self.begun_at = self.drops
        return self.live.wait(timeout)

    def unbroken(self):
        if self.drops > self.begun_at:
            raise Dropped

    def send(self, command):
        try:
            wrist_port.write_command(self.port, command)
        except (OSError, TermiosError):
            raise Dropped from None

    def wait(self, pattern, timeout, mark):
        """Whether `pattern` comes after `mark`; Dropped if the port went instead."""
        end = time.time() + timeout
        while not re.search(pattern, self.text()[mark:]):
            self.unbroken()
            if time.time() >= end:
                return False
            time.sleep(0.2)
        return True

    def close(self):
        self.stop.set()
        self.thread.join()


class Gate:
    def __init__(self, a):
        self.a = a
        self.results = []
        self.installs = []
        self.notes = []
        self.logf = io.StringIO()
        self.before = ''
        # Whether this run's step 13 reset the watch's power, which clears the zone.
        self.power_reset = False
        # Whether every other paired device's Bluetooth has been asked off.
        self.alone = False
        # The phone on adb, when there is one and --no-phone did not decline it.
        self.phone = None

    # -- records --
    def start(self, out):
        self.out = out
        out.mkdir(parents=True, exist_ok=False)
        self.logf = (out / 'gate.log').open('a')
        sys.stdout, sys.stderr = Tee(sys.stdout, self.logf), Tee(sys.stderr, self.logf)
        self.log(f'everything shown here is also in {out.resolve() / "gate.log"}')

    def log(self, text):
        print(text, flush=True)

    def prompt(self, text):
        answer = input(text)
        self.logf.write(f'{answer} [{time.strftime("%H:%M:%S")}]\n')
        self.logf.flush()
        return answer

    def save(self, name, text):
        (self.out / name).write_text(text)
        self.log(f'  (saved {name})')

    def check(self, step, ok, what):
        self.results.append((step, 'PASS' if ok else 'FAIL', what))
        self.log(f'  [{"PASS" if ok else "FAIL"}] step {step}: {what}')
        return ok

    def ask(self, step, question, unbroken=lambda: None):
        """The owner's answer, recorded unless `unbroken` raises once it is given."""
        while True:
            answer = self.prompt(f'\n>>> step {step}: {question} [y/n] ').strip().lower()
            if answer in ('y', 'n'):
                unbroken()
                return self.check(step, answer == 'y', question + ' (seen)')

    def do(self, step, action):
        self.prompt(f'\n>>> step {step}: {action}\n    Enter when done. ')
        self.log(f'  step {step}: {action} -- done')

    def installed(self, step, what, ok):
        """Record a numbered install, once `ok` says the image took."""
        if ok:
            self.installs.append((step, what))
        self.log(f'  ** {"a numbered install" if ok else "no install"}: step {step}, {what}')

    # -- the console --
    def wait_port(self, timeout):
        end = time.time() + timeout
        if not wrist_port.find(self.a.port):
            print(f'  waiting up to {timeout} s for the console\'s port', flush=True)
        while time.time() < end:
            port = wrist_port.find(self.a.port)
            if port:
                time.sleep(1.0)
                return port
            time.sleep(0.5)
        return None

    def cmd(self, commands, seconds=3.0, until=None, then=0.0):
        """The console's answer to `commands` over `seconds`; once `until` appears, only
        `then` seconds more."""
        import serial
        port = self.wait_port(30)
        if not port:
            return ''
        buf = b''
        # A reset or a pulled cable ends the link: keep what came before it.
        try:
            with serial.Serial(port, 115200, timeout=0.2) as s:
                if commands:
                    wrist_port.settle(s)
                else:
                    time.sleep(0.3)
                    s.reset_input_buffer()
                for c in filter(None, commands.split(';')):
                    wrist_port.write_command(s, c)
                    time.sleep(0.3)
                end = time.time() + seconds
                while time.time() < end:
                    buf += s.read(4096)
                    if until and until.encode() in buf:
                        end = min(end, time.time() + then)
                        until = None
        # A port opened as the watch restarts can fail in termios, which is not an OSError.
        except (serial.SerialException, OSError, TermiosError) as e:
            buf += f'\n[gate.py] the console closed: {e}\n'.encode()
        return '\n'.join(l for l in buf.decode('utf-8', 'replace').splitlines() if not l.startswith('[hb]'))

    def booted(self, timeout=90):
        print(f'  waiting up to {timeout} s for `boot` to report state boot', flush=True)
        end = time.time() + timeout
        while time.time() < end:
            text = self.cmd('boot;version', 2)
            if 'state boot' in text:
                return text
            time.sleep(2)
        return ''

    def tool(self, *args, kill_at=None, on_half=None, timeout=300):
        """Run tools/ARGS[0] with this Python; stop it, or call `on_half`, once half the
        image has been sent. Returns (exit code, output)."""
        image = next((Path(a) for a in args if str(a).endswith('.bin')), None)
        half = image.stat().st_size // 2 if image else None
        p = subprocess.Popen([sys.executable, str(ROOT / 'tools' / args[0]), *map(str, args[1:])],
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        lines, fired = [], False
        timer = threading.Timer(timeout, p.kill)
        timer.start()
        for line in p.stdout:
            lines.append(line.rstrip('\n'))
            print('    ' + lines[-1], flush=True)
            sent = re.match(r'\s*sent (\d+)', line)
            if half and sent and int(sent[1]) >= half and not fired:
                fired = True
                if kill_at:
                    p.kill()
                    break
                if on_half:
                    on_half()
        p.wait()
        timer.cancel()
        return p.returncode, '\n'.join(lines)

    def shown(self, *argv, **kw):
        """Run `argv`, showing what it says; whether it succeeded."""
        p = subprocess.Popen(list(map(str, argv)), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, **kw)
        for line in p.stdout:
            print('    ' + line.rstrip('\n'), flush=True)
        return p.wait() == 0

    def run(self, *argv, **kw):
        """`shown`, ending the gate on a failure."""
        if not self.shown(*argv, **kw):
            sys.exit(f'{argv[0]} failed')

    # -- drives --
    def drive(self, step, want, what, timeout=180, ready=writable):
        """The mounted drive `want` picks, waited for until it is `ready`; None asks to mount
        it by hand."""
        print(f'  waiting up to {timeout} s for {what} to be mounted', flush=True)
        start = time.time()
        hinted = set()
        while time.time() < start + timeout:
            for v in volumes():
                if want(v) and ready(v):
                    self.log(f'  drive: {v}')
                    return v
            waited = int(time.time() - start)
            for dev, label, watch in unmounted():
                # Nothing on some desktops mounts a drive by itself: after 5 s, mount the
                # watch's, once; any other only gets the hint.
                if waited >= 5 and dev not in hinted:
                    hinted.add(dev)
                    if watch:
                        self.log(f'  {dev} ({label}) attached but not mounted: udisksctl mount -b {dev}')
                        if self.shown('udisksctl', 'mount', '-b', dev):
                            continue
                    print(f'  {dev} ({label}) is attached but not mounted: udisksctl mount -b {dev}', flush=True)
            if waited and waited % 30 == 0:
                print(f'  still waiting for {what}: {timeout - waited} s left', flush=True)
            time.sleep(1)
        given = self.prompt(f'\n>>> step {step}: no drive found; its mount path, or Enter to stop: ').strip()
        return Path(given) if given else None

    def eject(self, step, path):
        self.log(f'  syncing and ejecting {path}')
        subprocess.run(['sync'])
        if sys.platform == 'darwin':
            ok = self.shown('diskutil', 'eject', path)
        else:
            dev = subprocess.run(['findmnt', '-no', 'SOURCE', str(path)], capture_output=True, text=True).stdout.strip()
            ok = bool(dev) and self.shown('udisksctl', 'unmount', '-b', dev)
            if ok:
                print(f'  powering off {dev}; udisksctl may wait here for your password', flush=True)
            ok = ok and self.shown('udisksctl', 'power-off', '-b', dev)
            if ok:
                print(f'  {dev} ejected', flush=True)
        if not ok:
            self.do(step, f'eject {path} safely')

    # -- the checklist --
    def prepare(self, chosen):
        a = self.a
        zips = sorted(p for p in a.candidate.glob('wrist-rs-*.zip') if not p.name.endswith('-debug.zip'))
        if len(zips) != 1:
            sys.exit(f'expected one wrist-rs-VERSION.zip in {a.candidate}, found {len(zips)}')
        z = zips[0]
        with zipfile.ZipFile(z) as f:
            manifest = json.loads(f.read('manifest.json'))
        self.m = manifest
        self.start(a.out or ROOT / 'target' / f'gate-{manifest["build_id"]}-{time.strftime("%Y%m%d-%H%M%S")}')
        self.log(f'candidate {z.name}: build {manifest["build_id"]}, image CRC {manifest["image_crc32"]}, '
                 f'version {manifest["version"]}, commit {manifest["source_commit"]}')
        sums = (a.candidate / 'SHA256SUMS').read_text().splitlines()
        for line in sums:
            digest, name = line.split('  ', 1)
            self.check(1, hashlib.sha256((a.candidate / name).read_bytes()).hexdigest() == digest, f'SHA-256 of {name}')
        self.pkg = self.out / 'package'
        with zipfile.ZipFile(z) as f:
            f.extractall(self.pkg)
        gate = json.loads((ROOT / 'release/gate.json').read_text())
        fp = manifest.get('round_trip_fingerprint')
        self.round_trip = a.round_trip or fp != gate.get('round_trip_fingerprint')
        self.log(f'  round-trip fingerprint {fp}; gate.json has {gate.get("round_trip_fingerprint")} '
                 f'from {gate.get("round_trip_release")}: section D ' + ('runs' if self.round_trip else 'carries over'))
        # Step 2.
        if self.round_trip and chosen & set(range(13, 19)):
            if problem := ota_problem(a.ota):
                sys.exit(problem)
            self.log(f'  {a.ota.name}: SHA-256 {hashlib.sha256(a.ota.read_bytes()).hexdigest()}')
            self.ask(2, 'is that the SHA-256 UNA\'s release page shows for it?')
        pct = wrist_pwr.charge(self.cmd('', 12, until='soc ')) if wrist_port.find(a.port) else None
        if pct is None:
            self.ask(2, 'is the watch charged above 50 %?')
        else:
            self.check(2, pct > 50, f'the watch charged above 50 % ({pct:.0f} %)')
        # Before the updates, so step 5 can tell the clock survived them.
        if wrist_port.find(a.port):
            rc, out = self.tool('wrist-time.py')
            self.check(2, rc == 0 and '[rtc] set' in out, 'the clock set with wrist-time.py')
        else:
            self.do(2, 'connect the watch and run tools/wrist-time.py, so step 5 can tell the clock survived the updates')
        if problems := self.preflight(chosen):
            sys.exit('not started:\n' + '\n'.join(f'  - {problem}' for problem in problems))
        # Step 3: gate-test from the same inputs as the candidate.
        here = firmware_build.build_id()
        if not self.check(3, here == manifest['build_id'], f'this checkout builds {manifest["build_id"]} (it builds {here})'):
            sys.exit('check out the candidate\'s commit first')
        app = ROOT / 'apps/standalone-boot'
        self.run('cargo', 'build', '--release', *firmware_build.feature_args('standalone-boot'), cwd=app,
                 env=dict(os.environ, WRIST_RELEASE_BUILD_ID='gate-test'))
        objcopy = next(filter(None, map(shutil.which, ['llvm-objcopy', 'arm-none-eabi-objcopy', 'rust-objcopy'])))
        self.gate_test = self.out / 'gate-test.bin'
        self.run(objcopy, '-O', 'binary', app / 'target/thumbv8m.main-none-eabihf/release/standalone-boot', self.gate_test)
        self.check(3, self.gate_test.stat().st_size > 0, 'gate-test.bin built')

    def preflight(self, chosen):
        """What the chosen steps need of this computer and the phone, found out before the long
        ones start: the problems, one line each."""
        problems = []
        if self.phone:
            self.log(f'a phone answers on adb ({self.phone.serial}): the gate turns its Bluetooth on and off and opens '
                     'Wristbridge itself; --no-phone leaves that to you')
            if chosen & {27, 28}:
                if None in self.phone.build(WRISTBRIDGE):
                    problems.append(f'the phone on adb has no Wristbridge ({WRISTBRIDGE}) that it can read: install it, or run with --no-phone')
                if self.phone.enabled(GADGETBRIDGE) is not False:
                    problems.append('Gadgetbridge is enabled on the phone on adb, or the phone does not say: disable it, so Wristbridge alone manages the watch')
        # The refusal is macOS's, and a watch with no archive yet shows no such drive.
        if 25 in chosen and sys.platform == 'darwin' and wrist_port.find(self.a.port):
            self.log('  before starting: the drive shown and read, as step 25 will')
            self.cmd('drive on', 1)
            folder = Path('/Volumes/WRIST-RS/ACTIVITY')
            if until(folder.is_dir, DRIVE_SHOWS_WITHIN_S, 1):
                if refused := unreadable(folder):
                    problems.append(f'this program may not read the watch\'s drive ({refused})')
                self.unmount(25, folder.parent)
            else:
                self.log(f'  no WRIST-RS drive within {DRIVE_SHOWS_WITHIN_S} s, so whether it can be read is not known: a watch shows none '
                         'before step 24 has made its archive')
            self.cmd('drive off', 1)
            time.sleep(3)
            self.booted()
        return problems

    def update(self, step, image, *flags):
        rc, out = self.tool('wrist-update.py', image, *flags)
        self.save(f'step{step}-update-{int(time.time())}.txt', out)
        return rc == 0 and ('done: state boot' in out or '--no-reset' in flags and '[update] ok' in out)

    def candidate_ota(self):
        return self.pkg / f'wrist-rs-{self.m["version"]}.ota'

    def app_crc(self):
        """The CRC-32 of the candidate's app.bin, which the image prints as `crc` in `version`."""
        return f'{zlib.crc32((self.pkg / "app.bin").read_bytes()):08X}'

    def version_is(self, step, build):
        text = self.booted()
        self.check(step, 'state boot' in text, 'state boot')
        ok = self.check(step, re.search(rf'build {re.escape(build)}(?: |$)', text, re.M) is not None, f'the build is {build}')
        return self.check(step, f'crc {self.app_crc()}' in text, f'the image is app.bin, CRC {self.app_crc()}') and ok

    def step4(self):
        self.radio_left_off(4)
        self.refusals_and_update()
        self.pulled_cable()
        self.killed_tool()

    def refusals_and_update(self):
        before = self.cmd('power sleep', 3)
        if crash := re.search(r'^\[crash\] (?!no retained).*$', before, re.M):
            self.log(f'    before the gate, from the previous image: {crash[0]}; cleared')
            self.save('step4-crash-before.txt', before)
        self.cmd('power sleep clear-crash', 2)
        app, ota = self.pkg / 'app.bin', self.candidate_ota()
        for flags, what in [((app, '--loader'), 'app.bin as a loader'), ((ota,), 'the .ota as an application')]:
            t0 = time.time()
            rc, out = self.tool('wrist-update.py', *flags)
            self.check(4, rc != 0 and time.time() - t0 < 15 and 'sent' not in out, f'refuses {what} at once, sending nothing')
        ok = self.check(4, self.update(4, app), 'update: [update] ok, state boot')
        self.installed(4, 'the candidate over USB', ok)
        self.version_is(4, self.m['build_id'])

    def pulled_cable(self):
        app = self.pkg / 'app.bin'
        self.do(4, 'be ready to pull the cable when told, half way through the next update')
        self.tool('wrist-update.py', app, on_half=lambda: print('\n' + '!' * 60 + '\n    PULL THE CABLE NOW\n' + '!' * 60, flush=True))
        self.do(4, 'plug the cable back in')
        self.check(4, self.wait_port(60) is not None, 'the console came back')
        ok = self.check(4, self.update(4, app), 'the next update is accepted')
        self.installed(4, 'the candidate again, after a pulled cable', ok)

    def killed_tool(self):
        app = self.pkg / 'app.bin'
        self.tool('wrist-update.py', app, kill_at=True)
        # Listen only: until the watch gives up, what it is sent is image data.
        text = self.cmd('', 10)
        text += '\n' + self.cmd('version', 3)
        self.save('step4-killed-tool.txt', text)
        self.check(4, 'no data for 5 s; transfer abandoned' in text, '[update] error: no data for 5 s; transfer abandoned')
        self.check(4, f'build {self.m["build_id"]}' in text, 'version answers')
        ok = self.check(4, self.update(4, app), 'the next update is accepted')
        self.installed(4, 'the candidate again, after a killed tool', ok)

    def step5(self, step=5, set_first=False):
        """Step 5 asks about the face before setting the clock, to see the time survived step 4's
        updates; `set_first` sets it first, for a clock a power reset cleared on purpose."""
        self.radio_left_off(step)
        face = 'the face: the hours over the minutes, the battery, the day and date on the strip, and the minute rolls over on time?'
        if not set_first:
            self.ask(step, face)
        rc, out = self.tool('wrist-time.py')
        self.save(f'step{step}-time.txt', out)
        self.check(step, '[rtc] set' in out, '[rtc] set')
        self.check(step, bool(re.search(r'\[rtc\] zone .*change\(s\) kept', out)), '[rtc] zone, change(s) kept')
        if set_first:
            self.ask(step, face)
        before = self.cmd('time', 3)
        self.cmd('reset', 1)
        time.sleep(3)
        self.booted()
        after = self.cmd('time', 3)
        self.save(f'step{step}-reset.txt', before + '\n--- after reset ---\n' + after)
        zone = lambda t: re.findall(r'^\s*(?:zone|change)\s*:.*$', t, re.M)
        self.check(step, bool(zone(before)) and zone(before) == zone(after), 'the zone and its changes survive reset')
        offset = time.localtime().tm_gmtoff // 60
        for frm, to, word in [(offset, offset + 60, 'forward'), (offset + 60, offset, 'back')]:
            # On USB the display task checks for a due change every 10 s.
            at = int(time.time()) + 15
            # Back: a minute more, through a minute's turn, in which it must not apply again.
            then = 60 if word == 'back' else 2
            self.log(f'  time zone {frm} {at} {to}: listening until it applies, at most 45 s, then {then} s more')
            text = self.cmd(f'time zone {frm} {at} {to}', 45, until='[rtc] zone change applied', then=then)
            self.save(f'step{step}-{word}.txt', text)
            applied = text.count('[rtc] zone change applied')
            self.check(step, applied == 1 and f'calendar {word}' in text, f'one zone change applied, calendar {word}')
            read = self.cmd('time', 3)
            self.check(step, zone_read(read) == to and calendar_in(read, to), f'`time` reads the zone and the calendar an hour {word}')
            if word == 'forward':
                self.ask(step, 'is the face an hour ahead?')
        rc, out = self.tool('wrist-time.py')
        self.check(step, '[rtc] set' in out, 'the real zone restored with wrist-time.py')

    def step6(self, step=6):
        text = self.cmd('report', 10)
        self.save(f'step{step}-report.txt', text)
        for pattern, what in [(r'SDMMC1 (?:was on, )?now off|SDMMC1 off', 'SDMMC1 off'),
                              (r'\d+ unused lines analog', 'unused lines analog'),
                              (r'RTC alarm A off', 'RTC alarm A off'),
                              (r'IMU reset to suspend', 'IMU in suspend'),
                              (r'compass reset to suspend', 'compass in suspend')]:
            self.check(step, bool(re.search(pattern, text)), what)
        for ok, what in park_checks(text):
            self.check(step, ok, what)
        self.check(step, *haptic_pin_check(text))

    def step7(self):
        text = self.cmd('modules', 3)
        self.save('step7-modules.txt', text)
        records = module_checks(text)
        if all(ok for ok, _ in records):
            for ok, what in records:
                self.check(7, ok, what)
        else:
            for line in re.findall(r'^\[mod\].*$', text, re.M):
                self.log('    ' + line.strip())
            self.ask(7, 'the module records above are this watch\'s (saved in step7-modules.txt)?')
        # The dearest frame is the dial at 12:00 (`a_dial_is_repainted_in_narrower_strips`); `page` clears the maxima.
        worn = face_worn(self.cmd('set', 3))
        if self.check(7, worn is not None and noon_free(self.cmd('alarm', 3)), 'the face worn is read, and no alarm is on at 12:00, ringing or missed'):
            self.noon_on_swiss(worn)
        text = self.cmd('page bus', 2)
        self.save('step7-bus.txt', text)
        self.check(7, 'keeps the data window' in text and bool(re.search(r'\[bus\] frames \d+, failed 0\b', text)),
                   'the bus keeps the data window, failed 0')
        text = self.cmd('haptic', 4, until='[haptic] probe:', then=0.5)
        self.save('step7-haptic-probe.txt', text)
        for ok, what in haptic_probe(text):
            self.check(7, ok, what)
        self.prompt('\n>>> step 7: wear the watch; Enter starts `haptic alarm`, stopped a few seconds later. ')
        text = self.cmd('haptic alarm', 4)
        text += '\n' + self.cmd('haptic stop', 3, until='[haptic] alarm ', then=0.5)
        self.save('step7-haptic-alarm.txt', text)
        rang = haptic_stopped(text)
        self.check(7, rang is not None, f'`haptic stop` ended the alarm after {rang} ms, PF2 low'
                   if rang is not None else '`haptic stop` ended the alarm, PF2 low')
        self.ask(7, 'buzzes on the wrist, about two a second, then they stopped?')

    def noon_on_swiss(self, worn):
        try:
            swiss = self.cmd(f'set face swiss;time set {time.strftime("%Y-%m-%d")} 11:59:45;page', 3)
            armed = self.cmd('page lag 30;time', 3)
            time.sleep(15)
            text = self.cmd('page;time', 3)
        finally:
            try:
                rc, out = self.tool('wrist-time.py')
            finally:
                back = self.cmd(f'set face {worn}', 3)
        self.save('step7-page.txt', '\n--- then ---\n'.join([swiss, armed, text]))
        late = lateness(text)
        self.check(7, turned_noon(swiss, armed, text), 'the Swiss face was worn and the probe running as 12:00 came')
        self.check(7, late is not None and late[0] <= 5 and late[1] == 0,
                   f'executor late by at most {late[0]} ms, over 5 ms {late[1]} times' if late else 'executor late by at most ? ms')
        self.check(7, face_worn(back) == worn, f'the face put back to {worn}')
        self.check(7, rc == 0 and '[rtc] set' in out and bool(re.search(r'\[rtc\] zone .*change\(s\) kept', out)),
                   'the clock and the zone put back with wrist-time.py')

    def step8(self):
        import serial

        def open_port():
            if not (port := wrist_port.find(self.a.port)):
                raise OSError('no console')
            return wrist_port.settle(serial.Serial(port, 115200, timeout=0.2))
        began = time.time()
        console = Listener(open_port)

        def expect(pattern, what, timeout=20, mark=None):
            mark = len(console.text()) if mark is None else mark
            self.prompt(f'\n>>> step 8: {what}\n    Enter, then do it. ')
            return self.check(8, console.wait(pattern, timeout, mark), what)

        def short(button, then):
            return expect(press(button, then), f'a short press of {button}: {then}')

        def whole(part):
            """`part`, from its start again if the console's port goes during it."""
            while True:
                if not console.begin(30):
                    self.do(8, 'no console: check the cable and that the watch is running')
                    if not console.begin(30):
                        self.check(8, False, 'the console came back')
                        raise Dropped
                try:
                    return part()
                except Dropped:
                    self.do(8, 'the console\'s port went away: check the cable, then press Back until the watch shows '
                               'the face; these presses start again')

        def lights():
            # An interrupted go can leave it on.
            console.send('page light off')
            short('Back', 'face lit for 3 s')
            short('Select', 'face lit for 3 s')
            # Inside Select's 3 s light, its timer would take the console's light off.
            time.sleep(3.5)
            console.send('page light on')
            time.sleep(0.5)
            short('Back', "the console's light off")
            short('Back', 'face lit for 3 s')

        cycle = glances()

        def pages():
            # Each press restarts the pages' wait, so the moves go first, with no question between.
            # Down round the glances to the first again, Up to the last, then the utilities and back.
            moves = ([('Down', page) for page in cycle + cycle[:1]]
                     + [('Up', cycle[-1]), ('Back', 'face'), ('Up', 'utilities'), ('Back', 'face'),
                        ('Select', 'sports'), ('Back', 'face'),
                        # Back to the row opened, then held to the face.
                        ('Up', 'utilities'), ('Up', 'utilities, on settings'), ('Select', 'settings'),
                        ('Back', 'utilities, on settings'), ('Select', 'settings')])
            for button, page in moves:
                short(button, f'[page] {page}')
            expect(press('Back', '[page] face', 'long'), 'Back held a second, then let go: [page] face')

        def held():
            mark = len(console.text())
            console.send('press down hold 5')
            steps = r'[\s\S]*?'.join(re.escape(f'[page] {cycle[at % len(cycle)]}') for at in range(5))
            self.check(8, console.wait(steps, 5, mark), '`press down hold 5` moves five glances')
            short('Back', '[page] face')
            self.ask(8, 'hold Down on the face, let go before 7 s: after half a second the glances go by, and stop as it is let go?', console.unbroken)
            self.ask(8, 'the same setting an alarm\'s minute: the minutes go by, and stop as it is let go?', console.unbroken)
            expect(r'\[button\] held: restarting in \d+ s[\s\S]*?\[button\] let go: the reset is cancelled',
                   'Down held until the countdown shows, at 7 s, then let go')
            self.do(8, 'hold Back a second, so the watch shows the face')

        def left_alone(moves, page, wait, seen):
            mark = len(console.text())
            for button, to in moves:
                short(button, f'[page] {to}')
            self.ask(8, f'the {page} page: {seen}?', console.unbroken)
            expect(r'\[page\] face, timed out', f'leave the {page} page alone: the face comes back within {wait} s', timeout=wait + 10, mark=mark)

        def alarm():
            self.prompt('\n>>> step 8: wear the watch; Enter rings the alarm (`alarm test`). ')
            mark = len(console.text())
            console.send('alarm test')
            self.check(8, console.wait(r'\[alarm\] ringing', 2, mark), '`alarm test` rings')
            self.ask(8, 'the face lit and showing alarm, and the motor buzzing?', console.unbroken)
            expect(r'\[alarm\] dismissed by short press Down after \d+ s; face lit for 3 s, page unchanged'
                   r'[\s\S]*?\[haptic\] alarm stopped after \d+ ms', 'a short press of Down: the ring and the motor stop')

        def started():
            """When the watch started, by its next heartbeat, or None."""
            beat, mark = r'(?m)^\[hb\] \d+  uptime (\d+) s', len(console.text())
            if console.wait(beat, 10, mark):
                return time.time() - int(re.search(beat, console.text()[mark:])[1])

        cargo = (ROOT / 'apps/standalone-boot/Cargo.toml').read_text()
        version = re.search(r'(?m)^version\s*=\s*"([^"]*)"', cargo)[1]
        # The last row of the utilities is the settings, and of those the about page.
        about = [('Up', 'utilities'), ('Up', 'utilities, on settings'), ('Select', 'settings'), ('Up', 'settings, on about'), ('Select', 'about')]
        try:
            whole(lights)
            whole(pages)
            whole(held)
            whole(lambda: left_alone([('Down', page) for page in cycle], 'battery', 30, 'the charge, its level and on USB'))
            whole(lambda: left_alone(about, 'about', 60,
                                     f'wrist-rs, {version}, {self.m["build_id"].upper()} and CRC {self.app_crc()}'))
            whole(lambda: self.ask(8, 'Up twice, Select, Up three times, Select twice: a face with its name over it, Down shows the other two in turn, '
                                      'and holding Back returns to the face worn before?', console.unbroken))
            whole(lambda: self.ask(8, 'Up twice, Select, Up three times, Select, Down: on ground, Select turns the watch white, and again dark?', console.unbroken))
            whole(lambda: self.ask(8, 'Hold Up on the face: the utilities come up at once, not after half a second?', console.unbroken))
            whole(lambda: self.ask(8, 'Hold Select on the face for a second: the last sport opens, without the list first?', console.unbroken))
            whole(lambda: self.ask(8, 'Hold Back, then Up, Down to Bluetooth, and hold Select: its page opens, and pairing does not?', console.unbroken))
            whole(alarm)
            start = whole(started)
            self.check(8, start is not None and start < began, 'the watch did not restart during the presses')
            if console.drops:
                self.notes.append(f'step 8: the console\'s port went away {console.drops} time(s); the times are in step8-buttons.txt')
            self.do(8, 'hold Back until the watch restarts, then let go')
        except Dropped:
            return
        finally:
            console.close()
            self.save('step8-buttons.txt', console.text())
        self.booted()
        report = self.cmd('report', 6)
        flags = handoff_reset_flags(report)
        self.save('step8-report.txt', report)
        self.check(8, flags is not None and 'PIN' in flags and not {'IWDG', 'WWDG'} & set(flags),
                   f'reset flags at handoff {" ".join(flags) if flags is not None else "?"}: PIN, no IWDG or WWDG')
        self.ask(8, 'the face is back with the time still right?')

    def step9(self):
        self.radio_left_off(9)
        self.before = self.cmd('power', 3)
        now = time.time()
        # The minute the ten are up in, rounded up: a watch plugged in at its start has had nine and some.
        clock, until = (time.strftime('%H:%M', time.localtime(at)) for at in (now, now + 659))
        self.do(9, f'unplug the cable and leave the watch at least ten minutes (an hour or a night is better): it is {clock}, '
                   f'so until {until} or later')
        self.ask(9, 'the face kept time, and a short press lit it?')

    def step10(self):
        self.prompt('\n>>> step 10: plug the cable back in, then Enter at once. ')
        t0 = time.time()
        port = self.wait_port(60)
        self.check(10, port is not None, f'the console back within a minute ({time.time() - t0:.0f} s)')

    def step11(self):
        text = self.cmd('power', 4)
        self.save('step11-power.txt', self.before + '\n--- after battery ---\n' + text)
        interrupts = lambda t: int(m[1]) if (m := re.search(r'input interrupts (\d+)', t)) else None
        rate = wake_rate(text, self.before)
        for ok, what in [('input external' in text, 'the input is external'),
                         ('unanswered input reads in a row 0; Stop follows the input' in text, 'no unanswered input reads'),
                         ('PWR_INT_L high' in text, 'PWR_INT_L high'),
                         (interrupts(text) is not None and interrupts(self.before) is not None
                          and interrupts(text) - interrupts(self.before) == 2, 'input interrupts up by two'),
                         (rate is not None and 30 <= rate <= 50, f'Stop 2 wakes a minute {rate and round(rate, 1)}, about 36'),
                         ('alarms handled over 5 ms late 0' in text, 'no late alarms'),
                         ('Stop entered with one unacknowledged 0' in text, 'Stop never entered with one unacknowledged'),
                         ('[crash] no retained failure' in text, 'no panic or fault retained (wrist-crash.py names a panic\'s file)')]:
            self.check(11, ok, what)
        for line in re.findall(r'^.*last on battery.*$', text, re.M):
            self.log('    ' + line.strip())
        # After the figures above, since the ring adds wakes.
        now = datetime.now()
        at = (now + timedelta(minutes=3 if now.second > 40 else 2)).strftime('%H:%M')
        before = self.cmd('alarm', 3)
        answer = self.cmd(f'alarm {at}', 3)
        self.check(11, alarm_set(answer, at), f'alarm {at} set, ringing in 2 or 3 minutes')
        self.do(11, f'unplug and wear the watch; at {at} it buzzes and shows alarm: press Down once, then plug back in')
        self.ask(11, f'at {at} the watch buzzed and showed alarm, and the press stopped it?')
        after = self.cmd('alarm;power', 4)
        self.save('step11-alarm.txt', before + '\n' + answer + '\n--- after the ring ---\n' + after)
        for ok, what in alarm_rang(before, after, at):
            self.check(11, ok, what)
        self.cmd(f'alarm del {at}', 3)

    def step12(self):
        self.radio_left_off(12)
        ok = self.check(12, self.update(12, self.gate_test, '--no-reset'), 'gate-test written, not swapped in')
        self.installed(12, 'gate-test, then the revert', ok)
        self.do(12, 'unplug, then hold Back until the watch restarts into gate-test')
        self.ask(12, 'the face is back, and the about page, last in the settings, shows GATE-TEST?')
        for left in range(30, 0, -5):
            print(f'    {left} s', flush=True)
            time.sleep(5)
        self.do(12, 'hold Back until the watch restarts again (the loader puts the previous image back), then plug in')
        self.version_is(12, self.m['build_id'])

    def install_ota(self, step, ota, name=None):
        """`ota` through UNA BOOT, the only .ota in its root, as `name`; the watch is in the bootloader."""
        boot = self.drive(step, lambda v: v.name == 'UNA BOOT', 'UNA BOOT')
        if not boot:
            sys.exit('no UNA BOOT drive')
        for old in boot.glob('*.ota'):
            self.log(f'  removed {old.name} from UNA BOOT')
            old.unlink()
        name = name or ota.name
        _, error = retry(lambda: shutil.copy2(ota, boot / name), 10)
        if error:
            sys.exit(f'step {step}: could not copy {name} to {boot}: {error}')
        self.check(step, hashlib.sha256((boot / name).read_bytes()).digest()
                   == hashlib.sha256(ota.read_bytes()).digest(), f'{name} copied to UNA BOOT')
        self.eject(step, boot)
        self.do(step, 'unplug the cable and choose Continue')

    def to_stock(self, step):
        """Into the bootloader, and the stock .ota through UNA BOOT."""
        self.do(step, INTO_BOOTLOADER)
        self.install_ota(step, self.a.ota)
        self.ask(step, 'stock started and reports its version?')

    def from_stock(self, step):
        """Into the bootloader from stock, and the candidate's .ota through UNA BOOT."""
        self.do(step, FROM_STOCK)
        self.install_ota(step, self.candidate_ota())
        self.do(step, 'plug the cable back in once wrist-rs shows its face')
        self.installed(step, 'the candidate from stock, through the bootloader', self.version_is(step, self.m['build_id']))

    def step13(self):
        self.radio_left_off(13)
        self.do(13, 'copy off any workouts on the watch worth keeping (INSTALL.md, "Workouts"): this section loses them')
        self.do(13, POWER_RESET)
        self.power_reset = self.ask(13, 'did the screen blank and the watch restart by itself (the power reset)?')
        self.to_stock(13)

    def step14(self):
        bad = self.out / 'damaged.ota'
        bad.write_bytes(damaged(self.candidate_ota().read_bytes()))
        self.do(14, FROM_STOCK)
        self.install_ota(14, bad, name=self.candidate_ota().name)
        self.ask(14, 'the bootloader refused the file, and installed nothing?')
        note = self.prompt('\n>>> step 14: what did the bootloader show (Enter for nothing)? ').strip()
        self.log(f'  step 14: the bootloader showed: {note or "nothing noted"}')

    def step15(self):
        self.do(15, 'still in the bootloader, plug the cable in')
        self.install_ota(15, self.candidate_ota())
        self.do(15, 'plug the cable back in once wrist-rs shows its face')
        self.installed(15, 'the candidate from the bootloader, after a refused copy', self.version_is(15, self.m['build_id']))

    def step16(self):
        text = self.cmd('time', 3)
        self.save('step16-time-after-hold.txt', text)
        if self.power_reset:
            self.check(16, bool(re.search(r'^\s*zone\s*: no record', text, re.M)), 'after the 16 s hold, no zone record')
        else:
            self.log('  step 16: zone check skipped: no power reset in this run\'s step 13')
        # Step 13's power reset cleared the clock: set it before asking about the face.
        self.step5(16, set_first=True)
        self.step6(16)

    def step17(self):
        self.to_stock(17)

    def step18(self):
        self.from_stock(18)

    def ble(self, *args, timeout=180):
        return self.tool('wrist-ble.py', *args, timeout=timeout)

    def ble_state(self, want, timeout=20, command='ble'):
        """`command`'s answer, once it reads `want` or `timeout` s have passed."""
        end = time.time() + timeout
        while want not in (text := self.cmd(command, 2)) and time.time() < end:
            time.sleep(2)
        return text

    def radio_on(self, step):
        """Check the radio is on, turning it on first if it is off, as running this step alone leaves it."""
        text = self.cmd('ble', 2)
        if '[ble] off' in text:
            self.cmd('ble on', 2)
            text = self.ble_state('[ble] advertising')
        return self.check(step, bool(re.search(r'^\[ble\] (advertising|connected)', text, re.M)), 'the radio is on')

    def radio_left_off(self, step):
        """Turn the radio off when `ble` does not read it off: a bonded phone in range sets the zone
        under step 5, and its link keeps step 12's gate-test."""
        text = self.cmd('ble', 2)
        if '[ble] off' not in text:
            self.cmd('ble off', 2)
            text = self.ble_state('[ble] off')
        return self.check(step, '[ble] off' in text, 'Bluetooth is off on the watch, so no phone reaches it')

    def phone_bluetooth(self, step, on):
        """Turn the Bluetooth of the phone on adb on or off, asking for it when the phone does not take the switch."""
        word = 'on' if on else 'off'
        if self.phone.set_bluetooth(on):
            self.log(f'  step {step}: the phone on adb has its Bluetooth {word}')
        else:
            self.do(step, f'the phone on adb did not turn its Bluetooth {word}: turn it {word} by hand')

    def phone_back(self):
        """Leave the phone on adb its Bluetooth as the run found it, saying so when it does not go back."""
        if self.phone and not self.phone.restore():
            was = 'not read' if self.phone.unread else 'on' if self.phone.found else 'off'
            self.log(f'the phone on adb did not go back: its Bluetooth was {was} before this run')

    def others_off(self, step):
        """Once a run, turn the Bluetooth of the phone on adb off, and ask for every other paired device's."""
        if not self.alone:
            if self.phone:
                self.phone_bluetooth(step, False)
            self.do(step, f'turn Bluetooth off on every {"other " if self.phone else ""}phone, and every other computer, paired with the watch: '
                          'the console answers only the one connected longest')
            self.alone = True

    def row_read(self, want, timeout):
        """`page`'s answer, once `want` is true of the radio row it reads or `timeout` s have passed."""
        end = time.time() + timeout
        while not want(radio_row(text := self.cmd('page', 2, until='[glass] frames', then=0.2))) and time.time() < end:
            time.sleep(1)
        return text

    def radio_select(self, step, reads, becomes, over):
        """Select on the Bluetooth page's radio row, by the console's `press`: the page opened from
        the face, so that its wait is a whole one, Select given only with the row reading `reads`,
        and the row then reading `becomes` over one of `over`. A check that fails says what `page`
        read, and what the console said of the press before it. Step 8 proves the buttons themselves."""
        lost = ''
        # A held Back is the face from any page, and logs no move from the face itself.
        self.cmd('press back long', 1)
        for button, page in TO_BLUETOOTH:
            moved = self.cmd(f'press {button}', 3, until=f'[page] {page}', then=0.2)
            # A press that did not land leaves the next to another page.
            if f'[page] {page}' not in moved:
                lost = f'; `press {button}`: {said(moved)}'
                break
        else:
            # A pairing key in trouble opens the page on the pairing row.
            if '[page] bluetooth, on pairing' in moved:
                self.cmd('press up', 3, until='[page] bluetooth, on radio', then=0.2)
        text = self.row_read(bool, 5)
        row = radio_row(text)
        if not self.check(step, row is not None and row[0] == reads, f'`press` has the Bluetooth page up, its row reading {reads} (read {seen(text)}{lost})'):
            return False
        pressed = self.cmd('press select', 3, until='[button] injected short press Select', then=0.2)

        def turned(row):
            return row is not None and row[0] == becomes and row[1] in over
        text = self.row_read(turned, 30)
        ok = turned(radio_row(text))
        return self.check(step, ok, f'after `press select` the row reads {becomes}, over {" or ".join(over)} '
                                    f'(read {seen(text)}{"" if ok else f"; `press select`: {said(pressed)}"})')

    def step19(self):
        self.check(19, '[ble] off (chip asleep)' in self.cmd('ble', 2), 'the radio is off, as it was left')
        self.others_off(19)
        # A bonded computer nearby, such as this one, may connect at once.
        self.radio_select(19, 'turn on', 'turn off', ('no phone', 'phone linked'))
        self.check(19, '[ble] advertising' in self.ble_state('[ble] advertising'), 'advertising')
        self.cmd('reset', 2)
        self.booted()
        self.check(19, '[ble] advertising' in self.ble_state('[ble] advertising'), 'still advertising after a restart')

    def step20(self):
        self.others_off(20)
        self.radio_on(20)
        rc, out = self.ble('ping')
        if 'pong' not in out and sys.platform.startswith('linux'):
            self.ble('--pair', *(['--port', self.a.port] if self.a.port else []))
            rc, out = self.ble('ping')
        elif 'pong' not in out:
            self.do(20, 'have the Bluetooth page showing; when the ping starts a pairing, press Select if the digits match')
            rc, out = self.ble('ping')
        self.save('step20-ping.txt', out)
        self.check(20, 'pong' in out, 'ping over the air: pong')
        bonds = re.search(r'bonded devices: (\d+)', self.cmd('ble bonds', 2))
        self.check(20, bonds is not None and int(bonds[1]) >= 1, 'ble bonds lists at least one')

    def step21(self):
        self.others_off(21)
        self.radio_on(21)
        rc, out = self.ble('boot;version')
        self.save('step21-version.txt', out)
        self.check(21, 'state boot' in out and f'build {self.m["build_id"]}' in out, 'over the air: state boot and the build')
        rc, out = self.tool('wrist-time.py', '--ble', timeout=90)
        self.save('step21-time.txt', out)
        back = re.search(r'the watch is ([-+][0-9.]+) s from', out)
        self.check(21, rc == 0 and '[rtc] set' in out, 'wrist-time.py --ble: [rtc] set')
        self.check(21, back is not None and abs(float(back[1])) <= 0.25, f'read back within 0.25 s ({back and back[1]} s)')
        self.do(21, 'unplug the cable')
        rc, out = self.ble('--update', self.pkg / 'app.bin', timeout=600)
        self.save('step21-update.txt', out)
        ok = self.check(21, 'kept: state boot' in out, 'an update over the air, kept: state boot')
        self.installed(21, 'the candidate over the air', ok)
        rc, out = self.tool('ble-suite.py', '--air', '--scenarios', 'console,soak', '--soak-minutes', SOAK_MINUTES,
                            '--gap', '120', '--out', self.out / 'step21-soak', timeout=(SOAK_MINUTES + 15) * 60)
        self.save('step21-soak.txt', out)
        self.check(21, rc == 0 and '\nPASSED' in out, f'{SOAK_MINUTES} min soak off the cable, over the air alone: PASSED')
        self.log(f'    {soak_gauge(out)}')
        self.do(21, 'plug the cable back in')
        self.version_is(21, self.m['build_id'])

    def step22(self):
        self.radio_on(22)
        if self.phone:
            self.phone_bluetooth(22, True)
        self.do(22, 'wear a heart-rate strap, chosen on the sensor page, with a phone paired with the watch '
                    f'at hand, {"" if self.phone else "its Bluetooth on again and "}disconnected in its app, and any other paired device\'s Bluetooth off')
        # So the counts at the end are this step's.
        self.cmd('reset', 2)
        self.booted()
        said, seen, stop = [], [], threading.Event()

        def sample():
            while not stop.wait(STATUS_EVERY_S):
                text = self.cmd('ble status', 3, until=' pairing=')
                said.append(text)
                seen.extend((time.monotonic(), *line) for line in links(text))

        def comes(want, mark, timeout=30):
            """Whether a sample from `mark` on has `want`, within `timeout` s."""
            end = time.monotonic() + timeout
            while not (found := any(want(*s[1:]) for s in seen[mark:])) and time.monotonic() < end:
                time.sleep(STATUS_EVERY_S / 2)
            return found

        sampler = threading.Thread(target=sample, daemon=True)
        sampler.start()
        try:
            self.check(22, comes(lambda _, live: live, 0, 120), 'the strap is live after a restart')
            self.check(22, comes(lambda centrals, _: centrals == 0, len(seen)), 'no phone or computer linked yet')
            start = len(seen)
            self.prompt('\n>>> step 22: Enter links this computer; connect the phone from its app once asked. ')
            said_here = []
            hold = PHONE_JOINS_WITHIN_S + BOTH_LINKED_S + 30
            holder = threading.Thread(target=lambda: said_here.append(self.ble('ping', '--listen', hold, timeout=300)))
            holder.start()
            if self.check(22, comes(lambda centrals, _: centrals >= 1, start, 60), 'this computer linked'):
                self.log(f'\n>>> step 22: now connect the phone from its app, within {PHONE_JOINS_WITHIN_S} s')
            holder.join()
            both = both_linked_for(seen[start:])
            self.check(22, any('pong' in out for _, out in said_here), 'ping over the air: pong')
            self.check(22, both >= BOTH_LINKED_S, f'this computer and the phone linked at once for {both:.0f} s, at least {BOTH_LINKED_S}')
            mark = len(seen)
            self.check(22, comes(lambda centrals, _: centrals == 1, mark), 'this computer left, the phone still linked')
            for what in ('left', 'left again'):
                mark = len(seen)
                self.do(22, 'disconnect the phone in its app')
                self.check(22, comes(lambda centrals, _: centrals == 0, mark), f'the phone {what}')
                if what == 'left':
                    mark = len(seen)
                    self.do(22, 'connect the phone from its app again')
                    self.check(22, comes(lambda centrals, _: centrals == 1, mark), 'the phone came back')
            mark = len(seen)
            rc, out = self.ble('ping', '--listen', 15)
            self.check(22, 'pong' in out and comes(lambda centrals, _: centrals == 1, mark, 0), 'this computer came back')
            mark = len(seen)
            self.check(22, comes(lambda centrals, _: centrals == 0, mark), 'both gone')
        finally:
            stop.set()
            sampler.join()
            self.save('step22-status.txt', '\n'.join(said))
        held = seen[start:]
        self.check(22, bool(held) and all(live for *_, live in held), f'the strap live throughout, in {len(held)} readings')
        bonded = '[ble] advertising as UNA to bonded centrals'
        text = self.ble_state(bonded)
        self.save('step22-ble.txt', text)
        self.check(22, bonded in text, 'advertising again, to bonded centrals')
        for ok, what in clean_counts(text):
            self.check(22, ok, what)
        self.check(22, only_hang_ups(text), 'every link ended by the phone or the computer, reason 13')

    def radio_off(self, step):
        self.radio_select(step, 'turn off', 'turn on', ('now off',))
        self.check(step, '[ble] off (chip asleep)' in self.ble_state('off (chip asleep)'), 'the radio is off')

    def step23(self):
        self.radio_off(23)
        rc, out = self.ble('ping', timeout=60)
        self.check(23, rc != 0 and 'not found' in out, 'ping over the air: not found')

    def workout_list(self):
        return self.cmd('workout list all', 60, until=' listed', then=1)

    def step24(self):
        text = self.cmd('archive claim', 90, until='claimed', then=1)
        self.check(24, '[archive] claimed' in text or 'it is an archive already' in text, 'the archive is claimed')
        # The log's own workouts go there first.
        text += '\n' + self.cmd('', 30)
        begun = self.cmd('workout start', 30)
        text += '\n' + begun
        workout = started(begun)
        stopped = self.cmd('workout stop', 30, until=f'[archive] workout {workout} kept as ', then=1)
        self.cmd('reset', 1)
        time.sleep(3)
        self.booted()
        listed = self.workout_list()
        self.save('step24-archive.txt', '\n'.join([text, stopped, '--- after reset ---', listed]))
        seq = archived(stopped, workout)
        self.check(24, seq is not None, f'workout {workout} kept as {seq}')
        self.check(24, workouts(listed).get(seq) == workout, 'and listed after a restart')

    def step25(self):
        newest = next(reversed(workouts(self.workout_list()).values()), None)
        self.cmd('drive on', 1)
        volume = self.drive(25, lambda v: v.name == 'WRIST-RS', 'WRIST-RS', ready=lambda v: (v / 'ACTIVITY').is_dir())
        if self.check(25, volume is not None, 'the drive WRIST-RS mounted'):
            refused = unreadable(volume / 'ACTIVITY')
            self.check(25, refused is None, f'this program may read the drive{f" ({refused})" if refused else ""}')
            files = sorted((volume / 'ACTIVITY').glob('*.fit'))
            wrong = [f'{f.name}: {why}' for f in files if (why := fit_problem(f.read_bytes()))]
            self.save('step25-drive.txt', '\n'.join([*(f.name for f in files), *wrong]) + '\n')
            self.check(25, any(f.stem.endswith(f'-{newest}') for f in files), f'the drive has workout {newest}')
            self.check(25, not wrong, f'every FIT file on it whole {wrong or ""}'.rstrip())
            self.check(25, not writable(volume), 'the drive is read-only')
            self.unmount(25, volume)
        self.cmd('drive off', 1)
        time.sleep(3)
        self.check(25, '[drive] off' in self.cmd('drive', 2), 'the drive is off')

    def unmount(self, step, path):
        """Unmounts the archive's drive. On Linux `eject` would power off the console with it."""
        if sys.platform == 'darwin':
            return self.eject(step, path)
        dev = subprocess.run(['findmnt', '-no', 'SOURCE', str(path)], capture_output=True, text=True).stdout.strip()
        if not dev or not self.shown('udisksctl', 'unmount', '-b', dev):
            self.do(step, f'unmount {path}')

    def step26(self):
        listed = '\n'.join([self.workout_list(), self.cmd('archive captures', 10)])
        verified = self.cmd('archive check', 600, until='[archive] checked: ', then=1)
        self.save('step26-archive.txt', '\n'.join([listed, verified]))
        found = checked(verified)
        count = len(workouts(listed)) + len(captures(listed))
        self.check(26, count > 0 and found == (count, 0),
                   f'`archive check`: {found[0]} whole, {found[1]} not' if found else '`archive check` ended with its count')

    def phone_links(self, step):
        """Whether there is a phone on adb that, its Bluetooth on and Wristbridge open, linked by itself."""
        if not self.phone:
            return False
        self.phone_bluetooth(step, True)
        self.phone.open(WRISTBRIDGE)
        return 'phone=connected' in self.ble_state('phone=connected', PHONE_JOINS_WITHIN_S, 'ble status')

    def phone_managed(self, step):
        """Save the build of Wristbridge on the phone on adb, and check no other app there manages the watch."""
        version, code, sha256 = self.phone.build(WRISTBRIDGE)
        self.save(f'step{step}-phone.txt', f'package {WRISTBRIDGE}\nversion {version}\nversion code {code}\nsha256 {sha256}\n')
        self.check(step, None not in (version, code, sha256), 'the phone gave Wristbridge\'s version and its APK\'s SHA-256')
        self.check(step, self.phone.enabled(GADGETBRIDGE) is False, 'Gadgetbridge is not enabled on the phone, so Wristbridge alone manages the watch')

    def step27(self):
        self.radio_on(27)
        if self.phone:
            self.phone_managed(27)
        if linked := self.phone_links(27):
            print(f'  waiting up to {FETCHES_WITHIN_S} s for the phone to fetch', flush=True)
        # A link that fetched nothing in that time may be another device's, or the phone's with more to fetch.
        if not (linked and until(lambda: fetched(self.workout_list()), FETCHES_WITHIN_S, FETCH_READ_EVERY_S)):
            self.do(27, 'turn the phone\'s Bluetooth on and connect the watch in Wristbridge, set up as INSTALL.md says, '
                        'then wait until it has stopped fetching')
        before = self.workout_list()
        held, copied = set(workouts(before).values()), copied_off(before)
        self.check(27, fetched(before), f'the phone has the archived workouts: {len(copied)} of {len(held)} copied off')
        self.do(27, 'unplug the cable, start a workout on the watch, and half a minute later press Select and choose finish')
        self.ask(27, 'within a minute of finish, the cable still out, Wristbridge listed the workout?')
        self.do(27, 'plug the cable back in')
        after = self.workout_list()
        self.save('step27-workouts.txt', before + '\n--- after the workout ---\n' + after)
        new = set(workouts(after).values()) - held
        self.check(27, bool(new) and new <= copied_off(after), f'workout {", ".join(sorted(new)) or None} archived, and copied off')

    def step28(self):
        self.radio_on(28)
        if not self.phone_links(28):
            self.do(28, 'connect the phone in Wristbridge, if it is not, and leave it connected')
        ended, said = hang_ups(self.cmd('ble', 2)), []
        end = time.monotonic() + PHONE_HOLDS_S
        print(f'  reading `ble status` for {PHONE_HOLDS_S} s', flush=True)
        while time.monotonic() < end:
            said.append(self.cmd('ble status', 3, until=' pairing='))
            time.sleep(STATUS_EVERY_S)
        seen = [centrals for text in said for centrals, _ in links(text)]
        self.check(28, bool(seen) and all(seen), f'the phone linked in each of {len(seen)} readings over {PHONE_HOLDS_S} s')
        self.check(28, ended is not None and hang_ups(self.cmd('ble', 2)) == ended, 'no link ended meanwhile')
        workout = next(reversed(workouts(self.workout_list()).values()), None)
        folder = self.out / 'step28-synced'

        def fetch():
            """The one file the client has of `workout`, or None."""
            rc, out = self.tool('wrist-sync.py', '--out', folder, workout)
            said.append(out)
            files = list(folder.glob(f'*-{workout}-*.fit'))
            return files[0] if rc == 0 and len(files) == 1 else None

        first = fetch() if workout else None
        data = first.read_bytes() if first else b''
        self.check(28, fit_problem(data) is None, f'this computer fetched workout {workout} beside the phone, whole')
        if first:
            first.unlink()
            again = fetch()
            self.check(28, again is not None and again.read_bytes() == data, 'deleted here, it was fetched again, the same bytes')
        text = self.ble_state('phone=connected ', command='ble status')
        self.check(28, [centrals for centrals, _ in links(text)] == [1], 'this computer left, the phone still linked')
        counts = self.cmd('ble', 2)
        self.save('step28-sync.txt', '\n'.join([*said, text, counts]))
        for ok, what in clean_counts(counts):
            self.check(28, ok, what)
        self.radio_off(28)

    def summary(self):
        failed = [r for r in self.results if r[1] == 'FAIL']
        lines = [f'# Gate run: build {self.m["build_id"]}, image CRC {self.m["image_crc32"]}', '',
                 f'Version {self.m["version"]}, commit {self.m["source_commit"]}, round-trip fingerprint '
                 f'{self.m.get("round_trip_fingerprint")}; section D {"ran" if self.round_trip else "carried over"}.', '',
                 f'{len(self.results) - len(failed)} passed, {len(failed)} failed.', '',
                 '| Step | Result | Check |', '|---|---|---|']
        lines += [f'| {s} | {r} | {w} |' for s, r, w in self.results]
        lines += ['', 'Numbered installs to record:', '']
        lines += [f'- step {s}: {w}' for s, w in self.installs]
        if self.notes:
            lines += ['', 'To note:', '', *(f'- {note}' for note in self.notes)]
        self.save('summary.md', '\n'.join(lines) + '\n')
        return not failed


def steps(spec):
    chosen = set()
    for part in spec.split(','):
        lo, _, hi = part.partition('-')
        chosen.update(range(int(lo), int(hi or lo) + 1))
    return chosen


# What wrist-ble.py and wrist-sync.py import: the second's schema wants a protobuf as new as it is.
NEEDS = [('bleak', 'bleak', {20, 21, 22, 23, 28}), ('protobuf', 'wrist_sync_pb2', {28})]


def importable(module):
    try:
        importlib.import_module(module)
        return True
    except Exception:
        return False


def missing_ble(chosen):
    """Why this interpreter cannot run the chosen steps, or None."""
    for package, module, needed in NEEDS:
        if (ble := sorted(chosen & needed)) and not importable(module):
            return (f'{"steps" if len(ble) > 1 else "step"} {", ".join(map(str, ble))} {"need" if len(ble) > 1 else "needs"} {package}, which {sys.executable} lacks: '
                    f'{sys.executable} -m pip install -r tools/requirements-ble.txt, or leave them out of --steps')
    return None


def run_order(chosen):
    """The steps after 1 to 3 in the order they run: section B, the battery stretch, is the
    gate's one long wait, so it goes last (GATE.md)."""
    return sorted(chosen - {1, 2, 3}, key=lambda n: (n in (9, 10, 11), n))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('candidate', type=Path, help="the directory holding the candidate's zips and SHA256SUMS")
    ap.add_argument('--ota', type=Path, help='the stock .ota, for section D')
    ap.add_argument('--steps', default='4-28', help='which steps, as 4-8,11; 1 to 3 always run')
    ap.add_argument('--round-trip', action='store_true', help='run section D even when it carries over')
    ap.add_argument('--port')
    ap.add_argument('--out', type=Path)
    ap.add_argument('--no-phone', action='store_true', help='do the phone\'s part by hand, with one on adb too')
    a = ap.parse_args()
    chosen = steps(a.steps)
    if why := missing_ble(chosen):
        sys.exit(why)
    kept_awake()
    g = Gate(a)
    if not a.no_phone:
        g.phone = phone_on_adb()
    g.prepare(chosen)
    if not g.round_trip:
        chosen -= set(range(13, 19))
    try:
        for n in run_order(chosen):
            g.log(f'\n== step {n} == {time.strftime("%H:%M:%S")}')
            getattr(g, f'step{n}')()
    finally:
        g.phone_back()
    ok = g.summary()
    print(f'\n{"all checks passed" if ok else "some checks FAILED"}; see {g.out / "summary.md"}')
    sys.exit(0 if ok else 1)


if __name__ == '__main__':
    try:
        main()
    except KeyboardInterrupt:
        sys.exit('stopped')
