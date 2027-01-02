#!/usr/bin/env python3
"""The watch's console over Bluetooth: pairing, commands and application updates, from a
Linux or Mac host. The watch needs its radio on (`ble on`).

    wrist-ble.py --pair                     pair and bond, confirmed over the USB console
    wrist-ble.py --pair (macOS)             pair, the operator comparing the Mac's number with the watch's
    wrist-ble.py "ble;boot"                 send commands, print the answers
    wrist-ble.py --update app.bin           stage, verify, write, reset, wait until kept
    wrist-ble.py --revert                   put back the image the last kept update replaced
    wrist-ble.py --listen 30                just print the console for 30 s

Needs `bleak` (pip install bleak) and, for --update over USB-less links, a bond. Finds the
watch by its advertised name (--name, default UNA); the watch takes one central at a time.

The console answers only a bonded central over an encrypted link. BlueZ keeps the watch's
GATT table for a bonded watch; after a build that changes the table, remove the watch from
this host (`bluetoothctl remove <address>`) and pair again. A watch that keeps a bond takes no
other central until pairing is opened, so --pair first sends `ble pairing open` on its console,
and `ble pairing close` if the pairing fails; the new bond closes it otherwise. --pair (Linux, BlueZ)
registers a D-Bus agent that displays and confirms, asks BlueZ to pair, and when BlueZ asks
whether the number matches, reads the watch's own number from its USB console (`ble`), sends
`ble yes` there if they agree, and accepts. No button on the watch is pressed. On macOS, where
no program sees the Mac's number, --pair holds the USB console, connects so that macOS asks to
pair, shows the watch's number as it comes and asks the operator whether the Mac shows the same:
the answer goes to the watch, and the operator clicks the Mac's own dialog. For tests,
--host-answer and --watch-answer give either side's answer (yes, no, none for the watch,
never or cancel for the host; select is the watch's yes by its own button), --host-delay keeps
the host's back, as a person at a dialog does, --switch then checks that Select just after the
pairing is not the radio's switch, and --command-file sends the watch's into a logger's command file
(as `tools/wrist-session.py` reads it) with each step as a `== host` mark.

The service is Nordic-UART-shaped: RX (we write, with response) 6E400002-..., TX (it
notifies) 6E400003-.... A write is one or more command lines, the last one's newline optional.
At the default ATT MTU the chip took a write of 150 bytes and refused one of 232 (HARDWARE.md): BlueZ
and macOS ask for a larger MTU by themselves, an Android app must.
An update is the console's own `update <len> <crc>` followed by the
raw bytes in writes of the negotiated MTU minus three, each acknowledged before the next. The chip
can report one write twice, so a client may put a tag before a command: one byte, 0x80 plus a
sequence from 0 to 63, which no UTF-8 text starts with. The watch takes the tag off, and drops a write
with a sequence of 1 to 63 that is the same, tag and all, as the one before it on the link. Sequence 0
always runs: a client starts with it, on `ping`, since another may have used the link before it, then
counts 1 to 63 and round to 1. An image's bytes carry no tag. On
BlueZ, which connects at 30 ms, the tool first asks the watch for 15 ms on this connection
(`ble interval now 12 12`). After the reset it connects again and waits for `state boot`:
the new image keeps itself once an encrypted link is up, which is how an update without a
cable is kept.
"""
import argparse
import asyncio
import re
import sys
import time
import zlib

from bleak import BleakClient, BleakScanner

import wrist_port
from wrist_port import RX, AirConsole as Console, air_send as send

DEFAULT_MTU = 23
ATT_HEADER = 3
# The console characteristics' value size, CONSOLE_VALUE_LEN in wrist-bluenrg2's server table.
VALUE_LEN = 244


async def acquire_mtu(client):
    """BlueZ reports 23 for a bonded watch until asked, and only `AcquireWrite` on a
    characteristic we may write without response answers; the other backends know already."""
    backend = getattr(client, "_backend", None)
    if not hasattr(backend, "_acquire_mtu"):
        return
    from bleak.backends.bluezdbus import defs
    from dbus_fast import Message
    import os
    char = client.services.get_characteristic(RX)
    for _ in range(5):
        try:
            reply = await backend._bus.call(Message(
                destination=defs.BLUEZ_SERVICE, path=char.obj[0],
                interface=defs.GATT_CHARACTERISTIC_INTERFACE,
                member="AcquireWrite", signature="a{sv}", body=[{}]))
            if reply.message_type.name == "ERROR":
                raise RuntimeError(reply.body)
            os.close(reply.unix_fds[0])
            backend._mtu_size = reply.body[1]
            return
        except Exception as e:
            err = e
            await asyncio.sleep(1)
    print(f"-- could not read the MTU ({err}); using {DEFAULT_MTU}", flush=True)


