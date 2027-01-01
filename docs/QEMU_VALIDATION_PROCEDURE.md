# SYSTEMES OS 1.0 — QEMU/OVMF Validation Procedure

## Overview

This document describes the complete procedure for validating SYSTEMES OS 1.0
in QEMU/OVMF, including automated regression testing via GitHub Actions CI.

## Prerequisites

### Host System (Linux)
- Ubuntu 22.04+ or compatible
- QEMU 7.0+ (`qemu-system-x86_64`)
- OVMF firmware (`ovmf` package provides `OVMF_CODE.fd` and `OVMF_VARS.fd`)
- Rust toolchain with `x86_64-unknown-none` target
- GNU-EFI development files (`gnu-efi`, `binutils`)
- DOS utilities for FAT32 (`dosfstools`, `mtools`)
- ISO tools (`xorriso`)
- Python 3.8+

### Installation (Ubuntu/Debian)
```bash
sudo apt-get update
sudo apt-get install -y \
  qemu-system-x86 ovmf \
  gnu-efi binutils dosfstools mtools xorriso \
  python3 rustc cargo
rustup target add x86_64-unknown-none
```

## Build Artifacts

All artifacts are built via Python scripts (no `mkfs.vfat`/`objcopy`/`gcc`/`xorriso` required on Windows):

```bash
# 1. Build userland ELF64 programs
python3 scripts/build-userland.py
# Output: build/userland/{hello,sysinfo,fs_test,proc_test,fork_test}.elf

# 2. Build UEFI kernel + loader + ESP
python3 scripts/build-uefi.py
# Output: build/uefi/esp.img (40 MB FAT32), build/uefi/KERNEL.BIN (21 MB)

# 3. Build bootable ISO
python3 scripts/make-iso.py
# Output: build/uefi/systemes-os-1.0.iso (63 MB El Torito UEFI ISO)
```

## Quick Validation (Manual)

### Boot from ISO (El Torito UEFI)
```bash
# Find OVMF firmware
FIRMWARE=$(find /usr/share/OVMF -name 'OVMF_CODE*.fd' | head -1)
VARS=$(find /usr/share/OVMF -name 'OVMF_VARS*.fd' | head -1)

# Create writable vars copy
cp "$VARS" build/uefi/OVMF_VARS.fd

# Boot ISO with SYSFS2 disk
qemu-system-x86_64 -cpu max -machine q35 -m 512M \
  -drive if=pflash,format=raw,unit=0,readonly=on,file="$FIRMWARE" \
  -drive if=pflash,format=raw,unit=1,file=build/uefi/OVMF_VARS.fd \
  -drive file=build/uefi/systemes-os-1.0.iso,media=cdrom,if=ide,readonly=on \
  -drive if=none,id=virtio-disk,file=build/uefi/sysfs2.img,format=raw \
  -device virtio-blk-pci,drive=virtio-disk,disable-modern=on \
  -boot order=d \
  -serial stdio \
  -monitor none \
  -debugcon file:build/uefi/debug.log -global isa-debugcon.iobase=0xe9 \
  -display none -no-reboot -no-shutdown
```

### Expected Boot Markers (Debug Log)
```
SYSTEMES: kernel entry reached
SYSTEMES: UEFI memory map accepted
SYSTEMES: physical frame allocator initialized
SYSTEMES: CPU NX capability detected and EFER.NXE enabled
SYSTEMES: GDT initialized
SYSTEMES: TSS TR=0x18 verified; RSP0/IST1/IST2/IST3 and IDT routing verified
SYSTEMES: kernel code RX, rodata R-NX, data and BSS RW-NX
SYSTEMES: CR0.WP supervisor write protection enabled
SYSTEMES: W^X 4 KiB page permissions verified
SYSTEMES: supervisor access protection smep=1 smap=1
SYSTEMES: 1 MiB dynamic kernel heap initialized
SYSTEMES: GOP framebuffer console initialized
SYSTEMES: Local APIC timer calibrated from PIT channel 2 at 100 Hz
SYSTEMES: BSP scheduler initialized
SYSTEMES: serial UART initialized
SYSTEMES: SYSFS2 root mounted from virtio-blk, sectors=...
SYSTEMES_KERNEL_OK
SYSTEMES: userland shell ready
systemes>
```

