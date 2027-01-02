#!/usr/bin/env python3
"""The Bluetooth regression scenarios, run unattended against the watch on USB and over the air.

    tools/ble-suite.py --image app.bin                     every scenario, against the running image
    tools/ble-suite.py --install new.bin --restore old.bin    install new.bin first, put old.bin back after
    tools/ble-suite.py --scenarios console,reconnect --soak-minutes 5
    tools/ble-suite.py --restart-radio --profile battery --scenarios soak    a soak the replay can read
    tools/ble-suite.py --air --scenarios console,soak --gap 120    off the cable, over the air alone
    tools/ble-suite.py --scenarios scan --strap hci0       the watch's scan hears a strap that hr-sim.py simulates

The watch needs its radio on (`ble on`), bonded to this computer
(`wrist-ble.py --pair`), and its USB console free. The suite holds that console for the whole
run and judges every scenario from its lines and the answers over the air; a scenario during which the
watch raised an alarm (`[ble] alarm:`) fails. Each run writes
suite.log, console.log and result.json under target/ble-suite/ (or --out), and exits non-zero
if any check fails. It never runs `ble forget`. console.log's times are seconds since the run
started; with --restart-radio it holds the chip's bring-up, so `cargo run -p wrist-ble-sim --bin
replay -- console.log` replays a `ble-trace` image's run.

--image is the running image's app.bin, which the update scenario sends again. With --install,
--restore must be the running image's app.bin, and the update scenario sends --image (which must
then be the installed build) or, without it, the installed image. SIGTERM ends a run as Ctrl-C does:
result.json is written, the interrupted scenario in it with its checks so far, and --restore put back.

A strap (`--strap`) is `hr-sim.py` on a BlueZ adapter, or `bumble:TRANSPORT` for `hr-sim-bumble.py` with
`--strap-flags`; the suite starts it for a scenario that needs one and stops it after, its lines in strap.log. BlueZ
refuses a second link between the same two devices, so a scenario with both a strap and a phone needs them on two
adapters (`--phone-adapter`). The strap scenarios choose it with `hr` and judge it from the `[ble] status` line;
those that need it to misbehave give hr-sim-bumble.py their own flags:

    tools/ble-suite.py --scenarios strap_live,strap_hang_up --strap bumble:usb:0B05:1BF6 --phone-adapter hci0
    tools/ble-suite.py --air --scenarios strap_soak --strap bumble:usb:0B05:1BF6 --phone-adapter hci0    on battery

With --btmon, result.json counts what the capture shows of the links with the watch, per adapter: hang-ups by
reason, failed connection updates and encryption changes, and the L2CAP parameter requests and their answers. These
are reported, not judged.

--air needs no cable, so the watch sleeps as it does on battery: commands go over a link, and the
watch's own lines come from its log (`log since`), read whenever a link attaches. A hang-up's
reason is read on the next link, a last one closing each scenario. The soak runs no latency probe
then, and every soak records the fuel gauge's figures and, from `power`, the stretch on battery.

A reconnect is given longer from connected to encrypted on battery timing, as `ble` gives it at the scenario's start;
--encrypt-limit sets another.
"""
import argparse
import asyncio
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import shlex
import signal
import statistics
import subprocess
import sys
import threading
import time
import traceback
from typing import NamedTuple
import zlib

try:
    from termios import error as TermiosError
except ImportError:
    TermiosError = OSError

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))

import serial  # noqa: E402

import btsnoop  # noqa: E402
import wrist_port  # noqa: E402
import wrist_pwr  # noqa: E402


