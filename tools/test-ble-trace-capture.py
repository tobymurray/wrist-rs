#!/usr/bin/env python3
"""Host tests for ble-trace-capture.py, with a console that plays back lines; no watch needed."""
import importlib.util
import io
from pathlib import Path
import threading
import time
import unittest
import unittest.mock

spec = importlib.util.spec_from_file_location('capture', Path(__file__).with_name('ble-trace-capture.py'))
capture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(capture)


class Console:
    def __init__(self, data):
        self.data = data

    def read(self, _):
        data, self.data = self.data, b''
        if not data:
            threading.Event().wait()
        return data


class Mirror(unittest.TestCase):
    def capture(self, lines):
        out = io.StringIO()
        data = ''.join(f'{line}\r\n' for line in lines + ['== end']).encode()
        with unittest.mock.patch.object(capture.wrist_port, 'open_console', return_value=Console(data)):
            capture.Run(out)
        for _ in range(100):
            if '== end' in out.getvalue():
                break
            time.sleep(0.01)
        return [line.split(None, 1)[1] for line in out.getvalue().splitlines()]

    def test_a_dump_typed_during_the_capture_adds_only_what_the_mirror_never_carried(self):
        live = ['[trace] 5 c 0181FC00', '[trace] 6 e 040E040181FC00']
        dump = [
            '[trace] 4 G 07 checkpoint',
            '[trace] 4 r dump',
            '[trace] 5 c 0181FC00 dump',
            '[trace] 6 e 040E040181FC00 dump',
            '[ble] dump next 40 at 0.007',
        ]
        self.assertEqual(self.capture(live + dump), live + [dump[0], dump[1], dump[4], '== end'])


if __name__ == '__main__':
    unittest.main()
