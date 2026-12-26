#!/usr/bin/env python3
"""Back up, verify and restore what UNA's firmware keeps on the watch, through its USB drives.

  sudo watch-backup.py backup  usr /dev/sdX DIR   copy the drive to DIR; run again to resume
  sudo watch-backup.py verify  DIR /dev/sdX       read the drive a second time against the copy
       watch-backup.py verify  DIR                check the copy against its own digests
  sudo watch-backup.py restore DIR /dev/sdX       overwrite the drive with the copy, then read it all again

On macOS the drive is /dev/diskN. `usr` is the "UNA WATCH" drive and `upd` the bootloader's
"UNA BOOT". `upd` is never written: it holds the image the watch recovers from. A verified backup
is made read-only. If a restore is cut, run it again to finish it.

The images hold your workouts and settings.
"""
import argparse
import errno
import fcntl
import hashlib
import json
import os
import plistlib
import stat
import struct
import subprocess
import sys
import time

SECTOR = 512
CHUNK = 4 * 1024 * 1024
STOCK_VENDOR, WRIST_RS_VENDOR = 0x0483, 0x1209
BLKFLSBUF = 0x1261
SECTORS = {'usr': 6_862_080, 'upd': 204_800}
MANIFEST, JOURNAL = 'manifest.json', 'chunks.partial'


class Refused(Exception):
    pass


def _find_usb(node, bsd, usb=None):
    """The USB device above the disk named `bsd` in ioreg's tree."""
    # Drivers below the device repeat its descriptor's keys, but not its serial.
    if node.get('IOObjectClass') == 'IOUSBHostDevice':
        usb = node
    if node.get('BSD Name') == bsd:
        return usb
    for child in node.get('IORegistryEntryChildren', []):
        found = _find_usb(child, bsd, usb)
        if found is not None:
            return found
    return None


def probe_macos(device):
    bsd = os.path.basename(device)
    out = subprocess.run(['diskutil', 'info', '-plist', bsd], capture_output=True)
    if out.returncode:
        raise Refused(f'{device}: diskutil does not know it')
    info = plistlib.loads(out.stdout)
    tree = subprocess.run(['ioreg', '-r', '-c', 'IOUSBHostDevice', '-l', '-a'], capture_output=True, check=True)
    roots = plistlib.loads(tree.stdout) if tree.stdout.strip() else []
    usb = next((u for u in (_find_usb(r, bsd) for r in roots) if u), {})
    return {
        'whole': bool(info.get('WholeDisk')),
        'bus': info.get('BusProtocol'),
        'internal': bool(info.get('Internal')),
        'sector': info.get('DeviceBlockSize'),
        'size': info.get('TotalSize', info.get('Size')),
        'vendor': usb.get('idVendor'),
        'product': usb.get('idProduct'),
        'name': usb.get('USB Product Name'),
        'serial': usb.get('USB Serial Number'),
    }


def probe_linux(device, sys_block='/sys/class/block'):
    node = os.path.realpath(os.path.join(sys_block, os.path.basename(os.path.realpath(device))))

    def attribute(folder, name):
        try:
            with open(os.path.join(folder, name)) as f:
                return f.read().strip()
        except OSError:
            return None

    if attribute(node, 'size') is None:
        raise Refused(f'{device}: not a disk')
    usb = node
    while usb != '/' and attribute(usb, 'idVendor') is None:
        usb = os.path.dirname(usb)
    found = usb != '/'

    def number(name):
        return int(attribute(usb, name), 16) if found else None

    return {
        'whole': attribute(node, 'partition') is None,
        'bus': 'USB' if found else None,
        'internal': False,
        'sector': int(attribute(node, 'queue/logical_block_size') or 0),
        'size': int(attribute(node, 'size')) * 512,
        'vendor': number('idVendor'),
        'product': number('idProduct'),
        'name': attribute(usb, 'product'),
        'serial': attribute(usb, 'serial'),
    }


def probe(device):
    return probe_macos(device) if sys.platform == 'darwin' else probe_linux(device)


