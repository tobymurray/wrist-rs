#!/usr/bin/env python3
"""Host tests for wrist-fit.py's checks of a FIT file and of the watch's version; no watch needed."""
import importlib.util
from pathlib import Path
import sys
import unittest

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
    def test_the_version_in_hundredths(self):
        self.assertEqual(wrist_fit.software_version('[usb] standalone-boot 0.6.0+local build 1 crc 2'), 60)
        self.assertEqual(wrist_fit.software_version('[usb] standalone-boot 1.2.3 build'), 123)
        self.assertIsNone(wrist_fit.software_version('[usb] ping'))


if __name__ == '__main__':
    unittest.main()