def mtu_of(client):
    return client.mtu_size or DEFAULT_MTU


async def fast_interval(client, con):
    """BlueZ connects at 30 ms and never moves; ask for 15 ms on this connection only."""
    if not hasattr(getattr(client, "_backend", None), "_acquire_mtu"):
        return
    print(f"-- {await wrist_port.air_hasten(client, con) or 'interval unknown'}", flush=True)


async def transfer(client, con, path, chunk_pace, chunk_max=VALUE_LEN):
    image = open(path, "rb").read()
    crc = zlib.crc32(image) & 0xFFFFFFFF
    mtu = mtu_of(client)
    chunk = max(DEFAULT_MTU - ATT_HEADER, min(chunk_max, mtu - ATT_HEADER))
    print(f"-- update {len(image)} bytes, crc {crc:08X}, mtu {mtu}, chunks of {chunk}", flush=True)
    # The answer can arrive before the write's own response does.
    since = len(con.lines)
    await send(client, f"update {len(image)} {crc:08X}")
    if not await con.wait_for(["send "], 5, since):
        print("-- the watch did not open a transfer", flush=True)
        return False
    t0 = time.time()
    # Writes with response: each chunk is acknowledged before the next, so the watch's event
    # queue is never outrun.
    tenth = 0
    for i in range(0, len(image), chunk):
        since = len(con.lines)
        await client.write_gatt_char(RX, image[i:i + chunk], response=True)
        if chunk_pace:
            await asyncio.sleep(chunk_pace)
        sent = min(i + chunk, len(image))
        if sent * 10 // len(image) > tenth and sent < len(image):
            tenth = sent * 10 // len(image)
            left = (time.time() - t0) * (len(image) - sent) / sent
            print(f"-- {tenth * 10} % sent, about {left:.0f} s left", flush=True)
    print(f"-- sent in {time.time() - t0:.1f} s; waiting for the watch to verify and write", flush=True)
    line = await con.wait_for(["[update] ok", "error", "mismatch", "abandoned"], 90, since)
    if line and " ok " in line:
        return True
    if line is None:
        # The ok line can be lost while the core stalls on flash; the loader's state is the truth.
        since = len(con.lines)
        await send(client, "boot")
        state = await con.wait_for(["[boot] state"], 5, since)
        if state and "swap" in state:
            print("-- the watch reports the swap marked; taking that as success", flush=True)
            return True
    print(f"-- transfer failed: {line}", flush=True)
    return False


def on(adapter):
    """bleak's argument for a named adapter (BlueZ's `hci1`); none for the default."""
    return {"bluez": {"adapter": adapter}} if adapter else {}


# The answer when no scan found the watch, apart from a failed command, pairing or update.
NOT_FOUND = 3


async def find(name, timeout=15, adapter=None, scans=2):
    """The watch, from up to `scans` scans of `timeout` s each: a host's scan can miss an advertiser."""
    for scan in range(scans):
        print(f"-- looking for {name}" if not scan else "-- not found; scanning again", flush=True)
        device = await BleakScanner.find_device_by_name(name, timeout=timeout, **on(adapter))
        if device is not None:
            return device
    print("-- not found (`ble` over USB says whether it advertises; a stale link needs `ble disconnect`)",
          flush=True)
    return None


async def attach(client, con, pairing=False):
    """Subscribe to TX and ping (`wrist_port.air_attach`); False, said why, when nothing answers, pointing at
    --pair unless `pairing`, where an unanswered write is the pairing's first step."""
    why = await wrist_port.air_attach(client, con)
    if why and (pairing or why != "no answer"):
        print(f"-- {why}", flush=True)
    if why and not pairing:
        print("-- the write timed out: run again (or --pair, if this host is not bonded)" if "TimeoutError" in why
              else "-- no answer over the air: is this host bonded? (--pair)", flush=True)
    return why is None


