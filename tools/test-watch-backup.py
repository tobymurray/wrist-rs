#!/usr/bin/env python3
"""watch-backup.py against image files standing in for the drive. Run: python3 tools/test-watch-backup.py"""
import contextlib
import importlib.util
import io
import os
import random
import struct
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location('watch_backup', os.path.join(HERE, 'watch-backup.py'))
wb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wb)

SECTORS = 1100  # nine chunks of 64 KiB, the last short
PREAD, PWRITE = os.pread, os.pwrite


class Cut(Exception):
    pass


class Tool(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.addCleanup(self.unlock)
        for name, value in [('CHUNK', 65536), ('SECTORS', {'usr': SECTORS, 'upd': SECTORS // 2})]:
            p = mock.patch.object(wb, name, value)
            p.start()
            self.addCleanup(p.stop)
        self.drive = os.path.join(self.tmp.name, 'drive')
        self.dir = os.path.join(self.tmp.name, 'backup')
        self.stock = self.volume(SECTORS, 1)
        self.put(self.stock)
        self.found = dict(whole=True, bus='USB', internal=False, sector=512, size=SECTORS * 512,
                          vendor=0x0483, product=21156, name='UNA', serial='A1')
        self.kw = dict(probe=lambda d: dict(self.found), unmount=lambda d: None, raw=lambda d: d)

    def unlock(self):
        for folder, _, files in os.walk(self.tmp.name):
            for name in files:
                path = os.path.join(folder, name)
                if hasattr(os, 'chflags'):
                    os.chflags(path, 0)
                os.chmod(path, 0o600)

    def volume(self, sectors, seed):
        v = bytearray(random.Random(seed).randbytes(sectors * 512))
        v[:512] = bytes(512)
        v[450] = 7
        struct.pack_into('<II', v, 454, 63, sectors - 63)
        v[510:512] = b'\x55\xaa'
        v[63 * 512 + 3:63 * 512 + 11] = b'EXFAT   '
        v[63 * 512 + 510:63 * 512 + 512] = b'\x55\xaa'
        return bytes(v)

    def put(self, data):
        with open(self.drive, 'wb') as f:
            f.write(data)

    def get(self, path=None):
        with open(path or self.drive, 'rb') as f:
            return f.read()

    def quiet(self, call, *a, **k):
        with contextlib.redirect_stdout(io.StringIO()):
            return call(*a, **{**self.kw, **k})

    def backup(self, region='usr'):
        self.quiet(wb.backup, region, self.drive, self.dir)

    def verified(self):
        self.backup()
        self.quiet(wb.verify, self.dir, self.drive)

    def restore(self, word='RESTORE'):
        self.quiet(wb.restore, self.dir, self.drive, confirm=lambda _: word)

    def refused(self, why, call, *a, **k):
        with self.assertRaisesRegex(wb.Refused, why):
            call(*a, **k)

    def test_a_backup_is_the_drive_and_restores_it(self):
        self.verified()
        self.assertEqual(self.get(wb.image_path(self.dir, 'usr')), self.stock)
        self.assertEqual(self.get(), self.stock, 'a backup writes nothing')
        self.put(self.volume(SECTORS, 2))
        self.restore()
        self.assertEqual(self.get(), self.stock)

    def test_a_cleared_header_is_restored(self):
        self.verified()
        self.put(bytes(512) + self.stock[512:])
        self.restore()
        self.assertEqual(self.get(), self.stock)

    def test_every_wrong_drive_is_refused(self):
        self.verified()
        before = self.volume(SECTORS, 2)
        self.put(before)
        other = os.path.join(self.tmp.name, 'other')
        for key, value in [('whole', False), ('bus', 'SATA'), ('internal', True), ('sector', 4096),
                           ('size', SECTORS * 512 + 512), ('vendor', 0x1234), ('vendor', None)]:
            with self.subTest(key=key, value=value):
                good, self.found[key] = self.found[key], value
                self.refused('not the usr drive', self.quiet, wb.backup, 'usr', self.drive, other)
                self.refused('not the usr drive', self.quiet, wb.verify, self.dir, self.drive)
                self.refused('not the usr drive', self.restore)
                self.found[key] = good
        self.found['serial'] = 'B2'
        self.refused('another drive', self.quiet, wb.verify, self.dir, self.drive)
        self.refused('another drive', self.restore)
        self.assertEqual(self.get(), before)

    def test_a_backup_through_wrist_rs_restores_under_stock_only(self):
        stock = dict(self.found)
        self.found.update(vendor=0x1209, product=0xD1A1, serial='UID')
        self.verified()
        before = self.volume(SECTORS, 2)
        self.put(before)
        self.refused('read-only', self.restore)
        self.assertEqual(self.get(), before)
        self.found = stock
        self.restore()
        self.assertEqual(self.get(), self.stock)

    def test_linux_describes_a_usb_drive(self):
        usb = os.path.join(self.tmp.name, 'devices', 'usb1', '1-2')
        disk = os.path.join(usb, '1-2:1.0', 'host0', 'block', 'sdx')
        plain = os.path.join(self.tmp.name, 'devices', 'ata1', 'block', 'sda')
        names = os.path.join(self.tmp.name, 'class')
        os.mkdir(names)
        for folder, files in [
            (usb, {'idVendor': '0483', 'idProduct': '52a4', 'product': 'UNA', 'serial': 'A1'}),
            (disk, {'size': str(SECTORS), 'queue/logical_block_size': '512'}),
            (os.path.join(disk, 'sdx1'), {'size': '9', 'partition': '1'}),
            (plain, {'size': str(SECTORS), 'queue/logical_block_size': '512'}),
        ]:
            for name, value in files.items():
                path = os.path.join(folder, name)
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, 'w') as f:
                    f.write(value + '\n')
            if 'size' in files:
                os.symlink(folder, os.path.join(names, os.path.basename(folder)))
        found = wb.probe_linux('/dev/sdx', names)
        self.assertEqual(found, dict(self.found, product=0x52A4))
        wb.check_identity('usr', found)
        self.refused('not a whole disk', wb.check_identity, 'usr', wb.probe_linux('/dev/sdx1', names))
        self.refused('not USB', wb.check_identity, 'usr', wb.probe_linux('/dev/sda', names))
        self.refused('not a disk', wb.probe_linux, '/dev/sdz', names)

    def test_a_foreign_header_is_refused(self):
        self.verified()
        for name, at in [('mbr', 510), ('type', 450), ('exfat', 63 * 512 + 3)]:
            with self.subTest(name):
                v = bytearray(self.stock)
                v[at] ^= 0xFF
                self.put(v)
                self.refused('header', self.quiet, wb.backup, 'usr', self.drive, os.path.join(self.tmp.name, name))
                self.refused('neither', self.restore)
                self.assertEqual(self.get(), bytes(v))

    def test_short_reads_and_writes_are_continued(self):
        pread, pwrite = os.pread, os.pwrite
        with mock.patch.object(wb.os, 'pread', lambda fd, n, at: pread(fd, min(n, 5000), at)), \
                mock.patch.object(wb.os, 'pwrite', lambda fd, d, at: pwrite(fd, d[:7000], at)):
            self.verified()
            self.put(self.volume(SECTORS, 2))
            self.restore()
        self.assertEqual(self.get(), self.stock)

    def test_a_drive_that_ends_early_makes_no_backup(self):
        self.put(self.stock[:300_000])
        with self.assertRaisesRegex(OSError, 'ended'):
            self.backup()
        self.refused('no finished backup', wb.load, self.dir)

    def cut_after(self, writes):
        """Patches `pwrite` to fail for good after `writes` calls."""
        pwrite, left = os.pwrite, [writes]

        def cut(fd, data, at):
            if left[0] == 0:
                raise Cut
            left[0] -= 1
            return pwrite(fd, data, at)
        return mock.patch.object(wb.os, 'pwrite', cut)

    def test_a_backup_cut_anywhere_resumes(self):
        for n in range(9):
            with self.subTest(n):
                self.dir = os.path.join(self.tmp.name, f'cut{n}')
                with self.cut_after(n), self.assertRaises(Cut):
                    self.backup()
                self.refused('no finished backup', wb.load, self.dir)
                self.backup()
                self.assertEqual(self.get(wb.image_path(self.dir, 'usr')), self.stock)
                self.quiet(wb.verify, self.dir, self.drive)

    def test_a_resume_rereads_a_damaged_or_torn_tail(self):
        with self.cut_after(5), self.assertRaises(Cut):
            self.backup()
        with open(wb.image_path(self.dir, 'usr'), 'r+b') as f:
            f.seek(3 * 65536 + 9)
            f.write(b'xx')
        with open(os.path.join(self.dir, wb.JOURNAL), 'a') as f:
            f.write('abc')
        self.backup()
        self.assertEqual(self.get(wb.image_path(self.dir, 'usr')), self.stock)

    def test_a_journal_a_crash_left_empty_starts_the_backup_again(self):
        with self.cut_after(5), self.assertRaises(Cut):
            self.backup()
        open(os.path.join(self.dir, wb.JOURNAL), 'w').close()
        self.backup()
        self.assertEqual(self.get(wb.image_path(self.dir, 'usr')), self.stock)

    def test_a_resume_has_its_journal_on_disk_before_it_reads_on(self):
        with self.cut_after(5), self.assertRaises(Cut):
            self.backup()
        seen = []

        def read(fd, n, at):
            if at == 5 * 65536:
                seen.append(self.get(os.path.join(self.dir, wb.JOURNAL)).count(b'\n'))
            return PREAD(fd, n, at)
        with self.on_drive(pread=read):
            self.backup()
        self.assertEqual(seen, [6])

    def test_a_resume_on_another_watch_is_refused(self):
        with self.cut_after(3), self.assertRaises(Cut):
            self.backup()
        self.found['serial'] = 'B2'
        self.refused('another drive', self.backup)

    def test_a_drive_that_changed_since_a_resume_fails_its_second_read(self):
        with self.cut_after(5), self.assertRaises(Cut):
            self.backup()
        v = bytearray(self.stock)
        v[70_000] ^= 1
        self.put(v)
        self.backup()
        self.refused('differs', self.quiet, wb.verify, self.dir, self.drive)
        self.refused('never verified', self.restore)

    def test_a_restore_cut_anywhere_leaves_no_volume_and_finishes_when_run_again(self):
        self.verified()
        for n in range(1, 12):
            for formatted in (False, True):
                with self.subTest(n=n, formatted=formatted):
                    self.put(self.volume(SECTORS, 2))
                    with self.cut_after(n), self.assertRaises(Cut):
                        self.restore()
                    self.assertEqual(self.get()[:512], bytes(512))
                    if formatted:  # stock ran in between and made a volume of its own
                        self.put(self.volume(SECTORS, 3)[:65536] + self.get()[65536:])
                    self.restore()
                    self.assertEqual(self.get(), self.stock)

    def on_drive(self, pread=PREAD, pwrite=PWRITE):
        """Patches the reads and writes of the drive, and of no other file."""
        drive = os.stat(self.drive)

        def route(ours, real):
            return lambda fd, *a: (ours if os.path.samestat(os.fstat(fd), drive) else real)(fd, *a)
        stack = contextlib.ExitStack()
        stack.enter_context(mock.patch.object(wb.os, 'pread', route(pread, PREAD)))
        stack.enter_context(mock.patch.object(wb.os, 'pwrite', route(pwrite, PWRITE)))
        return stack

    def test_a_restore_cut_inside_any_write_finishes_when_run_again(self):
        self.verified()
        before = self.volume(SECTORS, 2)
        for n in range(12):
            for part in (slice(0, 512), slice(512, None)):
                with self.subTest(n=n, part=part):
                    self.put(before)
                    left = [n]

                    def torn(fd, data, at):
                        if left[0] == 0:
                            if len(data) > 512:
                                PWRITE(fd, data[part], at + (part.start or 0))
                            raise Cut
                        left[0] -= 1
                        return PWRITE(fd, data, at)
                    with self.on_drive(pwrite=torn), self.assertRaises(Cut):
                        self.restore()
                    after = self.get()
                    self.assertTrue(after == before or after[:512] == bytes(512), 'half old')
                    self.restore()
                    self.assertEqual(self.get(), self.stock)

    def test_a_write_the_drive_lost_is_reported(self):
        self.verified()
        self.put(self.volume(SECTORS, 2))
        pwrite = os.pwrite
        with mock.patch.object(wb.os, 'pwrite',
                               lambda fd, d, at: len(d) if at == 131072 else pwrite(fd, d, at)):
            self.refused('NOT RESTORED', self.restore)

    def test_a_restore_that_must_not_start_writes_nothing(self):
        self.backup()
        before = self.volume(SECTORS, 2)
        self.put(before)
        self.refused('never verified', self.restore)
        self.put(self.stock)
        self.quiet(wb.verify, self.dir, self.drive)
        self.unlock()
        self.put(before)
        self.refused('not confirmed', self.restore, 'yes')
        answers = [dict(self.found), dict(self.found, serial='B2')]
        self.refused('changed while waiting', self.quiet, wb.restore, self.dir, self.drive,
                     confirm=lambda _: 'RESTORE', probe=lambda d: answers.pop(0))
        with open(wb.image_path(self.dir, 'usr'), 'r+b') as f:
            f.seek(200_000)
            f.write(b'xx')
        self.refused('damaged', self.restore)
        self.assertEqual(self.get(), before)

    def test_upd_is_backed_up_and_never_restored(self):
        self.put(self.volume(SECTORS // 2, 4))
        self.found['size'] = SECTORS // 2 * 512
        self.backup('upd')
        self.quiet(wb.verify, self.dir, self.drive)
        before = self.volume(SECTORS // 2, 5)
        self.put(before)
        self.refused('recovers', self.restore)
        self.assertEqual(self.get(), before)

    def test_the_bootloader_drive_is_refused_a_usr_backup(self):
        self.verified()
        upd = self.volume(SECTORS // 2, 4)
        self.put(upd)
        self.found['size'] = SECTORS // 2 * 512
        self.refused('not the usr drive', self.restore)
        self.assertEqual(self.get(), upd)

    def test_a_verified_backup_is_locked_and_still_verifies_and_restores(self):
        self.verified()
        for path in (wb.image_path(self.dir, 'usr'), os.path.join(self.dir, wb.MANIFEST)):
            with self.assertRaises(PermissionError):
                open(path, 'r+b')
            if hasattr(os, 'chflags'):
                with self.assertRaises(PermissionError):
                    os.remove(path)
        self.quiet(wb.verify, self.dir, self.drive)
        self.put(self.volume(SECTORS, 2))
        self.restore()
        self.assertEqual(self.get(), self.stock)

    def test_a_damaged_manifest_or_journal_is_refused(self):
        self.backup()
        manifest = os.path.join(self.dir, wb.MANIFEST)
        whole = self.get(manifest)
        for damaged in (whole[:len(whole) // 2], b'[]', b'{"region": "usr"}', b'\xff',
                        whole.replace(b'"serial"', b'"cereal"')):
            with self.subTest(damaged[:20]):
                with open(manifest, 'wb') as f:
                    f.write(damaged)
                self.refused('manifest', self.quiet, wb.verify, self.dir, self.drive)
                self.refused('manifest', self.restore)
        self.dir = os.path.join(self.tmp.name, 'cut')
        with self.cut_after(3), self.assertRaises(Cut):
            self.backup()
        for damaged in (b'{"region"\n', b'\xff\n'):
            with open(os.path.join(self.dir, wb.JOURNAL), 'wb') as f:
                f.write(damaged)
            self.refused('damaged', self.backup)

    def test_a_finished_backup_is_not_overwritten(self):
        self.backup()
        self.refused('already holds', self.backup)


if __name__ == '__main__':
    unittest.main()
