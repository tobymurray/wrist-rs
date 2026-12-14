#!/usr/bin/env python3
"""Run tools/release-build.py in release/toolchain.json's build_image, passing on the arguments it does not know."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
LOCAL_IMAGE = 'wrist-rs-build:local'
# Set by .github/workflows/toolchain.yml to the sha256 of the release/Dockerfile it built.
DOCKERFILE_LABEL = 'io.github.tobymurray.wrist-rs.dockerfile-sha256'
# Inside the container, whose /tmp is new in every run.
ENVIRONMENT = {'HOME': '/tmp', 'CARGO_HOME': '/tmp/wrist-rs-cargo'}
SCRIPT = ('umask 022; git config --global --add safe.directory /src; '
          'git config --global --add safe.directory /kernel; exec python3 tools/release-build.py "$@"')


def pinned_image(config):
    """toolchain.json's build_image; ValueError unless it is pinned by digest."""
    image = config.get('build_image', '')
    if not re.fullmatch(r'[a-z0-9.-]+(?:/[a-z0-9._-]+)+@sha256:[0-9a-f]{64}', image):
        raise ValueError(f'release/toolchain.json build_image {image!r} is not a published image digest: '
                         'run .github/workflows/toolchain.yml and pin the digest it prints '
                         '(release/README.md, "Moving the image forward"), or use --local-image')
    return image


def kernel_repository(config):
    """The GitHub owner/name of toolchain.json's kernel_url."""
    m = re.fullmatch(r'https://github\.com/([\w.-]+/[\w.-]+?)(?:\.git)?/?', config['kernel_url'])
    if not m:
        raise ValueError(f'release/toolchain.json kernel_url {config["kernel_url"]!r} is not a GitHub repository')
    return m[1]


def command(image, kernel, out, recipe_args, container_id, uid, gid, root=ROOT, cargo_home=None):
    """The `docker run` that builds into `out`, a new directory: the checkout at /src, UNA's kernel
    repository read-only at /kernel and `out`'s parent at /stage, as the caller's user so the outputs are theirs.
    `cargo_home`, a directory kept between builds, is CARGO_HOME, at the same path as a new one
    so that nothing the build records changes; Cargo.lock's checksums and revisions still
    decide what it compiles."""
    env = [arg for name, value in ENVIRONMENT.items() for arg in ('--env', f'{name}={value}')]
    cache = ['-v', f'{cargo_home}:{ENVIRONMENT["CARGO_HOME"]}'] if cargo_home else []
    return ['docker', 'run', '--rm', '--platform', 'linux/amd64', '--user', f'{uid}:{gid}', *env,
            '--workdir', '/src', '--entrypoint', 'bash',
            '-v', f'{root}:/src', '-v', f'{kernel}:/kernel:ro', '-v', f'{out.parent}:/stage', *cache,
            image, '-c', SCRIPT, '--',
            '--kernel', '/kernel', '--out', f'/stage/{out.name}', '--container-id', container_id, *recipe_args]


def docker(*args, capture=False):
    print('+ docker', *args, flush=True)
    result = subprocess.run(['docker', *args], check=True, stdout=subprocess.PIPE if capture else None, text=True)
    return result.stdout.strip() if capture else None


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--kernel', type=Path, help='a una-kernel-public checkout at toolchain.json kernel_commit')
    ap.add_argument('--out', type=Path, help='new directory for the candidate')
    ap.add_argument('--cargo-home', type=Path,
                    help="a directory outside the checkout to keep Cargo's downloads in between builds")
    ap.add_argument('--local-image', action='store_true',
                    help=f'build release/Dockerfile as {LOCAL_IMAGE} and use it; not reproducible against CI')
    ap.add_argument('--pins', action='store_true',
                    help='print build_image, kernel_repository and kernel_commit as GitHub step outputs')
    a, recipe_args = ap.parse_known_args()
    config = json.loads((ROOT/'release/toolchain.json').read_text())
    if a.pins:
        print(f'build_image={pinned_image(config)}\nkernel_repository={kernel_repository(config)}\n'
              f'kernel_commit={config["kernel_commit"]}')
        return
    if not a.kernel or not a.out:
        ap.error('--kernel and --out are required')
    kernel, out = a.kernel.resolve(), a.out.resolve()
    if not kernel.is_dir():
        raise ValueError(f'{kernel} is not a directory: clone una-kernel-public at toolchain.json kernel_commit')
    if out.exists():
        raise ValueError(f'{out} exists: use a new directory')
    if ROOT in out.parents:
        raise ValueError('--out must be outside the checkout')
    cargo_home = a.cargo_home.resolve() if a.cargo_home else None
    if cargo_home and (cargo_home == ROOT or ROOT in cargo_home.parents):
        raise ValueError('--cargo-home must be outside the checkout')
    if a.local_image:
        docker('build', '--platform', 'linux/amd64', '-t', LOCAL_IMAGE, '-f', str(ROOT/'release/Dockerfile'),
               str(ROOT/'release'))
        image = LOCAL_IMAGE
        container_id = 'unpinned ' + docker('image', 'inspect', '--format', '{{.Id}}', image, capture=True)
        print('Not the pinned build_image: this candidate is not expected to match CI.', file=sys.stderr)
    else:
        image = container_id = pinned_image(config)
        docker('pull', '--platform', 'linux/amd64', image)
        built = docker('image', 'inspect', '--format', f'{{{{index .Config.Labels "{DOCKERFILE_LABEL}"}}}}', image,
                       capture=True)
        if built != hashlib.sha256((ROOT/'release/Dockerfile').read_bytes()).hexdigest():
            raise ValueError('build_image was not built from this release/Dockerfile: publish it with '
                             'toolchain.yml and pin the new digest, or use --local-image')
    out.parent.mkdir(parents=True, exist_ok=True)
    if cargo_home:
        # Made here, or Docker makes it as root.
        cargo_home.mkdir(parents=True, exist_ok=True)
    argv = command(image, kernel, out, recipe_args, container_id, os.getuid(), os.getgid(), cargo_home=cargo_home)
    print('+', *argv, flush=True)
    sys.exit(subprocess.run(argv).returncode)


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as e:
        sys.exit(str(e))
