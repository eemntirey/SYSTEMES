#!/usr/bin/env python3
"""Build the three Ring 3 userland ELF64 programs into build/userland/."""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
USERLAND = ROOT / "userland"
OUT = ROOT / "build" / "userland"
PROGRAMS = ("hello", "sysinfo", "fs_test", "proc_test", "fork_test", "thread_test", "thread_join_test")


def main() -> None:
    result = subprocess.run(
        ["cargo", "build", "--release"],
        cwd=USERLAND,
    )
    if result.returncode != 0:
        raise SystemExit(result.returncode)
    OUT.mkdir(parents=True, exist_ok=True)
    target_dir = USERLAND / "target" / "x86_64-unknown-none" / "release"
    for name in PROGRAMS:
        source = target_dir / name
        if not source.exists():
            raise SystemExit(f"missing userland binary: {source}")
        destination = OUT / f"{name}.elf"
        shutil.copyfile(source, destination)
        print(f"userland ELF: {destination} ({destination.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
