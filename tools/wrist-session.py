#!/usr/bin/env python3
"""Hold the watch's USB console through a session: every line to <log> with the host's seconds,
the format `crates/wrist-ble-sim`'s replay reads, and each line appended to <commands> sent to the
watch (`== text` is written as a mark and not sent). Other tools drive the watch by appending to
<commands> while this holds the port (`wrist-ble.py --pair --command-file`).

    tools/wrist-session.py <log> <commands>
"""
import fcntl
import os
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import wrist_port  # noqa: E402


class Commands:
    """The command file's new whole lines, the file held locked so that writers can tell a session reads it."""

    def __init__(self, path):
        self.path = path
        self.held = None
        self.hold()
        self.stat = os.stat(path)
        with open(path, 'rb') as f:
            data = f.read(self.stat.st_size)
        self.kept = data[:data.rfind(b'\n') + 1]

    def hold(self):
        if self.held:
            self.held.close()
        self.held = open(self.path, 'a')
        # A writer asking whether a session reads holds a shared lock for a moment.
        for _ in range(50):
            try:
                fcntl.flock(self.held, fcntl.LOCK_EX | fcntl.LOCK_NB)
                self.stat = None
                return
            except BlockingIOError:
                time.sleep(0.01)
        self.held.close()
        raise SystemExit(f'wrist-session.py: another session reads {self.path}')

    def new(self):
        try:
            stat = os.stat(self.path)
        except FileNotFoundError:
            stat = None
        if stat is None or stat.st_ino != os.fstat(self.held.fileno()).st_ino:
            self.hold()
            stat = os.stat(self.path)
        if self.stat and (stat.st_size, stat.st_mtime_ns) == (self.stat.st_size, self.stat.st_mtime_ns):
            return []
        with open(self.path, 'rb') as f:
            data = f.read(stat.st_size)
        # A write can show its new time before its new size, so only a changed start means the file was written again.
        if not data.startswith(self.kept):
            self.kept = b''
        self.stat = stat
        whole = data[:data.rfind(b'\n') + 1]
        fresh, self.kept = whole[len(self.kept):], whole
        return [c.strip() for c in fresh.decode('utf-8', 'replace').splitlines()]


class Console:
    def __init__(self, log, open_console=wrist_port.open_console, find=wrist_port.find):
        self.log, self.open_console, self.find = log, open_console, find
        self.con = open_console()

    def read(self):
        try:
            return self.con.read(4096)
        except Exception as e:
            self.log(f'== console closed: {e}')
            self.con = None
            while self.con is None:
                time.sleep(1)
                try:
                    self.con = self.find() and self.open_console()
                except (Exception, SystemExit):
                    pass
            self.log('== console open')
            return b''

    def send(self, text):
        try:
            wrist_port.write_command(self.con, text)
        except Exception as e:
            self.log(f'== not sent ({e}): {text}')


def main(log_path, cmd_path):
    out = open(log_path, 'a')
    t0 = time.time()
    lock = threading.Lock()

    def log(line):
        with lock:
            out.write(f'{time.time() - t0:9.3f} {line}\n')
            out.flush()

    commands = Commands(cmd_path)
    console = Console(log)

    def reader():
        buf = b''
        while True:
            buf += console.read()
            while b'\n' in buf:
                line, buf = buf.split(b'\n', 1)
                log(line.decode('utf-8', 'replace').rstrip())

    threading.Thread(target=reader, daemon=True).start()
    log('== session start')
    while True:
        for c in commands.new():
            if c.startswith('== '):
                log(c)
            elif c:
                log(f'>> usb {c}')
                console.send(c)
        time.sleep(0.2)


if __name__ == '__main__':
    main(sys.argv[1], sys.argv[2])
