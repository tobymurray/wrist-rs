#!/usr/bin/env python3
"""Package safety checks without firmware compilation or hardware."""
import argparse
import ast
import importlib.util
import itertools
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from unittest import mock
import zlib
import zipfile
import warnings

spec = importlib.util.spec_from_file_location('release_build', Path(__file__).with_name('release-build.py'))
r = importlib.util.module_from_spec(spec)
spec.loader.exec_module(r)

(LOADER, LOADER_SIZE), (APP, APP_SIZE) = r.layout()
VECTORS = r.sram_map()
KEY, IV = bytes(range(32)), bytes(range(16))


def raw(addr, size=64, sp=VECTORS['STACK_START']):
    return struct.pack('<II', sp, addr + 9) + bytes(size - 8)


def tool_constant(tool, name):
    """A tool's module-level `name = <expression>`, evaluated without running the tool."""
    for node in ast.parse((r.ROOT/'tools'/tool).read_text()).body:
        if isinstance(node, ast.Assign) and [t.id for t in node.targets if isinstance(t, ast.Name)] == [name]:
            return eval(compile(ast.Expression(node.value), tool, 'eval'), {})
    raise KeyError(f'{tool}: {name}')


class Packaging(unittest.TestCase):
    def test_archive_metadata_path_normalization(self):
        replacements = r.path_replacements(
            ('/build/checkout', '/src'), ('/build/stage/candidate', '/out'),
            ('/build/cargo-home', '$CARGO_HOME'))
        metadata = {
            'command': ['/build/checkout/tools/build.py', '--out', '/build/stage/candidate'],
            'dependency': {'manifest_path': '/build/cargo-home/registry/pkg/Cargo.toml'},
            'map': ' object /build/checkout/target/app.o output /build/stage/candidate/app.map',
        }
        normalized = r.normalize_paths(metadata, replacements)
        self.assertEqual(normalized['command'], ['/src/tools/build.py', '--out', '/out'])
        self.assertEqual(normalized['dependency']['manifest_path'], '$CARGO_HOME/registry/pkg/Cargo.toml')
        self.assertEqual(normalized['map'], ' object /src/target/app.o output /out/app.map')

    def test_sizes_vectors_and_padding(self):
        l, a = raw(LOADER), raw(APP)
        image = l + b'\xff' * (LOADER_SIZE-len(l)) + a
        self.assertEqual(r.validate_image(l, a, image), f'{zlib.crc32(image):08X}')
        for loader, app, combined in [(b'', a, image), (l, b'', image),
                (l, a, image[:-1]), (l, a, image[:64]+bytes(32704)+a),
                (l, raw(LOADER), image), (bytes(LOADER_SIZE+1), a, image),
                (l, raw(APP, APP_SIZE+1), image), (l, bytes(64), image)]:
            with self.assertRaises(ValueError):
                r.validate_image(loader, app, combined)
        # Outside the window, then inside it but 4-aligned.
        for sp in [VECTORS['SP_MAX'] + 8, VECTORS['STACK_START'] - 4]:
            bad = raw(APP, sp=sp)
            with self.assertRaises(ValueError, msg=hex(sp)):
                r.validate_image(l, bad, l + b'\xff' * (LOADER_SIZE-len(l)) + bad)

    def test_combine_refuses_missing_empty_and_oversize(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            for lsize, asize in [(0, 8), (8, 0), (LOADER_SIZE+1, 8), (8, APP_SIZE+1)]:
                (d/'l').write_bytes(bytes(lsize)); (d/'a').write_bytes(bytes(asize))
                result = subprocess.run([sys.executable, str(r.ROOT/'tools/combine-image.py'),
                                         str(d/'l'), str(d/'a'), str(d/'out')], capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse((d/'out').exists())
            (d/'a').unlink()
            self.assertNotEqual(subprocess.run([sys.executable, str(r.ROOT/'tools/combine-image.py'),
                str(d/'l'), str(d/'a'), str(d/'out')], capture_output=True).returncode, 0)

    def test_archive_rejects_unsafe_paths_and_missing_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            for names in [['../escape'], ['app.bin'], ['manifest.json', 'manifest.json']]:
                path = Path(tmp)/'bad.zip'
                with warnings.catch_warnings(), zipfile.ZipFile(path, 'w') as z:
                    warnings.simplefilter('ignore', UserWarning)
                    for name in names:
                        z.writestr(name, b'{}')
                with self.assertRaises((ValueError, KeyError)):
                    r.verify_archive(path, KEY, IV)

    def package(self, d, ota=None, extra=()):
        """A user zip of a minimal image, with `ota` in place of the .ota of it if given."""
        tree = d/'package'
        l, a = raw(LOADER), raw(APP)
        image = l + b'\xff' * (LOADER_SIZE-len(l)) + a
        files = {'loader.bin': l, 'app.bin': a,
                 'wrist-rs-1.2.3.ota': r.make_ota.pack(image, KEY, IV, (1, 2, 3)) if ota is None else ota,
                 **{n: b'x' for n in ['START-HERE.md', 'LICENSE', 'NOTICES.md', 'RELEASE-NOTES.md', *extra]},
                 **{'tools/' + n: b'x' for n in r.PACKAGED_TOOLS},
                 **{f'licenses/app/incised-text-0.1.0/Fonts/{f}': b'x' for f in r.FONT_LICENSES},
                 'licenses/app/wrist-imu-0.0.0/LICENSE-BOSCH': b'x'}
        for name, data in files.items():
            (tree/name).parent.mkdir(parents=True, exist_ok=True)
            (tree/name).write_bytes(data)
        manifest = {'version': '1.2.3', 'image_crc32': f'{zlib.crc32(image):08X}',
                    'round_trip_fingerprint': r.round_trip_fingerprint(l, KEY, IV),
                    'files': {'package/' + p.relative_to(tree).as_posix(): {'bytes': p.stat().st_size, 'sha256': r.sha(p)}
                              for p in sorted(tree.rglob('*')) if p.is_file()}}
        (tree/'manifest.json').write_text(json.dumps(manifest))
        (tree/'SHA256SUMS').write_text(''.join(f'{r.sha(p)}  {p.relative_to(tree).as_posix()}\n'
                                               for p in sorted(tree.rglob('*')) if p.is_file()))
        r.archive(tree, d/'wrist-rs-1.2.3.zip')
        return d/'wrist-rs-1.2.3.zip'

    def test_archive_carries_the_ota_of_its_image(self):
        with tempfile.TemporaryDirectory() as tmp:
            r.verify_archive(self.package(Path(tmp)), KEY, IV)
        l, a = raw(LOADER), raw(APP + 8)
        other = r.make_ota.pack(l + b'\xff' * (LOADER_SIZE-len(l)) + a, KEY, IV, (1, 2, 3))
        for ota, extra in [(other, ()), (b'', ()), (None, ['UnaWatch-Kernel_1.7.0.ota'])]:
            with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
                r.verify_archive(self.package(Path(tmp), ota, extra), KEY, IV)
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
            r.verify_archive(self.package(Path(tmp)), bytes(32), IV)

    def test_package_licenses_include_font_licences(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            for name in ['LICENSE-MIT', 'COPYRIGHT', 'README.md', 'Fonts/OFL-Poppins.txt', 'Fonts/FONTS.md',
                         'Fonts/Poppins-Regular.ttf', 'src/license.rs']:
                (d/name).parent.mkdir(parents=True, exist_ok=True); (d/name).write_text(name)
            self.assertEqual([p.as_posix() for p in r.package_licenses(d)],
                             ['COPYRIGHT', 'Fonts/OFL-Poppins.txt', 'LICENSE-MIT'])

    def test_licenses_follow_only_what_is_linked(self):
        def dep(pkg, *kinds):
            return {'pkg': pkg, 'dep_kinds': [{'kind': k, 'target': None} for k in kinds]}
        metadata = {
            'workspace_members': ['app', 'tool'],
            'packages': [{'id': i, 'name': i} for i in ['app', 'tool', 'path-crate', 'used', 'macro', 'test-only',
                                                         'build-only', 'both', 'tool-dep']],
            'resolve': {'nodes': [
                {'id': 'app', 'deps': [dep('path-crate', None), dep('test-only', 'dev'), dep('build-only', 'build'),
                                       dep('both', 'dev', None)]},
                {'id': 'path-crate', 'deps': [dep('used', None), dep('macro', None), dep('test-only', 'dev')]},
                {'id': 'tool', 'deps': [dep('tool-dep', None)]},
                *({'id': i, 'deps': []} for i in ['used', 'macro', 'test-only', 'build-only', 'both', 'tool-dep'])]}}
        self.assertEqual([p['name'] for p in r.linked_packages(metadata, ['app'])],
                         ['app', 'both', 'macro', 'path-crate', 'used'])
        with self.assertRaises(ValueError):
            r.linked_packages(metadata, ['used'])

    def test_the_loader_links_the_applications_embassy(self):
        linked = {label: {p['id'] for p in r.linked_packages(r.cargo_metadata(workspace, features), roots)
                          if p['name'].startswith(('embassy-', 'stm32-metapac'))}
                  for label, workspace, roots, features in r.LINKED}
        self.assertTrue(linked['loader'])
        self.assertEqual(linked['loader'] - linked['app'], set())

    def test_the_image_ships_its_font_licences(self):
        for label, workspace, roots, features in r.LINKED:
            if label == 'loader':
                continue
            metadata = r.cargo_metadata(workspace, features)
            incised = [p for p in r.linked_packages(metadata, roots) if p['name'] == 'incised-text']
            self.assertEqual(len(incised), 1)
            base = Path(incised[0]['manifest_path']).parent
            shipped = [p.as_posix() for p in r.package_licenses(base)]
            for font in r.FONT_LICENSES:
                self.assertIn('Fonts/' + font, shipped)

    def test_the_image_ships_the_imu_configuration_licence(self):
        metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--locked', '--format-version=1'],
                                                      cwd=r.ROOT/'apps/standalone-boot'))
        imu = [p for p in metadata['packages'] if p['name'] == 'wrist-imu']
        self.assertEqual(len(imu), 1)
        self.assertIn('LICENSE-BOSCH', [p.as_posix() for p in r.package_licenses(Path(imu[0]['manifest_path']).parent)])

    def test_tag_matches_app_versions(self):
        r.require_app_versions(r.app_version((r.ROOT/'apps/standalone-boot/Cargo.toml').read_text()))
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            for app, version in [('standalone-boot', '1.2.3'), ('wrist-loader', '1.2.3')]:
                (d/'apps'/app).mkdir(parents=True)
                (d/'apps'/app/'Cargo.toml').write_text(
                    f'[package]\nname = "{app}"\nversion = "{version}"\n\n[dependencies]\nx = {{ version = "9.9.9" }}\n')
            r.require_app_versions('1.2.3', d)
            r.require_app_versions('1.2.3-rc.1', d)
            for bad in ['1.2.4', '0.1.0']:
                with self.assertRaises(ValueError):
                    r.require_app_versions(bad, d)
            (d/'apps/wrist-loader/Cargo.toml').write_text('[package]\nname = "wrist-loader"\nversion = "1.2.2"\n')
            with self.assertRaises(ValueError):
                r.require_app_versions('1.2.3', d)
            (d/'apps/wrist-loader/Cargo.toml').write_text('[package]\nname = "wrist-loader"\n\n[dependencies]\nx = { version = "1.2.3" }\n')
            with self.assertRaises(ValueError):
                r.require_app_versions('1.2.3', d)

    def test_packaged_doc_links(self):
        text = ('[notes](NOTES.md) [guide](INSTALL.md#the-tools) [t](../tools/wrist-time.py) '
                '![x](images/logo.svg) [l](../LICENSE) [h](../HARDWARE.md#stop-modes) '
                '[s](../tools/extract_pinmap.py) [w](https://example.org/a.md) [a](#updating)')
        self.assertEqual(r.packaged_images(['![a](images/a.svg) <img src="images/b.svg" width="9">', 'x']),
                         ['images/a.svg', 'images/b.svg'])
        self.assertEqual(r.package_links(text, 'abc'),
                         '[notes](RELEASE-NOTES.md) [guide](START-HERE.md#the-tools) [t](tools/wrist-time.py) '
                         '![x](images/logo.svg) [l](LICENSE) '
                         '[h](https://github.com/tobymurray/wrist-rs/blob/abc/HARDWARE.md#stop-modes) '
                         '[s](https://github.com/tobymurray/wrist-rs/blob/abc/tools/extract_pinmap.py) '
                         '[w](https://example.org/a.md) [a](#updating)')
        self.assertEqual(r.package_links('[g](INSTALL.md#updating) [t](../tools/wrist-time.py) [w](https://example.org) [a](#x)',
                                         'abc', packaged=False),
                         '[g](https://github.com/tobymurray/wrist-rs/blob/abc/release/INSTALL.md#updating) '
                         '[t](https://github.com/tobymurray/wrist-rs/blob/abc/tools/wrist-time.py) [w](https://example.org) [a](#x)')
        root = Path(__file__).resolve().parent.parent
        texts = [r.package_links((root/'release'/src).read_text(), 'abc') for src in r.PACKAGED_DOCS]
        images = r.packaged_images(texts)
        self.assertEqual(images, ['images/install-ota.svg'])
        for image in images:
            self.assertTrue((root/'release'/image).is_file(), image)
        packaged = set(r.PACKAGED_DOCS.values()) | {'LICENSE'} | {'tools/' + t for t in r.PACKAGED_TOOLS} | set(images)
        for src, text in zip(r.PACKAGED_DOCS, texts):
            for link in r.re.findall(r'(?:\]\(|src=")([^)"#\s]+)', text):
                if not r.re.match(r'[a-z]+:', link):
                    self.assertIn(link, packaged, f'{src}: {link}')

    def test_the_tools_the_guide_runs_are_packaged(self):
        guide = (r.ROOT/'release/INSTALL.md').read_text()
        self.assertEqual(set(r.re.findall(r'tools/([\w.-]+)', guide)) - set(r.PACKAGED_TOOLS), set())

    def test_maximum_layout(self):
        l, a = raw(LOADER, LOADER_SIZE), raw(APP, APP_SIZE)
        r.validate_image(l, a, l+a)

    def test_the_tools_use_the_linker_layout(self):
        self.assertEqual(tool_constant('wrist-update.py', 'LOADER'), (LOADER, LOADER_SIZE))
        self.assertEqual(tool_constant('wrist-update.py', 'APPLICATION'), (APP, APP_SIZE))
        self.assertEqual(tool_constant('combine-image.py', 'LOADER_SIZE'), LOADER_SIZE)
        self.assertEqual(tool_constant('combine-image.py', 'IMAGE_MAX'), LOADER_SIZE + APP_SIZE)
        self.assertEqual(tool_constant('make-ota.py', 'LOADER'), (LOADER, LOADER_SIZE))

    def test_the_tools_find_the_console_by_its_usb_id(self):
        import wrist_port
        console = (r.ROOT/'apps/standalone-boot/src/console.rs').read_text()
        vid, pid = (int(re.search(rf'const USB_{n}: u16 = (0x[0-9A-Fa-f]+);', console)[1], 16) for n in ('VID', 'PID'))
        self.assertEqual((wrist_port.VID, wrist_port.PID), (vid, pid))
        rules = (r.ROOT/'tools/60-wrist-rs.rules').read_text()
        self.assertIn(f'ATTRS{{idVendor}}=="{vid:04x}", ATTRS{{idProduct}}=="{pid:04x}"', rules)
        self.assertIn(f'{vid:04x}:{pid:04x}', (r.ROOT/'release/INSTALL.md').read_text())
        self.assertIn(f'{vid:04X}:{pid:04X}', (r.ROOT/'HARDWARE.md').read_text())

    def test_the_tools_check_vectors_as_the_watch_does(self):
        for name in ('wrist-update.py', 'make-ota.py'):
            tool = ast.parse((r.ROOT/'tools'/name).read_text())
            scope = {'struct': struct, **{n: tool_constant(name, n) for n in ('SP_MIN', 'SP_MAX')}}
            exec(compile(ast.Module([n for n in tool.body if getattr(n, 'name', '') == 'vectors_ok'], []), name, 'exec'), scope)
            sp, end = VECTORS['STACK_START'], APP + APP_SIZE
            for vectors, ok in [((VECTORS['SP_MIN'], APP + 1), True), ((VECTORS['SP_MAX'], APP + 1), True),
                                ((VECTORS['SP_MIN'] - 1, APP + 1), False), ((VECTORS['SP_MAX'] + 1, APP + 1), False),
                                ((sp, end - 1), True), ((sp, end + 1), False), ((sp, APP - 1), False), ((sp, APP), False)]:
                self.assertEqual(scope['vectors_ok'](struct.pack('<II', *vectors), APP, APP_SIZE), ok, (name, [hex(v) for v in vectors]))

    def test_the_tools_carry_the_images_console_service(self):
        rust = lambda path, name: re.search(rf'const {name}: [^=]+= ([^;]+);', (r.ROOT/path).read_text())[1]
        ble = 'apps/standalone-boot/src/ble.rs'
        server = (r.ROOT/'crates/wrist-bluenrg2/src/wake/ble/server.rs').read_text()
        base = [int(b, 16) for b in re.findall(r'0x([0-9A-F]{2})', re.search(r'let mut b = \[([^\]]+)\];', server)[1])]
        # The console's service, then RX and TX, in the order the table declares them.
        _, *chars = re.findall(r'uuid: nus\((0x[0-9A-F]{2})\)', server)
        self.assertEqual(len(chars), 2)
        for name, last in zip(('RX', 'TX'), chars):
            b = base.copy()
            b[12] = int(last, 16)
            h = bytes(reversed(b)).hex()
            self.assertEqual(tool_constant('wrist_port.py', name), f'{h[:8]}-{h[8:12]}-{h[12:16]}-{h[16:20]}-{h[20:]}', name)
        self.assertEqual(tool_constant('wrist_port.py', 'TAG'), int(rust('crates/wrist-bluenrg2/src/wake.rs', 'TAG'), 16))
        self.assertEqual(tool_constant('wrist_port.py', 'SEQUENCES'), 0x100 - int(rust('crates/wrist-bluenrg2/src/wake.rs', 'TAG_BITS'), 16))
        default, header = (int(rust('crates/bluenrg2/src/lib.rs', n)) for n in ('ATT_DEFAULT_MTU', 'ATT_HEADER_LEN'))
        largest = int(rust('crates/wrist-ble/src/lib.rs', 'ATT_MAX_MTU'))
        self.assertEqual((tool_constant('wrist-ble.py', 'DEFAULT_MTU'), tool_constant('wrist-ble.py', 'ATT_HEADER')), (default, header))
        self.assertEqual(tool_constant('wrist-ble.py', 'VALUE_LEN'), largest - header)
        self.assertEqual(tool_constant('wrist-sync.py', 'MOST_ROOM'), largest - header)
        self.assertEqual(rust('crates/wrist-bluenrg2/src/wake/ble/server.rs', 'CONSOLE_VALUE_LEN'), 'wrist_ble::ATT_MAX_VALUE')
        self.assertEqual(rust('crates/wrist-ble/src/lib.rs', 'ATT_MAX_VALUE'), f'ATT_MAX_MTU - {header}')
        self.assertEqual(rust(ble, 'DEFAULT_MTU'), 'bluenrg2::ATT_DEFAULT_MTU')
        self.assertIn('pub type Payload = Bytes<ATT_MAX_VALUE>;', (r.ROOT/'crates/wrist-ble/src/lib.rs').read_text())

    def test_a_build_id_has_the_digits_the_crash_record_packs(self):
        crash = (r.ROOT/'crates/wrist-logic/src/crash.rs').read_text()
        digits = int(re.search(r'pub const BUILD_HASH_DIGITS: usize = (\d+);', crash)[1])
        self.assertEqual(r.firmware_build.BUILD_HASH_DIGITS, digits)
        self.assertEqual(tool_constant('wrist-crash.py', 'BUILD_HASH_DIGITS'), digits)
        self.assertIn(f'hash.get(..{digits})?', (r.ROOT/'apps/standalone-boot/build.rs').read_text())

    def test_wrist_frame_reads_the_face_s_dump(self):
        glass = (r.ROOT/'crates/wrist-display/src/glass.rs').read_text()
        for name, tool in [('WIDTH', 'W'), ('HEIGHT', 'H')]:
            self.assertEqual(tool_constant('wrist-frame.py', tool), int(re.search(rf'pub const {name}: u32 = (\d+);', glass)[1]), name)
        dump = (r.ROOT/'apps/standalone-boot/src/glass.rs').read_text()
        self.assertIn(f'" {tool_constant("wrist-frame.py", "FORMAT")} frame "', dump)

    def test_wrist_crash_py_hashes_as_the_crash_record(self):
        crash = (r.ROOT/'crates/wrist-logic/src/crash.rs').read_text()
        for name in ['FNV_OFFSET', 'FNV_PRIME']:
            value = int(re.search(rf'pub const {name}: u32 = 0x([0-9A-F_]+);', crash)[1].replace('_', ''), 16)
            self.assertEqual(tool_constant('wrist-crash.py', name), value, name)
        spec = importlib.util.spec_from_file_location('wrist_crash', r.ROOT/'tools/wrist-crash.py')
        tool = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(tool)
        pinned = re.search(r'fnv1a\(b"src/main.rs"\), 0x([0-9A-F_]+)\)', (r.ROOT/'crates/wrist-logic/tests/crash_record.rs').read_text())[1]
        self.assertEqual(tool.fnv1a(b'src/main.rs'), int(pinned.replace('_', ''), 16))


def git(d, *args, when=None):
    env = dict(os.environ, GIT_AUTHOR_DATE=f'@{when} +0000', GIT_COMMITTER_DATE=f'@{when} +0000') if when else None
    subprocess.run(['git', '-c', 'user.name=t', '-c', 'user.email=t@example.org', '-c', 'commit.gpgsign=false',
                    *args], cwd=d, env=env, check=True, capture_output=True)


class BuildId(unittest.TestCase):
    """The build ID names the binaries' inputs, so the gate's commit rebuilds the gated bytes."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.d = Path(self.tmp.name)
        files = {'release/build-inputs.txt': (r.ROOT/'release/build-inputs.txt').read_text(),
                 'apps/standalone-boot/src/main.rs': 'fn main() {}\n', 'apps/wrist-loader/LAYOUT.md': 'map\n',
                 'crates/wrist-display/src/glass.rs': '\n', 'crates/wrist-display/tests/face.rs': '\n',
                 'rust-toolchain.toml': '[toolchain]\n', 'release/gate.json': '{}\n', 'release/GATE.md': 'gate\n',
                 'README.md': 'readme\n', 'site/index.html': '<p>\n', '.github/workflows/firmware.yml': 'on: push\n',
                 'tools/release-build.py': '\n', 'tools/firmware_build.py': '\n'}
        for name, text in files.items():
            (self.d/name).parent.mkdir(parents=True, exist_ok=True)
            (self.d/name).write_text(text)
        git(self.d, 'init', '-q')
        git(self.d, 'add', '.')
        git(self.d, 'commit', '-qm', 'base', when=1000)

    def tearDown(self):
        self.tmp.cleanup()

    def commit(self, name, text, when):
        (self.d/name).write_text(text)
        git(self.d, 'commit', '-qam', name, when=when)

    def epoch(self):
        return r.firmware_build.environment({}, '', self.d)['SOURCE_DATE_EPOCH']

    def test_other_commits_keep_it(self):
        base = r.firmware_build.build_id(self.d)
        self.assertRegex(base, r'^[0-9a-f]{12}$')
        for when, name in enumerate(['release/gate.json', 'release/GATE.md', 'README.md', 'site/index.html',
                                     'apps/wrist-loader/LAYOUT.md', 'crates/wrist-display/tests/face.rs',
                                     '.github/workflows/firmware.yml', 'tools/release-build.py'], 2000):
            self.commit(name, 'changed\n', when)
            self.assertEqual(r.firmware_build.build_id(self.d), base, name)
        self.assertEqual(self.epoch(), '1000')

    def test_inputs_change_it(self):
        seen = {r.firmware_build.build_id(self.d)}
        for when, name in enumerate(['apps/standalone-boot/src/main.rs', 'crates/wrist-display/src/glass.rs',
                                     'rust-toolchain.toml', 'tools/firmware_build.py'], 2000):
            self.commit(name, 'changed\n', when)
            seen.add(r.firmware_build.build_id(self.d))
            self.assertEqual(self.epoch(), str(when))
        self.assertEqual(len(seen), 5)

    def test_uncommitted_inputs_are_dirty(self):
        base = r.firmware_build.build_id(self.d)
        (self.d/'README.md').write_text('edited\n')
        (self.d/'site/new.html').write_text('\n')
        self.assertEqual(r.firmware_build.build_id(self.d), base)
        seen = {base}
        (self.d/'crates/wrist-display/src/new.rs').write_text('\n')
        seen.add(r.firmware_build.build_id(self.d))
        (self.d/'crates/wrist-display/src/new.rs').unlink()
        main = self.d/'apps/standalone-boot/src/main.rs'
        main.write_text('fn main() { loop {} }\n')
        seen.add(r.firmware_build.build_id(self.d))
        main.write_text('fn main() { loop { break } }\n')
        seen.add(r.firmware_build.build_id(self.d))
        main.unlink()
        seen.add(r.firmware_build.build_id(self.d))
        git(self.d, 'checkout', '--', '.')
        self.assertEqual(r.firmware_build.build_id(self.d), base)
        self.assertEqual(len(seen), 5)
        self.assertTrue(all(i.endswith('-dirty') for i in seen - {base}), seen)

    def test_an_uncommitted_tree_is_hashed_as_it_stands(self):
        """Two trees that differ by an edit have different IDs; the same edit gives the same one."""
        main = self.d/'apps/standalone-boot/src/main.rs'
        main.write_text('fn main() { loop {} }\n')
        dirty = r.firmware_build.build_id(self.d)
        self.commit('apps/standalone-boot/src/main.rs', 'fn main() { loop {} }\n', 2000)
        clean = r.firmware_build.build_id(self.d)
        git(self.d, 'reset', '-q', '--hard', 'HEAD~1')
        main.write_text('fn main() { loop {} }\n')
        self.assertEqual(r.firmware_build.build_id(self.d), dirty)
        self.assertNotEqual(dirty, clean + '-dirty')
        # Staged, still uncommitted.
        git(self.d, 'add', 'apps/standalone-boot/src/main.rs')
        staged = r.firmware_build.build_id(self.d)
        self.assertTrue(staged.endswith('-dirty'))

    def test_matches_git_alone(self):
        """The computation build.rs repeats, with git alone."""
        specs = r.firmware_build.inputs(self.d)
        listing = subprocess.check_output(['git', 'ls-files', '-s', '-z', '--', *specs], cwd=self.d)
        digest = subprocess.check_output(['git', 'hash-object', '--stdin'], cwd=self.d, input=listing).decode()
        self.assertEqual(r.firmware_build.build_id(self.d), digest[:12])

    def test_build_rs_pins_what_the_recipe_builds(self):
        """build.rs marks a build whose target or opt-level is not the recipe's; its copies agree."""
        app = r.ROOT/'apps/standalone-boot'
        build_rs = (app/'build.rs').read_text()
        pin = lambda name: re.search(rf'(?m)^const {name}: &str = "([^"]*)";$', build_rs)[1]
        config = (app/'.cargo/config.toml').read_text()
        self.assertEqual(re.search(r'(?ms)^\[build\]$.*?^target = "([^"]*)"$', config)[1], pin('TARGET'))
        self.assertEqual(pin('TARGET'), r.CONFIG['target'])
        profile = re.search(r'(?ms)^\[profile\.release\]$(.*?)^\[', (app/'Cargo.toml').read_text())[1]
        self.assertEqual(re.search(r'(?m)^opt-level = "([^"]*)"$', profile)[1], pin('OPT_LEVEL'))
        # The features are read from toolchain.json, not copied.
        self.assertIn('release/toolchain.json', build_rs)
        self.assertNotRegex(build_rs, r'(?m)^const \w*FEATURES')
        self.assertEqual(r.firmware_build.app_features(), sorted(r.CONFIG['app_features']))
        self.assertEqual(r.firmware_build.feature_args('wrist-loader'), [])

    def test_the_root_cargo_config_sets_only_the_test_profile(self):
        """Cargo merges it into the apps' configuration, and the build ID does not cover it."""
        self.assertRegex((r.ROOT/'.cargo/config.toml').read_text(),
                         r'\A(#.*\n)*\[profile\.test\]\n([\w-]+ = .*\n)*\Z')


class BuildImage(unittest.TestCase):
    """CI and a local build run the recipe the same way, in the image toolchain.json pins."""

    @classmethod
    def setUpClass(cls):
        spec = importlib.util.spec_from_file_location('release_docker', Path(__file__).with_name('release-docker.py'))
        cls.d = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.d)

    def test_toolchain_json(self):
        self.assertEqual(r.CONFIG['build_image'].split('@')[0], 'ghcr.io/tobymurray/wrist-rs-build')
        self.assertEqual(self.d.kernel_repository(r.CONFIG), 'UNAWatch/una-kernel-public')
        self.assertEqual(self.d.kernel_repository({'kernel_url': 'https://github.com/tobymurray/una-kernel-public.git'}),
                         'tobymurray/una-kernel-public')
        with self.assertRaises(ValueError):
            self.d.kernel_repository({'kernel_url': 'https://example.org/una-kernel-public'})
        dockerfile = (r.ROOT/'release/Dockerfile').read_text()
        for pin in [f'--default-toolchain {r.CONFIG["stable"]} ', f'--target {r.CONFIG["target"]}',
                    f'toolchain install {r.CONFIG["nightly"]} ']:
            self.assertIn(pin, dockerfile)
        self.assertRegex(dockerfile, r'(?m)^FROM \S+@sha256:[0-9a-f]{64}$')

    def test_the_checkout_builds_with_the_recipe_s_compiler(self):
        pinned = (r.ROOT/'rust-toolchain.toml').read_text()
        self.assertEqual(re.findall(r'(?m)^channel = "([^"]+)"$', pinned), [r.CONFIG['stable']])
        self.assertEqual(re.findall(r'(?m)^targets = \["([^"]+)"\]$', pinned), [r.CONFIG['target']])

    def test_placeholder_refused(self):
        digest = 'ghcr.io/tobymurray/wrist-rs-build@sha256:' + '0123456789abcdef' * 4
        self.assertEqual(self.d.pinned_image({'build_image': digest}), digest)
        for bad in ['', 'ghcr.io/tobymurray/wrist-rs-build@sha256:UNPUBLISHED', 'ghcr.io/tobymurray/wrist-rs-build:latest',
                    'wrist-rs-build:local', digest[:-1], digest + ' ']:
            with self.assertRaises(ValueError):
                self.d.pinned_image({'build_image': bad})
        pins = subprocess.run([sys.executable, str(r.ROOT/'tools/release-docker.py'), '--pins'],
                              capture_output=True, text=True)
        try:
            image = self.d.pinned_image(r.CONFIG)
        except ValueError:
            self.assertNotEqual(pins.returncode, 0)
            self.assertIn('toolchain.yml', pins.stderr)
            self.assertEqual(pins.stdout, '')
        else:
            self.assertEqual(pins.stdout.splitlines(), [f'build_image={image}', 'kernel_repository=UNAWatch/una-kernel-public',
                                                        f'kernel_commit={r.CONFIG["kernel_commit"]}'])

    def test_ci_runs_the_local_command(self):
        workflow = (r.ROOT/'.github/workflows/firmware.yml').read_text()
        self.assertNotIn('docker ', workflow)
        self.assertIn('release-docker.py --pins', workflow)
        self.assertIn('release-docker.py --kernel "$PWD/kernel" --out "$RUNNER_TEMP/firmware" --version "$version" \\\n'
                      '            --cargo-home "$PWD/cargo-home" "${extra[@]}"\n', workflow)
        # Only a pull request leaves the checks to the workflow's own jobs.
        self.assertIn('if [ "$EVENT" = pull_request ]; then extra=(--skip-checks); fi\n', workflow)
        image = 'ghcr.io/tobymurray/wrist-rs-build@sha256:' + 'ab' * 32
        argv = self.d.command(image, Path('/w/kernel'), Path('/runner/temp/firmware'), ['--version', '1.2.3'],
                              image, 1001, 118, root=Path('/w/source'))
        self.assertEqual(argv, [
            'docker', 'run', '--rm', '--platform', 'linux/amd64', '--user', '1001:118',
            '--env', 'HOME=/tmp', '--env', 'CARGO_HOME=/tmp/wrist-rs-cargo', '--workdir', '/src', '--entrypoint', 'bash',
            '-v', '/w/source:/src', '-v', '/w/kernel:/kernel:ro', '-v', '/runner/temp:/stage', image, '-c', self.d.SCRIPT, '--',
            '--kernel', '/kernel', '--out', '/stage/firmware', '--container-id', image, '--version', '1.2.3'])
        # A kept CARGO_HOME is mounted where a new one would be, so the recorded paths are the same.
        kept = self.d.command(image, Path('/w/kernel'), Path('/runner/temp/firmware'), ['--version', '1.2.3'],
                              image, 1001, 118, root=Path('/w/source'), cargo_home=Path('/w/cargo-home'))
        self.assertEqual(kept, argv[:argv.index(image)] + ['-v', '/w/cargo-home:/tmp/wrist-rs-cargo']
                         + argv[argv.index(image):])
        self.assertIn('umask 022;', self.d.SCRIPT)
        self.assertTrue(self.d.SCRIPT.endswith('exec python3 tools/release-build.py "$@"'))

    def test_paths_remapped(self):
        flags = r.firmware_build.environment({'CARGO_HOME': '/tmp/wrist-rs-cargo', 'RUSTUP_HOME': '/opt/rustup'},
                                             'x')['RUSTFLAGS'].split()
        self.assertEqual(flags, [f'--remap-path-prefix={Path.home()}=/builder', '--remap-path-prefix=/tmp/wrist-rs-cargo=/cargo_home',
                                 '--remap-path-prefix=/opt/rustup=/rustup_home', f'--remap-path-prefix={r.ROOT}=/src'])


