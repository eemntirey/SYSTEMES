#!/usr/bin/env python3
"""Host-side unit test: boot in QEMU and run hello.elf, verifying exit status 0."""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPTS_DIR = ROOT / "scripts"
sys.path.insert(0, str(SCRIPTS_DIR))

from qemu_test_harness import QEMUTestHarness  # noqa: E402

harness = QEMUTestHarness()
try:
    harness.start(disk=ROOT / "build" / "uefi" / "e2e-sysfs2.img", label="test")
    result = harness.validate_boot()
    print(f"Boot validation: {result.passed}")
    print(f"Missing: {result.markers_missing}")
    output = harness.send_command("run /bin/hello.elf")
    print(f"Output: {repr(output)}")
    ok = harness.check_command_exit_status("run /bin/hello.elf", output)
    print(f"HELLO EXIT STATUS 0: {ok}")
    sys.exit(0 if ok else 1)
finally:
    harness.cleanup()
