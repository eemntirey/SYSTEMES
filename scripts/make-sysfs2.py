#!/usr/bin/env python3
"""Create a deterministic SYSFS2 disk image, optionally populated with files.

Usage:
  python scripts/make-sysfs2.py --output build/uefi/sysfs2.img
  python scripts/make-sysfs2.py --inodes 32 --data-blocks 96 \
      --add bin/hello.elf=build/userland/hello.elf ...
"""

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


def build_nodes(additions: list[tuple[str, Path]]) -> "dict[str, dict]":
    """Build a directory tree. Each node keeps its children in insertion order."""
    nodes: dict[str, dict] = {
        "/": {"name": "root", "is_dir": True, "children": [], "data": b""}
    }
    for destination, source in additions:
        dest = "/" + destination.strip("/")
        parts = [part for part in dest.split("/") if part]
        if not parts:
            raise ValueError("cannot add a file at the root path")
        parent = "/"
        for part in parts[:-1]:
            current = parent.rstrip("/") + "/" + part
            if current not in nodes:
                nodes[current] = {
                    "name": part, "is_dir": True, "children": [], "data": b""
                }
                nodes[parent]["children"].append(current)
            parent = current
        file_path = parent.rstrip("/") + "/" + parts[-1]
        if file_path in nodes:
            raise ValueError(f"duplicate path in image: {file_path}")
        nodes[file_path] = {
            "name": parts[-1],
            "is_dir": False,
            "children": [],
            "data": source.read_bytes(),
        }
        nodes[parent]["children"].append(file_path)
    return nodes


def make_image(
    inode_count: int,
    data_blocks: int,
    additions: list[tuple[str, Path]] | None = None,
) -> bytes:
    if inode_count < 1 or inode_count > SECTOR_SIZE * 8:
        raise ValueError("inode count must fit in one bitmap sector")
    if data_blocks < 1 or data_blocks > SECTOR_SIZE * 8:
        raise ValueError("data block count must fit in one bitmap sector")

    nodes = build_nodes(additions or [])
    if len(nodes) > inode_count:
        raise ValueError(f"{len(nodes)} nodes do not fit in {inode_count} inodes")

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
    # Version (2) at offset 6, sector size (512) at offset 10
    struct.pack_into("<II", superblock, 6, 2, SECTOR_SIZE)
    # Superblock fields starting at offset 14 (matching SimpleFs2Mut::parse)
    # root_inode is 0 (root directory is inode 0)
    fields = (
        total_blocks, inode_count, 0,  # root_inode = 0
        inode_bitmap_start, inode_bitmap_blocks,
        data_bitmap_start, data_bitmap_blocks,
        journal_start, JOURNAL_BLOCKS,
        inode_table_start, inode_table_blocks,
        data_start, data_blocks,
    )
    struct.pack_into("<13I", superblock, 14, *fields)
    # Generation at offset 66 (u64)
    struct.pack_into("<Q", superblock, 66, 0)
    # Checksum at offset 74
    struct.pack_into("<I", superblock, SUPERBLOCK_CRC_OFFSET, 0)
    struct.pack_into(
        "<I", superblock, SUPERBLOCK_CRC_OFFSET,
        crc32(bytes(superblock), (SUPERBLOCK_CRC_OFFSET, SUPERBLOCK_CRC_OFFSET + 4)),
    )

    # Assign inode indices in insertion order (parents before children).
    order = list(nodes.keys())
    for index, path in enumerate(order):
        nodes[path]["inode"] = index

    # Allocate contiguous data extents.
    allocated_blocks: set[int] = set()
    next_block = 0
    for path in order:
        node = nodes[path]
        if node["is_dir"]:
            node["first_block"] = next_block
            node["block_count"] = 1
            allocated_blocks.add(next_block)
            next_block += 1
        else:
            data = node["data"]
            blocks = (len(data) + SECTOR_SIZE - 1) // SECTOR_SIZE
            node["first_block"] = next_block
            node["block_count"] = blocks
            allocated_blocks.update(range(next_block, next_block + blocks))
            next_block += blocks
    if next_block > data_blocks:
        raise ValueError(
            f"files need {next_block} data blocks, image has {data_blocks}"
        )

    # Write directory entries and file contents.
    for path in order:
        node = nodes[path]
        if node["is_dir"]:
            start = (data_start + node["first_block"]) * SECTOR_SIZE
            for slot, child_path in enumerate(node["children"]):
                child_inode = nodes[child_path]["inode"]
                struct.pack_into("<I", image, start + slot * 4, child_inode)
        else:
            node["size"] = len(node["data"])
            if node["data"]:
                start = (data_start + node["first_block"]) * SECTOR_SIZE
                image[start:start + len(node["data"])] = node["data"]

    # Write inodes.
    inode_table_offset = inode_table_start * SECTOR_SIZE
    for path in order:
        node = nodes[path]
        mode = 1 if node["is_dir"] else 0
        size = len(node["children"]) * 4 if node["is_dir"] else node["size"]
        name_bytes = node["name"].encode("ascii")
        if len(name_bytes) > 46:
            raise ValueError(f"name too long: {node['name']}")
        offset = inode_table_offset + node["inode"] * INODE_SIZE
        struct.pack_into(
            "<HIII", image, offset,
            mode, size, node["first_block"], node["block_count"],
        )
        image[offset + 14:offset + 14 + len(name_bytes)] = name_bytes

    image[inode_bitmap_start * SECTOR_SIZE:(inode_bitmap_start + 1) * SECTOR_SIZE] = (
        bitmap_sector(inode_count, set(range(len(order))))
    )
    image[data_bitmap_start * SECTOR_SIZE:(data_bitmap_start + 1) * SECTOR_SIZE] = (
        bitmap_sector(data_blocks, allocated_blocks)
    )

    return bytes(image)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=Path("build/uefi/sysfs2.img"))
    parser.add_argument("--inodes", type=int, default=DEFAULT_INODES)
    parser.add_argument("--data-blocks", type=int, default=DEFAULT_DATA_BLOCKS)
    parser.add_argument(
        "--add", action="append", default=[], metavar="DEST=HOST",
        help="add a file at DEST inside the image from the HOST file",
    )
    args = parser.parse_args()

    additions: list[tuple[str, Path]] = []
    for item in args.add:
        destination, separator, host_path = item.partition("=")
        if not separator or not destination or not host_path:
            parser.error(f"invalid --add value (expected DEST=HOST): {item}")
        additions.append((destination, Path(host_path)))

    disk = make_image(args.inodes, args.data_blocks, additions)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(disk)
    filesystem_bytes = len(disk) - SECTOR_SIZE
    if filesystem_bytes > 64 * 1024:
        raise SystemExit(
            f"SYSFS2 image is too large ({filesystem_bytes} bytes > 65536 bytes)"
        )
    print(
        f"SYSFS2 disk created: {args.output} "
        f"({len(disk)} bytes; filesystem={filesystem_bytes} bytes; "
        f"guard={SECTOR_SIZE} bytes; files={len(additions)})"
    )


if __name__ == "__main__":
    main()
