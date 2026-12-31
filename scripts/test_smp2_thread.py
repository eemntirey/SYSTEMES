#!/usr/bin/env python3
import sys
sys.path.insert(0, "/mnt/c/Users/eemntirey/Desktop/oS/scripts")
from qemu_test_harness import QEMUTestHarness
from pathlib import Path
import time

harness = QEMUTestHarness()
try:
    harness.start(disk=Path("/mnt/c/Users/eemntirey/Desktop/oS/build/uefi/e2e-sysfs2.img"), extra_args=["-smp", "2"], label="smp2-thread")
    # Skip boot validation, just wait for shell
    time.sleep(3)
    output = harness.send_command("run /bin/thread_test.elf", timeout=30.0)
    print(f"Output: {output}")
finally:
    harness.cleanup()