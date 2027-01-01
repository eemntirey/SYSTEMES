#!/usr/bin/env python3
"""End-to-end validation of SYSTEMES OS 1.0 in QEMU/OVMF.

Steps:
1. Boot the UEFI ESP with a fresh SYSFS2 disk (userland ELFs + persistence test).
2. Reboot with the same disk and verify the file persisted and ELFs still run.
3. Boot again and type `version` through the PS/2 keyboard (QEMU sendkey).

Exit code 0 only when every check passes.
"""

from __future__ import annotations

import argparse
import os
import socket
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
from qemu_drive import find_firmware, run_qemu  # noqa: E402
from qemu_test_harness import command_exit_statuses  # noqa: E402

import importlib.util  # noqa: E402

_spec = importlib.util.spec_from_file_location("make_sysfs2", ROOT / "scripts" / "make-sysfs2.py")
_make_sysfs2 = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_make_sysfs2)
make_image = _make_sysfs2.make_image

UEFI_DIR = ROOT / "build" / "uefi"
USERLAND_DIR = ROOT / "build" / "userland"
ESP = UEFI_DIR / "esp.img"
ISO = UEFI_DIR / "systemes-os-1.0.iso"


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    raise SystemExit(1)


def require(condition: bool, message: str) -> None:
    if not condition:
        fail(message)
    print(f"PASS: {message}")


def listing_after(serial: str, command: str) -> str:
    """Return only the output of the last execution of a shell command."""
    marker = f"systemes> {command}"
    index = serial.rfind(marker)
    if index == -1:
        return ""
    rest = serial[index + len(marker):]
    end = rest.find("systemes>")
    return rest[: end if end != -1 else len(rest)]


def run_serial(disk: Path, commands: list[str], label: str, timeout: float = 5.0,
               iso: bool = False) -> str:
    debug_log = UEFI_DIR / f"e2e-debug-{label}.log"
    status, output = run_qemu(
        ESP, disk, [command.encode() + b"\r" for command in commands],
        7.0, timeout, debug_log, find_firmware(), port=4555,
        iso=ISO if iso else None, wait_prompt=True,
    )
    (UEFI_DIR / f"e2e-serial-{label}.log").write_bytes(output)
    serial = output.decode("latin1").replace("\r", "")
    debug = debug_log.read_bytes().decode("latin1", errors="replace")
    require("SYSTEMES_KERNEL_OK" in debug, f"[{label}] kernel boot marker present")
    require("SYSTEMES_KERNEL_FAIL" not in debug, f"[{label}] no kernel failure marker")
    require("starting interactive shell" in debug, f"[{label}] interactive shell started")
    require("systemes>" in serial, f"[{label}] shell prompt reached over serial")
    return serial


def build_fresh_disk(path: Path) -> None:
    additions = []
    for name in ("hello", "sysinfo", "fs_test", "thread_test", "thread_join_test"):
        source = USERLAND_DIR / f"{name}.elf"
        if not source.exists():
            fail(f"missing userland ELF: {source} (run scripts/build-userland.py)")
        additions.append((f"bin/{name}.elf", source))
    image = make_image(32, 256, additions)
    path.write_bytes(image)
    print(f"INFO: test disk {path} ({len(image)} bytes)")


