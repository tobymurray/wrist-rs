#!/usr/bin/env python3
"""Build the simulator's module for each published firmware release, each from its own tag's crates.

    tools/build-simulator.py releases.json _site/simulator
    tools/build-simulator.py --tree _site/simulator    # this checkout alone, as "dev"

A tag's adapter is the site/simulator/current it carries, or else site/simulator/vA.B here. A
release that has none, or does not build, is left out of versions.json.
"""
import functools
import hashlib
import http.client
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import urllib.request
import zipfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORK = ROOT / 'target/simulator'
SITE = 'site/simulator'
CRATE = 'wasm32-unknown-unknown/release/simulator.wasm'
TOOLCHAIN = json.loads((ROOT / 'release/toolchain.json').read_text())['stable']


def tool(name):
    spec = importlib.util.spec_from_file_location(name.replace('-', '_'), ROOT / 'tools' / f'{name}.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


site = tool('build-site')


def git(*args, cwd=ROOT):
    return subprocess.run(['git', *args], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


def app_crc(release):
    """The CRC the watch shows: its app.bin's, which the user zip holds."""
    with urllib.request.urlopen(site.user_zip(release)['browser_download_url'], timeout=60) as r, zipfile.ZipFile(io.BytesIO(r.read())) as z:
        return f"{zlib.crc32(z.read('app.bin')):08X}"


class Version:
    """A release, or this checkout for `None`."""

    def __init__(self, release=None):
        self.release = release
        tag = self.tag = release and release['tag_name']
        self.name = tag or 'dev'
        self.adapter = 'current' if not tag or git('ls-tree', tag, f'{SITE}/current') else tag.rpartition('.')[0]
        self.tree = WORK / 'trees' / tag if tag else ROOT
        self.crate = self.tree / SITE / self.adapter
        self.target = WORK / 'build' / self.name

    def has_adapter(self):
        return self.adapter == 'current' or (ROOT / SITE / self.adapter).is_dir()

    def check_out(self):
        if not self.tag:
            return
        shutil.rmtree(self.tree, ignore_errors=True)
        self.tree.parent.mkdir(parents=True, exist_ok=True)
        git('-c', 'advice.detachedHead=false', 'clone', '--quiet', '--shared', '--branch', self.tag, str(ROOT), str(self.tree))
        if self.adapter != 'current':
            shutil.rmtree(self.tree / SITE, ignore_errors=True)
            shutil.copytree(ROOT / SITE, self.tree / SITE, ignore=shutil.ignore_patterns('Cargo.lock', 'target'))

    @functools.cached_property
    def env(self):
        env = dict(os.environ, RUSTUP_TOOLCHAIN=TOOLCHAIN, CARGO_TARGET_DIR=str(self.target), SIM_VERSION=self.name.removeprefix('v'))
        if (self.tree / 'tools/firmware_build.py').exists():
            env['SIM_BUILD'] = subprocess.run([sys.executable, 'tools/firmware_build.py'], cwd=self.tree, check=True, capture_output=True, text=True).stdout.strip()
        return dict(env, SIM_CRC=app_crc(self.release)) if self.tag else env

    def cargo(self, *args, **kwargs):
        # The image's own versions of everything it links.
        shutil.copy2(self.tree / 'apps/standalone-boot/Cargo.lock', self.crate / 'Cargo.lock')
        return subprocess.run(['cargo', *args], cwd=self.crate, env=self.env, check=True, **kwargs)

    def digest(self):
        """What the module is built from, for a tag."""
        h = hashlib.sha256(f"{git('rev-parse', self.tag + '^{commit}')} {TOOLCHAIN}".encode())
        h.update(Path(__file__).read_bytes())
        if self.adapter != 'current':
            for name in ['sim', self.adapter]:
                for f in sorted((ROOT / SITE / name).rglob('*')):
                    if f.suffix in ('.rs', '.toml'):
                        h.update(f.read_bytes())
        return h.hexdigest()[:16]

    def build(self):
        """The module's path, built unless this tag's is already here."""
        kept = WORK / 'modules' / f'{self.name}-{self.digest()}.wasm' if self.tag else None
        if kept and kept.exists():
            return kept
        self.check_out()
        self.cargo('build', '--release', '--lib', '--target', 'wasm32-unknown-unknown')
        if not kept:
            return self.target / CRATE
        kept.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(self.target / CRATE, kept)
        return kept


def main():
    source, out = sys.argv[1], Path(sys.argv[2])
    releases = [None] if source == '--tree' else site.firmwares(json.loads(Path(source).read_text()))
    out.mkdir(parents=True, exist_ok=True)
    versions = []
    for release in releases:
        name = release['tag_name'] if release else 'dev'
        try:
            version = Version(release)
            if not version.has_adapter():
                print(f'{name}: no adapter')
                continue
            shutil.copyfile(version.build(), out / f'{name}.wasm')
        except (OSError, KeyError, http.client.HTTPException, zipfile.BadZipFile, subprocess.CalledProcessError) as e:
            print(getattr(e, 'stderr', None) or '', file=sys.stderr)
            print(f"::error title=Simulator::{name} did not build, and is left out: {e}")
            if source == '--tree':
                sys.exit(1)
            continue
        versions.append({'name': name, 'date': release['published_at'][:10] if release else ''})
        (out / 'versions.json').write_text(json.dumps(versions))


if __name__ == '__main__':
    main()
