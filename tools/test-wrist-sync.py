#!/usr/bin/env python3
"""Host tests for wrist-sync.py: the protocol's vectors, and downloads from a watch that is not there."""
import asyncio
import contextlib
import errno
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile
import unittest
from unittest import mock
import zlib

from google.protobuf import json_format

HERE = Path(__file__).resolve().parent
CRATE = HERE.parent / 'crates/wrist-sync-proto'
sys.path.insert(0, str(HERE))

spec = importlib.util.spec_from_file_location('wrist_sync', HERE / 'wrist-sync.py')
wrist_sync = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wrist_sync)
pb = wrist_sync.pb


def vectors(name):
    return json.loads((CRATE / 'vectors' / name).read_text())


class Vectors(unittest.TestCase):
    def test_frames_sent(self):
        for v in vectors('frames.json')['send']:
            with self.subTest(v['name']):
                sender = wrist_sync.Sender(v['first_seq'])
                frames = sender.frames(bytes.fromhex(v['message']), v['room'])
                self.assertEqual([f.hex() for f in frames], v['frames'])

    def test_frames_received(self):
        for v in vectors('frames.json')['receive']:
            with self.subTest(v['name']):
                receiver = wrist_sync.Receiver(v['capacity'])
                got = [g for w in v['writes'] for g in receiver.receive(bytes.fromhex(w))]
                want = [('message', bytes.fromhex(o['message'])) if 'message' in o
                        else (o['dropped'], o.get('seq')) for o in v['out']]
                self.assertEqual(got, want)

    def test_messages(self):
        for v in vectors('messages.json')['messages']:
            with self.subTest(v['name']):
                kind = getattr(pb, v['type'].rsplit('.', 1)[-1])
                message = json_format.ParseDict(v['json'], kind())
                self.assertEqual(message.SerializeToString(deterministic=True).hex(), v['hex'])
                self.assertEqual(kind.FromString(bytes.fromhex(v['hex'])), message)

    def test_taken_over(self):
        for v in vectors('takeover.json')['client']:
            with self.subTest(v['name']):
                self.assertEqual(asyncio.run(self.replaced(v)), v['replaced'])

    async def replaced(self, v):
        session = wrist_sync.Session(mock.AsyncMock())
        with mock.patch('random.randrange', return_value=v['hello']):
            asking = asyncio.ensure_future(session.hello())
            while not session.write.await_count:
                await asyncio.sleep(0)
        sender, at = wrist_sync.Sender(), None
        for n, message in enumerate(v['notified']):
            for frame in sender.frames(bytes.fromhex(message)):
                session.notified(frame)
            if at is None and session.ended:
                at = n
        asking.cancel()
        await asyncio.gather(asking, return_exceptions=True)
        return at


class Schema(unittest.TestCase):
    """wrist_sync_pb2.py has the schema's messages, fields and values."""

    def test_every_field_and_value(self):
        text = re.sub(r'//.*', '', (CRATE / 'proto/wrist_sync.proto').read_text())
        text = re.sub(r'oneof \w+ \{([^}]*)\}', r'\1', text)
        want = {}
        for kind, name, body in re.findall(r'(message|enum) (\w+) \{([^}]*)\}', text):
            pattern = r'(\w+) = (\d+);' if kind == 'enum' else r'(?:(repeated) )?(\w+) (\w+) = (\d+);'
            want[name] = re.findall(pattern, body)
        self.assertIn('ToWatch', want)
        have = {}
        for name, m in pb.DESCRIPTOR.message_types_by_name.items():
            have[name] = [('repeated' if f.is_repeated else '', self.type_name(f), f.name, str(f.number))
                          for f in m.fields]
        for name, e in pb.DESCRIPTOR.enum_types_by_name.items():
            have[name] = [(v.name, str(v.number)) for v in e.values]
        self.assertEqual(have, want)

    @staticmethod
    def type_name(f):
        named = f.message_type or f.enum_type
        return named.name if named else {f.TYPE_UINT32: 'uint32', f.TYPE_STRING: 'string', f.TYPE_BYTES: 'bytes',
                                         f.TYPE_BOOL: 'bool', f.TYPE_FIXED32: 'fixed32', f.TYPE_FIXED64: 'fixed64'}[f.type]

    def test_the_uuids_are_the_crates(self):
        source = (CRATE / 'src/lib.rs').read_text()
        page = (CRATE / 'PROTOCOL.md').read_text()
        for name in ('SERVICE', 'CONTROL', 'EVENTS'):
            uuid = getattr(wrist_sync, name)
            digits = re.search(rf'pub const {name}: u128 = 0x([0-9A-F_]+);', source).group(1)
            self.assertEqual(digits.replace('_', '').lower(), uuid.replace('-', ''))
            self.assertIn(uuid, page)

    def test_a_protobuf_older_than_the_schemas_code_says_what_to_install(self):
        from google.protobuf import runtime_version
        older = runtime_version.VersionError('older')
        with mock.patch.dict(sys.modules), \
                mock.patch.object(runtime_version, 'ValidateProtobufRuntimeVersion', side_effect=older):
            del sys.modules['wrist_sync_pb2']
            with self.assertRaisesRegex(SystemExit, 'requirements-ble.txt'):
                spec.loader.exec_module(importlib.util.module_from_spec(spec))

    def test_the_longest_message_is_the_crates(self):
        source = (CRATE / 'src/link.rs').read_text()
        self.assertEqual(int(re.search(r'pub const MAX_MESSAGE: usize = (\d+);', source).group(1)), wrist_sync.MAX_MESSAGE)


class Page(unittest.TestCase):
    def test_the_worked_download_reads_back(self):
        """PROTOCOL.md's bytes, sent by this client and answered as the page has it."""
        lines = [line.split()[:2] for line in (CRATE / 'PROTOCOL.md').read_text().splitlines()
                 if re.match('[<>] [0-9a-f]{10}', line)]
        script = [(way, bytes.fromhex(value)) for way, value in lines]

        async def go(out):
            async def write(frame):
                self.assertEqual(script.pop(0), ('>', frame))
                if script and script[0][0] == '<':
                    session.notified(script.pop(0)[1])
            session = wrist_sync.Session(write)
            await session.hello()
            folder = wrist_sync.Folder(out)
            self.assertTrue(await wrist_sync.sync(session, folder, ack=True, say=lambda text: None))

        with tempfile.TemporaryDirectory() as d, mock.patch('random.choice', return_value=0x2A07), \
                mock.patch('random.randrange', return_value=500):
            asyncio.run(go(Path(d)))
            self.assertEqual([p.read_bytes() for p in Path(d).glob('*.fit')], [b'123456789'])
        self.assertEqual(script, [])


START = 1766000000


def named(n, digits=None):
    """The whole name of the n-th workout."""
    return (START + 60 * n) << 32 | (0xA0000000 + n if digits is None else digits)


def body(n, seed=1):
    return bytes((i * 7 + seed) & 0xFF for i in range(n))


