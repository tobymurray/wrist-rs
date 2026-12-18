#!/usr/bin/env python3
"""Tests for btsnoop-fixture.py: python3 tools/test-btsnoop-fixture.py"""
import importlib.util
import struct
import subprocess
import sys
import tempfile
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('btsnoop_fixture', Path(__file__).parent / 'btsnoop-fixture.py')
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)

CONNECTION = bytes.fromhex('3e130100010e0001aabbccddeeff18000000f40100')


class Scrub(unittest.TestCase):
    def test_an_event_cut_short_is_not_kept(self):
        for cut in [CONNECTION[:-1], CONNECTION[:12], CONNECTION[:6]]:
            self.assertIsNone(fixture.scrub(cut), cut.hex())

    def test_an_event_longer_than_its_kind_is_not_kept(self):
        self.assertIsNone(fixture.scrub(bytes.fromhex('050a00010e16aabbccddeeff')))

    def test_every_kind_kept_passes_at_its_length(self):
        kinds = ['0504', '0804', '3003', '5905', '3e1301', '3e0a03', '3e0c04', '3e0b06', '3e0b07', '3e1f0a', '3e060c', '3e0414', '3e2229']
        for kind in kinds:
            event = bytes.fromhex(kind)
            event += bytes(event[1] + 2 - len(event))
            self.assertEqual(fixture.scrub(event), event, event.hex())

    def test_an_le_event_without_a_subevent_is_not_kept(self):
        self.assertIsNone(fixture.scrub(bytes.fromhex('3e00')))


DISCONNECTION = bytes.fromhex('050400010e16')


def made(data, *args):
    with tempfile.NamedTemporaryFile(suffix='.btsnoop') as f:
        f.write(data)
        f.flush()
        return subprocess.run([sys.executable, Path(__file__).parent / 'btsnoop-fixture.py', f.name, *args],
                              capture_output=True, text=True)


def btmon(*events):
    """A btmon capture of (controller index, µs, event) records."""
    return b'btsnoop\0' + struct.pack('>II', 1, 2001) + b''.join(
        struct.pack('>IIIIq', len(e), len(e), index << 16 | 3, 0, ts) + e for index, ts, e in events)


class Capture(unittest.TestCase):
    def test_a_record_cut_short_is_dropped_and_counted(self):
        records = [bytes([4]) + CONNECTION, bytes([4])]
        data = b'btsnoop\0' + struct.pack('>II', 1, 1002) + b''.join(
            struct.pack('>IIIIq', len(r), len(r), 1, 0, 0) + r for r in records)
        run = made(data)
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(run.stdout, '0 3e130100010e000100000000000018000000f40100\n')
        self.assertIn('dropped 1 event(s) torn', run.stderr)

    def test_a_capture_of_two_controllers_is_refused_without_an_index(self):
        data = btmon((0, 0, CONNECTION), (1, 1000, DISCONNECTION))
        refused = made(data)
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual(refused.stdout, '')
        self.assertIn('hci0, hci1', refused.stderr)
        self.assertEqual(made(data, '--index', '1').stdout, '0 050400010e16\n')

    def test_an_index_the_capture_does_not_hold_is_refused(self):
        refused = made(btmon((0, 0, CONNECTION)), '--index', '1')
        self.assertNotEqual(refused.returncode, 0)
        self.assertEqual(refused.stdout, '')
        self.assertIn('hci0', refused.stderr)

    def test_a_clock_stepped_back_keeps_the_times_in_order(self):
        data = btmon((0, 5_000_000, CONNECTION), (0, 3_000_000, DISCONNECTION), (0, 6_000_000, DISCONNECTION))
        run = made(data)
        self.assertEqual([line.split()[0] for line in run.stdout.splitlines()], ['0', '0', '1000'])
        self.assertIn('stepped back before 1 event(s)', run.stderr)


if __name__ == '__main__':
    unittest.main()
