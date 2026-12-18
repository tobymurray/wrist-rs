"""The records of a btsnoop capture: btmon's (`btmon -w`), or Android's H4 log as if from one controller."""
import struct

MONITOR = 2001
H4 = 1002
MONITOR_EVENT, MONITOR_ACL_TX, MONITOR_ACL_RX = 3, 4, 5
H4_ACL, H4_EVENT = 2, 4


class NotACapture(ValueError):
    pass


def records(data):
    """(controller index, btmon opcode, µs, packet) of each event and ACL record, a record cut short keeping the
    bytes it has; NotACapture for anything but a btmon or H4 btsnoop capture."""
    magic, _, link = struct.unpack('>8sII', data[:16].ljust(16, b'\0'))
    if magic != b'btsnoop\0' or link not in (MONITOR, H4):
        raise NotACapture(f'not a btmon or H4 btsnoop capture (link type {link})')
    at = 16
    while at + 24 <= len(data):
        _, length, flags, _, ts = struct.unpack('>IIIIq', data[at:at + 24])
        packet = data[at + 24:at + 24 + length]
        at += 24 + length
        if link == MONITOR:
            yield flags >> 16, flags & 0xFFFF, ts, packet
        elif packet[:1] == bytes([H4_EVENT]):
            yield 0, MONITOR_EVENT, ts, packet[1:]
        elif packet[:1] == bytes([H4_ACL]):
            yield 0, MONITOR_ACL_RX if flags & 1 else MONITOR_ACL_TX, ts, packet[1:]
