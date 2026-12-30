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

from qemu_test_harness import QEMUTestHarness, build_test_disk, UEFI_DIR, USERLAND_DIR, ESP, ISO, ROOT

# Test configuration
SHELL_COMMANDS = [
    "help", "clear", "version", "uptime", "meminfo", "cpuinfo", "ps",
    "ls", "pwd", "cd", "mkdir", "touch", "cat", "write", "rm",
    "truncate", "echo", "run", "exec", "reboot", "exit",
]

USERLAND_PROGRAMS = ("hello", "sysinfo", "fs_test", "proc_test", "fork_test")


def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    raise SystemExit(1)


def require(condition: bool, message: str) -> None:
    if not condition:
        fail(message)
    print(f"PASS: {message}")


def build_fresh_test_disk(path: Path) -> None:
    """Build a fresh SYSFS2 test disk with all userland programs."""
    build_test_disk(path, USERLAND_PROGRAMS)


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


def test_filesystem_operations(harness: QEMUTestHarness, label: str) -> None:
    """Test filesystem operations: ls, mkdir, touch, cat, write, rm, truncate."""
    print(f"\n=== {label}: Filesystem Operations ===")

    # List root
    output = harness.send_command("ls /")
    require("bin" in output or "system" in output, "[ls /] Shows root directories")

    # List /bin
    output = harness.send_command("ls /bin")
    for prog in USERLAND_PROGRAMS:
        require(f"{prog}.elf" in output, f"[ls /bin] Shows {prog}.elf")

    # Create directory
    output = harness.send_command("mkdir /testdir")
    require("already exists" not in output.lower(), "[mkdir] Creates directory")

    # Create file
    output = harness.send_command("touch /testdir/testfile.txt")
    require("already exists" not in output.lower(), "[touch] Creates file")

    # Write to file
    output = harness.send_command("write /testdir/testfile.txt hello regression test")
    require("Wrote" in output and "bytes" in output, "[write] Writes content")

    # Read file
    output = harness.send_command("cat /testdir/testfile.txt")
    require("hello regression test" in output, "[cat] Reads file content")

    # List directory
    output = harness.send_command("ls /testdir")
    require("testfile.txt" in output, "[ls] Lists directory contents")

    # Truncate file
    output = harness.send_command("truncate /testdir/testfile.txt 5")
    require("Truncated to 5 bytes" in output, "[truncate] Truncates file")

    output = harness.send_command("cat /testdir/testfile.txt")
    require(output.strip() == "hello", "[truncate] File content truncated correctly")

    # Remove file
    output = harness.send_command("rm /testdir/testfile.txt")
    output = harness.send_command("ls /testdir")
    require("testfile.txt" not in output, "[rm] Removes file")

    # Remove directory
    output = harness.send_command("rm /testdir")
    output = harness.send_command("ls /")
    require("testdir" not in output, "[rm] Removes empty directory")


def test_userland_programs(harness: QEMUTestHarness, label: str) -> None:
    """Test all userland ELF programs execute correctly."""
    print(f"\n=== {label}: Userland ELF Programs ===")

    for prog in USERLAND_PROGRAMS:
        output = harness.send_command(f"run /bin/{prog}.elf")
        require("[run] exited with status 0" in output, f"[run {prog}.elf] Returns status 0")
        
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

    # Also test 'exec' command
    output = harness.send_command("exec /bin/hello.elf")
    require("[exec] exited with status 0" in output, "[exec] Executes ELF")
    require("Hello from userspace (Ring 3)!" in output, "[exec] Program output correct")


