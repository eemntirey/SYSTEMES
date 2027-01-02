#!/usr/bin/env python3
"""Build a FAT32 image with a small directory tree (used as UEFI ESP/test disk).

Only 8.3 upper-case names are generated. This is enough for EFI/BOOT files and
for deterministic QEMU test disks, and it avoids any host dependency on mtools
or mkfs.vfat so the image can be built on Windows as well.
"""
from __future__ import annotations

import math
import struct
from pathlib import Path

SECTOR = 512
ATTR_ARCHIVE = 0x20
ATTR_DIRECTORY = 0x10


def short_name(name: str) -> bytes:
    upper = name.upper()
    if "." in upper:
        base, ext = upper.split(".", 1)
    else:
        base, ext = upper, ""
    base = base[:8].ljust(8)
    ext = ext[:3].ljust(3)
    return (base + ext).encode("ascii")


class Fat32Builder:
    def __init__(self, total_sectors: int = 81920):
        # total_sectors = 40 MiB with 512-byte clusters.
        self.total_sectors = total_sectors
        reserved = 32
        clusters_guess = total_sectors - reserved
        while True:
            fat_sz = math.ceil((clusters_guess + 2) * 4 / SECTOR)
            clusters = total_sectors - reserved - 2 * fat_sz
            if clusters == clusters_guess:
                break
            clusters_guess = clusters
        if clusters < 65525:
            raise ValueError("image is too small for FAT32 (need >= 65525 clusters)")
        self.reserved = reserved
        self.fat_sz = fat_sz
        self.clusters = clusters
        self.data_start = reserved + 2 * fat_sz
        self.fat = [0] * (clusters + 2)
        self.fat[0] = 0x0FFFFFF8
        self.fat[1] = 0x0FFFFFFF
        self.next_free = 2
        self.image = bytearray(total_sectors * SECTOR)
        self.root_cluster = 2
        self._allocate_at(2, 1)  # root directory

    def _allocate_at(self, first: int, count: int) -> None:
        for cluster in range(first, first + count):
            self.fat[cluster] = 0x0FFFFFFF
            if cluster > 1:
                self.next_free = max(self.next_free, cluster + 1)
        for cluster in range(first, first + count - 1):
            self.fat[cluster] = cluster + 1

    def alloc_clusters(self, count: int) -> int:
        first = self.next_free
        if first + count > self.clusters + 2:
            raise ValueError("FAT32 image is full")
        self._allocate_at(first, count)
        return first

    def chain(self, first: int) -> list[int]:
        out = []
        cluster = first
        while 2 <= cluster < 0x0FFFFFF8:
            out.append(cluster)
            nxt = self.fat[cluster]
            if nxt == 0x0FFFFFFF or nxt < 2 or nxt > self.clusters + 1:
                break
            cluster = nxt
        return out

    def cluster_offset(self, cluster: int) -> int:
        return (self.data_start + (cluster - 2)) * SECTOR

    def write_chain(self, first: int, data: bytes) -> None:
        clusters = self.chain(first)
        capacity = len(clusters) * SECTOR
        if len(data) > capacity:
            raise ValueError("data exceeds cluster chain")
        for index, cluster in enumerate(clusters):
            chunk = data[index * SECTOR:(index + 1) * SECTOR]
            offset = self.cluster_offset(cluster)
            self.image[offset:offset + len(chunk)] = chunk

    @staticmethod
    def dir_entry(name11: bytes, attr: int, first_cluster: int, size: int) -> bytes:
        entry = bytearray(32)
        entry[0:11] = name11
        entry[11] = attr
        struct.pack_into("<H", entry, 20, (first_cluster >> 16) & 0xFFFF)
        struct.pack_into("<H", entry, 26, first_cluster & 0xFFFF)
        struct.pack_into("<I", entry, 28, size)
        return bytes(entry)

    def build_tree(self, tree: dict) -> None:
        self._write_dir(self.root_cluster, None, tree, is_root=True)

    def _write_dir(self, first_cluster: int, parent_cluster: int | None, tree: dict, is_root: bool) -> None:
        entries = bytearray()
        if not is_root:
            dot = self.dir_entry(short_name("."), ATTR_DIRECTORY, first_cluster, 0)
            dotdot = self.dir_entry(short_name(".."), ATTR_DIRECTORY, 0 if parent_cluster is None else parent_cluster, 0)
            entries += dot + dotdot
        for name, value in tree.items():
            if isinstance(value, dict):
                cluster = self.alloc_clusters(1)
                entries += self.dir_entry(short_name(name), ATTR_DIRECTORY, cluster, 0)
                self._write_dir(cluster, first_cluster, value, is_root=False)
            elif isinstance(value, (bytes, bytearray)):
                data = bytes(value)
                count = max(1, math.ceil(len(data) / SECTOR))
                cluster = self.alloc_clusters(count)
                self.write_chain(cluster, data)
                entries += self.dir_entry(short_name(name), ATTR_ARCHIVE, cluster, len(data))
            else:
                raise TypeError(f"unsupported tree value for {name}")
        if len(entries) > SECTOR:
            raise ValueError("directory too large for one cluster")
        self.write_chain(first_cluster, bytes(entries))

    def finalize(self) -> bytes:
        boot = bytearray(SECTOR)
        boot[0:3] = b"\xEB\x58\x90"
        boot[3:11] = b"SYSTEMES"
        struct.pack_into("<H", boot, 11, SECTOR)
        boot[13] = 1  # sectors per cluster
        struct.pack_into("<H", boot, 14, self.reserved)
        boot[16] = 2  # number of FATs
        struct.pack_into("<H", boot, 17, 0)
        struct.pack_into("<H", boot, 19, 0)
        boot[21] = 0xF8
        struct.pack_into("<H", boot, 22, 0)
        struct.pack_into("<H", boot, 24, 63)
        struct.pack_into("<H", boot, 26, 255)
        struct.pack_into("<I", boot, 28, 0)
        struct.pack_into("<I", boot, 32, self.total_sectors)
        struct.pack_into("<I", boot, 36, self.fat_sz)
        struct.pack_into("<H", boot, 40, 0)
        struct.pack_into("<H", boot, 42, 0)
        struct.pack_into("<I", boot, 44, self.root_cluster)
        struct.pack_into("<H", boot, 48, 1)
        struct.pack_into("<H", boot, 50, 6)
        boot[64] = 0x80
        boot[66] = 0x29
        struct.pack_into("<I", boot, 67, 0x53595354)
        boot[71:82] = b"SYSTEMES   "
        boot[82:90] = b"FAT32   "
        boot[510] = 0x55
        boot[511] = 0xAA
        self.image[0:SECTOR] = boot
        self.image[SECTOR * 6:SECTOR * 7] = boot
        fsinfo = bytearray(SECTOR)
        struct.pack_into("<I", fsinfo, 0, 0x41615252)
        struct.pack_into("<I", fsinfo, 484, 0x61417272)
        used = sum(1 for value in self.fat if value != 0)
        struct.pack_into("<I", fsinfo, 488, self.clusters - max(0, used - 2))
        struct.pack_into("<I", fsinfo, 492, self.next_free)
        struct.pack_into("<I", fsinfo, 508, 0xAA550000)
        self.image[SECTOR:SECTOR * 2] = fsinfo
        self.image[SECTOR * 7:SECTOR * 8] = fsinfo
        fat_bytes = b"".join(struct.pack("<I", value) for value in self.fat)
        for copy in range(2):
            start = (self.reserved + copy * self.fat_sz) * SECTOR
            self.image[start:start + len(fat_bytes)] = fat_bytes
        return bytes(self.image)


