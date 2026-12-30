#!/usr/bin/env python3
"""Build a minimal bootable UEFI ISO9660 image with El Torito EFI boot.

Only the Python standard library is used, so the ISO can be produced on
Windows and Linux without xorriso/mkisofs. The El Torito boot image is the
FAT32 ESP image (ESP.IMG) which contains /EFI/BOOT/BOOTX64.EFI and KERNEL.BIN.
"""

from __future__ import annotations

import argparse
import struct
from pathlib import Path

SECTOR = 2048


def both16(value: int) -> bytes:
    return struct.pack("<H", value) + struct.pack(">H", value)


def both32(value: int) -> bytes:
    return struct.pack("<I", value) + struct.pack(">I", value)


def pad(data: bytes, size: int, fill: bytes = b"\x00") -> bytes:
    return data[:size].ljust(size, fill)


def dir_record(name: bytes, extent: int, size: int, is_dir: bool) -> bytes:
    date = bytes([126, 12, 30, 0, 0, 0, 0])
    record = bytearray()
    record.append(0)  # length placeholder
    record.append(0)  # extended attribute record length
    record += both32(extent)
    record += both32(size)
    record += date
    record.append(0x02 if is_dir else 0x00)
    record.append(0)  # file unit size
    record.append(0)  # interleave gap size
    record += both16(1)
    record.append(len(name))
    record += name
    if len(name) % 2 == 0:
        record.append(0)
    record[0] = len(record)
    return bytes(record)


def path_table_record(extent: int, parent: int, name: bytes, big_endian: bool) -> bytes:
    endian = ">" if big_endian else "<"
    record = bytearray()
    record.append(len(name))
    record.append(0)
    record += struct.pack(endian + "I", extent)
    record += struct.pack(endian + "H", parent)
    record += name
    if len(name) % 2 != 0:
        record.append(0)
    return bytes(record)


