#!/usr/bin/env python3
"""Packs combine-image.py's image as an .ota, which the watch's bootloader installs from UNA BOOT.

The format is UNA's (una-kernel-public, firmware_packer/encrypt_firmware.py): a 64-byte header,
then AES-256-CBC over a 16-byte subheader and the image. The key is UNA's published
SecurityKeys.pem, read from the caller's copy.
"""
import argparse, base64, struct, subprocess, sys, zlib

ORIGIN = 0x08060000
LOADER_END = ORIGIN + 32 * 1024
# The bootloader writes from ORIGIN to the end of bank 2 and refuses a larger file.
MAX_FILE = 0x08400000 - ORIGIN
SRAM, SRAM_SPAN = 0x20000000, 0x270000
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
    # Bootloaders up to 0.1.1 check the CRC early on a size of 16 + a multiple of 512.
    if (len(image) - 16) % 512 == 0:
        image += bytes(16)
    return image


def pack(image, key, iv, version, libc=(0, 0, 0)):
    """libc (0, 0, 0) skips the bootloader's check of the installed shared library."""
    image = pad(image)
    crc = zlib.crc32(image)
    payload = aes(struct.pack('<IIII', len(image), crc, 0, 0) + image, key, iv)
    major, minor, patch = version
    user = struct.pack('<BBxxBBBx24sBBBx8x', 1, UPDATE, patch, minor, major, b'',
                       libc[2], libc[1], libc[0])
    header = HEADER.pack(1, zlib.crc32(payload), len(payload), crc, user, 0)[:-4]
    return header + struct.pack('<I', zlib.crc32(header)) + payload


def unpack(ota, key, iv):
    """The image an .ota carries, after every check the bootloader makes of the file."""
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


def check_vectors(image):
    """The loader's vector table must lead: the bootloader jumps through it."""
    sp, reset = struct.unpack_from('<II', image)
    if sp - SRAM > SRAM_SPAN or not ORIGIN <= reset < LOADER_END or not reset & 1:
        sys.exit(f'image does not start with the loader (SP {sp:#010x}, reset {reset:#010x})')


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
    check_vectors(image)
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