def unmount(device):
    """Unmounts every volume of `device` and leaves it attached."""
    if sys.platform != 'darwin':
        out = subprocess.run(['lsblk', '-nrpo', 'NAME,MOUNTPOINT', device], capture_output=True, text=True, check=True)
        for name in [line.split()[0] for line in out.stdout.splitlines() if len(line.split()) > 1]:
            subprocess.run(['umount', name], check=True)
        return
    out = subprocess.run(['diskutil', 'unmountDisk', device], capture_output=True, text=True)
    if out.returncode:
        raise Refused(f'{device} would not unmount: {(out.stderr or out.stdout).strip()}')


def raw(device):
    # diskutil takes `disk4` for /dev/disk4 even where a file has that name.
    return '/dev/r' + os.path.basename(device) if sys.platform == 'darwin' else device


def open_drive(path, flags):
    """On Linux, refuses a mounted drive and drops what the host has cached of it."""
    linux_drive = sys.platform == 'linux' and stat.S_ISBLK(os.stat(path).st_mode)
    fd = os.open(path, flags | (os.O_EXCL if linux_drive else 0))
    forget(fd)
    return fd


def forget(fd):
    if sys.platform == 'linux' and stat.S_ISBLK(os.fstat(fd).st_mode):
        os.fsync(fd)
        fcntl.ioctl(fd, BLKFLSBUF, 0)


def check_identity(region, found):
    size = SECTORS[region] * SECTOR
    for wrong, why in [
        (not found['whole'], 'not a whole disk'),
        (found['internal'], 'an internal disk'),
        (found['bus'] != 'USB', f"on {found['bus']}, not USB"),
        (found['vendor'] not in (STOCK_VENDOR, WRIST_RS_VENDOR), f"USB vendor {found['vendor']}, not the watch's"),
        (found['sector'] != SECTOR, f"{found['sector']}-byte sectors"),
        (found['size'] != size, f"{found['size']} bytes, not {region}'s {size}"),
    ]:
        if wrong:
            raise Refused(f'not the {region} drive: {why}')


def pread_all(fd, length, at):
    """Exactly `length` bytes at `at`; a short read is continued, an end of file raises OSError."""
    parts, got = [], 0
    while got < length:
        part = os.pread(fd, length - got, at + got)
        if not part:
            raise OSError(f'the medium ended at byte {at + got}')
        parts.append(part)
        got += len(part)
    return b''.join(parts)


def pwrite_all(fd, data, at):
    done = 0
    while done < len(data):
        n = os.pwrite(fd, data[done:], at + done)
        if n <= 0:
            raise OSError(f'nothing written at byte {at + done}')
        done += n


def flush(fd):
    os.fsync(fd)
    if hasattr(fcntl, 'F_FULLFSYNC'):
        fcntl.fcntl(fd, fcntl.F_FULLFSYNC)


def holds_exfat(fd, sectors):
    """Whether the first partition of an MBR is exFAT."""
    mbr = pread_all(fd, SECTOR, 0)
    if mbr[510:] != b'\x55\xaa' or mbr[446 + 4] != 0x07:
        return False
    first, count = struct.unpack_from('<II', mbr, 446 + 8)
    if first == 0 or count == 0 or first + count > sectors:
        return False
    boot = pread_all(fd, SECTOR, first * SECTOR)
    return boot[3:11] == b'EXFAT   ' and boot[510:] == b'\x55\xaa'


def chunks(size):
    for i, at in enumerate(range(0, size, CHUNK)):
        yield i, at, min(CHUNK, size - at)


def digest(data):
    return hashlib.sha256(data).hexdigest()


class Progress:
    def __init__(self, what, total):
        self.what, self.total, self.done = what, total, 0
        self.started = self.last = time.monotonic()

    def add(self, n):
        self.done += n
        now = time.monotonic()
        if now - self.last >= 5 or self.done == self.total:
            self.last = now
            rate = self.done / max(now - self.started, 1e-6)
            left = (self.total - self.done) / rate / 60
            print(f'  {self.what} {100 * self.done / self.total:5.1f} %  {rate / 1e6:.2f} MB/s  '
                  f'{left:.0f} min left', flush=True)


