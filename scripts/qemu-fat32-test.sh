#!/usr/bin/env bash
# Phase E end-to-end: FAT32 root filesystem + Ring 3 ELF execution.
#
# This script is the portable orchestrator for the FAT32 validation chain.
# It delegates to the pure-Python harnesses so it runs identically on Linux
# CI and on Windows:
#
#   scripts/build-uefi.py fat32   -> kernel (fat32 feature) + UEFI ESP
#   scripts/fat32-e2e.py          -> FAT32 test disk + QEMU/OVMF boot + checks
#
# Validated chain (verifiable markers in build/uefi/fat32-e2e-*.log):
#   1. UEFI boot (OVMF -> ESP -> SYSTEMES UEFI loader)
#   2. Kernel initialization (SYSTEMES_KERNEL_OK)
#   3. FAT32 root mount (SYSTEMES_TEST: rootfs FAT32 detected,
#      SYSTEMES: FAT32 root mounted from virtio-blk)
#   4. ELF access through the VFS (ls /, ls /bin, cat /readme.txt)
#   5. ELF load + Ring 3 execution ([run] started /bin/hello.elf,
#      "Hello from userspace (Ring 3)!")
#   6. Controlled return to the shell ([run] exited with status 0, prompt)
#
# Note: the Phase E FAT32 mount is read-only. Write persistence is covered
# by scripts/test-e2e.py on SYSFS2 (boot 2 re-boots with the same disk).
#
# Usage:
#   scripts/qemu-fat32-test.sh            # run the FAT32 e2e chain
#   scripts/qemu-fat32-test.sh --help     # show this help
#
# Artifacts: build/uefi/{esp.img,fat32-test.img,fat32-e2e-serial.log,
#            fat32-e2e-debug.log}

set -uo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
OUT="$ROOT/build/uefi"

PY=python3
command -v "$PY" >/dev/null || PY=python

while [ $# -gt 0 ]; do
  case "$1" in
    -h|--help) sed -n '2,30p' "$0"; exit 0 ;;
    --persist)
      echo "NOTE: the Phase E FAT32 mount is read-only; persistence across" >&2
      echo "reboot is validated on SYSFS2 by scripts/test-e2e.py." >&2
      shift ;;
    --features|--smp|--timeout|--expect)
      echo "NOTE: $1 is handled by the Python harnesses; skipping its value." >&2
      if [ $# -ge 2 ]; then shift 2; else shift; fi ;;
    --ci-features|--debug-exit)
      echo "NOTE: $1 is handled by the Python harnesses; ignored." >&2
      shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

need() { command -v "$1" >/dev/null || { echo "ERROR: missing tool: $1" >&2; exit 1; }; }
need cargo
need "$PY"
need qemu-system-x86_64

mkdir -p "$OUT"

echo "== Build userland ELF programs"
"$PY" "$ROOT/scripts/build-userland.py" || exit 1

echo "== Build kernel (fat32) + UEFI ESP"
"$PY" "$ROOT/scripts/build-uefi.py" fat32 || exit 1

echo "== FAT32 end-to-end validation"
"$PY" "$ROOT/scripts/fat32-e2e.py" || exit 1

echo "== SYSFS2 end-to-end regression (ELF execution + persistence)"
"$PY" "$ROOT/scripts/test-e2e.py" || exit 1

echo "FAT32_PHASE_E=PASS"