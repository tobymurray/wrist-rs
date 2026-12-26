#!/usr/bin/env python3
"""Build, check and package a release, natively or in release/Dockerfile; it never flashes or publishes."""
import argparse
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import zipfile
import zlib

import firmware_build

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('make_ota', ROOT/'tools/make-ota.py')
make_ota = importlib.util.module_from_spec(spec)
spec.loader.exec_module(make_ota)
CONFIG = json.loads((ROOT / 'release/toolchain.json').read_text())
TARGET = CONFIG['target']
# firmware.yml's publish job checks the same list.
GATE_FLAGS = ['round_trip_validated', 'license_distribution_approved', 'notices_reviewed',
              'github_candidate_run_verified']


def round_trip_fingerprint(loader, key, iv):
    """SHA-256 of what the round trip through the bootloader runs besides the application: the
    loader, packed as the release packs it. Equal fingerprints let a release carry an earlier
    release's round trip (GATE.md, section D)."""
    return hashlib.sha256(make_ota.pack(loader, key, iv, (0, 0, 0))).hexdigest()


def gate_open(gate, crc, fingerprint):
    """Why `gate` does not release the image whose CRC is `crc`; empty when it does. The gate
    tested one image, and the build ID makes a later commit of anything else rebuild it
    byte for byte, so the CRC must be the gate's. The round trip may be an earlier
    release's, run on the same loader and packer."""
    reasons = [f'release gate open: {k}' for k in GATE_FLAGS if gate.get(k) is not True]
    if not gate.get('round_trip_fingerprint'):
        reasons.append('no round-trip fingerprint')
    elif gate['round_trip_fingerprint'] != fingerprint:
        reasons.append(f'loader or packer {fingerprint[:12]} is not the round trip\'s '
                       f'{gate["round_trip_fingerprint"][:12]}: run GATE.md section D')
    if not gate.get('hardware_install_numbers'):
        reasons.append('the round trip has no numbered hardware evidence')
    if not gate.get('image_crc32'):
        reasons.append('no gated image CRC')
    elif gate['image_crc32'] != crc:
        reasons.append(f'image CRC {crc} is not the gated {gate["image_crc32"]}')
    return reasons


def run(*args, cwd=ROOT, env=None):
    print('+', *map(str, args), flush=True)
    subprocess.run(list(map(str, args)), cwd=cwd, env=env, check=True)


def output(*args, cwd=ROOT):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def app_version(manifest):
    m = re.search(r'(?m)^\[package\]\n(?:(?!\[).*\n)*?version\s*=\s*"([^"]*)"', manifest)
    require(m, 'no [package] version')
    return m[1]


def require_app_versions(version, root=ROOT):
    """The tag's A.B.C is both apps' Cargo version, which the firmware's version command prints."""
    for app in ['standalone-boot', 'wrist-loader']:
        found = app_version((root/'apps'/app/'Cargo.toml').read_text())
        require(found == version.split('-')[0], f'apps/{app} is version {found}, not {version}')


def layout():
    """((loader address, size), (app address, size)) from the linker scripts."""
    text = (ROOT / 'apps/wrist-loader/memory.x').read_text()
    regions = {n: (int(a, 16), int(k) * 1024) for n, a, k in
               re.findall(r'(FLASH|ACTIVE)\s*:\s*ORIGIN = (0x[0-9A-Fa-f]+), LENGTH = (\d+)K', text)}
    loader, app = regions['FLASH'], regions['ACTIVE']
    require(loader[0] + loader[1] == app[0], 'noncontiguous linker layout')
    app_text = (ROOT / 'apps/standalone-boot/memory.x').read_text()
    require(f'0x{app[0]:08X}' in app_text and f'LENGTH = {app[1] // 1024}K' in app_text,
            'application linker mismatch')
    return loader, app


def sram_map(root=ROOT):
    """The `pub const`s of wrist-flash's vectors.rs that read as Python: the SRAM map and SP window."""
    found = {}
    text = (root / 'crates/wrist-flash/src/vectors.rs').read_text()
    for name, value in re.findall(r'^pub const (\w+): [^=]+=\s*([^;]+);', text, re.M):
        try:
            found[name] = eval(value, {'__builtins__': {}}, dict(found))
        except (NameError, SyntaxError, TypeError):
            pass
    return found


