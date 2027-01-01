#!/usr/bin/env python3
"""Host-side unit tests for the QEMU harness exit-status validation.

Regression guard for the WP1.3b validation defect: the harness previously
reported PASS even when `thread_join_test.elf` exited with status 43. Every
case below is pure Python and does not start QEMU.
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

from qemu_test_harness import (  # noqa: E402
    command_exit_statuses,
    verify_command_exit_status,
)


def check(condition: bool, message: str) -> None:
    if not condition:
        print(f"FAIL: {message}")
        raise SystemExit(1)
    print(f"PASS: {message}")


def main() -> None:
    prog = "run /bin/thread_join_test.elf"

    # Historical false-positive case: program prints its PASS marker but the
    # kernel reports exit status 43. The harness must reject it.
    ok, message = verify_command_exit_status(
        prog,
        "thread_join_test: PASS\r\n[run] exited with status 43\r\n",
    )
    check(not ok and "43" in message, "status 43 is rejected despite PASS marker")

    # Clean run: status 0 is accepted.
    ok, _ = verify_command_exit_status(
        prog,
        "thread_join_test: PASS\r\n[run] exited with status 0\r\n",
    )
    check(ok, "status 0 is accepted")

    # A program launch with no status line is not evidence of success.
    ok, _ = verify_command_exit_status(prog, "thread_join_test: PASS\r\n")
    check(not ok, "missing exit status for run/exec is rejected")

    # `exec` also reports a status and is validated the same way.
    ok, _ = verify_command_exit_status("exec /bin/hello.elf", "[exec] exited with status 1")
    check(not ok, "exec non-zero status is rejected")

    # Multiple programs in one captured chunk: any non-zero status fails.
    ok, _ = verify_command_exit_status(
        prog,
        "[run] exited with status 0\r\n[run] exited with status 43\r\n",
    )
    check(not ok, "any non-zero status in a chunk is rejected")

    # Plain shell commands have no program status line and are not judged here.
    ok, _ = verify_command_exit_status("ls /bin", "hello.elf sysinfo.elf\r\n")
    check(ok, "plain shell command without status line is not a failure")

    # Parser extracts every status in order.
    check(
        command_exit_statuses(
            "[run] exited with status 42\r\n[exec] exited with status 0\r\n"
        ) == [42, 0],
        "parser extracts all statuses in order",
    )

    print("HARNESS STATUS UNIT TESTS: PASS")
    sys.exit(0)


if __name__ == "__main__":
    main()
