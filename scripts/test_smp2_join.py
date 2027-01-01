#!/usr/bin/env python3
"""SMP2 QEMU validation for WP1.3b (SYS_JOIN).

Boots the UEFI kernel with `-smp 2`, verifies that AP 1 is brought up in
kernel long mode, then runs thread_test.elf and thread_join_test.elf and
requires exit status 0 for each.

Scope note: the production boot path parks validated APs in a kernel loop, so
Ring 3 threads remain CPU-affine to the BSP. This script proves SMP bring-up
and SYS_JOIN correctness on a 2-CPU machine; it does NOT prove concurrent
Ring 3 thread execution on the AP.
"""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

from qemu_drive import find_firmware, run_qemu  # noqa: E402
from qemu_test_harness import command_exit_statuses  # noqa: E402

UEFI_DIR = ROOT / "build" / "uefi"
USERLAND_DIR = ROOT / "build" / "userland"


def fail(message: str) -> None:
    print(f"FAIL: {message}")
    raise SystemExit(1)


def main() -> None:
    spec = importlib.util.spec_from_file_location(
        "make_sysfs2", ROOT / "scripts" / "make-sysfs2.py"
    )
    make_sysfs2 = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(make_sysfs2)

    additions = []
    for name in ("hello", "thread_test", "thread_join_test"):
        source = USERLAND_DIR / f"{name}.elf"
        if not source.exists():
            fail(f"missing userland ELF: {source} (run scripts/build-userland.py)")
        additions.append((f"bin/{name}.elf", source))
    disk = UEFI_DIR / "smp2-join.img"
    disk.write_bytes(make_sysfs2.make_image(32, 256, additions))

    debug_log = UEFI_DIR / "smp2-join-debug.log"
    commands = [
        b"run /bin/hello.elf\r",
        b"run /bin/thread_test.elf\r",
        b"run /bin/thread_join_test.elf\r",
    ]
    _status, output = run_qemu(
        UEFI_DIR / "esp.img",
        disk,
        commands,
        8.0,
        12.0,
        debug_log,
        find_firmware(),
        port=4555,
        wait_prompt=True,
        extra_args=["-smp", "2"],
    )
    serial = output.decode("latin1").replace("\r", "")
    (UEFI_DIR / "smp2-join-serial.log").write_text(serial, encoding="latin1")

    debug = debug_log.read_text(errors="replace")
    print("\n".join(
        line for line in debug.splitlines()
        if any(k in line for k in ("trampoline", "AP ", "startup failed", "KERNEL_"))
    ))

    if "SYSTEMES_KERNEL_OK" not in debug:
        fail("kernel boot marker missing")
    if "SYSTEMES_KERNEL_FAIL" in debug:
        fail("kernel failure marker present")
    if "AP 1 started in kernel long mode" not in debug:
        fail("AP 1 did not start in kernel long mode")
    if "application processors parked after validation: count=1" not in debug:
        fail("expected 1 parked application processor")

    statuses = command_exit_statuses(serial)
    print(f"program exit statuses: {statuses}")
    if len(statuses) != len(commands) or any(status != 0 for status in statuses):
        fail(f"expected {len(commands)} clean exits, got {statuses}")
    if "thread_join_test: failures=0" not in serial:
        fail("thread_join_test did not report failures=0")
    if "thread_test: failures=0" not in serial:
        fail("thread_test did not report failures=0")

    print("SMP2 JOIN VALIDATION: PASS (AP1 online; Ring 3 threads BSP-affine, APs parked)")
    sys.exit(0)


if __name__ == "__main__":
    main()
