#!/usr/bin/env python3
"""Walk release/GATE.md against one candidate: the console and drive work done here, checks
read from the watch's output, and a prompt for every press, hold and unplug.

    tools/gate.py CANDIDATE_DIR [--ota stock.ota] [--steps 4-12] [--round-trip] [--port P]

CANDIDATE_DIR holds wrist-rs-VERSION.zip and SHA256SUMS, as CI's artifact unpacks. Run it
from a checkout at the candidate's commit. Every step's output goes under
target/gate-BUILD_ID-TIME/ (or --out), with summary.md at the end. Section D runs when the
candidate's round-trip fingerprint is not gate.json's, or with --round-trip.
The battery stretch, section B (steps 9 to 11), runs last, after sections C, D and E.
"""
import argparse
from datetime import datetime, timedelta
import hashlib
import importlib.util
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
from release_notes import stock_version as notes_stock  # noqa: E402
import wrist_port  # noqa: E402


def plan_pages(root=ROOT):
    """(first page, last page) bank 1 may hold, from wrist-flash's plan."""
    plan = (root / 'crates/wrist-flash/src/plan.rs').read_text()
    first = int(re.search(r'FIRST_KERNEL_PAGE: \w+ = (\d+)', plan)[1])
    pages = int(re.search(r'pub const MAX_PAGES: \w+ = (\d+)', plan)[1])
    return first, first + pages - 1


def page_cycle(features, root=ROOT):
    """The pages Down steps through from the face, by console name, as the image picks them
    (`PAGES` in standalone-boot's main.rs): wrist-logic's `Page::ALL` with `ble`, else `WITHOUT_BLUETOOTH`."""
    pages = (root / 'crates/wrist-logic/src/pages.rs').read_text().split('impl Page {', 1)[1]
    which = 'ALL' if 'ble' in features else 'WITHOUT_BLUETOOTH'
    listed = re.search(rf'pub const {which}: \[Self; \d+\] = \[([^\]]*)\];', pages)[1]
    return [name.lower() for name in re.findall(r'Self::(\w+)', listed)]


def record_page(root=ROOT):
    """The bank 1 page the installer keeps its outcome record in, from wrist-flash's layout."""
    layout = (root / 'crates/wrist-flash/src/layout.rs').read_text()
    return int(re.search(r'pub const RECORD_PAGE: \w+ = (\d+)', layout)[1])


def unlock_passed(root=ROOT):
    """What the installer's unlock self-test returns when both unlocks pass, from wrist-flash's commit."""
    commit = (root / 'crates/wrist-flash/src/commit.rs').read_text()
    return sum(1 << int(n) for n in re.findall(r'pub const UNLOCK_\w+: i32 = 1 << (\d+);', commit))


def mmio_bits(root=ROOT):
    """The bit constants in the image's mmio.rs, by name: `1 << 27`, `0b11 << 4` and the like."""
    text = (root / 'apps/standalone-boot/src/mmio.rs').read_text()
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
    bits = mmio_bits() if bits is None else bits
    want = lambda prefix: sum(v for k, v in bits.items() if k.startswith(prefix))
    has = lambda name, mask: (v := register(report, name)) is not None and v & mask == mask
    clear = lambda name, bit: (v := register(report, name)) is not None and not v & bits[f'{name}_{bit}']
    return [(has('PWR_CR2', want('PWR_CR2_')), 'PWR_CR2 holds mmio.rs\'s SRAM bits'),
            (has('PWR_CR4', want('PWR_CR4_')), 'PWR_CR4 holds mmio.rs\'s SRAM bits'),
            (has('ICACHE_CR', bits['ICACHE_CR_EN']), 'ICACHE_CR_EN set'),
            (clear('RCC_AHB1ENR', 'BKPSRAMEN'), 'RCC_AHB1ENR_BKPSRAMEN clear'),
            (clear('RCC_AHB2ENR1', 'SDMMC1EN'), 'RCC_AHB2ENR1_SDMMC1EN clear')]


