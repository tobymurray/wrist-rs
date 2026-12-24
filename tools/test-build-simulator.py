#!/usr/bin/env python3
"""Tests for tools/build-simulator.py."""
import contextlib
import http.client
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock
import zipfile
import zlib

spec = importlib.util.spec_from_file_location('build_simulator', Path(__file__).with_name('build-simulator.py'))
sim = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sim)


class Simulator(unittest.TestCase):
    def test_a_release_s_own_adapter_comes_before_its_series(self):
        with mock.patch.object(sim, 'git', return_value='040000 tree 0\tsite/simulator/current'):
            self.assertEqual(sim.Version({'tag_name': 'v0.6.1'}).adapter, 'current')
        with mock.patch.object(sim, 'git', return_value=''):
            self.assertEqual(sim.Version({'tag_name': 'v0.6.0'}).adapter, 'v0.6')
            self.assertFalse(sim.Version({'tag_name': 'v0.0.9'}).has_adapter())

    def test_the_crc_is_the_app_s_and_not_the_whole_image_s(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'wrist-rs-0.6.0.zip'
            with zipfile.ZipFile(path, 'w') as z:
                z.writestr('app.bin', b'app')
                z.writestr('first-install/Apps/ImageInstaller/image.bin', b'loader and app')
            release = {'tag_name': 'v0.6.0', 'assets': [{'name': path.name, 'browser_download_url': path.as_uri()}]}
            self.assertEqual(sim.app_crc(release), f"{zlib.crc32(b'app'):08X}")

    def test_a_release_that_fails_leaves_the_others_listed(self):
        for error in [http.client.IncompleteRead(b''), KeyboardInterrupt()]:
            with self.subTest(error=error), tempfile.TemporaryDirectory() as d:
                d = Path(d)
                (d / 'm.wasm').write_bytes(b'')
                releases = [{'tag_name': t, 'published_at': '2026-01-01T00:00:00Z', 'draft': False, 'prerelease': False,
                             'assets': [{'name': f'{t}.zip'}]} for t in ['v0.6.0', 'v0.5.0']]
                (d / 'releases.json').write_text(json.dumps(releases))
                with mock.patch.object(sim, 'git', return_value=''), mock.patch.object(sim.Version, 'has_adapter', return_value=True), \
                        mock.patch.object(sim.Version, 'build', side_effect=[d / 'm.wasm', error]), \
                        mock.patch.object(sim.sys, 'argv', ['', str(d / 'releases.json'), str(d / 'out')]), \
                        contextlib.redirect_stdout(io.StringIO()):
                    try:
                        sim.main()
                    except KeyboardInterrupt:
                        pass
                self.assertEqual([v['name'] for v in json.loads((d / 'out/versions.json').read_text())], ['v0.6.0'])


if __name__ == '__main__':
    unittest.main()