def make_iso(esp_image: bytes, bootx64: bytes, kernel: bytes) -> bytes:
    root_lba = 21
    efi_lba = 22
    boot_lba = 23
    catalog_lba = 24
    bootx64_lba = 25
    kernel_lba = bootx64_lba + (len(bootx64) + SECTOR - 1) // SECTOR
    esp_lba = kernel_lba + (len(kernel) + SECTOR - 1) // SECTOR
    total_sectors = esp_lba + (len(esp_image) + SECTOR - 1) // SECTOR

    image = bytearray(total_sectors * SECTOR)

    def write_sector(lba: int, data: bytes) -> None:
        image[lba * SECTOR:(lba + 1) * SECTOR] = pad(data, SECTOR)

    # Directory contents (extents occupy one sector each).
    root = bytearray()
    root += dir_record(b"\x00", root_lba, SECTOR, True)
    root += dir_record(b"\x01", root_lba, SECTOR, True)
    root += dir_record(b"EFI", efi_lba, SECTOR, True)
    root += dir_record(b"ESP.IMG;1", esp_lba, len(esp_image), False)
    write_sector(root_lba, bytes(root))

    efi = bytearray()
    efi += dir_record(b"\x00", efi_lba, SECTOR, True)
    efi += dir_record(b"\x01", root_lba, SECTOR, True)
    efi += dir_record(b"BOOT", boot_lba, SECTOR, True)
    write_sector(efi_lba, bytes(efi))

    boot = bytearray()
    boot += dir_record(b"\x00", boot_lba, SECTOR, True)
    boot += dir_record(b"\x01", efi_lba, SECTOR, True)
    boot += dir_record(b"BOOTX64.EFI;1", bootx64_lba, len(bootx64), False)
    boot += dir_record(b"KERNEL.BIN;1", kernel_lba, len(kernel), False)
    write_sector(boot_lba, bytes(boot))

    # Path tables (little-endian at LBA 19, big-endian at LBA 20).
    l_table = path_table_record(root_lba, 1, b"\x00", False)
    l_table += path_table_record(efi_lba, 1, b"EFI", False)
    l_table += path_table_record(boot_lba, 2, b"BOOT", False)
    m_table = path_table_record(root_lba, 1, b"\x00", True)
    m_table += path_table_record(efi_lba, 1, b"EFI", True)
    m_table += path_table_record(boot_lba, 2, b"BOOT", True)
    write_sector(19, l_table)
    write_sector(20, m_table)

    # El Torito boot catalog: EFI validation entry + no-emulation initial entry.
    catalog = bytearray(SECTOR)
    catalog[0] = 0x01
    catalog[1] = 0xEF  # EFI platform ID
    catalog[4:28] = pad(b"SYSTEMES OS 1.0", 24)
    catalog[30] = 0x55
    catalog[31] = 0xAA
    checksum = (-sum(struct.unpack_from("<16H", catalog, 0))) & 0xFFFF
    struct.pack_into("<H", catalog, 28, checksum)
    catalog[32] = 0x88  # bootable
    catalog[33] = 0x00  # no emulation
    struct.pack_into("<H", catalog, 32 + 6, 0)  # 0: firmware maps the whole boot image
    struct.pack_into("<I", catalog, 32 + 8, esp_lba)  # load RBA
    write_sector(catalog_lba, bytes(catalog))

    # Primary Volume Descriptor (sector 16).
    pvd = bytearray(SECTOR)
    pvd[0] = 1
    pvd[1:6] = b"CD001"
    pvd[6] = 1
    pvd[8:40] = pad(b"SYSTEMES", 32, b" ")
    pvd[40:72] = pad(b"SYSTEMES_OS_1_0", 32, b" ")
    pvd[80:88] = both32(total_sectors)
    pvd[120:124] = both16(1)
    pvd[124:128] = both16(1)
    pvd[128:132] = both16(SECTOR)
    path_table_size = len(l_table)
    pvd[132:140] = both32(path_table_size)
    struct.pack_into("<I", pvd, 140, 19)
    struct.pack_into(">I", pvd, 148, 20)
    pvd[156:190] = dir_record(b"\x00", root_lba, SECTOR, True)
    pvd[190:318] = pad(b"", 128, b" ")
    pvd[318:446] = pad(b"", 128, b" ")
    pvd[446:574] = pad(b"", 128, b" ")
    pvd[574:702] = pad(b"SYSTEMES make-iso.py", 128, b" ")
    pvd[702:739] = pad(b"", 37, b" ")
    pvd[739:776] = pad(b"", 37, b" ")
    pvd[776:813] = pad(b"", 37, b" ")
    date17 = b"2026123000000000" + b"0"
    for offset in (813, 830, 847, 864):
        pvd[offset:offset + 17] = date17
    pvd[881] = 1
    write_sector(16, bytes(pvd))

    # Boot Record Volume Descriptor (sector 17).
    bvd = bytearray(SECTOR)
    bvd[0] = 0
    bvd[1:6] = b"CD001"
    bvd[6] = 1
    bvd[7:39] = pad(b"EL TORITO SPECIFICATION", 32)
    struct.pack_into("<I", bvd, 71, catalog_lba)
    write_sector(17, bytes(bvd))

    # Volume Descriptor Set Terminator (sector 18).
    terminator = bytearray(SECTOR)
    terminator[0] = 255
    terminator[1:6] = b"CD001"
    terminator[6] = 1
    write_sector(18, bytes(terminator))

    # File data.
    image[bootx64_lba * SECTOR:bootx64_lba * SECTOR + len(bootx64)] = bootx64
    image[kernel_lba * SECTOR:kernel_lba * SECTOR + len(kernel)] = kernel
    image[esp_lba * SECTOR:esp_lba * SECTOR + len(esp_image)] = esp_image
    return bytes(image)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=Path("build/uefi/systemes-os-1.0.iso"))
    parser.add_argument("--esp", type=Path, default=Path("build/uefi/esp.img"))
    parser.add_argument("--loader", type=Path, default=Path("build/uefi/BOOTX64.EFI"))
    parser.add_argument("--kernel", type=Path, default=Path("build/uefi/KERNEL.BIN"))
    args = parser.parse_args()
    for path in (args.esp, args.loader, args.kernel):
        if not path.exists():
            raise SystemExit(f"missing input: {path} (run scripts/build-uefi.py)")
    iso = make_iso(args.esp.read_bytes(), args.loader.read_bytes(), args.kernel.read_bytes())
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(iso)
    print(f"ISO image: {args.output} ({len(iso)} bytes)")


if __name__ == "__main__":
    main()