def hand_over(path):
    """Gives a file made under sudo to the user who ran it."""
    if os.geteuid() == 0 and 'SUDO_UID' in os.environ:
        os.chown(path, int(os.environ['SUDO_UID']), int(os.environ['SUDO_GID']))


def write_json(path, value):
    new = path + '.new'
    with open(new, 'w') as f:
        json.dump(value, f, indent=1)
        f.flush()
        flush(f.fileno())
    hand_over(new)
    os.replace(new, path)
    folder = os.open(os.path.dirname(os.path.abspath(path)), os.O_RDONLY)
    try:
        os.fsync(folder)
    finally:
        os.close(folder)


def lock(path):
    """Makes `path` read-only and, on macOS, immutable even to its owner."""
    os.chmod(path, 0o444)
    if hasattr(os, 'chflags'):
        os.chflags(path, os.stat(path).st_flags | stat.UF_IMMUTABLE)


def load(folder):
    try:
        with open(os.path.join(folder, MANIFEST)) as f:
            m = json.load(f)
        size = SECTORS[m['region']] * SECTOR
        good = (m['size'] == size and m['chunk'] == CHUNK and len(m['chunks']) == len(list(chunks(size)))
                and all(key in m for key in ('taken', 'second_read'))
                and all(key in m['drive'] for key in ('vendor', 'product', 'serial')))
    except FileNotFoundError:
        raise Refused(f'{folder} holds no finished backup')
    except (ValueError, LookupError, TypeError):
        good = False
    if not good:
        raise Refused(f'{folder}: its manifest is not one of this tool\'s')
    return m


def image_path(folder, region):
    return os.path.join(folder, region + '.img')


def journal(path, identity):
    """The chunk digests a cut backup finished, or none if a crash left no whole line; a torn last
    line is dropped."""
    if not os.path.exists(path):
        return []
    try:
        with open(path) as f:
            lines = f.read().split('\n')[:-1]
        if not lines:
            return []
        was = json.loads(lines[0])
    except ValueError:
        raise Refused(f'{path} is damaged; use another folder')
    if was != identity:
        raise Refused(f'{path} is of another drive or region; use another folder')
    return lines[1:]


def backup(region, device, folder, probe=probe, unmount=unmount, raw=raw):
    if os.path.exists(os.path.join(folder, MANIFEST)):
        raise Refused(f'{folder} already holds a backup; verify it, or use another folder')
    found = probe(device)
    check_identity(region, found)
    if region == 'usr' and not found['serial']:
        raise Refused('the drive shows no USB serial, so a restore could not tell whose it is')
    unmount(device)
    size, image, partial = found['size'], image_path(folder, region), os.path.join(folder, JOURNAL)
    identity = {'region': region, 'drive': found}
    done = journal(partial, identity)
    if not done and os.path.exists(image) and not os.path.exists(partial):
        raise Refused(f'{image} exists without its journal; use another folder')
    src = open_drive(raw(device), os.O_RDONLY)
    try:
        if not holds_exfat(src, SECTORS[region]):
            raise Refused("the drive's header is not the layout UNA's firmware makes")
        # Only now that no volume of the drive is mounted, or the folder could be made on it.
        if not os.path.isdir(folder):
            os.makedirs(folder)
            hand_over(folder)
        if not os.path.exists(partial):
            with open(partial, 'w') as f:
                f.write(json.dumps(identity) + '\n')
            hand_over(partial)
        dst = os.open(image, os.O_RDWR | os.O_CREAT, 0o600)
        hand_over(image)
        try:
            if hasattr(fcntl, 'F_NOCACHE'):  # so that `check_copy` reads what the disk holds
                fcntl.fcntl(dst, fcntl.F_NOCACHE, 1)
            keep = 0
            for (i, at, n), want in zip(chunks(size), done):
                if at + n > os.fstat(dst).st_size or digest(pread_all(dst, n, at)) != want:
                    break
                keep = i + 1
            if done:
                print(f'  resuming: {keep} chunks kept')
            done = done[:keep]
            with open(partial, 'w') as log:
                log.write('\n'.join([json.dumps(identity)] + done) + '\n')
                log.flush()
                progress = Progress('read', size - keep * CHUNK if keep * CHUNK < size else 0)
                for i, at, n in chunks(size):
                    if i < keep:
                        continue
                    data = pread_all(src, n, at)
                    pwrite_all(dst, data, at)
                    os.fsync(dst)
                    done.append(digest(data))
                    log.write(done[-1] + '\n')
                    log.flush()
                    progress.add(n)
            os.ftruncate(dst, size)
            flush(dst)
        finally:
            os.close(dst)
    finally:
        os.close(src)
    write_json(os.path.join(folder, MANIFEST), {
        'region': region, 'drive': found, 'size': size, 'chunk': CHUNK,
        'taken': time.strftime('%Y-%m-%dT%H:%M:%S%z'), 'second_read': None, 'chunks': done,
    })
    os.remove(partial)
    print(f'copied to {image}. Now verify it against the drive, before you unplug the watch.')


