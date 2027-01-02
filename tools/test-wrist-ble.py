#!/usr/bin/env python3
"""Host tests for wrist-ble.py's pairing answers; no watch needed."""
import asyncio
import importlib.util
from pathlib import Path
import re
import unittest
import unittest.mock

spec = importlib.util.spec_from_file_location('wrist_ble', Path(__file__).with_name('wrist-ble.py'))
wrist_ble = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wrist_ble)
answers = wrist_ble.pairing_answers


def untagged(data):
    return data[1:] if data[0] & 0xC0 == wrist_ble.wrist_port.TAG else data


class FastAnswers(unittest.TestCase):
    """A watch that answers before the write's own response returns."""

    def client(self, con, answers):
        class Client:
            mtu_size = 247

            async def start_notify(self, _uuid, _callback):
                pass

            async def write_gatt_char(self, _uuid, data, response):
                for command, answer in answers.items():
                    if untagged(data).startswith(command.encode()):
                        con.on_notify(None, (answer + '\n').encode())

        return Client()

    def test_attach_sees_a_fast_pong(self):
        import asyncio
        con = wrist_ble.Console(echo=lambda text: None)
        client = self.client(con, {'ping': '[console] pong'})
        self.assertIsNone(asyncio.run(asyncio.wait_for(wrist_ble.wrist_port.air_attach(client, con), 5)))

    def test_hasten_sees_a_fast_interval(self):
        import asyncio
        con = wrist_ble.Console(echo=lambda text: None)
        interval = f'{wrist_ble.wrist_port.FAST_INTERVAL * 1.25:.2f}'
        client = self.client(con, {'ble\r': f'[ble] connected, interval {interval} ms'})
        self.assertEqual(asyncio.run(asyncio.wait_for(wrist_ble.wrist_port.air_hasten(client, con), 5)),
                         f'interval {interval} ms')

    def test_kept_sees_a_fast_boot_state(self):
        import asyncio
        from unittest import mock
        made = []
        answers = {'ping': '[console] pong', 'boot': '[boot] state boot'}
        test = self

        class Console(wrist_ble.Console):
            def __init__(self):
                super().__init__(echo=lambda text: None)
                made.append(self)

        class Link:
            def __init__(self, *_args, **_kwargs):
                pass

            async def __aenter__(self):
                return test.client(made[-1], answers)

            async def __aexit__(self, *_exc):
                return False

        async def find(_name, timeout, adapter=None, scans=2):
            return object()

        real_sleep = asyncio.sleep

        async def no_wait(_seconds):
            await real_sleep(0)

        with mock.patch.object(wrist_ble, 'Console', Console), \
                mock.patch.object(wrist_ble, 'BleakClient', Link), \
                mock.patch.object(wrist_ble, 'find', find), \
                mock.patch.object(wrist_ble.asyncio, 'sleep', no_wait):
            self.assertTrue(asyncio.run(asyncio.wait_for(wrist_ble.wait_kept('watch', 2), 5)))


