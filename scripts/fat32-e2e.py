#!/usr/bin/env python3
"""Phase E end-to-end: FAT32 root filesystem + Ring 3 ELF execution.

Boots SYSTEMES (UEFI ESP built with `--features fat32`) with a FAT32 data disk
attached as virtio-blk, drives the kernel shell over the serial console and
verifies:

* the FAT32 volume is detected and mounted as the root filesystem,
* `ls`/`cat` serve FAT32 content through the VFS,
* `run /bin/hello.elf` and `run /bin/sysinfo.elf` execute real ELF64 programs
  from the FAT32 disk in Ring 3, terminate with status 0 and return control
  to the shell.

`fs_test.elf` is installed on the disk but not executed here: its mkdir/create
path needs SYSFS2 persistence, which is covered by scripts/test-e2e.py.

Works on Windows and Linux (pure Python; QEMU + OVMF required).
"""
from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

from make_esp import build_esp  # noqa: E402
from qemu_drive import find_firmware, run_qemu  # noqa: E402

OUT = ROOT / "build" / "uefi"


def main() -> int:
    esp = OUT / "esp.img"
    disk = OUT / "fat32-test.img"
    serial_log = OUT / "fat32-e2e-serial.log"
    debug_log = OUT / "fat32-e2e-debug.log"
    if not esp.exists():
        print("FAIL: missing ESP; run: python scripts/build-uefi.py fat32")
        return 2
    hello = ROOT / "build" / "userland" / "hello.elf"
    sysinfo = ROOT / "build" / "userland" / "sysinfo.elf"
    fs_test = ROOT / "build" / "userland" / "fs_test.elf"
    for program in (hello, sysinfo, fs_test):
        if not program.exists():
            print(f"FAIL: missing {program}; run: python scripts/build-userland.py")
            return 2

    # FAT32 test data disk: the Phase E programs under /bin plus a text file.
    disk.write_bytes(build_esp({
        "bin/hello.elf": hello.read_bytes(),
        "bin/sysinfo.elf": sysinfo.read_bytes(),
        "bin/fs_test.elf": fs_test.read_bytes(),
        "readme.txt": b"SYSTEMES FAT32 test disk\r\n",
    }))
    print(f"FAT32 test disk: {disk} ({disk.stat().st_size} bytes)")

    commands = [
        b"ls /\r",
        b"ls /bin\r",
        b"cat /readme.txt\r",
        b"run /bin/hello.elf\r",
        b"run /bin/sysinfo.elf\r",
        b"ps\r",
    ]
    status, output = run_qemu(
        esp, disk, commands, 6.0, 5.0, debug_log, find_firmware(),
        port=4561, wait_prompt=True,
    )
    serial_log.write_bytes(output)

    text = output.decode("latin1")
    debug = debug_log.read_text(errors="replace") if debug_log.exists() else ""
    exited_zero = text.count("[run] exited with status 0")
    prompts = text.count("systemes>")
    checks = [
        # Section 8 validation chain: UEFI boot -> kernel init -> FAT32 mount
        # -> ELF access -> Ring 3 execution -> controlled return to shell.
        ("UEFI loader started", "SYSTEMES OS 1.0 UEFI loader: start" in text),
        ("kernel entry reached", "SYSTEMES: kernel entry reached" in debug),
        ("kernel init complete", "SYSTEMES_KERNEL_OK" in debug),
        ("interactive shell started", "SYSTEMES: starting interactive shell" in debug),
        ("FAT32 detected on debug console", "SYSTEMES_TEST: rootfs FAT32 detected" in debug),
        ("FAT32 root mounted on debug console", "SYSTEMES: FAT32 root mounted from virtio-blk" in debug),
        ("shell banner on serial", "SYSTEMES OS 1.0 Shell" in text),
        ("root directory lists bin", "bin" in text),
        ("root directory lists readme", "readme.txt" in text or "READ.ME" in text.upper()),
        ("/bin lists HELLO.ELF", "HELLO.ELF" in text),
        ("/bin lists SYSINFO.ELF", "SYSINFO.ELF" in text),
        ("/bin lists FS_TEST.ELF", "FS_TEST.ELF" in text),
        ("cat serves FAT32 content", "SYSTEMES FAT32 test disk" in text),
        ("hello started from FAT32", "[run] started /bin/hello.elf (pid" in text),
        ("hello Ring 3 output", "Hello from userspace (Ring 3)!" in text),
        ("sysinfo started from FAT32", "[run] started /bin/sysinfo.elf (pid" in text),
        ("sysinfo ABI check", "sysinfo: syscall ABI version = 1" in text),
        ("sysinfo Ring 3 output", "sysinfo: this process cannot write kernel memory" in text),
        ("both programs exited 0", exited_zero == 2),
        ("shell prompt returned", prompts >= len(commands) + 1),
        ("no Ring 3 process left after ps", "no Ring 3 processes alive" in text),
        ("no kernel panic", "SYSTEMES_KERNEL_FAIL" not in text and "SYSTEMES_KERNEL_FAIL" not in debug),
        ("no Ring 3 exception", "SYSTEMES_EXCEPTION" not in text and "SYSTEMES_EXCEPTION" not in debug),
    ]
    failures = [name for name, ok in checks if not ok]
    for name, ok in checks:
        print(f"{'PASS' if ok else 'FAIL'}: {name}")
    print(f"QEMU_STATUS={status}")
    if failures:
        print(f"FAT32_E2E=FAIL ({len(failures)} checks failed)")
        return 1
    print("FAT32_E2E=PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())