def build_esp(files: dict[str, bytes], total_sectors: int = 81920) -> bytes:
    builder = Fat32Builder(total_sectors)
    tree: dict = {}
    for path, data in files.items():
        parts = [part for part in path.strip("/").split("/") if part]
        node = tree
        for part in parts[:-1]:
            node = node.setdefault(part, {})
        node[parts[-1]] = data
    builder.build_tree(tree)
    return builder.finalize()


# FAT directory entries are generated in the 8.3 format (no VFAT LFN entries).
# Keep executable names within the eight-character basename limit while
# preserving the original ELF contents and program identity.
FAT32_PROGRAM_ALIASES = {
    "proc_test": "proctest",
    "fork_test": "forktest",
    "thread_test": "thread",
    "thread_join_test": "thrdjoin",
}


def fat32_program_filename(program: str) -> str:
    """Return the on-disk 8.3-compatible basename for a userland program."""
    filename = FAT32_PROGRAM_ALIASES.get(program, program)
    if len(filename) > 8 or not filename.isascii() or not filename.replace("_", "").isalnum():
        raise ValueError(f"program name is not a valid FAT 8.3 basename: {program}")
    return filename


def build_fat32_test_disk(path: Path, program_names: tuple[str, ...] = ("hello", "sysinfo", "fs_test", "proc_test", "fork_test")) -> None:
    """Build a FAT32 test disk with specified userland programs."""
    USERLAND_DIR = Path(__file__).resolve().parent.parent / "build" / "userland"
    files: dict[str, bytes] = {}
    for name in program_names:
        source = USERLAND_DIR / f"{name}.elf"
        if not source.exists():
            raise FileNotFoundError(f"missing userland ELF: {source} (run scripts/build-userland.py)")
        files[f"bin/{fat32_program_filename(name)}.elf"] = source.read_bytes()
    image = build_esp(files, total_sectors=81920)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(image)
    print(f"FAT32 test disk created: {path} ({len(image)} bytes)")


if __name__ == "__main__":
    import sys

    out = Path(sys.argv[1] if len(sys.argv) > 1 else "build/uefi/esp.img")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(build_esp({}))
    print(f"empty FAT32 ESP written: {out}")