def compare(fd, m, what):
    """The chunks of `fd` that differ from the manifest."""
    progress, bad = Progress(what, m['size']), []
    for (i, at, n), want in zip(chunks(m['size']), m['chunks']):
        if digest(pread_all(fd, n, at)) != want:
            bad.append(i)
        progress.add(n)
    return bad


def check_copy(folder, m):
    image = image_path(folder, m['region'])
    if os.path.getsize(image) != m['size']:
        raise Refused(f'{image} is not {m["size"]} bytes')
    fd = os.open(image, os.O_RDONLY)
    try:
        if sys.platform == 'linux':  # read what the disk holds, not what the host cached
            os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
        bad = compare(fd, m, 'copy')
    finally:
        os.close(fd)
    if bad:
        raise Refused(f'{image} is damaged: chunks {bad[:10]} of {len(bad)}')


def copied(fd, m, i, at, n):
    """One chunk of the copy, refused if it changed since `check_copy`."""
    data = pread_all(fd, n, at)
    if digest(data) != m['chunks'][i]:
        raise Refused(f'NOT RESTORED: the copy no longer matches its digests at chunk {i}. Restore from a good copy.')
    return data


def stock_serial(drive):
    """The serial UNA's firmware shows for this watch, or None. Both firmwares make theirs from the
    chip's 96-bit ID: wrist-rs shows its bytes, UNA's the sum of two words and half of the third."""
    if drive['vendor'] != WRIST_RS_VENDOR:
        return drive['serial']
    try:
        a, b, c = struct.unpack('<III', bytes.fromhex(drive['serial']))
    except (TypeError, ValueError, struct.error):
        return None
    return f'{(a + c) & 0xFFFFFFFF:08X}{b >> 16:04X}'


def same_drive(m, found):
    """Refuses another watch's drive, whichever firmware shows it."""
    check_identity(m['region'], found)
    was = m['drive']
    if found['vendor'] == was['vendor']:
        now, then = found['serial'], was['serial']
    else:
        now, then = stock_serial(found), stock_serial(was)
    if now != then if now and then else m['region'] == 'usr':
        raise Refused(f"another drive: its USB serial is {found['serial']}, the backup's {was['serial']}")


def verify(folder, device=None, probe=probe, unmount=unmount, raw=raw):
    m = load(folder)
    check_copy(folder, m)
    print('the copy matches its digests')
    if device is None:
        return
    same_drive(m, probe(device))
    unmount(device)
    fd = open_drive(raw(device), os.O_RDONLY)
    try:
        bad = compare(fd, m, 'drive')
    finally:
        os.close(fd)
    if bad:
        hint = ''
        if m['region'] == 'usr' and not m['second_read']:
            hint = ". UNA's firmware writes to it when unplugged: if it was, back up again into another folder"
        raise Refused(f'the drive differs from the copy in {len(bad)} chunks, first {bad[:10]}{hint}')
    print('a second read of the drive matches the copy')
    if not m['second_read']:
        m['second_read'] = time.strftime('%Y-%m-%dT%H:%M:%S%z')
        write_json(os.path.join(folder, MANIFEST), m)
        lock(image_path(folder, m['region']))
        lock(os.path.join(folder, MANIFEST))
        print('the backup is locked')


