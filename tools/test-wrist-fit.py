#!/usr/bin/env python3
"""Host tests for wrist-fit.py; no watch needed."""
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

spec = importlib.util.spec_from_file_location('wrist_fit', Path(__file__).with_name('wrist-fit.py'))
wrist_fit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wrist_fit)


def fit(body):
    """A FIT file around `body`, both CRCs right."""
    header = bytes([14, 0x20, 0x34, 0x08]) + len(body).to_bytes(4, 'little') + b'.FIT'
    header += wrist_fit.fit_crc(header).to_bytes(2, 'little')
    data = header + body
    return data + wrist_fit.fit_crc(data).to_bytes(2, 'little')


class Whole(unittest.TestCase):
    def test_a_whole_file_passes(self):
        self.assertIsNone(wrist_fit.fit_whole(fit(bytes(range(40)))))

    def test_the_crc_is_fits(self):
        self.assertEqual(wrist_fit.fit_crc(b'123456789'), 0xBB3D)

    def test_a_byte_changed_lost_or_added_fails(self):
        data = fit(bytes(range(40)))
        changed = data[:20] + bytes([data[20] ^ 1]) + data[21:]
        self.assertIn('CRC', wrist_fit.fit_whole(changed))
        self.assertIn('bytes', wrist_fit.fit_whole(data[:-1]))
        self.assertIn('bytes', wrist_fit.fit_whole(data + b'\0'))
        self.assertIn('header', wrist_fit.fit_whole(data[:12]))
        bad_header = data[:12] + bytes([data[12] ^ 1]) + data[13:]
        self.assertIn("header's CRC", wrist_fit.fit_whole(bad_header))


class Version(unittest.TestCase):
    def test_the_version_line_is_passed_on_whole(self):
        self.assertEqual(wrist_fit.version_line('[hb] 1\n[usb] standalone-boot 0.10.0+local build 1 crc 2\n'),
                         'standalone-boot 0.10.0+local build 1 crc 2')
        self.assertIsNone(wrist_fit.version_line('[usb] standalone-boot 0.6'))
        self.assertIsNone(wrist_fit.version_line('[usb] ping\n'))


class Dump(unittest.TestCase):
    def sent(self, chunks):
        """What wrist-fit reads of a dump the watch sends as `chunks`, one per read."""
        class Link:
            def read(self, seconds, done):
                return chunks.pop(0) if chunks else ''

        return wrist_fit.read_dump(Link())

    def test_a_dump_is_read_for_as_long_as_its_lines_come(self):
        lines = [f'[dump] 0 {q} {"00" * 16}\n' for q in range(3)] + ['[dump] end 3 crc 0x0 recording none pages 58\n']
        self.assertEqual(self.sent(list(lines)), ''.join(lines))

    def test_a_dump_that_stops_is_read_no_further(self):
        lines = ['[dump] 0 1 ' + '00' * 16 + '\n', '[hb] 1\n', '[dump] end 1 crc 0x0 recording none pages 58\n']
        self.assertEqual(self.sent(list(lines)), lines[0] + lines[1])


class Out(unittest.TestCase):
    def test_a_relative_folder_is_the_callers_not_the_repositorys(self):
        class Link:
            def hasten(self):
                pass

            def send(self, cmd):
                self.cmd = cmd

            def read(self, seconds, done):
                return {'version': '[usb] standalone-boot 0.6.0 build\n'}.get(
                    self.cmd, '[dump] end 0 crc 0x00000000 recording none pages 58\n')

            def close(self):
                pass

        ran = {}

        def run(argv, cwd, **_):
            ran['out'] = argv[-1]
            return subprocess.CompletedProcess(argv, 1, '', 'stopped here')

        with tempfile.TemporaryDirectory() as d, \
                mock.patch.object(wrist_fit.wrist_port, 'open_link', lambda args: Link()), \
                mock.patch.object(wrist_fit.subprocess, 'run', run), \
                mock.patch.object(sys, 'argv', ['wrist-fit.py', '--out', 'fits', '9']):
            here = os.getcwd()
            os.chdir(d)
            try:
                with self.assertRaises(SystemExit):
                    wrist_fit.main()
            finally:
                os.chdir(here)
            self.assertEqual(ran['out'], str(Path(d).resolve() / 'fits'))


class Marked(unittest.TestCase):
    def test_the_whole_name_is_marked_whatever_digits_were_given(self):
        sent = []

        class Link:
            def hasten(self):
                pass

            def send(self, cmd):
                sent.append(cmd)

            def read(self, seconds, done):
                return {'version': '[usb] standalone-boot 0.6.0 build\n',
                        'workout dump': '[dump] end 0 crc 0x00000000 recording none pages 58\n'}.get(
                    sent[-1], '[workout] 3fa9c01b marked saved: the log may drop it\n')

            def close(self):
                pass

        def run(argv, **_):
            path = Path(argv[-1]) / '2026-12-28-1030-squash-3fa9c01b.fit'
            path.write_bytes(fit(bytes(range(40))))
            return subprocess.CompletedProcess(argv, 0, f'{path}\n', '')

        with tempfile.TemporaryDirectory() as d, \
                mock.patch.object(wrist_fit.wrist_port, 'open_link', lambda args: Link()), \
                mock.patch.object(wrist_fit.subprocess, 'run', run), \
                mock.patch.object(sys, 'argv', ['wrist-fit.py', '--out', d, '3fa9']):
            wrist_fit.main()
        self.assertEqual(sent[-1], 'workout mark saved 3fa9c01b')


if __name__ == '__main__':
    unittest.main()
