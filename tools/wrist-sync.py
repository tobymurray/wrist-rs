#!/usr/bin/env python3
"""Save the watch's finished workouts as FIT files over Bluetooth, from a bonded Linux or Mac host.

    tools/wrist-sync.py [--out DIR] [--ack] [WORKOUT ...]    save those not yet in DIR, or only these
    tools/wrist-sync.py --list                               list them

WORKOUT is the first digits of its name on the watch, four or more. DIR also gets wrist-rs.json, how
far this folder has got; without it the next run lists everything again, and fetches only what is
missing. Use one folder for each watch. --ack tells the watch each workout is safely stored, so that
it does not warn before dropping one.

This is also an example client of the sync service, written from
crates/wrist-sync-proto/PROTOCOL.md. `wrist_sync_pb2.py` is protoc's output for the schema there:

    protoc -I crates/wrist-sync-proto/proto --python_out=tools wrist_sync.proto
"""
import argparse
import asyncio
import errno
import fcntl
import hashlib
import json
import os
import random
import re
import struct
import sys
import zlib
from datetime import date, datetime, timezone
from pathlib import Path

import wrist_port

try:
    import wrist_sync_pb2 as pb
except Exception:  # none, or one older than wrist_sync_pb2.py
    sys.exit('protobuf is needed: pip install -r tools/requirements-ble.txt')

SERVICE = 'e38a0001-0971-4718-85f6-7e2914de1c94'
CONTROL = 'e38a0002-0971-4718-85f6-7e2914de1c94'
EVENTS = 'e38a0003-0971-4718-85f6-7e2914de1c94'
PROTOCOL = 2

# --- Frames ---

HEADER = struct.Struct('<HBH')
MORE, CONTINUES, START = 1, 2, 4
WINDOW = 256  # how far on the next frame may be, once there was a start
MAX_MESSAGE = 512
ROOM = 20  # what a write carries at the default MTU
MOST_ROOM = 244  # Control's `max_len` in wrist-bluenrg2's server table


class Sender:
    """Splits messages into frames, numbered across them."""

    def __init__(self, seq=0):
        self.seq = seq
        self.began = None

    def start(self):
        """The frame that begins the numbering anew, at a random number other than the last one drawn."""
        drawn = random.choice([n for n in range(0x10000) if n != self.began])
        self.began, self.seq = drawn, (drawn + 1) & 0xFFFF
        return HEADER.pack(drawn, START, 0)

    def frames(self, message, room=ROOM):
        size = room - HEADER.size
        frames = []
        for at in range(0, len(message) or 1, size):
            flags = (CONTINUES if at else 0) | (MORE if at + size < len(message) else 0)
            part = message[at:at + size]
            frames.append(HEADER.pack(self.seq, flags, len(part)) + part)
            self.seq = (self.seq + 1) & 0xFFFF
        return frames


class Receiver:
    """Puts messages back together."""

    def __init__(self, capacity=MAX_MESSAGE):
        self.capacity = capacity
        self.last = None
        self.began = None  # the number of the last start
        self.message = None  # being built
        self.reached = None  # the last frame of the message being built or dropped
        self.skipping = False  # the rest of a message already dropped

    def receive(self, value):
        """What one notification brings, in order: ('message', bytes), or why something was
        dropped and the frame's seq."""
        got = []
        while value:
            if len(value) < HEADER.size:
                return got + [('truncated', None)]
            seq, flags, size = HEADER.unpack_from(value)
            part, value = value[HEADER.size:HEADER.size + size], value[HEADER.size + size:]
            if len(part) < size:
                return got + [('truncated', None)]
            self._take(seq, flags, part, got)
        return got

    def _take(self, seq, flags, part, got):
        if flags == START and not part:
            if seq == self.began:
                got.append(('repeat', seq))
                return
            self._unfinished(got)
            self.began = self.last = seq
            self.skipping = False
            return
        window = 0x7FFF if self.began is None else WINDOW
        if self.last is not None and not 1 <= (seq - self.last) & 0xFFFF <= window:
            got.append(('repeat', seq))
            return
        self.last = seq
        if flags & ~(MORE | CONTINUES):
            got.append(('flags', seq))
            return
        more = bool(flags & MORE)
        if flags & CONTINUES:
            follows = self.reached is not None and seq == (self.reached + 1) & 0xFFFF
            if self.message is None or not follows:
                if not (self.skipping and follows):
                    self._unfinished(got)
                    got.append(('orphan', seq))
                self.skipping, self.reached = more, seq
                return
        else:
            self._unfinished(got)
            self.message, self.skipping = b'', False
        self.reached = seq
        self.message += part
        if len(self.message) > self.capacity:
            got.append(('too_long', seq))
            self.message, self.skipping = None, more
        elif not more:
            got.append(('message', self.message))
            self.message = None

    def _unfinished(self, got):
        if self.message is not None:
            got.append(('unfinished', self.reached))
            self.message = None