class Tags(unittest.TestCase):
    def watch(self, con, reads_tags, answers=True):
        class Client:
            sent = []

            async def start_notify(self, _uuid, _callback):
                pass

            async def write_gatt_char(self, _uuid, data, response):
                self.sent.append(data)
                if not answers:
                    return
                if not reads_tags and data[0] >= 0x80:
                    con.on_notify(None, b'[usb] unknown command: ?\r\n')
                elif untagged(data) == b'ping\r\n':
                    con.on_notify(None, b'[usb] pong\r\n')
        return Client()

    def attached(self, client, con):
        return asyncio.run(asyncio.wait_for(wrist_ble.wrist_port.air_attach(client, con), 5))

    def test_each_command_has_the_next_sequence_and_0_only_starts_a_link(self):
        con = wrist_ble.Console(echo=lambda text: None)
        client = self.watch(con, True)
        self.assertIsNone(self.attached(client, con))

        async def commands():
            for _ in range(130):
                await wrist_ble.send(client, 'press up')
        asyncio.run(commands())
        self.assertEqual(client.sent[0], b'\x80ping\r\n')
        self.assertEqual({data[1:] for data in client.sent[1:]}, {b'press up\r\n'})
        self.assertEqual([data[0] - 0x80 for data in client.sent[1:]], ([*range(1, 64)] * 3)[:130])
        self.assertIsNone(self.attached(client, con))
        self.assertEqual(client.sent[-1], b'\x80ping\r\n')

    def test_a_watch_that_reads_no_tags_is_sent_none(self):
        con = wrist_ble.Console(echo=lambda text: None)
        client = self.watch(con, False)
        self.assertIsNone(self.attached(client, con))
        asyncio.run(wrist_ble.send(client, 'press up'))
        self.assertEqual(client.sent, [b'\x80ping\r\n', b'ping\r\n', b'press up\r\n'])

    def test_a_watch_that_reads_no_tags_and_misses_a_ping_is_still_sent_none(self):
        con = wrist_ble.Console(echo=lambda text: None)
        client = self.watch(con, False)
        write = client.write_gatt_char

        async def misses_the_second(uuid, data, response):
            if len(client.sent) == 1:
                client.sent.append(data)
            else:
                await write(uuid, data, response)
        client.write_gatt_char = misses_the_second
        self.assertIsNone(self.attached(client, con))
        self.assertEqual(client.sent, [b'\x80ping\r\n', b'ping\r\n', b'ping\r\n'])

    def test_a_ping_with_no_answer_is_asked_again_as_a_start(self):
        con = wrist_ble.Console(echo=lambda text: None)
        client = self.watch(con, True, answers=False)
        self.assertFalse(asyncio.run(wrist_ble.wrist_port.air_ping(client, con, 2)))
        self.assertEqual(client.sent, [b'\x80ping\r\n'] * 2)


class Find(unittest.TestCase):
    def scan(self, found):
        import io
        scans = []

        async def find_device_by_name(name, timeout, **kw):
            scans.append(timeout)
            return found.pop(0)
        with unittest.mock.patch.object(wrist_ble.BleakScanner, 'find_device_by_name', find_device_by_name), \
                unittest.mock.patch('sys.stdout', io.StringIO()) as out:
            device = asyncio.run(wrist_ble.find('UNA'))
        return device, scans, out.getvalue()

    def test_a_first_scan_that_misses_is_tried_once_more(self):
        device, scans, out = self.scan([None, 'watch'])
        self.assertEqual((device, scans), ('watch', [15, 15]))
        self.assertIn('scanning again', out)

    def test_two_misses_are_not_found(self):
        device, scans, out = self.scan([None, None])
        self.assertEqual((device, scans), (None, [15, 15]))
        self.assertIn('-- not found (', out)

    def test_a_run_that_never_finds_the_watch_says_so_apart_from_a_failed_update(self):
        async def find(_name, adapter=None):
            return None
        with unittest.mock.patch.object(wrist_ble, 'find', find):
            self.assertEqual(asyncio.run(wrist_ble.run('UNA', update='app.bin')), wrist_ble.NOT_FOUND)
        self.assertNotEqual(wrist_ble.NOT_FOUND, 1)

    def test_a_pairing_that_never_finds_the_watch_says_so_too(self):
        import io

        async def find(_name, timeout=15, adapter=None):
            return None
        dbus, _ = fake_dbus(False)
        for pair in (lambda: wrist_ble.pair('UNA', None), lambda: wrist_ble.pair_by_hand('UNA', None, timeout=5)):
            port = Port({'ble': ['[ble] advertising as UNA, timing cable']})
            with dbus, unittest.mock.patch.object(wrist_ble, 'find', find), \
                    unittest.mock.patch.object(wrist_ble.wrist_port, 'open_console', lambda _port: port), \
                    unittest.mock.patch('sys.stdout', io.StringIO()):
                self.assertEqual(asyncio.run(asyncio.wait_for(pair(), 10)), wrist_ble.NOT_FOUND)


class PairingAnswers(unittest.TestCase):
    def test_match_confirms_both_sides_only_when_the_numbers_agree(self):
        self.assertEqual(answers('match', 'match', 123456, 123456), ('ble yes', 'yes'))
        self.assertEqual(answers('match', 'match', 123456, 654321), ('ble no', 'no'))

    def test_an_unknown_watch_number_never_matches(self):
        self.assertEqual(answers('match', 'match', 123456, None), ('ble no', 'no'))

    def test_given_answers_ignore_the_comparison(self):
        self.assertEqual(answers('no', 'yes', 123456, 123456), ('ble yes', 'no'))
        self.assertEqual(answers('yes', 'no', 123456, None), ('ble no', 'yes'))

    def test_the_watch_s_yes_can_be_its_own_button(self):
        self.assertEqual(answers('yes', 'select', 1, None), ('press select', 'yes'))

    def test_the_watch_can_be_told_nothing_and_the_host_can_stall_or_cancel(self):
        self.assertEqual(answers('never', 'none', 1, 1), (None, 'never'))
        self.assertEqual(answers('cancel', 'yes', 1, None), ('ble yes', 'cancel'))


