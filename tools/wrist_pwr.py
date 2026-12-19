"""The fuel gauge's figures in the `[pwr]` line the watch prints with its heartbeat."""
import re

PWR = re.compile(r'^\[pwr\] .*?\bsoc (\d+\.\d)%(?:.*?\bavg (-?\d+) uA)?', re.M)


def read(text):
    """(the charge in percent, AvgCurrent in uA or None) from the first `[pwr]` line in `text` that
    gives a charge, or None."""
    m = PWR.search(text)
    return (float(m[1]), int(m[2]) if m[2] else None) if m else None


def charge(text):
    """The charge in percent from a `[pwr]` line, or None."""
    found = read(text)
    return found[0] if found else None