# --- Requests ---

TIMEOUT_S = 10
# A Mac pairs on the first write, while someone compares the digits.
PAIRING_S = 60
BUSY_TRIES = 10
BUSY_WAIT_S = 1


class SyncError(Exception):
    """The sync is over; what is still wanted waits for the next."""


class NoAnswer(SyncError):
    """The watch was too busy for a request however often it was asked, or never answered it, or the
    link dropped before it did."""


class Busy(NoAnswer):
    """The watch was busy each time."""


class Unanswered(asyncio.TimeoutError):
    """A request went, and its answer did not come in time."""


class Refused(Exception):
    """The watch answered a request with an error."""

    def __init__(self, code):
        super().__init__(f'the watch answered {pb.ErrorCode.Name(code) if code in pb.ErrorCode.values() else code}')
        self.code = code


class Session:
    """A client's requests and their answers, one at a time; `write(value)` sends at most `room` bytes
    to Control, and what Events notifies goes to `notified`."""

    def __init__(self, write, log=lambda text: None, room=ROOM):
        self.write = write
        self.room = room
        self.log = log
        self.sender = Sender()
        self.receiver = Receiver()
        self.next_id = 0
        self.hellos = []
        self.greeted = False  # whether the last of them has been answered
        self.waiting = None  # the id asked and the future of its answer
        self.ended = None  # why nothing more can be asked
        self.replaced = False  # whether another program has the link now
        self.began_again = False
        self.served = ()
        self.changed = False  # files became ready since the last listing began
        self.answers = 0  # requests answered with anything but BUSY

    def notified(self, value):
        for what, detail in self.receiver.receive(bytes(value)):
            if what != 'message':
                self.log(f'dropped a frame: {what}')
                continue
            try:
                message = pb.FromWatch.FromString(detail)
            except Exception as e:
                self.log(f'dropped a message: {e}')
                continue
            if message.WhichOneof('kind') == 'reply':
                self._answered(message.reply)
            elif message.event.WhichOneof('body') == 'files_changed':
                self.changed = True
            else:
                self.log(f"event: {message.event.WhichOneof('body')}")

    def _answered(self, reply):
        if self.hellos and reply.to == self.hellos[-1]:
            self.greeted = True
        # Hellos are answered in order, so before ours is, another's came earlier.
        if reply.WhichOneof('body') == 'hello' and reply.to not in self.hellos and self.greeted:
            self.replaced = True
            self.end('another program on this computer has begun a sync with the watch')
        elif self.waiting and self.waiting[0] == reply.to and not self.waiting[1].done():
            self.waiting[1].set_result(reply)
        else:
            self.log(f'an answer to {reply.to}, which is not waited for')

    def end(self, why, unanswered=SyncError):
        self.ended = self.ended or SyncError(why)
        if self.waiting and not self.waiting[1].done():
            self.waiting[1].set_exception(unanswered(str(self.ended)))

    def lost(self):
        self.end('the link to the watch dropped: run again', NoAnswer)

    async def _once(self, request, start=b''):
        if self.ended:
            raise self.ended
        request.id = self.next_id
        self.next_id = self.next_id % 0xFFFFFFFF + 1
        answer = asyncio.get_running_loop().create_future()
        self.waiting = request.id, answer
        try:
            frames = self.sender.frames(request.SerializeToString(), self.room)
            if start and len(start) + len(frames[0]) <= self.room:
                frames[0] = start + frames[0]
            elif start:
                frames.insert(0, start)
            for frame in frames:
                await self.write(frame)
            try:
                reply = await asyncio.wait_for(answer, TIMEOUT_S)
            except asyncio.TimeoutError:
                raise Unanswered
        finally:
            self.waiting = None
            answer.cancel()
        if reply.WhichOneof('body') == 'error':
            raise Refused(reply.error.code)
        return reply

    async def _begin(self):
        start = self.sender.start()
        self.next_id = random.randrange(1, 1 << 32)
        self.hellos.append(self.next_id)
        self.greeted = False
        try:
            reply = await self._once(pb.ToWatch(hello=pb.Hello(
                client='wrist-sync.py', client_version='2', protocol_min=PROTOCOL, protocol_max=PROTOCOL)), start)
        except Refused as e:
            if e.code != pb.PROTOCOL:
                raise
            raise SyncError('the watch speaks another version of the sync protocol: '
                            "use the wrist-sync.py of the watch's own version")
        self.served = tuple(reply.hello.requests)
        return reply.hello.firmware

    async def _begin_again(self, why):
        """After a request without an answer, or a session the watch no longer has: once in a
        connection, and the next ends the sync."""
        if self.began_again:
            raise SyncError(f'{why}: run again')
        self.began_again = True
        self.log(f'{why}; beginning again')
        try:
            return await self._begin()
        except asyncio.TimeoutError:
            raise SyncError('the watch did not answer hello: run again')

    async def hello(self):
        """Begin the session: the watch's firmware version."""
        try:
            return await self._begin()
        except asyncio.TimeoutError:
            return await self._begin_again('the watch did not answer hello')

    async def ask(self, want, **request):
        """The `want` body of the answer to `request`, a field of ToWatch; asked again while the watch
        is busy."""
        kind = next(iter(request))
        busy = 0
        while True:
            try:
                reply = await self._once(pb.ToWatch(**request))
            except asyncio.TimeoutError as e:
                why = f'the watch did not answer {kind}'
                if self.began_again and isinstance(e, Unanswered):
                    raise NoAnswer(f'{why}: run again')
                try:
                    await self._begin_again(why)
                except SyncError as gone:
                    if self.ended or not isinstance(e, Unanswered):
                        raise
                    raise NoAnswer(str(gone))
                continue
            except Refused as e:
                if e.code == pb.NO_HELLO:
                    await self._begin_again('the watch no longer has this session')
                    continue
                if e.code != pb.BUSY:
                    self.answers += 1
                    raise
                busy += 1
                if busy == BUSY_TRIES:
                    raise Busy('the watch is busy: run again later')
                await asyncio.sleep(BUSY_WAIT_S)
                continue
            self.answers += 1
            if reply.WhichOneof('body') != want:
                raise SyncError(f"the watch answered {kind} with {reply.WhichOneof('body')}")
            return getattr(reply, want)