class Port:
    """A watch's USB console: each command's answer, and after `connect()` the pairing as the watch says it."""

    def __init__(self, answers):
        import threading
        self.answers, self.sent, self.out = answers, [], b''
        self.lock = threading.Lock()

    def say(self, text):
        with self.lock:
            self.out += (text + '\r\n').encode()

    def write(self, data):
        command = data.decode().strip()
        if command:
            self.sent.append(command)
            for line in self.answers.get(command, []):
                self.say(line)

    def flush(self):
        pass

    def read(self, _n):
        import time
        with self.lock:
            data, self.out = self.out, b''
        if not data:
            time.sleep(0.01)
        return data


class ByHand(unittest.TestCase):
    """macOS: the operator compares the numbers; the tool answers the watch."""

    def pair(self, port, attach, answer='ask', reply='y', found=True):
        from unittest import mock
        import io
        asked = []

        class Client:
            def __init__(self, *_args, **_kwargs):
                pass

            async def __aenter__(self):
                return self

            async def __aexit__(self, *_exc):
                return False

        async def find(_name, timeout=15, adapter=None):
            return object() if found else None

        def ask(prompt):
            asked.append(prompt)
            return reply
        with mock.patch.object(wrist_ble.wrist_port, 'open_console', lambda _port: port), \
                mock.patch.object(wrist_ble, 'find', find), mock.patch.object(wrist_ble, 'BleakClient', Client), \
                mock.patch.object(wrist_ble, 'attach', attach), mock.patch('sys.stdout', io.StringIO()) as out:
            code = asyncio.run(asyncio.wait_for(wrist_ble.pair_by_hand('UNA', None, answer, ask, timeout=5), 10))
        return code, asked, out.getvalue()

    def test_the_watch_s_number_is_shown_and_the_operator_s_answer_sent(self):
        port = Port({'ble': ['[ble] advertising as UNA, timing cable'], 'ble yes': ['[ble] paired'],
                     'ble bonds': ['[ble] bonded devices: 1 80:D1:CE:10:81:FD']})

        async def attach(_client, _con, pairing):
            port.say("[ble] pairing: the central shows a number; if it is 012345, `ble yes` on the USB console")
            while 'ble yes' not in port.sent:
                await asyncio.sleep(0.01)
            return True
        code, asked, out = self.pair(port, attach)
        self.assertEqual(code, 0)
        self.assertEqual(asked, ['   Does the host show 012345? [y/n] '])
        self.assertEqual(port.sent, ['ble', 'ble pairing open', 'ble yes', 'ble bonds'])
        self.assertIn("The watch's number is 012345", out)
        self.assertIn('bonded devices: 1', out)

    def test_no_from_the_operator_is_no_to_the_watch(self):
        port = Port({'ble': ['[ble] advertising as UNA, timing cable'],
                     'ble no': ['[ble] pairing failed: status 02 (1 timeout, 2 failed, 3/4 LTK missing), reason 0C']})

        async def attach(_client, _con, pairing):
            port.say("[ble] pairing: the central shows a number; if it is 999999, `ble yes` on the USB console")
            while 'ble no' not in port.sent:
                await asyncio.sleep(0.01)
            return False
        code, _, out = self.pair(port, attach, reply='n')
        self.assertEqual(code, 1)
        self.assertIn('pairing failed', out)
        self.assertEqual(port.sent[:3], ['ble', 'ble pairing open', 'ble no'])
        self.assertIn('ble pairing close', port.sent, 'a failed pairing leaves pairing open')

    def test_a_bonded_central_coming_back_first_is_not_the_outcome(self):
        port = Port({'ble': ['[ble] advertising as UNA, timing cable'], 'ble no': ['[ble] pairing failed: status 02']})

        async def attach(_client, _con, pairing):
            port.say('[ble] paired')
            port.say("[ble] pairing: the central shows a number; if it is 999999, `ble yes` on the USB console")
            while 'ble no' not in port.sent:
                await asyncio.sleep(0.01)
            return False
        self.assertIn('-- [ble] pairing failed', self.pair(port, attach, reply='n')[2])

    def test_pairing_opened_is_closed_on_every_way_out_short_of_a_pairing(self):
        async def bonded(_client, _con, pairing):
            return True
        for found, code in ((False, wrist_ble.NOT_FOUND), (True, 0)):
            port = Port({'ble': ['[ble] advertising as UNA, timing cable']})
            self.assertEqual(self.pair(port, bonded, found=found)[0], code)
            self.assertEqual(port.sent[:2], ['ble', 'ble pairing open'])
            self.assertIn('ble pairing close', port.sent, f'found: {found}')

    def pair_for_real(self, port, write):
        """With the real `attach`, a client that notifies as bleak's CoreBluetooth backend does."""
        from unittest import mock
        import io
        started = []

        class Client:
            def __init__(self, *_args, **_kwargs):
                self.con = None

            async def __aenter__(self):
                return self

            async def __aexit__(self, *_exc):
                return False

            async def start_notify(self, _uuid, callback):
                if started:
                    raise ValueError('Characteristic notifications already started')
                started.append(callback)

            async def write_gatt_char(self, _uuid, data, response):
                await write(started[0], data)

        async def find(_name, timeout=15, adapter=None):
            return object()
        with mock.patch.object(wrist_ble.wrist_port, 'open_console', lambda _port: port), \
                mock.patch.object(wrist_ble, 'find', find), mock.patch.object(wrist_ble, 'BleakClient', Client), \
                mock.patch('sys.stdout', io.StringIO()) as out:
            code = asyncio.run(asyncio.wait_for(wrist_ble.pair_by_hand('UNA', None, 'yes', timeout=5), 15))
        return code, out.getvalue()

    def test_a_write_that_waited_out_the_pairing_is_tried_again_on_the_same_link(self):
        port = Port({'ble': ['[ble] advertising as UNA, timing cable'], 'ble yes': ['[ble] paired'],
                     'ble bonds': ['[ble] bonded devices: 1 80:D1:CE:10:81:FD']})

        async def write(notify, data):
            if 'ble yes' not in port.sent:
                port.say("[ble] pairing: the central shows a number; if it is 012345, `ble yes` on the USB console")
                raise asyncio.TimeoutError()
            notify(None, b'[usb] pong\n')
        code, out = self.pair_for_real(port, write)
        self.assertEqual(code, 0, out)

    def test_a_number_after_a_failed_first_write_is_still_answered(self):
        port = Port({'ble': ['[ble] advertising as UNA, timing cable'], 'ble yes': ['[ble] paired'],
                     'ble bonds': ['[ble] bonded devices: 1']})

        async def write(notify, data):
            if 'ble yes' not in port.sent:
                async def later():
                    await asyncio.sleep(0.5)
                    port.say("[ble] pairing: the central shows a number; if it is 012345, `ble yes` on the USB console")
                asyncio.ensure_future(later())
                raise RuntimeError('Insufficient authentication')
            notify(None, b'[usb] pong\n')
        code, out = self.pair_for_real(port, write)
        self.assertEqual(code, 0, out)

    def test_pair_by_hand_says_nothing_about_bonding_before_the_number(self):
        port = Port({'ble': ['[ble] advertising as UNA, timing cable'], 'ble yes': ['[ble] paired'],
                     'ble bonds': ['[ble] bonded devices: 1']})

        async def write(notify, data):
            if 'ble yes' not in port.sent:
                port.say("[ble] pairing: the central shows a number; if it is 012345, `ble yes` on the USB console")
                raise RuntimeError('Insufficient authentication')
            notify(None, b'[usb] pong\n')
        code, out = self.pair_for_real(port, write)
        self.assertEqual(code, 0, out)
        self.assertNotIn('bonded?', out)
        self.assertNotIn('--pair', out)

    def test_pair_by_hand_says_the_console_did_not_answer(self):
        port = Port({'ble': ['[ble] advertising as UNA, timing cable'], 'ble bonds': ['[ble] bonded devices: 1']})

        async def write(notify, data):
            pass
        from unittest import mock
        with mock.patch.object(wrist_ble.wrist_port, 'air_attach', lambda _client, _con: asyncio.sleep(0, 'no answer')):
            code, out = self.pair_for_real(port, write)
        self.assertEqual(code, 1, out)
        self.assertIn('no answer', out)

    def test_an_unanswered_link_outside_pairing_points_at_pair(self):
        class Client:
            async def start_notify(self, _uuid, _callback):
                pass

            async def write_gatt_char(self, _uuid, _data, response):
                raise RuntimeError('Insufficient authentication')
        from unittest import mock
        import io
        with mock.patch('sys.stdout', io.StringIO()) as out:
            self.assertFalse(asyncio.run(wrist_ble.attach(Client(), wrist_ble.Console())))
        self.assertIn('is this host bonded? (--pair)', out.getvalue())

    def test_the_operator_is_asked_in_a_thread_of_its_own(self):
        import threading
        seen = []

        def ask(prompt):
            seen.append((prompt, threading.current_thread().daemon))
            return 'y'
        self.assertEqual(asyncio.run(wrist_ble.asked(ask, 'same? ')), 'y')
        self.assertEqual(seen, [('same? ', True)])

    def test_no_number_after_a_failed_first_write_ends_soon(self):
        import time
        port = Port({'ble': ['[ble] advertising as UNA, timing cable']})

        async def write(notify, data):
            raise RuntimeError('the link dropped')
        with unittest.mock.patch.object(wrist_ble, 'NUMBER_AFTER_S', 0.3):
            t0 = time.time()
            code, out = self.pair_for_real(port, write)
        self.assertEqual(code, 1)
        self.assertLess(time.time() - t0, 3)
        self.assertIn('never showed a number', out)

    def test_already_bonded_needs_no_number(self):
        port = Port({'ble': ['[ble] advertising as UNA, timing cable'], 'ble bonds': ['[ble] bonded devices: 1']})

        async def attach(_client, _con, pairing):
            return True
        code, asked, out = self.pair(port, attach)
        self.assertEqual((code, asked), (0, []))
        self.assertIn('already bonded', out)

    def test_a_radio_that_is_off_is_said_and_nothing_connects(self):
        port = Port({'ble': ['[ble] off']})

        async def attach(_client, _con, pairing):
            raise AssertionError('connected')
        code, _, out = self.pair(port, attach)
        self.assertEqual(code, 1)
        self.assertIn('not advertising: [ble] off', out)


