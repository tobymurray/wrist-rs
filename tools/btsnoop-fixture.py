#!/usr/bin/env python3
"""Turn a btsnoop capture into a test fixture of HCI events that carries no keys and no addresses.

    tools/btsnoop-fixture.py capture.btsnoop > crates/bluenrg2/tests/captures/name.hex
"""

import argparse
import collections
import sys

import btsnoop

# Event code -> its parameter length, and the byte ranges of the parameters that hold an address.
KEEP = {
    0x05: (4, []),  # Disconnection Complete
    0x08: (4, []),  # Encryption Change
    0x30: (3, []),  # Encryption Key Refresh Complete
    0x59: (5, []),  # Encryption Change v2
}
# LE Meta subevent -> its parameter length, and the byte ranges after the subevent code that hold an address.
KEEP_LE = {
    0x01: (19, [(5, 11)]),  # Connection Complete: peer
    0x03: (10, []),  # Connection Update Complete
    0x04: (12, []),  # Read Remote Features Complete
    0x06: (11, []),  # Remote Connection Parameter Request
    0x07: (11, []),  # Data Length Change
    0x0A: (31, [(5, 23)]),  # Enhanced Connection Complete: peer, local RPA, peer RPA
    0x0C: (6, []),  # PHY Update Complete
    0x14: (4, []),  # Channel Selection Algorithm
    0x29: (34, [(5, 23)]),  # Enhanced Connection Complete v2
}


def events(data, index=None):
    """(µs, event bytes) for every HCI event of controller `index`, which a capture of more than one needs lest
    their handles merge."""
    try:
        found = [(i, ts, p) for i, opcode, ts, p in btsnoop.records(data) if opcode == btsnoop.MONITOR_EVENT]
    except btsnoop.NotACapture as e:
        sys.exit(str(e))
    indices = sorted({i for i, _, _ in found})
    held = ", ".join(f"hci{i}" for i in indices)
    if index is None and len(indices) > 1:
        sys.exit(f'events from controllers {held}: choose one with --index')
    if index is not None and index not in indices:
        sys.exit(f'no events from hci{index}; the capture holds {held}')
    return [(ts, p) for i, ts, p in found if index is None or i == index]


def torn(event):
    """Whether the event's bytes disagree with its parameter length, as in a record cut short."""
    return len(event) < 2 or event[1] != len(event) - 2


def scrub(event):
    """The event with its addresses zeroed, or None when it is not kept."""
    if torn(event):
        return None
    if event[0] == 0x3E:
        kept = KEEP_LE.get(event[2]) if len(event) > 2 else None
        offset = 3
    else:
        kept = KEEP.get(event[0])
        offset = 2
    if kept is None or kept[0] != event[1]:
        return None
    out = bytearray(event)
    for lo, hi in kept[1]:
        out[offset + lo:offset + hi] = bytes(hi - lo)
    return bytes(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('capture')
    parser.add_argument('--index', type=int, help='the controller, as btmon numbers it (hci1 is 1)')
    args = parser.parse_args()
    with open(args.capture, 'rb') as f:
        data = f.read()
    first = None
    ms = 0
    back = 0
    dropped = collections.Counter()
    for ts, event in events(data, args.index):
        kept = scrub(event)
        if kept is None:
            dropped['torn' if torn(event) else f'3e/{event[2]:02x}' if event[0] == 0x3E and len(event) > 2 else f'{event[0]:02x}'] += 1
            continue
        first = ts if first is None else first
        # The host's clock can step back mid-capture; a fixture's times never do.
        back += (ts - first) // 1000 < ms
        ms = max(ms, (ts - first) // 1000)
        print(f'{ms} {kept.hex()}')
    for code, n in sorted(dropped.items()):
        print(f'dropped {n} event(s) {code}', file=sys.stderr)
    if back:
        print(f'the clock stepped back before {back} event(s); each keeps the time of the one before', file=sys.stderr)


if __name__ == '__main__':
    main()
