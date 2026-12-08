#!/usr/bin/env python3
"""Host tests for wrist-session.py's command file and console; no watch needed."""
import fcntl
import importlib.util
import os
from pathlib import Path
import tempfile
import threading
from types import SimpleNamespace
import unittest
import unittest.mock

spec = importlib.util.spec_from_file_location('wrist_session', Path(__file__).with_name('wrist-session.py'))
session = importlib.util.module_from_spec(spec)
spec.loader.exec_module(session)


class CommandFile(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.path = Path(self.dir.name) / 'cmds'
        self.commands = session.Commands(self.path)

    def tearDown(self):
        self.commands.held.close()
        self.dir.cleanup()

    def append(self, text):
        with open(self.path, 'a') as f:
            f.write(text)

    def test_a_line_appended_while_reading_is_sent_once(self):
        self.append('== host to the watch: ble yes\n')
        real_open, test = open, self

        class LateAppend:
            def __init__(self, *a):
                self.f = real_open(*a)

            def __enter__(self):
                return self

            def __exit__(self, *a):
                self.f.close()

            def __getattr__(self, name):
                return getattr(self.f, name)

            def read(self, *n):
                test.append('ble yes\n')
                return self.f.read(*n)
        with unittest.mock.patch.object(session, 'open', LateAppend, create=True):
            sent = self.commands.new()
        sent += self.commands.new()
        self.assertEqual(sent, ['== host to the watch: ble yes', 'ble yes'])

    def test_a_line_split_across_two_writes_is_sent_whole(self):
        self.append('ble pro')
        self.assertEqual(self.commands.new(), [])
        self.append('file battery\nble o')
        self.assertEqual(self.commands.new(), ['ble profile battery'])
        self.append('n\n')
        self.assertEqual(self.commands.new(), ['ble on'])

    def test_a_deleted_file_is_made_again_and_read(self):
        self.append('ble on\n')
        self.assertEqual(self.commands.new(), ['ble on'])
        self.path.unlink()
        self.assertEqual(self.commands.new(), [])
        self.assertTrue(self.path.exists())
        self.append('ble off\n')
        self.assertEqual(self.commands.new(), ['ble off'])

    def test_a_file_put_in_its_place_is_read_from_its_start(self):
        self.commands.new()
        other = Path(self.dir.name) / 'other'
        other.write_text('ble yes\n')
        other.replace(self.path)
        self.assertEqual(self.commands.new(), ['ble yes'])

    def test_a_rewrite_to_another_line_of_the_same_size_is_sent(self):
        self.path.write_text('ble on\n')
        self.assertEqual(self.commands.new(), ['ble on'])
        self.path.write_text('ble no\n')
        stat = self.path.stat()
        os.utime(self.path, ns=(stat.st_atime_ns, stat.st_mtime_ns + 1_000_000))
        self.assertEqual(self.commands.new(), ['ble no'])
        self.assertEqual(self.commands.new(), [])

    def test_an_append_seen_with_its_new_time_before_its_new_size_is_not_sent_again(self):
        self.append('ble yes\n')
        self.assertEqual(self.commands.new(), ['ble yes'])
        seen = os.stat(self.path)
        torn = SimpleNamespace(st_ino=seen.st_ino, st_size=seen.st_size, st_mtime_ns=seen.st_mtime_ns + 1)
        with unittest.mock.patch('os.stat', return_value=torn):
            self.assertEqual(self.commands.new(), [])
        self.append('reset\n')
        self.assertEqual(self.commands.new(), ['reset'])

    def test_an_editor_s_save_sends_only_the_lines_it_added(self):
        self.append('ble on\nreset\n')
        self.assertEqual(self.commands.new(), ['ble on', 'reset'])
        saved = Path(self.dir.name) / 'saved'
        saved.write_text('ble on\nreset\nble yes\n')
        saved.replace(self.path)
        self.assertEqual(self.commands.new(), ['ble yes'])

    def test_a_file_put_in_its_place_with_the_same_size_and_time_is_read(self):
        self.append('ble on\n')
        self.commands.new()
        other = Path(self.dir.name) / 'other'
        other.write_text('ble no\n')
        stat = self.path.stat()
        os.utime(other, ns=(stat.st_atime_ns, stat.st_mtime_ns))
        other.replace(self.path)
        self.assertEqual(self.commands.new(), ['ble no'])

    def test_a_writer_asking_whether_a_session_reads_does_not_end_it(self):
        self.commands.held.close()
        asking = open(self.path, 'rb')
        fcntl.flock(asking, fcntl.LOCK_SH)
        threading.Timer(0.05, asking.close).start()
        self.commands = session.Commands(self.path)

    def test_a_rewrite_that_ends_as_the_old_file_did_is_read_from_its_start(self):
        mark = '== ' + 'm' * 70 + '\n'
        self.path.write_text('ble on\n' + mark)
        self.commands.new()
        self.path.write_text('ble no\n' + mark + 'ble yes\n')
        self.assertEqual(self.commands.new(), ['ble no', mark.strip(), 'ble yes'])

    def test_lines_there_before_the_session_are_not_sent(self):
        self.path.write_text('ble off\nble o')
        self.commands.held.close()
        self.commands = session.Commands(self.path)
        self.append('n\n')
        self.assertEqual(self.commands.new(), ['ble on'])

    def test_a_second_session_on_the_same_file_is_refused(self):
        with self.assertRaises(SystemExit) as refused:
            session.Commands(self.path)
        self.assertIn('another session reads', str(refused.exception))

    def test_a_file_left_from_an_earlier_session_and_rewritten_is_read_from_its_start(self):
        self.append('ble profile battery\nble profile cable\nble off\n')
        self.commands.held.close()
        self.commands = session.Commands(self.path)
        self.path.write_text('ble on\n')
        self.assertEqual(self.commands.new(), ['ble on'])

    def test_a_rewritten_file_is_read_from_its_start(self):
        for before, after in (('ble profile battery\n', 'ble off\n'), ('ble off\n', 'ble profile battery\n'),
                              ('ble off\n', 'ble on\nble profile cable\n')):
            self.path.write_text('')
            self.commands.held.close()
            self.commands = session.Commands(self.path)
            self.append(before)
            self.commands.new()
            self.path.write_text(after)
            self.assertEqual(self.commands.new(), after.splitlines(), (before, after))
        self.path.write_text('')
        self.assertEqual(self.commands.new(), [])
        self.append('ble on\n')
        self.assertEqual(self.commands.new(), ['ble on'])


class Gone:
    def read(self, n):
        raise OSError('device disconnected')


class Back:
    def read(self, n):
        return b'[usb] hello\n'


class Reopens(unittest.TestCase):
    def test_a_watch_that_resets_is_opened_again(self):
        opened, logged = [Gone(), Back()], []
        console = session.Console(logged.append, open_console=lambda: opened.pop(0), find=lambda: '/dev/x')
        self.assertEqual(console.read(), b'')
        self.assertEqual(console.read(), b'[usb] hello\n')
        self.assertEqual(logged, ['== console closed: device disconnected', '== console open'])

    def test_a_watch_gone_again_before_it_opens_is_waited_for(self):
        def gone_again():
            if opened:
                return opened.pop(0)
            raise SystemExit('no watch')
        opened, logged = [Gone()], []
        console = session.Console(logged.append, open_console=gone_again, find=lambda: '/dev/x')
        with unittest.mock.patch.object(session.time, 'sleep', side_effect=[None, None, StopIteration]):
            with self.assertRaises(StopIteration):
                console.read()
        self.assertEqual(logged, ['== console closed: device disconnected'])

    def test_a_command_while_the_watch_is_gone_is_logged_not_raised(self):
        logged = []
        console = session.Console(logged.append, open_console=lambda: None, find=lambda: None)
        console.send('ble on')
        self.assertTrue(logged[0].endswith(': ble on'), logged)


if __name__ == '__main__':
    unittest.main()
