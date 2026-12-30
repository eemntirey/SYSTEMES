#!/usr/bin/env python3
"""Build the SYSTEMES UEFI boot artifacts on Windows or Linux.

Steps:
1. cargo build the freestanding kernel (release, x86_64-unknown-none).
2. Extract KERNEL.BIN and the linked image extent from the ELF64 output.
3. Build the Rust UEFI loader with the exact KERNEL_IMAGE_BYTES value.
4. Write a FAT32 ESP image containing /EFI/BOOT/BOOTX64.EFI and KERNEL.BIN.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "build" / "uefi"
sys.path.insert(0, str(ROOT / "scripts"))
from elf_flat import extract  # noqa: E402
from make_esp import build_esp  # noqa: E402

KERNEL_ELF = ROOT / "kernel" / "target" / "x86_64-unknown-none" / "release" / "systemes-kernel"
LOADER_EFI = ROOT / "boot" / "uefi-loader-rust" / "target" / "x86_64-unknown-uefi" / "release" / "BOOTX64.efi"


def run(command: list[str], env: dict | None = None) -> None:
    print("+", " ".join(command), flush=True)
    subprocess.run(command, check=True, cwd=ROOT, env=env)


def main() -> None:
    features = sys.argv[1] if len(sys.argv) > 1 else ""
    OUT.mkdir(parents=True, exist_ok=True)
    kernel_cmd = [
        "cargo", "rustc", "--manifest-path", "kernel/Cargo.toml", "--release",
        "--target", "x86_64-unknown-none", "--bin", "systemes-kernel",
    ]
    if features:
        kernel_cmd += ["--features", features]
    kernel_cmd += ["--", "-C", "relocation-model=static", "-C", "link-arg=-Tlinker.ld"]
    run(kernel_cmd)

    kernel_bin = OUT / "KERNEL.BIN"
    extent, written = extract(KERNEL_ELF, kernel_bin)
    print(f"kernel extent={extent} bytes, flat image={written} bytes")

    env = dict(os.environ)
    env["KERNEL_IMAGE_BYTES"] = str(extent)
    run(
        ["cargo", "build", "--manifest-path", "boot/uefi-loader-rust/Cargo.toml",
         "--release", "--target", "x86_64-unknown-uefi"],
        env=env,
    )
    loader_bytes = LOADER_EFI.read_bytes()
    (OUT / "BOOTX64.EFI").write_bytes(loader_bytes)

    esp = build_esp({
        "/EFI/BOOT/BOOTX64.EFI": loader_bytes,
        "/EFI/BOOT/KERNEL.BIN": kernel_bin.read_bytes(),
    })
    (OUT / "esp.img").write_bytes(esp)
    print(f"ESP image: {OUT / 'esp.img'} ({len(esp)} bytes)")


if __name__ == "__main__":
    main()