def check_install_log(text, crc, size, pages=None):
    """(passed, what) for each thing INSTALL.md step 4 asks of install.log."""
    first, last = plan_pages() if pages is None else pages
    found = lambda pattern: re.search(pattern, text, re.M)
    plan = found(r'^first page : (\d+) \(bank 1\)\s*\npages\s*: (\d+)')
    checks = [
        (bool(found(rf'^image\s*: image\.bin, {size} bytes')), f'image.bin, {size} bytes'),
        (bool(found(rf'^crc32\s*: {crc}\b')), f'CRC {crc}'),
        (bool(found(r'^plan code\s*: 0\b')), 'plan code 0'),
        (bool(plan) and int(plan[1]) == first and int(plan[1]) + int(plan[2]) - 1 <= last,
         f'a plan within bank 1 pages {first} to {last}'),
        (bool(found(r'^staging\s*: bank 2 pages 128-195')), 'staging in bank 2 pages 128 to 195'),
        (bool(found(r'^past stock : bank 2 pages 24-45 and 47, 0 of 23 not blank')),
         'bank 2 pages 24 to 47 blank but the self-test\'s'),
        (bool(found(rf'^unlock test: {unlock_passed()}\b')), 'unlock and re-unlock'),
        (not found(r'refus|MISMATCH|FOREIGN DATA'), 'no refusal'),
        (bool(found(r'^dry run passed')), 'dry run passed'),
    ]
    return checks


def survey_checks(text):
    """Before step 13, `flash survey`'s two `unerased` lines: bank 2 pages 24-45 and 47 blank,
    as step 14's past-stock check needs. Not blank there is this watch's history, not the stock
    version: step 14 would refuse with `Stock N`."""
    lines = re.findall(r'^\[flash\] bank2 (24-45|47) unerased: (\d+) of \d+ not blank', text, re.M)
    return [(any(at == pages and int(n) == 0 for at, n in lines), f'flash survey: bank 2 {pages} unerased, 0 not blank')
            for pages in ('24-45', '47')]


def witness_checks(text, crc, page=None):
    """Step 17: the last install's outcome record, for this CRC."""
    page = record_page() if page is None else page
    return [(bool(re.search(r'OUTCOME 1: erase\+program\+verify all SUCCEEDED', text)), 'outcome 1 recorded'),
            (bool(re.search(rf'image crc\s*: {crc}\b', text)), f'outcome record for {crc}'),
            (bool(re.search(rf'witness page \(bank 1, {page}\): ours', text)), 'witness page ours')]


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
    return bool(re.search(rf'^\[alarm\] {at} on \(BKP4R 0x[0-9A-F]{{8}}\); rings in [23] min on the clock$', text, re.M))


def rtc_interrupts(text):
    """The bare `alarm`'s count of RTC interrupts this boot, or None."""
    m = re.search(r'^\[alarm\] alarm A .*; (\d+) RTC interrupts this boot$', text, re.M)
    return int(m[1]) if m else None


def alarm_rang(before, after, at):
    """Step 11: the alarm at `at` rang on battery, as (passed, what) for each check."""
    count = rtc_interrupts(before), rtc_interrupts(after)
    return [(bool(re.search(rf'^\[alarm\] {at} on, spent by its last ring ', after, re.M)), f'alarm {at} spent by its ring'),
            (None not in count and count[1] > count[0], f'RTC interrupts this boot {count[0]} before, {count[1]} after'),
            ('[crash] no retained failure' in after, 'no panic or fault retained after the ring')]


def charge(text):
    """The charge in percent from a `[pwr]` line, or None."""
    m = re.search(r'^\[pwr\] .*\bsoc ([\d.]+)%', text, re.M)
    return float(m[1]) if m else None


def press(button, then):
    """A real short press of `button` in the console's log, then `then`: an injected one
    says so, and does not count."""
    return rf'\[button\] short press {button}:[\s\S]*?{re.escape(then)}'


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


def writable(path):
    """Whether a file can be made and removed at the root of `path`."""
    probe = path / '.gate-probe'
    try:
        probe.write_bytes(b'')
        probe.unlink()
        return True
    except OSError:
        return False


