#!/usr/bin/env python3
"""Extract the flat kernel image from the linked ELF64 kernel and report extents."""
from __future__ import annotations

import struct
import sys
from pathlib import Path

KERNEL_BASE = 0x0200_0000


def parse_elf(path: Path):
    data = path.read_bytes()
    if data[:4] != b'\x7fELF' or data[4] != 2:
        raise SystemExit('not an ELF64 file')
    e_shoff, = struct.unpack_from('<Q', data, 40)
    e_shentsize, e_shnum, e_shstrndx = struct.unpack_from('<HHH', data, 58)
    sections = []
    for i in range(e_shnum):
        off = e_shoff + i * e_shentsize
        name, typ, flags, addr, offset, size, link, info, align, entsize = struct.unpack_from('<IIQQQQIIQQ', data, off)
        sections.append({'name': name, 'type': typ, 'flags': flags, 'addr': addr, 'offset': offset, 'size': size,
                         'link': link, 'entsize': entsize})
    shstr = sections[e_shstrndx]
    names = data[shstr['offset']:shstr['offset'] + shstr['size']]

    def name_of(idx: int) -> str:
        start = sections[idx]['name']
        end = names.find(b'\0', start)
        return names[start:end].decode('utf-8', 'replace')

    for i, sec in enumerate(sections):
        sec['name_str'] = name_of(i)
    return data, sections


def extract(path: Path, out: Path):
    data, sections = parse_elf(path)
    # Find __kernel_image_end in .symtab
    image_end = None
    for sec in sections:
        if sec['type'] == 2:  # SHT_SYMTAB
            strtab = sections[sec['link']]
            strings = data[strtab['offset']:strtab['offset'] + strtab['size']]
            count = sec['size'] // sec['entsize']
            for i in range(count):
                off = sec['offset'] + i * sec['entsize']
                st_name, st_info, st_other, st_shndx, st_value, st_size = struct.unpack_from('<IBBHQQ', data, off)
                end = strings.find(b'\0', st_name)
                name = strings[st_name:end].decode('utf-8', 'replace')
                if name == '__kernel_image_end':
                    image_end = st_value
    if image_end is None:
        raise SystemExit('__kernel_image_end symbol missing')
    image_bytes = image_end - KERNEL_BASE
    if image_bytes <= 0:
        raise SystemExit('invalid kernel image extent')
    image = bytearray(image_bytes)
    for sec in sections:
        if not (sec['flags'] & 0x2):  # SHF_ALLOC
            continue
        if sec['type'] == 8:  # NOBITS
            continue
        if sec['type'] == 1 and sec['size'] > 0:
            start = sec['addr'] - KERNEL_BASE
            if start < 0 or start + sec['size'] > image_bytes:
                raise SystemExit(f"section {sec['name_str']} outside kernel extent")
            image[start:start + sec['size']] = data[sec['offset']:sec['offset'] + sec['size']]
    out.write_bytes(image)
    return image_bytes, len(image)


def main():
    elf = Path(sys.argv[1])
    out = Path(sys.argv[2])
    extent, written = extract(elf, out)
    print(f'KERNEL_IMAGE_BYTES={extent}')
    print(f'KERNEL_BIN_BYTES={written}')


if __name__ == '__main__':
    main()