def fake_dbus(paired, shown=None):
    """dbus_fast as `pair` uses it, BlueZ holding a watch `paired` or not; the calls made, in order.
    With `shown`, pairing asks the agent to confirm that number."""
    import sys
    import types
    calls, agents = [], []

    class Interface:
        def __getattr__(self, name):
            async def call(*args):
                calls.append(name)
                if name == 'call_pair' and shown is not None:
                    await agents[0].RequestConfirmation('/org/bluez/hci0/dev_X', shown)
                return types.SimpleNamespace(value=paired)
            return call

    class Bus:
        def __init__(self, **_kw):
            pass

        async def connect(self):
            return self

        def add_message_handler(self, _handler):
            pass

        async def call(self, _message):
            pass

        def export(self, _path, agent):
            agents.append(agent)

        async def introspect(self, *_args):
            pass

        def get_proxy_object(self, *_args):
            return types.SimpleNamespace(get_interface=lambda _name: Interface())

        def disconnect(self):
            pass

    class ServiceInterface:
        def __init__(self, _name):
            pass
    modules = {
        'dbus_fast': types.SimpleNamespace(BusType=types.SimpleNamespace(SYSTEM=0), DBusError=type('DBusError', (Exception,), {}),
                                           Message=lambda **kw: kw, Variant=lambda *a: a),
        'dbus_fast.aio': types.SimpleNamespace(MessageBus=Bus),
        'dbus_fast.service': types.SimpleNamespace(ServiceInterface=ServiceInterface, method=lambda: (lambda f: f)),
    }
    return unittest.mock.patch.dict(sys.modules, modules), calls