def restore(folder, device, confirm=input, probe=probe, unmount=unmount, raw=raw):
    m = load(folder)
    if m['region'] != 'usr':
        raise Refused('only usr is restored: upd holds the image the watch recovers from')
    if not m['second_read']:
        raise Refused('this backup was never verified against the drive')
    check_copy(folder, m)
    found = probe(device)
    same_drive(m, found)
    if found['vendor'] != STOCK_VENDOR:
        raise Refused("wrist-rs's drive is read-only; install UNA's firmware first")
    unmount(device)
    src = os.open(image_path(folder, 'usr'), os.O_RDONLY)
    try:
        # One descriptor throughout: macOS mounts, and may write, once a written disk is closed.
        dst = open_drive(raw(device), os.O_RDWR)
        try:
            print(f"This overwrites every file on {device} ({found['name']}, serial {found['serial']})\n"
                  f"with the backup taken {m['taken']}.")
            if confirm('Type RESTORE to go on: ') != 'RESTORE':
                raise Refused('not confirmed; nothing written')
            if probe(device) != found:
                raise Refused('the drive changed while waiting; nothing written')
            stale = compare(dst, m, 'compare')
            if stale:
                plan = list(chunks(m['size']))
                first = copied(src, m, *plan[0])
                rest = [plan[i] for i in stale if i]
                # Blank from the first write to the last, so that nothing mounts a half-written volume.
                pwrite_all(dst, bytes(SECTOR), 0)
                sync_device(dst)
                pwrite_all(dst, bytes(len(first) - SECTOR), SECTOR)
                sync_device(dst)
                progress = Progress('write', len(first) + sum(n for _, _, n in rest))
                for i, at, n in rest:
                    pwrite_all(dst, copied(src, m, i, at, n), at)
                    progress.add(n)
                sync_device(dst)
                pwrite_all(dst, first[SECTOR:], SECTOR)
                sync_device(dst)
                pwrite_all(dst, first[:SECTOR], 0)
                sync_device(dst)
                progress.add(len(first))
                print(f'  {len(rest) + 1} chunks written')
            else:
                print('  the drive already matches')
            forget(dst)
            bad = compare(dst, m, 'reread')
            if bad:
                raise Refused(f'NOT RESTORED: {len(bad)} chunks read back wrong, first {bad[:10]}. Run it again.')
        finally:
            os.close(dst)
    finally:
        os.close(src)
    print("restored: every byte read back matches the backup. Eject the drive, then hold Select until the watch\n"
          "resets, before unplugging it: UNA's firmware may still write what it remembers of the old files.\n"
          'If its boot menu appears, choose Continue.')


def sync_device(fd):
    try:
        os.fsync(fd)
    except OSError as e:
        # macOS's raw disks have no cache of the host's to write out.
        if e.errno not in (errno.ENOTTY, errno.EINVAL, errno.ENOTSUP):
            raise


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='do', required=True)
    b = sub.add_parser('backup')
    b.add_argument('region', choices=sorted(SECTORS))
    b.add_argument('device')
    b.add_argument('folder')
    v = sub.add_parser('verify')
    v.add_argument('folder')
    v.add_argument('device', nargs='?')
    r = sub.add_parser('restore')
    r.add_argument('folder')
    r.add_argument('device')
    a = p.parse_args()
    try:
        if a.do == 'backup':
            backup(a.region, a.device, a.folder)
        elif a.do == 'verify':
            verify(a.folder, a.device)
        else:
            restore(a.folder, a.device)
    except (Refused, OSError, subprocess.CalledProcessError) as e:
        sys.exit(f'{a.do} stopped: {e}')


if __name__ == '__main__':
    main()