GATE = {'hardware_install_numbers': [1], 'round_trip_validated': True,
        'license_distribution_approved': True, 'notices_reviewed': True, 'github_candidate_run_verified': True,
        'image_crc32': '0A1B2C3D', 'round_trip_release': '1.2.2', 'round_trip_fingerprint': 'f' * 64}


class GatedImage(unittest.TestCase):
    """A release is the image the gate installed: its CRC is gate.json's."""

    def test_recipe(self):
        fp = 'f' * 64
        self.assertEqual(r.gate_open(GATE, '0A1B2C3D', fp), [])
        self.assertEqual(r.gate_open(GATE, '0A1B2C3E', fp), ['image CRC 0A1B2C3E is not the gated 0A1B2C3D'])
        for crc in ['', None]:
            self.assertEqual(r.gate_open(dict(GATE, image_crc32=crc), '0A1B2C3D', fp), ['no gated image CRC'])
        self.assertTrue(r.gate_open(dict(GATE, notices_reviewed=False), '0A1B2C3D', fp))
        self.assertEqual(len(r.gate_open(GATE, '0A1B2C3D', 'e' * 64)), 1)
        self.assertEqual(r.gate_open(dict(GATE, round_trip_fingerprint=''), '0A1B2C3D', fp),
                         ['no round-trip fingerprint'])
        gate = json.loads((r.ROOT/'release/gate.json').read_text())
        self.assertIn('image_crc32', gate)
        self.assertEqual(len(gate['round_trip_fingerprint']), 64)

    def test_round_trip_fingerprint_names_the_loader_and_the_packing(self):
        loader = raw(LOADER)
        fp = r.round_trip_fingerprint(loader, KEY, IV)
        self.assertEqual(r.round_trip_fingerprint(loader, KEY, IV), fp)
        self.assertNotEqual(r.round_trip_fingerprint(loader + b'\0', KEY, IV), fp)
        self.assertNotEqual(r.round_trip_fingerprint(loader, bytes(32), IV), fp)
        # A packer that pads differently changes it too.
        long = raw(LOADER, 528)
        packed = r.round_trip_fingerprint(long, KEY, IV)
        with mock.patch.object(r.make_ota, 'pad', lambda image: image + bytes(-len(image) % 16)):
            self.assertNotEqual(r.round_trip_fingerprint(long, KEY, IV), packed)

    def publish(self, gate, crc, fingerprint='f' * 64):
        """Run firmware.yml's publish checks on one archive built with `crc`; True when they pass."""
        workflow = (r.ROOT/'.github/workflows/firmware.yml').read_text()
        job = workflow[workflow.index('\n  publish:'):]
        scripts = re.findall(r"python3 - <<'PY'\n(.*?)\n *PY\n", job, re.S)
        self.assertEqual(len(scripts), 2)
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            (d/'release').mkdir(); (d/'assets').mkdir()
            (d/'release/gate.json').write_text(json.dumps(gate))
            manifest = {'release_ready': True, 'checks_skipped': False, 'dirty': False, 'source_commit': 'abc',
                        'version': '1.2.3', 'image_crc32': crc, 'round_trip_fingerprint': fingerprint}
            with zipfile.ZipFile(d/'assets/wrist-rs-1.2.3.zip', 'w') as z:
                z.writestr('manifest.json', json.dumps(manifest))
            env = dict(os.environ, SOURCE_SHA='abc', RELEASE_TAG='v1.2.3')
            return all(subprocess.run([sys.executable, '-c', textwrap.dedent(s)], cwd=d, env=env,
                                      capture_output=True).returncode == 0 for s in scripts)

    def test_publish_job(self):
        self.assertTrue(self.publish(GATE, '0A1B2C3D'))
        self.assertFalse(self.publish(GATE, '0A1B2C3E'))
        self.assertFalse(self.publish(dict(GATE, image_crc32=''), '0A1B2C3D'))
        self.assertFalse(self.publish(dict(GATE, image_crc32=''), ''))
        self.assertFalse(self.publish(GATE, '0A1B2C3D', 'e' * 64))


