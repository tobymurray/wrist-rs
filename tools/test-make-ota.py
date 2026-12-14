#!/usr/bin/env python3
"""Host tests for make-ota.py.

With UNA_KERNEL_PUBLIC set to a una-kernel-public checkout and UNA_RELEASE to a folder holding
a release's UnaWatch-Kernel-A.B.C.bin and UnaWatch-Kernel_A.B.C.ota, it also repacks that
release and expects UNA's .ota byte for byte.
"""
import importlib.util
import os
from pathlib import Path
import struct
import unittest
import zlib

spec = importlib.util.spec_from_file_location('make_ota', Path(__file__).with_name('make-ota.py'))
make_ota = importlib.util.module_from_spec(spec)
spec.loader.exec_module(make_ota)

KEY = bytes(range(32))
IV = bytes(range(16, 32))


class Format(unittest.TestCase):
    def test_aes_is_sp800_38a_cbc_aes256(self):
        key = bytes.fromhex('603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4')
        plain = bytes.fromhex('6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51')
        cipher = bytes.fromhex('f58c4c04d6e5f1ba779eabfb5f7bfbd69cfc4e967edb808d679f777bc6702c7d')
        self.assertEqual(make_ota.aes(plain, key, bytes(range(16))), cipher)
        self.assertEqual(make_ota.aes(cipher, key, bytes(range(16)), decrypt=True), plain)

    def test_padding_avoids_16_past_a_multiple_of_512(self):
        self.assertEqual(len(make_ota.pad(bytes(17))), 32)
        self.assertEqual(len(make_ota.pad(bytes(528))), 544)
        self.assertEqual(len(make_ota.pad(bytes(520))), 544)
        self.assertEqual(len(make_ota.pad(bytes(512))), 512)

    def test_header(self):
        ota = make_ota.pack(b'\x01' * 100, KEY, IV, (0, 6, 2))
        fmt, _, length, crc, user, header_crc = make_ota.HEADER.unpack_from(ota)
        self.assertEqual((fmt, length), (1, len(ota) - 64))
        self.assertEqual(crc, zlib.crc32(make_ota.pad(b'\x01' * 100)))
        self.assertEqual(user[:8], bytes([1, 1, 0, 0, 2, 6, 0, 0]))
        self.assertEqual(user[8:], bytes(36), 'no suffix, and libc 0 so the bootloader skips its check')
        self.assertEqual(header_crc, zlib.crc32(ota[:60]))

    def test_unpack_returns_the_padded_image(self):
        image = os.urandom(1000)
        self.assertEqual(make_ota.unpack(make_ota.pack(image, KEY, IV, (1, 2, 3)), KEY, IV), make_ota.pad(image))

    def test_unpack_refuses_what_the_bootloader_refuses(self):
        ota = make_ota.pack(bytes(64), KEY, IV, (1, 0, 0))
        for offset in (4, 17, 64, len(ota) - 1):
            bad = bytearray(ota)
            bad[offset] ^= 1
            with self.assertRaises(ValueError, msg=offset):
                make_ota.unpack(bytes(bad), KEY, IV)
        with self.assertRaises(ValueError):
            make_ota.unpack(ota, bytes(32), IV)

    def test_keys_reads_unas_pem_layout(self):
        import base64
        pem = (f'-----BEGIN KEY-----\n{base64.b64encode(KEY).decode()}\n-----END KEY-----\n'
               f'-----BEGIN IV KEY-----\n{base64.b64encode(IV).decode()}\n-----END IV KEY-----\n')
        self.assertEqual(make_ota.keys(pem), (KEY, IV))


class Vectors(unittest.TestCase):
    def table(self, sp, reset):
        return struct.pack('<II', sp, reset) + bytes(8)

    def test_the_loader_leads(self):
        make_ota.check_vectors(self.table(0x2026FFE0, 0x08060201))

    def test_an_application_alone_is_refused(self):
        with self.assertRaises(SystemExit):
            make_ota.check_vectors(self.table(0x2026FFE0, 0x08068201))

    def test_a_stack_outside_sram_is_refused(self):
        with self.assertRaises(SystemExit):
            make_ota.check_vectors(self.table(0x30000000, 0x08060201))


@unittest.skipUnless(os.environ.get('UNA_KERNEL_PUBLIC') and os.environ.get('UNA_RELEASE'),
                     'UNA_KERNEL_PUBLIC and UNA_RELEASE not set')
class UnaRelease(unittest.TestCase):
    def test_repacking_unas_kernel_gives_unas_ota(self):
        pem = Path(os.environ['UNA_KERNEL_PUBLIC'], 'una-bootloader/Software/Keys/SecurityKeys.pem')
        key, iv = make_ota.keys(pem.read_text())
        release = Path(os.environ['UNA_RELEASE'])
        [ota_path] = release.glob('UnaWatch-Kernel_*.ota')
        version = tuple(int(n) for n in ota_path.stem.split('_')[1].split('.'))
        image = release.joinpath(f'UnaWatch-Kernel-{ota_path.stem.split("_")[1]}.bin').read_bytes()
        ota = ota_path.read_bytes()
        libc = tuple(reversed(ota[0x30:0x33]))
        self.assertEqual(make_ota.pack(image, key, iv, version, libc), ota)
        self.assertEqual(make_ota.unpack(ota, key, iv), make_ota.pad(image))


if __name__ == '__main__':
    unittest.main()