def ota_problem(ota, stock):
    """Why `--ota` cannot serve section D, or None."""
    if ota is None:
        return 'section D runs: pass --ota with the stock .ota the release notes name'
    if not ota.is_file():
        return f'--ota {ota} not found'
    if f'_{stock}.ota' not in ota.name:
        return f'{ota.name} is not stock {stock}, which the release notes name'
    return None


# Step 13 and 17's two holds of Select: they do different things, and each says what it is for.
POWER_RESET = ('the power reset, which clears the clock and the zone (step 16 checks it): unplug the cable, '
               'hold Select about 16 s, until the screen blanks and the watch restarts by itself, then let go; '
               'wrist-rs starts, its face reading `set time`')
INTO_BOOTLOADER = ('into the bootloader, to put stock back: plug the cable in, then from wrist-rs\'s face hold '
                   'Select through the countdown from 7 s and the buzz and Restarting screen at about 10 s, until the '
                   'screen titled Bootloader '
                   'appears, and let go there '
                   '(held on to 16 s it resets the power instead)')


def volumes():
    user = os.environ.get('USER', '')
    for base in [Path('/Volumes'), Path('/run/media') / user, Path('/media') / user, Path('/media')]:
        if base.is_dir():
            yield from (p for p in base.iterdir() if p.is_dir())


# The watch's drives: the bootloader's, and stock's.
WATCH_LABELS = ('UNA BOOT', 'UNA WATCH')


def unmounted_parts(tree):
    """From `lsblk -J --tree -o PATH,LABEL,MOUNTPOINT,TYPE,TRAN`, the labelled partitions nothing has
    mounted, as (device, label, the watch's): the watch's when its label is one of WATCH_LABELS
    on a USB disk."""
    found = []
    for disk in tree.get('blockdevices', []):
        usb = disk.get('tran') == 'usb'
        for part in disk.get('children', []):
            label = part.get('label')
            if part.get('type') == 'part' and label and not part.get('mountpoint'):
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


