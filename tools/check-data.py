#!/usr/bin/env python3
"""Fails when the release image's .data, which costs flash, holds a static not listed here."""
import argparse
import glob
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
ELF = ROOT/'apps/standalone-boot/target/thumbv8m.main-none-eabihf/release/standalone-boot'

# Statics that start at a value; one that starts empty belongs in .bss, through wrist_logic::maybe::Maybe.
ALLOWED = {
    'standalone_boot::NAV',
    'standalone_boot::alarm::EDITOR',
    'standalone_boot::alarm::WAKE_TEST_LATE',
    'standalone_boot::ble::SENSOR',
    'standalone_boot::glass::STRESS_EVERY_MS',
    'standalone_boot::imu::ACTIVITY',
    'standalone_boot::imu::FOUND',
    'standalone_boot::panel_dma::EDGE',
    'standalone_boot::panel_dma::HALF',
    'standalone_boot::power::MASK',
    'standalone_boot::sleep::ENABLED',
    'embassy_stm32::rcc::STOP_RESTORE',
    'embassy_stm32::time_driver::driver::DRIVER',
    '<embassy_stm32::_generated::peripherals::USB_OTG_HS as embassy_stm32::usb::_version::SealedInstance>::state::STATE',
}


def llvm_nm():
    sysroot = subprocess.run(['rustc', '--print', 'sysroot'], capture_output=True, text=True, check=True).stdout.strip()
    found = glob.glob(f'{sysroot}/lib/rustlib/*/bin/llvm-nm') or [shutil.which('llvm-nm')]
    if not found[0]:
        sys.exit('check-data: no llvm-nm; `rustup component add llvm-tools`')
    return found[0]


def data_symbols(elf):
    """The demangled names of the sized symbols in .data."""
    out = subprocess.run([llvm_nm(), '-C', '-S', '--defined-only', str(elf)], capture_output=True, text=True, check=True).stdout
    names = set()
    for line in out.splitlines():
        fields = line.split(' ', 3)
        if len(fields) == 4 and fields[2] in 'dD' and int(fields[1], 16) > 0:
            names.add(re.sub(r' \(\.\d+\)$', '', fields[3]))
    return names


def check(names):
    """What is wrong with .data holding `names`, one line each."""
    return [f'{n}: in .data, so in flash; start it at zero or list it in tools/check-data.py' for n in sorted(names - ALLOWED)] + [
        f'{n}: listed in tools/check-data.py but no longer in .data' for n in sorted(ALLOWED - names)]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('elf', nargs='?', type=Path, default=ELF)
    problems = check(data_symbols(parser.parse_args().elf))
    for p in problems:
        print(p, file=sys.stderr)
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
