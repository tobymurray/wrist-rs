#!/usr/bin/env python3
"""Check each simulator module against the same tag's crates built for this machine: every frame and
state of a scripted run, and the pages that tag's own `face` example draws, byte for byte. Clippy too.

    tools/test-simulator.py releases.json
    tools/test-simulator.py --tree    # this checkout alone

Needs node.
"""
import importlib.util
import json
import random
import subprocess
import sys
import tempfile
from pathlib import Path

spec = importlib.util.spec_from_file_location('build_simulator', Path(__file__).with_name('build-simulator.py'))
sim = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sim)

FRAME = 240 * 240
MIDNIGHT = 1792713600    # 2026-10-23, local
STEPS = 2000

# The example's arguments, and the page and controls that show the same.
QUIET = {'phone': 'radio off', 'strap': 'none chosen'}
EXAMPLES = [
    (['09:11', '2026-10-23', '100'], 'face', QUIET | {'charge': 100}),
    (['23:59', '2026-10-23', '7'], 'face', QUIET | {'charge': 7}),
    (['-', '-', '55'], 'face', QUIET | {'charge': 55}),
    (['09:11', '2026-10-23', '100', '07:00'], 'face', QUIET | {'charge': 100, 'alarm': 1}),
    (['battery', '64', '3990', 'cell'], 'battery', {'charge': 64, 'cell': 3990}),
    (['battery', '100', '4405', 'usb'], 'battery', {'charge': 100, 'cell': 4405, 'usb': 1}),
    (['about'], 'about', {}),
    (['bluetooth', 'off', '-', '2'], 'bluetooth', {'phone': 'radio off', 'bonded': 2}),
    (['bluetooth', 'secure', '-', '2'], 'bluetooth', {'phone': 'connected', 'bonded': 2}),
    (['bluetooth', 'pairing', 'compare:042517', '2'], 'bluetooth', {'phone': 'pairing, comparing', 'bonded': 2}),
    (['bluetooth', 'secure', '-', 'old-key'], 'bluetooth', {'phone': 'connected', 'key': 'phone kept an old key'}),
    (['system', 'mirrored'], 'system', {'wear': 'right wrist'}),
    (['sports', 'cardio'], 'sports', {}),
]


def script(about, seed):
    """A run of presses, holds, controls and pages, by its seed."""
    r, now, local, lines = random.Random(seed), 0, None, ['tick 0']
    tick = lambda: lines.append(f'tick {now}' + ('' if local is None else f' {local + now // 1000}'))
    for _ in range(STEPS):
        kind = r.random()
        if kind < 0.6:
            at, held = r.randrange(4), r.choice([60, 60, 60, 120, 120, 1300, 1300, 3400, 7600, 11000])
            lines.append(f'button {at} 1')
            now += held
            tick()
            lines.append(f'button {at} 0')
            now += 50
        elif kind < 0.75:
            c = r.randrange(len(about['controls']))
            control = about['controls'][c]
            top = {'toggle': 1, 'time': 1439}.get(control['kind']) or control.get('max') or len(control['names']) - 1
            lines.append(f"set {c} {r.randint(control.get('min', 0), top)}")
        elif kind < 0.8:
            lines.append(f"show {r.randrange(len(about['pages']))}")
        elif kind < 0.85:
            local = r.choice([None, MIDNIGHT + r.randrange(400 * 86400)])
        else:
            now += r.choice([40, 500, 900, 2100, 5000, 11000, 61000, 700000])
        tick()
    return lines


def split(out):
    """Each command's frame and state."""
    at, steps = 0, []
    while at < len(out):
        size = int.from_bytes(out[at + FRAME:at + FRAME + 4], 'little')
        end = at + FRAME + 4 + size
        steps.append((out[at:at + FRAME], json.loads(out[at + FRAME + 4:end])))
        at = end
    return steps


def node(module, *args, lines=()):
    return subprocess.run(['node', Path(__file__).with_name('simulator-replay.mjs'), module, *args], input='\n'.join(lines).encode(),
                          check=True, capture_output=True).stdout


def runs(version, module, about):
    seen = set()
    for seed in range(3):
        lines = script(about, seed)
        native = version.cargo('run', '--quiet', input='\n'.join(lines).encode(), capture_output=True).stdout
        wasm = node(module, lines=lines)
        ours, theirs = split(wasm), split(native)
        for i, (a, b) in enumerate(zip(ours, theirs)):
            if a != b:
                sys.exit(f'{version.name}: seed {seed}, after `{lines[i]}` ({i}): the module and the native build differ')
        assert wasm == native and len(ours) == len(lines)
        seen |= {state['page'] for _, state in ours}
    missed = set(about['pages']) - seen
    assert not missed, f'{version.name}: never shown: {missed}'
    return seen


def examples(version, module, about):
    env = version.env
    package = next((p for p in ['wrist-display', 'wrist-glass'] if (version.tree / 'crates' / p / 'examples/face.rs').exists()), None)
    if not package:
        return 0
    controls = {c['id']: (i, c) for i, c in enumerate(about['controls'])}
    drawn = 0
    for args, page, want in EXAMPLES:
        # Nothing to quieten in a release without them.
        want = {k: v for k, v in want.items() if k in controls or k not in QUIET}
        if page not in about['pages'] or not set(want) <= set(controls):
            continue
        if page == 'about':
            args = ['about', env['SIM_VERSION'], env['SIM_BUILD']]
        lines = []
        for name, value in want.items():
            i, c = controls[name]
            lines.append(f"set {i} {c['names'].index(value) if isinstance(value, str) else value}")
        clock = ''
        if page == 'face' and args[0] != '-':
            h, m = args[0].split(':')
            clock = f' {MIDNIGHT + int(h) * 3600 + int(m) * 60}'
        lines += [f'tick 0{clock}', f"show {about['pages'].index(page)}", f'tick 1{clock}']
        with tempfile.NamedTemporaryFile(suffix='.raw') as out:
            subprocess.run(['cargo', 'run', '--quiet', '-p', package, '--example', 'face', '--', *args, out.name], cwd=version.tree, env=env, check=True)
            theirs = Path(out.name).read_bytes()
        frame, state = split(node(module, lines=lines))[-1]
        # The example draws no CRC.
        if page == 'about' and env.get('SIM_CRC', 'none') in ' '.join(state['lines']):
            continue
        if frame != theirs:
            sys.exit(f"{version.name}: the module's {page} page is not `face {' '.join(args)}`")
        drawn += 1
    return drawn


def main():
    if sys.argv[1] == '--tree':
        versions = [sim.Version()]
    else:
        releases = sim.site.firmwares(json.loads(Path(sys.argv[1]).read_text()))
        versions = [v for v in (sim.Version(r) for r in releases) if v.has_adapter()]
    for version in versions:
        module = version.build()
        if not version.tree.exists():
            version.check_out()
        version.cargo('clippy', '--quiet', '--all-targets', '--', '-D', 'warnings')
        about = json.loads(node(module, 'describe'))
        seen = runs(version, module, about)
        drawn = examples(version, module, about)
        print(f"{version.name}: as the native build on {', '.join(sorted(seen))}; {drawn} pages as the face example draws them")


if __name__ == '__main__':
    main()
