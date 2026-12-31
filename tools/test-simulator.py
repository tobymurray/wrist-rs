#!/usr/bin/env python3
"""Check each simulator module against the same tag's crates built for this machine: every frame and
state of a scripted run, and the pages that tag's own `face` example draws, byte for byte. Clippy too.

    tools/test-simulator.py releases.json [vA.B.C ...]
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
    (['battery', '64', 'cell'], 'battery', {'charge': 64}),
    (['battery', '100', 'usb'], 'battery', {'charge': 100, 'usb': 1}),
    (['battery', '9', 'cell', 'left'], 'battery', {'charge': 9, 'wear': 'right wrist'}),
    (['about'], 'about', {}),
    (['bluetooth', 'off', '-', '2'], 'bluetooth', {'phone': 'radio off', 'bonded': 2}),
    (['bluetooth', 'secure', '-', '2'], 'bluetooth', {'phone': 'connected', 'bonded': 2}),
    (['bluetooth', 'pairing', 'compare:042517', '2'], 'bluetooth', {'phone': 'pairing, comparing', 'bonded': 2}),
    (['bluetooth', 'connected', 'compare:042517', '2'], 'bluetooth', {'phone': 'pairing, comparing', 'bonded': 2}),
    (['bluetooth', 'secure', '-', 'old-key'], 'bluetooth', {'phone': 'connected', 'key': 'phone kept an old key'}),
    (['system', 'mirrored'], 'system', {'wear': 'right wrist'}),
    (['sports', 'cardio'], 'sports', {}),
]

# What an adapter's app does between pages: controls set, buttons (with a `+`, down together and let go
# in turn) and milliseconds, and what the page then says or after `~` does not, `lit` with the light on, or a
# control's value.
BETWEEN_PAGES = [
    ('current', 'a list is read down, the row chosen marked, then what it is set to', ['Up'], 'utilities, settings, > alarms, none set, Bluetooth'),
    ('current', 'the machine of a row being recorded is kept, and the picker says so',
     ['sport=row', 'rower=live', 'Select', 'hold Back', 'Up', 'Up', 'Select', 'Down', 'Down', 'Select', 'Select', 'Select'], 'forget it, not during a row'),
    ('current', 'until the next press',
     ['sport=row', 'rower=live', 'Select', 'hold Back', 'Up', 'Up', 'Select', 'Down', 'Down', 'Select', 'Select', 'Select', 'Up'], '~not during a row'),
    ('current', 'and the row goes on',
     ['sport=row', 'rower=live', 'Select', 'hold Back', 'Up', 'Up', 'Select', 'Down', 'Down', 'Select', 'Select', 'Select', 'hold Back', 'Select'], 'per 500 m'),
    ('current', 'GPS looks for its fix before a start', ['sport=cardio', 'hold Select', 13000], 'GPS ready'),
    ('current', 'and a start keeps it', ['sport=cardio', 'hold Select', 13000, 'Select', 'Up'], 'GPS ready'),
    ('current', 'nor needs it turned on again', ['sport=cardio', 'hold Select', 'Back', 1000, 'Select', 13000, 'Select', 'Up'], 'GPS ready'),
    ('current', 'and an alarm over the page does not stop it',
     ['sport=cardio', 'hold Select', 13000, 'alarm-state=ringing', 1000, 'Down', 1000, 'Select', 'Up'], 'GPS ready'),
    ('current', 'nor does setting it up', ['sport=cardio', 'hold Select', 13000, 'Down', 'Select', 1000, 'Back', 'Up', 'Select', 'Up'], 'GPS ready'),
    ('current', 'nor another band, which it is switched to',
     ['sport=cardio', 'hold Select', 13000, 'Down', 'Select', 'Up', 'Select', 'Down', 'Select', 'Down', 'Select', 'Back', 'Back', 'Up', 'Select', 'Up'], 'GPS ready'),
    ('current', 'and a log back in order has it looking again', ['sport=cardio', 'hold Select', 13000, 'log=not working', 1000, 'log=empty', 13000], 'GPS ready'),
    ('current', 'but leaving it does', ['sport=cardio', 'hold Select', 13000, 'Back', 1000, 'Select', 1000], 'finding GPS'),
    ('current', 'a run is started, paused, and shows what it came to',
     ['sport=run', 'Select', 60000, 'Select', 'Down', 'Select', 60000, 'Select', 'Down', 'Select'], 'done, avg 5:31, 0.18, km, 1:00'),
    ('current', 'and any button leaves that',
     ['sport=run', 'Select', 5000, 'Select', 'Up', 'Select', 'Back'], '> run'),
    ('current', 'a run left for the face is a press away', ['sport=run', 'Select', 5000, 'hold Back', 'Select'], 'min/km'),
    ('current', 'a walk shows its pace', ['sport=walk', 'Select', 5000], 'min/km'),
    ('current', 'a run laps itself only once told to', ['sport=run', 'Select', 340000, 'Down'], 'lap 1'),
    ('current', 'by the row in its set-up',
     ['sport=run', 'Down', 'Select', 'Down', 'Down', 'Select', 'Back', 'Up', 'Select', 340000, 'Down'], 'lap 2'),
    ('current', 'Back marks a lap', ['sport=squash', 'Select', 5000, 'Back', 'Down'], 'lap 2'),
    ('current', 'a lap by a button down since before the start is at the start', ['sport=squash', 'Select+Back', 'Down'], 'last 0:00'),
    ('current', 'a run the log fails says so', ['sport=run', 'Select', 5000, 'log=not working', 1000], 'recording ended'),
    ('current', 'over any page', ['sport=run', 'Select', 5000, 'hold Back', 'page battery', 'log=not working', 1000], 'recording ended'),
    ('current', 'a press in the dark leaves that to be seen', ['sport=run', 'Select', 5000, 'log=not working', 4000, 'Down'], 'recording ended'),
    ('current', 'and so does a hold, though it lights the face',
     ['sport=run', 'Select', 5000, 'log=not working', 4000, '3000 Down'], 'recording ended'),
    ('current', 'and a held Back', ['sport=run', 'Select', 5000, 'log=not working', 4000, 'hold Back'], 'recording ended'),
    ('current', 'a press with the light on has seen it', ['sport=run', 'Select', 5000, 'log=not working', 4000, 'Down', 1000, 'Down'], '~recording ended'),
    ('current', 'a run cut by a reset says so', ['sport=run', 'Select', 5000, '10050 Down', 2000, 2000], 'recording ended'),
    ('current', 'one the wearer finished does not',
     ['sport=run', 'Select', 5000, 'Select', 'Up', 'Select', '10050 Down', 2000, 2000], '~recording ended'),
    ('current', 'a missed alarm is said on the face', ['alarms=one', 'alarm-state=missed'], 'missed'),
    ('current', 'until a press there', ['alarms=one', 'alarm-state=missed', 'Down', 'hold Back'], '~missed'),
    ('current', 'not on another page, nor the rest of a held Back from there', ['alarms=one', 'page battery', 'alarm-state=missed', 'Down', 'hold Back'], 'missed'),
    ('current', 'choosing a rowing machine turns the radio on',
     ['phone=radio off', 'sport=row', 'Select', 2000, 2000], 'PM5, 430000001'),
    ('current', 'a picker opened as the radio starts looks once it is up',
     ['phone=radio starting', 'page sensor', 'Select', 1600, 1000], 'looking, Chest strap, Arm band'),
    ('v0.6', 'a picker opened as the radio starts looks once it is up',
     ['phone=radio starting', 'page sensor', 'Select', 1600, 1000], 'Chest strap, Arm band, looking'),
    ('current', 'a radio that fails to start ends the look', ['phone=radio starting', 'page sensor', 'Select', 'phone=radio failed'], 'Bluetooth off, look again'),
    ('v0.6', 'a radio that fails to start ends the look', ['phone=radio starting', 'page sensor', 'Select', 'phone=radio failed'], 'Select looks again'),
    ('current', 'with no bond pairing is open, whatever the window', ['page bluetooth', 'hold Select', 'bonded=0', 'Down'], '> pair a phone, open now'),
    ('current', 'the pairing window outlives the radio',
     ['page bluetooth', 'hold Select', 'phone=radio off', 'phone=none connected', 'Down'], '> stop pairing, until 00:03'),
    ('current', 'a button let go as the watch restarts counts from its next press', ['10050 Down', 3000, 'Down'], 'heart rate'),
    ('current', 'Down steps as it goes down and, held, on, eight a second', ['900 Down'], 'none set'),
    ('current', 'a held Select on the face opens the last sport, and not the list', ['sport=cardio', 'hold Back', 'hold Select'], '~squash'),
    ('current', 'a hold keeps the light it finds on', ['sport=cardio', 'hold Back', 1500, 'hold Select'], 'lit'),
    ('current', 'and what it opens is not then held', ['Up', 'Down', 'hold Select'], '~stop pairing'),
    ('current', 'Down on a sport\'s page marks its set-up', ['sport=cardio', 'Down'], '> set up'),
    ('current', 'and Up its start again', ['sport=cardio', 'Down', 'Up'], '> start'),
    ('current', 'a sport chosen beside the watch opens at its start', ['sport=cardio', 'Down', 'sport=run'], '> start'),
    ('current', 'and so does the page', ['sport=cardio', 'Down', 'hold Back', 'page workout'], '> start'),
    ('current', 'GPS for cardio is set up from its page', ['sport=cardio', 'Down', 'Select', 'Select'], 'on foot'),
    ('current', 'and Back comes back to the row', ['sport=cardio', 'Down', 'Select', 'Select', 'Back'], '> set up'),
    ('current', 'and is kept over a reset', ['sport=cardio', 'Down', 'Select', 'Select', '10050 Down', 2000, 2000, 'sport=cardio', 'Down', 'Select'], 'on foot'),
    ('current', 'an advanced choice makes it custom',
     ['sport=cardio', 'Down', 'Select', 'Select', 'Up', 'Select', 'Down', 'Select', 'Down', 'Select', 'Back', 'Up', 'Up', 'Up'], 'custom'),
    ('current', 'a reset row says that something is changed', ['sport=cardio', 'Down', 'Select', 'Select', 'Up', 'Select', 'Up'], '> reset GPS, changed'),
    ('current', 'and stays once it is reset', ['sport=cardio', 'Down', 'Select', 'Select', 'Up', 'Select', 'Up', 'Select'], '> reset GPS, not changed'),
    ('current', 'and GPS is every sport\'s again', ['sport=cardio', 'Down', 'Select', 'Select', 'Up', 'Select', 'Up', 'Select', 'Back', 'Down'], '> GPS, off'),
    ('current', 'a choice left by Back is not kept', ['page edit', 'Down', 'Back', 'sport=cardio', 'Down', 'Select', 'Select'], 'on foot'),
    ('current', 'and one by Select is', ['page edit', 'Down', 'Select', 'sport=cardio', 'Down', 'Select', 'Select'], 'custom'),
    ('current', 'a default for every sport is every sport\'s',
     ['page settings', 'Select', 'Select', 'page sports'], 'GPS on foot'),
    ('current', 'a face is seen while it is chosen', ['page settings', 'Up', 'Up', 'Up', 'Select', 'Select', 'Down'], 'horizon, 00:00, Fri 23'),
    ('current', 'and worn once it is', ['page settings', 'Up', 'Up', 'Up', 'Select', 'Select', 'Down', 'Select', 'hold Back'], '~horizon'),
    ('current', 'over a reset too', ['page settings', 'Up', 'Up', 'Up', 'Select', 'Select', 'Down', 'Select', '10050 Down', 2000, 2000], '00:00, Fri 23'),
    ('current', 'a ground is changed in its row', ['page display', 'Down', 'Select'], '> ground, white'),
    ('current', 'and changed back', ['page display', 'Down', 'Select', 'Select'], '> ground, dark'),
    ('current', 'a screen hidden is not in the run',
     ['sport=run', 'Down', 'Select', 'Up', 'Up', 'Select', 'Select', 'Up', 'Select', 'Back', 'Back', 'Up', 'Select', 1000], 'lap 1'),
    ('current', 'and is shown again after the rest',
     ['sport=run', 'Down', 'Select', 'Up', 'Up', 'Select', 'Select', 'Up', 'Select', 'Select', 'Select'], '> pace, 7 of 7'),
    ('current', 'a watch without the receiver offers no GPS', ['gps=not fitted', 'sport=cardio', 'Down', 'Select'], '~GPS'),
    ('current', 'Up opens the utilities, the settings last', ['Up', 'Up'], '> settings'),
    ('current', 'Back goes back one step', ['Up', 'Up', 'Select', 'Down', 'Back'], '> settings'),
    ('current', 'and a held Back to the face', ['Up', 'Up', 'Select', 'hold Back'], 'Fri, 23, 00, 00'),
    ('current', 'a ring gives back what it covered', ['Up', 'Down', 'alarm-state=ringing', 1000, 'Down'], '> Bluetooth'),
    ('current', 'one down through the restart does not', ['10050 Down', 600, '700 Down'], 'Fri, 23, 00, 00'),
    ('current v0.6', 'a sensor is unheard until the radio has started', ['phone=radio off', 'phone=radio starting', 'page sensor'], 'Bluetooth off'),
    ('current v0.6', 'a strap lost with the radio is reconnected',
     ['phone=radio off', 'page bluetooth', 'Select', 2000, 'page sensor'], 'reconnecting'),
    ('current v0.6', 'and then live', ['phone=radio off', 'page bluetooth', 'Select', 2000, 2000, 2000, 'page sensor'], '72'),
    ('current', 'with the radio off no strap is offered', ['phone=radio off', 'page sensor', 'Select'], 'can\'t look, off or busy'),
    ('v0.6', 'with the radio off no strap is offered', ['phone=radio off', 'page sensor', 'Select'], 'Bluetooth off or busy'),
    ('current v0.6', 'a failed radio is tried again', ['phone=radio failed', 3600000, 'page bluetooth'], 'starting'),
    ('current', 'turning the radio off forgets the key trouble', ['key=phone kept an old key', 'phone=radio off', 'page bluetooth'], '~forget and pair'),
    ('v0.6 v0.5', 'turning the radio off forgets the key trouble', ['key=phone kept an old key', 'phone=radio off', 'page bluetooth'], '1 bonded'),
    ('current', 'and so does a failure', ['key=phone kept an old key', 'phone=radio failed', 'phone=none connected', 'page bluetooth'], '~forget and pair'),
    ('v0.6 v0.5', 'and so does a failure', ['key=phone kept an old key', 'phone=radio failed', 'phone=none connected', 'page bluetooth'], '1 bonded'),
    ('current', 'and a reset', ['key=phone kept an old key', '10050 Down', 2000, 2000, 'page bluetooth'], '~forget and pair'),
    ('v0.6 v0.5', 'and a reset', ['key=phone kept an old key', '10050 Down', 2000, 2000, 'page bluetooth'], '1 bonded'),
    ('current v0.6', 'a control says what will come of a strap being reconnected', ['phone=radio off', 'phone=none connected'], 'strap=looking'),
    ('current v0.6', 'a strap not found stays so', ['strap=not found', 'phone=radio off', 'phone=none connected', 2000, 2000, 'page sensor'], 'not found'),
    ('current v0.6', 'until a reset', ['strap=not found', '10050 Down', 2000, 2000, 2000, 2000, 'page sensor'], '72'),
    ('current', 'a strap sought as the radio starts is sought anew', ['strap=looking', 'phone=radio starting', 2000, 'page sensor'], 'finding strap'),
    ('v0.6', 'a strap sought as the radio starts is sought anew', ['strap=looking', 'phone=radio starting', 2000, 'page sensor'], 'looking'),
    ('current', 'a rowing machine lost with the radio is reconnected',
     ['sport=row', 'rower=live', 'phone=radio off', 'phone=none connected'], '~PM5 connected'),
    ('v0.6 v0.5 v0.4', 'an alarm turned off leaves the light of a press', ['alarm=1', 'Down', 'alarm=0'], 'lit'),
    ('v0.6 v0.5 v0.4', 'and not the ring\'s', ['alarm=1', 'Down', 'alarm-state=ringing', 'alarm=0'], '~lit'),
    ('v0.6', 'a picker refused with the radio off stays so', ['phone=radio off', 'page sensor', 'Select', 'phone=none connected', 1000], 'Bluetooth off or busy'),
    ('v0.6', 'nothing is heard before the radio starts', ['phone=radio starting', 'page sensor', 'Select', 800], '~Arm band'),
    ('v0.6 v0.5 v0.4', 'turning the alarm off ends its ring', ['alarm=1', 'alarm-state=ringing', 'alarm=0'], '~ALARM'),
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
            run = subprocess.run(['cargo', 'run', '--quiet', '-p', package, '--example', 'face', '--', *args, out.name], cwd=version.tree, env=env,
                                 capture_output=True, text=True)
            if run.returncode:
                # Arguments of other releases' examples.
                assert 'face ' in run.stderr or 'panicked' in run.stderr, run.stderr
                continue
            theirs = Path(out.name).read_bytes()
        frame, state = split(node(module, lines=lines))[-1]
        # The example draws no CRC.
        if page == 'about' and env.get('SIM_CRC', 'none') in ' '.join(state['lines']):
            continue
        if frame != theirs:
            sys.exit(f"{version.name}: the module's {page} page is not `face {' '.join(args)}`")
        drawn += 1
    assert drawn, f'{version.name}: its face example drew nothing'
    return drawn


def between_pages(adapter, module, about):
    ids = [c['id'] for c in about['controls']]
    for adapters, claim, steps, said in BETWEEN_PAGES:
        if adapter not in adapters.split():
            continue
        now, lines = 0, []
        def wait(ms):
            nonlocal now
            now += ms
            lines.append(f'tick {now} {MIDNIGHT + now // 1000}')
        wait(0)
        for step in steps:
            if isinstance(step, int):
                wait(step)
                continue
            word, _, rest = step.partition(' ')
            if '=' in step:
                name, value = step.split('=')
                c = ids.index(name)
                names = about['controls'][c].get('names')
                lines.append(f'set {c} {names.index(value) if names else value}')
            elif word == 'page':
                lines.append(f"show {about['pages'].index(rest)}")
            else:
                buttons = [['Up', 'Down', 'Back', 'Select'].index(b) for b in (rest or word).split('+')]
                lines += [f'button {b} 1' for b in buttons]
                for b in buttons:
                    wait(60 if not rest else 1300 if word == 'hold' else int(word))
                    lines.append(f'button {b} 0')
            wait(50)
        state = split(node(module, lines=lines))[-1][1]
        if '=' in said:
            shown = ', '.join(f"{c['id']}={c['names'][v] if 'names' in c else v}" for c, v in zip(about['controls'], state['values']))
        else:
            shown = ', '.join([line.strip() for line in state['lines']] + ['lit'] * state['light'])
        assert (said.removeprefix('~') in shown) != said.startswith('~'), f'{claim}: {said!r}, but the page says {shown!r}'


def main():
    if sys.argv[1] == '--tree':
        versions = [sim.Version()]
    else:
        releases = sim.site.firmwares(json.loads(Path(sys.argv[1]).read_text()))
        releases = [r for r in releases if r['tag_name'] in sys.argv[2:] or not sys.argv[2:]]
        versions = [v for v in (sim.Version(r) for r in releases) if v.has_adapter()]
    for version in versions:
        ours = not version.tag or version.adapter != 'current'
        module = version.build()
        version.check_out()
        # The adapter in a tag cannot follow a newer Clippy.
        if ours:
            version.cargo('clippy', '--quiet', '--all-targets', '--', '-D', 'warnings')
        about = json.loads(node(module, 'describe'))
        seen = runs(version, module, about)
        drawn = examples(version, module, about)
        if not version.tag:
            subprocess.run(['cargo', 'clippy', '--quiet', '--', '-D', 'warnings'], cwd=sim.ROOT / sim.SITE / 'sim', env=version.env, check=True)
        if ours:
            between_pages(version.adapter, module, about)
        print(f"{version.name}: as the native build on {', '.join(sorted(seen))}; {drawn} pages as the face example draws them")


if __name__ == '__main__':
    main()