### Shell Interaction Test
```bash
# At shell prompt, test commands:
systemes> version
SYSTEMES OS 1.0 (kernel 0.1.0)
systemes> uptime
Uptime: 123s
systemes> meminfo
Physical memory: 524288 KiB, free frames: 123456
systemes> ls /bin
hello.elf
sysinfo.elf
fs_test.elf
proc_test.elf
fork_test.elf
systemes> run /bin/hello.elf
Hello from userspace (Ring 3)!
[run] exited with status 0
systemes> run /bin/sysinfo.elf
sysinfo: syscall ABI version = 1
[run] exited with status 0
systemes> run /bin/fs_test.elf
fs_test: PASS
[run] exited with status 0
systemes> run /bin/proc_test.elf
proc_test: PASS
[run] exited with status 0
systemes> run /bin/fork_test.elf
fork_test: PASS
[run] exited with status 0
```

### Persistence Test (Reboot)
```bash
# Create persistent data
systemes> mkdir /persist
systemes> write /persist/test.txt persistence works
systemes> cat /persist/test.txt
persistence works
systemes> exit

# QEMU exits, restart with SAME disk image
# Verify data persists:
systemes> cat /persist/test.txt
persistence works
```

## Automated Regression Test Suite

### Phase H Test Script
```bash
# Full regression suite (builds + all tests)
python3 scripts/regression_test.py

# Skip build if artifacts exist
python3 scripts/regression_test.py --skip-build

# Use custom disk
python3 scripts/regression_test.py --disk /path/to/disk.img
```

### What the Regression Suite Tests
1. **Boot 1**: Fresh boot from ESP → shell → all 21 commands → filesystem ops → 5 ELF programs
2. **Boot 2**: Reboot with same disk → persistence verification → ELF re-execution
3. **Boot 3**: ISO boot → persistent disk mount → ELF execution
4. **Boot 4**: PS/2 keyboard via QEMU monitor `sendkey`

### Validation Markers Checked
- All boot sequence markers present
- `SYSTEMES_KERNEL_OK` present, `SYSTEMES_KERNEL_FAIL` absent
- Shell prompt reached
- Each command produces expected output
- ELF programs return status 0 with correct output
- Persistent files survive reboot
- Directory entries survive reboot

## CI Pipeline (GitHub Actions)

### Workflows
1. **`.github/workflows/kernel.yml`** — Existing comprehensive CI:
   - Host unit tests (237 tests)
   - `x86_64-unknown-none` target check
   - UEFI boot with GNU-EFI loader
   - Memory fault tests (NX, RX, SMEP, SMAP, IST)
   - Production boot (with/without disk)
   - SMP bring-up (4 CPUs)
   - SMP scheduler (work-stealing, migration integrity)

2. **`.github/workflows/phase-h-regression.yml`** — New Phase H CI:
   - Build all artifacts (userland, UEFI, ISO)
   - Run full regression test suite
   - Memory protection fault tests (matrix)
   - SMP bring-up + scheduler tests (matrix)
   - Summary job

### Running CI Locally (act)
```bash
# Install act
curl https://raw.githubusercontent.com/nektos/act/master/install.sh | sudo bash

# Run specific job
act -j regression-test
act -j memory-fault-tests
act -j smp-tests
```

## Troubleshooting

### Common Issues

| Issue | Cause | Solution |
|-------|-------|----------|
| "OVMF firmware not found" | Wrong path | Check `/usr/share/OVMF` or `/usr/share/edk2-ovmf/x64` |
| "Could not connect to QEMU serial port" | Port conflict | Harness auto-selects free ports 4555/4556 |
| "SYSTEMES_KERNEL_FAIL" in debug log | Kernel panic | Check debug log for failure reason |
| Shell prompt never appears | Boot stuck | Increase timeout, check debug log for last marker |
| ELF programs not found | Disk build failed | Run `python3 scripts/build-userland.py` first |
| Persistence fails | SYSFS2 journal corruption | Rebuild test disk with `make-sysfs2.py` |