def session_spec():
    spec = importlib.util.spec_from_file_location('wrist_session', Path(__file__).with_name('wrist-session.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class PairOnBlueZ(unittest.TestCase):
    def setUp(self):
        import tempfile
        self.dir = tempfile.TemporaryDirectory()
        self.commands = Path(self.dir.name) / 'cmds'

    def tearDown(self):
        self.dir.cleanup()

    def pair(self, paired, host, watch, commands=None, port=None, shown=None, named=lambda: True, **more):
        import io
        import types
        found = []

        async def find(_name, timeout=15, adapter=None):
            found.append(adapter)
            return types.SimpleNamespace(details={'path': '/org/bluez/hci0/dev_X'}, address='C2:3D:4E:5F:60:71') if named() else None
        dbus, calls = fake_dbus(paired, shown)
        with dbus, unittest.mock.patch.object(wrist_ble, 'find', find), \
                unittest.mock.patch.object(wrist_ble.wrist_port, 'open_console', lambda _port: port), \
                unittest.mock.patch('sys.stdout', io.StringIO()) as out:
            code = asyncio.run(wrist_ble.pair('UNA', None, host, watch, commands=commands, adapter='hci1', **more))
        return code, found, calls, out.getvalue()

    def switched(self, settle):
        """A pairing answered by the watch's Select, the host's answer kept back, then --switch: against a
        watch whose Select is the radio's switch again `settle` seconds after the pairing ends."""
        import time
        watch = self

        class Watch(Port):
            on, ended = True, None

            def write(self, data):
                command = data.decode().strip()
                if command == 'press select':
                    self.say('[button] injected short press Select: face lit for 3 s')
                if command == 'press select' and self.ended is None:
                    watch.answered = time.time()
                elif command == 'press select' and time.time() >= self.ended + settle:
                    self.on = not self.on
                    self.say(f'[ble] status phone=off peers=- radio={"ok" if self.on else "off"} plan=ok drift=0s')
                elif command == 'ble on':
                    self.on = True
                if command != 'ble':
                    self.answers['ble'] = ['[ble] connected, timing cable' if self.on else '[ble] off (chip asleep)']
                super().write(data)
        port = Watch({'ble': ["[ble] connected; COMPARE with the central's number, then `ble yes` or `ble no`: 042517"]})
        real = wrist_ble.switch_check

        async def check(command, mark):
            watch.accepted = port.ended = time.time()
            return await real(command, mark)
        with unittest.mock.patch.object(wrist_ble, 'READ_S', 0.05), unittest.mock.patch.object(wrist_ble, 'SETTLED_S', 1.5), \
                unittest.mock.patch.object(wrist_ble, 'switch_check', check):
            code, _, _, out = self.pair(False, 'yes', 'select', port=port, shown=42517, host_delay=1.0, switch=True)
        return code, port, out

    def test_select_just_after_a_pairing_must_not_switch_the_radio_off(self):
        code, port, out = self.switched(1.0)
        self.assertEqual(code, 0, out)
        # The watch's answer takes half a second to send; the host's comes its delay after that.
        self.assertGreaterEqual(self.accepted - self.answered, 1.4)
        self.assertEqual(port.sent.count('press select'), 3)
        self.assertEqual(port.sent[-1], 'ble bonds')
        self.assertIn('ble on', port.sent)
        self.assertTrue(port.on)
        self.assertIn('the radio is still on', out)
        self.assertIn('the radio is off', out)

    def test_a_watch_whose_switch_is_back_before_the_pairing_ends_fails(self):
        code, port, out = self.switched(0.0)
        self.assertEqual(code, 1, out)
        self.assertIn('did not stay on: FAILED', out)
        self.assertNotIn('bonded and trusted', out)
        self.assertTrue(port.on)

    def test_a_watch_whose_switch_never_comes_back_fails(self):
        code, port, out = self.switched(60.0)
        self.assertEqual(code, 1, out)
        self.assertIn('did not go off: FAILED', out)
        self.assertNotIn('the radio is off', out)

    def test_a_watch_that_says_nothing_has_not_switched_off_and_is_switched_back_on(self):
        pressed, on, off = '[button] injected short press Select', '[ble] connected, timing cable', '[ble] off (chip asleep)'
        for replies, verdict in (([pressed, on, pressed, off], True), ([pressed, on, pressed, ''], False),
                                 ([pressed, on, '', off], False), (['', on, pressed, off], False),
                                 ([pressed, '', pressed, off], False)):
            sent = []

            async def command(text, _seconds):
                sent.append(text)
                return replies[len(sent) - 1] if len(sent) <= len(replies) else ''
            with unittest.mock.patch.object(wrist_ble, 'SETTLED_S', 0.0):
                self.assertIs(asyncio.run(wrist_ble.switch_check(command, lambda _text: None)), verdict)
            self.assertEqual(sent[-1], 'ble on')
        sent = []

        async def broken(text, _seconds):
            sent.append(text)
            if len(sent) == 2:
                raise OSError('the port went')
            return ''
        with self.assertRaises(OSError):
            asyncio.run(wrist_ble.switch_check(broken, lambda _text: None))
        self.assertEqual(sent[-1], 'ble on')

    def test_pairing_is_opened_on_the_watch_before_the_host_pairs_and_closed_if_it_fails(self):
        for host, code, sent in (('yes', 0, ['ble pairing open']), ('no', 1, ['ble pairing open', 'ble pairing close'])):
            self.commands.write_text('')
            reader = session_spec().Commands(self.commands)
            try:
                got, _, _, out = self.pair(False, host, 'none', commands=str(self.commands), shown=42517)
            finally:
                reader.held.close()
            lines = self.commands.read_text().splitlines()
            self.assertEqual((got, [l for l in lines if not l.startswith('== ')]), (code, sent), out)
            self.assertLess(lines.index('ble pairing open'), next(i for i, l in enumerate(lines) if 'pairing with' in l))

    def test_pairing_is_open_before_the_watch_is_looked_for(self):
        reader = session_spec().Commands(self.commands)
        try:
            got = self.pair(False, 'yes', 'none', commands=str(self.commands), shown=42517,
                            named=lambda: 'ble pairing open' in self.commands.read_text().splitlines())
        finally:
            reader.held.close()
        self.assertEqual(got[0], 0, got[3])

    def test_pairing_opened_for_a_watch_never_found_is_closed(self):
        reader = session_spec().Commands(self.commands)
        try:
            got = self.pair(False, 'yes', 'none', commands=str(self.commands), named=lambda: False)
        finally:
            reader.held.close()
        lines = [l for l in self.commands.read_text().splitlines() if not l.startswith('== ')]
        self.assertEqual((got[0], lines), (wrist_ble.NOT_FOUND, ['ble pairing open', 'ble pairing close']))

    def test_the_switch_is_checked_only_on_a_fresh_pairing(self):
        code, _, _, out = self.pair(True, 'match', 'match', switch=True)
        self.assertEqual(code, 1, out)

    def test_answers_meant_to_be_given_are_not_passed_by_an_existing_bond(self):
        reader = session_spec().Commands(self.commands)
        try:
            code, _, calls, _ = self.pair(True, 'no', 'yes', commands=str(self.commands))
        finally:
            reader.held.close()
        self.assertEqual(code, 1)
        self.assertNotIn('call_pair', calls)
        self.assertRegex(self.commands.read_text(), r'(?m)^== host already paired, so no answer was given \(host: no, watch: yes\)')

    def test_matching_answers_find_an_existing_bond_enough(self):
        port = Port({'ble': ['[ble] advertising as UNA, timing cable']})
        code, _, calls, out = self.pair(True, 'match', 'match', port=port)
        self.assertEqual(code, 0)
        self.assertNotIn('call_pair', calls)
        self.assertIn('already paired', out)

    def test_a_command_file_no_session_reads_is_refused_before_the_scan(self):
        self.commands.write_text('')
        code, found, _, out = self.pair(False, 'yes', 'none', commands=str(self.commands))
        self.assertEqual((code, found), (1, []))
        self.assertIn('no wrist-session.py reads', out)
        self.assertEqual(self.commands.read_text(), '')

    def test_pairing_looks_for_the_watch_on_the_adapter_named(self):
        reader = session_spec().Commands(self.commands)
        try:
            code, found, calls, _ = self.pair(False, 'yes', 'none', commands=str(self.commands))
        finally:
            reader.held.close()
        self.assertEqual((code, found), (0, ['hci1']))
        self.assertIn('call_pair', calls)

    def test_a_session_reading_a_file_put_in_its_place_is_waited_for(self):
        import threading
        reader = session_spec().Commands(self.commands)
        saved = Path(self.dir.name) / 'saved'
        saved.write_text('')
        saved.replace(self.commands)
        threading.Timer(0.15, reader.new).start()
        try:
            code, found, _, _ = self.pair(False, 'yes', 'none', commands=str(self.commands))
        finally:
            reader.held.close()
        self.assertEqual((code, found), (0, ['hci1']))

    def test_a_session_that_ended_reads_no_more(self):
        reader = session_spec().Commands(self.commands)
        self.assertTrue(wrist_ble.read_by_a_session(self.commands))
        reader.held.close()
        self.assertFalse(wrist_ble.read_by_a_session(self.commands))
        self.assertFalse(wrist_ble.read_by_a_session(Path(self.dir.name) / 'none'))


class Revert(unittest.TestCase):
    """A watch that answers before the write's own response returns."""

    def outcome(self, answer):
        con = wrist_ble.Console(echo=lambda text: None)

        class Client:
            async def write_gatt_char(self, _uuid, data, response):
                if data.startswith(b'update revert'):
                    con.on_notify(None, (answer + '\n').encode())

        return asyncio.run(asyncio.wait_for(wrist_ble.revert(Client(), con), 2))

    def test_a_refusal_is_seen(self):
        self.assertFalse(self.outcome('[update] revert: the other slot is empty; nothing written'))

    def test_success_is_seen(self):
        self.assertTrue(self.outcome('[update] revert ok 1 bytes, crc 0x0, swap marked; reset to apply'))


class Transfer(unittest.TestCase):
    """A watch that answers the last chunk, or `boot`, before the write's own response returns."""

    def outcome(self, last_chunk_answer, boot_answer=None, chunk_max=wrist_ble.VALUE_LEN):
        import tempfile
        con = wrist_ble.Console(echo=lambda text: None)
        image = bytes(range(256)) * 4

        class Client:
            mtu_size = 247
            got = 0

            async def write_gatt_char(self, _uuid, data, response):
                if data.startswith(b'update '):
                    con.on_notify(None, b'[update] send 1024 bytes\n')
                elif data.startswith(b'boot'):
                    if boot_answer:
                        con.on_notify(None, (boot_answer + '\n').encode())
                else:
                    Client.got += len(data)
                    if Client.got == len(image) and last_chunk_answer:
                        con.on_notify(None, (last_chunk_answer + '\n').encode())

        real = con.wait_for

        async def quick(needles, timeout, since=None):
            return await real(needles, min(timeout, 0.3), since)

        con.wait_for = quick
        # A clock that starts at 1000 s and gives each whole chunk a second and a half.
        clock = unittest.mock.Mock(time=lambda: 1000 + 1.5 * (Client.got // chunk_max))
        with tempfile.NamedTemporaryFile() as f, unittest.mock.patch.object(wrist_ble, 'time', clock):
            f.write(image)
            f.flush()
            return asyncio.run(asyncio.wait_for(wrist_ble.transfer(Client(), con, f.name, 0, chunk_max), 5))

    def test_an_ok_before_the_last_write_returns_is_seen(self):
        self.assertTrue(self.outcome('[update] ok 1024 bytes, crc 0, swap marked; reset to apply'))

    def test_a_lost_ok_falls_back_to_a_fast_boot_answer(self):
        self.assertTrue(self.outcome(None, '[boot] state swap (just updated; not yet marked booted)'))
        self.assertFalse(self.outcome(None, '[boot] state boot'))

    def said_of(self, chunk_max):
        import contextlib
        import io
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            self.outcome('[update] ok 1024 bytes, crc 0, swap marked; reset to apply', chunk_max=chunk_max)
        return [(int(m[1]), int(m[2])) for m in re.finditer(r'^-- (\d+) % sent, about (\d+) s left$', said.getvalue(), re.M)]

    def test_a_send_says_each_tenth_once_with_the_time_left_and_not_the_last(self):
        # 1024 bytes are 51.2 chunks of 20: after the sixth, 45.2 are left, 67.8 s at the pace so far.
        self.assertEqual(self.said_of(20), [(10, 68), (20, 60), (30, 53), (40, 45), (50, 38), (60, 30), (70, 23), (80, 15), (90, 6)])

    def test_a_chunk_that_crosses_tenths_says_the_one_reached(self):
        self.assertEqual([tenth for tenth, _ in self.said_of(244)], [20, 40, 70, 90])


if __name__ == '__main__':
    unittest.main()