# --- Files ---

FILE_REQUESTS = {pb.ToWatch.LIST_FILES_FIELD_NUMBER, pb.ToWatch.READ_FILE_FIELD_NUMBER,
                 pb.ToWatch.ACK_FILE_FIELD_NUMBER}
# The watch's word for a FIT sport and sub-sport.
SPORTS = {(10, 26): 'cardio', (1, 0): 'run', (11, 0): 'walk', (64, 94): 'squash', (75, 0): 'volleyball', (15, 14): 'row'}


def digits(id):
    """A file's name as the watch shows it."""
    return f'{id & 0xFFFFFFFF:08x}'


def describe(info):
    state = {pb.READY: f'{info.size} bytes', pb.NOT_YET: 'not archived yet', pb.FAILED: 'cannot be read',
             pb.ON_DEMAND: 'not archived; can be read'}.get(info.state, f'state {info.state}')
    sport = SPORTS.get((info.sport, info.sub_sport), f'sport {info.sport}/{info.sub_sport}')
    return (f"{digits(info.id)}  {datetime.fromtimestamp(info.start).astimezone():%Y-%m-%d %H:%M}  "
            f"{sport:<10}  {state}{', synced' if info.synced else ''}")


class Listing:
    def __init__(self, cursor):
        # By whole name; a file may be in both (PROTOCOL.md, Files).
        self.ready = {}
        self.others = {}
        self.cursor = cursor
        self.archive = pb.ARCHIVE_UNSPECIFIED
        self.unread = 0

    @property
    def files(self):
        return {**self.others, **self.ready}

    @property
    def on_demand(self):
        return {id: info for id, info in self.others.items() if info.state == pb.ON_DEMAND}