spec = importlib.util.spec_from_file_location('gate', Path(__file__).with_name('gate.py'))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

class GateScript(unittest.TestCase):
    """tools/gate.py's reading of the watch's output, and its drive work."""

    def test_glances(self):
        self.assertEqual(gate.glances(), ['sensor', 'alarms', 'battery'])

    def test_a_damaged_copy_fails_the_payload_crc(self):
        l, a = raw(LOADER), raw(APP)
        ota = r.make_ota.pack(l + b'\xff' * (LOADER_SIZE-len(l)) + a, KEY, IV, (1, 2, 3))
        bad = gate.damaged(ota)
        self.assertEqual(len(bad), len(ota))
        self.assertEqual(bad[:64], ota[:64])
        with self.assertRaisesRegex(ValueError, 'payload CRC'):
            r.make_ota.unpack(bad, KEY, IV)

    def test_only_the_watchs_drive_is_mounted(self):
        def disk(tran, *parts):
            return {'path': '/dev/x', 'label': None, 'mountpoint': None, 'type': 'disk', 'tran': tran,
                    'children': [{'path': p, 'label': label, 'mountpoint': at, 'type': 'part', 'tran': None}
                                 for p, label, at in parts]}
        tree = {'blockdevices': [
            disk('usb', ('/dev/sda1', 'UNA WATCH', None)),
            disk('usb', ('/dev/sdb1', 'UNA BOOT', None), ('/dev/sdb2', 'UNA BOOT', '/run/media/u/UNA BOOT')),
            disk('usb', ('/dev/sdc1', 'BACKUP', None)),
            disk('nvme', ('/dev/nvme0n1p1', 'UNA WATCH', None), ('/dev/nvme0n1p2', None, None)),
            {'path': '/dev/sdd', 'label': 'WRIST-RS', 'mountpoint': None, 'type': 'disk', 'tran': 'usb'},
            {'path': '/dev/loop0', 'type': 'loop', 'tran': None}]}
        self.assertEqual(gate.unmounted_parts(tree), [
            ('/dev/sda1', 'UNA WATCH', True), ('/dev/sdb1', 'UNA BOOT', True),
            ('/dev/sdc1', 'BACKUP', False), ('/dev/nvme0n1p1', 'UNA WATCH', False),
            ('/dev/sdd', 'WRIST-RS', True)])

    def test_version_names_the_build_and_the_app_bin(self):
        with tempfile.TemporaryDirectory() as d:
            g = gate.Gate(argparse.Namespace())
            g.log = lambda text: None
            g.pkg = Path(d)
            (g.pkg/'app.bin').write_bytes(b'\x00' * 64)
            crc = f'{zlib.crc32(bytes(64)):08X}'
            for build, line, ok in [('20b5b6c11988', f'build 20b5b6c11988 crc {crc}', True),
                                    ('20b5b6c11988', f'build 20b5b6c11988-dirty crc {crc}', False),
                                    ('20b5b6c11988', 'build 20b5b6c11988 crc 00000000', False),
                                    ('20b5b6c11988', 'build 20b5b6c11988', False)]:
                g.booted = lambda: f'[boot] state boot\n[usb] standalone-boot 0.3.0 {line}\n'
                self.assertEqual(g.version_is(4, build), ok, line)

    CLOCK = '  calendar set; shadow registers synchronised: 2026-12-31 {}  (weekday 4, 1 = Monday)'
    ARMED = '[glass] executor-latency probe armed for 30 s (10 ms wakes); `page` reads it\n' + CLOCK.format('11:59:51')
    PAGE = ('[glass] page face\n'
            '[glass] longest compose 0.7 ms, render 3.3 ms; executor late by at most 2.4 ms at 306374 ms, over 5 ms 0 times\n'
            '[glass] latency probe ran 20 s since the last `page`; armed until 310000 ms\n' + CLOCK.format('12:00:11'))
    FACE = '[set] face {}, default rail, of rail horizon swiss; battery 0 uA'
    SWISS = FACE.format('swiss') + '\n[rtc] set; running from LSE\n[glass] page face'
    ALARMS = '[alarm] 07:00 on, weekdays; rings in 7 h 25 min\n[alarm] 12:00 off, once\n[alarm] checked to 2026-12-31 11:40:00 (BKP4R 00B4F2BC)'
    ZONE = '[rtc] set; running from LSE\n[rtc] zone -05:00, 2 change(s) kept'
    TURN = ['set face swiss;time set 2026-12-31 11:59:45;page', 'page lag 30;time', 'page;time', 'wrist-time.py', 'set face horizon']

    def test_the_face_worn_and_the_executors_lateness(self):
        text = '[set] max-heart 190, default 190, of 150 155; battery 0 uA\n' + self.FACE.format('swiss')
        self.assertEqual((gate.face_worn(text), gate.lateness(self.PAGE)), ('swiss', (2.4, 0)))
        self.assertEqual((gate.face_worn('[set] usage'), gate.lateness('[glass] page face')), (None, None))
        self.assertTrue(gate.noon_free(self.ALARMS))
        for was, now in [('12:00 off', '12:00 on'), ('(BKP4R 00B4F2BC)', '(BKP4R 00B4F2BC); ringing'), (' (BKP4R', ', one missed and not yet seen (BKP4R'),
                         ('(BKP4R 00B4F2BC)', 'alarm A matched')]:
            self.assertFalse(gate.noon_free(self.ALARMS.replace(was, now)), now)
        self.assertTrue(gate.turned_noon(self.SWISS, self.ARMED, self.PAGE))
        for was, now in [('face swiss', 'face rail'), ('page face', 'page battery'), ('[glass]', '[alarm] ringing\n[glass]')]:
            self.assertFalse(gate.turned_noon(self.SWISS.replace(was, now), self.ARMED, self.PAGE), now)
        for was, now in [('probe armed', 'usage'), ('11:59:51', '12:00:01'), ('11:59:51', '10:59:56')]:
            self.assertFalse(gate.turned_noon(self.SWISS, self.ARMED.replace(was, now), self.PAGE), now)
        for was, now in [('12:00:11', '11:59:58'), ('12:00:11', '12:01:02'), ('page face', 'page alarms'), ('armed until 310000 ms', 'off since 310000 ms')]:
            self.assertFalse(gate.turned_noon(self.SWISS, self.ARMED, self.PAGE.replace(was, now)), now)

    def step7(self, stop=None, tool=None, **answers):
        """Step 7 up to `page bus`: the commands sent and tools run, in order, and the checks failed. `stop` is raised
        by the wait, or by the command or tool of that name."""
        g = gate.Gate(argparse.Namespace())
        done, failed = [], []
        g.log = g.save = g.ask = lambda *a: None
        g.check = lambda step, ok, what: ok or failed.append(what)
        answers = {'set': self.FACE.format('horizon'), 'alarm': self.ALARMS, self.TURN[0]: self.SWISS,
                   self.TURN[1]: self.ARMED, self.TURN[2]: self.PAGE, self.TURN[4]: self.FACE.format('horizon')} | answers

        def run(what, *a, **k):
            if what == 'page bus':
                raise StopIteration
            done.append(what)
            if what == stop:
                raise KeyboardInterrupt
            return (0, self.ZONE if tool is None else tool) if what.endswith('.py') else answers.get(what, '')
        g.cmd = g.tool = run
        with mock.patch.object(gate.time, 'sleep', side_effect=KeyboardInterrupt if stop == 'wait' else None), \
                mock.patch.object(gate.time, 'strftime', return_value='2026-12-31'):
            with self.assertRaises(KeyboardInterrupt if stop else StopIteration):
                g.step7()
        return done[1:], failed

    def test_step_7_turns_noon_on_the_swiss_face(self):
        self.assertEqual(self.step7(), (['set', 'alarm', *self.TURN], []))
        probe = 'the Swiss face was worn and the probe running as 12:00 came'
        for answers, fails in [({self.TURN[0]: '[set] usage: set'}, [probe]),
                               ({self.TURN[1]: self.ARMED.replace('11:59:51', '12:00:01')}, [probe]),
                               ({self.TURN[2]: self.PAGE.replace('2.4 ms', '5.1 ms')}, ['executor late by at most 5.1 ms, over 5 ms 0 times']),
                               ({self.TURN[2]: self.PAGE.replace('5 ms 0 times', '5 ms 1 times')}, ['executor late by at most 2.4 ms, over 5 ms 1 times']),
                               ({self.TURN[2]: self.PAGE.replace('executor late', 'late')}, ['executor late by at most ? ms']),
                               ({self.TURN[4]: self.FACE.format('rail')}, ['the face put back to horizon'])]:
            self.assertEqual(self.step7(**answers), (['set', 'alarm', *self.TURN], fails), answers)
        for tool in ['[rtc] set; running from LSE', '[rtc] zone -05:00, 2 change(s) kept']:
            self.assertEqual(self.step7(tool=tool)[1], ['the clock and the zone put back with wrist-time.py'])

    def test_step_7_leaves_the_watch_alone_unless_it_can_put_it_back(self):
        unread = ['the face worn is read, and no alarm is on at 12:00, ringing or missed']
        self.assertEqual(self.step7(set=''), (['set'], unread))
        for alarms in ['', self.ALARMS.replace('12:00 off', '12:00 on')]:
            self.assertEqual(self.step7(alarm=alarms), (['set', 'alarm'], unread))

    def test_step_7_puts_the_clock_and_the_face_back_when_stopped(self):
        self.assertEqual(self.step7(stop='wait')[0], ['set', 'alarm', *self.TURN[:2], *self.TURN[3:]])
        self.assertEqual(self.step7(stop=self.TURN[0])[0], ['set', 'alarm', self.TURN[0], *self.TURN[3:]])
        self.assertEqual(self.step7(stop='wrist-time.py')[0], ['set', 'alarm', *self.TURN])

    def test_wake_rate(self):
        power = ('[power] last on battery: 11 min, mean -560 uA over 12 readings\n'
                 '[sleep] policy=auto input=external stop1_wakes=0 stop2_wakes=432 stop_ms=705028')
        self.assertAlmostEqual(gate.wake_rate(power, 'stop2_wakes=0'), 432 / 11)
        # Wakes from before the stretch, as section E's update on battery leaves, don't count.
        self.assertAlmostEqual(gate.wake_rate(power.replace('=432', '=5827'), 'stop2_wakes=5395'), 432 / 11)
        self.assertIsNone(gate.wake_rate(power, ''))
        self.assertIsNone(gate.wake_rate('[power] no stretch on battery finished since boot', 'stop2_wakes=0'))

    def test_park_bits(self):
        bits = gate.register_bits()
        self.assertEqual(bits['RCC_AHB2ENR1_SDMMC1EN'], 1 << 27)
        report = ('PWR_CR2 = 0x00FF1670\nPWR_CR4 = 0x0FFF7DFF\nICACHE_CR   = 0x00000005\n'
                  'RCC_AHB1ENR = 0xC0201101\nRCC_AHB2ENR1= 0xC000C3FF\n')
        self.assertTrue(all(ok for ok, _ in gate.park_checks(report)))
        self.assertEqual([w for ok, w in gate.park_checks(report.replace('C000C3FF', 'C800C3FF')) if not ok],
                         ['RCC_AHB2ENR1_SDMMC1EN clear'])
        self.assertEqual([w for ok, w in gate.park_checks(report.replace('C0201101', 'D0201101')) if not ok],
                         ['RCC_AHB1ENR_BKPSRAMEN clear'])
        self.assertEqual([w for ok, w in gate.park_checks(report.replace('00FF1670', '00FF1600')) if not ok],
                         ['PWR_CR2 holds the SRAM bits'])
        sram3_on = report.replace('00FF1670', '00001670').replace('0FFF7DFF', '0FFF01FF')
        self.assertEqual([w for ok, w in gate.park_checks(sram3_on) if not ok],
                         ['PWR_CR2 holds the SRAM bits', 'PWR_CR4 holds the SRAM bits'])
        staging_on = report.replace('0FFF7DFF', '0FFF7C3F')
        self.assertEqual([w for ok, w in gate.park_checks(staging_on) if not ok], ['PWR_CR4 holds the SRAM bits'])

    def test_presses(self):
        log = ('[button] short press Down: face lit for 3 s\n[page] battery\n'
               "[button] short press Back: the console's light off\n")
        self.assertRegex(log, gate.press('Down', '[page] battery'))
        self.assertRegex(log, gate.press('Back', "the console's light off"))
        self.assertNotRegex(log, gate.press('Up', '[page] battery'))
        self.assertNotRegex('[button] injected short press Down: face lit for 3 s\n[page] battery\n',
                            gate.press('Down', '[page] battery'))

    def test_steps(self):
        self.assertEqual(gate.steps('4-6,11'), {4, 5, 6, 11})
        self.assertEqual(gate.run_order(gate.steps('1-28')), [4, 5, 6, 7, 8, 12, *range(13, 29), 9, 10, 11])
        self.assertEqual(gate.run_order(gate.steps('9-11')), [9, 10, 11])

    def test_modules(self):
        # 0.3.1's gate, step 7.
        text = ('[mod] view I2C1: older label "view_LS012-1_3": LS012 rev 1_3; expects LS012: expected (22155 us); drives the panel (lcd.rs)\n'
                '[mod] link1 I2C3: MI v1 BLUENRG2 rev 1.3, no serial; expects BLUENRG2: expected (21972 us); drives nothing\n'
                '[mod] link2 I2C4: MI v1 AG3335M rev 1.2, no serial; expects AG3335M: expected (6195 us); drives the IMU\n')
        self.assertTrue(all(ok for ok, _ in gate.module_checks(text)))
        other = text.replace('expects AG3335M: expected', 'expects AG3335M: another module')
        self.assertEqual([w for ok, w in gate.module_checks(other) if not ok], ['link2 record expected'])
        self.assertEqual([w for ok, w in gate.module_checks(text.split('\n', 1)[1]) if not ok], ['view record expected'])

    def test_handoff_reset_flags(self):
        # 0.3.1's gate, step 8, after the Back hold: the handoff's RCC_CSR, then the image's.
        report = ('-- RCC at handoff, before this image touched it --\nRCC_CR      = 0x00003035\n'
                  'RCC_CSR     = 0x14004400\n-- RCC now --\nRCC_CSR     = 0x00004400\n')
        self.assertEqual(gate.handoff_reset_flags(report), ['SFT', 'PIN'])
        self.assertEqual(gate.handoff_reset_flags(report.replace('0x14004400', '0x34004400')), ['IWDG', 'SFT', 'PIN'])
        self.assertIsNone(gate.handoff_reset_flags('-- RCC now --\nRCC_CSR     = 0x00004400\n'))

    def test_haptic(self):
        pin = '     HAPTIC_RST_N (PF2) low, output: the haptic driver in reset between patterns\n'
        self.assertEqual(gate.haptic_pin(pin), ('low', True))
        self.assertEqual(gate.haptic_pin(pin.replace('low, output', 'high, NOT an output')), ('high', False))
        self.assertIsNone(gate.haptic_pin('[step] park\n'))
        self.assertEqual(gate.haptic_pin_check(pin)[0], True)
        self.assertEqual(gate.haptic_pin_check(pin.replace('low, output', 'low, NOT an output')),
                         (False, 'HAPTIC_RST_N (PF2) low, an output: the haptic driver in reset (read low, NOT an output)'))
        self.assertIn('(read no PF2 line)', gate.haptic_pin_check('[step] park\n')[1])
        probe = ('[haptic] played 2, stopped 1, failed 0; full scale 2698 mV, ERM open loop; last bring-up at 139 s\n'
                 '[haptic] last error: none\n'
                 + pin +
                 '[haptic] probe: CHIP_ID 13 (DRV2625 rev 3), 07=40, 08=40, 1F=7B, 20=7D, STATUS 00; PF2 low\n')
        self.assertTrue(all(ok for ok, _ in gate.haptic_probe(probe)))
        self.assertEqual([w for ok, w in gate.haptic_probe(probe.replace('1F=7B', '1F=89(wrote 7B)')) if not ok],
                         ['probe: each register reads back as written'])
        failed = '[haptic] probe: CHIP_ID --, 07=--, 08=--, 1F=--, 20=--; failed at chip ID: no ACK; PF2 low\n'
        self.assertEqual([w for ok, w in gate.haptic_probe(failed) if not ok],
                         ['probe: CHIP_ID 13, a DRV2625', 'probe: each register reads back as written',
                          'probe: no failure, PF2 low after'])
        self.assertFalse(any(ok for ok, _ in gate.haptic_probe('[haptic] a pattern is playing; the probe follows it\n')))
        stopped = '[haptic] stopping\n[haptic] alarm stopped after 4018 ms, VDD 4853 mV; PF2 low\n'
        self.assertEqual(gate.haptic_stopped(stopped), 4018)
        # Rung out before the stop, or a tap: not what the step asks.
        self.assertIsNone(gate.haptic_stopped('[haptic] nothing playing\n'
                                              '[haptic] alarm played in 59549 ms, VDD 4853 mV, STATUS 08; PF2 low\n'))
        self.assertIsNone(gate.haptic_stopped('[haptic] tap played in 48 ms, VDD 4941 mV, STATUS 08; PF2 low\n'))

    def test_alarm(self):
        answer = '[alarm] 19:41 on, once; rings in 2 min\n'
        self.assertTrue(gate.alarm_set(answer, '19:41'))
        self.assertTrue(gate.alarm_set(answer.replace('2 min', '3 min'), '19:41'))
        self.assertFalse(gate.alarm_set(answer, '19:42'))
        self.assertFalse(gate.alarm_set(answer.replace('2 min', '23 h 59 min'), '19:41'))
        self.assertFalse(gate.alarm_set('[alarm] usage: alarm [HH:MM [once|daily|weekdays|weekends]|on HH:MM|off [HH:MM]|del HH:MM|test|wake-test <s>] (24-hour, local)\n', '19:41'))
        before = ('[alarm] 09:08 on, once; rings in 2 min\n'
                  '[alarm] alarm A armed for 09:08, RTC interrupt on; 0 RTC interrupts this boot\n')
        after = ('[alarm] 09:08 off, once\n'
                 '[alarm] alarm A off, RTC interrupt on; 1 RTC interrupts this boot\n'
                 '[crash] no retained failure\n')
        self.assertEqual(gate.rtc_interrupts(before), 0)
        self.assertEqual(gate.rtc_interrupts(after), 1)
        self.assertTrue(all(ok for ok, _ in gate.alarm_rang(before, after, '09:08')))
        unrung = after.replace('off, once', 'on, once').replace('; 1 RTC', '; 0 RTC')
        self.assertEqual([w for ok, w in gate.alarm_rang(before, unrung, '09:08') if not ok],
                         ['alarm 09:08 turned off by its ring', 'RTC interrupts this boot 0 before, 0 after'])
        self.assertFalse(gate.alarm_rang(before, after.replace('no retained failure', 'panic line=126'), '09:08')[2][0])
        self.assertFalse(all(ok for ok, _ in gate.alarm_rang('', after, '09:08')))

    def test_charge(self):
        line = '[hb] 12  uptime 13 s\n[pwr] 4407 mV  soc 100.0%  30 C  now -1406 uA  avg 468 uA  rails all good\n'
        self.assertEqual(gate.wrist_pwr.charge(line), 100.0)
        self.assertEqual(gate.wrist_pwr.charge(line.replace('100.0%', '42.5%')), 42.5)
        self.assertIsNone(gate.wrist_pwr.charge('[power] input external (USB)\n'))

    def test_retry_waits_for_a_mount_to_take_a_write(self):
        clock = [0.0]
        tries = []

        def copy(fails):
            tries.append(clock[0])
            if len(tries) <= fails:
                raise PermissionError(13, 'Permission denied')
            return 'copied'
        sleep = lambda s: clock.__setitem__(0, clock[0] + s)
        now = lambda: clock[0]
        self.assertEqual(gate.retry(lambda: copy(3), 10, now=now, sleep=sleep), ('copied', None))
        self.assertEqual(len(tries), 4)
        tries.clear()
        value, error = gate.retry(lambda: copy(99), 10, now=now, sleep=sleep)
        self.assertIsNone(value)
        self.assertIsInstance(error, PermissionError)
        self.assertLessEqual(tries[-1] - tries[0], 10.5)

    def test_writable(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertTrue(gate.writable(Path(d)))
            self.assertEqual(list(Path(d).iterdir()), [])
            self.assertFalse(gate.writable(Path(d)/'gone'))

    def test_ota_problem(self):
        with tempfile.TemporaryDirectory() as d:
            ota = Path(d)/'UnaWatch-Kernel_1.7.0.ota'
            ota.write_bytes(b'ota')
            self.assertIsNone(gate.ota_problem(ota))
            self.assertIn('pass --ota', gate.ota_problem(None))
            gone = Path(d)/'deleted'/ota.name
            self.assertEqual(gate.ota_problem(gone), f'--ota {gone} not found')
            gld = Path(d)/'UnaWatch-Kernel_1.0.3.gld'
            gld.write_bytes(b'gld')
            self.assertIn('is not an .ota', gate.ota_problem(gld))
            candidate = Path(d)/'wrist-rs-1.2.3.ota'
            candidate.write_bytes(b'ota')
            self.assertIn('is not a stock .ota', gate.ota_problem(candidate))

    FIT = bytes([12, 0x20, 0, 0, 3, 0, 0, 0]) + b'.FIT' + b'abc'

    def test_a_cut_or_changed_fit_file_is_not_whole(self):
        crc = 0
        for byte in self.FIT:
            crc ^= byte
            for _ in range(8):
                crc = crc >> 1 ^ (0xA001 if crc & 1 else 0)
        whole = self.FIT + crc.to_bytes(2, 'little')
        self.assertIsNone(gate.fit_problem(whole))
        self.assertIn('bytes, not', gate.fit_problem(whole[:-1]))
        self.assertIn('CRC', gate.fit_problem(whole[:-3] + b'd' + whole[-2:]))
        self.assertEqual(gate.fit_problem(bytes(20)), 'no FIT header')

    LISTED = ('[workout] 5b20e7d4 cardio: 2026-12-28 09:30:00 -05:00, 0:00:30, heart rate none, archived as 7, copied off\r\n'
              '[workout] 3fa9c01b squash: 2026-12-28 10:30:00 -05:00, 0:00:30, heart rate 99 avg 120 max, archived as 8\r\n'
              '[workout] 2 listed\r\n')

    KEPT = '[archive] workout 3fa9c01b kept as 8 in 90 ms'

    def archive_gate(self, d, listed, check='[archive] checked: 2 whole, 0 not\r\n', stop=KEPT, captures=''):
        """A Gate whose watch answers `workout list all` with each of `listed` in turn, `archive
        captures` with `captures` and `archive check` with `check`; the failed checks."""
        g = gate.Gate(argparse.Namespace())
        g.out = Path(d)
        listed, failed = iter(listed), []
        answers = {'archive claim': '[archive] claimed', 'workout stop': stop,
                   'workout start': '[workout] 3fa9c01b (cardio) started at 2026-12-28 10:30:00',
                   'archive check': check, 'archive captures': captures, 'drive': '[drive] off'}
        g.cmd = lambda text, *a, **k: next(listed) if text == 'workout list all' else answers.get(text, '')
        g.log = g.save = g.unmount = lambda *a: None
        g.booted, g.ask = lambda: '', lambda *a: True
        g.check = lambda step, ok, what: ok or failed.append(what)
        return g, failed

    def test_step_24_wants_the_workout_listed_after_the_restart(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.object(gate.time, 'sleep'):
            for listed, wrong in [(self.LISTED, []), (self.LISTED.split('\n')[0], ['and listed after a restart'])]:
                g, failed = self.archive_gate(d, [listed])
                g.step24()
                self.assertEqual(failed, wrong)

    def test_step_24_wants_its_own_workout_kept_and_read_back(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.object(gate.time, 'sleep'):
            g, failed = self.archive_gate(d, [self.LISTED], stop='[archive] workout 5b20e7d4 kept as 7 in 90 ms\n[archive] workout 3fa9c01b not kept: Gone')
            g.step24()
            self.assertIn('workout 3fa9c01b kept as None', failed)
            g, failed = self.archive_gate(d, ['[workout] 3fa9c01b squash: 2026-12-28 10:30:00 -05:00, archived as 8, which does not read\r\n'])
            g.step24()
            self.assertEqual(failed, ['and listed after a restart'])

    def test_step_25_reads_the_drive(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.object(gate.time, 'sleep'):
            folder = Path(d)/'WRIST-RS/ACTIVITY'
            folder.mkdir(parents=True)
            (folder/'2026-12-28-1030-squash-3fa9c01b.fit').write_bytes(bytes(20))
            g, failed = self.archive_gate(d, [self.LISTED])
            g.drive = lambda *a, **k: Path(d)/'WRIST-RS'
            with mock.patch.object(gate, 'writable', lambda path: False):
                g.step25()
            [wrong] = failed
            self.assertIn('no FIT header', wrong)

    def test_step_25_wants_the_newest_workout_on_the_drive(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.object(gate.time, 'sleep'), \
                mock.patch.multiple(gate, writable=lambda path: False, fit_problem=lambda data: None):
            (Path(d)/'WRIST-RS/ACTIVITY').mkdir(parents=True)
            (Path(d)/'WRIST-RS/ACTIVITY/2026-12-28-0930-cardio-5b20e7d4.fit').write_bytes(b'')
            g, failed = self.archive_gate(d, [self.LISTED])
            g.drive = lambda *a, **k: Path(d)/'WRIST-RS'
            g.step25()
            self.assertEqual(failed, ['the drive has workout 3fa9c01b'])

    def test_step_25_says_when_it_is_refused_the_drive(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.object(gate.time, 'sleep'), \
                mock.patch.multiple(gate, writable=lambda path: False, fit_problem=lambda data: None):
            (Path(d)/'WRIST-RS/ACTIVITY').mkdir(parents=True)
            g, failed = self.archive_gate(d, [self.LISTED])
            g.drive = lambda *a, **k: Path(d)/'WRIST-RS'
            with mock.patch.object(gate.os, 'listdir', side_effect=PermissionError(1, 'Operation not permitted')):
                g.step25()
            self.assertIn('this program may read the drive', failed[0])
            self.assertIn('Removable Volumes', failed[0])

    def preflight(self, chosen, phone=None, drive='read', platform='darwin'):
        """The problems found before starting, and what was sent the console: the drive `read`, `refused` or `absent`."""
        g = gate.Gate(argparse.Namespace(port=None))
        sent = []
        g.log = lambda *a: None
        g.unmount = lambda step, path: sent.append(f'unmount {path}')
        g.cmd = lambda command, *a, **k: sent.append(command) or ''
        g.booted = lambda: ''
        g.phone = phone
        refused = 'Operation not permitted; on macOS, allow the terminal Removable Volumes' if drive == 'refused' else None
        with mock.patch.object(gate.time, 'sleep'), mock.patch.object(gate.sys, 'platform', platform), \
                mock.patch.object(gate.wrist_port, 'find', lambda port: 'port'), \
                mock.patch.multiple(gate, until=lambda *a: drive != 'absent', unreadable=lambda folder: refused):
            return g.preflight(chosen), sent

    def test_a_drive_this_program_may_not_read_is_found_before_starting(self):
        shown = ['drive on', 'unmount /Volumes/WRIST-RS', 'drive off']
        self.assertEqual(self.preflight({25}), ([], shown))
        problems, sent = self.preflight({25}, drive='refused')
        self.assertEqual(sent, shown)
        self.assertEqual(len(problems), 1)
        self.assertIn('Removable Volumes', problems[0])
        # A watch with no archive yet shows no drive, and step 24 makes one.
        self.assertEqual(self.preflight({25}, drive='absent'), ([], ['drive on', 'drive off']))
        # Not asked for, or not a Mac: the drive is left alone.
        self.assertEqual(self.preflight({4, 5}, drive='refused'), ([], []))
        self.assertEqual(self.preflight({25}, drive='refused', platform='linux'), ([], []))

    def test_a_phone_without_the_app_or_with_gadgetbridge_is_found_before_starting(self):
        ready, _ = self.phone(self.BUILD)
        self.assertEqual(self.preflight({27}, phone=ready)[0], [])
        bare, _ = self.phone({})
        [problem] = self.preflight({28}, phone=bare)[0]
        self.assertIn('no Wristbridge', problem)
        both, _ = self.phone({**self.BUILD, 'pm list': f'package:{gate.GADGETBRIDGE}\n'})
        [problem] = self.preflight({27}, phone=both)[0]
        self.assertIn('Gadgetbridge is enabled', problem)
        gone, _ = self.phone({'rc': 1})
        self.assertEqual(len(self.preflight({27}, phone=gone)[0]), 2)
        # Steps that leave the app alone do not ask after it.
        self.assertEqual(self.preflight({19, 20}, phone=bare)[0], [])

    def test_a_refused_folder_says_why_and_a_mac_is_kept_awake(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertIsNone(gate.unreadable(d))
            with mock.patch.object(gate.os, 'listdir', side_effect=PermissionError(1, 'Operation not permitted')):
                self.assertRegex(gate.unreadable(d), 'Operation not permitted.*Removable Volumes.*restart the terminal')
        for platform, found, ran in [('darwin', '/usr/bin/caffeinate', 1), ('darwin', None, 0), ('linux', '/usr/bin/caffeinate', 0)]:
            run = mock.Mock()
            with mock.patch.object(gate.sys, 'platform', platform):
                gate.kept_awake(run, lambda name: found)
            self.assertEqual(run.call_args_list, [mock.call([found, '-dims', '-w', str(os.getpid())])] * ran)

    def test_the_gate_does_not_start_with_what_a_later_step_needs_missing(self):
        with tempfile.TemporaryDirectory() as d:
            candidate = Path(d) / 'candidate'
            candidate.mkdir()
            with zipfile.ZipFile(candidate / 'wrist-rs-1.zip', 'w') as z:
                z.writestr('manifest.json', json.dumps({'build_id': 'abc', 'image_crc32': '0', 'version': '1', 'source_commit': 'c'}))
            digest = gate.hashlib.sha256((candidate / 'wrist-rs-1.zip').read_bytes()).hexdigest()
            (candidate / 'SHA256SUMS').write_text(f'{digest}  wrist-rs-1.zip\n')
            for problems, ended in [(['the drive', 'the phone'], 'not started:\n  - the drive\n  - the phone'),
                                    ([], 'check out the candidate\'s commit first')]:
                g = gate.Gate(argparse.Namespace(candidate=candidate, out=Path(d) / f'out{len(problems)}', round_trip=False, ota=None, port=None))
                g.start = lambda out, g=g: (setattr(g, 'out', out), out.mkdir())
                g.log = lambda text: None
                g.prompt = lambda text: 'y'
                g.preflight = mock.Mock(return_value=problems)
                build_id = mock.Mock(return_value='another')
                with mock.patch.object(gate.wrist_port, 'find', lambda port: None), mock.patch.object(gate.firmware_build, 'build_id', build_id), \
                        self.assertRaises(SystemExit) as stopped:
                    g.prepare({4, 25})
                self.assertEqual(stopped.exception.code, ended)
                g.preflight.assert_called_once_with({4, 25})
                self.assertEqual(build_id.call_count, 0 if problems else 1)

    def test_step_25_fails_without_the_drive(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.object(gate.time, 'sleep'):
            g, failed = self.archive_gate(d, [self.LISTED])
            g.drive = lambda *a, **k: None
            g.step25()
            self.assertEqual(failed, ['the drive WRIST-RS mounted'])

    def test_step_26_counts_a_capture_beside_a_workout_of_its_number(self):
        with tempfile.TemporaryDirectory() as d:
            capture = '[archive] capture 8: recording 1 part 0, of kind 7, 2026-12-28 23:00:00, cut, 5000 bytes\r\n'
            g, failed = self.archive_gate(d, [self.LISTED], '[archive] checked: 3 whole, 0 not', captures=capture)
            g.step26()
            self.assertEqual(failed, [])

    def test_step_26_wants_every_record_whole(self):
        with tempfile.TemporaryDirectory() as d:
            g, failed = self.archive_gate(d, [self.LISTED])
            g.step26()
            self.assertEqual(failed, [])
            g, failed = self.archive_gate(d, ['[workout] 0 listed'], '[archive] checked: 0 whole, 0 not')
            g.step26()
            self.assertEqual(len(failed), 1)
            for check, wrong in [('[archive] 8: does not read\n[archive] checked: 1 whole, 1 not', '1 whole, 1 not'),
                                 ('[archive] checked: 0 whole, 10 not', '0 whole, 10 not'),
                                 ('[archive] checked: 1 whole, 0 not', '1 whole, 0 not'),
                                 ('[archive] failed: Card(NotReady)', 'ended with its count')]:
                g, failed = self.archive_gate(d, [self.LISTED], check)
                g.step26()
                [found] = failed
                self.assertIn(wrong, found)

    def round_trip(self, d):
        """A Gate whose UNA BOOT is `d`/UNA BOOT, holding a stale .ota and a .gld, recording what it asks."""
        boot = Path(d)/'UNA BOOT'
        boot.mkdir()
        (boot/'old.ota').write_bytes(b'old')
        (boot/'UnaWatch-Kernel_1.0.2.gld').write_bytes(b'gld')
        stock = Path(d)/'UnaWatch-Kernel_1.7.0.ota'
        stock.write_bytes(b'stock')
        g = gate.Gate(argparse.Namespace(ota=stock))
        g.m, g.pkg, g.out = {'version': '1.2.3', 'build_id': 'b'}, Path(d), Path(d)
        (Path(d)/'wrist-rs-1.2.3.ota').write_bytes(bytes(64) + b'payload' * 9)
        asked, installs = [], []
        g.log = g.save = lambda *a: None
        g.do = lambda step, what: asked.append(what)
        g.ask = lambda step, what: asked.append(what) or True
        g.check = lambda step, ok, what: ok
        g.drive = lambda step, want, what: boot
        g.eject = lambda step, path: None
        g.version_is = lambda step, build: True
        g.installed = lambda step, what, ok: installs.append(step)
        g.radio_left_off = lambda step: asked.append(f'radio off, step {step}')
        return g, boot, asked, installs

    def test_steps_13_and_17_ask_only_for_their_holds(self):
        with tempfile.TemporaryDirectory() as d:
            g, boot, asked, _ = self.round_trip(d)
            g.step13()
            self.assertTrue(g.power_reset)
            # Before the power reset, so the radio stays off through the round trip.
            self.assertEqual(asked.pop(0), 'radio off, step 13')
            self.assertIn('copy off any workouts', asked.pop(0))
            self.assertEqual(asked[0], gate.POWER_RESET)
            self.assertIn(gate.INTO_BOOTLOADER, asked)
            self.assertEqual(sorted(p.name for p in boot.iterdir()), ['UnaWatch-Kernel_1.0.2.gld', 'UnaWatch-Kernel_1.7.0.ota'])
            asked.clear()
            g.to_stock(17)
            self.assertNotIn(gate.POWER_RESET, asked)
            self.assertIn(gate.INTO_BOOTLOADER, asked)

    def test_steps_14_and_15_install_the_candidate_after_a_damaged_copy(self):
        with tempfile.TemporaryDirectory() as d, mock.patch('builtins.input', return_value=''):
            g, boot, asked, installs = self.round_trip(d)
            candidate = g.candidate_ota().read_bytes()
            g.step14()
            self.assertIn(gate.FROM_STOCK, asked)
            [copied] = boot.glob('*.ota')
            self.assertEqual(copied.name, 'wrist-rs-1.2.3.ota')
            self.assertEqual(copied.read_bytes(), gate.damaged(candidate))
            self.assertEqual(installs, [])
            g.step15()
            self.assertEqual([p.read_bytes() for p in boot.glob('*.ota')], [candidate])
            self.assertEqual(installs, [15])
            g.step18()
            self.assertEqual(installs, [15, 18])

    def step21(self, soak=(0, '  gauge: 30 readings over 0.5 h, mean AvgCurrent -900 uA\n\nPASSED; see out')):
        """Step 21 with every tool answering as a pass, but ble-suite.py as `soak`: (what was done in order, logged)."""
        g = gate.Gate(argparse.Namespace())
        g.m, g.pkg, g.out = {'build_id': 'b'}, Path('pkg'), Path('out')
        order, logged = [], []
        g.save = g.installed = lambda *a: None
        g.log = logged.append
        g.check = lambda step, ok, what: order.append(('check', ok, what)) or ok
        g.do = lambda step, what: order.append(what)
        g.version_is = lambda *a: True
        g.cmd = lambda *a, **k: '[ble] advertising as UNA'
        replies = {'wrist-ble.py': (0, '[boot] state boot\nbuild b\nkept: state boot'),
                   'wrist-time.py': (0, '[rtc] set\nthe watch is +0.01 s from'), 'ble-suite.py': soak}
        g.tool = lambda *a, **k: order.append((*a, k)) or replies[a[0]]
        g.step21()
        return order, logged

    def test_step_21_waits_for_the_longest_image_over_the_air(self):
        update = next(o for o in self.step21()[0] if '--update' in o)
        # At a Mac's 3500 bytes a second, then what wrist-ble.py waits for the write and the restart.
        self.assertGreater(update[-1]['timeout'], APP_SIZE / 3500 + 90 + 120)

    def test_step_21_soaks_off_the_cable_before_it_goes_back_in(self):
        order, logged = self.step21()
        self.assertTrue(order[0].startswith('turn Bluetooth off on every phone'), order[0])
        unplug, soak, plug = (next(i for i, o in enumerate(order) if want(o)) for want in (
            lambda o: o == 'unplug the cable', lambda o: o[0] == 'ble-suite.py', lambda o: o == 'plug the cable back in'))
        self.assertLess(unplug, soak)
        self.assertLess(soak, plug)
        self.assertIn('--air', order[soak])
        self.assertIn(('check', True, '30 min soak off the cable, over the air alone: PASSED'), order)
        self.assertIn('    gauge: 30 readings over 0.5 h, mean AvgCurrent -900 uA', logged)
        self.assertEqual(gate.soak_gauge('no such line'), 'gauge: no reading')

    def test_the_log_holds_prompts_answers_tools_and_tracebacks(self):
        with tempfile.TemporaryDirectory() as d:
            script = (f'import sys; sys.path.insert(0, {str(Path(gate.__file__).parent)!r}); import argparse, gate\n'
                      f'from pathlib import Path\ng = gate.Gate(argparse.Namespace()); g.start(Path({d!r})/"out")\n'
                      'g.do(4, "pull the cable")\ng.run(sys.executable, "-c", "print(\'from a tool\')")\nraise ValueError("a fault")\n')
            p = subprocess.run([sys.executable, '-c', script], input='y\n', capture_output=True, text=True)
            log = (Path(d)/'out/gate.log').read_text()
            for text in ['>>> step 4: pull the cable', 'pull the cable -- done', 'from a tool', 'Traceback', 'ValueError: a fault']:
                self.assertIn(text, log)
                self.assertIn(text, p.stdout + p.stderr)
            self.assertRegex(log, r'Enter when done\. y \[\d\d:\d\d:\d\d\]\n')
            self.assertIn(str(Path(d).resolve()/'out/gate.log'), p.stdout)

    def step8(self, drop_at=None, restarts=False, returns=True):
        """Step 8 against a watch that steps through its pages and answers each press; its port goes at the
        `drop_at`th prompt, 0 as it opens, for five minutes, and `returns` or not."""
        away, sleep, real = [0], time.sleep, time.time
        now = lambda: real() + away[0]
        cycle = gate.glances()
        face = {'Down': cycle[0], 'Up': 'utilities', 'Select': 'sports', 'Back': 'face'}
        lists = {('utilities', 'Up'): 'utilities, on settings', ('utilities, on settings', 'Select'): 'settings',
                 ('settings', 'Up'): 'settings, on about', ('settings, on about', 'Select'): 'about'}
        watch = {'prompts': 0, 'opens': 0, 'boot': now() - 100, 'out': [], 'gone': False, 'light': False, 'page': 'face'}

        class Port:
            def read(self, _):
                if watch['gone']:
                    raise OSError('device not configured')
                out, watch['out'] = watch['out'], []
                sleep(0.002)
                return ''.join([f'[hb] 1  uptime {int(now() - watch["boot"])} s  buttons 0\n', *out]).encode()

            def close(self):
                watch['gone'] = watch['gone'] and not returns

        def drop():
            boot = now()
            away[0] += 300
            if restarts:
                watch.update(boot=boot, light=False)
            watch['page'] = 'face'
            watch['gone'] = True
            sleep(0.02)

        def opened(*_, **__):
            if watch['gone']:
                raise OSError('no such device')
            watch['opens'] += 1
            if drop_at == 0 and watch['opens'] == 1:
                drop()
            return Port()

        def answer(prompt):
            watch['prompts'] += 1
            self.assertLess(watch['prompts'], 100)
            if watch['prompts'] == drop_at:
                drop()
                return 'n'
            if 'Back until' in prompt:
                watch['page'] = 'face'
            elif 'Down held until' in prompt:
                watch['page'] = 'face'
                watch['out'].append('[button] held: restarting in 3 s; let go to cancel\n[button] let go: the reset is cancelled\n')
            elif 'Back held' in prompt:
                watch['page'] = 'face'
                watch['out'].append('[button] long press Back\n[page] face\n')
            elif m := re.search(r'a short press of (\w+): ', prompt):
                if 'the ring' in prompt:
                    then = ('[alarm] dismissed by short press Down after 2 s; face lit for 3 s, page unchanged\n'
                            '[haptic] alarm stopped after 900 ms')
                else:
                    then = "the console's light off" if watch['light'] else 'face lit for 3 s'
                    page, button = watch['page'], m[1]
                    if button == 'Back':
                        watch['page'] = 'utilities, on settings' if page == 'settings' else 'face'
                    elif page == 'face':
                        watch['page'] = face[button]
                    elif page in cycle and button != 'Select':
                        watch['page'] = cycle[(cycle.index(page) + (1 if button == 'Down' else -1)) % len(cycle)]
                    else:
                        watch['page'] = lists[page, button]
                watch['light'] = False
                watch['out'].append(f'[button] short press {m[1]}: 60 ms\n{then}\n[page] {watch["page"]}\n')
            elif 'page alone' in prompt:
                watch['page'] = 'face'
                watch['out'].append('[page] face, timed out\n')
            return 'y'

        def command(_, text):
            if text.startswith('page light'):
                watch['light'] = text == 'page light on'
            elif text == 'press down hold 5':
                for _ in range(5):
                    at = cycle.index(watch['page']) + 1 if watch['page'] in cycle else 0
                    watch['page'] = cycle[at % len(cycle)]
                    watch['out'].append(f'[page] {watch["page"]}\n')
            elif text == 'alarm test':
                watch['out'].append('[alarm] ringing\n')

        def nap(s):
            away[0] += s
            sleep(0.002)

        g = gate.Gate(argparse.Namespace(port='port'))
        g.log, g.app_crc, g.booted = lambda text: None, lambda: '0' * 8, lambda: ''
        g.m = {'build_id': 'abc'}
        g.cmd = lambda *a, **k: '-- RCC at handoff --\nRCC_CSR     = 0x14004400\n-- RCC now --\n'
        with (tempfile.TemporaryDirectory() as d, mock.patch.dict(sys.modules, serial=mock.Mock(Serial=opened)),
              mock.patch.object(gate.wrist_port, 'settle', lambda s: s),
              mock.patch.object(gate.wrist_port, 'write_command', command),
              mock.patch.object(gate.Listener, 'begin', lambda c, _, begin=gate.Listener.begin: begin(c, 1)),
              mock.patch('builtins.input', answer), mock.patch.object(gate.time, 'time', now),
              mock.patch.object(gate.time, 'sleep', nap)):
            g.out = Path(d)
            g.step8()
        return [what for _, result, what in g.results if result == 'FAIL'], g.notes, watch['prompts']

    def test_step_8_outlives_a_dropped_port_and_names_a_restart(self):
        failed, notes, prompts = self.step8()
        self.assertEqual((failed, notes), ([], []))
        # The last two, the hold of Back and the face after it, follow the presses.
        for at in range(prompts - 1):
            with self.subTest(prompt=at):
                failed, notes, _ = self.step8(drop_at=at)
                self.assertEqual(failed, [])
                self.assertIn('went away 1 time', notes[0])
                self.assertEqual(self.step8(drop_at=at, restarts=True)[0], ['the watch did not restart during the presses'])

    def test_step_8_fails_when_the_console_stays_away(self):
        self.assertEqual(self.step8(drop_at=8, returns=False)[0], ['the console came back'])

    def test_the_listener_outlives_any_error_while_the_port_comes_and_goes(self):
        # pyserial's list_ports raises TypeError for a device that goes while it is read.
        gone = mock.Mock(read=mock.Mock(side_effect=OSError), close=mock.Mock(side_effect=OSError))
        back = mock.Mock(read=lambda _: time.sleep(0.01) or b'back')
        console = gate.Listener(mock.Mock(side_effect=[TypeError, gone, back]))
        end = time.time() + 5
        while 'back' not in console.text() and time.time() < end:
            time.sleep(0.01)
        console.close()
        self.assertIn('back', console.text())

    def test_step_21_runs_the_soak_gate_md_gives_and_takes_its_exit_code(self):
        ran = next(o for o in self.step21()[0] if o[0] == 'ble-suite.py')
        flags = ['--air', '--scenarios', 'console,soak', '--soak-minutes', '30', '--gap', '120']
        self.assertEqual([str(a) for a in ran[1:-1]], flags + ['--out', str(Path('out/step21-soak'))])
        self.assertEqual(ran[-1], {'timeout': 45 * 60})
        self.assertIn(f'tools/ble-suite.py {" ".join(flags)}` ends `PASSED`', ' '.join((r.ROOT/'release/GATE.md').read_text().split()))
        for soak in [(1, '\nPASSED; see out'), (-9, '\nPASSED; see out'), (0, '\nFAILED; see out'), (0, '')]:
            self.assertIn(('check', False, '30 min soak off the cable, over the air alone: PASSED'), self.step21(soak)[0], soak)

    STATUS = '[ble] status phone={} peers={} radio=ok plan=ok drift=0s pairing=locked'

    SYNCED = LISTED.replace('archived as 8', 'archived as 8, copied off')
    NEW = '[workout] c02b91aa cardio: 2026-12-28 11:30:00 -05:00, 0:00:30, heart rate none, archived as 9{}\r\n'

    def step27(self, before, after):
        with tempfile.TemporaryDirectory() as d:
            g, failed = self.archive_gate(d, [before, after])
            g.radio_on = g.do = lambda *a: None
            g.step27()
        return failed

    def test_step_27_wants_the_phone_to_have_the_archived_workouts_and_the_new_one(self):
        self.assertEqual(self.step27(self.SYNCED, self.NEW.format(', copied off') + self.SYNCED), [])
        self.assertEqual(self.step27(self.LISTED, self.NEW.format(', copied off') + self.LISTED),
                         ['the phone has the archived workouts: 1 of 2 copied off'])
        self.assertEqual(self.step27(self.SYNCED, self.NEW.format('') + self.SYNCED), ['workout c02b91aa archived, and copied off'])
        self.assertEqual(self.step27(self.SYNCED, self.SYNCED), ['workout None archived, and copied off'])
        self.assertEqual(len(self.step27('', '')), 2, 'a console that answers nothing')

    BUILD = {'dumpsys package': '    versionCode=25801 minSdk=23\n    versionName=2026.12.0-wristrs.1\n',
             'pm path': 'package:/data/app/x/base.apk\n', 'sha256sum /data/app/x/base.apk': 'a296  /data/app/x/base.apk\n'}

    def step27_with_a_phone(self, links, listed, gadgetbridge='', within=5):
        """Step 27 with a phone on adb that `links` or not, and `within` s to fetch: the failed checks, what was asked of the owner, and the phone's shell."""
        with tempfile.TemporaryDirectory() as d:
            g, failed = self.archive_gate(d, listed)
            asked = []
            g.radio_on, g.do = lambda *a: None, lambda step, what: asked.append(what)
            g.ble_state = lambda want, *a: self.STATUS.format('connected' if links else 'none', '-')
            g.phone, sent = self.phone({**self.BUILD, 'pm list': gadgetbridge}, bluetooth='0')
            with mock.patch.multiple(gate, FETCHES_WITHIN_S=within, FETCH_READ_EVERY_S=0.01), mock.patch('builtins.print'):
                g.step27()
        return failed, asked, [argv[4:] for argv in sent]

    def test_step_27_turns_the_phone_on_and_waits_for_it_to_fetch(self):
        new = self.NEW.format(', copied off') + self.SYNCED
        # Still fetching at the first look, done by the second.
        failed, asked, shell = self.step27_with_a_phone(True, [self.LISTED, self.SYNCED, self.SYNCED, new])
        self.assertEqual(failed, [])
        self.assertFalse(any('connect the watch in Wristbridge' in what for what in asked), asked)
        self.assertIn(['svc', 'bluetooth', 'enable'], shell)
        self.assertIn(['monkey', '-p', gate.WRISTBRIDGE, '-c', 'android.intent.category.LAUNCHER', '1'], shell)
        # A phone that never links leaves the connecting to the owner.
        failed, asked, _ = self.step27_with_a_phone(False, [self.SYNCED, new])
        self.assertEqual(failed, [])
        self.assertTrue(asked[0].startswith("turn the phone's Bluetooth on and connect the watch in Wristbridge"), asked)
        # So does a link that has not fetched in the time: another device's, or a phone with more to fetch.
        failed, asked, _ = self.step27_with_a_phone(True, [self.LISTED, self.SYNCED, new], within=0)
        self.assertEqual(failed, [])
        self.assertTrue(asked[0].startswith("turn the phone's Bluetooth on and connect the watch in Wristbridge"), asked)
        failed, _, _ = self.step27_with_a_phone(True, [self.SYNCED, self.SYNCED, new], gadgetbridge=f'package:{gate.GADGETBRIDGE}\n')
        self.assertEqual(failed, ['Gadgetbridge is not enabled on the phone, so Wristbridge alone manages the watch'])

    def test_a_phone_that_does_not_answer_passes_neither_its_build_nor_gadgetbridge_off(self):
        with tempfile.TemporaryDirectory() as d:
            g, failed = self.archive_gate(d, [])
            g.phone, _ = self.phone({'rc': 1})
            g.phone_managed(27)
        self.assertEqual(failed, ["the phone gave Wristbridge's version and its APK's SHA-256",
                                  'Gadgetbridge is not enabled on the phone, so Wristbridge alone manages the watch'])

    def step28(self, phone=lambda: 'connected', ended=lambda: 4, client=lambda n, whole: (0, whole), adb=None):
        """The failed checks of step 28: `phone` as each `ble status` reads it, `ended` as each `ble` counts the links ended,
        and `client` giving wrist-sync.py's exit code and the bytes it saves, or None, at its `n`th run."""
        crc = 0
        for byte in self.FIT:
            crc ^= byte
            for _ in range(8):
                crc = crc >> 1 ^ (0xA001 if crc & 1 else 0)
        whole, runs, off = self.FIT + crc.to_bytes(2, 'little'), [], []
        with tempfile.TemporaryDirectory() as d:
            g, failed = self.archive_gate(d, [self.LISTED])
            listed = g.cmd

            def cmd(text, *a, **k):
                if text == 'ble status':
                    return self.STATUS.format(phone(), '-')
                if text == 'ble':
                    return f'[ble] counts: failures none; phone hang-ups 13 x{ended()}; chip restarts none; alarms none; operations'
                return listed(text, *a, **k)

            def tool(name, out, folder, workout):
                self.assertEqual((name, out, workout), ('wrist-sync.py', '--out', '3fa9c01b'))
                runs.append(workout)
                rc, data = client(len(runs), whole)
                folder.mkdir(exist_ok=True)
                if data is not None:
                    (folder/f'wrist-rs-20261228T153000Z-{workout}-0a1b2c3d.fit').write_bytes(data)
                return rc, ''

            self.asked = []
            g.cmd, g.tool, g.radio_on, g.radio_off, g.do = cmd, tool, lambda *a: None, off.append, lambda step, what: self.asked.append(what)
            g.phone = adb
            real = time.time
            with mock.patch.multiple(gate, STATUS_EVERY_S=0.01, PHONE_HOLDS_S=0.05), \
                    mock.patch.object(gate.time, 'time', lambda: real() * 100), mock.patch('builtins.print'), \
                    mock.patch.object(gate.time, 'sleep', lambda s, sleep=time.sleep: sleep(min(s, 0.01))):
                g.step28()
        self.assertEqual(off, [28])
        return failed

    def test_step_28_wants_the_phone_to_stay_and_the_file_whole_twice(self):
        self.assertEqual(self.step28(), [])
        reads = iter(['connected', 'discoverable(100ms)'])
        [left] = self.step28(phone=lambda: next(reads, 'connected'))
        self.assertIn('the phone linked in each of', left)
        counts = itertools.count(4)
        self.assertEqual(self.step28(ended=lambda: next(counts)), ['no link ended meanwhile'])
        self.assertEqual(self.step28(phone=lambda: 'connected+connected'), ['this computer left, the phone still linked'])
        fetched, again = 'this computer fetched workout 3fa9c01b beside the phone, whole', 'deleted here, it was fetched again, the same bytes'
        for client, wrong in [(lambda n, whole: (0, whole[:-1]), fetched), (lambda n, whole: (1, whole), fetched), (lambda n, whole: (0, None), fetched),
                              (lambda n, whole: (0, whole if n == 1 else None), again), (lambda n, whole: (0, whole if n == 1 else whole[1:]), again)]:
            self.assertEqual(self.step28(client=client), [wrong])

    def test_step_28_links_the_phone_on_adb_itself_and_asks_when_it_does_not_link(self):
        left = ['connect the phone in Wristbridge, if it is not, and leave it connected']
        self.assertEqual(self.step28(), [])
        self.assertEqual(self.asked, left)
        adb, sent = self.phone({}, bluetooth='0')
        self.assertEqual(self.step28(adb=adb), [])
        self.assertEqual(self.asked, [])
        self.assertIs(adb.bluetooth(), True)
        self.assertIn(['monkey', '-p', gate.WRISTBRIDGE, '-c', 'android.intent.category.LAUNCHER', '1'], [argv[4:] for argv in sent])
        self.step28(phone=lambda: 'none', adb=self.phone({})[0])
        self.assertEqual(self.asked, left)
        with mock.patch.object(gate, 'until', lambda done, *a: done()):
            self.assertEqual(self.step28(adb=self.phone({'svc': False}, bluetooth='0')[0]), [])
        self.assertEqual(self.asked, ['the phone on adb did not turn its Bluetooth on: turn it on by hand'])

    def test_hang_ups(self):
        line = '[ble] counts: failures none; phone hang-ups{}; pairings and bonded reconnects ok 2, pairings failed none; chip restarts none'
        for said, want in [(' none', 0), (' 13 x4', 4), (' 13 x4 08 x1', 5), (' 13 x4 other x3', 7)]:
            self.assertEqual(gate.hang_ups(line.format(said)), want)
        self.assertIsNone(gate.hang_ups(''))

    def test_the_steps_are_gate_mds(self):
        given = {int(n) for n in re.findall(r'^(\d+)\. ', (r.ROOT/'release/GATE.md').read_text().partition('### Record')[0], re.M)}
        self.assertEqual(given - {1, 2, 3}, {int(n[4:]) for n in dir(gate.Gate) if re.fullmatch(r'step\d+', n)})

    def test_missing_ble_names_the_steps_and_the_package(self):
        with mock.patch.object(gate, 'importable', lambda module: module != 'wrist_sync_pb2'):
            self.assertIsNone(gate.missing_ble({4, 20, 27}))
            self.assertIn('step 28 needs protobuf, ', gate.missing_ble({4, 20, 27, 28}))
        with mock.patch.object(gate, 'importable', lambda module: module != 'bleak'):
            self.assertIn('steps 20, 28 need bleak, ', gate.missing_ble({20, 28}))
        self.assertFalse(gate.importable('no_such_module'))

    def test_links_counts_the_secure_centrals_and_reads_the_strap(self):
        for phone, peers, want in [('connected+connected', 'hr:live(72bpm,0.4s)', (2, True)),
                                   ('connected+securing', 'hr:live(72bpm,0.4s) pm5:off', (1, True)),
                                   ('discoverable(995ms)', 'hr:reconnecting(3s)', (0, False)), ('connected', '-', (1, False))]:
            self.assertEqual(gate.links(self.STATUS.format(phone, peers)), [want], (phone, peers))
        self.assertEqual(gate.links('[ble] advertising as UNA, timing cable'), [])

    def test_both_linked_for_is_the_longest_unbroken_stretch(self):
        self.assertEqual(gate.both_linked_for([(t, c, True) for t, c in enumerate([1, 2, 2, 1, 2, 2, 2, 2, 0])]), 3)
        self.assertEqual(gate.both_linked_for([]), 0)
        self.assertEqual(gate.both_linked_for([(0, 2, True), (5, 2, True), (90, 2, True), (97, 2, True)]), 7, 'a console that was away')

    def test_clean_counts(self):
        line = ('[ble] counts: failures none; phone hang-ups 13 x4; pairings failed none; '
                'chip restarts none; alarms none; operations in a minute at most 9')
        self.assertTrue(all(ok for ok, _ in gate.clean_counts(line)))
        for was, now, what in [('failures none', 'failures busy/46 x1', 'failures'), ('restarts none', 'restarts deadline x1', 'chip restarts'),
                               ('alarms none', 'alarms reachable x1', 'alarms')]:
            self.assertEqual([w for ok, w in gate.clean_counts(line.replace(was, now)) if not ok], [f'`ble` counts no {what}'])
        self.assertFalse(any(ok for ok, _ in gate.clean_counts('')))
        self.assertTrue(gate.only_hang_ups(line))
        for now in ['13 x4 08 x1', '08 x1', 'none']:
            self.assertFalse(gate.only_hang_ups(line.replace('13 x4', now)), now)

    def step22(self, phone_joins=True, drop_strap=False, linked=(), adb=None):
        """The failed checks of step 22, the phone joining this computer or not, the strap, with
        `drop_strap`, lost while the phone is away, and `linked` already there at the start."""
        g = gate.Gate(argparse.Namespace())
        linked, strap, failed = list(linked), ['hr:live(72bpm,0.4s)'], []

        self.asked = []

        def do(step, what):
            self.asked.append(what)
            if what.startswith('connect the phone'):
                linked.append('phone')
                strap[0] = 'hr:live(72bpm,0.4s)'
            elif what.startswith('disconnect the phone') and 'phone' in linked:
                linked.remove('phone')
                strap[0] = 'hr:reconnecting(1s)' if drop_strap else strap[0]

        def ble(*args, **k):
            linked.append('computer')
            first = linked[0] == 'computer'
            time.sleep(0.6)
            linked.remove('computer')
            return (0, 'pong') if first else (1, '-- no answer over the air')

        def log(text):
            if 'now connect the phone' in text and phone_joins:
                linked.append('phone')

        def cmd(text, *a, **k):
            if text == 'ble status':
                return self.STATUS.format('+'.join(['connected'] * len(linked)) or 'discoverable(100ms)', strap[0])
            return ('[ble] advertising as UNA to bonded centrals, timing cable\n'
                    '[ble] counts: failures none; phone hang-ups 13 x4; chip restarts none; alarms none; operations')

        g.do, g.ble, g.cmd, g.log, g.phone = do, ble, cmd, log, adb
        g.radio_on = g.booted = g.save = lambda *a: None
        g.check = lambda step, ok, what: ok or failed.append(what)
        with mock.patch.object(gate, 'STATUS_EVERY_S', 0.01), mock.patch.object(gate, 'BOTH_LINKED_S', 0.2), mock.patch('builtins.input'):
            g.step22()
        return failed

    def test_step_22_turns_the_phone_on_adb_back_on_and_asks_for_that_only_without_one(self):
        self.assertEqual(self.step22(), [])
        self.assertIn('its Bluetooth on again and disconnected in its app', self.asked[0])
        adb, _ = self.phone({}, bluetooth='0')
        self.assertEqual(self.step22(adb=adb), [])
        self.assertIs(adb.bluetooth(), True)
        self.assertIn('at hand, disconnected in its app', self.asked[0])
        with mock.patch.object(gate, 'until', lambda done, *a: done()):
            self.assertEqual(self.step22(adb=self.phone({'svc': False}, bluetooth='0')[0]), [])
        self.assertEqual(self.asked[0], 'the phone on adb did not turn its Bluetooth on: turn it on by hand')

    def test_step_22_wants_both_centrals_for_the_whole_time_and_the_strap_throughout(self):
        self.assertEqual(self.step22(), [])
        [lost] = self.step22(drop_strap=True)
        self.assertIn('the strap live throughout', lost)

    def test_step_22_fails_when_the_phone_never_joins(self):
        real = time.monotonic
        with mock.patch('time.monotonic', lambda: real() * 100):
            failed = self.step22(phone_joins=False)
        self.assertTrue(any('linked at once for 0 s' in f for f in failed), failed)

    def test_step_22_fails_with_a_central_already_linked(self):
        real = time.monotonic
        with mock.patch('time.monotonic', lambda: real() * 100):
            self.assertIn('no phone or computer linked yet', self.step22(linked=['phone']))

    def radio_gate(self, answers):
        """A gate whose `ble` reads `answers['ble']`, with what it sent the console and what it asked of the owner."""
        g = gate.Gate(argparse.Namespace())
        sent, asked = [], []
        g.log = lambda text: None
        g.do = lambda step, action: asked.append(action)
        g.cmd = lambda command, *a, **k: sent.append(command) or answers.get(command, '')
        g.ble_state = lambda want: answers['then']
        return g, sent, asked

    def test_radio_on_turns_the_radio_on_itself_only_when_it_is_off(self):
        g, sent, asked = self.radio_gate({'ble': '[ble] off (chip asleep), timing cable', 'then': '[ble] advertising as UNA, timing cable'})
        self.assertTrue(g.radio_on(21))
        self.assertEqual((sent, asked), (['ble', 'ble on'], []))
        g, sent, asked = self.radio_gate({'ble': '[ble] connected, encrypted, interval 15.00 ms'})
        self.assertTrue(g.radio_on(21))
        self.assertEqual((sent, asked), (['ble'], []))
        g, sent, asked = self.radio_gate({'ble': '[ble] off (chip asleep)', 'then': '[ble] off (chip asleep)'})
        self.assertFalse(g.radio_on(21))

    def test_a_radio_left_on_is_turned_off_before_the_step(self):
        for off in ('[ble] off (chip asleep)', '[ble] off (chip in reset)'):
            g, sent, asked = self.radio_gate({'ble': off})
            self.assertTrue(g.radio_left_off(5))
            self.assertEqual((sent, asked), (['ble'], []))
        g, sent, asked = self.radio_gate({'ble': '[ble] connected, encrypted, interval 15.00 ms', 'then': '[ble] off (chip asleep)'})
        self.assertTrue(g.radio_left_off(5))
        self.assertEqual((sent, asked), (['ble', 'ble off'], []))
        g, sent, asked = self.radio_gate({'ble': '[ble] advertising as UNA', 'then': '[ble] advertising as UNA to bonded centrals'})
        self.assertFalse(g.radio_left_off(12))
        # A console that does not answer is not a radio seen off.
        for silent in ('', '[gate.py] the console closed: gone'):
            g, sent, asked = self.radio_gate({'ble': silent, 'then': silent})
            self.assertFalse(g.radio_left_off(12))
            self.assertEqual((sent, asked), (['ble', 'ble off'], []))

    TIME = '  zone      : {}\n  RTC_TR    = 0x00212759\n  calendar set; shadow registers synchronised: {}  (weekday 5, 1 = Monday)\n'

    def test_the_zone_and_the_calendar_are_read_from_time(self):
        now = lambda: 1798856919  # 2027-01-02 02:28:39 UTC
        for zone, minutes in [('-05:00', -300), ('-04:00', -240), ('+05:30', 330), ('UTC', 0)]:
            self.assertEqual(gate.zone_read(self.TIME.format(zone, '')), minutes)
        for silent in ('[gate.py] the console closed: gone', self.TIME.format('no record: daylight saving is not followed (tools/wrist-time.py)', '')):
            self.assertIsNone(gate.zone_read(silent))
        ahead, right = self.TIME.format('-04:00', '2027-01-01 22:28:50'), self.TIME.format('-05:00', '2027-01-01 21:28:50')
        self.assertTrue(gate.calendar_in(ahead, -240, now))
        self.assertTrue(gate.calendar_in(right, -300, now))
        # A zone that changed with the calendar left behind, and the other way about.
        self.assertFalse(gate.calendar_in(right, -240, now))
        self.assertFalse(gate.calendar_in(ahead, -300, now))
        self.assertFalse(gate.calendar_in('', -300, now))

    def test_step_5_reads_each_forced_change_from_time_and_asks_about_the_face_once(self):
        def step5(zone_follows, calendar_follows):
            """The failed checks and the questions of step 5, on a watch whose zone and whose calendar follow a forced change or not."""
            g = gate.Gate(argparse.Namespace())
            home = time.localtime().tm_gmtoff // 60
            zone, calendar, failed, asked = [home], [home], [], []

            def cmd(text, *a, **k):
                if text.startswith('time zone '):
                    zone[0] = int(text.split()[-1]) if zone_follows else home
                    calendar[0] = int(text.split()[-1]) if calendar_follows else home
                    return '[rtc] zone change applied: now there, calendar ' + ('forward' if int(text.split()[-1]) > home else 'back')
                if text == 'time':
                    east = zone[0]
                    named = 'UTC' if east == 0 else f'{"-" if east < 0 else "+"}{abs(east) // 60:02}:{abs(east) % 60:02}'
                    return self.TIME.format(named, (gate.datetime.now(gate.timezone.utc) + gate.timedelta(minutes=calendar[0])).strftime('%Y-%m-%d %H:%M:%S'))
                return ''

            g.cmd, g.log, g.save, g.booted, g.radio_left_off = cmd, lambda text: None, lambda *a: None, lambda: '', lambda step: True
            g.tool = lambda *a, **k: (0, '[rtc] set\n[rtc] zone -05:00, 2 change(s) kept')
            g.check = lambda step, ok, what: ok or failed.append(what)
            g.ask = lambda step, what: asked.append((what, zone[0] - home))
            with mock.patch.object(gate.time, 'sleep'):
                g.step5()
            return failed, asked

        failed, asked = step5(True, True)
        self.assertEqual(failed, [])
        self.assertEqual(asked[1:], [('is the face an hour ahead?', 60)])
        for follows in [(True, False), (False, True)]:
            self.assertEqual(step5(*follows)[0], ['`time` reads the zone and the calendar an hour forward'], follows)

    def phone(self, answers, bluetooth='1'):
        """A phone whose shell answers from `answers` by the command's first two words, with all it was sent."""
        state, sent = {'bluetooth': bluetooth}, []

        def run(argv, **kw):
            sent.append(argv)
            shell = argv[4:]
            if shell[:2] == ['svc', 'bluetooth'] and answers.get('svc', True):
                state['bluetooth'] = '1' if shell[2] == 'enable' else '0'
            out = state['bluetooth'] + '\n' if shell[:2] == ['settings', 'get'] else answers.get(' '.join(shell[:2]), '')
            return subprocess.CompletedProcess(argv, answers.get('rc', 0), out, '')

        return gate.Phone('SERIAL', 'adb', run), sent

    def test_a_phone_turns_its_bluetooth_on_and_off_and_says_whether_it_did(self):
        phone, sent = self.phone({})
        self.assertIs(phone.bluetooth(), True)
        self.assertTrue(phone.set_bluetooth(False, wait=0))
        self.assertIs(phone.bluetooth(), False)
        self.assertTrue(phone.set_bluetooth(True, wait=0))
        self.assertIn(['adb', '-s', 'SERIAL', 'shell', 'svc', 'bluetooth', 'disable'], sent)
        # A phone that refuses the switch, and one adb no longer reaches.
        phone, _ = self.phone({'svc': False})
        self.assertFalse(phone.set_bluetooth(False, wait=0))
        phone, sent = self.phone({'rc': 1})
        self.assertIsNone(phone.bluetooth())
        self.assertFalse(phone.set_bluetooth(False, wait=0))
        self.assertFalse(any('svc' in argv for argv in sent), 'a phone that does not say how it is stays as it is')
        # A phone that takes a moment over the switch.
        reads = iter('111')
        slow = gate.Phone('SERIAL', 'adb', lambda argv, **kw: subprocess.CompletedProcess(argv, 0, next(reads, '0') + '\n', ''))
        self.assertTrue(slow.set_bluetooth(False, wait=5))
        # On, turned on in airplane mode.
        phone, _ = self.phone({}, bluetooth='2')
        self.assertIs(phone.bluetooth(), True)
        # adb gone, or hanging.
        for error in (OSError('gone'), subprocess.TimeoutExpired('adb', 30)):
            phone = gate.Phone('SERIAL', 'adb', mock.Mock(side_effect=error))
            self.assertIsNone(phone.bluetooth())
            self.assertIsNone(gate.phone_on_adb(mock.Mock(side_effect=error), lambda name: 'adb'))

    def test_a_phone_s_bluetooth_is_put_back_as_the_first_switch_found_it(self):
        for was in ('1', '0'):
            phone, sent = self.phone({}, bluetooth=was)
            phone.restore()
            self.assertEqual(sent, [], 'never switched, so left alone')
            phone.set_bluetooth(was == '0', wait=0)
            phone.set_bluetooth(True, wait=0)
            self.assertTrue(phone.restore())
            self.assertIs(phone.bluetooth(), was == '1')
        answers = {}
        phone, _ = self.phone(answers)
        phone.set_bluetooth(False, wait=0)
        answers['rc'] = 1
        self.assertFalse(phone.restore())

    def test_a_phone_that_does_not_go_back_is_named(self):
        g = gate.Gate(argparse.Namespace())
        said = []
        g.log = said.append
        g.phone_back()
        answers = {}
        g.phone, _ = self.phone(answers)
        g.phone.set_bluetooth(False, wait=0)
        g.phone_back()
        self.assertEqual(said, [])
        self.assertIs(g.phone.bluetooth(), True)
        g.phone.set_bluetooth(False, wait=0)
        answers['rc'] = 1
        g.phone_back()
        self.assertEqual(said, ['the phone on adb did not go back: its Bluetooth was on before this run'])
        # Not read at the first switch, it is not known how it was: a later switch is not what was found.
        answers = {'rc': 1}
        g.phone, sent = self.phone(answers)
        g.phone.set_bluetooth(False, wait=0)
        del answers['rc']
        g.phone.set_bluetooth(False, wait=0)
        g.phone.set_bluetooth(True, wait=0)
        del sent[:], said[:]
        g.phone_back()
        self.assertEqual((sent, said), ([], ['the phone on adb did not go back: its Bluetooth was not read before this run']))

    def test_a_stopped_run_puts_the_phone_back_and_no_phone_leaves_it_alone(self):
        phone, sent = self.phone({})

        class Stopped(gate.Gate):
            def prepare(self, chosen):
                order.append(('prepare', self.phone))
                self.round_trip = False

            def log(self, text):
                pass

            def step5(self):
                if self.phone:
                    self.phone.set_bluetooth(False, wait=0)
                raise KeyboardInterrupt

        order = []
        for flags, switched in [([], True), (['--no-phone'], False)]:
            sent.clear()
            order.clear()
            with mock.patch.object(gate, 'Gate', Stopped), mock.patch.multiple(gate, phone_on_adb=lambda: phone, kept_awake=lambda: order.append('awake')), \
                    mock.patch.object(sys, 'argv', ['gate.py', 'candidate', '--steps', '5', *flags]):
                self.assertRaises(KeyboardInterrupt, gate.main)
            # What is found before starting is found of the phone the run will use.
            self.assertEqual(order, ['awake', ('prepare', phone if switched else None)])
            self.assertEqual(bool(sent), switched)
            self.assertIs(phone.bluetooth(), True)

    def test_a_phone_names_its_app_s_build_and_what_else_is_enabled(self):
        phone, _ = self.phone({**self.BUILD, 'pm list': 'package:nodomain.freeyourgadget.gadgetbridge\n'})
        self.assertEqual(phone.build('app'), ('2026.12.0-wristrs.1', '25801', 'a296'))
        self.assertTrue(phone.enabled('nodomain.freeyourgadget.gadgetbridge'))
        self.assertFalse(phone.enabled('nodomain.freeyourgadget.gadget'))
        phone, _ = self.phone({'pm list': 'package:nodomain.freeyourgadget.gadgetbridge.nightly\n'})
        self.assertTrue(phone.enabled('nodomain.freeyourgadget.gadgetbridge'))
        phone, _ = self.phone({})
        self.assertEqual(phone.build('app'), (None, None, None))
        self.assertIs(phone.enabled('app'), False)
        # A phone adb no longer reaches does not say.
        phone, _ = self.phone({'rc': 1})
        self.assertIsNone(phone.enabled('app'))

    def test_only_one_ready_phone_on_adb_is_driven(self):
        def found(listed, adb='/usr/bin/adb'):
            run = lambda argv, **kw: subprocess.CompletedProcess(argv, 0, 'List of devices attached\n' + listed, '')
            phone = gate.phone_on_adb(run, lambda name: adb)
            return phone and phone.serial
        self.assertEqual(found('FA69\tdevice\n'), 'FA69')
        self.assertIsNone(found('FA69\tunauthorized\n'))
        self.assertIsNone(found('FA69\tdevice\nemulator-5554\tdevice\n'))
        self.assertIsNone(found(''))
        self.assertIsNone(found('FA69\tdevice\n', adb=None))

    def test_the_phone_on_adb_is_turned_off_with_the_other_devices_still_asked_for(self):
        g = gate.Gate(argparse.Namespace())
        g.log = lambda text: None
        asked = []
        g.do = lambda step, action: asked.append(action)
        g.phone, sent = self.phone({})
        g.others_off(19)
        self.assertIs(g.phone.bluetooth(), False)
        self.assertEqual(g.results, [])
        self.assertTrue(asked[0].startswith('turn Bluetooth off on every other phone, and every other computer,'), asked)
        # A phone that does not take the switch is the owner's to turn off, and no failed check.
        g.alone, g.phone = False, self.phone({'svc': False})[0]
        del asked[:]
        with mock.patch.object(gate, 'until', lambda done, *a: done()):
            g.others_off(19)
        self.assertEqual(asked[0], 'the phone on adb did not turn its Bluetooth off: turn it off by hand')
        self.assertTrue(asked[1].startswith('turn Bluetooth off on every other phone'), asked)
        self.assertEqual(g.results, [])

    def test_the_radio_is_read_off_before_each_step_a_phone_spoils(self):
        g = gate.Gate(argparse.Namespace())
        g.m, g.gate_test, order = {'build_id': 'b'}, Path('gate-test.bin'), []
        g.radio_left_off = lambda step: order.append(('off', step))
        g.log = g.save = g.installed = lambda *a: None
        g.check = g.version_is = lambda *a: True
        g.do = g.ask = lambda step, what: order.append(what)
        g.cmd = lambda *a, **k: order.append(a[0]) or ''
        g.update = lambda step, *a: order.append('update') or True
        g.refusals_and_update = g.pulled_cable = g.killed_tool = lambda: order.append('update')
        g.tool = lambda *a, **k: order.append(a[0]) or (0, '[rtc] set')
        g.booted = lambda: ''
        with mock.patch.object(gate.time, 'sleep'), mock.patch('builtins.print'):
            for step, run in [(4, g.step4), (5, g.step5), (9, g.step9), (12, g.step12), (16, lambda: g.step5(16, set_first=True))]:
                order.clear()
                run()
                self.assertEqual(order[0], ('off', step))
                self.assertGreater(len(order), 1)

    def test_other_paired_devices_are_asked_off_once_a_run(self):
        g = gate.Gate(argparse.Namespace())
        asked = []
        g.do = lambda step, action: asked.append(step)
        g.check = lambda step, ok, what: ok
        g.save = g.radio_on = lambda *a: None
        g.ble = lambda *a, **k: (0, 'pong')
        g.cmd = lambda *a, **k: 'bonded devices: 1'
        g.step20()
        g.others_off(21)
        self.assertEqual(asked, [20])

    GLASS = ('[glass] page {}, changes in 59000 ms\n[glass] on the glass:\n'
             + ''.join(f'[glass]   {n} (baseline {40 * n}, 24 px) "{{}}"\n' for n in range(5)) + '[glass] frames 12, unchanged recompositions 0\n')

    def test_the_radio_row_is_read_from_page_only_while_it_is_marked(self):
        on = self.GLASS.format('bluetooth', 'Bluetooth', '\ue001', 'turn off', 'phone linked', 'pair a phone')
        self.assertEqual(gate.glass(on), ('bluetooth', ['Bluetooth', 'turn off', 'phone linked', 'pair a phone']))
        self.assertEqual(gate.radio_row(on), ('turn off', 'phone linked'))
        self.assertEqual(gate.radio_row(self.GLASS.format('bluetooth', 'Bluetooth', '\ue001', 'turn on', 'now off', 'pair a phone')), ('turn on', 'now off'))
        # As the watch draws it: Select's icon and the row's place on the strip, then the heading.
        drawn = ['\ue100', '1', '2', 'Bluetooth', 'turn off', 'starting', 'stop pairing']
        worn = '[glass] page bluetooth\r\n[glass] on the glass:\r\n' + ''.join(f'[glass]   {n} (baseline 116, 32 px) "{w}"\r\n' for n, w in enumerate(drawn))
        self.assertEqual((gate.glass(worn), gate.radio_row(worn)), (('bluetooth', drawn[1:]), ('turn off', 'starting')))
        for page, words in [('bluetooth', ['Bluetooth', '\ue001', 'pair a phone', '2 paired', 'turn off']),
                            ('bluetooth', ['Bluetooth', '\ue001', 'stop pairing', 'until 14:35', 'turn off']),
                            ('bluetooth', ['pairing', '042', '517', 'same code?', '\ue001']),
                            ('alarm-editor', ['alarm', '\ue001', 'turn on', '07:05 off', 'delete']),
                            ('face', ['Sat', '26', '16', '27', ''])]:
            self.assertIsNone(gate.radio_row(self.GLASS.format(page, *words)), words)
        self.assertEqual((gate.glass('[glass] page face\n[glass] nothing sent to the panel yet'), gate.radio_row('')), (('face', []), None))

    def test_a_failed_radio_check_records_what_page_read_and_what_the_press_got(self):
        self.assertEqual(gate.seen(self.GLASS.format('bluetooth', 'Bluetooth', '\ue001', 'turn on', 'now off', 'pair a phone')), 'turn on, over now off')
        # A row drawn another way is shown as read, not taken for a page the presses missed.
        self.assertEqual(gate.seen(self.GLASS.format('bluetooth', 'Bluetooth', '\ue001', 'pair a phone', '2 paired', 'turn off')),
                         'the bluetooth page, reading Bluetooth, pair a phone, 2 paired, turn off')
        self.assertEqual(gate.seen(self.GLASS.format('utilities', 'Utilities', 'Bluetooth', 'now off', 'alarm', 'settings')),
                         'the utilities page, reading Utilities, Bluetooth, now off, alarm, settings')
        self.assertEqual(gate.seen('[glass] page face\n[glass] nothing sent to the panel yet'), 'the face page, reading nothing')
        self.assertEqual(gate.seen('\n[gate.py] the console closed: gone\n'), 'no answer to `page`')
        dropped = '[button] injected short press Select: face lit for 3 s\n[button] the page changed under it: nothing done\n[power] 81%'
        self.assertEqual(gate.said(dropped), '[button] the page changed under it: nothing done')
        self.assertEqual(gate.said('[alarm] dismissed by an injected short press Up after 2 s; face lit for 3 s, page unchanged'),
                         '[alarm] dismissed by an injected short press Up after 2 s; face lit for 3 s, page unchanged')
        self.assertEqual(gate.said('[button] injected short press Select: face lit for 3 s\n[page] sports'), '[page] sports')
        self.assertEqual(gate.said(''), 'no answer')

    def watch(self, lands=lambda button: True, switches=True, follows=True, page='face', radio=False, marked='radio', linked='no phone', late=0):
        """A gate on a stand-in console with the pages the Bluetooth page is reached by, as
        (the gate, what it was sent, its failed checks): `lands` says whether a press moves, and
        `switches` and `follows` whether Select changes the row, and the radio. The glass is drawn
        `late` answers of `page` after the Bluetooth page opens, and after its Select."""
        at, sent, failed = {'page': page, 'row': marked, 'shown': radio, 'radio': radio, 'old': None, 'lag': 0}, [], []
        moves = {('face', 'up'): ('utilities', 'alarm-editor'), ('utilities', 'down'): ('utilities', 'bluetooth'),
                 ('utilities', 'select'): ('bluetooth', marked), ('bluetooth', 'up'): ('bluetooth', 'radio')}

        def words():
            rows = [('turn off', linked) if at['shown'] else ('turn on', 'now off'), ('pair a phone', '2 paired')]
            (row, under), (other, _) = rows if at['row'] == 'radio' else rows[::-1]
            return ['Bluetooth', row, under, other, '\ue001'] if at['page'] == 'bluetooth' else ['16', '27', '', '', '']

        def cmd(text, *a, **k):
            sent.append(text)
            button = text.removeprefix('press ')
            if text == 'ble':
                return '[ble] advertising as UNA' if at['radio'] else '[ble] off (chip asleep)'
            if text == 'page':
                # The page's name is the one up now, whatever is still on the glass.
                at['lag'] -= 1
                return self.GLASS.format(at['page'], *(at['old'] if at['lag'] >= 0 else words()))
            if text == 'press back long':
                at['page'] = 'face'
            elif not lands(button):
                return f'[button] injected short press {button.title()}: face lit for 3 s\n[button] the page changed under it: nothing done'
            elif (at['page'], at['row'], button) == ('bluetooth', 'radio', 'select'):
                at['old'], at['lag'] = words(), late
                at['shown'], at['radio'] = at['shown'] ^ switches, at['radio'] ^ follows
            elif move := moves.get((at['page'], button)):
                if move == ('bluetooth', marked):
                    at['old'], at['lag'] = words(), late
                at['page'], at['row'] = move
                return f'[button] injected short press {button.title()}: face lit for 3 s\n[page] {move[0]}, on {move[1]}'
            return f'[button] injected {"long press Back" if text.endswith("long") else f"short press {button.title()}: face lit for 3 s"}'

        g = gate.Gate(argparse.Namespace())
        g.alone = True
        g.cmd = cmd
        g.check = lambda step, ok, what: ok or failed.append(what) or False
        g.do = g.ask = lambda step, what: self.fail(f'asked of the owner: {what}')
        g.ble_state = lambda want, *a, **k: cmd('ble')
        g.booted = lambda: ''
        g.ble = lambda *a, **k: (1, 'watch not found')
        return g, sent, failed

    def run_radio(self, step, **watch):
        g, sent, failed = self.watch(**watch)
        clock = itertools.count()
        with mock.patch.object(gate.time, 'sleep'), mock.patch.object(gate.time, 'time', lambda: next(clock)):
            step(g)()
        return [text for text in sent if text.startswith('press')], failed

    def test_step_19_turns_the_radio_on_by_the_console_s_presses(self):
        g, sent, failed = self.watch()
        g.alone, g.do = False, lambda step, what: sent.append(what.partition(',')[0])
        with mock.patch.object(gate.time, 'sleep'):
            g.step19()
        self.assertEqual(failed, [])
        # The others are off before the radio comes on, and the owner is asked for nothing else.
        self.assertEqual([text for text in sent if text not in ('ble', 'page')],
                         ['turn Bluetooth off on every phone', 'press back long', 'press up', 'press down', 'press select', 'press select', 'reset'])

    def test_step_19_gives_no_select_on_a_page_or_a_row_that_is_not_the_one(self):
        to_page = ['press back long', 'press up', 'press down', 'press select']
        opened = '`press` has the Bluetooth page up, its row reading turn on (read {})'
        for lost in ('up', 'down', 'select'):
            presses, failed = self.run_radio(lambda g: g.step19, lands=lambda button: button != lost)
            self.assertEqual(presses, to_page[:to_page.index(f'press {lost}') + 1])
            page = 'face' if lost == 'up' else 'utilities'
            read = f'the {page} page, reading 16, 27; `press {lost}`: [button] the page changed under it: nothing done'
            self.assertEqual(failed, [opened.format(read), 'advertising', 'still advertising after a restart'])
        # A radio found on is left on.
        presses, failed = self.run_radio(lambda g: g.step19, radio=True)
        self.assertEqual((presses, failed), (to_page, ['the radio is off, as it was left', opened.format('turn off, over no phone')]))
        # A key's trouble opens the page on its pairing row.
        presses, failed = self.run_radio(lambda g: g.step19, marked='pairing')
        self.assertEqual((presses, failed), ([*to_page, 'press up', 'press select'], []))

    def test_step_19_fails_when_the_row_or_the_radio_does_not_follow_select(self):
        row = 'after `press select` the row reads turn off, over no phone or phone linked (read {}; `press select`: [button] injected short press Select: face lit for 3 s)'
        presses, failed = self.run_radio(lambda g: g.step19, switches=False)
        self.assertEqual(failed, [row.format('turn on, over now off')])
        self.assertEqual(presses.count('press select'), 2)
        # A radio still starting has not come on.
        self.assertEqual(self.run_radio(lambda g: g.step19, linked='starting')[1], [row.format('turn off, over starting')])
        self.assertEqual(self.run_radio(lambda g: g.step19, linked='phone linked')[1], [])
        presses, failed = self.run_radio(lambda g: g.step19, follows=False)
        self.assertEqual(failed, ['advertising', 'still advertising after a restart'])

    def test_the_radio_steps_read_page_until_the_glass_has_caught_up(self):
        to_page = ['press back long', 'press up', 'press down', 'press select']
        self.assertEqual(self.run_radio(lambda g: g.step19, late=3), ([*to_page, 'press select'], []))
        self.assertEqual(self.run_radio(lambda g: g.step23, radio=True, late=3), ([*to_page, 'press select'], []))
        # A page not drawn within its 5 s gets no Select.
        presses, failed = self.run_radio(lambda g: g.step23, radio=True, late=20)
        self.assertEqual((presses, failed[0]), (to_page, '`press` has the Bluetooth page up, its row reading turn off (read the bluetooth page, reading 16, 27)'))

    def test_step_23_turns_the_radio_off_by_the_console_s_presses(self):
        to_page = ['press back long', 'press up', 'press down', 'press select']
        self.assertEqual(self.run_radio(lambda g: g.step23, radio=True), ([*to_page, 'press select'], []))
        # A page left up is opened again, for a whole wait before Select.
        self.assertEqual(self.run_radio(lambda g: g.step23, radio=True, page='bluetooth'), ([*to_page, 'press select'], []))
        self.assertEqual(self.run_radio(lambda g: g.step23, radio=True, page='bluetooth', marked='pairing'), ([*to_page, 'press up', 'press select'], []))
        presses, failed = self.run_radio(lambda g: g.step23, radio=True, lands=lambda button: button != 'down')
        self.assertEqual((presses, failed), (to_page[:3], ['`press` has the Bluetooth page up, its row reading turn off (read the utilities page, reading 16, 27; '
                                                         '`press down`: [button] the page changed under it: nothing done)', 'the radio is off']))
        presses, failed = self.run_radio(lambda g: g.step23, radio=True, switches=False)
        self.assertEqual(failed, ['after `press select` the row reads turn on, over now off (read turn off, over no phone; '
                                  '`press select`: [button] injected short press Select: face lit for 3 s)'])
        presses, failed = self.run_radio(lambda g: g.step23, radio=True, follows=False)
        self.assertEqual(failed, ['the radio is off'])
        # A radio found off is not turned on.
        presses, failed = self.run_radio(lambda g: g.step23)
        self.assertEqual((presses, failed), (to_page, ['`press` has the Bluetooth page up, its row reading turn off (read turn on, over now off)']))

    def test_step_9_says_the_time_and_when_ten_minutes_are_up(self):
        g = gate.Gate(argparse.Namespace())
        asked = []
        g.do = g.ask = lambda step, what: asked.append(what)
        g.check = lambda step, ok, what: ok
        read = []
        g.cmd = lambda *a, **k: read.append(a) or '[ble] off (chip asleep)'
        for second, until in [(0, '14:40'), (1, '14:41'), (59, '14:41')]:
            asked.clear()
            read.clear()
            at = time.mktime((2027, 1, 2, 14, 30, second, 0, 0, -1))
            with mock.patch.object(gate.time, 'time', lambda: at if len(read) == 2 else at - 120):
                g.step9()
            self.assertIn(f'it is 14:30, so until {until} or later', asked[0])

    def test_a_failed_update_is_no_install(self):
        g = gate.Gate(argparse.Namespace())
        g.log = lambda text: None
        g.installed(21, 'the candidate over the air', False)
        g.installed(4, 'the candidate over USB', True)
        self.assertEqual(g.installs, [(4, 'the candidate over USB')])

    def test_step_16_sets_the_clock_before_the_face(self):
        g = gate.Gate(argparse.Namespace())
        order = []
        g.log = g.save = lambda *a: None
        g.ask = lambda step, what: order.append('face' if what.startswith('the face') else 'ask')
        g.check = lambda step, ok, what: ok
        g.tool = lambda *a, **k: order.append(a[0]) or (0, '[rtc] set')
        g.cmd = lambda *a, **k: ''
        g.booted = lambda: ''
        g.radio_left_off = lambda step: True
        with mock.patch.object(gate.time, 'sleep'):
            for kwargs, first in [({}, ['face', 'wrist-time.py']), ({'set_first': True}, ['wrist-time.py', 'face'])]:
                order.clear()
                g.step5(16, **kwargs)
                self.assertEqual(order[:2], first)


class DataCheck(unittest.TestCase):
    def test_an_unlisted_static_and_a_stale_entry_fail(self):
        spec = importlib.util.spec_from_file_location('check_data', Path(__file__).with_name('check-data.py'))
        c = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(c)
        listed = set(c.ALLOWED)
        self.assertEqual(c.check(listed), [])
        stale = next(iter(listed))
        problems = c.check(listed - {stale} | {'standalone_boot::NEW'})
        self.assertEqual(len(problems), 2)
        self.assertTrue(problems[0].startswith('standalone_boot::NEW: in .data'))
        self.assertTrue(problems[1].startswith(f'{stale}: listed'))


if __name__ == '__main__':
    unittest.main()
