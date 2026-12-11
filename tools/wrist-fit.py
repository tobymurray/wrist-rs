#!/usr/bin/env python3
"""Save a workout from the watch as a FIT file, then mark it archived so the log may drop it.

    tools/wrist-fit.py [--port /dev/ttyACM0 | --ble [--name UNA]] [--out DIR] [--keep] ID

The watch sends its log as it is stored (`workout dump`), with a CRC; `cargo run -p wrist-fit`
renders the activity from it as the watch's software would, and the file's own CRC is checked
before the watch is told to mark it archived. --keep leaves it unarchived.
"""
import argparse
import re
import subprocess
import sys
import tempfile
from pathlib import Path

import wrist_port

ROOT = Path(__file__).resolve().parent.parent
DUMP_SECONDS = 120


def fit_crc(data):
    """The CRC-16 FIT files carry."""
    table = [0x0000, 0xCC01, 0xD801, 0x1400, 0xF001, 0x3C00, 0x2800, 0xE401,
             0xA001, 0x6C00, 0x7800, 0xB401, 0x5000, 0x9C01, 0x8801, 0x4400]
    crc = 0
    for byte in data:
        for nibble in (byte & 0xF, byte >> 4):
            tmp = table[crc & 0xF]
            crc = (crc >> 4) & 0x0FFF
            crc ^= tmp ^ table[nibble]
    return crc


def fit_whole(data):
    """Why `data` is not a whole FIT file, or None: its header, length and CRCs."""
    if len(data) < 14 or data[8:12] != b'.FIT':
        return 'no FIT header'
    size = data[0]
    body = int.from_bytes(data[4:8], 'little')
    if len(data) != size + body + 2:
        return f'{len(data)} bytes, the header says {size + body + 2}'
    if size >= 14 and int.from_bytes(data[12:14], 'little') not in (0, fit_crc(data[:12])):
        return "the header's CRC does not match"
    if fit_crc(data) != 0:
        return "the file's CRC does not match"
    return None


def software_version(text):
    """The version the watch reports, in hundredths as FIT takes it: 0.6.0 is 60."""
    m = re.search(r'standalone-boot (\d+)\.(\d+)\.(\d+)', text)
    if not m:
        return None
    major, minor, patch = (int(g) for g in m.groups())
    return major * 100 + minor * 10 + patch


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    wrist_port.add_link_arguments(ap)
    ap.add_argument('--out', default='.', help='the folder to save it in (default: here)')
    ap.add_argument('--keep', action='store_true', help='leave it unarchived on the watch')
    ap.add_argument('id', type=int, help='the activity, as `workout list` numbers it')
    args = ap.parse_args()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    link = wrist_port.open_link(args)
    try:
        link.hasten()
        link.send('version')
        version = software_version(link.read(4.0, software_version))
        if version is None:
            sys.exit('the watch did not say its version')
        link.send('workout')
        if re.search(rf'recording {args.id} ', link.read(4.0, lambda t: '[workout]' in t)):
            sys.exit(f'activity {args.id} is being recorded: stop it first')
        link.send('workout dump')
        dump = link.read(DUMP_SECONDS, lambda t: re.search(r'\[dump\] end [^\n]*\n', t))
        with tempfile.NamedTemporaryFile('w', suffix='.txt') as f:
            f.write(dump)
            f.flush()
            run = subprocess.run(['cargo', 'run', '-q', '--release', '-p', 'wrist-fit', '--',
                                  f.name, str(args.id), str(version), str(out)],
                                 cwd=ROOT, capture_output=True, text=True)
        if run.returncode != 0:
            sys.exit(run.stderr.strip() or 'wrist-fit failed')
        path = Path(run.stdout.strip())
        why = fit_whole(path.read_bytes())
        if why:
            sys.exit(f'{path}: {why}; left unarchived')
        print(f'saved {path}')
        if args.keep:
            return
        link.send(f'workout mark {args.id}')
        reply = link.read(10.0, lambda t: re.search(r'\[workout\] (\d+ marked|not marked)[^\n]*\n', t))
        line = next((l for l in reply.splitlines() if 'marked' in l), 'no reply')
        print(line)
        if 'marked archived' not in line:
            sys.exit(1)
    except wrist_port.LinkError as e:
        sys.exit(str(e))
    finally:
        link.close()


if __name__ == '__main__':
    main()