async def list_files(session, cursor=b''):
    """The workouts the watch gives from `cursor` on."""
    if not FILE_REQUESTS <= set(session.served):
        raise SyncError('this watch serves no files')
    session.changed = False
    listing = Listing(cursor)
    while True:
        page = await session.ask('files', list_files=pb.ListFiles(cursor=listing.cursor))
        for info in page.files:
            if info.kind == pb.ACTIVITY:
                (listing.ready if info.state == pb.READY else listing.others)[info.id] = info
        if not page.cursor or (page.more and page.cursor == listing.cursor):
            raise SyncError("the watch's list does not go on")
        listing.cursor, listing.archive = page.cursor, page.archive
        listing.unread += page.unread
        if not page.more:
            return listing


STATE = 'wrist-rs.json'
NAME = re.compile(r'wrist-rs-(\d{8}T\d{6}Z-([0-9a-f]{8}))-[0-9a-f]{8}\.fit')
# Wrong downloads of one file before it is tried once a day.
WRONG_TRIES = 3
# Bytes of a file whose size only its end tells.
MOST_ON_DEMAND = 16 << 20


# What a disk answers that cannot flush that far, or cannot flush a folder.
CANNOT = (errno.ENOTSUP, errno.EINVAL)


def flush(fd):
    os.fsync(fd)
    if hasattr(fcntl, 'F_FULLFSYNC'):
        try:
            fcntl.fcntl(fd, fcntl.F_FULLFSYNC)
        except OSError as e:
            if e.errno not in CANNOT:
                raise


def write_whole(path, data):
    """Writes `data` under another name, and `path` once it is on the disk; then the name is too."""
    beside = path.with_name(path.name + '.new')
    with beside.open('wb') as f:
        f.write(data)
        f.flush()
        flush(f.fileno())
    os.replace(beside, path)
    folder = os.open(path.parent, os.O_RDONLY)
    try:
        flush(folder)
    except OSError as e:
        if e.errno not in CANNOT:
            raise
    finally:
        os.close(folder)


def stored(path):
    """The size and CRC-32 of the bytes held."""
    data = path.read_bytes()
    return len(data), zlib.crc32(data)