class Gate:
    def __init__(self, a):
        self.a = a
        self.results = []
        self.installs = []
        self.before = ''
        self.drive14 = self.drive17 = None
        # Whether this run's step 13 reset the watch's power, which clears the zone.
        self.power_reset = False

    # -- records --
    def start(self, out):
        self.out = out
        out.mkdir(parents=True, exist_ok=False)
        self.logf = (out / 'gate.log').open('a')

    def log(self, text):
        print(text, flush=True)
        self.logf.write(text + '\n')
        self.logf.flush()

    def save(self, name, text):
        (self.out / name).write_text(text)
        self.log(f'  (saved {name})')

    def check(self, step, ok, what):
        self.results.append((step, 'PASS' if ok else 'FAIL', what))
        self.log(f'  [{"PASS" if ok else "FAIL"}] step {step}: {what}')
        return ok

    def ask(self, step, question):
        while True:
            answer = input(f'\n>>> step {step}: {question} [y/n] ').strip().lower()
            if answer in ('y', 'n'):
                return self.check(step, answer == 'y', question + ' (seen)')

    def do(self, step, action):
        input(f'\n>>> step {step}: {action}\n    Enter when done. ')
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

    # -- drives --
    def drive(self, step, want, what, timeout=180):
        """The mounted drive `want` picks, waited for until it takes a write; None asks to mount
        it by hand."""
        print(f'  waiting up to {timeout} s for {what} to be mounted', flush=True)
        start = time.time()
        hinted = set()
        while time.time() < start + timeout:
            for v in volumes():
                if want(v) and writable(v):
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
                        if subprocess.run(['udisksctl', 'mount', '-b', dev]).returncode == 0:
                            continue
                    print(f'  {dev} ({label}) is attached but not mounted: udisksctl mount -b {dev}', flush=True)
            if waited and waited % 30 == 0:
                print(f'  still waiting for {what}: {timeout - waited} s left', flush=True)
            time.sleep(1)
        given = input(f'\n>>> step {step}: no drive found; its mount path, or Enter to stop: ').strip()
        return Path(given) if given else None

    def eject(self, step, path):
        self.log(f'  syncing and ejecting {path}')
        subprocess.run(['sync'])
        if sys.platform == 'darwin':
            ok = subprocess.run(['diskutil', 'eject', str(path)]).returncode == 0
        else:
            dev = subprocess.run(['findmnt', '-no', 'SOURCE', str(path)], capture_output=True, text=True).stdout.strip()
            ok = bool(dev) and subprocess.run(['udisksctl', 'unmount', '-b', dev]).returncode == 0
            if ok:
                print(f'  powering off {dev}; udisksctl may wait here for your password', flush=True)
            ok = ok and subprocess.run(['udisksctl', 'power-off', '-b', dev]).returncode == 0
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
        # gate.json keeps the last round trip's stock version until this one passes.
        self.stock = notes_stock()
        if not self.stock:
            sys.exit('release/NOTES.md names no stock version')
        self.round_trip = (a.round_trip or fp != gate.get('round_trip_fingerprint')
                           or self.stock != gate.get('stock_version'))
        self.log(f'  round-trip fingerprint {fp}; gate.json has {gate.get("round_trip_fingerprint")} '
                 f'from {gate.get("round_trip_release")} on stock {gate.get("stock_version")}; '
                 f'the notes name stock {self.stock}: section D '
                 + ('runs' if self.round_trip else 'carries over'))
        # Step 2.
        if self.round_trip and chosen & set(range(13, 19)):
            if problem := ota_problem(a.ota, self.stock):
                sys.exit(problem)
            self.log(f'  {a.ota.name}: SHA-256 {hashlib.sha256(a.ota.read_bytes()).hexdigest()}')
            self.ask(2, f'is that the SHA-256 INSTALL.md says to check for stock {self.stock}?')
        pct = charge(self.cmd('', 12, until='soc ')) if wrist_port.find(a.port) else None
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
        # Step 3: gate-test from the same inputs as the candidate.
        here = firmware_build.build_id()
        if not self.check(3, here == manifest['build_id'], f'this checkout builds {manifest["build_id"]} (it builds {here})'):
            sys.exit('check out the candidate\'s commit first')
        app = ROOT / 'apps/standalone-boot'
        subprocess.run(['cargo', 'build', '--release', *firmware_build.feature_args('standalone-boot')], cwd=app, check=True,
                       env=dict(os.environ, WRIST_RELEASE_BUILD_ID='gate-test'))
        objcopy = next(filter(None, map(shutil.which, ['llvm-objcopy', 'arm-none-eabi-objcopy', 'rust-objcopy'])))
        self.gate_test = self.out / 'gate-test.bin'
        subprocess.run([objcopy, '-O', 'binary', str(app / 'target/thumbv8m.main-none-eabihf/release/standalone-boot'),
                        str(self.gate_test)], check=True)
        self.check(3, self.gate_test.stat().st_size > 0, 'gate-test.bin built')

    def update(self, step, image, *flags):
        rc, out = self.tool('wrist-update.py', image, *flags)
        self.save(f'step{step}-update-{int(time.time())}.txt', out)
        return rc == 0 and ('done: state boot' in out or '--no-reset' in flags and '[update] ok' in out)

    def app_crc(self):
        """The CRC-32 of the candidate's app.bin, which the image prints as `crc` in `version`."""
        return f'{zlib.crc32((self.pkg / "app.bin").read_bytes()):08X}'

    def version_is(self, step, build):
        text = self.booted()
        self.check(step, 'state boot' in text, 'state boot')
        ok = self.check(step, re.search(rf'build {re.escape(build)}(?: |$)', text, re.M) is not None, f'the build is {build}')
        return self.check(step, f'crc {self.app_crc()}' in text, f'the image is app.bin, CRC {self.app_crc()}') and ok

    def step4(self):
        self.refusals_and_update()
        self.pulled_cable()
        self.killed_tool()

    def refusals_and_update(self):
        before = self.cmd('power sleep', 3)
        if crash := re.search(r'^\[crash\] (?!no retained).*$', before, re.M):
            self.log(f'    before the gate, from the previous image: {crash[0]}; cleared')
            self.save('step4-crash-before.txt', before)
        self.cmd('power sleep clear-crash', 2)
        app, image = self.pkg / 'app.bin', self.pkg / 'first-install/Apps/ImageInstaller/image.bin'
        for flags, what in [((app, '--loader'), 'app.bin as a loader'), ((image,), 'image.bin as an application')]:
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
        face = 'the face: day and date, the time and the charge inside the ring, and the minute rolls over on time?'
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
            self.ask(step, 'is the face an hour ahead?' if word == 'forward' else 'is the face back to the right time?')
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
        self.cmd('page lag 10', 1)
        time.sleep(11)
        text = self.cmd('page', 3)
        self.save('step7-page.txt', text)
        late = re.search(r'executor late by at most ([\d.]+) ms', text)
        self.check(7, bool(late) and float(late[1]) <= 5, f'executor late by at most {late[1] if late else "?"} ms')
        text = self.cmd('page bus', 2)
        self.save('step7-bus.txt', text)
        self.check(7, 'keeps the data window' in text and bool(re.search(r'\[bus\] frames \d+, failed 0\b', text)),
                   'the bus keeps the data window, failed 0')
        text = self.cmd('haptic', 4, until='[haptic] probe:', then=0.5)
        self.save('step7-haptic-probe.txt', text)
        for ok, what in haptic_probe(text):
            self.check(7, ok, what)
        input('\n>>> step 7: wear the watch; Enter starts `haptic alarm`, stopped a few seconds later. ')
        text = self.cmd('haptic alarm', 4)
        text += '\n' + self.cmd('haptic stop', 3, until='[haptic] alarm ', then=0.5)
        self.save('step7-haptic-alarm.txt', text)
        rang = haptic_stopped(text)
        self.check(7, rang is not None, f'`haptic stop` ended the alarm after {rang} ms, PF2 low'
                   if rang is not None else '`haptic stop` ended the alarm, PF2 low')
        self.ask(7, 'buzzes on the wrist, about two a second, then they stopped?')

    def step8(self):
        import serial
        s = wrist_port.settle(serial.Serial(self.wait_port(30), 115200, timeout=0.2))
        buf, lock, stop = [], threading.Lock(), threading.Event()

        def reader():
            while not stop.is_set():
                try:
                    data = s.read(4096)
                except Exception:
                    return
                if data:
                    with lock:
                        buf.append(data.decode('utf-8', 'replace'))
        threading.Thread(target=reader, daemon=True).start()

        def text():
            with lock:
                return ''.join(buf)

        def expect(pattern, what, timeout=20, mark=None):
            mark = len(text()) if mark is None else mark
            input(f'\n>>> step 8: {what}\n    Enter, then do it. ')
            end = time.time() + timeout
            while time.time() < end:
                if re.search(pattern, text()[mark:]):
                    return self.check(8, True, what)
                time.sleep(0.2)
            return self.check(8, False, what)

        def short(button, then):
            return expect(press(button, then), f'a short press of {button}: {then}')

        short('Back', 'face lit for 3 s')
        short('Select', 'face lit for 3 s')
        # Inside Select's 3 s light, its timer would take the console's light off.
        time.sleep(3.5)
        s.write(b'page light on\r\n')
        time.sleep(0.5)
        short('Back', "the console's light off")
        short('Back', 'face lit for 3 s')
        # Each press restarts the pages' 10 s, so the moves go first, with no question between.
        # Down round to the face again, Up back two pages, then Back to the face.
        cycle = page_cycle(self.m.get('toolchain', {}).get('app_features', []))
        moves = ([('Down', page) for page in cycle[1:] + cycle[:1]]
                 + [('Up', page) for page in cycle[:0:-1][:2]] + [('Back', 'face')])
        for button, page in moves:
            short(button, f'[page] {page}')
        if 'sensor' in cycle:
            # The sport picker is off the cycle: Select opens it from the face, Back leaves it.
            for button, page in [('Select', 'sports'), ('Back', 'face')]:
                short(button, f'[page] {page}')
        cargo = (ROOT / 'apps/standalone-boot/Cargo.toml').read_text()
        version = re.search(r'(?m)^version\s*=\s*"([^"]*)"', cargo)[1]
        for button, page, seen in [('Down', 'battery', 'the charge, the voltage and input USB'),
                                   ('Up', 'about', f'wrist-rs, {version}, {self.m["build_id"].upper()} and CRC {self.app_crc()}')]:
            mark = len(text())
            short(button, f'[page] {page}')
            self.ask(8, f'the {page} page: {seen}?')
            expect(r'\[page\] face, timed out', f'leave the {page} page alone: the face comes back within 10 s', mark=mark)
        mark = len(text())
        input('\n>>> step 8: wear the watch; Enter rings the alarm (`alarm test`). ')
        wrist_port.write_command(s, 'alarm test')
        time.sleep(1)
        self.check(8, '[alarm] ringing' in text()[mark:], '`alarm test` rings')
        self.ask(8, 'the face lit and showing ALARM, and the motor buzzing?')
        expect(r'\[alarm\] dismissed by short press Down after \d+ s; face lit for 3 s, page unchanged'
               r'[\s\S]*?\[haptic\] alarm stopped after \d+ ms', 'a short press of Down: the ring and the motor stop')
        self.do(8, 'hold Back until the watch restarts, then let go')
        stop.set()
        s.close()
        self.save('step8-buttons.txt', text())
        self.booted()
        report = self.cmd('report', 6)
        flags = handoff_reset_flags(report)
        self.save('step8-report.txt', report)
        self.check(8, flags is not None and 'PIN' in flags and not {'IWDG', 'WWDG'} & set(flags),
                   f'reset flags at handoff {" ".join(flags) if flags is not None else "?"}: PIN, no IWDG or WWDG')
        self.ask(8, 'the face is back with the time still right?')

    def step9(self):
        self.before = self.cmd('power', 3)
        self.do(9, 'unplug the cable and leave the watch at least ten minutes (an hour or a night is better)')
        self.ask(9, 'the face kept time, and a short press lit it?')

    def step10(self):
        input('\n>>> step 10: plug the cable back in, then Enter at once. ')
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
        self.do(11, f'unplug and wear the watch; at {at} it buzzes and shows ALARM: press Down once, then plug back in')
        self.ask(11, f'at {at} the watch buzzed and showed ALARM, and the press stopped it?')
        after = self.cmd('alarm;power', 4)
        self.save('step11-alarm.txt', before + '\n' + answer + '\n--- after the ring ---\n' + after)
        for ok, what in alarm_rang(before, after, at):
            self.check(11, ok, what)
        self.cmd('alarm off', 3)

    def step12(self):
        ok = self.check(12, self.update(12, self.gate_test, '--no-reset'), 'gate-test written, not swapped in')
        self.installed(12, 'gate-test, then the revert', ok)
        self.do(12, 'unplug, then hold Back until the watch restarts into gate-test')
        self.ask(12, 'the face is back, and Up shows the about page with GATE-TEST?')
        for left in range(30, 0, -5):
            print(f'    {left} s', flush=True)
            time.sleep(5)
        self.do(12, 'hold Back until the watch restarts again (the loader puts the previous image back), then plug in')
        self.version_is(12, self.m['build_id'])

    def to_stock(self, step):
        """Into the bootloader, and the stock .ota through UNA BOOT."""
        self.do(step, INTO_BOOTLOADER)
        boot = self.drive(step, lambda v: v.name == 'UNA BOOT', 'UNA BOOT')
        if not boot:
            sys.exit('no UNA BOOT drive')
        _, error = retry(lambda: shutil.copy2(self.a.ota, boot / self.a.ota.name), 10)
        if error:
            sys.exit(f'step {step}: could not copy {self.a.ota.name} to {boot}: {error}')
        self.check(step, hashlib.sha256((boot / self.a.ota.name).read_bytes()).digest()
                   == hashlib.sha256(self.a.ota.read_bytes()).digest(), f'{self.a.ota.name} copied to UNA BOOT')
        self.eject(step, boot)
        self.do(step, 'unplug the cable and choose Continue')
        self.ask(step, f'stock started and reports {self.stock}?')

    def dry_run(self, step):
        self.do(step, 'connect the cable to stock')
        drive = self.drive(step, lambda v: v.name != 'UNA BOOT' and (v / 'Apps').is_dir(), "the watch's drive")
        if not drive:
            sys.exit('no stock drive')
        folder = drive / 'Apps/ImageInstaller'
        folder.mkdir(parents=True, exist_ok=True)
        shutil.copytree(folder, self.out / f'step{step}-backup-ImageInstaller', dirs_exist_ok=True)
        for p in folder.iterdir():
            if p.is_file() and (p.name in ('ARM_INSTALL', 'image.bin') or p.suffix in ('.uapp', '.log', '.prev')):
                p.unlink()
        for p in (self.pkg / 'first-install/Apps/ImageInstaller').iterdir():
            shutil.copy2(p, folder / p.name)
        self.log(f'  {folder}: ' + ', '.join(sorted(p.name for p in folder.iterdir())))
        self.eject(step, drive)
        self.do(step, 'unplug and restart the watch, then open the launcher on battery')
        crc = self.m['image_crc32']
        self.ask(step, 'the launcher lists Wrist-rs?')
        self.do(step, 'open Wrist-rs and wait for Checking to end')
        self.ask(step, f'the screen shows {crc} and "Dry run passed"?')
        self.do(step, 'press Back to leave, then plug the cable in')
        drive = self.drive(step, lambda v: (v / 'Apps/ImageInstaller/install.log').is_file(),
                           "the watch's drive, with install.log")
        log = (drive / 'Apps/ImageInstaller/install.log').read_text(errors='replace')
        self.save(f'step{step}-install.log', log)
        size = (self.pkg / 'first-install/Apps/ImageInstaller/image.bin').stat().st_size
        for ok, what in check_install_log(log, crc, size):
            self.check(step, ok, 'install.log: ' + what)
        return drive, log

    def install(self, step, drive):
        drive = drive or self.drive(step, lambda v: (v / 'Apps/ImageInstaller').is_dir(), "the watch's drive")
        self.eject(step, drive)
        crc = self.m['image_crc32']
        self.do(step, f'unplug, open Wrist-rs, and once it shows {crc}, hold Select until it reads Installing')
        shown = input(f'\n>>> step {step}: how many seconds did Installing stay on screen? ').strip()
        self.log(f'  step {step}: Installing on screen {shown} s')
        self.do(step, 'plug the cable back in once wrist-rs shows its face')
        self.installed(step, 'the candidate from stock, with Wrist-rs\'s hold', self.version_is(step, self.m['build_id']))

    def step13(self):
        text = self.cmd('flash survey', 60, until='workout log', then=0.5)
        self.save('step13-flash-survey.txt', text)
        if not all([self.check(13, ok, what) for ok, what in survey_checks(text)]):
            if input('\n>>> step 13: step 14 will refuse with `Stock N`; go to stock anyway? [y/n] ').strip().lower() != 'y':
                sys.exit('step 13: bank 2 pages 24-47 are not blank; stopped before going to stock')
        self.do(13, POWER_RESET)
        self.power_reset = self.ask(13, 'did the screen blank and the watch restart by itself (the power reset)?')
        self.to_stock(13)

    def step14(self):
        self.drive14, _ = self.dry_run(14)

    def step15(self):
        drive = self.drive14 or self.drive(15, lambda v: (v / 'Apps/ImageInstaller').is_dir(), "the watch's drive")
        self.eject(15, drive)
        crc = self.m['image_crc32']
        self.do(15, f'unplug, and open Wrist-rs until it shows {crc}')
        for what in ['click Select once',
                     'hold Select for about two seconds and let go',
                     'hold Select, and press Back during the countdown',
                     # The launcher opens an app on release, so the press starts once it is open.
                     'press Back to leave; open Wrist-rs again, press Select while it reads Checking, '
                     'and keep holding until the ready screen appears']:
            self.do(15, what)
            self.ask(15, f'it did not install: the screen is back to {crc} and "Hold Select to install"?')
        note = input('\n>>> step 15: anything else a 3 s hold of Select brought up (Enter for nothing)? ').strip()
        self.log(f'  step 15: other things a 3 s hold brings up: {note or "nothing"}')
        self.do(15, 'press Back to leave, and plug the cable in')
        self.drive14 = self.drive(15, lambda v: v.name != 'UNA BOOT' and (v / 'Apps/ImageInstaller').is_dir(),
                                 "the watch's drive")
        self.check(15, bool(self.drive14), 'still stock: its drive is back')

    def step16(self):
        self.install(16, self.drive14)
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
        self.drive17, log = self.dry_run(17)
        for ok, what in witness_checks(log, self.m['image_crc32']):
            self.check(17, ok, 'install.log: ' + what)
        staging = re.search(r'^staging.*$', log, re.M)
        self.log('  staging as the recovery left it: ' + (staging[0] if staging else '?'))

    def step18(self):
        self.install(18, self.drive17)

    def ble(self, *args, timeout=180):
        return self.tool('wrist-ble.py', *args, timeout=timeout)

    def ble_state(self, want, timeout=20):
        """`ble`'s line, once it reads `want` or `timeout` s have passed."""
        end = time.time() + timeout
        while want not in (text := self.cmd('ble', 2)) and time.time() < end:
            time.sleep(2)
        return text

    def radio_on(self, step):
        """Check the radio is on, asking for it first if it is off, as running this step alone leaves it."""
        text = self.cmd('ble', 2)
        if '[ble] off' in text:
            self.do(step, 'the radio is off: from the face, press Down to the Bluetooth page, then Select')
            text = self.ble_state('advertising as UNA')
        return self.check(step, bool(re.search(r'^\[ble\] (advertising|connected)', text, re.M)), 'the radio is on')

    def step19(self):
        self.check(19, '[ble] off (chip in reset)' in self.cmd('ble', 2), 'the radio is off, as it was left')
        self.do(19, 'from the face, press Down to the Bluetooth page, then Select')
        # A bonded computer nearby, such as this one, may connect at once.
        self.ask(19, 'the page reads discoverable, or connecting or secure link if a bonded computer connected?')
        self.check(19, '[ble] advertising as UNA' in self.ble_state('advertising as UNA'), 'advertising as UNA')
        self.cmd('reset', 2)
        self.booted()
        self.check(19, '[ble] advertising as UNA' in self.ble_state('advertising as UNA'), 'still advertising after a restart')

    def step20(self):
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
        rc, out = self.ble('--update', self.pkg / 'app.bin', timeout=300)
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
        self.do(22, 'on the Bluetooth page, press Select')
        self.ask(22, 'the page reads off?')
        self.check(22, '[ble] off (chip in reset)' in self.ble_state('off (chip in reset)'), 'the radio is off')
        rc, out = self.ble('ping', timeout=60)
        self.check(22, rc != 0 and 'not found' in out, 'ping over the air: not found')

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
        self.save('summary.md', '\n'.join(lines) + '\n')
        return not failed