async def wait_kept(name, timeout, adapter=None):
    """After the reset: connect again and wait for the loader's state to read `boot`."""
    end = time.time() + timeout
    await asyncio.sleep(5)
    while time.time() < end:
        device = await find(name, timeout=10, adapter=adapter, scans=1)
        if device is None:
            continue
        con = Console()
        try:
            async with BleakClient(device, timeout=20, **on(adapter)) as client:
                if not await attach(client, con):
                    continue
                while time.time() < end:
                    since = len(con.lines)
                    await send(client, "boot")
                    line = await con.wait_for(["[boot] state"], 3, since)
                    if line and "state boot" in line:
                        print("-- kept: state boot", flush=True)
                        return True
                    await asyncio.sleep(2)
        except Exception as e:  # a reset under the link, say
            print(f"-- {e}; trying again", flush=True)
    print("-- not kept in time; do not reset the watch, it will revert", flush=True)
    return False


def usb_command(s, text, seconds=1.0):
    s.write((text + "\r\n").encode())
    s.flush()
    end = time.time() + seconds
    buf = b""
    while time.time() < end:
        buf += s.read(4096)
    return buf.decode("utf-8", "replace")


SELECT = "press select"
# What the watch says of a press of Select it acted on.
PRESSED = "short press Select"
# A press is the watch's yes only once its digits have been up a moment.
READ_S = 1.0
# How long after a pairing ends Select on the Bluetooth page is the radio's switch again, with room.
SETTLED_S = 3.0


def pairing_answers(host_answer, watch_answer, shown, theirs):
    """What to send the watch (`ble yes`, `ble no`, a press of Select or None) and what the host's
    agent does (`yes`, `no`, `never` or `cancel`) once BlueZ shows `shown`. `match` answers by
    comparing it with the watch's own number, `theirs` (None when unknown)."""
    agree = theirs is not None and theirs == shown
    watch = {"match": "yes" if agree else "no", "none": None}.get(watch_answer, watch_answer)
    host = {"match": "yes" if agree else "no"}.get(host_answer, host_answer)
    return (SELECT if watch == "select" else f"ble {watch}" if watch else None), host


def radio_on(status):
    """Whether `ble`'s answer says the radio is on."""
    return not radio_off(status) and ("advertising" in status or "connected" in status)


def radio_off(status):
    """Whether the watch says the radio is off: silence says nothing."""
    return "[ble] off" in status or "radio=off" in status


async def switch_check(command, mark):
    """With a pairing just ended and the Bluetooth page up: a Select now is one meant for the
    pairing and must leave the radio on, and one `SETTLED_S` later is the switch. `command` sends
    the watch a line and returns what it says in the seconds given. The radio is left on."""
    ended = time.time()
    try:
        early = await command(SELECT, 0.2) + await command("ble", 0.5)
        kept = PRESSED in early and radio_on(early)
        mark(f"Select just after the pairing: the radio {'is still on' if kept else 'did not stay on: FAILED'}")
        await asyncio.sleep(max(0.0, ended + SETTLED_S - time.time()))
        late = await command(SELECT, 0.2) + await command("ble", 0.5)
        switched = PRESSED in late and radio_off(late)
        mark(f"Select {SETTLED_S:g} s after it: the radio {'is off' if switched else 'did not go off: FAILED'}")
    finally:
        await command("ble on", 0.5)
    return kept and switched


class UsbLines:
    """The USB console's lines as they come, read by a thread of their own, each shown with `echo`."""

    def __init__(self, s, echo=lambda text: print(f"   usb: {text}", flush=True)):
        import threading
        self.s, self.echo, self.lines = s, echo, []
        self.stopping = threading.Event()
        self.lock = threading.Lock()
        self.thread = threading.Thread(target=self._read, daemon=True)
        self.thread.start()

    def _read(self):
        buf = b""
        while not self.stopping.is_set():
            buf += self.s.read(4096)
            while b"\n" in buf:
                line, buf = buf.split(b"\n", 1)
                text = line.decode("utf-8", "replace").rstrip("\r")
                self.lines.append(text)
                self.echo(text)

    def send(self, text):
        with self.lock:
            wrist_port.write_command(self.s, text)

    async def wait(self, pattern, since, timeout):
        """The first line from `since` matching `pattern`, or None after `timeout`."""
        end = time.time() + timeout
        while time.time() < end:
            for line in self.lines[since:]:
                if re.search(pattern, line):
                    return line
            await asyncio.sleep(0.05)
        return None

    def close(self):
        self.stopping.set()
        self.thread.join(2)