class Folder:
    """What is held, and what is kept in the state file: the list's cursor; the files owed, listed
    READY and not yet both held and acknowledged; the wrong downloads of those on demand; the files the
    watch had no answer for, to ask for `last`, the longest ago first; and the one on demand it is still
    making, to ask for `first`, as it starts again if another comes between."""

    def __init__(self, path, today=lambda: date.today().isoformat()):
        self.path = path
        self.today = today
        self.cursor = b''
        self.owed = {}
        self.wrong = {}
        self.last = []
        self.first = None
        # Those there at the start or written since: one deleted meanwhile is missed by the next run.
        self.seen = set(self.names())
        try:
            state = json.loads((path / STATE).read_text())
            cursor = bytes.fromhex(state['cursor'])
            owed = {int(id, 16): {'told': bool(o['told']), 'day': str(o['day']),
                                  **{k: int(o[k]) for k in ('start', 'record', 'size', 'crc32', 'tries')}}
                    for id, o in state['owed'].items()}
            for id, o in owed.items():
                pb.FileInfo(id=id, start=o['start'], record=o['record'])
            wrong = {int(id, 16): {'tries': int(o['tries']), 'day': str(o['day'])}
                     for id, o in state['wrong'].items()}
            last = [int(id, 16) for id in state['last']]
            first = state['first'] and int(state['first'], 16)
            self.owed, self.wrong, self.last, self.first = owed, wrong, last, first
            # The list gives a file once: the cursor holds only while the others it gave are held.
            if state['others'] == self.others(owed):
                self.cursor = cursor
        except (OSError, OverflowError, ValueError, KeyError, TypeError, AttributeError):
            pass

    @staticmethod
    def stem(id, start):
        return f'{datetime.fromtimestamp(start, timezone.utc):%Y%m%dT%H%M%SZ}-{digits(id)}'

    def file(self, id, start, crc32):
        return self.path / f'wrist-rs-{self.stem(id, start)}-{crc32:08x}.fit'

    def owed_file(self, id):
        return self.file(id, self.owed[id]['start'], self.owed[id]['crc32'])

    def names(self):
        return [p.name for p in self.path.iterdir() if NAME.fullmatch(p.name)] if self.path.is_dir() else []

    def others(self, owed):
        """A digest of the names of the files that are not owed."""
        mine = {self.file(id, o['start'], o['crc32']).name for id, o in owed.items()}
        return hashlib.sha256('\n'.join(sorted(self.seen - mine)).encode()).hexdigest()

    def write(self, path, data):
        write_whole(path, data)
        self.seen.add(path.name)

    def save(self):
        state = {'cursor': self.cursor.hex(), 'others': self.others(self.owed),
                 'owed': {f'{id:016x}': o for id, o in self.owed.items()},
                 'wrong': {f'{id:016x}': o for id, o in self.wrong.items()},
                 'last': [f'{id:016x}' for id in self.last],
                 'first': self.first and f'{self.first:016x}'}
        write_whole(self.path / STATE, json.dumps(state, indent=1).encode())

    @staticmethod
    def is_held(path, size):
        return path.is_file() and path.stat().st_size == size

    def holds(self, id):
        return self.is_held(self.owed_file(id), self.owed[id]['size'])

    def newest(self, id, start):
        """The file written last of those held under one name, or None."""
        held = [self.path / n for n in self.names() if NAME.fullmatch(n)[1] == self.stem(id, start)]
        return max(held, key=lambda p: p.stat().st_mtime_ns, default=None)

    def failed(self, o):
        """Notes in `o` that a download was wrong; whether it is from now on tried once a day."""
        o['tries'] += 1
        o['day'] = self.today()
        return o['tries'] == WRONG_TRIES

    def waits(self, o):
        return o['tries'] >= WRONG_TRIES and o['day'] == self.today()

    def take(self, listing):
        """Owes what `listing` gives that is not both held and acknowledged, and keeps its cursor."""
        for id, info in listing.ready.items():
            if info.synced and self.is_held(self.file(id, info.start, info.crc32), info.size):
                self.owed.pop(id, None)
                continue
            now = {'start': info.start, 'record': info.record, 'size': info.size, 'crc32': info.crc32}
            was = self.owed.get(id)
            if was is None or any(was[k] != v for k, v in now.items()):
                self.owed[id] = {**now, 'tries': 0, 'day': '', 'told': False}
        if not listing.unread:
            on_demand = listing.on_demand
            self.wrong = {id: o for id, o in self.wrong.items() if id in on_demand}
            self.last = [id for id in self.last if id in self.owed or id in on_demand]
            self.first = self.first if self.first in on_demand else None
        self.cursor = listing.cursor
        self.save()

    def answered(self, id):
        self.last = [i for i in self.last if i != id]
        self.first = None if self.first == id else self.first


class Wrong(Exception):
    """Every byte came and they are not the file's, or they stopped coming."""