class Watch:
    """The watch's end, as PROTOCOL.md has it, with ways to go wrong. `files` maps whole names to bytes,
    and `log` those not archived to their state."""

    def __init__(self, files=(), log=()):
        self.records = {n: (id, data) for n, (id, data) in enumerate(dict(files).items(), 1)}
        self.log = dict(log)
        self.area = 1
        self.archive = pb.ARCHIVE_READY
        self.synced = set()
        self.damaged = set()
        self.spoilt = set()  # damaged on their way
        self.busy = {}  # by whole name, the kind of request always answered BUSY
        self.making, self.need, self.left = None, 0, 0  # the ON_DEMAND file, and how often it is BUSY first
        self.unread = 0
        self.requests = [2, 3, 4, 5, 6]
        self.protocol = 2
        self.receiver = wrist_sync.Receiver()
        self.sender = wrist_sync.Sender(65530)
        self.greeted = False
        self.asked = []
        self.room = 20
        self.renders = 9  # the seed of what an ON_DEMAND file is made as
        self.faults = []  # each (kind of request, what to do) once
        self.session = None

    def add(self, id, data):
        self.records[max(self.records, default=0) + 1] = (id, data)

    def fault(self, kind):
        for f in self.faults:
            if f[0] == kind:
                self.faults.remove(f)
                return f[1]
        return None

    async def write(self, frame):
        assert len(frame) <= self.room
        for _ in range(2):  # the stack may deliver it twice
            for what, detail in self.receiver.receive(frame):
                if what == 'message':
                    self.take(pb.ToWatch.FromString(detail))

    def take(self, request):
        kind = request.WhichOneof('request')
        self.asked.append(request)
        fault = self.fault(kind)
        if callable(fault):
            fault = fault()
        if fault == 'silent':
            return
        if fault == 'drop the link':
            self.session.lost()
            return
        self.say(reply=pb.Reply(to=request.id, **(
            {'error': pb.Error(code=fault)} if isinstance(fault, int) else self.answer(kind, request))))

    def say(self, **kind):
        for frame in self.sender.frames(pb.FromWatch(**kind).SerializeToString(), 217):
            self.session.notified(frame)
            self.session.notified(frame)

    def info(self, record):
        id, data = self.records[record]
        return pb.FileInfo(id=id, kind=pb.ACTIVITY, state=pb.READY, start=id >> 32, size=len(data), sport=64,
                           sub_sport=94, crc32=zlib.crc32(data), record=record, synced=(id, data) in self.synced)

    def answer(self, kind, request):
        def error(code):
            return {'error': pb.Error(code=code)}
        if kind == 'hello':
            self.greeted = request.hello.protocol_min <= self.protocol <= request.hello.protocol_max
            if not self.greeted:
                return error(pb.PROTOCOL)
            return {'hello': pb.HelloReply(protocol=self.protocol, firmware='0.8.0', requests=self.requests)}
        if not self.greeted:
            return error(pb.NO_HELLO)
        if kind == 'list_files':
            return {'files': self.page(request.list_files.cursor)}
        r = request.read_file if kind == 'read_file' else request.ack_file
        if self.busy.get(r.id) == kind:
            return error(pb.BUSY)
        if self.log.get(r.id) == pb.ON_DEMAND and r.record == 0:
            if self.making != r.id:
                self.making, self.left = r.id, self.need
            if self.left:
                self.left -= 1
                return error(pb.BUSY)
            data = body(1000, self.renders)
            if kind == 'ack_file':
                if (r.size, r.crc32) != (len(data), zlib.crc32(data)):
                    return error(pb.DIFFERS)
                self.synced.add(r.id)
                return {'acked': pb.FileAcked()}
            chunk = data[r.offset:r.offset + 448]
            end = pb.FileEnd(size=len(data), crc32=zlib.crc32(data)) if r.offset + len(chunk) == len(data) else None
            return {'chunk': pb.FileChunk(data=chunk, end=end)}
        id, data = self.records.get(r.record, (None, b''))
        if id != r.id:
            return error(pb.NOT_FOUND)
        if kind == 'ack_file':
            if (r.size, r.crc32) != (len(data), zlib.crc32(data)):
                return error(pb.DIFFERS)
            self.synced.add((id, data))
            return {'acked': pb.FileAcked()}
        if id in self.damaged:
            return error(pb.DAMAGED)
        if r.offset > len(data):
            return error(pb.MALFORMED)
        chunk = data[r.offset:r.offset + 448]
        return {'chunk': pb.FileChunk(data=bytes(len(chunk)) if id in self.spoilt else chunk)}

    def page(self, cursor):
        """The log, then the archive's records, five at most; the cursor is `area.logged.record`."""
        area, logged, record = map(int, cursor.split(b'.')) if cursor else (0, 0, 0)
        if area != self.area:
            logged = record = 0
        files = [pb.FileInfo(id=id, kind=pb.ACTIVITY, state=state, start=id >> 32, synced=id in self.synced)
                 for id, state in list(self.log.items())[logged:logged + 5]]
        logged += len(files)
        ready = self.archive == pb.ARCHIVE_READY
        left = [n for n in sorted(self.records) if n > record] if ready else []
        take = left[:5 - len(files)]
        files += [self.info(n) for n in take]
        record = take[-1] if take else record
        more = logged < len(self.log) or len(take) < len(left)
        return pb.FileList(files=files, cursor=b'%d.%d.%d' % (self.area, logged if more else 0, record), more=more,
                           archive=self.archive, unread=0 if more else self.unread)

    def of(self, kind):
        return [getattr(r, kind) for r in self.asked if r.WhichOneof('request') == kind]


