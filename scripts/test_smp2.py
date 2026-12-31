#!/usr/bin/env python3
import sys
sys.path.insert(0, "/mnt/c/Users/eemntirey/Desktop/oS/scripts")
from qemu_test_harness import QEMUTestHarness
from pathlib import Path

harness = QEMUTestHarness()
try:
    harness.start(disk=Path("/mnt/c/Users/eemntirey/Desktop/oS/build/uefi/e2e-sysfs2.img"), extra_args=["-smp", "2"], label="smp2")
    result = harness.validate_boot()
    print(f"Boot validation: {result.passed}")
    output = harness.send_command("run /bin/thread_test.elf")
    print(f"Output: {output}")
finally:
    harness.cleanup()