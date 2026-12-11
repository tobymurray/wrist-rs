#!/usr/bin/env python3
"""Writes fit-encoder's sport and sub-sport tables from Garmin's FIT profile.

    python3 tools/fit-profile.py [PROFILE_JS]

PROFILE_JS is a path or URL to src/profile.js of Garmin's FIT JavaScript SDK, by default its
main branch. Only the names, numbers and the sports each sub-sport is listed under are kept:
the SDK's licence does not let profile.js itself be redistributed.
"""
import re
import subprocess
import sys
import urllib.request
from pathlib import Path

DEFAULT = 'https://raw.githubusercontent.com/garmin/fit-javascript-sdk/main/src/profile.js'
ROOT = Path(__file__).resolve().parent.parent
OUTPUT = 'crates/fit-encoder/src/types/sport.rs'

# Note words naming a sport by another name than the sport table's.
ALIASES = {'run': 'running', 'climbing': 'rock_climbing'}
# Sub-sports whose note names its sports in words no rule here reads.
SPORTS_OF = {
    'ccr_diving': ['diving'],
    'ultra': ['running'],
    'hiit': ['hiit'],
    'obstacle': [],
    'indoor_grinding': [],
    'esport': [],
    'trucker_workout': [],
    'ultimate': [],
}

ENTRY = re.compile(r'(0x[0-9a-fA-F]+|\d+):\s*"([A-Za-z][A-Za-z0-9]*)",\s*(?://\s*(.*?))?')


class ProfileError(Exception):
    pass


def snake(name):
    return re.sub(r'(?<=[a-z0-9])(?=[A-Z])', '_', name).lower()


def version(text):
    m = re.search(r'version:\s*\{\s*major:\s*(\d+),\s*minor:\s*(\d+),\s*patch:\s*(\d+),', text)
    if not m:
        raise ProfileError('no profile version')
    return '.'.join(m.groups())


def table(text, name):
    """[(number, snake_case name, note or None)] of the type `name`."""
    types = re.search(r'^\s*types:\s*\{', text, re.M)
    if not types:
        raise ProfileError('no types')
    m = re.compile(rf'^\s*{name}:\s*\{{\n(.*?)^\s*\}},', re.M | re.S).search(text, types.end())
    if not m:
        raise ProfileError(f'no type {name}')
    rows = []
    for line in m[1].splitlines():
        e = ENTRY.fullmatch(line.strip())
        if not e:
            raise ProfileError(f'{name}: unreadable entry {line.strip()!r}')
        rows.append((int(e[1], 0), snake(e[2]), e[3] or None))
    values = [v for v, _, _ in rows]
    names = [n for _, n, _ in rows]
    if values != sorted(set(values)) or len(set(names)) != len(names) or values[-1] > 254:
        raise ProfileError(f'{name}: values out of order, repeated or past 254')
    return rows


def sports_of(name, note, sports):
    """The sports a sub-sport's note lists it under."""
    if name in SPORTS_OF:
        return SPORTS_OF[name]
    if note is None:
        return []
    def key(words):
        k = re.sub(r'[^a-z0-9]+', '_', words.lower()).strip('_')
        return k if k in sports else ALIASES.get(k)

    out = [key(note)] if key(note) else [key(part) for part in note.split('/')]
    if None in out:
        raise ProfileError(f'a note naming no sport this tool knows: {note!r}')
    return out


def generate(text):
    sports = table(text, 'sport')
    subs = table(text, 'subSport')
    sport_values = {n: v for v, n, _ in sports}
    under = {v: sports_of(n, note, sport_values) for v, n, note in subs}

    def consts(rows):
        return ''.join(f'        {n.upper()} = {v}, "{n}";\n' for v, n, _ in rows)

    def arms(table, ty):
        values = {}
        for v, names in table:
            if names:
                values.setdefault(tuple(names), []).append(str(v))
        return ''.join(
            f'            {" | ".join(vs)} => &[{", ".join(f"{ty}::{n.upper()}" for n in names)}],\n'
            for names, vs in values.items()
        )

    sub_names = {v: n for v, n, _ in subs}
    by_sport = [
        (v, [sub_names[s] for s, under_s in under.items() if n in under_s]) for v, n, _ in sports
    ]
    return f'''\
// Generated from FIT profile {version(text)} by `python3 tools/fit-profile.py`; rerun it, don't edit.

#![allow(clippy::too_many_lines, clippy::manual_range_patterns, reason = "a generated table")]

profile_enum! {{
    /// A sport, the FIT profile's `sport` type.
    Sport {{
{consts(sports)}    }}
}}

profile_enum! {{
    /// A sport's variant, the FIT profile's `sub_sport` type.
    SubSport {{
{consts(subs)}    }}
}}

impl Sport {{
    /// The sub-sports the profile lists under this sport.
    #[must_use]
    pub const fn sub_sports(self) -> &'static [SubSport] {{
        match self.0 {{
{arms(by_sport, 'SubSport')}            _ => &[],
        }}
    }}
}}

impl SubSport {{
    /// The sports the profile lists this sub-sport under, none for one such as `generic` that goes
    /// with any sport.
    #[must_use]
    pub const fn sports(self) -> &'static [Sport] {{
        match self.0 {{
{arms(under.items(), 'Sport')}            _ => &[],
        }}
    }}
}}
'''


def read(source):
    if re.match(r'https?://', source):
        with urllib.request.urlopen(source, timeout=60) as r:
            return r.read().decode()
    return Path(source).read_text()


def rustfmt(code):
    return subprocess.run(
        ['rustfmt', '--edition', '2021', '--config-path', str(ROOT / 'rustfmt.toml')],
        input=code, capture_output=True, text=True, check=True,
    ).stdout


def main(argv):
    if len(argv) > 2:
        sys.exit(__doc__)
    try:
        code = generate(read(argv[1] if len(argv) > 1 else DEFAULT))
    except ProfileError as e:
        sys.exit(f'profile.js: {e}')
    (ROOT / OUTPUT).write_text(rustfmt(code))
    print(f'wrote {OUTPUT}')


if __name__ == '__main__':
    main(sys.argv)