async def answered(attaching):
    """Whether `attach` found the console answering; False, said why, if it failed."""
    try:
        return await attaching
    except Exception as e:
        print(f"-- the link: {e!r}", flush=True)
        return False


async def asked(ask, prompt):
    """`ask(prompt)` in a thread of its own, which Ctrl-C does not wait for as it waits for the executor's."""
    import threading
    loop = asyncio.get_running_loop()
    reply = loop.create_future()

    def settle(f):
        try:
            loop.call_soon_threadsafe(lambda: reply.done() or f())
        except RuntimeError:  # the run already over
            pass

    def run():
        try:
            got = ask(prompt)
        except BaseException as e:
            settle(lambda: reply.set_exception(e))
        else:
            settle(lambda: reply.set_result(got))
    threading.Thread(target=run, daemon=True).start()
    return await reply


NUMBER = r"\[ble\] pairing: the central shows a number; if it is (\d{6})|COMPARE with the central's number, then `ble yes` or `ble no`: (\d{6})"
OUTCOME = r"^\[ble\] (paired|pairing failed.*)$"


def read_answer(prompt):
    """The operator's line; `input` would hold the interpreter's exit on a terminal until Enter."""
    print(prompt, end="", flush=True)
    return sys.stdin.readline()


# Seconds a number may follow a first write that failed.
NUMBER_AFTER_S = 5


async def pair_by_hand(name, port, watch_answer="ask", ask=read_answer, adapter=None, timeout=60):
    """Pair where the host's number can't be read (macOS): connect so that the host asks to pair, show the
    watch's number as the watch says it, and send the watch the operator's answer (`watch_answer` "ask"), or
    `yes`, `no`, or nothing ("none")."""
    usb = UsbLines(wrist_port.open_console(port))
    opened = paired = False
    try:
        since = len(usb.lines)
        usb.send("ble")
        status = await usb.wait(r"^\[ble\] (advertising|connected|up|off)", since, 3)
        if not status or not re.match(r"\[ble\] (advertising|connected)", status):
            print(f"-- the watch's radio is not advertising: {status}", flush=True)
            return 1
        usb.send("ble pairing open")
        opened = True
        device = await find(name, adapter=adapter)
        if device is None:
            return NOT_FOUND
        con = Console()
        since = len(usb.lines)
        async with BleakClient(device, timeout=20, **on(adapter)) as client:
            print("-- connected; the console needs a bond, so the host should now ask to pair", flush=True)
            attached = asyncio.ensure_future(attach(client, con, pairing=True))
            end = time.time() + timeout
            number = None
            # A first write that failed may still have started the pairing: its number can come after.
            while number is None and not (attached.done() and not attached.exception() and attached.result()) \
                    and time.time() < end:
                if attached.done():
                    end = min(end, time.time() + NUMBER_AFTER_S)
                found = await usb.wait(NUMBER, since, 0.2)
                number = next(filter(None, re.search(NUMBER, found).groups())) if found else None
            if number is None:
                ok = await answered(attached)
                print("-- already bonded: the console answered" if ok else "-- the watch never showed a number",
                      flush=True)
                return 0 if ok else 1
            # A bonded central that came back first reads as paired too.
            since = usb.lines.index(found, since)
            print(f"\n   The watch's number is {number}. Click Connect (or Pair) on the host's dialog if it shows "
                  f"{number}; cancel it if not.\n", flush=True)
            answer = watch_answer
            if answer == "ask":
                reply = await asked(ask, f"   Does the host show {number}? [y/n] ")
                answer = "yes" if reply.strip().lower() in ("y", "yes") else "no"
            if answer != "none":
                print(f"-- to the watch: ble {answer}", flush=True)
                usb.send(f"ble {answer}")
            outcome = await usb.wait(OUTCOME, since, timeout)
            print(f"-- {outcome or 'no outcome from the watch'}", flush=True)
            ok = await answered(attached)
            if outcome == "[ble] paired" and not ok:
                # The first write can wait out the pairing and give up; the bond is there now, and the
                # subscription still held.
                ok = await answered(wrist_port.air_ping(client, con, 3))
            if ok:
                print("-- the console answered over the bonded link", flush=True)
        paired = ok and outcome == "[ble] paired"
        since = len(usb.lines)
        usb.send("ble bonds")
        print(f"-- {await usb.wait(r'bonded devices', since, 3)}", flush=True)
        return 0 if paired else 1
    finally:
        if opened and not paired:
            usb.send("ble pairing close")
        usb.close()