async def read_ready(session, folder, id):
    """Read the file owed as `id` into the folder, on from what an earlier run got."""
    o = folder.owed[id]
    path = folder.owed_file(id)
    if path.exists():
        raise FileExistsError(f'{path} is there with another length: move it away')
    part = path.with_suffix('.part')
    try:
        with part.open('ab') as f:
            while (at := f.tell()) < o['size']:
                chunk = await session.ask('chunk', read_file=pb.ReadFile(id=id, record=o['record'], offset=at))
                if not chunk.data:
                    break
                f.write(chunk.data)
    except Refused as e:
        if e.code == pb.NOT_FOUND or not part.stat().st_size:
            part.unlink()
        raise
    data = part.read_bytes()
    if len(data) != o['size'] or zlib.crc32(data) != o['crc32']:
        part.unlink()
        raise Wrong
    folder.write(path, data)
    part.unlink()
    return path


async def read_on_demand(session, folder, info):
    """Read a file the watch makes as it is read."""
    data, end = bytearray(), None
    while end is None:
        chunk = await session.ask('chunk', read_file=pb.ReadFile(id=info.id, record=info.record, offset=len(data)))
        data += chunk.data
        if chunk.HasField('end'):
            end = chunk.end
        elif not chunk.data or len(data) > MOST_ON_DEMAND:
            raise Wrong
    if len(data) != end.size or zlib.crc32(data) != end.crc32:
        raise Wrong
    path = folder.file(info.id, info.start, end.crc32)
    if not path.exists():
        folder.write(path, data)
    elif stored(path) != (end.size, end.crc32):
        raise FileExistsError(f'{path} is there with other bytes: move it away')
    return path


async def fetch_on_demand(session, folder, info, ack, asked_for, say):
    """Fetch the file if none of its name is held, and acknowledge the newest; whether there is nothing
    new to complain of."""
    path = folder.newest(info.id, info.start)
    fresh = path is None
    o = folder.wrong.get(info.id, {'tries': 0, 'day': ''})
    if fresh and folder.waits(o) and not asked_for:
        return True
    try:
        if fresh:
            path = await read_on_demand(session, folder, info)
            say(f'saved {path}')
        elif asked_for:
            say(f'have {path}')
        if ack and (fresh or not info.synced):
            if await acknowledge_on_demand(session, info, path) == pb.DIFFERS and not fresh:
                if folder.waits(o) and not asked_for:
                    return True
                path = await read_on_demand(session, folder, info)
                say(f'saved {path}')
                await acknowledge_on_demand(session, info, path)
    except Wrong:
        folder.wrong[info.id] = o
        say_wrong(info.id, folder.failed(o), say)
        return False
    except (Refused, FileExistsError) as e:
        say(f'{digits(info.id)} was not saved: {e}')
        return False
    folder.wrong.pop(info.id, None)
    return True


def say_wrong(id, daily, say):
    say(f'{digits(id)} did not arrive as it is on the watch' + ('; it is now tried once a day' if daily else ''))


async def acknowledge_on_demand(session, info, path):
    return await acknowledge(session, info.id, info.record, *stored(path))


async def acknowledge(session, id, record, size, crc32):
    """None once the watch has taken it, or its answer: `NOT_FOUND`, `DIFFERS`, or `DAMAGED`, after
    which it may have it noted or not."""
    try:
        await session.ask('acked', ack_file=pb.AckFile(id=id, record=record, size=size, crc32=crc32))
    except Refused as e:
        if e.code not in (pb.NOT_FOUND, pb.DIFFERS, pb.DAMAGED):
            raise
        return e.code


async def fetch(session, folder, id, ack, asked_for, say):
    """Fetch and acknowledge one file owed; whether there is nothing new to complain of, and whether the
    watch said that its archive cannot give it."""
    o = folder.owed[id]
    if not folder.holds(id):
        if folder.waits(o) and not asked_for:
            return True, False
        try:
            say(f'saved {await read_ready(session, folder, id)}')
        except Wrong:
            say_wrong(id, folder.failed(o), say)
            return False, False
        except FileExistsError as e:
            say(str(e))
            return False, False
        except Refused as e:
            if e.code == pb.NOT_FOUND:
                say(f'{digits(id)} is no longer on the watch')
                del folder.owed[id]
                return False, True
            if e.code != pb.DAMAGED:
                raise
            if not o['told'] or asked_for:
                say(f'{digits(id)} is damaged on the watch; each run asks for it again')
            was_told, o['told'] = o['told'], True
            return was_told and not asked_for, True
    elif asked_for:
        say(f'have {folder.owed_file(id)}')
    if ack:
        if stored(folder.owed_file(id)) != (o['size'], o['crc32']):
            say(f'{folder.owed_file(id)} is there with other bytes: move it away')
            return False, False
        if await acknowledge(session, id, o['record'], o['size'], o['crc32']) != pb.DAMAGED:
            del folder.owed[id]
    return True, False


