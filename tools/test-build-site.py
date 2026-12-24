#!/usr/bin/env python3
"""Tests for tools/build-site.py."""
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('build_site', Path(__file__).with_name('build-site.py'))
site = importlib.util.module_from_spec(spec)
spec.loader.exec_module(site)


def release(tag, *assets, draft=False, prerelease=False):
    return {'tag_name': tag, 'draft': draft, 'prerelease': prerelease,
            'assets': [{'name': a, 'size': 1, 'browser_download_url': f'https://example.org/{a}'} for a in assets]}


V6 = release('v0.6.0', 'SHA256SUMS', 'wrist-rs-0.6.0-debug.zip', 'wrist-rs-0.6.0.zip')


class Site(unittest.TestCase):
    def test_the_page_offers_the_newest_firmware_release(self):
        newer = [release('fit-encoder-v0.1.3', 'fit-encoder-0.1.3.zip'), release('v0.7.0', 'wrist-rs-0.7.0-debug.zip'),
                 release('v0.7.0', 'wrist-rs-0.7.0.zip', draft=True), release('v0.7.0-rc1', 'wrist-rs-0.7.0-rc1.zip', prerelease=True)]
        self.assertIs(site.firmware(newer + [V6, release('v0.5.0', 'wrist-rs-0.5.0.zip')]), V6)
        self.assertEqual(site.firmware(newer), {})
        self.assertEqual(site.firmwares(newer + [V6, V6]), [V6, V6])

    def test_the_guide_is_the_offered_release_s(self):
        self.assertEqual(site.fill(V6)['guide'], f'{site.REPO}/blob/v0.6.0/release/INSTALL.md')
        self.assertEqual(site.fill(V6)['href'], 'https://example.org/wrist-rs-0.6.0.zip')
        self.assertEqual(site.fill({})['guide'], f'{site.REPO}/blob/main/release/INSTALL.md')


if __name__ == '__main__':
    unittest.main()
