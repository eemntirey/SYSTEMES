#!/usr/bin/env python3
"""Host-side unit test: boot SMP2 in QEMU and run thread_test.elf."""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPTS_DIR = ROOT / "scripts"
sys.path.insert(0, str(SCRIPTS_DIR))

from qemu_test_harness import QEMUTestHarness  # noqa: E402

harness = QEMUTestHarness()
try:
    harness.start(
        disk=ROOT / "build" / "uefi" / "e2e-sysfs2.img",
        extra_args=["-smp", "2"],
        label="smp2",
    )
    result = harness.validate_boot()
    print(f"Boot validation: {result.passed}")
    output = harness.send_command("run /bin/thread_test.elf")
    print(f"Output: {output}")
    ok = harness.check_command_exit_status("run /bin/thread_test.elf", output)
    print(f"THREAD_TEST EXIT STATUS 0: {ok}")
    sys.exit(0 if ok else 1)
finally:
    harness.cleanup()