def steps(spec):
    chosen = set()
    for part in spec.split(','):
        lo, _, hi = part.partition('-')
        chosen.update(range(int(lo), int(hi or lo) + 1))
    return chosen


BLE_STEPS = {20, 21, 22}


def missing_ble(chosen):
    """Why this interpreter cannot run the chosen steps, or None."""
    if (ble := sorted(chosen & BLE_STEPS)) and importlib.util.find_spec('bleak') is None:
        return (f'{"steps" if len(ble) > 1 else "step"} {", ".join(map(str, ble))} {"need" if len(ble) > 1 else "needs"} bleak, which {sys.executable} lacks: '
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
    ap.add_argument('--steps', default='4-22', help='which steps, as 4-8,11; 1 to 3 always run')
    ap.add_argument('--round-trip', action='store_true', help='run section D even when it carries over')
    ap.add_argument('--port')
    ap.add_argument('--out', type=Path)
    a = ap.parse_args()
    chosen = steps(a.steps)
    if why := missing_ble(chosen):
        sys.exit(why)
    g = Gate(a)
    g.prepare(chosen)
    if not g.round_trip:
        chosen -= set(range(13, 19))
    for n in run_order(chosen):
        g.log(f'\n== step {n} ==')
        getattr(g, f'step{n}')()
    ok = g.summary()
    print(f'\n{"all checks passed" if ok else "some checks FAILED"}; see {g.out / "summary.md"}')
    sys.exit(0 if ok else 1)


if __name__ == '__main__':
    try:
        main()
    except KeyboardInterrupt:
        sys.exit('stopped')