def choose(prefixes, folder, listing, say):
    """The whole names `prefixes` begin, among the files owed and those listed; says which of the rest
    are held."""
    chosen = set()
    began = {id: info.start for id, info in listing.files.items()}
    began |= {id: o['start'] for id, o in folder.owed.items()}
    for prefix in prefixes:
        found = {id for id in began if digits(id).startswith(prefix)}
        held = {m[1] for m in map(NAME.fullmatch, folder.names()) if m[2].startswith(prefix)}
        if len(found) + len(held - {folder.stem(id, began[id]) for id in found}) > 1:
            raise SyncError(f'several workouts begin {prefix}: give more digits, or none to save all')
        if not found and not held:
            raise SyncError(f'no workout {prefix} on the watch')
        if not found:
            say(f'have {next(n for n in folder.names() if NAME.fullmatch(n)[1] in held)}')
        chosen |= found
    return chosen


async def sync(session, folder, prefixes=(), ack=False, say=print):
    """Save the workouts not held, or only those `prefixes` name; whether all went well."""
    listing = await list_files(session, folder.cursor)
    folder.path.mkdir(parents=True, exist_ok=True)
    folder.take(listing)
    chosen = choose(prefixes, folder, listing, say)
    on_demand = listing.on_demand
    archived = set(folder.owed) if listing.archive == pb.ARCHIVE_READY else set()
    files = listing.files
    began = {id: info.start for id, info in files.items()} | {id: o['start'] for id, o in folder.owed.items()}
    asked = {id for id in {*archived, *on_demand} if not prefixes or id in chosen}
    ok = True
    if listing.archive == pb.ARCHIVE_UNCLAIMED:
        say('the watch has no archive to keep workouts in')
    elif listing.archive != pb.ARCHIVE_READY:
        say("the watch's archive does not answer: run again later")
        ok = False
    # Newest first, but those without an answer after all others, or one could keep them from coming.
    turns = {id: n for n, id in enumerate(folder.last)} | {folder.first: -2}
    try:
        for id in sorted(asked, key=lambda id: (turns.get(id, -1), -began[id])):
            before = session.answers
            refused = making = False
            try:
                if id in archived:
                    fine, refused = await fetch(session, folder, id, ack, bool(prefixes), say)
                    ok &= fine
                if id in on_demand and (id not in archived or refused):
                    making = True
                    ok &= await fetch_on_demand(session, folder, on_demand[id], ack, bool(prefixes), say)
            except NoAnswer as e:
                folder.answered(id)
                if making and isinstance(e, Busy):
                    folder.first = id
                else:
                    folder.last.append(id)
                raise
            except Refused as e:
                say(f'{digits(id)}: {e}')
                ok = False
            if session.answers > before:
                folder.answered(id)
    finally:
        folder.save()
    for id in chosen if prefixes else files:
        what = {pb.NOT_YET: 'not archived yet: run again later', pb.FAILED: 'cannot be read'}.get(
            files[id].state if id in files else None)
        held = folder.newest(id, began[id]) if what or prefixes else None
        if held and prefixes and id not in asked:
            say(f'have {held}')
        elif what and not held and id not in asked:
            say(f'{digits(id)} {what}')
            ok &= not prefixes
    if listing.unread:
        say(f'{listing.unread} more on the watch cannot be read')
    return ok


# --- Bluetooth ---


def room_of(client):
    """What one write carries without being split; some hosts say only the default MTU's."""
    known = client.services.get_characteristic(CONTROL).max_write_without_response_size
    return min(max(known, ROOM), MOST_ROOM)