def keyboard_boot(debug_log: Path) -> str:
    code, vars_src = find_firmware()
    code_local = UEFI_DIR / "OVMF_CODE.fd"
    vars_local = UEFI_DIR / "OVMF_VARS.fd"
    code_local.write_bytes(code.read_bytes())
    vars_local.write_bytes(vars_src.read_bytes())
    if debug_log.exists():
        debug_log.unlink()

    def rel(path: Path) -> str:
        return os.path.relpath(path, ROOT).replace("\\", "/")

    cmd = [
        "qemu-system-x86_64", "-cpu", "max", "-machine", "q35", "-m", "512M",
        "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={rel(code_local)}",
        "-drive", f"if=pflash,format=raw,unit=1,file={rel(vars_local)}",
        "-drive", f"file={rel(ESP)},format=raw,if=ide", "-boot", "order=c",
        "-serial", "tcp:127.0.0.1:4555,server,nowait",
        "-monitor", "tcp:127.0.0.1:4556,server,nowait",
        "-debugcon", f"file:{rel(debug_log)}", "-global", "isa-debugcon.iobase=0xe9",
        "-display", "none", "-no-reboot", "-no-shutdown",
    ]
    proc = subprocess.Popen(cmd, cwd=ROOT, stdin=subprocess.DEVNULL,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def connect(port: int) -> socket.socket:
        deadline = time.time() + 10
        while time.time() < deadline:
            try:
                return socket.create_connection(("127.0.0.1", port), timeout=1)
            except OSError:
                time.sleep(0.1)
        fail(f"cannot connect to QEMU port {port}")

    serial = connect(4555)
    monitor = connect(4556)
    chunks: list[bytes] = []

    def reader() -> None:
        serial.settimeout(0.5)
        while True:
            try:
                data = serial.recv(4096)
            except socket.timeout:
                if proc.poll() is not None:
                    break
                continue
            except OSError:
                break
            if not data:
                break
            chunks.append(data)

    thread = threading.Thread(target=reader, daemon=True)
    thread.start()
    try:
        deadline = time.time() + 25
        while time.time() < deadline and proc.poll() is None:
            if b"systemes>" in b"".join(chunks):
                break
            time.sleep(0.1)
        time.sleep(0.4)
        for key in ("v", "e", "r", "s", "i", "o", "n", "ret"):
            monitor.sendall(f"sendkey {key}\n".encode())
            time.sleep(0.15)
        time.sleep(2.0)
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
        thread.join(timeout=2)
        for connection in (monitor, serial):
            try:
                connection.close()
            except OSError:
                pass
    return b"".join(chunks).decode("latin1").replace("\r", "")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--skip-build", action="store_true")
    args = parser.parse_args()

    if not args.skip_build:
        for script in ("build-userland.py", "build-uefi.py", "make-iso.py"):
            result = subprocess.run([sys.executable, str(ROOT / "scripts" / script)], cwd=ROOT)
            if result.returncode != 0:
                fail(f"{script} failed with status {result.returncode}")
    if not ESP.exists():
        fail(f"missing {ESP} (run scripts/build-uefi.py)")

    disk = UEFI_DIR / "e2e-sysfs2.img"
    build_fresh_disk(disk)

    # Boot 1: interactive shell commands, SYSFS2 files, ELF Ring 3 programs.
    first = run_serial(disk, [
        "version",
        "uptime",
        "meminfo",
        "cpuinfo",
        "ls",
        "ls /bin",
        "mkdir /persist",
        "touch /persist/note.txt",
        "write /persist/note.txt hello persistent os",
        "cat /persist/note.txt",
        "ls /persist",
        "run /bin/hello.elf",
        "run /bin/sysinfo.elf",
        "run /bin/fs_test.elf",
        "run /bin/thread_test.elf",
        "run /bin/thread_join_test.elf",
        "ps",
    ], "boot1")
    require("SYSTEMES OS 1.0 (kernel 0.1.0)" in first, "version command output")
    require("Physical memory" in first or "free frames" in first.lower() or "Memory" in first, "meminfo output")
    require("hello.elf" in first and "sysinfo.elf" in first and "fs_test.elf" in first and "thread_test.elf" in first and "thread_join_test.elf" in first, "userland ELFs listed on SYSFS2")
    require("hello persistent os" in first, "write + cat persistent file")
    require("Hello from userspace (Ring 3)!" in first, "hello.elf Ring 3 output")
    require("sysinfo: syscall ABI version = 1" in first, "sysinfo.elf syscall output")
    require("fs_test: PASS" in first, "fs_test.elf file/directory syscalls")
    require("thread_test: PASS" in first, "thread_test.elf SYS_CLONE tests PASS")
    require("thread_join_test: PASS" in first, "thread_join_test.elf SYS_JOIN tests PASS")
    statuses = command_exit_statuses(first)
    require(len(statuses) == 5, f"all five ELFs reported an exit status (got {statuses})")
    require(all(status == 0 for status in statuses),
            f"all five ELFs returned status 0 (got {statuses})")

    # Cleanup test: create temp resources, remove them, verify nothing remains.
    cleanup = run_serial(disk, [
        "mkdir /e2e_cleanup",
        "touch /e2e_cleanup/tmp.txt",
        "write /e2e_cleanup/tmp.txt cleanup data",
        "rm /e2e_cleanup/tmp.txt",
        "rm /e2e_cleanup",
        "ls /",
    ], "cleanup")
    cleanup_listing = listing_after(cleanup, "ls /")
    require("e2e_cleanup" not in cleanup_listing,
            "cleanup dir removed from root listing")
    require("tmp.txt" not in cleanup_listing,
            "cleanup tmp file removed (not present in root listing)")

    require("IOAPIC IRQ1 routed to vector 0x21" in (UEFI_DIR / "e2e-debug-boot1.log").read_text(errors="replace"), "IOAPIC IRQ1 routing programmed")

    # Boot 2: same disk, check persistence and that ELFs still execute.
    second = run_serial(disk, [
        "cat /persist/note.txt",
        "ls /persist",
        "ls /bin",
        "run /bin/hello.elf",
        "run /bin/thread_join_test.elf",
    ], "boot2")
    require("hello persistent os" in second, "persistent file survives reboot")
    require("note.txt" in second, "persistent directory entry survives reboot")
    require("hello.elf" in second and "sysinfo.elf" in second and "fs_test.elf" in second and "thread_test.elf" in second and "thread_join_test.elf" in second, "userland ELFs survive reboot")
    require("[run] exited with status 0" in second and "Hello from userspace (Ring 3)!" in second, "ELF runs again after reboot")
    require("thread_join_test: PASS" in second, "thread_join_test.elf SYS_JOIN tests PASS on reboot")
    require(all(status == 0 for status in command_exit_statuses(second)),
            f"post-reboot ELFs all returned status 0 (got {command_exit_statuses(second)})")

    # Boot 3: UEFI El Torito ISO boot, then run commands from the ISO session.
    if not ISO.exists():
        fail(f"missing {ISO} (run scripts/make-iso.py)")
    iso_boot = run_serial(disk, ["version", "cat /persist/note.txt", "run /bin/hello.elf", "run /bin/thread_join_test.elf"],
                          "iso", iso=True)
    require("SYSTEMES OS 1.0 (kernel 0.1.0)" in iso_boot, "ISO boot reaches the shell and runs version")
    require("hello persistent os" in iso_boot, "ISO boot mounts the persistent SYSFS2 disk")
    require("Hello from userspace (Ring 3)!" in iso_boot, "ISO boot runs an ELF program in Ring 3")
    require("thread_join_test: PASS" in iso_boot, "ISO boot runs thread_join_test.elf SYS_JOIN tests PASS")
    require(all(status == 0 for status in command_exit_statuses(iso_boot)),
            f"ISO boot ELFs all returned status 0 (got {command_exit_statuses(iso_boot)})")

    # Boot 4: PS/2 keyboard input through QEMU monitor sendkey.
    keyboard_debug = UEFI_DIR / "e2e-debug-keyboard.log"
    typed = keyboard_boot(keyboard_debug)
    require("systemes>" in typed, "keyboard boot reached shell prompt")
    require("SYSTEMES OS 1.0 (kernel 0.1.0)" in typed, "PS/2 keyboard typed 'version' and ran it")
    require("IOAPIC IRQ1 routed to vector 0x21" in keyboard_debug.read_text(errors="replace"), "keyboard IRQ1 routed")

    print("E2E RESULT: PASS")
    sys.exit(0)


if __name__ == "__main__":
    main()