class Sync(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.out = Path(folder.name)
        self.said = []
        self.day = '2026-12-29'
        for name, value in (('TIMEOUT_S', 0.02), ('BUSY_WAIT_S', 0)):
            patch = mock.patch.object(wrist_sync, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def sync(self, watch, *prefixes, ack=False):
        """One run, on a connection of its own."""
        async def go():
            watch.asked.clear()
            watch.receiver, watch.greeted = wrist_sync.Receiver(), False
            watch.session = wrist_sync.Session(watch.write)
            self.assertEqual(await watch.session.hello(), '0.8.0')
            folder = wrist_sync.Folder(self.out, today=lambda: self.day)
            return await wrist_sync.sync(watch.session, folder, prefixes, ack, self.said.append)
        self.said.clear()
        return asyncio.run(go())

    def state(self):
        return json.loads((self.out / wrist_sync.STATE).read_text())

    def saved(self):
        """What is held, by the digits people see."""
        return {p.stem.split('-')[3]: p.read_bytes() for p in self.out.glob('*.fit')}

    def left_over(self):
        return [p.name for p in self.out.iterdir() if p.suffix not in ('.fit', '.json')]

    def test_every_page_is_saved_and_none_acknowledged(self):
        files = {named(i): body(400 * i, i) for i in range(1, 20)}
        watch = Watch(files)
        self.assertTrue(self.sync(watch))
        self.assertEqual(self.saved(), {f'{0xA0000000 + i:08x}': body(400 * i, i) for i in range(1, 20)})
        self.assertEqual((watch.synced, self.left_over()), (set(), []))
        name = f'wrist-rs-20251217T193420Z-a0000001-{zlib.crc32(body(400)):08x}.fit'
        self.assertTrue((self.out / name).exists(), sorted(self.out.iterdir()))

    def test_held_and_unacknowledged_is_not_read_again_and_can_be_acknowledged_later(self):
        watch = Watch({named(i): body(100, i) for i in range(1, 8)})
        self.sync(watch)
        for _ in range(2):
            self.assertTrue(self.sync(watch))
            self.assertEqual((len(watch.of('list_files')), watch.of('read_file'), watch.of('ack_file')), (1, [], []))
        self.assertEqual(len(self.state()['owed']), 7)
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual((watch.of('read_file'), len(watch.synced)), ([], 7))
        self.assertEqual(self.state()['owed'], {})
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual(len(watch.asked), 2)

    def test_synced_by_another_is_fetched_all_the_same(self):
        watch = Watch({named(1): body(10)})
        watch.synced = {(named(1), body(10))}
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual(list(self.saved().values()), [body(10)])

    def test_a_file_the_list_lacks_stays(self):
        watch = Watch({named(1): body(10)})
        self.sync(watch, ack=True)
        watch.records.clear()
        watch.area = 2
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual(list(self.saved().values()), [body(10)])

    def test_the_files_owed_are_written_before_any_is_read(self):
        watch = Watch({named(1): body(10), named(2): body(20)})
        seen = []
        watch.faults = [('read_file', lambda: seen.append(self.state()) or 'drop the link')]
        with self.assertRaisesRegex(wrist_sync.SyncError, 'dropped'):
            self.sync(watch)
        self.assertEqual((len(seen[0]['owed']), bytes.fromhex(seen[0]['cursor'])), (2, b'1.0.2'))
        self.assertTrue(self.sync(watch))
        self.assertEqual(watch.of('list_files')[0].cursor, b'1.0.2')
        self.assertEqual(len(self.saved()), 2)

    def test_a_download_cut_short_goes_on_from_where_it_was(self):
        watch = Watch({named(1): body(2000)})
        watch.faults = [('read_file', None), ('read_file', None), ('read_file', 'drop the link')]
        with self.assertRaises(wrist_sync.SyncError):
            self.sync(watch)
        self.assertEqual([p.stat().st_size for p in self.out.glob('*.part')], [896])
        self.assertTrue(self.sync(watch))
        self.assertEqual([r.offset for r in watch.of('read_file')], [896, 1344, 1792])
        self.assertEqual((list(self.saved().values()), self.left_over()), ([body(2000)], []))

    def test_newest_first(self):
        watch = Watch({named(i): body(10, i) for i in (2, 3, 1)})
        self.sync(watch)
        self.assertEqual([r.id for r in watch.of('read_file')], [named(3), named(2), named(1)])

    def test_deleting_a_file_brings_it_back(self):
        for ack in (False, True):
            with self.subTest(ack=ack):
                watch = Watch({named(1): body(10), named(2): body(20)})
                self.sync(watch, ack=ack)
                next(self.out.glob('*-a0000001-*.fit')).unlink()
                self.assertTrue(self.sync(watch, ack=ack))
                self.assertEqual(([r.id for r in watch.of('read_file')], len(self.saved())), ([named(1)], 2))

    def test_without_a_state_file_that_reads_it_starts_over_and_reads_nothing_held(self):
        watch = Watch({named(1): body(10), named(2): body(20)})
        self.sync(watch)
        good = self.state()
        for bad in ('', '[]', '{"cursor": "zz"}', json.dumps({**good, 'others': ''}),
                    json.dumps({**good, 'owed': {'1': {}}}), json.dumps({**good, 'owed': []})):
            with self.subTest(bad[:20]):
                (self.out / wrist_sync.STATE).write_text(bad)
                self.assertTrue(self.sync(watch))
                self.assertEqual((watch.of('list_files')[0].cursor, watch.of('read_file')), (b'', []))

    def test_a_claim_during_a_sync_costs_only_what_is_listed_again(self):
        watch = Watch({named(1): body(10), named(2): body(20)})

        def claim():
            watch.area, watch.records = 2, {2: (named(1), body(10))}
        watch.faults = [('read_file', claim)]
        self.assertFalse(self.sync(watch))
        self.assertEqual(self.saved(), {})
        self.assertTrue(self.sync(watch))
        self.assertEqual(self.saved(), {'a0000001': body(10)})

    def test_the_later_entry_of_a_name_counts(self):
        watch = Watch({named(i): body(10, i) for i in range(1, 5)}, {named(9): pb.NOT_YET, named(8): pb.NOT_YET})

        def archived():
            del watch.log[named(9)]
            watch.add(named(9), body(90))
        watch.faults = [('list_files', None), ('list_files', archived)]
        self.assertTrue(self.sync(watch))
        self.assertEqual(self.saved()['a0000009'], body(90))
        self.assertFalse(any('a0000009 not archived' in s for s in self.said))

    # The last is not one it knows.
    UNREADABLE = pb.NOT_YET, pb.FAILED, 77

    def interrupted(self, watch, chunks=0):
        """One run, whose link drops after so many chunks."""
        watch.faults = [('read_file', None)] * chunks + [('read_file', 'drop the link')]
        with self.assertRaises(wrist_sync.SyncError):
            self.sync(watch)

    def anew(self):
        for path in self.out.iterdir():
            path.unlink()

    def test_ready_holds_beside_any_other_in_either_order(self):
        for state in (*self.UNREADABLE, pb.ON_DEMAND):
            for ready_first in (False, True):
                with self.subTest(state=state, ready_first=ready_first):
                    self.anew()
                    watch = Watch({named(1): body(10)}, {named(1): state})
                    real = watch.page

                    def page(cursor):
                        page = real(cursor)
                        files = sorted(page.files, key=lambda f: (f.state == pb.READY) != ready_first)
                        del page.files[:]
                        page.files.extend(files)
                        return page
                    watch.page = page
                    self.assertTrue(self.sync(watch))
                    self.assertEqual(self.saved(), {'a0000001': body(10)})
                    self.assertEqual([s[:6] for s in self.said], ['saved '])

    def test_one_that_cannot_be_read_later_leaves_a_file_owed(self):
        for state in self.UNREADABLE:
            for chunks in (0, 2):
                with self.subTest(state=state, chunks=chunks):
                    self.anew()
                    watch = Watch({named(1): body(2000)})
                    self.interrupted(watch, chunks)
                    watch.log = {named(1): state}
                    watch.archive = pb.ARCHIVE_FAILING
                    self.sync(watch)
                    self.assertEqual(list(self.state()['owed']), [f'{named(1):016x}'])
                    watch.archive = pb.ARCHIVE_READY
                    self.assertTrue(self.sync(watch))
                    self.assertEqual(watch.of('read_file')[0].offset, 448 * chunks)
                    self.assertEqual((self.saved(), self.left_over()), ({'a0000001': body(2000)}, []))
                    self.assertEqual([s[:6] for s in self.said], ['saved '])

    def test_one_that_cannot_be_read_later_leaves_a_file_held(self):
        for state in self.UNREADABLE[:2]:
            for ack in (False, True):
                with self.subTest(state=state, ack=ack):
                    self.anew()
                    watch = Watch({named(1): body(10)}, {named(1): state})
                    self.sync(watch, ack=ack)
                    for prefixes in ((), ('a0000001',)):
                        self.assertTrue(self.sync(watch, *prefixes, ack=ack))
                        self.assertEqual((watch.of('read_file'), watch.of('ack_file')), ([], []))
                        self.assertEqual([s[:5] for s in self.said], ['have '] * len(prefixes))
                    self.assertEqual((self.saved(), len(self.state()['owed'])), ({'a0000001': body(10)}, not ack))
                    self.assertTrue(self.sync(watch, ack=True))
                    self.assertEqual((watch.of('read_file'), watch.synced), ([], {(named(1), body(10))}))

    def test_a_claim_during_a_list_costs_one_request_and_no_file(self):
        for chunks in (0, 2):
            with self.subTest(chunks=chunks):
                self.anew()
                files = {named(1): body(2000), **{named(i): body(10, i) for i in range(2, 9)}}
                watch = Watch(files)
                if chunks:
                    watch.records = {1: (named(1), body(2000))}
                    self.interrupted(watch, chunks)
                    (self.out / wrist_sync.STATE).unlink()
                    watch.records = Watch(files).records

                def claim():
                    watch.area, watch.records, watch.log = 2, {}, dict.fromkeys(files, pb.NOT_YET)
                watch.faults = [('list_files', None), ('list_files', claim)]
                self.assertFalse(self.sync(watch))
                self.assertEqual([r.id for r in watch.of('read_file')].count(named(1)), 1)
                self.assertEqual((self.saved(), self.state()['owed']), ({}, {}))
                watch.records, watch.log = Watch(files).records, {}
                self.assertTrue(self.sync(watch))
                self.assertEqual((len(self.saved()), self.saved()['a0000001'], self.left_over()), (8, body(2000), []))

    def test_other_bytes_under_one_name_are_kept_beside(self):
        watch = Watch({named(1): body(10)})
        self.sync(watch, ack=True)
        watch.area, watch.records = 2, {1: (named(1), body(12))}
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual(sorted(p.stat().st_size for p in self.out.glob('*.fit')), [10, 12])
        self.assertIn((named(1), body(12)), watch.synced)

    def test_states_and_kinds_it_does_not_know_are_left_alone(self):
        watch = Watch({named(1): body(10)}, {named(2): pb.NOT_YET, named(3): pb.FAILED, named(4): 77})
        self.assertTrue(self.sync(watch))
        self.assertEqual((list(self.saved()), len(watch.of('read_file'))), (['a0000001'], 1))
        self.assertTrue(any('a0000002 not archived' in s for s in self.said))
        real = watch.info
        watch.info = lambda n: pb.FileInfo(id=99, kind=7, state=pb.READY, size=1, record=2) if n == 2 else real(n)
        watch.add(99, b'x')
        self.assertTrue(self.sync(watch))
        self.assertEqual(watch.of('read_file'), [])

    def test_a_list_that_does_not_go_on_ends_it(self):
        watch = Watch({named(1): body(10)})
        watch.page = lambda cursor: pb.FileList(cursor=b'x', more=True, archive=pb.ARCHIVE_READY)
        with self.assertRaisesRegex(wrist_sync.SyncError, 'does not go on'):
            self.sync(watch)
        self.assertFalse((self.out / wrist_sync.STATE).exists())

    def test_an_archive_that_does_not_answer_leaves_files_owed(self):
        watch = Watch({named(1): body(10)})
        watch.faults = [('read_file', 'drop the link')]
        with self.assertRaises(wrist_sync.SyncError):
            self.sync(watch)
        watch.archive = pb.ARCHIVE_FAILING
        self.assertFalse(self.sync(watch))
        self.assertEqual(watch.of('read_file'), [])
        watch.archive = pb.ARCHIVE_READY
        self.assertTrue(self.sync(watch))
        self.assertEqual(len(self.saved()), 1)

    def test_a_damaged_file_is_told_once_asked_once_a_run_and_comes_back(self):
        watch = Watch({named(1): body(500), named(2): body(20)})
        watch.damaged = {named(1)}
        self.assertFalse(self.sync(watch))
        self.assertEqual((list(self.saved()), self.left_over()), (['a0000002'], []))
        self.assertTrue(any('damaged' in s for s in self.said))
        for _ in range(4):
            self.assertTrue(self.sync(watch))
            self.assertEqual((self.said, len(watch.of('read_file'))), ([], 1))
        watch.damaged.clear()
        self.assertTrue(self.sync(watch))
        self.assertEqual(self.saved()['a0000001'], body(500))

    def test_a_damaged_file_is_not_said_to_be_unarchived_too(self):
        watch = Watch({named(1): body(10)}, {named(1): pb.NOT_YET})
        watch.damaged = {named(1)}
        self.sync(watch)
        self.assertEqual(['damaged' in s for s in self.said], [True])
        self.assertTrue(self.sync(watch))
        self.assertEqual(self.said, [])

    def test_a_file_found_damaged_part_way_goes_on_from_there_once_a_run(self):
        watch = Watch({named(1): body(1000)})
        for _ in range(5):
            watch.faults = [('read_file', pb.DAMAGED)] if watch.asked else [('read_file', None), ('read_file', pb.DAMAGED)]
            self.sync(watch)
            self.assertEqual([r.offset for r in watch.of('read_file')][-1:], [448])
        self.assertEqual(len(watch.of('read_file')), 1)
        self.assertTrue(self.sync(watch))
        self.assertEqual(([r.offset for r in watch.of('read_file')], self.saved()), ([448, 896], {'a0000001': body(1000)}))

    def test_wrong_bytes_three_times_then_once_a_day(self):
        watch = Watch({named(1): body(500)})
        watch.spoilt = {named(1)}

        def run():
            ok = self.sync(watch)
            return ok, len(watch.of('read_file')) > 0
        self.assertEqual([run() for _ in range(5)], [(False, True)] * 3 + [(True, False)] * 2)
        self.day += '9'
        self.assertEqual([run() for _ in range(2)], [(False, True), (True, False)])
        self.assertEqual(self.left_over(), [])
        watch.spoilt = set()
        self.assertTrue(self.sync(watch, 'a0000001'))
        self.assertEqual(self.saved()['a0000001'], body(500))

    def test_an_ack_refused_ends_what_is_owed_unless_it_does_not_read(self):
        for code, owed in ((pb.NOT_FOUND, 0), (pb.DIFFERS, 0), (pb.DAMAGED, 1)):
            with self.subTest(code=code):
                watch = Watch({named(code): body(10)})
                watch.area = code
                watch.faults = [('ack_file', code)]
                self.assertTrue(self.sync(watch, ack=True))
                self.assertEqual(len(self.state()['owed']), owed)

    def test_the_ack_states_the_bytes_held(self):
        watch = Watch({named(1): body(10)})
        self.sync(watch, ack=True)
        self.assertEqual(watch.of('ack_file'),
                         [pb.AckFile(id=named(1), record=1, size=10, crc32=zlib.crc32(body(10)))])

    def test_bytes_changed_under_a_files_name_are_not_acknowledged_as_the_watchs(self):
        watch = Watch({named(1): body(10)}, {named(2): pb.ON_DEMAND})
        self.assertTrue(self.sync(watch))
        for path in self.out.glob('*.fit'):
            path.write_bytes(bytes(path.stat().st_size))
        self.assertFalse(self.sync(watch, ack=True))
        self.assertEqual([(r.id, r.crc32) for r in watch.of('ack_file')][:1], [(named(2), zlib.crc32(bytes(1000)))])
        self.assertEqual((watch.synced, len(self.state()['owed'])), (set(), 1))
        self.assertTrue(any('other bytes' in s for s in self.said))

    def test_a_file_whose_turn_passes_unasked_still_waits_after_the_others(self):
        watch = Watch({named(i): body(10, i) for i in range(1, 5)})
        watch.busy = {named(4): 'ack_file'}
        self.assertEqual(self.run_busy(watch, ack=True), (False, [4]))
        self.assertEqual(self.run_busy(watch), (True, [3, 2, 1]))
        self.assertEqual(self.run_busy(watch, ack=True), (False, [3, 2, 1, 4]))

    def test_a_folder_that_changed_lists_anew_and_keeps_the_order(self):
        watch = Watch({named(i): body(10, i) for i in range(1, 5)})
        watch.busy = {named(4): 'read_file'}
        self.assertEqual(self.run_busy(watch, ack=True), (False, [4]))
        self.assertEqual(self.run_busy(watch, ack=True), (False, [3, 2, 1, 4]))
        next(self.out.glob('*-a0000001-*.fit')).unlink()
        self.assertEqual(self.run_busy(watch, ack=True), (False, [1, 4]))
        self.assertEqual(watch.of('list_files')[0].cursor, b'')

    def test_a_busy_watch_is_asked_ten_times_and_then_left(self):
        watch = Watch({named(1): body(10)})
        watch.faults = [('list_files', pb.BUSY)] * 9 + [('read_file', pb.BUSY)] * 9
        self.assertTrue(self.sync(watch))
        watch.add(named(2), body(20))
        watch.faults = [('read_file', pb.BUSY)] * 11
        with self.assertRaisesRegex(wrist_sync.SyncError, 'busy'):
            self.sync(watch)
        self.assertEqual((len(watch.of('read_file')), len(self.state()['owed'])), (10, 2))

    def run_busy(self, watch, **how):
        """Whether one run came to its end, and the files it asked for, in order."""
        try:
            self.sync(watch, **how)
            ended = True
        except wrist_sync.SyncError as e:
            self.assertIn('busy', str(e))
            ended = False
        asked = [(r.read_file if r.HasField('read_file') else r.ack_file).id for r in watch.asked
                 if r.WhichOneof('request') in ('read_file', 'ack_file')]
        return ended, [id - named(0) & 0xFF for id in dict.fromkeys(asked)]

    def test_a_file_always_busy_keeps_none_from_coming(self):
        for ack in (False, True):
            with self.subTest(ack=ack):
                self.anew()
                watch = Watch({named(i): body(10, i) for i in range(1, 5)})
                watch.busy = {named(4): 'ack_file' if ack else 'read_file'}
                self.assertEqual(self.run_busy(watch, ack=ack), (False, [4]))
                self.assertEqual(self.run_busy(watch, ack=ack), (False, [3, 2, 1, 4]))
                self.assertEqual(len(self.saved()), 3 + ack)
                watch.add(named(5), body(10, 5))
                self.assertEqual(self.run_busy(watch, ack=ack), (False, [5, 4]))
                watch.busy = {}
                self.assertEqual(self.run_busy(watch, ack=ack), (True, [4]))
                self.assertEqual((len(self.saved()), self.state()['last']), (5, []))

    def test_two_files_always_busy_keep_none_from_coming(self):
        watch = Watch({named(i): body(10, i) for i in range(1, 5)})
        watch.busy = {named(3): 'read_file', named(4): 'read_file'}
        got = [self.run_busy(watch) for _ in range(5)]
        self.assertEqual(got, [(False, [4]), (False, [3]), (False, [2, 1, 4]), (False, [3]), (False, [4])])
        watch.add(named(5), body(10, 5))
        self.assertEqual(self.run_busy(watch), (False, [5, 3]))
        (self.out / wrist_sync.STATE).unlink()
        watch.add(named(1), body(11, 1))
        got = [self.run_busy(watch) for _ in range(3)]
        self.assertEqual(got, [(False, [4]), (False, [3]), (False, [1, 4])])
        del watch.busy[named(3)]
        self.assertEqual(self.run_busy(watch), (False, [3, 4]))

    def test_an_archived_file_always_busy_lets_one_on_demand_come(self):
        watch = Watch({named(2): body(10)}, {named(1): pb.ON_DEMAND})
        watch.busy = {named(2): 'read_file'}
        self.assertEqual([self.run_busy(watch) for _ in range(3)], [(False, [2]), (False, [1, 2]), (False, [2])])
        self.assertEqual(list(self.saved()), ['a0000001'])

    def test_an_on_demand_file_still_being_made_is_asked_for_first(self):
        for ack in (False, True):
            with self.subTest(ack=ack):
                self.anew()
                watch = Watch(log={named(i): pb.ON_DEMAND for i in (1, 2)})
                watch.need = 14
                self.assertEqual(self.run_busy(watch, ack=ack), (False, [2]))
                watch.log[named(3)] = pb.ON_DEMAND
                watch.add(named(4), body(10))
                self.assertEqual(self.run_busy(watch, ack=ack), (False, [2, 4, 3]))
                self.assertEqual(self.run_busy(watch, ack=ack), (False, [3, 1]))
                self.assertEqual(self.run_busy(watch, ack=ack), (True, [1]))
                self.assertEqual((len(self.saved()), self.state()['first'], self.state()['last']), (4, None, []))

    def test_an_on_demand_file_held_and_not_acknowledged_is_first_too(self):
        watch = Watch(log={named(i): pb.ON_DEMAND for i in (1, 2)})
        self.assertTrue(self.sync(watch))
        watch.need, watch.making = 14, None
        got = [self.run_busy(watch, ack=True) for _ in range(3)]
        self.assertEqual(got, [(False, [2]), (False, [2, 1]), (True, [1])])
        self.assertEqual(len(watch.synced), 2)

    def test_an_on_demand_file_without_any_answer_is_last(self):
        watch = Watch(log={named(i): pb.ON_DEMAND for i in (1, 2)})
        watch.busy = {named(2): 'read_file'}
        self.run_busy(watch)
        self.assertEqual((self.state()['first'], self.state()['last']), (f'{named(2):016x}', []))
        watch.busy, watch.faults = {}, [('read_file', 'silent')] * 2
        with self.assertRaisesRegex(wrist_sync.SyncError, 'did not answer read_file'):
            self.sync(watch)
        self.assertEqual((self.state()['first'], self.state()['last']), (None, [f'{named(2):016x}']))
        self.assertEqual(self.run_busy(watch), (True, [1, 2]))

    def test_one_the_archive_cannot_give_is_first_only_while_it_is_made(self):
        watch = Watch({named(1): body(10), named(2): body(10)}, {named(2): pb.ON_DEMAND})
        watch.damaged, watch.need = {named(2)}, 14
        self.assertEqual(self.run_busy(watch), (False, [2]))
        self.assertEqual(self.state()['first'], f'{named(2):016x}')
        watch.damaged, watch.busy = set(), {named(2): 'read_file'}
        self.assertEqual(self.run_busy(watch), (False, [2]))
        self.assertEqual((self.state()['first'], self.state()['last']), (None, [f'{named(2):016x}']))

    def test_a_file_never_answered_keeps_none_from_coming(self):
        for kind in ('read_file', 'ack_file'):
            with self.subTest(kind=kind):
                self.anew()
                ack = kind == 'ack_file'
                watch = Watch({named(i): body(10, i) for i in range(1, 4)})
                answer = watch.take

                def take(request):
                    if request.WhichOneof('request') == kind and getattr(request, kind).id == named(3):
                        watch.asked.append(request)
                    else:
                        answer(request)
                watch.take = take
                with self.assertRaisesRegex(wrist_sync.SyncError, f'did not answer {kind}'):
                    self.sync(watch, ack=ack)
                self.assertEqual((len(self.saved()), self.state()['last']), (ack, [f'{named(3):016x}']))
                with self.assertRaisesRegex(wrist_sync.SyncError, f'did not answer {kind}'):
                    self.sync(watch, ack=ack)
                self.assertEqual(len(self.saved()), 2 + ack)
                watch.take = answer
                self.assertTrue(self.sync(watch, ack=ack))
                self.assertEqual((len(self.saved()), self.state()['last']), (3, []))

    def test_a_file_is_not_put_last_for_what_was_not_its_own(self):
        silent, unlinked = 'silent', 'drop the link'
        for faults in ([('read_file', pb.NO_HELLO)] * 2, [('list_files', silent)] * 2, [('list_files', unlinked)]):
            with self.subTest(faults=faults):
                self.anew()
                watch = Watch({named(1): body(10)})
                self.sync(watch)
                watch.add(named(2), body(20))
                watch.faults = list(faults)
                with self.assertRaises(wrist_sync.SyncError):
                    self.sync(watch)
                self.assertEqual(self.state()['last'], [])

    def test_a_file_whose_read_silences_or_drops_the_watch_does_not_keep_the_rest(self):
        for how in ('silent', 'drop the link'):
            for ack in (False, True):
                with self.subTest(how=how, ack=ack):
                    self.anew()
                    watch = Watch({named(i): body(10, i) for i in range(1, 5)})
                    wedged = []

                    def fault(kind):
                        if kind == 'read_file' and watch.asked[-1].read_file.id == named(4):
                            wedged.append(1)
                        return how if wedged else None
                    watch.fault = fault
                    for _ in range(2):
                        wedged.clear()
                        with self.assertRaises(wrist_sync.SyncError):
                            self.sync(watch, ack=ack)
                    self.assertEqual(sorted(self.saved()), [f'{0xA0000000 + i:08x}' for i in (1, 2, 3)])

    def test_an_answer_not_foreseen_is_that_files_alone(self):
        for ack, kind in ((False, 'read_file'), (True, 'ack_file')):
            for code in (pb.MALFORMED, 99):
                with self.subTest(kind=kind, code=code):
                    self.anew()
                    watch = Watch({named(i): body(10, i) for i in (1, 2)})
                    watch.faults = [(kind, code)]
                    self.assertFalse(self.sync(watch, ack=ack))
                    self.assertIn(f'{0xA0000001:08x}', self.saved())
                    self.assertTrue(self.sync(watch, ack=ack))
                    self.assertEqual(len(self.saved()), 2)

    def test_a_file_deleted_during_a_run_comes_again(self):
        watch = Watch({named(1): body(10)})
        self.sync(watch, ack=True)
        watch.add(named(2), body(20))
        watch.faults = [('read_file', lambda: next(self.out.glob('*a0000001*')).unlink())]
        self.sync(watch, ack=True)
        self.assertEqual(len(self.saved()), 1)
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual(len(self.saved()), 2)

    def test_a_file_on_demand_that_never_ends_is_given_up(self):
        async def go():
            session = mock.Mock(ask=mock.AsyncMock(return_value=pb.FileChunk(data=bytes(448))))
            with self.assertRaises(wrist_sync.Wrong):
                await wrist_sync.read_on_demand(session, None, pb.FileInfo(id=named(1)))
            self.assertLess(session.ask.await_count, 100)
        with mock.patch.object(wrist_sync, 'MOST_ON_DEMAND', 10_000):
            asyncio.run(go())

    def test_a_state_file_with_what_no_file_has_starts_over(self):
        spoils = {'start': lambda owed, id: owed[id].update(start=10**30),
                  'record': lambda owed, id: owed[id].update(record=1 << 32),
                  'id': lambda owed, id: owed.update({'1' + id: owed.pop(id)})}
        for key, spoil in spoils.items():
            with self.subTest(key):
                self.anew()
                watch = Watch({named(1): body(10)})
                self.sync(watch)
                state = self.state()
                spoil(state['owed'], next(iter(state['owed'])))
                (self.out / wrist_sync.STATE).write_text(json.dumps(state))
                watch.records.clear()
                self.assertTrue(self.sync(watch, ack=True))
                self.assertEqual(self.state()['owed'], {})

    def test_a_disk_that_cannot_flush_a_folder_saves_all_the_same(self):
        flush = os.fsync

        def files_only(why):
            def fsync(fd):
                if stat.S_ISDIR(os.fstat(fd).st_mode):
                    raise OSError(why, 'a folder')
                flush(fd)
            return mock.patch('os.fsync', fsync)
        watch = Watch({named(1): body(10)})
        with files_only(errno.EIO), self.assertRaises(OSError):
            self.sync(watch)
        full = mock.patch('fcntl.F_FULLFSYNC', 51, create=True)
        with full, mock.patch('fcntl.fcntl', side_effect=OSError(errno.EIO, 'no')), self.assertRaises(OSError):
            self.sync(watch)
        with full, files_only(errno.EINVAL), mock.patch('fcntl.fcntl', side_effect=OSError(errno.ENOTSUP, 'no')):
            self.assertTrue(self.sync(watch))
        self.assertEqual(list(self.saved().values()), [body(10)])

    def test_a_read_that_brings_nothing_is_a_wrong_download(self):
        watch = Watch({named(1): body(1000)})
        answer = watch.answer

        def empty(kind, request):
            self.assertLess(len(watch.of('read_file')), 3)
            return {'chunk': pb.FileChunk()} if kind == 'read_file' and request.read_file.offset else answer(kind, request)
        watch.answer = empty
        self.assertFalse(self.sync(watch))
        self.assertEqual(([r.offset for r in watch.of('read_file')], self.left_over()), ([0, 448], []))

    def test_a_file_gone_part_way_leaves_nothing(self):
        watch = Watch({named(1): body(1000)})
        watch.faults = [('read_file', None), ('read_file', pb.NOT_FOUND)]
        self.assertFalse(self.sync(watch))
        self.assertEqual((self.left_over(), self.state()['owed']), ([], {}))

    def test_a_full_disk_leaves_no_part_under_a_files_name(self):
        for on_demand in (False, True):
            for nth in (1, 3, 5):  # the state, the file, the state again; each is followed by its folder
                with self.subTest(on_demand=on_demand, nth=nth):
                    self.anew()
                    self.sync(Watch())
                    before = (self.out / wrist_sync.STATE).read_bytes()
                    watch = Watch({}, {named(1): pb.ON_DEMAND}) if on_demand else Watch({named(1): body(1000, 9)})
                    calls = []

                    def full(_):
                        calls.append(1)
                        if len(calls) == nth:
                            raise OSError('no space')
                    with mock.patch('os.fsync', full), self.assertRaises(OSError):
                        self.sync(watch)
                    self.assertEqual(len(self.saved()), int(nth == 5))
                    if nth == 1:
                        self.assertEqual((self.out / wrist_sync.STATE).read_bytes(), before)
                    self.state()
                    self.assertTrue(self.sync(watch))
                    self.assertEqual(list(self.saved().values()), [body(1000, 9)])

    def test_a_write_that_does_not_go_is_not_a_file_unanswered(self):
        watch = Watch({named(1): body(10)})

        async def stuck(frame):
            raise asyncio.TimeoutError

        def listed():
            watch.session.write = stuck
        watch.faults = [('list_files', pb.NO_HELLO), ('list_files', listed)]
        with self.assertRaises(wrist_sync.SyncError):
            self.sync(watch)
        self.assertEqual((len(self.state()['owed']), self.state()['last']), (1, []))

    def test_an_unanswered_request_begins_again_once(self):
        watch = Watch({named(1): body(1000)})
        watch.faults = [('read_file', None), ('read_file', 'silent')]
        self.assertTrue(self.sync(watch))
        self.assertEqual((len(watch.of('hello')), [r.offset for r in watch.of('read_file')]), (2, [0, 448, 448, 896]))
        self.assertEqual(len({r.id for r in watch.asked}), len(watch.asked))
        watch.add(named(2), body(20))
        watch.faults = [('read_file', 'silent')] * 2
        with self.assertRaisesRegex(wrist_sync.SyncError, 'did not answer read_file'):
            self.sync(watch)

    def test_hello_unanswered_twice_ends_it(self):
        watch = Watch()
        watch.faults = [('hello', 'silent')]
        self.assertTrue(self.sync(watch))
        watch.faults = [('hello', 'silent')] * 2
        with self.assertRaisesRegex(wrist_sync.SyncError, 'did not answer hello'):
            self.sync(watch)

    def test_on_demand_is_read_to_its_end_once(self):
        watch = Watch({}, {named(1): pb.ON_DEMAND})
        watch.archive = pb.ARCHIVE_UNCLAIMED
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual(self.saved(), {'a0000001': body(1000, 9)})
        self.assertEqual([(r.size, r.crc32) for r in watch.of('ack_file')], [(1000, zlib.crc32(body(1000, 9)))])
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual(watch.of('read_file'), [])
        watch.log.clear()
        watch.archive = pb.ARCHIVE_READY
        watch.add(named(1), body(1001, 9))
        self.assertTrue(self.sync(watch))
        self.assertEqual(len(list(self.out.glob('*-a0000001-*.fit'))), 2)

    def test_on_demand_held_is_acknowledged_later_and_not_read_again(self):
        watch = Watch({}, {named(1): pb.ON_DEMAND})
        watch.archive = pb.ARCHIVE_FAILING
        for _ in range(2):
            self.sync(watch)
        self.assertEqual((watch.of('read_file'), watch.of('ack_file'), len(self.saved())), ([], [], 1))
        self.sync(watch, ack=True)
        self.assertEqual((watch.of('read_file'), watch.synced), ([], {named(1)}))
        self.sync(watch, ack=True)
        self.assertEqual(watch.of('ack_file'), [])

    def test_on_demand_made_anew_is_read_once_more_and_both_kept(self):
        watch = Watch({}, {named(1): pb.ON_DEMAND})
        watch.archive = pb.ARCHIVE_UNCLAIMED
        self.sync(watch)
        old, = self.out.glob('*.fit')
        os.utime(old, (1, 1))
        watch.renders = 10
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual((len(watch.of('ack_file')), watch.synced), (2, {named(1)}))
        self.assertEqual(len(list(self.out.glob('*.fit'))), 2)
        watch.synced.clear()
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual((watch.of('read_file'), len(watch.of('ack_file'))), ([], 1))
        watch.synced.clear()
        watch.faults = [('ack_file', pb.DIFFERS)] * 3
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual((len(watch.of('ack_file')), sum(not r.offset for r in watch.of('read_file'))), (2, 1))

    def test_owed_as_ready_and_listed_on_demand_is_fetched_without_the_archive_and_from_it_once_it_is_back(self):
        for archive in (pb.ARCHIVE_FAILING, pb.ARCHIVE_UNCLAIMED):
            for chunks in (0, 2):
                with self.subTest(archive=archive, chunks=chunks):
                    self.anew()
                    watch = Watch({named(1): body(2000)})
                    self.interrupted(watch, chunks)
                    watch.log, watch.archive = {named(1): pb.ON_DEMAND}, archive
                    self.sync(watch)
                    self.assertEqual([r.record for r in watch.of('read_file')], [0, 0, 0])
                    self.assertEqual(self.saved(), {'a0000001': body(1000, 9)})
                    watch.archive = pb.ARCHIVE_READY
                    self.assertTrue(self.sync(watch, ack=True))
                    self.assertEqual([(r.record, r.offset) for r in watch.of('read_file')],
                                     [(1, at) for at in range(448 * chunks, 2000, 448)])
                    self.assertEqual(sorted(p.stat().st_size for p in self.out.glob('*.fit')), [1000, 2000])
                    self.assertEqual((self.left_over(), self.state()['owed']), ([], {}))

    def test_the_same_bytes_on_demand_and_then_from_the_archive_are_read_once(self):
        watch = Watch({named(1): body(1000, 9)})
        self.interrupted(watch)
        watch.log, watch.archive = {named(1): pb.ON_DEMAND}, pb.ARCHIVE_FAILING
        self.sync(watch)
        watch.log, watch.archive = {}, pb.ARCHIVE_READY
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual((watch.of('read_file'), len(watch.of('ack_file'))), ([], 1))

    def test_one_that_comes_wrong_from_the_archive_is_not_read_on_demand(self):
        watch = Watch({named(1): body(10)}, {named(1): pb.ON_DEMAND})
        watch.spoilt = {named(1)}
        for _ in range(5):
            self.sync(watch)
            self.assertEqual({r.record for r in watch.of('read_file')} - {1}, set())
        self.assertEqual(self.saved(), {})

    def test_one_found_damaged_part_way_is_read_on_demand(self):
        watch = Watch({named(1): body(1000)}, {named(1): pb.ON_DEMAND})
        watch.faults = [('read_file', None), ('read_file', pb.DAMAGED)]
        self.sync(watch)
        self.assertEqual(self.saved(), {'a0000001': body(1000, 9)})

    def test_one_the_archive_cannot_give_is_read_on_demand(self):
        for code in (pb.NOT_FOUND, pb.DAMAGED):
            with self.subTest(code=code):
                self.anew()
                watch = Watch({named(1): body(10)}, {named(1): pb.ON_DEMAND})
                watch.faults = [('read_file', code)]
                self.sync(watch)
                self.assertEqual(([r.record for r in watch.of('read_file')], self.saved()),
                                 ([1, 0, 0, 0], {'a0000001': body(1000, 9)}))

    def test_held_from_the_archive_and_then_on_demand_can_be_acknowledged_there(self):
        watch = Watch({named(1): body(10)})
        self.sync(watch)
        watch.log, watch.archive = {named(1): pb.ON_DEMAND}, pb.ARCHIVE_FAILING
        self.sync(watch)
        self.assertEqual(watch.of('read_file'), [])
        watch.log, watch.archive = {}, pb.ARCHIVE_READY
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual((watch.of('read_file'), [r.record for r in watch.of('ack_file')]), ([], [1]))

    def test_on_demand_saved_and_the_run_killed_is_not_read_again(self):
        watch = Watch({named(2): body(10)}, {named(1): pb.ON_DEMAND})
        states = []
        watch.faults = [('read_file', None), ('read_file', lambda: states.append(self.state()))]
        self.sync(watch)
        (self.out / wrist_sync.STATE).write_text(json.dumps(states[0]))
        self.assertTrue(self.sync(watch))
        self.assertEqual(watch.of('read_file'), [])

    def test_on_demand_cut_short_and_then_ready(self):
        watch = Watch({}, {named(1): pb.ON_DEMAND})
        self.interrupted(watch, 1)
        watch.log = {}
        watch.add(named(1), body(10))
        self.assertTrue(self.sync(watch))
        self.assertEqual(([r.record for r in watch.of('read_file')], self.saved()), ([1], {'a0000001': body(10)}))

    def test_on_demand_cut_short_is_asked_for_only_while_it_is_listed(self):
        for state in (*self.UNREADABLE, None):
            with self.subTest(state=state):
                self.anew()
                watch = Watch({}, {named(1): pb.ON_DEMAND})
                self.interrupted(watch, 1)
                watch.log = {named(1): state} if state else {}
                self.assertTrue(self.sync(watch))
                self.assertEqual(watch.of('read_file'), [])
                watch.log = {named(1): pb.ON_DEMAND}
                self.assertTrue(self.sync(watch))
                self.assertEqual([r.offset for r in watch.of('read_file')], [0, 448, 896])
                self.assertEqual(self.saved(), {'a0000001': body(1000, 9)})

    def test_one_missing_from_a_list_and_counted_unread_is_not_forgotten(self):
        watch = Watch({named(1): body(10)}, {named(1): pb.FAILED, named(2): pb.ON_DEMAND, named(3): pb.ON_DEMAND})
        watch.damaged, watch.busy = {named(1)}, {named(3): 'read_file'}
        self.run_busy(watch)
        folder = wrist_sync.Folder(self.out)
        folder.wrong = {named(2): {'tries': 2, 'day': self.day}}
        folder.last = [named(2)]
        folder.save()
        before = self.state()
        self.assertEqual((len(before['owed']), before['first']), (1, f'{named(3):016x}'))
        log, watch.log, watch.unread = watch.log, {}, 3
        self.sync(watch)
        after = self.state()
        for k in ('wrong', 'last', 'first'):
            self.assertEqual(after[k], before[k])
        self.assertEqual(list(after['owed']), list(before['owed']))
        self.assertFalse(any('no longer' in s for s in self.said))
        watch.log, watch.unread, watch.busy, watch.damaged = log, 0, {}, set()
        self.sync(watch)
        self.assertEqual((len(self.saved()), self.state()['last'], self.state()['wrong']), (3, [], {}))
        watch.log = {}
        self.assertTrue(self.sync(watch))
        self.assertEqual(self.said, [])

    def test_on_demand_read_again_and_wrong_three_times_is_then_read_once_a_day(self):
        watch = Watch({}, {named(1): pb.ON_DEMAND})
        self.sync(watch)
        watch.renders = 10
        whole = watch.answer

        def spoilt(kind, request):
            answer = whole(kind, request)
            if 'chunk' in answer:
                answer['chunk'].data = bytes(len(answer['chunk'].data))
            return answer
        watch.answer = spoilt

        def run(*prefixes):
            return self.sync(watch, *prefixes, ack=True), len(watch.of('ack_file')), len(watch.of('read_file')) > 0
        self.assertEqual([run() for _ in range(5)], [(False, 1, True)] * 3 + [(True, 1, False)] * 2)
        self.day += '9'
        self.assertEqual([run() for _ in range(2)], [(False, 1, True), (True, 1, False)])
        self.assertEqual(run('a0000001'), (False, 1, True))
        watch.answer = whole
        self.assertEqual(run('a0000001'), (True, 2, True))
        self.assertEqual((len(list(self.out.glob('*.fit'))), self.state()['wrong']), (2, {}))

    def test_on_demand_wrong_three_times_is_then_read_once_a_day(self):
        watch = Watch({}, {named(1): pb.ON_DEMAND})
        whole = watch.answer

        def spoilt(kind, request):
            answer = whole(kind, request)
            if 'chunk' in answer:
                answer['chunk'].data = bytes(len(answer['chunk'].data))
            return answer
        watch.answer = spoilt

        said = []

        def run(*prefixes):
            ok = self.sync(watch, *prefixes)
            said.append(any('once a day' in s for s in self.said))
            return ok, len(watch.of('read_file')) > 0
        self.assertEqual([run() for _ in range(5)], [(False, True)] * 3 + [(True, False)] * 2)
        self.assertEqual(said, [False, False, True, False, False])
        self.day += '9'
        self.assertEqual([run() for _ in range(2)], [(False, True), (True, False)])
        watch.answer = whole
        self.assertEqual(run('a0000001'), (True, True))
        self.assertEqual((self.saved(), self.state()['wrong']), ({'a0000001': body(1000, 9)}, {}))

    def test_owed_files_wait_for_the_archive_while_on_demand_ones_come(self):
        watch = Watch({named(1): body(10)})
        watch.faults = [('read_file', 'drop the link')]
        with self.assertRaises(wrist_sync.SyncError):
            self.sync(watch)
        watch.archive = pb.ARCHIVE_FAILING
        watch.log = {named(2): pb.ON_DEMAND}
        self.sync(watch, ack=True)
        self.assertEqual({r.id for r in [*watch.of('read_file'), *watch.of('ack_file')]}, {named(2)})
        self.assertEqual(len(self.state()['owed']), 1)

    def test_failed_is_not_owed_and_does_not_end_what_is(self):
        watch = Watch({named(1): body(10)})
        watch.damaged = {named(1)}
        self.sync(watch)
        watch.log = {named(1): pb.FAILED, named(2): pb.FAILED}
        self.sync(watch)
        self.assertEqual(list(self.state()['owed']), [f'{named(1):016x}'])
        watch.damaged.clear()
        self.sync(watch)
        self.assertEqual(list(self.saved()), ['a0000001'])

    def test_a_session_the_watch_lost_is_begun_again_once(self):
        watch = Watch({named(1): body(10)})
        watch.faults = [('read_file', pb.NO_HELLO)]
        self.assertTrue(self.sync(watch))
        self.assertEqual(len(watch.of('hello')), 2)
        watch.add(named(2), body(20))
        for second in (pb.NO_HELLO, 'silent'):
            watch.faults = [('list_files', pb.NO_HELLO), ('read_file', second)]
            with self.assertRaises(wrist_sync.SyncError):
                self.sync(watch)
            self.assertEqual(len(watch.of('hello')), 2)

    def test_an_ack_answered_damaged_is_sent_again_next_time_and_the_next_file_asked_for(self):
        watch = Watch({named(1): body(10), named(2): body(20)})
        watch.faults = [('ack_file', pb.DAMAGED)]
        self.assertTrue(self.sync(watch, ack=True))
        self.assertEqual((len(self.saved()), watch.synced), (2, {(named(1), body(10))}))
        self.assertEqual(list(self.state()['owed']), [f'{named(2):016x}'])
        self.sync(watch, ack=True)
        self.assertEqual((watch.of('read_file'), len(watch.of('ack_file'))), ([], 1))

    def test_a_workout_is_chosen_by_its_digits(self):
        watch = Watch({named(1, 0xABCD1234): body(10), named(2, 0xABCD5678): body(20), named(3, 0x11112222): body(30)})
        with self.assertRaisesRegex(wrist_sync.SyncError, 'several'):
            self.sync(watch, 'abcd')
        with self.assertRaisesRegex(wrist_sync.SyncError, 'no workout'):
            self.sync(watch, '9999')
        self.assertTrue(self.sync(watch, 'abcd1', ack=True))
        self.assertEqual(self.saved(), {'abcd1234': body(10)})
        with self.assertRaisesRegex(wrist_sync.SyncError, 'several'):
            self.sync(watch, 'abcd')
        self.assertTrue(self.sync(watch, 'abcd1234'))
        self.assertTrue(self.said[0].startswith('have '))
        self.assertTrue(self.sync(watch))
        self.assertEqual(len(self.saved()), 3)

    def test_two_whole_names_with_the_same_digits_are_two_files(self):
        watch = Watch({named(1, 0xABCD1234): body(10), named(2, 0xABCD1234): body(20)})
        with self.assertRaisesRegex(wrist_sync.SyncError, 'several'):
            self.sync(watch, 'abcd1234')
        self.assertTrue(self.sync(watch))
        self.assertEqual(len(list(self.out.glob('*.fit'))), 2)

    def test_a_file_cut_short_by_hand_is_not_written_over(self):
        watch = Watch({named(1): body(10)})
        self.sync(watch)
        path = next(self.out.glob('*.fit'))
        path.write_bytes(b'mine')
        self.assertFalse(self.sync(watch))
        self.assertEqual(path.read_bytes(), b'mine')

    def test_a_watch_that_serves_no_files_says_so(self):
        watch = Watch()
        watch.requests = [2, 3]
        with self.assertRaisesRegex(wrist_sync.SyncError, 'serves no files'):
            self.sync(watch)

    def test_a_watch_of_another_version_says_so(self):
        watch = Watch()
        watch.protocol = 1
        with self.assertRaisesRegex(wrist_sync.SyncError, 'another version'):
            self.sync(watch)


class Taken(unittest.TestCase):
    """Two programs on one connection."""

    def test_the_last_to_say_hello_has_it_and_the_other_stops(self):
        async def go():
            watch, sessions = Watch(), []
            both = mock.Mock(notified=lambda value: [s.notified(value) for s in sessions])
            for _ in range(2):
                sessions.append(wrist_sync.Session(watch.write))
                watch.session = both
                self.assertEqual(await sessions[-1].hello(), '0.8.0')
            with self.assertRaisesRegex(wrist_sync.SyncError, 'another program'):
                await wrist_sync.list_files(sessions[0])
            self.assertEqual((await wrist_sync.list_files(sessions[1])).files, {})
        asyncio.run(go())

    def test_an_earlier_hellos_answer_is_no_replacement(self):
        async def go():
            watch, early = Watch(), []
            watch.session = mock.Mock(notified=early.append)
            gone = wrist_sync.Session(watch.write)
            asking = asyncio.ensure_future(gone.hello())
            while not early:
                await asyncio.sleep(0)
            asking.cancel()
            mine = wrist_sync.Session(watch.write)
            watch.session = mine
            for value in early:
                mine.notified(value)
            self.assertEqual(await mine.hello(), '0.8.0')
            watch.say(reply=pb.Reply(to=1, hello=pb.HelloReply(protocol=2)))
            with self.assertRaisesRegex(wrist_sync.SyncError, 'another program'):
                await wrist_sync.list_files(mine)
        asyncio.run(go())

    def test_after_beginning_again_only_the_last_hello_counts(self):
        async def go():
            async def write(_):
                if len(session.hellos) == 2:
                    wrist_sync.TIMEOUT_S = 10
            session = wrist_sync.Session(write)
            session.next_id = 0
            sender = wrist_sync.Sender()

            def answer(to):
                message = pb.FromWatch(reply=pb.Reply(to=to, hello=pb.HelloReply(protocol=2)))
                for frame in sender.frames(message.SerializeToString()):
                    session.notified(frame)
            asking = asyncio.ensure_future(session.hello())
            while len(session.hellos) < 2:
                await asyncio.sleep(0.001)
            answer(session.hellos[0])
            answer(3)
            self.assertIsNone(session.ended)
            answer(session.hellos[1])
            await asking
            answer(session.hellos[0])
            self.assertIsNone(session.ended)
            answer(3)
            self.assertIsNotNone(session.ended)
        with mock.patch.object(wrist_sync, 'TIMEOUT_S', 0.02):
            asyncio.run(go())

    def test_a_session_begun_again_waits_for_its_own_hello_once_more(self):
        async def go():
            watch = Watch()
            watch.session = session = wrist_sync.Session(watch.write)
            await session.hello()
            watch.faults = [('list_files', 'silent'), (
                'hello', lambda: watch.say(reply=pb.Reply(to=1, hello=pb.HelloReply(protocol=2))))]
            self.assertEqual((await wrist_sync.list_files(session)).files, {})
        with mock.patch.object(wrist_sync, 'TIMEOUT_S', 0.02):
            asyncio.run(go())

    def test_the_start_and_hello_share_a_write_with_room(self):
        async def go():
            for room, writes in ((20, 3), (244, 1)):
                watch = Watch()
                watch.room = room
                sent = []

                async def write(value):
                    sent.append(value)
                    await watch.write(value)
                watch.session = wrist_sync.Session(write, room=room)
                await watch.session.hello()
                self.assertEqual(len(sent), writes)
                self.assertEqual(sent[0][2:5], bytes([wrist_sync.START, 0, 0]))
        asyncio.run(go())

    def test_any_numbering_left_behind(self):
        async def go():
            for left in range(0, 65536, 4093):
                watch = Watch()
                watch.receiver.last = watch.receiver.began = left
                watch.session = wrist_sync.Session(watch.write)
                watch.session.sender.began = left
                self.assertEqual(await watch.session.hello(), '0.8.0')
                self.assertEqual(len(watch.of('hello')), 1)
        asyncio.run(go())


class Starts(unittest.TestCase):
    def test_a_start_ends_a_message_and_a_copy_does_nothing(self):
        old = wrist_sync.Sender(9).frames(b'a' * 40)
        new = wrist_sync.Sender()
        start = new.start()
        receiver = wrist_sync.Receiver()
        value = old[0] + start + new.frames(b'new')[0]
        got = [g for v in (value, value) for g in receiver.receive(v)]
        self.assertEqual([g for g in got if g[0] == 'message'], [('message', b'new')])
        self.assertEqual(got[0], ('unfinished', 9))
        self.assertEqual(len(start), 5)

    def test_the_flag_on_a_frame_that_carries_something_is_refused(self):
        receiver = wrist_sync.Receiver()
        receiver.receive(wrist_sync.Sender(100).frames(b'x')[0])
        self.assertEqual(receiver.receive(bytes([3, 0, 4, 1, 0, 7])), [('repeat', 3)])
        self.assertEqual(receiver.receive(bytes([101, 0, 4, 1, 0, 7])), [('flags', 101)])
        self.assertEqual(receiver.receive(wrist_sync.Sender(102).frames(b'y')[0]), [('message', b'y')])

    def test_a_refused_frame_breaks_the_message_it_falls_into(self):
        for flags in (0x04, 0x08):
            with self.subTest(flags=flags):
                receiver = wrist_sync.Receiver()
                got = [g for w in ('0000010100aa', f'0100{flags:02x}0100ff', '0200020100bb', '0300000100cc')
                       for g in receiver.receive(bytes.fromhex(w))]
                self.assertEqual(got, [('flags', 1), ('unfinished', 0), ('orphan', 2), ('message', b'\xcc')])


class Bluetooth(unittest.TestCase):
    """`run` over a stand-in for bleak."""

    def setUp(self):
        self.disconnects = 0

    def run_tool(self, watch, *argv, services=(wrist_sync.SERVICE,), room=20, attach=None):
        bluetooth = self

        class Services:
            def get_service(self, uuid):
                return uuid if uuid in services else None

            def get_characteristic(self, uuid):
                assert uuid == wrist_sync.CONTROL
                return mock.Mock(max_write_without_response_size=room)

        class Client:
            def __init__(self, device, **kwargs):
                self.services = Services()
                watch.drop = lambda: kwargs['disconnected_callback'](self)

            async def connect(self):
                pass

            async def disconnect(self):
                bluetooth.disconnects += 1

            async def start_notify(self, uuid, callback):
                assert uuid == wrist_sync.EVENTS
                if attach:
                    raise attach
                watch.session = mock.Mock(notified=lambda value: callback(None, bytearray(value)))

            async def write_gatt_char(self, uuid, data, response):
                assert (uuid, response) == (wrist_sync.CONTROL, True)
                await watch.write(data)

        async def scan(ours, timeout, service_uuids):
            device = mock.Mock(address='X', details=None)
            for name, uuids in (('Other', []), ('UNA', [wrist_sync.SERVICE])):
                if ours(device, mock.Mock(service_uuids=uuids, local_name=name)):
                    return device
            return None

        out = io.StringIO()
        with mock.patch('bleak.BleakClient', Client), \
                mock.patch('bleak.BleakScanner.find_device_by_filter', scan), \
                mock.patch.object(sys, 'argv', ['wrist-sync.py', *argv]), contextlib.redirect_stdout(out):
            with self.assertRaises(SystemExit) as end:
                wrist_sync.main()
        return end.exception.code, out.getvalue()

    def test_it_finds_the_watch_by_its_service_and_saves(self):
        with tempfile.TemporaryDirectory() as d:
            code, said = self.run_tool(Watch({named(1): body(700)}), '--out', f'{d}/new')
            self.assertEqual(code, 0, said)
            self.assertEqual([p.read_bytes() for p in Path(d, 'new').glob('*.fit')], [body(700)])

    def test_it_hangs_up_when_done(self):
        self.run_tool(Watch(), '--list')
        self.assertEqual(self.disconnects, 1)

    def test_a_replaced_client_leaves_the_link_to_the_other(self):
        watch = Watch()

        def replaced():
            watch.say(reply=pb.Reply(to=1, hello=pb.HelloReply(protocol=2)))
            watch.drop()
        watch.faults = [('list_files', replaced)]
        self.assertIn('another program', self.run_tool(watch, '--list')[0])
        self.assertEqual(self.disconnects, 0)

    def test_a_link_that_drops_ends_it_at_once(self):
        watch = Watch()

        def drop():
            watch.drop()
            return 'silent'
        watch.faults = [('list_files', drop)]
        with mock.patch.object(wrist_sync, 'TIMEOUT_S', 0.5):
            self.assertIn('link to the watch dropped', self.run_tool(watch, '--list')[0])
        self.assertEqual(len(watch.of('hello')), 1)

    def test_a_link_that_cannot_be_attached_says_what_to_do(self):
        from bleak.exc import BleakError
        code, _ = self.run_tool(Watch(), '--list', attach=BleakError('refused'))
        self.assertIn('did not secure the link', code)
        self.assertNotIn('link to the watch dropped', code)

    def test_only_a_first_write_that_does_not_go_says_to_pair_and_is_not_sent_again(self):
        watch, writes = Watch(), []

        async def stuck(value):
            writes.append(value)
            await asyncio.Event().wait()
        watch.write = stuck
        with mock.patch.object(wrist_sync, 'PAIRING_S', 0.05):
            code, _ = self.run_tool(watch, '--list')
        self.assertIn('did not secure the link', code)
        self.assertEqual(len(writes), 1)
        watch = Watch()

        def stick():
            watch.write = stuck
        watch.faults = [('hello', stick)]
        with mock.patch.object(wrist_sync, 'TIMEOUT_S', 0.05):
            self.assertNotIn('did not secure the link', self.run_tool(watch, '--list')[0])

    def test_a_workout_that_does_not_arrive_fails_the_run(self):
        watch = Watch({named(1): body(10)})
        watch.spoilt = {named(1)}
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(self.run_tool(watch, '--out', d)[0], 1)

    def test_only_the_first_write_waits_for_pairing(self):
        async def slow(value):
            await asyncio.sleep(0.05)
            await write(value)
        for pairing, whole in ((5, True), (0.01, False)):
            with self.subTest(pairing=pairing):
                watch = Watch()
                watch.room = 244
                write, watch.write = watch.write, slow
                with mock.patch.object(wrist_sync, 'PAIRING_S', pairing), \
                        mock.patch.object(wrist_sync, 'TIMEOUT_S', 0.01):
                    self.run_tool(watch, '--list', room=244)
                # The rest of the session is as slow, and does not wait.
                self.assertEqual((len(watch.of('hello')) > 0, watch.of('list_files')), (whole, []))

    def test_a_write_is_as_long_as_the_host_and_the_watch_take(self):
        for room, most in ((5, 20), (100, 100), (512, 244)):
            watch = Watch()
            watch.room = most
            self.assertEqual(self.run_tool(watch, '--list', room=room)[0], 0)

    def test_list_says_what_can_be_read_of_a_file_listed_twice(self):
        watch = Watch({named(1): body(10)}, {named(1): pb.NOT_YET})
        self.assertIn('10 bytes', self.run_tool(watch, '--list')[1])

    def test_list_saves_nothing(self):
        watch = Watch({named(1): body(700)})
        code, said = self.run_tool(watch, '--list')
        self.assertEqual((code, watch.of('read_file')), (0, []))
        self.assertRegex(said, 'a0000001 .* squash +700 bytes')

    def test_files_that_become_ready_meanwhile_are_fetched_too(self):
        watch = Watch({named(1): body(10)})

        def ready():
            watch.add(named(2), body(20))
            watch.say(event=pb.Event(files_changed=pb.FilesChanged()))
        watch.faults = [('read_file', ready)]
        with tempfile.TemporaryDirectory() as d:
            code, said = self.run_tool(watch, '--out', d)
            self.assertEqual((code, len(list(Path(d).glob('*.fit')))), (0, 2), said)

    def test_a_workout_that_is_no_digits_is_refused(self):
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(self.run_tool(Watch(), 'abc')[0], 2)

    def test_a_watch_under_another_name_is_not_taken(self):
        code, _ = self.run_tool(Watch(), '--name', 'Mine')
        self.assertIn('no watch advertising the sync service as Mine:', code)

    def test_a_remembered_table_without_the_service_says_what_to_do(self):
        code, _ = self.run_tool(Watch(), services=())
        self.assertIn('pair again', code)


if __name__ == '__main__':
    unittest.main()