async def run(args):
    from bleak import BleakScanner
    from bleak.exc import BleakError

    def ours(device, advertisement):
        return SERVICE in advertisement.service_uuids and args.name in (None, advertisement.local_name)

    session = None
    name = args.name or wrist_port.NAME
    client, device, paired = await wrist_port.air_connect(
        lambda: BleakScanner.find_device_by_filter(ours, timeout=15, service_uuids=[SERVICE]), name,
        sought=f"the sync service{f' as {args.name}' if args.name else ''}",
        disconnected_callback=lambda _: session and session.lost())

    attached = False

    def unattached(e):
        return SyncError(wrist_port.air_failure('attach', name, device.address, f'{type(e).__name__}: {e}', paired))

    async def write(frame):
        nonlocal attached
        try:
            await asyncio.wait_for(client.write_gatt_char(CONTROL, frame, response=True),
                                   TIMEOUT_S if attached else PAIRING_S)
        except asyncio.TimeoutError as e:
            raise e if attached else unattached(e)
        attached = True

    try:
        if client.services.get_service(SERVICE) is None:
            raise SyncError('this computer remembers the watch from before it served sync: '
                            'remove it from Bluetooth here and pair again')
        session = Session(write, log=(lambda text: print(f'-- {text}', file=sys.stderr)) if args.verbose
                          else lambda text: None,
                          room=room_of(client))
        try:
            await client.start_notify(EVENTS, lambda _, value: session.notified(value))
            firmware = await session.hello()
        except (BleakError, OSError, EOFError, asyncio.TimeoutError) as e:
            raise unattached(e)
        print(f'-- connected: wrist-rs {firmware}')
        if args.list:
            listing = await list_files(session)
            for info in sorted(listing.files.values(), key=lambda f: f.start):
                print(describe(info))
            if listing.archive != pb.ARCHIVE_READY:
                print('the watch has no archive' if listing.archive == pb.ARCHIVE_UNCLAIMED
                      else "the watch's archive does not answer: this is not all of them")
            if listing.unread:
                print(f'{listing.unread} more cannot be read')
            return listing.archive in (pb.ARCHIVE_READY, pb.ARCHIVE_UNCLAIMED)
        ok = await sync(session, Folder(args.out), args.workouts, args.ack)
        while session.changed and not args.workouts:
            ok &= await sync(session, Folder(args.out), ack=args.ack)
        return ok
    finally:
        # On Linux this ends the link for every program on it.
        if not (session and session.replaced):
            try:
                await client.disconnect()
            except Exception:
                pass


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('workouts', nargs='*', type=str.lower, metavar='WORKOUT', help='only these, as --list names them')
    ap.add_argument('--out', type=Path, default=Path('.'), help='the folder to save them in (default: here)')
    ap.add_argument('--list', action='store_true', help='list them and save none')
    ap.add_argument('--ack', action='store_true', help='tell the watch each one is safely stored')
    ap.add_argument('--name', help='only a watch advertising this name')
    ap.add_argument('--verbose', action='store_true', help='say what the session ignores')
    args = ap.parse_args()
    if args.list and (args.workouts or args.ack):
        ap.error('--list saves and acknowledges nothing')
    if not all(re.fullmatch('[0-9a-f]{4,8}', w) for w in args.workouts):
        ap.error("a workout is the first digits of its name, four to eight of 0-9 and a-f")
    try:
        import bleak
    except ImportError:
        sys.exit('bleak is needed: pip install -r tools/requirements-ble.txt')
    try:
        ok = asyncio.run(run(args))
    except (SyncError, Refused, wrist_port.LinkError) as e:
        sys.exit(str(e))
    except (bleak.exc.BleakError, EOFError, asyncio.TimeoutError) as e:
        sys.exit(f'the link to the watch dropped ({type(e).__name__}: {e}): run again')
    except OSError as e:
        sys.exit(str(e))
    sys.exit(0 if ok else 1)


if __name__ == '__main__':
    main()
