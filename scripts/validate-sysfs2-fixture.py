#!/usr/bin/env python3
"""Validate the deterministic SYSFS2 fixture against the on-disk format."""

from __future__ import annotations

import struct
import sys
from pathlib import Path

SECTOR_SIZE = 512
INODE_SIZE = 64
JOURNAL_BLOCKS = 10
CRC_OFFSET = 74
MAX_PAYLOAD_BYTES = 64 * 1024


def fail(message: str) -> None:
    raise SystemExit(f"SYSFS2 fixture invalid: {message}")


def bit_is_set(bitmap: bytes, bit: int) -> bool:
    return bool(bitmap[bit // 8] & (1 << (bit % 8)))


def crc32_superblock(sector: bytes) -> int:
    crc = 0xFFFFFFFF
    for index, byte in enumerate(sector):
        value = 0 if CRC_OFFSET <= index < CRC_OFFSET + 4 else byte
        crc ^= value
        for _ in range(8):
            crc = (crc >> 1) ^ (0xEDB88320 if crc & 1 else 0)
    return (~crc) & 0xFFFFFFFF


def validate(image: bytes) -> None:
    if len(image) < SECTOR_SIZE or len(image) % SECTOR_SIZE:
        fail("image must contain whole 512-byte sectors")
    sb = image[:SECTOR_SIZE]
    if sb[:6] != b"SYSFS2":
        fail("bad SYSFS2 signature")

    version, sector_size = struct.unpack_from("<II", sb, 6)
    if (version, sector_size) != (2, SECTOR_SIZE):
        fail("unsupported version or sector size")

    fields = struct.unpack_from("<13I", sb, 14)
    (
        total_blocks, inode_count, root_inode,
        inode_bitmap_start, inode_bitmap_blocks,
        data_bitmap_start, data_bitmap_blocks,
        journal_start, journal_blocks,
        inode_table_start, inode_table_blocks,
        data_start, data_blocks,
    ) = fields

    if struct.unpack_from("<Q", sb, 66)[0] != 0:
        fail("fixture generation must be zero")
    stored_crc = struct.unpack_from("<I", sb, CRC_OFFSET)[0]
    if crc32_superblock(sb) != stored_crc:
        fail("superblock checksum mismatch")

    # total_blocks counts every sector in this image, including sector zero
    # (the superblock). It is not a count of sectors after the superblock.
    if total_blocks * SECTOR_SIZE != len(image):
        fail("total_blocks does not match the complete image size")
    if (total_blocks - 1) * SECTOR_SIZE > MAX_PAYLOAD_BYTES:
        fail("filesystem payload exceeds 64 KiB")

    ceil = lambda value, unit: (value + unit - 1) // unit
    if not inode_count or root_inode >= inode_count:
        fail("invalid inode count or root inode")
    if journal_blocks != JOURNAL_BLOCKS:
        fail("unexpected journal length")
    if inode_bitmap_blocks < ceil(inode_count, SECTOR_SIZE * 8):
        fail("inode bitmap is too small")
    if data_bitmap_blocks < ceil(data_blocks, SECTOR_SIZE * 8):
        fail("data bitmap is too small")
    if inode_table_blocks < ceil(inode_count * INODE_SIZE, SECTOR_SIZE):
        fail("inode table is too small")

    expected_data_bitmap = inode_bitmap_start + inode_bitmap_blocks
    expected_journal = data_bitmap_start + data_bitmap_blocks
    expected_inode_table = journal_start + JOURNAL_BLOCKS
    expected_data_start = inode_table_start + inode_table_blocks
    if (
        inode_bitmap_start != 1
        or data_bitmap_start != expected_data_bitmap
        or journal_start != expected_journal
        or inode_table_start != expected_inode_table
        or data_start != expected_data_start
        or data_start + data_blocks != total_blocks
    ):
        fail("metadata regions are not contiguous or volume end is inconsistent")

    def region(start: int, count: int, label: str) -> bytes:
        end = start + count
        if start < 1 or count < 1 or end > total_blocks:
            fail(f"{label} lies outside volume bounds")
        return image[start * SECTOR_SIZE:end * SECTOR_SIZE]

    inode_bitmap = region(inode_bitmap_start, inode_bitmap_blocks, "inode bitmap")
    data_bitmap = region(data_bitmap_start, data_bitmap_blocks, "data bitmap")
    inode_table = region(inode_table_start, inode_table_blocks, "inode table")
    region(journal_start, journal_blocks, "journal")
    region(data_start, data_blocks, "data area")

    if not bit_is_set(inode_bitmap, root_inode):
        fail("root inode is not allocated")
    for bit in range(inode_count, len(inode_bitmap) * 8):
        if not bit_is_set(inode_bitmap, bit):
            fail("inode bitmap padding bits must be reserved")
    for bit in range(data_blocks, len(data_bitmap) * 8):
        if not bit_is_set(data_bitmap, bit):
            fail("data bitmap padding bits must be reserved")

    root_offset = root_inode * INODE_SIZE
    root = inode_table[root_offset:root_offset + INODE_SIZE]
    if len(root) != INODE_SIZE:
        fail("root inode record is outside inode table")
    mode, size, first_block, block_count = struct.unpack_from("<HIII", root)
    if (mode, size, first_block, block_count) != (1, 0, 0, 1):
        fail("root inode must be an empty directory owning data block zero")
    if root[14:18] != b"root":
        fail("root inode name is invalid")
    if not bit_is_set(data_bitmap, first_block):
        fail("root directory data extent is not allocated")

    # The fixture is intentionally empty apart from the root directory.
    for index in range(inode_count):
        if index != root_inode and bit_is_set(inode_bitmap, index):
            fail(f"unexpected allocated inode {index}")
    for block in range(data_blocks):
        if bit_is_set(data_bitmap, block) != (block == first_block):
            fail(f"data bitmap disagrees with root extent at block {block}")

    print(
        f"SYSFS2 fixture valid: {total_blocks} sectors "
        f"({len(image)} bytes), payload={(total_blocks - 1) * SECTOR_SIZE} bytes, "
        "generation=0"
    )


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: validate-sysfs2-fixture.py IMAGE")
    validate(Path(sys.argv[1]).read_bytes())


if __name__ == "__main__":
    main()