def load(tool):
    spec = importlib.util.spec_from_file_location(tool.replace('-', '_'), ROOT / 'tools' / f'{tool}.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


wrist_ble = load('wrist-ble')
wrist_update = load('wrist-update')

# The phone's, run by default; `scan` and the strap's need a strap (`--strap`), and all but `strap_live`,
# `strap_power_flip`, `strap_beside_phone` and `strap_soak` one that misbehaves (`bumble:`).
PHONE_SCENARIOS = ['console', 'reconnect', 'lateness', 'soak', 'update']
STRAP_SCENARIOS = ['strap_live', 'strap_hang_up', 'strap_vanish', 'strap_late_service', 'strap_refused_updates', 'strap_power_flip',
                   'strap_beside_phone']
SCENARIOS = PHONE_SCENARIOS + ['scan'] + STRAP_SCENARIOS + ['strap_soak']
FORBIDDEN = re.compile(r'^\s*ble\s+forget\b')
OTHER_TOOLS = re.compile(r'(wrist-(ble|cmd|update|time|frame|crash|session)|ble-(suite|probe-host)|hr-sim(-bumble)?|gate)\.py')
PYTHON = re.compile(r'(python|pypy)[\d.]*[dt]?', re.I)
LATENESS = re.compile(r'executor late by at most ([0-9.]+) ms at \d+ ms, over 5 ms (\d+) times')
PROBED = re.compile(r'latency probe ran (\d+) s since the last')
BUILD_CHAR = rb'[0-9A-Za-z._-]'
STATUS = r'\[ble\] .*, timing '
HANG_UP = re.compile(r'\[ble\] disconnected, reason (\w+)')
COUNTS = r'\[ble\] counts: '
# The counts that a soak's ordinary work leaves alone; its own hang-ups count as early (the
# watch's `tally::EARLY_END`) when it holds each link not much longer than this.
STILL_COUNTS = ('failures', 'pairings failed', 'hung up within', 'chip restarts', 'alarms', 'phone links found gone')
EARLY_END_S = 12
CONNECTED = re.compile(r'\[ble\] connected\s*$')
ALARM = re.compile(r'\[ble\] alarm: ')
# wrist-ble's `REACHABLE_ALARM`, the soonest an alarm comes after its cause, and a margin for the watch's next step.
LATE_ALARM_S = 10
LATE_ALARM_MARGIN_S = 3


def stamp(t=None):
    t = time.time() if t is None else t
    return time.strftime('%H:%M:%S', time.localtime(t)) + f'.{int(t * 1000) % 1000:03d}'


# When the run started; console.log's times are seconds since, the form the replay reads.
START = time.time()


def seconds(t):
    return f'{t - START:9.3f}'


class Tee:
    """stdout, and the run's log with a time on every line."""

    def __init__(self, out, path):
        self.out, self.log, self.fresh = out, open(path, 'a'), True

    def write(self, text):
        self.out.write(text)
        for part in text.splitlines(keepends=True):
            if self.fresh:
                self.log.write(stamp() + ' ')
            self.log.write(part)
            self.fresh = part.endswith('\n')
        self.log.flush()

    def flush(self):
        self.out.flush()


# -- hosts --

def tool_of(args):
    """Whether a command line runs one of the tools that use the watch: its executable, or the script its Python
    runs, never a word elsewhere in it (an editor's file, a `grep`, a waiting shell's command)."""
    words = args.split()
    if not words:
        return False
    exe = os.path.basename(words[0])
    if exe in ('picocom', 'minicom'):
        return True
    if exe.lower() in ('screen', 'tio', 'cu'):
        return any(w.startswith('/dev/') for w in words[1:])
    if PYTHON.fullmatch(exe):
        rest = iter(words[1:])
        for w in rest:
            if w in ('-c', '-m'):
                return False
            if w in ('-W', '-X'):
                next(rest, None)
            elif not w.startswith('-'):
                return bool(OTHER_TOOLS.fullmatch(os.path.basename(w)))
        return False
    return bool(OTHER_TOOLS.fullmatch(exe))


class Host:
    name = platform.system()

    def ps(self):
        out = subprocess.run(['ps', '-eo', 'pid=,args='], capture_output=True, text=True).stdout
        return [line.strip() for line in out.splitlines()]

    def other_tools(self):
        """Other tools on the watch, leaving out this run's ancestors and a shell's forks of them
        (`... | while read`), which carry their parent's args."""
        out = subprocess.run(['ps', '-eo', 'pid=,ppid='], capture_output=True, text=True).stdout
        parent = dict(tuple(map(int, line.split())) for line in out.splitlines())
        args = {int(p.split(None, 1)[0]): p.split(None, 1)[1:] for p in self.ps()}
        mine, pid = set(), os.getpid()
        while pid and pid not in mine:
            mine.add(pid)
            pid = parent.get(pid, 0)

        def ours(pid):
            up = parent.get(pid)
            return pid in mine or (up in mine and args.get(pid) == args.get(up))
        return [p for p in self.ps() if tool_of(p.split(None, 1)[1] if ' ' in p else '') and not ours(int(p.split()[0]))]

    def holders(self, port):
        twin = re.sub(r'/(cu|tty)\.', lambda m: '/tty.' if m[1] == 'cu' else '/cu.', port, count=1)
        nodes = [port] + ([twin] if twin != port and os.path.exists(twin) else [])
        out = subprocess.run(['lsof', '-t'] + nodes, capture_output=True, text=True).stdout
        return [p for p in self.ps() if p.split()[0] in out.split()]

    def capture(self, path):
        return None


class Linux(Host):
    def holders(self, port):
        target = os.path.realpath(port)
        found, unseen = [], []
        for pid in filter(str.isdigit, os.listdir('/proc')):
            try:
                fds = os.listdir(f'/proc/{pid}/fd')
            except PermissionError:
                unseen.append(pid)
                continue
            except OSError:
                continue
            for fd in fds:
                try:
                    if os.readlink(f'/proc/{pid}/fd/{fd}') == target:
                        found.append(pid)
                        break
                except OSError:
                    pass
        if unseen:
            asked = self.fuser(port)
            if asked is None:
                print(f'  pre-flight: can\'t see {len(unseen)} processes of other users (no `sudo -n fuser`); '
                      f'if one has {port} open, stop it', flush=True)
            found += asked or []
        return [p for p in self.ps() if p.split()[0] in found]

    def fuser(self, port):
        """The pids holding `port`, by `sudo -n fuser`, or None unless sudo's list allows it (a refusal and nobody found
        can both be rc 1, silent)."""
        try:
            if subprocess.run(['sudo', '-n', '-l', 'fuser', port], capture_output=True, timeout=10).returncode:
                return None
            p = subprocess.run(['sudo', '-n', 'fuser', port], capture_output=True, text=True, timeout=10)
        except (OSError, subprocess.TimeoutExpired):
            return None
        if p.stderr.startswith('sudo:'):
            return None
        return re.findall(r'\d+', p.stdout)

    def capture(self, path):
        sudo = [] if os.geteuid() == 0 else ['sudo', '-n']
        try:
            p = subprocess.Popen(sudo + ['btmon', '-w', str(path)], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        except OSError as e:
            print(f'-- btmon capture failed: {e}', flush=True)
            return None
        try:
            p.wait(timeout=1)
        except subprocess.TimeoutExpired:
            return p
        why = p.stderr.read().strip().splitlines()
        print(f'-- btmon capture failed (exit {p.returncode}{": " + why[-1] if why else ""}); '
              '--btmon needs btmon and `sudo -n btmon`', flush=True)
        return None


def host():
    return Linux() if sys.platform.startswith('linux') else Host()


# -- the watch's USB console, held open for the whole run --

class Usb:
    def __init__(self, explicit, path):
        self.explicit = explicit
        self.log = open(path, 'a')
        self.lines = []
        self.s = None
        self.lock = threading.Lock()
        self.stopping = threading.Event()
        self.thread = threading.Thread(target=self._read, daemon=True)
        self.thread.start()

    def _note(self, text, t=None):
        t = time.time() if t is None else t
        self.lines.append((t, text))
        self.log.write(f'{seconds(t)} {text}\n')
        self.log.flush()

    def _read(self):
        try:
            self._reading()
        finally:
            if self.s:
                self.s.close()
                self.s = None

    def _reading(self):
        buf = b''
        while not self.stopping.is_set():
            if self.s is None:
                name = wrist_port.find(self.explicit)
                try:
                    self.s = wrist_port.settle(serial.Serial(name, 115200, timeout=0.05)) if name else None
                except (serial.SerialException, OSError, TermiosError):
                    self.s = None
                if self.s is None:
                    time.sleep(0.5)
                    continue
                self._note(f'## console open {name}')
                buf = b''
            try:
                chunk = self.s.read(4096)
            except (serial.SerialException, OSError, TermiosError) as e:
                self._note(f'## console closed: {e}')
                self.s.close()
                self.s = None
                continue
            buf += chunk
            while b'\n' in buf:
                line, buf = buf.split(b'\n', 1)
                self._note(line.decode('utf-8', 'replace').rstrip('\r'))

    def close(self):
        """Stop reading; the reader closes the port itself, even mid-open."""
        self.stopping.set()
        self.thread.join(10)
        if self.thread.is_alive():
            print('-- the console reader is still busy; it closes the port when it returns', flush=True)

    def mark(self):
        return len(self.lines)

    def since(self, mark):
        return self.lines[mark:]

    async def boot_log(self):
        """The log from the start of the boot running now, or None."""
        mark = self.mark()
        self.send('log since 0')
        if (await self.wait(LOG_NEXT.pattern, mark, 60))[1] is None:
            return None
        return read_log([l for _, l in self.since(mark)])

    def send(self, text):
        if FORBIDDEN.match(text):
            raise RuntimeError('the suite never runs `ble forget`')
        end = time.time() + 15
        while self.s is None and time.time() < end:
            time.sleep(0.1)
        if self.s is None:
            raise RuntimeError('the watch\'s USB console is gone')
        with self.lock:
            self._note(f'>> usb {text}')
            wrist_port.write_command(self.s, text)

    async def wait(self, pattern, mark, timeout):
        """(time, line) of the first line after `mark` matching `pattern`, or (None, None)."""
        pattern = re.compile(pattern)
        end = time.time() + timeout
        while True:
            for t, line in self.lines[mark:]:
                if pattern.search(line):
                    return t, line
            if time.time() >= end:
                return None, None
            await asyncio.sleep(0.05)

    async def ask(self, text, pattern, timeout=3):
        mark = self.mark()
        self.send(text)
        return (await self.wait(pattern, mark, timeout))[1]


# -- the watch with no cable --

LOG_SINCE = re.compile(r'^\[log\] since (\d+)')
LOG_NEXT = re.compile(r'^\[log\] next (\d+) at (\d+\.\d{3})(?:, (\d+) bytes lost)?(?:, (\d+) lines dropped on the way)?')
LOG_LINE = re.compile(r'^(\d+\.\d{3}) (.*)$')
# `LOST` in crates/wrist-bluenrg2/src/wake.rs.
OUTPUT_LOST = '[ble] console: output lost here'
# Times in all that a `log since` answer is asked for while lines of it are dropped on the way.
LOG_READS = 3


class LogAnswer(NamedTuple):
    """A whole `log since` answer: its lines as (uptime s, text) and as said, stamps and all, the next position,
    the uptime at its end, bytes lost, lines of it dropped on the way, whether the watch said it restarted."""
    lines: list
    said: list
    next: int
    now: float
    lost: int
    dropped: int
    restarted: bool


def read_log(lines, since=None):
    """The last whole `log since` answer in `lines`, from position `since` if given, or None before its end."""
    start = next((i for i in range(len(lines) - 1, -1, -1)
                  if (m := LOG_SINCE.match(lines[i])) and since in (None, int(m[1]))), None)
    if start is None:
        return None
    for j in range(start + 1, len(lines)):
        if m := LOG_NEXT.match(lines[j]):
            # Live lines from other tasks can land between the kept ones; they come again next read.
            said = [line for line in lines[start + 1:j] if LOG_LINE.match(line)]
            kept = [(float(k[1]), k[2]) for k in map(LOG_LINE.match, said)]
            restarted, next_, lost, dropped = 'restarted' in lines[start], int(m[1]), int(m[3] or 0), int(m[4] or 0)
            # The output lost may be live lines alone, and then the answer still has every byte.
            asked = 0 if restarted else int(LOG_SINCE.match(lines[start])[1])
            if asked + lost + sum(len(line.encode()) + 1 for line in said) < next_:
                dropped = max(dropped, lines[start:j].count(OUTPUT_LOST))
            return LogAnswer(kept, said, next_, float(m[2]), lost, dropped, restarted)
    return None


class Air:
    """The watch's console with no cable: its lines from `log since` on each link, its commands over
    the link in hand or a new one, each line's uptime moved onto this computer's clock."""

    def __init__(self, phone, path):
        self.phone, self.link = phone, None
        # `tail`: the last line read, as said, while it is the last the log kept before `at`.
        self.lines, self.at, self.tail, self.offset, self.uptime = [], 0, None, None, 0
        self.restarts, self.lost, self.dropped = 0, 0, 0
        self.log = open(path, 'a')

    def _note(self, text, t=None):
        t = time.time() if t is None else t
        self.log.write(f'{seconds(t)} {text}\n')
        self.log.flush()

    def mark(self):
        return time.time()

    def since(self, mark):
        return [(t, l) for t, l in self.lines if t >= mark]

    def _up(self):
        return self.link is not None and getattr(self.link.client, 'is_connected', False)

    async def attach(self):
        """The link in hand, or a new one with the log read; None if none could be made."""
        if not self._up():
            self.link = await self.phone.connect()
            if self.link:
                await self.sync()
        return self.link

    async def detach(self):
        link, self.link = self.link, None
        if link:
            await link.close()

    async def connect(self):
        """A link of its own, for a scenario's session."""
        await self.detach()
        return await self.attach()

    async def settle(self):
        """Read what the watch said since the last link, its hang-up among it."""
        await self.attach()
        await self.detach()

    async def read(self, since, timeout=60):
        """The log's answer from position `since` over the link in hand, or None; asked for again
        while it has a hole, which the last of `LOG_READS` may still have."""
        dropped = 0
        for _ in range(LOG_READS):
            if not (got := await self._read(since, timeout)):
                break
            dropped = max(dropped, got.dropped)
            if not got.dropped:
                break
        self.dropped += dropped
        return got

    async def _read(self, since, timeout):
        if not self._up():
            return None
        con = self.link.con
        start = len(con.lines)
        try:
            await wrist_ble.send(self.link.client, f'log since {since}')
        except Exception as e:
            print(f'-- log: {e!r}', flush=True)
            return None
        end = time.time() + timeout
        # The watch can answer one read twice, the second time during the next.
        while not (got := read_log(con.lines[start:], since)):
            if time.time() >= end:
                print('-- log: no end to the answer', flush=True)
                return None
            await asyncio.sleep(0.05)
        return got

    async def boot_log(self):
        """The log from the start of the boot running now, or None."""
        return await self.read(0) if await self.attach() else None

    async def sync(self, timeout=60):
        # From the start of the last line read: the same boot says it again, stamp and all, then fills `at` to the end.
        since = self.at - len(self.tail.encode()) - 1 if self.tail else self.at
        got = await self.read(since, timeout)
        # After a hole the next read asks for the same lines.
        if not got or got.dropped:
            return False
        lines, said, restarted = got.lines, got.said, got.restarted
        if not restarted:
            again = said[:1] == [self.tail]
            whole = again and self.at + sum(len(line.encode()) + 1 for line in said[1:]) == got.next
            if again:
                lines, said = lines[1:], said[1:]
            # Bytes lost can take the last line read; the uptime still never goes back.
            if (self.tail and not whole and not got.lost) or got.now < self.uptime:
                self.restarts += 1
                print('-- log: the watch restarted', flush=True)
                self.at, self.tail, self.offset, self.uptime = 0, None, None, 0
                return await self.sync(timeout)
        same = self.tail if got.next == self.at and not restarted else None
        self.tail = said[-1] if said else same
        # Lost bytes before `at` were read last time.
        lost = got.lost if restarted else max(0, got.lost - (self.at - since))
        self.at, self.uptime = got.next, got.now
        offset = time.time() - got.now
        # What the first read finds gone was never this run's.
        if self.offset is not None:
            self.lost += lost
        if restarted:
            self.restarts += 1
            print('-- log: the watch restarted', flush=True)
        # The smallest is the answer that waited least on the way.
        self.offset = offset if restarted or self.offset is None else min(self.offset, offset)
        for s, text in lines:
            self.lines.append((s + self.offset, text))
            self._note(text, s + self.offset)
        return True

    async def ask(self, text, pattern, timeout=3):
        if FORBIDDEN.match(text):
            raise RuntimeError('the suite never runs `ble forget`')
        if not await self.attach():
            return None
        # An answer an earlier read missed would be taken for this one's.
        caught_up = await self.sync()
        mark = len(self.lines)
        self._note(f'>> air {text}')
        try:
            await wrist_ble.send(self.link.client, text)
        except Exception as e:
            print(f'-- `{text}`: {e!r}', flush=True)
            return None
        if not caught_up:
            return None
        pattern = re.compile(pattern)
        end = time.time() + max(timeout, 15)
        while True:
            if not await self.sync():
                return None
            for _, line in self.lines[mark:]:
                if pattern.search(line):
                    return line
            if time.time() >= end:
                return None
            await asyncio.sleep(0.5)

    async def wait(self, pattern, mark, timeout):
        pattern = re.compile(pattern)
        end = time.time() + timeout
        while True:
            for t, line in self.since(mark):
                if pattern.search(line):
                    return t, line
            if not self._up() or time.time() >= end or not await self.sync():
                return None, None
            await asyncio.sleep(0.5)

    def hang_up(self, mark):
        """The reason the watch gave for hanging up the first link from `mark`, before the next."""
        lines = [l for _, l in self.since(mark)]
        up = [i for i, l in enumerate(lines) if CONNECTED.search(l)] + [len(lines)]
        found = next((m for l in lines[up[0]:up[1]] if (m := HANG_UP.search(l))), None) if len(up) > 1 else None
        return found[1] if found else None


class AirPhone:
    """The phone, for a run over the air alone: each session's link is the console's too."""

    def __init__(self, air, phone):
        self.air, self.phone = air, phone

    async def connect(self):
        return await self.air.connect()

    async def update(self, image):
        await self.air.detach()
        return await self.phone.update(image)


# -- the phone --

class Link:
    def __init__(self, client, con):
        self.client, self.con = client, con

    async def command(self, text, pattern, timeout=3):
        if FORBIDDEN.match(text):
            raise RuntimeError('the suite never runs `ble forget`')
        start = len(self.con.lines)
        await wrist_ble.send(self.client, text)
        pattern = re.compile(pattern)
        end = time.time() + timeout
        while time.time() < end:
            for line in self.con.lines[start:]:
                if pattern.search(line):
                    return line
            await asyncio.sleep(0.05)
        return None

    async def close(self):
        try:
            await self.client.disconnect()
        except Exception as e:
            print(f'-- hang-up: {e!r}', flush=True)


def quiet(text):
    """Heartbeats, and the log's lines, which console.log keeps."""
    return text.startswith(('[hb]', '[log] ')) or bool(LOG_LINE.match(text))


class BleakPhone:
    """This computer's own adapter as a bonded phone: BlueZ on Linux (`adapter`, or the default), CoreBluetooth
    on macOS."""

    def __init__(self, name, adapter=None):
        self.name, self.adapter = name, adapter
        self.device = None

    async def connect(self):
        if self.device is None:
            try:
                self.device = await wrist_ble.find(self.name, adapter=self.adapter)
            except Exception as e:  # the adapter itself gone (its Bluetooth off): a failed cycle, not the run's end
                print(f'-- find: {e!r}', flush=True)
            if self.device is None:
                return None
        con = wrist_ble.Console(echo=lambda text: None if quiet(text) else print(f'   air: {text}', flush=True))
        client = wrist_ble.BleakClient(self.device, timeout=20, **wrist_ble.on(self.adapter))
        try:
            await client.connect()
            if await wrist_ble.attach(client, con):
                return Link(client, con)
        except Exception as e:
            print(f'-- connect: {e!r}', flush=True)
        self.device = None
        try:
            await client.disconnect()
        except Exception:
            pass
        return None

    async def update(self, image):
        return await wrist_ble.run(self.name, update=str(image), adapter=self.adapter)


# -- the strap --

STRAP_LINE = re.compile(r'^-- (?:\d\d:\d\d:\d\d )?(.*)$')
# hr-sim-bumble.py's default `--address`.
BUMBLE_ADDRESS = 'C2:48:52:53:49:4D'
STOPPED = re.compile(r'stopped after (\d+) notifications')


class Strap:
    """A heart-rate strap the suite runs and stops, `hr-sim.py` on a BlueZ adapter (`hci0`) or `hr-sim-bumble.py` on
    a Bumble transport (`bumble:usb:0`), its lines logged to `log`."""

    def __init__(self, spec, flags=(), log=None):
        self.spec, self.flags, self.log = spec, list(flags), log
        self.lines, self.p, self.reader = [], None, None

    @property
    def bumble(self):
        return self.spec.startswith('bumble:')

    def address(self):
        """The strap's address as `hr` takes it, or None: hr-sim-bumble.py's static random one, hr-sim.py's adapter's
        public one."""
        if self.bumble:
            flags = self.flags
            given = flags[flags.index('--address') + 1] if '--address' in flags[:-1] else BUMBLE_ADDRESS
            return f'{given.upper()} (random)'
        p = subprocess.run(['busctl', '--system', 'get-property', 'org.bluez', f'/org/bluez/{self.spec}', 'org.bluez.Adapter1', 'Address'],
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        m = re.search(r'"([0-9A-Fa-f:]{17})"', p.stdout)
        if not m:
            return None
        # As the watch prints a public address that could be static random.
        return m[1].upper() + (' (public)' if int(m[1][:2], 16) >= 0xC0 else '')

    def argv(self):
        if self.spec.startswith('bumble:'):
            return [sys.executable, str(ROOT / 'tools/hr-sim-bumble.py'), self.spec.partition(':')[2]] + self.flags
        return [sys.executable, str(ROOT / 'tools/hr-sim.py'), '--adapter', self.spec] + self.flags

    def _read(self):
        out = open(self.log, 'a') if self.log else None
        for line in self.p.stdout:
            line = line.rstrip('\n')
            self.lines.append((time.time(), line))
            if out:
                out.write(f'{seconds(time.time())} {line}\n')
                out.flush()
        if out:
            out.close()

    def said(self, pattern):
        """(time, what) of each of its lines matching `pattern`, its own clock time left out."""
        found = [(t, m[1]) for t, l in self.lines if (m := STRAP_LINE.match(l))]
        return [(t, w) for t, w in found if re.search(pattern, w)]

    async def start(self, timeout=15):
        """Whether it advertises within `timeout`; if not, it is stopped."""
        # A shell's background job ignores SIGINT and its children inherit that, but not a handler: they get the default.
        ignored = signal.getsignal(signal.SIGINT) == signal.SIG_IGN
        if ignored:
            signal.signal(signal.SIGINT, lambda *_: None)
        try:
            self.p = subprocess.Popen(self.argv(), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                      stderr=subprocess.STDOUT, text=True)
        except OSError as e:
            self.lines.append((time.time(), f'!! not started: {e}'))
            return False
        finally:
            if ignored:
                signal.signal(signal.SIGINT, signal.SIG_IGN)
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()
        end = time.time() + timeout
        while time.time() < end and self.p.poll() is None:
            if self.said(r'^advertising HR-SIM'):
                return True
            await asyncio.sleep(0.1)
        await self.stop()
        return False

    async def stop(self, timeout=10):
        """Stop it as Ctrl-C does; the notifications it says it sent, or None."""
        if self.p is None:
            return None
        if self.p.poll() is None:
            self.p.send_signal(signal.SIGINT)
            end = time.time() + timeout
            while self.p.poll() is None and time.time() < end:
                await asyncio.sleep(0.1)
            if self.p.poll() is None:
                self.p.kill()
                self.p.wait()
        if self.reader:
            self.reader.join(5)
        sent = [int(m[1]) for _, l in self.lines if (m := STOPPED.search(l))]
        return sent[-1] if sent else None

    def last(self):
        return self.lines[-1][1] if self.lines else 'nothing said'


# -- results --

class Scenario:
    def __init__(self, name, criteria):
        self.name, self.criteria = name, criteria
        self.checks, self.data = [], {}
        self.started = self.ended = time.time()
        print(f'\n== {name}: {criteria}', flush=True)

    def check(self, ok, what):
        self.checks.append({'passed': bool(ok), 'what': what})
        print(f'  [{"PASS" if ok else "FAIL"}] {what}', flush=True)
        return ok

    @property
    def passed(self):
        return bool(self.checks) and all(c['passed'] for c in self.checks)

    def result(self):
        return {'name': self.name, 'criteria': self.criteria, 'passed': self.passed,
                'seconds': round(self.ended - self.started, 1), 'measurements': self.data, 'checks': self.checks}


def counters(status):
    """The `ble` line's counters of things that should never happen, by name; a field's later counters
    take its first one's prefix (`irq stuck after write`). The core's operations asked, re-asked and
    refused are its ordinary work."""
    found = {}
    for field in status.split(', '):
        prefix = None
        for name, value in re.findall(r'([a-z][a-z ]*[a-z]) (\d+)\b', field):
            if prefix is None:
                prefix = name.rpartition(' ')[0]
            elif prefix and ' ' not in name:
                name = f'{prefix} {name}'
            if not re.search(r'events|bonded|interval|latency|address|core asked|core reasks|core refused|connections cancelled|not established',
                             name):
                found[name] = int(value)
    return found


def counts_moved(before, after, hold, own_hang_ups=False):
    """The parts of the `ble` counts line, of those a soak holding each link `hold` seconds should
    leave alone, that differ; `own_hang_ups`: early hang-ups by the central (13) are the soak's."""
    def parts(line):
        found = {k: p[p.find(k):] for p in line.partition('counts: ')[2].split('; ') for k in STILL_COUNTS if k in p}
        if own_hang_ups and 'hung up within' in found:
            others = re.sub(r' 13 x\d+', '', found['hung up within'])
            found['hung up within'] = others if re.search(r' x\d+', others) else re.sub(r' none$', '', others) + ' none'
        return found
    b, a = parts(before), parts(after)
    still = [k for k in STILL_COUNTS if k != 'hung up within' or hold > EARLY_END_S or own_hang_ups]
    return [k for k in still if b.get(k) != a.get(k)]


def unheld(before, after, lines):
    """The core's refusals between two `ble` lines beyond its asks held for the central's answer."""
    refused = [int(m[1]) if (m := re.search(r'core asked \d+ refused (\d+)', s)) else 0 for s in (before, after)]
    return refused[1] - refused[0] - sum('[ble] interval request held' in l for _, l in lines)


def read_capture(path):
    """The records of a btsnoop capture (`btsnoop.records`), or None if it isn't one."""
    try:
        return list(btsnoop.records(Path(path).read_bytes()))
    except btsnoop.NotACapture:
        return None


def failed_to_establish(held):
    """Disconnection Complete events with reason 0x3E on every link of a `read_capture`: connections that failed to
    establish."""
    found = capture_counts(held)
    return None if found is None else sum(kinds.get('hang-ups', {}).get('3E', 0) for kinds in found.values())


L2CAP_SIGNALLING = 0x0005
PARAM_UPDATE_REQUEST, PARAM_UPDATE_RESPONSE = 0x12, 0x13


def address(raw):
    return ':'.join(f'{b:02X}' for b in reversed(raw))


def capture_counts(held, watch=None):
    """What a `read_capture` says of the links with `watch` (an address; every link's, without one), per controller:
    hang-ups by reason, failed connection updates and encryption changes by status, and the L2CAP connection
    parameter requests each side sent with the answers they got. None for no capture."""
    if held is None:
        return None
    peers, found = {}, {}

    def ours(index, handle):
        return watch is None or peers.get((index, handle)) == watch

    def bump(index, kind, key):
        tally = found.setdefault(f'hci{index}', {}).setdefault(kind, {})
        tally[key] = tally.get(key, 0) + 1
    for index, opcode, _, p in held:
        if opcode == btsnoop.MONITOR_EVENT and len(p) >= 2:
            code = p[0]
            if code == 0x3E and len(p) >= 14 and p[2] in (0x01, 0x0A) and p[3] == 0:
                peers[(index, int.from_bytes(p[4:6], 'little') & 0x0FFF)] = address(p[8:14])
            elif code == 0x3E and len(p) >= 6 and p[2] == 0x03 and p[3] != 0 \
                    and ours(index, int.from_bytes(p[4:6], 'little') & 0x0FFF):
                bump(index, 'connection updates failed', f'{p[3]:02X}')
            elif code == 0x05 and len(p) >= 6 and p[2] == 0:
                handle = int.from_bytes(p[3:5], 'little') & 0x0FFF
                if ours(index, handle):
                    bump(index, 'hang-ups', f'{p[5]:02X}')
                peers.pop((index, handle), None)
            elif code in (0x08, 0x30, 0x59) and len(p) >= 5 and p[2] != 0 \
                    and ours(index, int.from_bytes(p[3:5], 'little') & 0x0FFF):
                bump(index, 'encryption failed', f'{p[2]:02X}')
        elif opcode in (btsnoop.MONITOR_ACL_TX, btsnoop.MONITOR_ACL_RX) and len(p) >= 12:
            word = int.from_bytes(p[0:2], 'little')
            # A first or only fragment, on the signalling channel; its command whole within it.
            if (word >> 12) & 0x3 == 0x1 or int.from_bytes(p[6:8], 'little') != L2CAP_SIGNALLING \
                    or not ours(index, word & 0x0FFF):
                continue
            side = 'host' if opcode == btsnoop.MONITOR_ACL_TX else 'peer'
            if p[8] == PARAM_UPDATE_REQUEST:
                bump(index, 'parameter requests', f'from the {side}')
            elif p[8] == PARAM_UPDATE_RESPONSE and len(p) >= 14:
                answer = {0: 'accepted', 1: 'rejected'}.get(int.from_bytes(p[12:14], 'little'), 'other')
                bump(index, 'parameter requests', f'{answer} by the {side}')
    return found


def said_counts(found):
    if not found:
        return 'nothing of the watch\'s links'
    return '; '.join(f'{index}: ' + ', '.join(f'{kind} ' + ' '.join(f'{k} x{n}' for k, n in sorted(v.items()))
                                             for kind, v in sorted(kinds.items())) for index, kinds in sorted(found.items()))


def spread(values):
    return {'min': min(values), 'median': round(statistics.median(values), 3), 'max': max(values)} if values else None


async def hang_up(usb, mark, timeout=8):
    """On the cable, the watch's reason for the hang-up after `mark`; over the air, `HangUps` reads it."""
    _, line = await usb.wait(HANG_UP.pattern, mark, timeout)
    return HANG_UP.search(line)[1] if line else None


class HangUps:
    """Cycles waiting on the watch's reason for hanging up, judged by `judge(*cycle, reason)` as soon as it is known:
    at once on the cable, and over the air alone once a later link has read it from the log, so a run stopped
    part-way keeps those."""

    def __init__(self, usb, judge):
        self.usb, self.judge, self.waiting = usb, judge, []

    async def ended(self, mark, *cycle):
        if isinstance(self.usb, Air):
            self.waiting.append((mark, cycle))
        else:
            self.judge(*cycle, await hang_up(self.usb, mark))

    def read(self):
        for mark, cycle in list(self.waiting):
            if (reason := self.usb.hang_up(mark)) is not None:
                self.waiting.remove((mark, cycle))
                self.judge(*cycle, reason)

    async def finish(self):
        """A link of its own to read the last hang-up, then every cycle left judged, without a reason if none came."""
        if self.waiting:
            await self.usb.settle()
        waiting, self.waiting = self.waiting, []
        for mark, cycle in waiting:
            self.judge(*cycle, self.usb.hang_up(mark))


# -- scenarios --

SEEN = re.compile(r'\[ble\] seen ([0-9A-F]{2}(?::[0-9A-F]{2}){5})(?: \((?:random|public)\))? (-?\d+) dBm(?: \(scan response\))?(?: "([^"]*)")?(.*)$')


def heard(lines, name='HR-SIM', service='180D'):
    """The advertisers that a scan's `[ble] seen` lines give both `name` and `service`, by address, with the first
    signal strength: an advertiser may give them in its advertisement and its scan response, two lines."""
    names, services, rssi = set(), set(), {}
    for line in lines:
        if not (m := SEEN.search(line)):
            continue
        rssi.setdefault(m[1], int(m[2]))
        if m[3] == name:
            names.add(m[1])
        if service in m[4].split():
            services.add(m[1])
    return {a: rssi[a] for a in sorted(names & services)}


# Whatever its peers: a watch keeps the strap a workout chose.
STATUS_CONNECTED = re.compile(r'\[ble\] status phone=connected peers=.+? radio=ok plan=ok ')


async def console(s, usb, phone, build, a):
    hang_ups = HangUps(usb, lambda i, reason: s.check(reason == '13', f'session {i}: the watch saw a clean hang-up (reason {reason})'))
    for i in range(1, a.sessions + 1):
        mark = usb.mark()
        link = await phone.connect()
        hang_ups.read()
        if not s.check(link, f'session {i}: attached over the air'):
            continue
        s.check(await link.command('ping', r'\bpong\b'), f'session {i}: ping answered')
        s.check(await link.command('version', rf'build {re.escape(build)}(?: |$)'), f'session {i}: version is build {build}')
        s.check(await link.command('ble', r'\[ble\] connected, encrypted'), f'session {i}: ble reports the link encrypted')
        s.check(await link.command('ble status', STATUS_CONNECTED),
                f'session {i}: the core\'s status line says connected')
        await link.close()
        await hang_ups.ended(mark, i)
    await hang_ups.finish()


# On battery timing BlueZ reopens a bonded link at the slow interval the watch last asked for, and encryption waits on it.
ENCRYPT_S = {'cable': 2.0, 'battery': 15.0}
TIMING = re.compile(r', timing (cable|battery)\b')


def encrypt_bound(status):
    """The seconds a reconnect may take from connected to encrypted on the timing a `ble` line gives, or None."""
    m = TIMING.search(status or '')
    return ENCRYPT_S[m[1]] if m else None


async def reconnect(s, usb, phone, build, a):
    air = isinstance(usb, Air)
    times, failures, marks = [], [], {}
    limit = a.encrypt_limit
    if limit is None:
        # Asked here, not once a run: a scenario before this one may have restarted the watch or held another timing.
        status = await usb.ask('ble', STATUS, 5)
        limit = encrypt_bound(status)
    s.data['encrypt_limit_s'] = limit
    if limit is None:
        s.check(False, f'`ble` gives the timing the watch is on ({status})')
        return

    def judge(i, pong, reason):
        nxt = marks.get(i + 1) if air else None
        lines = [(t, l) for t, l in usb.since(marks[i]) if nxt is None or t < nxt]
        connected = next((t for t, l in lines if CONNECTED.search(l)), None)
        encrypted = next((t for t, l in lines if '[ble] link encrypted' in l), None)
        bad = [l for _, l in lines if re.search(r'pairing failed|encryption off|lost its bond', l)]
        took = round(encrypted - connected, 3) if connected and encrypted else None
        ok = pong and took is not None and took <= limit and reason == '13' and not bad
        print(f'  {i}: {"ok" if ok else "FAILED"}, pong {pong}, connected to encrypted {took} s, reason {reason}'
              + (f', {bad}' if bad else ''), flush=True)
        if took is not None:
            times.append(took)
        if not ok:
            failures.append(i)
        # As each ends, so a run stopped part-way keeps them.
        s.data.update(judged=s.data.get('judged', 0) + 1, connected_to_encrypted_s=spread(times), failed=sorted(failures))

    hang_ups = HangUps(usb, judge)
    for i in range(1, a.reconnects + 1):
        marks[i] = usb.mark()
        link = await phone.connect()
        hang_ups.read()
        pong = bool(link) and bool(await link.command('ping', r'\bpong\b'))
        if link:
            await link.close()
        await hang_ups.ended(marks[i], i, pong)
    await hang_ups.finish()
    failures.sort()
    s.data.update(connected_to_encrypted_s=spread(times), failed=failures)
    s.check(a.reconnects > 0 and not failures, f'{a.reconnects} reconnects, each: ping answered, encrypted within {limit} s, '
            f'reason 13, no pairing failure (failed: {failures or "none"}; connected to encrypted {spread(times)})')


async def page(usb, probed=False):
    """(worst ms, times over 5 ms) from `page`, and with `probed` the seconds the probe ran since the last."""
    mark = usb.mark()
    line = await usb.ask('page', LATENESS.pattern, 5)
    m = LATENESS.search(line or '')
    if not probed:
        return (float(m[1]), int(m[2])) if m else None
    _, ran = await usb.wait(PROBED.pattern, mark, 5)
    return (float(m[1]), int(m[2]), int(PROBED.search(ran)[1])) if m and ran else None


# Seconds between reads of the log during traffic, whose answers would otherwise outrun it.
SYNC_EVERY = 10


async def traffic(link, seconds, usb=None):
    end, synced = time.time() + seconds, time.time()
    while True:
        if isinstance(usb, Air) and time.time() - synced >= SYNC_EVERY:
            await usb.sync()
            synced = time.time()
        try:
            if not await link.command('ble', r'\[ble\] connected') or not await link.command('ping', r'\bpong\b'):
                return False
        except Exception as e:  # the link lost under the command (the host's Bluetooth off): not answered
            print(f'-- traffic: {e!r}', flush=True)
            return False
        if time.time() >= end:
            return True
        await asyncio.sleep(1)


async def lateness(s, usb, phone, build, a):
    link = await phone.connect()
    if not s.check(link, 'attached over the air for traffic'):
        return
    await page(usb)
    armed = await usb.ask(f'page lag {a.lag_seconds}', r'probe armed', 3)
    if not s.check(armed, f'`page lag {a.lag_seconds}` armed the probe'):
        await link.close()
        return
    readings, since = [], time.time()
    for _ in range(2):
        s.check(await traffic(link, a.lag_seconds / 2 - 2, usb), 'console traffic over the air answered throughout')
        took = time.time() - since
        readings.append(await page(usb, probed=True))
        since = time.time()
        ran = readings[-1][2] if readings[-1] else None
        s.check(ran is not None and ran >= int(took) - 1,
                f'the probe ran through the traffic ({ran} s of {took:.0f} s; a longer --lag-seconds covers it)')
    await link.close()
    s.check(all(readings), f'`page` reported the lateness twice ({readings})')
    got = [r for r in readings if r]
    worst = max((r[0] for r in got), default=None)
    over = sum(r[1] for r in got)
    s.data.update(worst_ms=worst, over_5ms=over)
    s.check(worst is not None and worst <= 5.0 and over == 0, f'executor late by at most {worst} ms, over 5 ms {over} times')


async def soak(s, usb, phone, build, a):
    air = isinstance(usb, Air)
    before = await usb.ask('ble', STATUS, 3) or ''
    counts_before = await usb.ask('ble', COUNTS, 3) or ''
    up_before = await usb.ask('uptime', r'\[usb\] uptime (\d+)', 3)
    first = usb.mark()
    lost, dropped, restarts = (usb.lost, usb.dropped, usb.restarts) if air else (0, 0, 0)
    if not air:
        await page(usb)
    end = time.time() + a.soak_minutes * 60
    cycles, failures, readings = 0, [], []

    def judge(cycle, answered, reason):
        ok = answered and reason == '13'
        print(f'  cycle {cycle}: {"ok" if ok else "FAILED"}, answered {answered}, reason {reason}', flush=True)
        if not ok:
            failures.append(cycle)
        s.data['failed'] = sorted(failures)

    hang_ups = HangUps(usb, judge)

    async def pager():
        armed = 0
        while time.time() < end:
            if time.time() - armed > 3000:
                usb.send('page lag 3600')
                armed = time.time()
            await asyncio.sleep(max(0, min(60, end - time.time())))
            if time.time() < end:
                readings.append(await page(usb))

    async def phone_cycles():
        nonlocal cycles
        while time.time() < end - a.hold:
            cycles += 1
            s.data['cycles'] = cycles
            mark = usb.mark()
            link = await phone.connect()
            hang_ups.read()
            answered = bool(link) and await traffic(link, a.hold, usb)
            if link:
                try:
                    await link.close()
                except Exception as e:
                    print(f'-- close: {e!r}', flush=True)
            if air:
                print(f'  cycle {cycles}: answered {answered}; its hang-up is read later', flush=True)
            await hang_ups.ended(mark, cycles, answered)
            await asyncio.sleep(a.gap)

    await asyncio.gather(*([] if air else [pager()]), phone_cycles())
    await hang_ups.finish()
    failures.sort()
    if not air:
        readings.append(await page(usb))
    after = await usb.ask('ble', STATUS, 3) or ''
    counts_after = await usb.ask('ble', COUNTS, 3) or ''
    up_after = await usb.ask('uptime', r'\[usb\] uptime (\d+)', 3)
    grew = {k: (v, counters(after).get(k)) for k, v in counters(before).items() if counters(after).get(k) != v}
    if (n := unheld(before, after, usb.since(first))) > 0:
        grew['core refused, not held'] = n
    got = [r for r in readings if r]
    worst = max((r[0] for r in got), default=None)
    over = sum(r[1] for r in got)
    closed = [l for _, l in usb.since(first) if l.startswith('## console closed')]
    up = [int(re.search(r'uptime (\d+)', u)[1]) if u else None for u in (up_before, up_after)]
    figures = gauge(usb.since(first))
    s.data.update(cycles=cycles, failed=failures, worst_ms=worst, over_5ms=over, page_readings=len(got),
                  counters_before=counters(before), counters_after=counters(after), counts_before=counts_before,
                  counts_after=counts_after, uptime_s=up, gauge=figures)
    print(f'  gauge: {said(figures)}', flush=True)
    s.check(cycles and not failures, f'{cycles} phone cycles: attached, console answered for {a.hold} s, reason 13 '
            f'(failed: {failures or "none"})')
    s.check(before and after and not grew, f'the `ble` counters did not move ({grew or "none moved"})')
    # Over the air the suite reads the watch on short links of its own, each an early hang-up.
    moved = counts_moved(counts_before, counts_after, a.hold, own_hang_ups=air)
    s.check(counts_before and counts_after and not moved, f'no failure, pairing, early hang-up or chip reset counted ({moved or "none"})')
    if air:
        print('  no executor-latency probe: its timer would keep the core out of Stop 2', flush=True)
        n = figures['readings'] if figures else 0
        s.check(n >= int(a.soak_minutes) - 1, f'the gauge read every minute ({n} readings in {a.soak_minutes} min)')
        lost, dropped = usb.lost - lost, usb.dropped - dropped
        s.check(None not in up and up[1] > up[0] and usb.restarts == restarts and not lost and not dropped,
                f'no reset: uptime {up[0]} to {up[1]} s, the log never began again, {lost} bytes of it lost, '
                f'{dropped} of its lines dropped on the way')
    else:
        s.check(got and worst <= 5.0 and over == 0, f'executor late by at most {worst} ms over {len(got)} `page` readings, '
                f'over 5 ms {over} times')
        s.check(None not in up and up[1] > up[0] and not closed, f'no reset: uptime {up[0]} to {up[1]} s, console never closed')
    # Last: its many lines are not the soak's to lose.
    s.data['on_battery'] = await stretches(usb)
    for line in ['`power` was not answered'] if s.data['on_battery'] is None else s.data['on_battery']:
        print(f'  {line}', flush=True)


REP_CAP = re.compile(r'\bRepCap [0-9A-F]{4} (-?\d+\.\d+) mAh')
CAVEAT = ('the gauge reads in 156.25 uA steps with an offset of about 1 mA either way: '
          'these figures show only faults of a milliamp or more')


def gauge(lines):
    """The fuel gauge's figures over `lines`: its AvgCurrent readings' mean, and the charge and the
    remaining capacity (`RepCap`, in each full reading) at either end; None without a reading."""
    pwr = [(t, *r) for t, l in lines if (r := wrist_pwr.read(l))]
    caps = [(t, float(m[1])) for t, l in lines if (m := REP_CAP.search(l))]
    if not pwr:
        return None
    avg = [r[2] for r in pwr if r[2] is not None]
    figures = {'readings': len(pwr), 'hours': round((pwr[-1][0] - pwr[0][0]) / 3600, 3),
               'mean_avg_current_ua': round(statistics.mean(avg)) if avg else None,
               'soc_first': pwr[0][1], 'soc_last': pwr[-1][1], 'soc_drop': round(pwr[0][1] - pwr[-1][1], 1),
               'caveat': CAVEAT}
    if len(caps) >= 2:
        drop, hours = caps[0][1] - caps[-1][1], (caps[-1][0] - caps[0][0]) / 3600
        figures.update(rep_cap_first_mah=caps[0][1], rep_cap_last_mah=caps[-1][1], rep_cap_drop_mah=round(drop, 2),
                       rep_cap_drop_ua=round(drop / hours * 1000) if hours > 0 else None)
    return figures


STRETCH = re.compile(r'^\[power\] (?:on battery now|last on battery): ')


async def stretches(usb):
    """`power`'s lines for the stretch on battery in progress and the last one finished, which a restart forgets;
    None if it was not answered."""
    # By position: over the air a mark is this computer's time, and the watch's clock may have fallen behind it.
    start = len(usb.lines)
    if not await usb.ask('power', r'^\[power\] (last on battery: |no stretch on battery finished)', 5):
        return None
    return [l for _, l in usb.lines[start:] if STRETCH.search(l)]


def said(figures):
    if not figures:
        return 'no reading'
    text = (f'{figures["readings"]} readings over {figures["hours"]} h, mean AvgCurrent {figures["mean_avg_current_ua"] if figures["mean_avg_current_ua"] is not None else "--"} uA, '
            f'charge {figures["soc_first"]} % to {figures["soc_last"]} %')
    if 'rep_cap_drop_mah' in figures:
        text += (f', RepCap {figures["rep_cap_first_mah"]} to {figures["rep_cap_last_mah"]} mAh '
                 f'({figures["rep_cap_drop_mah"]} mAh, {figures["rep_cap_drop_ua"]} uA)')
    return f'{text}; {figures["caveat"]}'


async def radio_back(usb, attempts):
    """Whether `ble` reports advertising or a link within `attempts` asks: the radio is idle for a moment after
    the update's hang-up."""
    for _ in range(attempts):
        if await usb.ask('ble', r'\[ble\] (advertising [^,]+|connected), ', 1):
            return True
    return False


KEPT = re.compile(r'^\[boot\] marked booted; state was swap\b')


def kept_itself(log):
    """Whether `log`, a boot's `log since 0`, says that boot marked itself booted from `swap`: an update's first,
    with no revert before it and no other boot after it."""
    return log is not None and any(KEPT.match(text) for _, text in log.lines)


async def update(s, usb, phone, build, a):
    t0 = time.time()
    code = await phone.update(a.update_image)
    took = round(time.time() - t0, 1)
    if code == wrist_ble.NOT_FOUND:
        s.data['not_found'] = True
        s.check(False, f'the watch was found for the update (two scans, {took} s)')
        return
    s.data['seconds_to_state_boot'] = took
    s.check(code == 0, f'the update over the air reached `state boot` ({took} s)')
    s.check(await usb.ask('version', rf'build {re.escape(build)}(?: |$)', 10), f'the watch runs build {build} after it')
    # The log of the boot running now, not the lines heard since the update: they can miss a revert's.
    log = await usb.boot_log()
    gaps = ['no answer to `log since 0`'] if log is None else [f'{log.lost} bytes lost from its start'] * bool(log.lost) + \
        [f'{log.dropped} lines dropped on the way'] * bool(log.dropped)
    why = f' ({", ".join(gaps)})' if gaps else ''
    s.check(kept_itself(log), 'the update kept itself: this boot\'s log has `marked booted; state was swap`, so the loader '
            f'never reverted and the watch has not restarted since{why}')
    s.check(await radio_back(usb, 10), 'the radio is back on after the reset')
    if a.profile:
        s.check(await usb.ask(f'ble profile {a.profile}', r'\[ble\] timing', 5), f'`ble profile {a.profile}` held again')


async def scan(s, usb, phone, build, a):
    strap = Strap(a.strap, a.strap_flags, a.strap_log)
    try:
        if not s.check(await strap.start(), f'the strap advertises HR-SIM ({" ".join(strap.argv()[1:])}: {strap.last()})'):
            return
        mark = usb.mark()
        started = await usb.ask(f'ble scan {a.scan_seconds}', r'\[ble\] (scanning for|scan refused|scan:|the central role|a scan)', 5)
        s.check(started and 'scanning for' in started, f'`ble scan {a.scan_seconds}` started ({started})')
        _, done = await usb.wait(r'\[ble\] scan done', mark, a.scan_seconds + 5)
        s.check(done, f'the scan ended ({done})')
        found = heard([l for _, l in usb.since(mark)])
        s.data['heard'] = found
        s.check(found, f'the watch heard HR-SIM advertising the Heart Rate Service, 0x180D ({found or "not heard"})')
        s.check(await radio_back(usb, 10), 'the watch advertises again after the scan')
    finally:
        s.data['strap_notifications'] = await strap.stop()


# -- the strap chosen (`hr`) --

HR_STATE = re.compile(r'\[ble\] status .*\bpeers=hr:(\S+)')
HR_BPM = re.compile(r'^(?:live|unstable)\((\d+)bpm,(\d+)\.(\d)s\)$')
# A link of the watch's own as a central.
STRAP_DOWN = re.compile(r'\[ble\] strap 0x[0-9A-F]{4} disconnected, reason (\w+)')


async def hr_state(usb):
    """The strap's part of the `[ble] status` line, `live(72bpm,0.4s)`, or None."""
    line = await usb.ask('ble status', r'\[ble\] status ', 5)
    m = HR_STATE.search(line or '')
    return m[1] if m else None


async def hr_until(usb, pattern, timeout, every=1.0):
    """(the strap's state, when) once it matches `pattern`, polled every `every` s; (the last state, None) if it
    never does within `timeout`."""
    end, state = time.time() + timeout, None
    while True:
        state = await hr_state(usb)
        if state and re.match(pattern, state):
            return state, time.time()
        if time.time() >= end:
            return state, None
        await asyncio.sleep(every)


async def hr_samples(usb, seconds, every=2.0):
    """The strap's state each `every` s for `seconds`, with when."""
    out, end = [], time.time() + seconds
    while time.time() < end:
        out.append((time.time(), await hr_state(usb)))
        await asyncio.sleep(every)
    return out


def live_through(s, samples, what):
    """Check every sample live with a current reading, and the readings moving; the share of them live."""
    states = [st for _, st in samples]
    readings = [m for st in states if (m := HR_BPM.match(st or ''))]
    live = sum(1 for st in states if (st or '').startswith('live('))
    current = sum(1 for m in readings if int(m[2]) * 10 + int(m[3]) <= 30)
    bpm = {int(m[1]) for m in readings}
    s.check(samples and live == len(samples), f'{what}: live in each of {len(samples)} samples ({live} live; '
            f'others {[st for st in states if not (st or "").startswith("live(")] or "none"})')
    s.check(current == len(readings) and len(bpm) >= 2, f'{what}: each reading within 3 s, the rate moving ({sorted(bpm)})')
    return live / len(samples) if samples else 0


class Chosen:
    """A strap the scenario runs and the watch chooses with `hr`, let go with `hr off` and stopped after."""

    def __init__(self, s, usb, a, flags=()):
        self.s, self.usb, self.a = s, usb, a
        self.strap = Strap(a.strap, list(a.strap_flags) + list(flags), a.strap_log)
        self.chosen = False

    async def __aenter__(self):
        return self

    async def start(self):
        if not self.s.check(await self.strap.start(), f'the strap advertises ({" ".join(self.strap.argv()[1:])}: {self.strap.last()})'):
            return False
        address = self.a.strap_address or self.strap.address()
        if not self.s.check(address, f'the strap\'s address is known ({address})'):
            return False
        answer = await self.usb.ask(f'hr {address}', r'\[ble\] (hr|off|usage|not queued)', 5)
        self.chosen = True
        return self.s.check(answer and answer.startswith('[ble] hr') and 'public or random' not in answer, f'`hr {address}` taken ({answer})')

    async def live(self, timeout=40):
        """Whether the strap is live within `timeout`; the seconds it took recorded."""
        t0 = time.time()
        state, at = await self.usb_until(r'live\(', timeout)
        took = round(at - t0, 1) if at else None
        self.s.data.setdefault('to_live_s', []).append(took)
        return self.s.check(at, f'the strap is live within {timeout} s ({state}, {took} s)')

    async def usb_until(self, pattern, timeout):
        return await hr_until(self.usb, pattern, timeout)

    async def __aexit__(self, *exc):
        if self.chosen:
            answer = await self.usb.ask('hr off', r'\[ble\] hr: none chosen|\[ble\] off', 5)
            gone, end = None, time.time() + 10
            while answer and not gone and time.time() < end:
                gone = await self.usb.ask('ble status', r'\[ble\] status .* peers=- ', 3)
            self.s.check(answer and gone, f'`hr off` lets it go ({answer}; {gone})')
        self.s.data['strap_notifications'] = await self.strap.stop()
        self.s.data['strap_said'] = [w for _, w in self.strap.said(r'link down|refusing|interval|hanging up|resetting|added|'
                                                                     r'subscribed|connected to')][-40:]
        return False


def strap_needs_bumble(s, a):
    return s.check(a.strap.startswith('bumble:'), f'a strap that misbehaves on request (--strap bumble:..., not {a.strap})')


async def strap_live(s, usb, phone, build, a):
    async with Chosen(s, usb, a) as c:
        if not (await c.start() and await c.live()):
            return
        s.data['live_share'] = live_through(s, await hr_samples(usb, a.strap_seconds), f'{a.strap_seconds} s')
        s.check(await radio_back(usb, 3), 'the watch advertises beside it')


async def strap_hang_up(s, usb, phone, build, a):
    if not strap_needs_bumble(s, a):
        return
    async with Chosen(s, usb, a, ['--hang-up-after', str(a.strap_hold)]) as c:
        if not (await c.start() and await c.live()):
            return
        mark = usb.mark()
        await asyncio.sleep(a.strap_seconds * 3)
        hung = c.strap.said(r'^hanging up')
        again = c.strap.said(r'^the central subscribed')
        downs = [m[1] for _, l in usb.since(mark) if (m := STRAP_DOWN.search(l))]
        s.data.update(hang_ups=len(hung), subscribed=len(again), watch_saw=downs)
        s.check(len(hung) >= 3 and len(again) >= len(hung), f'the watch came back after each hang-up ({len(hung)} hang-ups, '
                f'{len(again)} subscriptions; the watch saw reasons {downs})')
        state, at = await c.usb_until(r'(live|unstable)\(', a.strap_hold + 15)
        s.check(at, f'it is delivering at the end, not stopped ({state})')


async def strap_vanish(s, usb, phone, build, a):
    if not strap_needs_bumble(s, a):
        return
    async with Chosen(s, usb, a, ['--vanish-after', str(a.strap_hold)]) as c:
        if not (await c.start() and await c.live()):
            return
        mark = usb.mark()
        _, line = await usb.wait(STRAP_DOWN.pattern, mark, a.strap_hold + 20)
        s.data['watch_saw'] = line
        s.check(line, f'the watch saw the link end ({line})')
        state, at = await c.usb_until(r'(reconnecting|finding)\(', 10)
        s.check(at, f'the watch looks for it again ({state})')
        await c.strap.stop()
        c.strap = Strap(a.strap, a.strap_flags, a.strap_log)
        if s.check(await c.strap.start(), f'the strap back ({c.strap.last()})'):
            await c.live(90)


async def strap_late_service(s, usb, phone, build, a):
    if not strap_needs_bumble(s, a):
        return
    async with Chosen(s, usb, a, ['--late-service', str(a.strap_hold)]) as c:
        if not await c.start():
            return
        state, at = await c.usb_until(r'rechecking', 30)
        s.check(at, f'the watch finds no service at first, and looks again ({state})')
        if await c.live(a.strap_hold + 60):
            s.check(c.strap.said(r'^Heart Rate Service added'), 'it went live once the service was there')


async def strap_refused_updates(s, usb, phone, build, a):
    if not strap_needs_bumble(s, a):
        return
    # A strap asking what its 500 ms, 6 s link already gives, then one asking what would re-time it.
    for ask, answer, said in [('400,650,6000', 'accepted', 'the central accepted'), ('15,30', 'refused', 'the central refused')]:
        async with Chosen(s, usb, a, ['--refuse-updates', '--ask', ask]) as c:
            if not (await c.start() and await c.live()):
                return
            mark = usb.mark()
            s.data[f'live_share_{ask}'] = live_through(s, await hr_samples(usb, a.strap_seconds), f'asking {ask}: {a.strap_seconds} s after the update')
            refused = c.strap.said(r'^refusing')
            intervals = [w for _, w in c.strap.said(r'^interval ')]
            held = [l for _, l in usb.since(mark) if 'refused an update' in l] + [l for _, l in usb.lines if 'refused an update' in l]
            s.data.update({f'strap_refused_{ask}': len(refused), f'strap_intervals_{ask}': intervals})
            s.check(not refused or held, f'asking {ask}: a refusal the strap made reached the watch')
            asked = c.strap.said(r'^asking for')
            watch = [l for _, l in usb.since(mark) if f'{answer} the peripheral\'s request' in l]
            s.check(asked and watch and c.strap.said(f'^{said}'),
                    f'the strap\'s own request ({[w for _, w in asked]}) {answer} by the watch ({watch[-1:] or "no line"}; '
                    f'the strap: {[w for _, w in c.strap.said(r"^the central")] or "nothing"})')


async def strap_power_flip(s, usb, phone, build, a):
    async with Chosen(s, usb, a) as c:
        if not (await c.start() and await c.live()):
            return
        await asyncio.sleep(5)
        before = len(c.strap.said(r'^interval '))
        samples = []
        try:
            for timing in ['battery', 'cable', 'battery', 'cable']:
                s.check(await usb.ask(f'ble profile {timing}', r'\[ble\] timing', 5), f'`ble profile {timing}`')
                samples += await hr_samples(usb, a.strap_seconds / 4)
                s.check(await radio_back(usb, 3), f'the watch advertises on {timing} timing')
        finally:
            await usb.ask(f'ble profile {a.profile or "auto"}', r'\[ble\] timing', 5)
        s.data['live_share'] = live_through(s, samples, 'through four power flips')
        moved = c.strap.said(r'^interval ')[before:]
        s.check(not moved, f'its link was not re-timed for the power source ({[w for _, w in moved] or "none"})')


async def strap_beside_phone(s, usb, phone, build, a):
    async with Chosen(s, usb, a) as c:
        if not (await c.start() and await c.live()):
            return
        samples = []
        hang_ups = HangUps(usb, lambda i, reason: s.check(reason == '13', f'session {i}: a clean hang-up (reason {reason})'))
        for i in range(1, a.sessions + 1):
            mark = usb.mark()
            link = await phone.connect()
            hang_ups.read()
            if not s.check(link, f'session {i}: the phone attached'):
                continue
            s.check(await link.command('ping', r'\bpong\b'), f'session {i}: ping answered')
            line = await link.command('ble status', r'\[ble\] status ')
            s.check(line and 'phone=connected peers=hr:live(' in line, f'session {i}: the phone connected, the strap live ({line})')
            s.check(await traffic(link, a.hold, usb), f'session {i}: console traffic answered for {a.hold} s')
            await link.close()
            await hang_ups.ended(mark, i)
            samples += await hr_samples(usb, 6)
        await hang_ups.finish()
        s.data['live_share'] = live_through(s, samples, 'between the phone\'s sessions')


async def strap_soak(s, usb, phone, build, a):
    """The strap live for --strap-soak-minutes, judged by the strap's own count; over the air (--air), on battery."""
    async with Chosen(s, usb, a) as c:
        if not (await c.start() and await c.live(90 if isinstance(usb, Air) else 40)):
            return
        samples, start = [], time.time()
        end = start + a.strap_soak_minutes * 60
        while time.time() < end:
            samples.append((time.time(), await hr_state_retried(usb)))
            if isinstance(usb, Air):
                await usb.detach()
            await asyncio.sleep(max(0, min(60, end - time.time())))
        states = [st for _, st in samples]
        live = [st for st in states if re.match(r'(live|unstable)\(', st or '')]
        stopped = [st for st in states if (st or '').startswith(('stopped', 'incompatible'))]
        sent, seconds = notified_between(c.strap, start, end), round(end - start)
        s.data.update(samples=len(samples), live=len(live), others=[st for st in states if st not in live],
                      strap_sent_in_soak=sent, soak_s=seconds)
        # Ten short, for counts logged every tenth notification, which a soak under 2 min cannot absorb.
        s.check(seconds >= 120 and (sent + 10) * 10 >= seconds * 9, f'the strap delivered {sent} notifications in {seconds} s, one a second')
        answered = [st for st in states if st is not None]
        s.check(answered and len(live) * 10 >= len(answered) * 9 and not stopped,
                f'live in {len(live)} of {len(answered)} answered reads ({len(samples)} made), never stopped '
                f'({s.data["others"] or "no other state"})')


async def hr_state_retried(usb, tries=3):
    """`hr_state`, an unanswered read tried again, over the air on a fresh link."""
    for i in range(tries):
        if i and isinstance(usb, Air):
            await usb.detach()
        state = await hr_state(usb)
        if state is not None:
            return state
    return None


NOTIFIED = re.compile(r'notified \d+ bpm \((\d+) so far\)')


def notified_between(strap, start, end):
    """The notifications the strap says it sent from `start` to `end`, to within the ten between its logged counts."""
    counts = [(t, int(m[1])) for t, w in strap.said(r'^notified') if (m := NOTIFIED.search(w))]
    upto = lambda when: max((n for t, n in counts if t <= when), default=0)  # noqa: E731
    return upto(end) - upto(start)


# -- pre-flight and install --

async def install(usb, a, image, out):
    """(whether wrist-update.py installed `image` over USB, the console reopened after it)."""
    usb.close()
    print(f'-- installing {image} over USB', flush=True)
    p = subprocess.run([sys.executable, str(ROOT / 'tools/wrist-update.py'), str(image)]
                       + (['--port', a.port] if a.port else []), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    print(p.stdout, end='', flush=True)
    usb = Usb(a.port, out / 'console.log')
    await asyncio.sleep(2)
    return p.returncode == 0, usb


def address_of(text):
    m = re.search(r'\baddress ([0-9A-F]{2}(?::[0-9A-F]{2}){5})\b', text or '')
    return m[1] if m else None


def watch_address(result):
    """The address of the image under test: the installed one's, with --install."""
    return address_of((result.get('installed') or result.get('before') or {}).get('ble'))


def build_of(text):
    m = re.search(r'standalone-boot \S+ build (\S+)', text or '')
    return m[1] if m else None


def crc_of(text):
    m = re.search(r'standalone-boot \S+ build \S+ crc ([0-9A-F]{8})\b', text or '')
    return m[1] if m else None


async def say(usb, command, answer):
    try:
        await usb.ask(command, answer, 5)
    except Exception as e:
        print(f'-- `{command}` not sent: {e}', flush=True)


async def prepare(usb, a, result):
    """--restart-radio and --profile, before the scenarios; the problems, if any."""
    if a.restart_radio:
        print('-- radio off and on, so the capture holds the chip\'s bring-up', flush=True)
        result['radio_off'] = True
        await usb.ask('ble off', r'\[ble\]', 5)
        await asyncio.sleep(3)
        if await usb.ask('ble on', r'\[ble\]', 5):
            del result['radio_off']
        await asyncio.sleep(8)
        status = await usb.ask('ble', STATUS, 5)
        result['restarted_radio'] = status
        if not status or not re.search(r'\[ble\] (advertising|connected)', status):
            return [f'the radio did not come back: {status}']
    if a.profile:
        line = await usb.ask(f'ble profile {a.profile}', r'\[ble\] timing', 5)
        result['profile'] = a.profile
        if not line:
            return [f'`ble profile {a.profile}` was not answered']
    return []


async def hold_profile(s, usb, profile):
    """Whether `ble` still reads --profile's timing after `s`, which a restart puts back to auto; set again if not."""
    try:
        line = await usb.ask('ble', STATUS, 5)
    except Exception as e:
        print(f'-- `ble` not sent: {e}', flush=True)
        line = None
    held = s.check(bool(line) and f', timing {profile} (forced)' in line, f'`ble profile {profile}` still held at its end')
    if not held:
        await say(usb, f'ble profile {profile}', r'\[ble\] timing')
    return held


async def snapshot(usb):
    version = await usb.ask('version', r'standalone-boot \S+ build', 5)
    boot = await usb.ask('boot', r'\[boot\] state', 5)
    ble = await usb.ask('ble', STATUS + '|unknown command', 5)
    bonds = await usb.ask('ble bonds', r'\[ble\] bonded devices|\[ble\] off|unknown command', 5)
    return {'version': version, 'build': build_of(version), 'crc': crc_of(version), 'boot': boot, 'ble': ble, 'bonds': bonds}


def preflight_host(h, explicit, air=False):
    problems = [f'running: {p}' for p in h.other_tools()]
    if air:
        return None, problems
    port = wrist_port.find(explicit)
    if port is None:
        problems.append('no watch console found on USB')
    else:
        problems += [f'holds {port}: {p}' for p in h.holders(port)]
    return port, problems


def image_problems(path, build, what, crc=None):
    if path is None:
        return []
    data = Path(path).read_bytes()
    why = wrist_update.mismatch(data, False)
    if why:
        return [f'{what} {path}: {why}']
    if build == 'unknown':
        return [f'{what} {path}: the running build is `unknown` (built outside git), so no image can be matched to it']
    if build and crc:
        got = f'{zlib.crc32(data):08X}'
        return [] if got == crc else [f'{what} {path} is not build {build}: its CRC is {got}, the watch runs {crc}']
    if build and not re.search(rb'(?<!%s)%s(?!%s)' % (BUILD_CHAR, re.escape(build.encode()), BUILD_CHAR), data):
        return [f'{what} {path} is not build {build}']
    return []


def ready(snap):
    problems = []
    if not snap['build']:
        problems.append('`version` did not answer')
    if 'state boot' not in (snap['boot'] or ''):
        problems.append(f'the loader is not settled: {snap["boot"]}')
    if not snap['ble'] or 'unknown command' in snap['ble']:
        problems.append('this image has no Bluetooth')
    elif not re.search(r'\[ble\] (advertising|connected|up)', snap['ble']):
        problems.append(f'the radio is not on (`ble on` starts it): {snap["ble"]}')
    return problems


def alarms(lines, start, end):
    """The watch's alarm lines timed from `start` up to `end` (None: the end of the run)."""
    return [l for t, l in lines if t >= start and (end is None or t < end) and ALARM.search(l)]


async def judge_alarms(usb, ran, grace):
    """Fail each scenario during which the watch raised an alarm, its time running to the next one's start and the
    last one's `grace` seconds past its end."""
    if not ran:
        return
    await asyncio.sleep(max(0, ran[-1].ended + grace - time.time()))
    read = True
    if isinstance(usb, Air):
        try:
            # A link of its own: one still held from the last scenario has read nothing since.
            await usb.detach()
            usb.link = await usb.phone.connect()
            read = bool(usb.link) and await usb.sync()
            await usb.detach()
        except Exception as e:
            print(f'-- the last log read: {e!r}', flush=True)
            read = False
    print('\n== alarms', flush=True)
    for s, nxt in zip(ran, ran[1:] + [None]):
        raised = alarms(usb.lines, s.started, nxt.started if nxt else None)
        if raised or s.checks:
            s.check(not raised, f'{s.name}: the watch raised no alarm ({"; ".join(raised) or "none"})')
    if not read:
        ran[-1].check(False, f'{ran[-1].name}: the watch\'s last lines were read (no link for `log since`)')


def on_sigterm(result):
    task = asyncio.current_task()

    def stop():
        if result.get('stopped') != 'terminated':
            result['stopped'] = 'terminated'
            print('-- SIGTERM: stopping; result.json and any --restore follow', flush=True)
            task.cancel()
    asyncio.get_running_loop().add_signal_handler(signal.SIGTERM, stop)


async def run(a, out, result):
    on_sigterm(result)
    h = host()
    result['host'] = {'system': h.name, 'python': platform.python_version()}
    port, problems = preflight_host(h, a.port, a.air)
    result['port'] = port
    for p in problems:
        print(f'  pre-flight: {p}', flush=True)
    if problems:
        result['preflight'] = problems
        return False
    capture = None
    if a.btmon:
        capture = h.capture(out / 'btmon.btsnoop')
        if capture is None:
            result['capture'] = 'failed'
            result['preflight'] = ['--btmon: no capture']
            return False
    phone = BleakPhone(a.name, a.phone_adapter)
    a.strap_log = out / 'strap.log'
    if a.air:
        usb = Air(phone, out / 'console.log')
        phone = AirPhone(usb, phone)
    else:
        usb = Usb(a.port, out / 'console.log')
    installed = False
    try:
        before = await snapshot(usb)
        result['before'] = before
        print(f'-- running {before["version"]}; {before["boot"]}; {before["bonds"]}', flush=True)
        problems = ready(before) if not a.install else ([] if before['build'] else ['`version` did not answer'])
        problems += image_problems(a.restore, before['build'], '--restore', before.get('crc'))
        if a.install:
            problems += image_problems(a.install, None, '--install') + image_problems(a.image, None, '--image')
        elif 'update' in a.scenarios:
            problems += ['the update scenario needs --image (the running app.bin)'] if not a.image else \
                image_problems(a.image, before['build'], '--image', before.get('crc'))
        if problems:
            result['preflight'] = problems
            for p in problems:
                print(f'  pre-flight: {p}', flush=True)
            return False
        build = before['build']
        a.update_image = a.image
        if a.install:
            installed = True
            ok, usb = await install(usb, a, a.install, out)
            if not ok:
                result['preflight'] = ['the install failed']
                return False
            now = await snapshot(usb)
            result['installed'] = now
            problems = ready(now) + image_problems(a.install, now['build'], '--install', now.get('crc')) \
                + image_problems(a.image, now['build'], '--image', now.get('crc'))
            if problems:
                result['preflight'] = problems
                for p in problems:
                    print(f'  pre-flight: {p}', flush=True)
                return False
            build, a.update_image = now['build'], a.image or a.install
        result['build_under_test'] = build
        problems = await prepare(usb, a, result)
        if problems:
            result['preflight'] = problems
            for p in problems:
                print(f'  pre-flight: {p}', flush=True)
            return False
        ran, interrupted = [], False
        try:
            for name in a.scenarios:
                s = Scenario(name, CRITERIA[name].format(a=a))
                ran.append(s)
                try:
                    await globals()[name](s, usb, phone, build, a)
                except asyncio.CancelledError:
                    s.check(False, 'stopped before its end')
                    interrupted = True
                    raise
                except Exception as e:
                    s.check(False, f'stopped by {e!r}')
                finally:
                    s.ended = time.time()
                if a.profile and s.checks:
                    await hold_profile(s, usb, a.profile)
        finally:
            # Written first, so a stop during the judging keeps them.
            first = len(result['scenarios'])
            result['scenarios'] += [s.result() for s in ran]
            await judge_alarms(usb, ran, 0 if interrupted else LATE_ALARM_S + LATE_ALARM_MARGIN_S)
            result['scenarios'][first:] = [s.result() for s in ran]
        return all(s['passed'] for s in result['scenarios'])
    finally:
        asyncio.get_running_loop().add_signal_handler(
            signal.SIGTERM, lambda: print('-- SIGTERM: already finishing the run', flush=True))
        if capture:
            died = capture.poll()
            capture.terminate()
            try:
                capture.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
            path = out / 'btmon.btsnoop'
            lived = died is None
            held = read_capture(path) if lived and path.is_file() and path.stat().st_size else None
            count = failed_to_establish(held)
            result['failed_to_establish'] = count
            if count is not None:
                result['capture_counts'] = capture_counts(held, watch_address(result))
            result['capture'] = 'ok' if lived and count is not None else 'failed'
            if result['capture'] == 'failed':
                print(f'-- btmon capture failed{"" if lived else f" (btmon exited {died} during the run)"}; '
                      'no count of connections that failed to establish', flush=True)
        if result.pop('radio_off', False):
            await say(usb, 'ble on', r'\[ble\]')
        if a.profile and 'profile' in result:
            await say(usb, 'ble profile auto', r'\[ble\] timing')
        if installed:
            ok, usb = await install(usb, a, a.restore, out)
            after = await snapshot(usb)
            result['restored'] = ok and after['build'] == result.get('before', {}).get('build')
            print(f'-- restored: {result["restored"]} ({after["version"]})', flush=True)
        result['after'] = await snapshot(usb)
        if isinstance(usb, Air):
            await usb.detach()
            usb.log.close()
            result['log'] = {'restarts': usb.restarts, 'bytes_lost': usb.lost, 'lines_dropped': usb.dropped}
        else:
            usb.close()


CRITERIA = {
    'console': '{a.sessions} bonded sessions over the air, each: `ping` gives pong, `version` the build under test, '
               '`ble` "connected, encrypted"; the watch logs reason 13 at each hang-up',
    'reconnect': '{a.reconnects} bonded reconnects, each: ping answered, `link encrypted` within the bound for the timing `ble` '
                 'gives (or --encrypt-limit) of `connected` on the watch, reason 13, no pairing failure or lost bond',
    'lateness': '`page lag {a.lag_seconds}` with console traffic over the air, the probe running throughout: '
                'executor late by at most 5.0 ms, over 5 ms 0 times',
    'soak': '{a.soak_minutes} min of a phone connecting for {a.hold} s of console traffic and leaving for {a.gap} s: '
            'every cycle answered with reason 13, `ble` counters unchanged, executor at most 5.0 ms late (on the cable) '
            'or a gauge reading every minute (off it), no reset; the gauge\'s figures and `power`\'s stretch on battery recorded',
    'update': 'an application update over the air reaches `state boot`, no revert, the same build after it, '
              'radio back on',
    'scan': 'a strap simulated on {a.strap} advertising: `ble scan {a.scan_seconds}` hears HR-SIM with 0x180D, '
            'the scan ends, and the watch advertises again',
    'strap_live': '`hr <the strap on {a.strap}>`: live within 40 s, then every 2 s for {a.strap_seconds} s live with a reading '
                  'under 3 s old and the rate moving, the watch advertising beside it; `hr off` lets it go',
    'strap_hang_up': 'a strap that hangs up {a.strap_hold} s after each subscription: the watch subscribes again after each '
                     'of at least 3 hang-ups, and is delivering at the end',
    'strap_vanish': 'a strap whose controller resets {a.strap_hold} s after the subscription: the watch sees the link end and '
                    'looks again; the strap back, it is live within 90 s',
    'strap_late_service': 'a strap that serves no Heart Rate Service until {a.strap_hold} s after connecting: the watch '
                          'rechecks, then goes live once it is there',
    'strap_refused_updates': 'a strap that refuses parameter requests, asking first for 400-650 ms with a 6 s timeout then for 15-30 ms: live, '
                             'and still live every 2 s for {a.strap_seconds} s after the watch\'s re-time; a refusal it made '
                             'reached the watch; the first ask, which the 500 ms link meets, accepted, the second refused',
    'strap_power_flip': 'a live strap through `ble profile` battery, cable, battery, cable: live throughout, its link never '
                        're-timed for it, the watch advertising on each',
    'strap_beside_phone': '{a.sessions} phone sessions of {a.hold} s traffic beside a live strap: each answered, the status '
                          'line connected and live, clean hang-ups, the strap live between them',
    'strap_soak': 'a live strap for {a.strap_soak_minutes} min: the strap notifying at least 90% of its seconds, and live '
                  'in 90% of the answered reads each minute, never stopped',
}
NO_ALARM = '; and no `[ble] alarm:` from the watch while it ran'
CRITERIA = {k: v + NO_ALARM for k, v in CRITERIA.items()}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--scenarios', default=','.join(PHONE_SCENARIOS), help=f'comma-separated, from {",".join(SCENARIOS)}')
    ap.add_argument('--image', type=Path, help='the running image\'s app.bin, for the update scenario')
    ap.add_argument('--install', type=Path, help='an app.bin to install over USB before the scenarios')
    ap.add_argument('--restore', type=Path, help='with --install: the running image\'s app.bin, put back after')
    ap.add_argument('--port')
    ap.add_argument('--name', default='UNA', help='the advertised name')
    ap.add_argument('--sessions', type=int, default=3)
    ap.add_argument('--reconnects', type=int, default=30)
    ap.add_argument('--encrypt-limit', type=float,
                    help=f'seconds from connected to encrypted; by default {ENCRYPT_S["cable"]:g} on cable timing, '
                         f'{ENCRYPT_S["battery"]:g} on battery timing, as `ble` gives it')
    ap.add_argument('--lag-seconds', type=int, default=60)
    ap.add_argument('--soak-minutes', type=float, default=30)
    ap.add_argument('--hold', type=float, default=30, help='seconds each soak connection stays')
    ap.add_argument('--gap', type=float, default=10, help='seconds between soak connections')
    ap.add_argument('--btmon', action='store_true', help='capture with btmon (Linux)')
    ap.add_argument('--restart-radio', action='store_true',
                    help='`ble off` and `ble on` before the scenarios, so console.log replays from the chip\'s bring-up')
    ap.add_argument('--profile', choices=['cable', 'battery'], help='hold this Bluetooth timing for the run (`ble profile`), checked after each scenario')
    ap.add_argument('--air', action='store_true',
                    help='over the air alone, with no USB console: the watch\'s own lines come from its log (`log since`)')
    ap.add_argument('--phone-adapter', help='the adapter the phone uses (BlueZ, `hci1`); the default one otherwise')
    ap.add_argument('--strap', default='hci0',
                    help='where the strap runs: a BlueZ adapter for hr-sim.py, or `bumble:TRANSPORT` for hr-sim-bumble.py')
    ap.add_argument('--strap-flags', default='', help='hr-sim-bumble.py\'s misbehaviour, as one string ("--att-delay 3")')
    ap.add_argument('--scan-seconds', type=int, default=5, choices=range(1, 11), metavar='1..10')
    ap.add_argument('--strap-address', help='the address `hr` chooses, as `ble scan` prints it; by default the strap\'s own')
    ap.add_argument('--strap-seconds', type=float, default=30, help='seconds a strap scenario watches it live')
    ap.add_argument('--strap-hold', type=float, default=15,
                    help='seconds before a misbehaving strap hangs up, vanishes, or adds its service')
    ap.add_argument('--strap-soak-minutes', type=float, default=30)
    ap.add_argument('--out', type=Path)
    a = ap.parse_args()
    a.scenarios = [s.strip() for s in a.scenarios.split(',') if s.strip()]
    a.strap_flags = shlex.split(a.strap_flags)
    if a.strap_flags and not a.strap.startswith('bumble:'):
        ap.error('--strap-flags are hr-sim-bumble.py\'s: give --strap bumble:TRANSPORT')
    if a.phone_adapter and not sys.platform.startswith('linux'):
        ap.error('--phone-adapter needs Linux (BlueZ)')
    unknown = set(a.scenarios) - set(SCENARIOS)
    if unknown:
        ap.error(f'unknown scenarios: {", ".join(sorted(unknown))}')
    if not a.scenarios:
        ap.error('no scenarios')
    if a.install and not a.restore:
        ap.error('--install needs --restore, the running image to put back')
    if a.btmon and not sys.platform.startswith('linux'):
        ap.error('--btmon needs Linux')
    if a.air and (a.install or a.restart_radio or a.port):
        ap.error('--air has no cable: --install, --restart-radio and --port need one')

    out = a.out or ROOT / 'target/ble-suite' / time.strftime('%Y%m%d-%H%M%S')
    try:
        out.mkdir(parents=True, exist_ok=False)
    except FileExistsError:
        sys.exit(f'ble-suite.py: {out} already exists; pick a new --out')
    global START
    START = time.time()
    sys.stdout = Tee(sys.stdout, out / 'suite.log')
    result = {'started': time.strftime('%Y-%m-%dT%H:%M:%S%z'), 'argv': sys.argv[1:], 'scenarios': []}
    try:
        ok = asyncio.run(run(a, out, result))
    except (KeyboardInterrupt, asyncio.CancelledError):
        ok = False
        result.setdefault('stopped', 'interrupted')
    except Exception as e:
        ok = False
        result['stopped'] = repr(e)
        traceback.print_exc(file=sys.stdout)
    result['finished'] = time.strftime('%Y-%m-%dT%H:%M:%S%z')
    result['passed'] = bool(ok) and 'stopped' not in result and result.get('restored', True) is not False \
        and result.get('capture') != 'failed'
    (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    print(f'\n{"PASSED" if result["passed"] else "FAILED"}; see {out}', flush=True)
    for s in result['scenarios']:
        print(f'  {"pass" if s["passed"] else "FAIL"}  {s["name"]} ({s["seconds"]} s) {s["measurements"]}', flush=True)
    if result.get('capture') == 'failed':
        print('  btmon: the capture failed', flush=True)
    elif result.get('failed_to_establish') is not None:
        print(f'  btmon: {result["failed_to_establish"]} connections failed to establish (0x3E)', flush=True)
        if 'capture_counts' in result:
            print(f'  btmon, the watch\'s links: {said_counts(result["capture_counts"])}', flush=True)
    sys.exit(0 if result['passed'] else 1)


if __name__ == '__main__':
    main()