def validate_raw(data, address, limit):
    require(8 <= len(data) <= limit, f'invalid firmware size {len(data)} (limit {limit})')
    sp, reset = struct.unpack_from('<II', data)
    v = sram_map()
    require(v['SP_MIN'] <= sp <= v['SP_MAX'], 'invalid stack vector')
    require(sp % 8 == 0, 'stack vector not 8-byte aligned, as cortex-m-rt links it')
    require(reset & 1 and address <= reset - 1 < address + len(data), 'invalid reset/load address')


def staging_size(root=ROOT):
    """The longest image the watch takes over the console or the air: it stages the whole image in
    RAM first (apps/standalone-boot/src/update.rs)."""
    text = (root / 'apps/standalone-boot/src/update.rs').read_text()
    return eval(re.search(r'const STAGING_SIZE: usize = ([^;]+);', text)[1], {'__builtins__': {}})


def validate_image(loader, app, image):
    lreg, areg = layout()
    validate_raw(loader, *lreg)
    validate_raw(app, *areg)
    require(len(app) <= staging_size(), f'app is {len(app)} bytes, longer than the watch stages for an update')
    expected = loader + b'\xff' * (lreg[1] - len(loader)) + app
    require(image == expected, 'combined image/padding/components mismatch')
    return f'{zlib.crc32(image):08X}'


def validate_elf(path, address, limit):
    from elftools.elf.elffile import ELFFile  # Not needed to publish (firmware.yml).
    with path.open('rb') as f:
        elf = ELFFile(f)
        require(elf['e_machine'] == 'EM_ARM', 'not an ARM ELF')
        vectors = elf.get_section_by_name('.vector_table')
        require(vectors is not None and vectors['sh_addr'] == address, 'ELF vector address mismatch')
        require(address <= elf['e_entry'] - 1 < address + limit, 'ELF entry address mismatch')
        flash = [seg for seg in elf.iter_segments() if seg['p_type'] == 'PT_LOAD'
                 and seg['p_filesz'] and address <= seg['p_paddr'] < address + limit]
        require(flash and min(seg['p_paddr'] for seg in flash) == address, 'ELF load base mismatch')
        require(all(seg['p_paddr'] + seg['p_filesz'] <= address + limit for seg in flash), 'ELF load overflow')


def copy(src, dest):
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dest)


# The face draws IncisedText's glyphs, rendered from these fonts under the SIL OFL 1.1.
FONT_LICENSES = ['OFL-Poppins.txt', 'OFL-AtkinsonHyperlegibleNext.txt']


# The docs in release/ as the zip holds them, under these names; the tools beside them.
PACKAGED_DOCS = {'INSTALL.md': 'START-HERE.md', 'NOTES.md': 'RELEASE-NOTES.md', 'NOTICES.md': 'NOTICES.md'}
PACKAGED_TOOLS = ['wrist-update.py', 'wrist-cmd.py', 'wrist-time.py', 'wrist-crash.py', 'wrist_port.py',
                  'wrist-ble.py', '60-wrist-rs.rules', 'requirements.txt', 'requirements-ble.txt']
REPOSITORY = 'https://github.com/tobymurray/wrist-rs'


def package_links(text, commit, packaged=True):
    """A release/ doc's relative links as the zip resolves them: to the packaged docs, tools,
    images and licence, or else, and always when not `packaged`, to the source at `commit`."""
    def target(m):
        link, _, anchor = m[2].partition('#')
        if re.match(r'[a-z]+:', link) or not link:
            return m[0]
        path = os.path.normpath('release/' + link)
        if not packaged:
            new = f'{REPOSITORY}/blob/{commit}/{path}'
        elif path.startswith('release/') and path[len('release/'):] in PACKAGED_DOCS:
            new = PACKAGED_DOCS[path[len('release/'):]]
        elif path.startswith('tools/') and path[len('tools/'):] in PACKAGED_TOOLS:
            new = path
        elif path.startswith('release/images/'):
            new = path[len('release/'):]
        elif path == 'LICENSE':
            new = path
        else:
            new = f'{REPOSITORY}/blob/{commit}/{path}'
        return f'{m[1]}({new}{"#" + anchor if anchor else ""})'
    return re.sub(r'(!?\[[^\]]*\])\(([^)\s]+)\)', target, text)