def read_by_a_session(path):
    """Whether a session holds the command file at `path` locked."""
    import fcntl
    try:
        f = open(path, "rb")
    except FileNotFoundError:
        return False
    with f:
        try:
            fcntl.flock(f, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
        fcntl.flock(f, fcntl.LOCK_UN)
        return False


async def pair(name, port, host_answer="match", watch_answer="match", commands=None, hold=0.0, adapter=None,
               host_delay=0.0, switch=False):
    """Pair through BlueZ with an agent of our own. The watch's half goes over USB or, with
    `commands`, into a logger's command file, where every step is also written as a `== host` mark."""
    from dbus_fast import BusType, DBusError, Message, Variant
    from dbus_fast.aio import MessageBus
    from dbus_fast.service import ServiceInterface, method

    if commands:
        # A session takes the lock on a file put in place of its own at its next poll.
        for _ in range(5):
            if read_by_a_session(commands):
                break
            await asyncio.sleep(0.1)
        else:
            print(f"-- no wrist-session.py reads {commands}: start one, or pair over --port", flush=True)
            return 1
    usb = None if commands else wrist_port.open_console(port)
    loop = asyncio.get_running_loop()
    t0 = time.time()

    def mark(text):
        print(f"-- {time.time() - t0:8.3f} {text}", flush=True)
        if commands:
            with open(commands, "a") as f:
                f.write(f"== host {text}\n")

    async def tell_watch(text):
        mark(f"to the watch: {text}")
        if commands:
            with open(commands, "a") as f:
                f.write(text + "\n")
        else:
            await loop.run_in_executor(None, usb_command, usb, text, 0.5)

    async def pairing_window(state):
        if commands or usb is not None:
            await tell_watch(f"ble pairing {state}")

    async def watch_number():
        if usb is None:
            return None
        for _ in range(20):
            text = await loop.run_in_executor(None, usb_command, usb, "ble", 0.5)
            found = re.search(r"COMPARE with the central's number, then `ble yes` or `ble no`: (\d{6})", text)
            if found:
                return int(found.group(1))
        return None

    dev = None
    never = asyncio.Event()

    class Agent(ServiceInterface):
        def __init__(self):
            super().__init__("org.bluez.Agent1")

        @method()
        def Release(self):
            pass

        @method()
        async def RequestConfirmation(self, device: "o", passkey: "u"):
            mark(f"BlueZ shows {passkey:06d}")
            theirs = await watch_number()
            if usb is not None:
                mark(f"the watch shows {theirs if theirs is None else f'{theirs:06d}'}")
            watch, host = pairing_answers(host_answer, watch_answer, passkey, theirs)
            if watch:
                if watch == SELECT:
                    await asyncio.sleep(READ_S)
                await tell_watch(watch)
            if host_delay:
                mark(f"the host waits {host_delay:g} s")
                await asyncio.sleep(host_delay)
            mark(f"the host answers {host}")
            if host == "no":
                raise DBusError("org.bluez.Error.Rejected", "refused")
            if host == "cancel":
                await dev.call_cancel_pairing()
            if host in ("never", "cancel"):
                await never.wait()

        @method()
        def RequestAuthorization(self, device: "o"):
            pass

        @method()
        def AuthorizeService(self, device: "o", uuid: "s"):
            pass

        @method()
        def RequestPinCode(self, device: "o") -> "s":
            raise DBusError("org.bluez.Error.Rejected", "numeric comparison only")

        @method()
        def DisplayPinCode(self, device: "o", pincode: "s"):
            pass

        @method()
        def RequestPasskey(self, device: "o") -> "u":
            raise DBusError("org.bluez.Error.Rejected", "numeric comparison only")

        @method()
        def DisplayPasskey(self, device: "o", passkey: "u", entered: "q"):
            pass

        @method()
        def Cancel(self):
            mark("BlueZ cancelled the pairing")

    if usb is not None:
        status = usb_command(usb, "ble", 0.5)
        if "advertising" not in status and "connected" not in status:
            print(f"-- the watch's radio is not advertising: {status.strip()}", flush=True)
            return 1
    # Opened before the search, so the window covers finding the watch as well as pairing.
    await pairing_window("open")
    paired = False
    device = await find(name, adapter=adapter)
    if device is None:
        await pairing_window("close")
        return NOT_FOUND
    path = device.details["path"]
    bus = await MessageBus(bus_type=BusType.SYSTEM).connect()

    def changed(msg):
        if msg.member == "PropertiesChanged" and msg.path == path and msg.body[0] == "org.bluez.Device1":
            seen = {k: v.value for k, v in msg.body[1].items() if k in ("Connected", "Paired", "Bonded")}
            if seen:
                mark(f"BlueZ {seen}")
    bus.add_message_handler(changed)
    await bus.call(Message(destination="org.freedesktop.DBus", path="/org/freedesktop/DBus",
                           interface="org.freedesktop.DBus", member="AddMatch", signature="s",
                           body=[f"type='signal',interface='org.freedesktop.DBus.Properties',path='{path}'"]))
    agent_path = "/rs/wrist/agent"
    bus.export(agent_path, Agent())
    bluez = bus.get_proxy_object("org.bluez", "/org/bluez", await bus.introspect("org.bluez", "/org/bluez"))
    manager = bluez.get_interface("org.bluez.AgentManager1")
    await manager.call_register_agent(agent_path, "DisplayYesNo")
    await manager.call_request_default_agent(agent_path)
    obj = bus.get_proxy_object("org.bluez", path, await bus.introspect("org.bluez", path))
    dev = obj.get_interface("org.bluez.Device1")
    props = obj.get_interface("org.freedesktop.DBus.Properties")

    async def connected():
        try:
            return (await props.call_get("org.bluez.Device1", "Connected")).value
        except DBusError:  # BlueZ drops a device it didn't pair
            return False
    try:
        if (await props.call_get("org.bluez.Device1", "Paired")).value:
            if (host_answer, watch_answer) == ("match", "match") and not switch:
                print("-- already paired; remove the watch from this host's devices first to pair again", flush=True)
                return 0
            mark(f"already paired, so no answer was given (host: {host_answer}, watch: {watch_answer}); "
                 f"remove the watch from this host's devices first")
            return 1
        mark(f"pairing with {device.address} (host: {host_answer}, watch: {watch_answer})")
        try:
            await asyncio.wait_for(dev.call_pair(), 90)
            ok = not switch or await switch_check(lambda text, s: loop.run_in_executor(None, usb_command, usb, text, s), mark)
            await props.call_set("org.bluez.Device1", "Trusted", Variant("b", True))
            paired = ok
            mark("paired, bonded and trusted" if ok else "paired and bonded, but --switch failed")
        except (DBusError, asyncio.TimeoutError) as e:
            mark(f"pairing failed: {e!r}")
            ok = False
        if hold:
            mark(f"holding {hold:g} s")
            await asyncio.sleep(hold)
        if await connected():
            await dev.call_disconnect()
            mark("disconnected")
        if usb is not None:
            print(usb_command(usb, "ble bonds" if ok else "ble", 1.0).strip(), flush=True)
        return 0 if ok else 1
    finally:
        never.set()
        await manager.call_unregister_agent(agent_path)
        if not paired:
            await pairing_window("close")
        bus.disconnect()


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("commands", nargs="?", default="", help="commands separated by ;")
    ap.add_argument("--name", default=wrist_port.NAME)
    ap.add_argument("--adapter", help="the host's adapter to use (BlueZ: hci1); the default one otherwise")
    ap.add_argument("--pair", action="store_true",
                    help="pair and bond, confirmed over USB (BlueZ); on macOS the operator compares the numbers")
    ap.add_argument("--port", help="the watch's USB console, for --pair")
    ap.add_argument("--host-answer", choices=["match", "yes", "no", "never", "cancel"], default="match",
                    help="--pair: the host's answer to the number (match: yes when it is the watch's)")
    ap.add_argument("--watch-answer", choices=["match", "yes", "no", "none", "select"], default="match",
                    help="--pair: what to send the watch when the number shows (none: nothing; select: a press of "
                         "Select, BlueZ)")
    ap.add_argument("--host-delay", type=float, default=0.0,
                    help="--pair: seconds the host's answer waits after the watch's (BlueZ)")
    ap.add_argument("--switch", action="store_true",
                    help="--pair: Select just after the pairing must leave the radio on, and 3 s later switch it off; "
                         "it is left on (BlueZ, over --port)")
    ap.add_argument("--command-file", help="--pair: a logger's command file for the watch's answers and the marks, "
                                       "in place of the USB console")
    ap.add_argument("--hold", type=float, default=0.0, help="--pair: seconds to keep the link after pairing")
    ap.add_argument("--update", help="application image to send")
    ap.add_argument("--revert", action="store_true",
                    help="put back the image the last kept update replaced (`update revert`), reset, wait until kept")
    ap.add_argument("--listen", type=float, default=2.0, help="seconds to keep listening at the end")
    ap.add_argument("--no-reset", action="store_true", help="after an update, do not send reset")
    ap.add_argument("--keep-interval", action="store_true", help="do not ask for 15 ms before a transfer")
    ap.add_argument("--chunk", type=int, default=VALUE_LEN, help="largest write of a transfer, in bytes")
    ap.add_argument("--pace", type=float, default=0.0, help="extra seconds between chunks of a transfer")
    args = ap.parse_args()

    if args.pair and not sys.platform.startswith("linux"):
        if args.command_file or args.host_answer != "match" or args.host_delay or args.switch or args.watch_answer == "select":
            ap.error("on this host the operator answers the host's dialog: --command-file, --host-answer, --host-delay, "
                     "--switch and --watch-answer select are BlueZ's")
        answer = "ask" if args.watch_answer == "match" else args.watch_answer
        return await pair_by_hand(args.name, args.port, answer, adapter=args.adapter)
    if args.pair:
        if args.command_file and "match" in (args.host_answer, args.watch_answer):
            ap.error("--command-file can't read the watch's number: give --host-answer and --watch-answer")
        if not 0 <= args.host_delay <= 20:
            ap.error("--host-delay is 0 to 20 s: the watch gives a pairing 30 s")
        if args.switch and args.command_file:
            ap.error("--switch reads the watch's answers: give --port, not --command-file")
        return await pair(args.name, args.port, args.host_answer, args.watch_answer, args.command_file, args.hold,
                          args.adapter, args.host_delay, args.switch)
    if args.revert and args.update:
        ap.error("--revert and --update are two different updates: give one")
    return await run(args.name, args.commands, args.update, args.listen, not args.no_reset,
                     args.keep_interval, args.chunk, args.pace, args.revert, args.adapter)


async def revert(client, con):
    """`update revert`: whether the watch marked the image it replaced."""
    since = len(con.lines)
    await send(client, "update revert")
    line = await con.wait_for(["[update] revert ok", "[update] revert:", "[update] error"], 90, since)
    if line and "revert ok" in line:
        return True
    if line is None:
        # As after a transfer, the ok line can be lost while the core writes flash.
        since = len(con.lines)
        await send(client, "boot")
        state = await con.wait_for(["[boot] state"], 5, since)
        if state and "swap" in state:
            print("-- the watch reports the swap marked; taking that as success", flush=True)
            return True
    print(f"-- revert refused: {line}", flush=True)
    return False


async def run(name, commands="", update=None, listen=2.0, reset=True, keep_interval=False, chunk=VALUE_LEN, pace=0.0,
              go_back=False, adapter=None):
    """Commands, then an update or a revert if one is asked for; 0 once it is done (with
    `reset`, once kept), NOT_FOUND if the watch was never found."""
    device = await find(name, adapter=adapter)
    if device is None:
        return NOT_FOUND
    con = Console()
    async with BleakClient(device, timeout=20, **on(adapter)) as client:
        if not await attach(client, con):
            return 1
        await acquire_mtu(client)
        print(f"-- mtu {mtu_of(client)}", flush=True)
        ok = True
        for cmd in [c.strip() for c in commands.split(";") if c.strip()]:
            await send(client, cmd)
            await asyncio.sleep(0.5)
        if update and not keep_interval:
            await fast_interval(client, con)
        if update:
            ok = await transfer(client, con, update, pace, chunk)
        elif go_back:
            ok = await revert(client, con)
        if go_back:
            update = "the revert"
        if ok and update and reset:
            print("-- reset sent", flush=True)
            await send(client, "reset")
            await asyncio.sleep(0.5)
        else:
            await asyncio.sleep(listen)
    if ok and update and reset:
        return 0 if await wait_kept(name, 120, adapter) else 1
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
