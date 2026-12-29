#!/usr/bin/env python3
"""Save a workout from the watch as a FIT file, then mark it saved so the log may drop it.

    tools/wrist-fit.py [--port /dev/ttyACM0 | --ble [--name UNA]] [--out DIR] [--keep] ID

The watch sends its log as it is stored (`workout dump`), with a CRC; `cargo run -p wrist-fit`
renders the activity from it as the watch's software would, and the file's own CRC is checked
before the watch is told to mark it saved. --keep leaves it unmarked.
"""
import argparse
import re
import subprocess
import sys
import tempfile
from pathlib import Path

import wrist_port

ROOT = Path(__file__).resolve().parent.parent
# A dump, minutes long over Bluetooth, has stopped once a read this long brings none of its lines.
DUMP_IDLE_SECONDS = 15
DUMP_END = re.compile(r'\[dump\] end [^\n]*\n')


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


def version_line(text):
    """The watch's `standalone-boot ...` line, as `version` reports it."""
    m = re.search(r'standalone-boot [^\n]*\n', text)
    return m.group(0).strip() if m else None


def read_dump(link):
    """What the watch sends until the dump's end line, or until its lines stop coming."""
    dump = ''
    while True:
        more = link.read(DUMP_IDLE_SECONDS, lambda t: DUMP_END.search(dump + t))
        dump += more
        if DUMP_END.search(dump) or '[dump] ' not in more:
            return dump


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    wrist_port.add_link_arguments(ap)
    ap.add_argument('--out', default='.', help='the folder to save it in (default: here)')
    ap.add_argument('--keep', action='store_true', help='leave it unmarked on the watch')
    ap.add_argument('--dump-out', help='also save the complete raw workout log to this file')
    ap.add_argument('id', help='an activity the log still has: the first digits of its name in `workout list`, four or more')
    args = ap.parse_args()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    link = wrist_port.open_link(args)
    try:
        link.hasten()
        link.send('version')
        version = version_line(link.read(4.0, version_line))
        if version is None:
            sys.exit('the watch did not say its version')
        link.send('workout dump')
        dump = read_dump(link)
        if args.dump_out:
            Path(args.dump_out).write_text(dump)
        with tempfile.NamedTemporaryFile('w', suffix='.txt') as f:
            f.write(dump)
            f.flush()
            run = subprocess.run(['cargo', 'run', '-q', '--release', '-p', 'wrist-fit', '--',
                                  f.name, args.id, version, str(out)],
                                 cwd=ROOT, capture_output=True, text=True)
        if run.returncode != 0:
            sys.exit(run.stderr.strip() or 'wrist-fit failed')
        path = Path(run.stdout.strip())
        why = fit_whole(path.read_bytes())
        if why:
            sys.exit(f'{path}: {why}; left unmarked')
        print(f'saved {path}')
        if args.keep:
            return
        # The whole name: a workout begun since may share the digits given.
        link.send(f"workout mark saved {path.stem.rsplit('-', 1)[-1]}")
        reply = link.read(10.0, lambda t: re.search(r'\[workout\] ([0-9a-f]{8} marked|not marked)[^\n]*\n', t))
        line = next((l for l in reply.splitlines() if 'marked' in l), 'no reply')
        print(line)
        if 'marked saved' not in line:
            sys.exit(1)
    except wrist_port.LinkError as e:
        sys.exit(str(e))
    finally:
        link.close()


if __name__ == '__main__':
    main()