def packaged_images(texts):
    """The `images/` files the packaged docs show, by Markdown link or `<img src>`; only these ship."""
    return sorted({m for t in texts for m in re.findall(r'(?:\]\(|src=")(images/[^)"#\s]+)', t)})


def package_licenses(base):
    """A Cargo package's licence and notice files, relative to its directory `base`: those at its
    top, and the font licences of a package that ships glyphs, such as incised-text's
    `Fonts/OFL-*.txt`."""
    top = [p for p in base.iterdir()
           if p.is_file() and re.search(r'(?i)(license|licence|copying|notice|copyright)', p.name)]
    return sorted(p.relative_to(base) for p in top + list(base.glob('Fonts/OFL*.txt')))


# What ships, per licence tree: its workspace, the packages linked into it and their features.
LINKED = [('app', 'apps/standalone-boot', ['standalone-boot'], firmware_build.app_features()),
          ('loader', 'apps/wrist-loader', ['wrist-loader'], [])]


def cargo_metadata(workspace, features, env=None):
    return json.loads(subprocess.check_output(
        ['cargo', 'metadata', '--locked', '--format-version=1', '--filter-platform', TARGET]
        + (['--features', ','.join(features)] if features else []), cwd=ROOT/workspace, env=env))


def linked_packages(metadata, roots):
    """The packages of `metadata` that `roots` reach through normal dependencies."""
    packages = {p['id']: p for p in metadata['packages']}
    nodes = {n['id']: n for n in metadata['resolve']['nodes']}
    todo = [i for i in metadata['workspace_members'] if packages[i]['name'] in roots]
    require(len(todo) == len(roots), 'missing linked package: ' + ', '.join(roots))
    seen = set()
    while todo:
        i = todo.pop()
        if i not in seen:
            seen.add(i)
            todo += [d['pkg'] for d in nodes[i]['deps'] if any(k['kind'] is None for k in d['dep_kinds'])]
    return [packages[i] for i in sorted(seen)]


def path_replacements(*paths):
    return sorted(((str(Path(path).resolve()), token) for path, token in paths if path),
                  key=lambda pair: len(pair[0]), reverse=True)


def normalize_paths(value, replacements):
    if isinstance(value, str):
        for path, token in replacements:
            value = value.replace(path, token)
        return value
    if isinstance(value, list):
        return [normalize_paths(item, replacements) for item in value]
    if isinstance(value, dict):
        return {key: normalize_paths(item, replacements) for key, item in value.items()}
    return value


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def archive(tree, dest):
    with zipfile.ZipFile(dest, 'w', zipfile.ZIP_DEFLATED) as z:
        for p in sorted(tree.rglob('*')):
            if p.is_file():
                info = zipfile.ZipInfo(p.relative_to(tree).as_posix(), (2026, 1, 1, 0, 0, 0))
                info.external_attr = 0o100644 << 16
                z.writestr(info, p.read_bytes(), compress_type=zipfile.ZIP_DEFLATED)


