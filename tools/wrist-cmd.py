#!/usr/bin/env python3
"""Send console commands, separated by ;, and print the watch's reply as it comes.

    wrist-cmd.py [--port /dev/ttyACM0] "<cmd>[;<cmd>...]" [seconds to listen]
    wrist-cmd.py --follow "ble"       ... and keep printing until Ctrl-C

Each line is printed when the watch sends it, so a pairing number on the console can be
answered while it is still asked (`wrist-cmd.py "ble yes"` from another terminal).
"""
import argparse
import codecs
import sys
import termios
import time

try:
    import serial
except ImportError:
    sys.exit("pyserial is needed: pip install pyserial")

import wrist_port

# What makes the watch's port go away, as it should.
RESTARTS = ('drive on', 'drive usr', 'drive off', 'reset')


def relay(read, write, until):
    """Copy what `read` gives to `write` as it comes, until `until()` says stop; UTF-8 split across
    reads is joined before it is shown."""
    text = codecs.getincrementaldecoder('utf-8')('replace')
    while not until():
        chunk = read()
        if chunk:
            write(text.decode(chunk))
    write(text.decode(b'', final=True))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--port')
    ap.add_argument('--follow', action='store_true', help='keep printing until Ctrl-C')
    ap.add_argument('commands')
    ap.add_argument('seconds', nargs='?', type=float, default=3)
    args = ap.parse_args()
    s = wrist_port.open_console(args.port)

    def write(text):
        sys.stdout.write(text)
        sys.stdout.flush()
    restarting = False
    try:
        for c in args.commands.split(';'):
            wrist_port.write_command(s, c)
            time.sleep(0.3)
        restarting = c.strip() in RESTARTS
        end = time.time() + args.seconds
        relay(lambda: s.read(4096), write, lambda: not args.follow and time.time() >= end)
    except KeyboardInterrupt:
        pass
    except (serial.SerialException, termios.error):
        if not restarting:
            sys.exit("the watch's port went away")
        write(f'-- the port went away, as `{c.strip()}` makes it\n')


if __name__ == '__main__':
    main()
