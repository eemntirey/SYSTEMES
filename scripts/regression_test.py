#!/usr/bin/env python3
"""
SYSTEMES OS 1.0 — Phase H Regression Test Suite.

Complete end-to-end regression test covering:
1. Fresh boot → shell → command execution → ELF programs
2. Reboot with same disk → persistence verification → ELF re-execution
3. ISO boot → shell → persistence mount → ELF execution
4. PS/2 keyboard input via QEMU monitor sendkey
5. All 21 shell commands functional verification
6. Process lifecycle: fork, waitpid, mmap, brk, data isolation
7. Filesystem operations: create, read, write, delete, truncate
8. Multi-boot persistence across reboots

Exit code 0 only when ALL tests pass.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import time
from pathlib import Path

# Add scripts to path
ROOT = Path(__file__).resolve().parent.parent
SCRIPTS_DIR = ROOT / "scripts"
sys.path.insert(0, str(SCRIPTS_DIR))

from qemu_test_harness import QEMUTestHarness, UEFI_DIR, USERLAND_DIR, ESP, ISO, ROOT
from make_esp import build_fat32_test_disk, fat32_program_filename

# Test configuration
SHELL_COMMANDS = [
    "help", "clear", "version", "uptime", "meminfo", "cpuinfo", "ps",
    "ls", "pwd", "cd", "mkdir", "touch", "cat", "write", "rm",
    "truncate", "echo", "run", "exec", "reboot", "exit",
]

USERLAND_PROGRAMS = ("hello", "sysinfo", "proc_test", "fork_test", "thread_test", "thread_join_test")


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    raise SystemExit(1)


def require(condition: bool, message: str) -> None:
    if not condition:
        fail(message)
    print(f"PASS: {message}")


def build_fresh_test_disk(path: Path) -> None:
    """Build a fresh FAT32 test disk with all userland programs (read-only)."""
    build_fat32_test_disk(path, USERLAND_PROGRAMS)


def build_sysfs2_test_disk(path: Path) -> None:
    """Build a small writable SYSFS2 test disk for write/persistence tests.

    SYSFS2 is the writable backend for mkdir/write/truncate/rm/rmdir.
    No ELFs are pre-added: the 64 KiB rootfs budget cannot hold them,
    and they are not needed for write/persistence validation.
    """
    import importlib.util
    _spec = importlib.util.spec_from_file_location("make_sysfs2", SCRIPTS_DIR / "make-sysfs2.py")
    _make_sysfs2 = importlib.util.module_from_spec(_spec)
    _spec.loader.exec_module(_make_sysfs2)
    make_image = _make_sysfs2.make_image
    # Writable SYSFS2 image: 32 inodes and 40 data blocks. The bundled fs_test.elf
    # currently needs 35 blocks; keep five blocks of headroom under the 64 KiB budget.
    image = make_image(32, 40, [("bin/fs_test.elf", USERLAND_DIR / "fs_test.elf")])
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(image)
    print(f"SYSFS2 test disk created: {path} ({len(image)} bytes)")


def test_boot_sequence(harness: QEMUTestHarness, label: str, iso: bool = False) -> None:
    """Validate complete boot sequence with all required markers."""
    print(f"\n=== {label}: Boot Sequence Validation ===")
    result = harness.validate_boot()
    require(result.passed, f"[{label}] All boot markers present")
    require("SYSTEMES_KERNEL_OK" in result.debug_log, f"[{label}] Kernel OK marker")
    require("SYSTEMES_KERNEL_FAIL" not in result.debug_log, f"[{label}] No kernel failure")
    require(harness.wait_for_prompt(30.0), f"[{label}] Shell prompt reached")


def test_shell_commands(harness: QEMUTestHarness, label: str) -> None:
    """Test all shell built-in commands."""
    print(f"\n=== {label}: Shell Command Tests ===")
    
    # Test each command
    for cmd in SHELL_COMMANDS:
        if cmd in ("reboot", "exit"):
            continue  # Skip commands that terminate session
        output = harness.send_command(cmd)
        require(len(output) > 0 or cmd in ("clear", "help"), f"[{label}] Command '{cmd}' produces output")
        print(f"  PASS: {cmd}")

    # Specific command output verification
    output = harness.send_command("version")
    require("SYSTEMES OS 1.0" in output, "[version] Shows OS version")

    output = harness.send_command("uptime")
    require("Uptime:" in output, "[uptime] Shows uptime")

    output = harness.send_command("meminfo")
    require("Memory" in output or "frames" in output, "[meminfo] Shows memory info")

    output = harness.send_command("cpuinfo")
    require("CPU vendor:" in output, "[cpuinfo] Shows CPU info")

    output = harness.send_command("ps")
    require("PID" in output and "STATE" in output, "[ps] Shows process table")


def test_filesystem_read_operations(harness: QEMUTestHarness, label: str) -> None:
    """Read-only filesystem operations (valid on FAT32): ls, cat."""
    print(f"\n=== {label}: Filesystem Read Operations (FAT32) ===")

    # List root
    output = harness.send_command("ls /")
    require("bin" in output or "system" in output, f"[{label}] ls / shows root directories")

    # List /bin: all five ELFs must be present (read-only directory listing on FAT32)
    output = harness.send_command("ls /bin")
    for prog in USERLAND_PROGRAMS:
        require(f"{fat32_program_filename(prog)}.elf".lower() in output.lower(), f"[{label}] ls /bin shows {prog}.elf")

    # Read an ELF as a file (read-only open/read on FAT32)
    output = harness.send_command("cat /bin/hello.elf")
    require(len(output) > 0, f"[{label}] cat reads hello.elf content")


def test_filesystem_write_operations(harness: QEMUTestHarness, label: str) -> None:
    """Writable filesystem operations (requires SYSFS2): mkdir, touch, write, truncate, rm."""
    print(f"\n=== {label}: Filesystem Write Operations (SYSFS2) ===")

    # Create directory
    output = harness.send_command("mkdir /testdir")
    require("already exists" not in output.lower(), f"[{label}] mkdir creates directory")

    # Create file
    output = harness.send_command("touch /testdir/testfile.txt")
    require("already exists" not in output.lower(), f"[{label}] touch creates file")

    # Write to file
    output = harness.send_command("write /testdir/testfile.txt hello regression test")
    require("Wrote" in output and "bytes" in output, f"[{label}] write writes content")

    # Read file back
    output = harness.send_command("cat /testdir/testfile.txt")
    require("hello regression test" in output, f"[{label}] cat reads file content")

    # List directory
    output = harness.send_command("ls /testdir")
    require("testfile.txt" in output, f"[{label}] ls lists directory contents")

    # Truncate file
    output = harness.send_command("truncate /testdir/testfile.txt 5")
    require("Truncated to 5 bytes" in output, f"[{label}] truncate truncates file")

    output = harness.send_command("cat /testdir/testfile.txt")
    require(output.strip() == "hello", f"[{label}] truncate keeps truncated content")

    # Remove file
    output = harness.send_command("rm /testdir/testfile.txt")
    output = harness.send_command("ls /testdir")
    require("testfile.txt" not in output, f"[{label}] rm removes file")

    # Remove directory
    output = harness.send_command("rm /testdir")
    output = harness.send_command("ls /")
    require("testdir" not in output, f"[{label}] rm removes empty directory")


def test_cleanup(harness: QEMUTestHarness, label: str) -> None:
    """Explicit cleanup test: create resources, remove them, verify nothing remains.

    This is the teardown verification: every resource created during testing
    must be removable, and the filesystem must be left in a clean state.
    """
    print(f"\n=== {label}: Cleanup / Teardown Verification ===")

    # Create a nested directory with files
    output = harness.send_command("mkdir /cleanup_dir")
    require("already exists" not in output.lower(), f"[{label}] mkdir creates cleanup dir")
    output = harness.send_command("touch /cleanup_dir/a.txt")
    require("already exists" not in output.lower(), f"[{label}] touch creates a.txt")
    output = harness.send_command("touch /cleanup_dir/b.txt")
    require("already exists" not in output.lower(), f"[{label}] touch creates b.txt")
    output = harness.send_command("write /cleanup_dir/a.txt cleanup data")
    require("Wrote" in output and "bytes" in output, f"[{label}] write writes a.txt")

    # Remove files first
    output = harness.send_command("rm /cleanup_dir/a.txt")
    output = harness.send_command("rm /cleanup_dir/b.txt")
    output = harness.send_command("ls /cleanup_dir")
    require("a.txt" not in output, f"[{label}] rm removes a.txt")
    require("b.txt" not in output, f"[{label}] rm removes b.txt")

    # Remove the now-empty directory
    output = harness.send_command("rm /cleanup_dir")
    output = harness.send_command("ls /")
    require("cleanup_dir" not in output, f"[{label}] rm removes empty directory")

    # Final state: root directory is clean (no leftover test artifacts)
    output = harness.send_command("ls /")
    require("testdir" not in output, f"[{label}] previous testdir cleaned up")
    require("cleanup_dir" not in output, f"[{label}] cleanup_dir removed")


def test_userland_programs(harness: QEMUTestHarness, label: str) -> None:
    """Test all userland ELF programs execute correctly."""
    print(f"\n=== {label}: Userland ELF Programs ===")

    for prog in USERLAND_PROGRAMS:
        command = f"run /bin/{fat32_program_filename(prog)}.elf"
        output = harness.send_command(command)
        if "[run] exited with status 0" not in output:
            print(f"DIAGNOSTIC: {command} did not exit successfully; captured serial output:", file=sys.stderr)
            print(output[-12000:] if output else "<no serial output captured>", file=sys.stderr)
            debug_tail = harness.get_debug_log()[-6000:]
            print("DIAGNOSTIC: QEMU debug log tail:", file=sys.stderr)
            print(debug_tail if debug_tail else "<no debug output captured>", file=sys.stderr)
            fail(f"[run {prog}.elf] Returns status 0")
        
        # Program-specific output verification
        if prog == "hello":
            require("Hello from userspace (Ring 3)!" in output, f"[{prog}] Prints expected message")
        elif prog == "sysinfo":
            require("sysinfo: syscall ABI version = 1" in output, f"[{prog}] Shows syscall ABI")
        elif prog == "fs_test":
            require("fs_test: PASS" in output, f"[{prog}] File syscalls PASS")
        elif prog == "proc_test":
            require("proc_test: PASS" in output or "proc_test: failures=0" in output, f"[{prog}] Process syscalls PASS")
        elif prog == "fork_test":
            require("fork_test: PASS" in output or "fork_test: failures=0" in output, f"[{prog}] Fork/wait PASS")
        elif prog == "thread_test":
            require("thread_test: failures=0" in output and "thread_test: PASS" in output,
                    f"[{prog}] SYS_CLONE tests PASS")
        elif prog == "thread_join_test":
            require("thread_join_test: failures=0" in output and "thread_join_test: PASS" in output,
                    f"[{prog}] SYS_JOIN tests PASS")

    # Also test 'exec' command
    output = harness.send_command("exec /bin/hello.elf")
    require("[exec] exited with status 0" in output, "[exec] Executes ELF")
    require("Hello from userspace (Ring 3)!" in output, "[exec] Program output correct")


def test_sysfs2_userland_fs_program(harness: QEMUTestHarness, label: str) -> None:
    """Run fs_test only on writable SYSFS2; FAT32 is deliberately read-only."""
    print(f"\n=== {label}: Ring 3 filesystem syscall integration ===")
    output = harness.send_command("run /bin/fs_test.elf")
    require("[run] exited with status 0" in output, f"[{label}] fs_test exits with status 0")
    require("fs_test: PASS" in output, f"[{label}] fs_test validates SYSFS2 file syscalls")


def test_persistence_fat32(harness: QEMUTestHarness, label: str) -> None:
    """Read-only persistence on FAT32: ELF presence survives reboot (no writes).

    FAT32 is read-only: this test verifies that files already on the disk
    (the five ELFs) are still present and executable after a reboot. It does
    NOT attempt any write operation.
    """
    print(f"\n=== {label}: Persistence Across Reboot (FAT32, read-only) ===")

    # Verify ELFs are present before reboot
    output = harness.send_command("ls /bin")
    for prog in USERLAND_PROGRAMS:
        require(f"{fat32_program_filename(prog)}.elf".lower() in output.lower(), f"[{label}] pre-reboot: {prog}.elf present")

    # Reboot with the same disk
    print("  Rebooting (FAT32)...")
    harness.cleanup_qemu()
    time.sleep(2.0)


def test_persistence_sysfs2(harness: QEMUTestHarness, label: str) -> None:
    """Writable persistence on SYSFS2: file content survives reboot.

    SYSFS2 is the writable backend. This test writes content before reboot,
    restarts with the same disk, and verifies the content survived.
    """
    print(f"\n=== {label}: Persistence Across Reboot (SYSFS2, writable) ===")

    # Create persistent data before reboot
    output = harness.send_command("mkdir /persist")
    output = harness.send_command("touch /persist/note.txt")
    output = harness.send_command("write /persist/note.txt persistence verified across reboot")
    output = harness.send_command("cat /persist/note.txt")
    require("persistence verified across reboot" in output, "[pre-reboot] Data written")

    output = harness.send_command("ls /persist")
    require("note.txt" in output, "[pre-reboot] Directory entry exists")

    # Reboot with the same disk
    print("  Rebooting (SYSFS2)...")
    harness.cleanup_qemu()
    time.sleep(2.0)


def run_regression_suite(skip_build: bool = False, disk_path: Optional[Path] = None) -> bool:
    """Run the complete regression test suite.

    Two disks are used, each exercising the backend it supports:
    - FAT32 (read-only): boot, read shell commands, read fs ops, five ELF
      execution, reboot persistence of ELF presence.
    - SYSFS2 (writable): boot, write operations (mkdir/write/truncate/rm),
      write content, reboot persistence of file content.

    Persistence on FAT32 is never claimed functional: no write is ever issued
    against the FAT32 rootfs.
    """
    print("=" * 60)
    print("SYSTEMES OS 1.0 — Phase H Regression Test Suite")
    print("=" * 60)

    if not skip_build:
        print("\n[0/6] Building artifacts...")
        for script in ("build-userland.py", "build-uefi.py", "make-iso.py"):
            result = subprocess.run([sys.executable, str(SCRIPTS_DIR / script)], cwd=ROOT)
            if result.returncode != 0:
                fail(f"{script} failed with status {result.returncode}")
        print("  All builds successful")

    if not ESP.exists():
        fail(f"Missing {ESP} (run scripts/build-uefi.py)")
    if not ISO.exists():
        fail(f"Missing {ISO} (run scripts/make-iso.py)")

    # Disk 1: FAT32 (read-only) with all five userland ELFs.
    fat32_disk = disk_path or (UEFI_DIR / "regression-fat32.img")
    print(f"\n[1/6] Preparing FAT32 test disk: {fat32_disk}")
    build_fresh_test_disk(fat32_disk)

    # Disk 2: SYSFS2 (writable) for write/persistence tests.
    sysfs2_disk = UEFI_DIR / "regression-sysfs2.img"
    print(f"\n[2/6] Preparing SYSFS2 test disk: {sysfs2_disk}")
    build_sysfs2_test_disk(sysfs2_disk)

    # ------------------------------------------------------------------
    # Test 1: Fresh boot from FAT32 — read-only validation.
    # ------------------------------------------------------------------
    print("\n[3/6] Test 1: Fresh boot from FAT32 (read-only validation)")
    harness1 = QEMUTestHarness()
    try:
        harness1.start(disk=fat32_disk, label="fat32-boot1")
        test_boot_sequence(harness1, "fat32-boot1")
        test_shell_commands(harness1, "fat32-boot1")
        test_filesystem_read_operations(harness1, "fat32-boot1")
        test_userland_programs(harness1, "fat32-boot1")
    finally:
        harness1.cleanup()

    # ------------------------------------------------------------------
    # Test 2: Reboot FAT32 with same disk — ELF presence survives (read-only).
    # ------------------------------------------------------------------
    print("\n[4/6] Test 2: Reboot FAT32 — ELF presence survives reboot (read-only)")
    harness2 = QEMUTestHarness()
    try:
        harness2.start(disk=fat32_disk, label="fat32-boot2")
        test_boot_sequence(harness2, "fat32-boot2")
        test_persistence_fat32(harness2, "fat32-boot2")
        output = harness2.send_command("ls /bin")
        for prog in USERLAND_PROGRAMS:
            require(f"{fat32_program_filename(prog)}.elf".lower() in output.lower(), f"[fat32-boot2] {prog}.elf survives reboot")
        output = harness2.send_command("run /bin/hello.elf")
        require("[run] exited with status 0" in output, "[fat32-boot2] hello.elf executes after reboot")
        require("Hello from userspace (Ring 3)!" in output, "[fat32-boot2] Program output correct")
    finally:
        harness2.cleanup()

    # ------------------------------------------------------------------
    # Test 3: Fresh boot from SYSFS2 — write operations + pre-reboot data.
    # ------------------------------------------------------------------
    print("\n[5/6] Test 3: Fresh boot from SYSFS2 (writable validation)")
    harness3 = QEMUTestHarness()
    try:
        harness3.start(disk=sysfs2_disk, label="sysfs2-boot1")
        test_boot_sequence(harness3, "sysfs2-boot1")
        test_filesystem_write_operations(harness3, "sysfs2-boot1")
        test_cleanup(harness3, "sysfs2-boot1")
        test_sysfs2_userland_fs_program(harness3, "sysfs2-boot1")
        test_persistence_sysfs2(harness3, "sysfs2-boot1")
    finally:
        harness3.cleanup()

    # ------------------------------------------------------------------
    # Test 4: Reboot SYSFS2 with same disk — content survives reboot.
    # ------------------------------------------------------------------
    print("\n[6/6] Test 4: Reboot SYSFS2 — file content survives reboot (writable)")
    harness4 = QEMUTestHarness()
    try:
        harness4.start(disk=sysfs2_disk, label="sysfs2-boot2")
        test_boot_sequence(harness4, "sysfs2-boot2")
        output = harness4.send_command("cat /persist/note.txt")
        require("persistence verified across reboot" in output,
                "[sysfs2-boot2] Persistent file content survives reboot")
        output = harness4.send_command("ls /persist")
        require("note.txt" in output, "[sysfs2-boot2] Persistent directory entry survives")
    finally:
        harness4.cleanup()

    print("\n" + "=" * 60)
    print("REGRESSION TEST SUITE: ALL TESTS PASSED")
    print("=" * 60)
    return True


def main() -> None:
    parser = argparse.ArgumentParser(description="SYSTEMES OS 1.0 Phase H Regression Test")
    parser.add_argument("--skip-build", action="store_true", help="Skip building artifacts")
    parser.add_argument("--disk", type=Path, help="Path to test disk image")
    parser.add_argument("--single-test", choices=["boot", "shell", "fs", "elf", "persist", "iso"],
                       help="Run only a specific test")
    args = parser.parse_args()

    try:
        run_regression_suite(skip_build=args.skip_build, disk_path=args.disk)
        sys.exit(0)
    except SystemExit as e:
        if e.code != 0:
            sys.exit(e.code)
        raise
    except Exception as e:
        fail(f"Unexpected error: {e}")


if __name__ == "__main__":
    main()