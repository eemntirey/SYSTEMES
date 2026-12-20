#!/usr/bin/env python3
"""Create a deterministic, empty-but-valid SYSFS2 disk image for QEMU tests."""

from __future__ import annotations

import argparse
import struct
from pathlib import Path

SECTOR_SIZE = 512
INODE_SIZE = 64
JOURNAL_BLOCKS = 10
SUPERBLOCK_CRC_OFFSET = 74
DEFAULT_INODES = 32
DEFAULT_DATA_BLOCKS = 16


def crc32(data: bytes, zero_range: tuple[int, int] | None = None) -> int:
    crc = 0xFFFFFFFF
    for index, byte in enumerate(data):
        value = 0 if zero_range and zero_range[0] <= index < zero_range[1] else byte
        crc ^= value
        for _ in range(8):
            crc = (crc >> 1) ^ (0xEDB88320 if crc & 1 else 0)
    return (~crc) & 0xFFFFFFFF


def bitmap_sector(valid_bits: int, allocated: set[int]) -> bytes:
    bitmap = bytearray(SECTOR_SIZE)
    for bit in range(valid_bits, SECTOR_SIZE * 8):
        bitmap[bit // 8] |= 1 << (bit % 8)
    for bit in allocated:
        if bit < 0 or bit >= valid_bits:
            raise ValueError(f"allocated bitmap index out of range: {bit}")
        bitmap[bit // 8] |= 1 << (bit % 8)
    return bytes(bitmap)


def make_image(inode_count: int, data_blocks: int) -> bytes:
    if inode_count < 1 or inode_count > SECTOR_SIZE * 8:
        raise ValueError("inode count must fit in one bitmap sector")
    if data_blocks < 1 or data_blocks > SECTOR_SIZE * 8:
        raise ValueError("data block count must fit in one bitmap sector")

    inode_bitmap_start = 1
    inode_bitmap_blocks = 1
    data_bitmap_start = inode_bitmap_start + inode_bitmap_blocks
    data_bitmap_blocks = 1
    journal_start = data_bitmap_start + data_bitmap_blocks
    inode_table_start = journal_start + JOURNAL_BLOCKS
    inode_table_blocks = (inode_count * INODE_SIZE + SECTOR_SIZE - 1) // SECTOR_SIZE
    data_start = inode_table_start + inode_table_blocks
    total_blocks = data_start + data_blocks

    image = bytearray(total_blocks * SECTOR_SIZE)
    superblock = memoryview(image)[:SECTOR_SIZE]
    superblock[0:6] = b"SYSFS2"
    fields = (
        2, SECTOR_SIZE, total_blocks, inode_count, 0,
        inode_bitmap_start, inode_bitmap_blocks,
        data_bitmap_start, data_bitmap_blocks,
        journal_start, JOURNAL_BLOCKS,
        inode_table_start, inode_table_blocks,
        data_start, data_blocks,
    )
    struct.pack_into("<15I", superblock, 6, *fields)
    struct.pack_into("<Q", superblock, 66, 0)
    struct.pack_into("<I", superblock, SUPERBLOCK_CRC_OFFSET, 0)
    struct.pack_into(
        "<I", superblock, SUPERBLOCK_CRC_OFFSET,
        crc32(bytes(superblock), (SUPERBLOCK_CRC_OFFSET, SUPERBLOCK_CRC_OFFSET + 4)),
    )

    image[inode_bitmap_start * SECTOR_SIZE:(inode_bitmap_start + 1) * SECTOR_SIZE] = (
        bitmap_sector(inode_count, {0})
    )
    image[data_bitmap_start * SECTOR_SIZE:(data_bitmap_start + 1) * SECTOR_SIZE] = (
        bitmap_sector(data_blocks, {0})
    )

    root_offset = inode_table_start * SECTOR_SIZE
    struct.pack_into("<HIII", image, root_offset, 1, 0, 0, 1)
    image[root_offset + 14:root_offset + 18] = b"root"

    # One sector is kept outside the filesystem as a guard for raw-I/O tests.
    return bytes(image) + bytes(SECTOR_SIZE)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=Path("build/uefi/sysfs2.img"))
    parser.add_argument("--inodes", type=int, default=DEFAULT_INODES)
    parser.add_argument("--data-blocks", type=int, default=DEFAULT_DATA_BLOCKS)
    args = parser.parse_args()

    disk = make_image(args.inodes, args.data_blocks)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(disk)
    filesystem_bytes = len(disk) - SECTOR_SIZE
    print(
        f"SYSFS2 disk created: {args.output} "
        f"({len(disk)} bytes; filesystem={filesystem_bytes} bytes; "
        f"guard={SECTOR_SIZE} bytes)"
    )


if __name__ == "__main__":
    main()