def verify_archive(path, key, iv, debug=False):
    with zipfile.ZipFile(path) as z:
        names = z.namelist()
        require(len(names) == len(set(names)), 'duplicate ZIP entries')
        require(all(not n.startswith('/') and '..' not in Path(n).parts for n in names), 'unsafe ZIP path')
        manifest = json.loads(z.read('manifest.json'))
        ota = f'wrist-rs-{manifest["version"]}.ota'
        require([n for n in names if n.endswith('.ota')] == ([] if debug else [ota]), 'missing or foreign .ota')
        prefix = 'debug/' if debug else 'package/'
        expected = {name[len(prefix):] for name in manifest['files'] if name.startswith(prefix)}
        require(set(names) == expected | {'manifest.json', 'SHA256SUMS'}, 'unexpected or missing archive files')
        for name, entry in manifest['files'].items():
            if name.startswith(prefix):
                data = z.read(name[len(prefix):])
                require(len(data) == entry['bytes'] and hashlib.sha256(data).hexdigest() == entry['sha256'], 'archive/manifest mismatch: ' + name)
        for line in z.read('SHA256SUMS').decode().splitlines():
            digest, name = line.split('  ', 1)
            require(hashlib.sha256(z.read(name)).hexdigest() == digest, 'archive checksum mismatch')
        if debug:
            for name in ['app.elf', 'loader.elf', 'app.map', 'loader.map', 'image.bin']:
                require(name in names, 'missing debug asset: ' + name)
            image = z.read('image.bin')
            require(manifest['image_crc32'] == f'{zlib.crc32(image):08X}', 'image CRC mismatch')
        else:
            loader, app = z.read('loader.bin'), z.read('app.bin')
            image = make_ota.unpack(z.read(ota), key, iv)
            combined = image[:layout()[0][1] + len(app)]
            crc = validate_image(loader, app, combined)
            require(image == make_ota.pad(combined), '.ota padding mismatch')
            require(manifest['image_crc32'] == crc, 'image CRC mismatch')
            require(manifest['round_trip_fingerprint'] == round_trip_fingerprint(loader, key, iv),
                    'round-trip fingerprint mismatch')
            for name in ['START-HERE.md', 'LICENSE', 'NOTICES.md', 'RELEASE-NOTES.md', 'tools/requirements.txt',
                         'tools/wrist-update.py', 'tools/wrist-cmd.py', 'tools/wrist-time.py', 'tools/wrist-crash.py',
                         'tools/wrist_port.py', 'tools/wrist-ble.py', 'tools/requirements-ble.txt', 'tools/60-wrist-rs.rules']:
                require(name in names, 'missing user asset: ' + name)
            for font in FONT_LICENSES:
                require(any(re.fullmatch(r'licenses/app/incised-text-[^/]+/Fonts/' + re.escape(font), n)
                            for n in names), 'missing user asset: the font licence ' + font)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--kernel', type=Path, required=True, help='una-kernel-public at toolchain.json kernel_commit')
    ap.add_argument('--version', required=True, help='A.B.C[-suffix], each number <=255')
    ap.add_argument('--out', type=Path, required=True, help='new empty staging directory')
    ap.add_argument('--container-id', default='native-uncontainerized')
    ap.add_argument('--allow-dirty', action='store_true', help='local candidates only')
    ap.add_argument('--skip-checks', action='store_true', help='local iteration and pull requests only; recorded')
    a = ap.parse_args()
    require(re.fullmatch(r'\d{1,3}\.\d{1,3}\.\d{1,3}(?:-[A-Za-z0-9][A-Za-z0-9.-]*)?', a.version), 'unsafe version')
    require(all(int(x) <= 255 for x in a.version.split('-')[0].split('.')), 'version byte overflow')
    a.kernel = a.kernel.resolve()
    a.out = a.out.resolve()
    require(not a.out.exists(), 'output must not exist (never replace versioned bytes)')
    require(a.out != ROOT and ROOT not in a.out.parents, 'stage outside source tree')
    require(output('rustc', '--version').split()[1] == CONFIG['stable'], 'wrong stable compiler')
    commit = output('git', 'rev-parse', 'HEAD')
    dirty = bool(output('git', 'status', '--porcelain', '--untracked-files=normal'))
    require(a.allow_dirty or not dirty, 'release requires clean source tree')
    require(output('git', 'rev-parse', 'HEAD', cwd=a.kernel) == CONFIG['kernel_commit'], 'wrong kernel revision')
    require(not output('git', 'status', '--porcelain', cwd=a.kernel), 'dirty kernel checkout')
    key, iv = make_ota.keys((a.kernel/firmware_build.UNA_KEY).read_text())
    tags = output('git', 'tag', '--points-at', 'HEAD').splitlines()
    release = not a.allow_dirty and a.version != '0.0.0-candidate.' + commit[:12]
    if release:
        require('v' + a.version in tags, 'version must match a tag on HEAD')
        require_app_versions(a.version)
    build_id = firmware_build.build_id()
    env = firmware_build.environment(os.environ, build_id)
    commands = []
    map_dir = Path('/tmp/wrist-rs-release-maps')
    map_dir.mkdir(exist_ok=True)
    # A fixed map path (firmware_build.with_map); builds sharing it take turns.
    map_lock = (map_dir / 'build.lock').open('w')
    fcntl.flock(map_lock, fcntl.LOCK_EX)
    replacements = path_replacements(
        (ROOT, '/src'), (a.kernel, '/kernel'), (a.out, '/out'),
        (os.environ.get('CARGO_HOME'), '$CARGO_HOME'),
        (os.environ.get('RUSTUP_HOME'), '$RUSTUP_HOME'),
        (Path.home(), '$HOME'), (sys.executable, 'python3'))

    def execute(*args, cwd=ROOT, env=env):
        commands.append(normalize_paths(
            {'cwd': str(cwd.relative_to(ROOT)), 'argv': list(map(str, args))}, replacements))
        run(*args, cwd=cwd, env=env)

    a.out.mkdir(parents=True)
    user = a.out / 'package'
    debug = a.out / 'debug'
    user.mkdir()
    debug.mkdir()
    if not a.skip_checks:
        execute(sys.executable, ROOT/'tools/test-release.py')
        execute('cargo', 'test', '--locked', '--workspace')
        execute('cargo', 'clippy', '--locked', '--workspace', '--all-targets', '--', '-D', 'warnings')
    for app, bin_name in firmware_build.APPS:
        map_path = map_dir / (bin_name + '.map')
        app_env = firmware_build.with_map(env, map_path)
        elf = firmware_build.build_app(execute, app_env, app, user / (bin_name + '.bin'), target=TARGET)
        if not a.skip_checks:
            execute('cargo', 'clippy', '--locked', '--release', *firmware_build.feature_args(app), '--', '-D', 'warnings',
                    cwd=ROOT/'apps'/app, env=app_env)
            if app == 'standalone-boot':
                # The image with no features and with all of them stays clean too, whatever the
                # release pins; the release ID is not theirs.
                lint_env = {k: v for k, v in app_env.items() if k != 'WRIST_RELEASE_BUILD_ID'}
                for features in [[], ['--all-features']]:
                    execute('cargo', 'clippy', '--locked', '--release', *features, '--', '-D', 'warnings',
                            cwd=ROOT/'apps'/app, env=lint_env)
        validate_elf(elf, *(layout()[0] if bin_name == 'loader' else layout()[1]))
        copy(elf, debug / (bin_name + '.elf'))
        copy(map_path, debug / (bin_name + '.map'))
    image = debug / 'image.bin'
    firmware_build.combine(execute, env, user / 'loader.bin', user / 'app.bin', image)
    crc = validate_image((user/'loader.bin').read_bytes(), (user/'app.bin').read_bytes(), image.read_bytes())
    firmware_build.pack(execute, env, a.kernel, a.version, image, user / f'wrist-rs-{a.version}.ota')
    # Keep build paths out of the published maps.
    for map_file in debug.glob('*.map'):
        map_file.write_text(normalize_paths(map_file.read_text(), replacements))
    for name in PACKAGED_TOOLS:
        copy(ROOT/'tools'/name, user/'tools'/name)
    for src, dst in PACKAGED_DOCS.items():
        (user/dst).write_text(package_links((ROOT/'release'/src).read_text(), commit))
    for picture in packaged_images((user/dst).read_text() for dst in PACKAGED_DOCS.values()):
        require((ROOT/'release'/picture).is_file(), 'missing image: release/' + picture)
        copy(ROOT/'release'/picture, user/picture)
    copy(ROOT/'LICENSE', user/'LICENSE')
    licenses = user/'licenses'
    for label, workspace, roots, features in LINKED:
        cwd = ROOT/workspace
        metadata = cargo_metadata(workspace, features, env)
        normalized_metadata = normalize_paths(metadata, replacements)
        (debug / (label + '-dependencies.json')).write_text(json.dumps(normalized_metadata, indent=2) + '\n')
        copy(cwd/'Cargo.lock', debug/label/'Cargo.lock')
        for pkg in linked_packages(metadata, roots):
            base = Path(pkg['manifest_path']).parent
            for p in package_licenses(base):
                copy(base/p, licenses/label/(pkg['name']+'-'+pkg['version'])/p)
    compiler = CONFIG['stable']
    doc = Path(output('rustc', '+'+compiler, '--print', 'sysroot'))/'share/doc/rust'
    for name in ['COPYRIGHT.html', 'COPYRIGHT-library.html']:
        if (doc/name).is_file():
            copy(doc/name, licenses/'rust-toolchain'/compiler/name)
    if (doc/'licenses').is_dir():
        for p in (doc/'licenses').rglob('*'):
            if p.is_file():
                copy(p, licenses/'rust-toolchain'/compiler/'licenses'/p.relative_to(doc/'licenses'))
    gate = json.loads((ROOT/'release/gate.json').read_text())
    fingerprint = round_trip_fingerprint((user/'loader.bin').read_bytes(), key, iv)
    blockers = gate_open(gate, crc, fingerprint)
    for reason in blockers:
        print('Not releasable:', reason)
    require(not release or not blockers, f'v{a.version} is not the gated build: ' + '; '.join(blockers))
    # Cargo hashes the absolute paths of the crates outside the image's workspace into its symbols,
    # so only a checkout at /src, as the build image mounts it, rebuilds the published bytes.
    at_src = ROOT == Path('/src')
    if not at_src:
        print('Not releasable: the checkout is not at /src, so its binaries differ from the build image\'s')
    manifest = {'schema': 1, 'version': a.version, 'build_id': build_id, 'source_commit': commit, 'tags': tags, 'dirty': dirty,
                'release_ready': not blockers and not dirty and not a.skip_checks and at_src, 'checkout_at_src': at_src, 'release_gate': gate,
                'configuration': f'features: {", ".join(firmware_build.app_features()) or "none"}; UNAcore + LS012 + original modules',
                'toolchain': CONFIG, 'features': {'standalone-boot': firmware_build.app_features(), 'wrist-loader': []}, 'container_id': a.container_id, 'checks_skipped': a.skip_checks,
                'tracked_diff_and_recipe_sha256': hashlib.sha256(subprocess.check_output(['git', 'diff', '--binary', 'HEAD']) + (ROOT/'tools/release-build.py').read_bytes() + (ROOT/'tools/firmware_build.py').read_bytes() + (ROOT/'release/toolchain.json').read_bytes()).hexdigest(),
                'tools': {t: output(*cmd) for t, cmd in {
                    'rustc': ['rustc', '-Vv'], 'cargo': ['cargo', '--version'],
                    'objcopy': ['arm-none-eabi-objcopy', '--version'], 'openssl': ['openssl', 'version'],
                    'python': [sys.executable, '--version']}.items()},
                'commands': commands, 'environment': normalize_paths(
                    {k: env[k] for k in ['RUSTFLAGS', 'SOURCE_DATE_EPOCH', 'TZ']}, replacements),
                'image_crc32': crc, 'round_trip_fingerprint': fingerprint, 'reproducibility': 'built in toolchain.json build_image' if a.container_id == CONFIG['build_image'] else 'not built in toolchain.json build_image; not expected to match CI',
                'files': {str(p.relative_to(a.out)): {'bytes': p.stat().st_size, 'sha256': sha(p)}
                          for tree in [user, debug] for p in sorted(tree.rglob('*')) if p.is_file()}}
    for tree in [user, debug]:
        (tree/'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
        (tree/'SHA256SUMS').write_text(''.join(f'{sha(p)}  {p.relative_to(tree).as_posix()}\n' for p in sorted(tree.rglob('*')) if p.is_file() and p.name != 'SHA256SUMS'))
        zip_path = a.out/f'wrist-rs-{a.version}{"-debug" if tree == debug else ""}.zip'
        archive(tree, zip_path)
        verify_archive(zip_path, key, iv, debug=tree == debug)
    (a.out/'SHA256SUMS').write_text(''.join(f'{sha(p)}  {p.name}\n' for p in sorted(a.out.glob('*.zip'))))
    print('Candidate package:', a.out)


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as e:
        sys.exit(str(e))