### Debug Log Analysis
```bash
# Check for critical failures
grep SYSTEMES_KERNEL_FAIL build/uefi/debug.log

# Check boot progress
grep -E "SYSTEMES:|SYSTEMES_TEST:" build/uefi/debug.log | head -30

# Check specific subsystem
grep -i apic build/uefi/debug.log
grep -i scheduler build/uefi/debug.log
grep -i filesystem build/uefi/debug.log
```

### QEMU Debug Options
```bash
# Enable QEMU logging
-d int,cpu_reset -D build/uefi/qemu.log

# GDB stub (port 1234)
-s -S

# KVM acceleration (Linux host)
-enable-kvm
```

## Validation Checklist

### Pre-requisites
- [ ] Linux host with QEMU 7.0+ and OVMF
- [ ] Rust toolchain with `x86_64-unknown-none` target
- [ ] All build scripts execute without error

### Build Verification
- [ ] `python3 scripts/build-userland.py` → 5 ELF files in `build/userland/`
- [ ] `python3 scripts/build-uefi.py` → `esp.img` (40 MB), `KERNEL.BIN` (21 MB)
- [ ] `python3 scripts/make-iso.py` → `systemes-os-1.0.iso` (63 MB)

### Boot Verification
- [ ] ISO boots to shell prompt
- [ ] All 17 boot markers present in debug log
- [ ] `SYSTEMES_KERNEL_OK` present
- [ ] No `SYSTEMES_KERNEL_FAIL`

### Functional Verification
- [ ] All 21 shell commands execute without crash
- [ ] `version` → "SYSTEMES OS 1.0 (kernel 0.1.0)"
- [ ] `uptime` → monotonic increasing
- [ ] `meminfo` → shows memory stats
- [ ] `cpuinfo` → shows CPU vendor/features
- [ ] `ps` → shows process table
- [ ] `ls`, `cd`, `mkdir`, `touch`, `cat`, `write`, `rm`, `truncate` work
- [ ] `run /bin/hello.elf` → "Hello from userspace (Ring 3)!" + status 0
- [ ] `run /bin/sysinfo.elf` → syscall ABI + status 0
- [ ] `run /bin/fs_test.elf` → "fs_test: PASS" + status 0
- [ ] `run /bin/proc_test.elf` → "proc_test: PASS" + status 0
- [ ] `run /bin/fork_test.elf` → "fork_test: PASS" + status 0
- [ ] `exec /bin/hello.elf` → executes and returns to shell

### Persistence Verification
- [ ] Create file/directory → reboot → data intact
- [ ] ELF programs execute after reboot

### Advanced Verification (Optional)
- [ ] SMP bring-up: 3 APs started, cross-core counters verified
- [ ] SMP scheduler: work-stealing migrations confirmed
- [ ] Memory faults: NX, RX write, SMEP, SMAP all trigger #PF
- [ ] IST stack switches: NMI (IST2), Machine Check (IST3)

## CI Integration

The GitHub Actions workflows automatically run on:
- Push to `main` and `feat/**` branches
- Pull requests to `main`
- Manual `workflow_dispatch`

Results are uploaded as artifacts:
- Build artifacts (ISO, ESP, ELFs)
- Serial/debug logs
- QEMU logs

## Phase H Definition of Done

Phase H is complete when:
- [ ] All regression tests pass on Linux CI
- [ ] Memory fault tests pass (all 6 variants)
- [ ] SMP tests pass (bring-up + scheduler)
- [ ] Manual validation on Linux host successful
- [ ] Documentation complete

---

*Generated as part of SYSTEMES OS 1.0 Phase H — End-to-End Regression Automation*

## Addendum — résultat CI observé au 1er janvier 2027

La procédure reste la référence pour reproduire les tests QEMU/OVMF, mais l'état de réussite doit être déterminé par le SHA et le run précis. Le run [53127309901](https://github.com/eemntirey/SYSTEMES/actions/runs/53127309901) sur `fix/wp1-3b-join-validation` / `83aeef2b` a 15/16 jobs réussis ; le job `SYSFS2 QEMU two-boot persistence and redo recovery` échoue après timeout de l'étape Ring 3 CREATE/WRITE (QEMU 124 au lieu de 33). Une exécution locale antérieure ou un boot production réussi ne remplace pas ce résultat. La cause racine doit être diagnostiquée avant toute déclaration de validation complète.