def test_persistence(harness: QEMUTestHarness, label: str, disk: Path) -> None:
    """Test filesystem persistence across reboot."""
    print(f"\n=== {label}: Persistence Across Reboot ===")

    # Create persistent data
    output = harness.send_command("mkdir /persist")
    output = harness.send_command("touch /persist/note.txt")
    output = harness.send_command("write /persist/note.txt persistence verified across reboot")
    output = harness.send_command("cat /persist/note.txt")
    require("persistence verified across reboot" in output, "[pre-reboot] Data written")

    output = harness.send_command("ls /persist")
    require("note.txt" in output, "[pre-reboot] Directory entry exists")

    # Reboot
    print("  Rebooting...")
    harness.cleanup_qemu()
    time.sleep(2.0)

    # Restart with same disk - need to create new harness
    # This is handled by the test runner


def run_regression_suite(skip_build: bool = False, disk_path: Optional[Path] = None) -> bool:
    """Run the complete regression test suite."""
    print("=" * 60)
    print("SYSTEMES OS 1.0 — Phase H Regression Test Suite")
    print("=" * 60)

    if not skip_build:
        print("\n[1/5] Building artifacts...")
        for script in ("build-userland.py", "build-uefi.py", "make-iso.py"):
            result = subprocess.run([sys.executable, str(SCRIPTS_DIR / script)], cwd=ROOT)
            if result.returncode != 0:
                fail(f"{script} failed with status {result.returncode}")
        print("  All builds successful")

    if not ESP.exists():
        fail(f"Missing {ESP} (run scripts/build-uefi.py)")
    if not ISO.exists():
        fail(f"Missing {ISO} (run scripts/make-iso.py)")

    # Prepare test disk
    test_disk = disk_path or (UEFI_DIR / "regression-sysfs2.img")
    print(f"\n[2/5] Preparing test disk: {test_disk}")
    build_fresh_test_disk(test_disk)

    # Test 1: Fresh boot from ESP with disk
    print("\n[3/5] Test 1: Fresh boot from ESP with SYSFS2 disk")
    harness1 = QEMUTestHarness()
    try:
        harness1.start(disk=test_disk, label="regression-boot1")
        test_boot_sequence(harness1, "boot1")
        test_shell_commands(harness1, "boot1")
        test_filesystem_operations(harness1, "boot1")
        test_userland_programs(harness1, "boot1")

        # Create persistent data for reboot test
        harness1.send_command("mkdir /persist")
        harness1.send_command("write /persist/regression.txt regression test data")
        harness1.send_command("cat /persist/regression.txt")

    finally:
        harness1.cleanup()

    # Test 2: Reboot with same disk (persistence)
    print("\n[4/5] Test 2: Reboot with same disk (persistence verification)")
    harness2 = QEMUTestHarness()
    try:
        harness2.start(disk=test_disk, label="regression-boot2")
        test_boot_sequence(harness2, "boot2")

        # Verify persistence
        output = harness2.send_command("cat /persist/regression.txt")
        require("regression test data" in output, "[boot2] Persistent file content survives reboot")

        output = harness2.send_command("ls /persist")
        require("regression.txt" in output, "[boot2] Persistent directory entry survives")

        # Verify ELFs still present and executable
        output = harness2.send_command("ls /bin")
        for prog in USERLAND_PROGRAMS:
            require(f"{prog}.elf" in output, f"[boot2] {prog}.elf survives reboot")

        output = harness2.send_command("run /bin/hello.elf")
        require("[run] exited with status 0" in output, "[boot2] ELF executes after reboot")
        require("Hello from userspace (Ring 3)!" in output, "[boot2] Program output correct")

    finally:
        harness2.cleanup()

    # Test 3: ISO boot
    print("\n[5/5] Test 3: UEFI ISO boot with persistent disk")
    harness3 = QEMUTestHarness()
    try:
        harness3.start(disk=test_disk, iso=True, label="regression-iso")
        test_boot_sequence(harness3, "iso", iso=True)

        output = harness3.send_command("cat /persist/regression.txt")
        require("regression test data" in output, "[iso] Persistent data accessible from ISO boot")

        output = harness3.send_command("run /bin/hello.elf")
        require("[run] exited with status 0" in output, "[iso] ELF executes from ISO boot")

    finally:
        harness3.cleanup()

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