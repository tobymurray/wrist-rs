#!/usr/bin/env python3
"""Packs combine-image.py's image as an .ota the bootloader installs from UNA BOOT (HARDWARE.md, "UNA's image header")."""
import argparse, base64, struct, subprocess, sys, zlib

LOADER = (0x08060000, 32 * 1024)
MAX_FILE = 0x08400000 - LOADER[0]
SP_MIN = 0x20000000
SP_MAX = 0x2026FFF0
HEADER = struct.Struct('<IIII44sI')
UPDATE = 1


def keys(pem_text):
    lines = [line.strip() for line in pem_text.splitlines()]
    def after(marker):
        return base64.b64decode(lines[lines.index(marker) + 1])
    key, iv = after('-----BEGIN KEY-----'), after('-----BEGIN IV KEY-----')
    if len(key) != 32 or len(iv) != 16:
        raise ValueError('not an AES-256 key and IV')
    return key, iv


def aes(data, key, iv, decrypt=False):
    command = ['openssl', 'enc', '-aes-256-cbc', '-nopad', '-K', key.hex(), '-iv', iv.hex()]
    return subprocess.run(command + (['-d'] if decrypt else []), input=data,
                          capture_output=True, check=True).stdout


def pad(image):
    image += bytes(-len(image) % 16)
    if (len(image) - 16) % 512 == 0:
        image += bytes(16)
    return image


def pack(image, key, iv, version, libc=(0, 0, 0)):
    image = pad(image)
    crc = zlib.crc32(image)
    payload = aes(struct.pack('<IIII', len(image), crc, 0, 0) + image, key, iv)
    major, minor, patch = version
    user = struct.pack('<BBxxBBBx24sBBBx8x', 1, UPDATE, patch, minor, major, b'',
                       libc[2], libc[1], libc[0])
    header = HEADER.pack(1, zlib.crc32(payload), len(payload), crc, user, 0)[:-4]
    return header + struct.pack('<I', zlib.crc32(header)) + payload


def unpack(ota, key, iv):
    """The padded image; ValueError for any CRC, length or type that does not match."""
    if len(ota) < HEADER.size + 16:
        raise ValueError('shorter than a header and a subheader')
    fmt, payload_crc, length, crc, user, header_crc = HEADER.unpack_from(ota)
    payload = ota[HEADER.size:]
    if zlib.crc32(ota[:HEADER.size - 4]) != header_crc:
        raise ValueError('header CRC')
    if fmt != 1 or user[1] != UPDATE or length != len(payload) or length % 16:
        raise ValueError('not an update .ota')
    if zlib.crc32(payload) != payload_crc:
        raise ValueError('payload CRC')
    plain = aes(payload, key, iv, decrypt=True)
    size, inner_crc = struct.unpack_from('<II', plain)
    image = plain[16:]
    if size != len(image) or zlib.crc32(image) != inner_crc or inner_crc != crc:
        raise ValueError('image CRC')
    return image


def vectors_ok(data, base, size):
    """The watch's own check, crates/wrist-flash/src/vectors.rs."""
    if len(data) < 8:
        return False
    sp, reset = struct.unpack_from('<II', data)
    return SP_MIN <= sp <= SP_MAX and reset & 1 == 1 and base <= reset & ~1 < base + size


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument('--key', required=True, help="SecurityKeys.pem from una-kernel-public's una-bootloader/Software/Keys")
    p.add_argument('--version', required=True, help='A.B.C, written in the header')
    p.add_argument('image', help="combine-image.py's output")
    p.add_argument('ota')
    a = p.parse_args()
    version = tuple(int(n) for n in a.version.split('.'))
    if len(version) != 3 or not all(0 <= n < 256 for n in version):
        sys.exit('version must be A.B.C, each below 256')
    image = open(a.image, 'rb').read()
    if not vectors_ok(image, *LOADER):
        sys.exit('image does not start with the loader')
    key, iv = keys(open(a.key).read())
    ota = pack(image, key, iv, version)
    if len(ota) > MAX_FILE:
        sys.exit(f'.ota is {len(ota)} bytes, over the bootloader\'s {MAX_FILE}')
    if unpack(ota, key, iv)[:len(image)] != image:
        sys.exit('the .ota does not decrypt to the image')
    open(a.ota, 'wb').write(ota)
    print(f'image {len(image)} B, .ota {len(ota)} B, image CRC-32 {zlib.crc32(pad(image)):08X}')


if __name__ == '__main__':
    main()
