#!/usr/bin/env bash
# Build the freestanding kernel + GNU-EFI loader and boot them in QEMU/OVMF with FAT32 disk.
#
# This script tests the FAT32 filesystem implementation by:
# 1. Creating a FAT32 disk image with test files
# 2. Booting SYSTEMES OS with the FAT32 disk
# 3. Running shell commands to verify FAT32 operations
# 4. Rebooting and verifying persistence
#
# Usage:
#   scripts/qemu-fat32-test.sh                     # basic FAT32 test
#   scripts/qemu-fat32-test.sh --ci-features       # CI feature set
#   scripts/qemu-fat32-test.sh --persist           # test persistence across reboot
#   scripts/qemu-fat32-test.sh --features qemu-fat32-persist-test
#
# Artifacts: build/uefi/{KERNEL.BIN,BOOTX64.EFI,systemes-k1.iso,fat32-test.img,debug.log,
#            serial.log,qemu.log}

set -uo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
OUT="$ROOT/build/uefi"
GNUEFI_WORK="$ROOT/build/gnuefi"

CI_FEATURES="qemu-exception-test,qemu-heap-test,qemu-acpi-madt-test,qemu-apic-clock-test,qemu-cooperative-scheduler-test,qemu-preemptive-scheduler-test,qemu-fpu-context-test,qemu-task-sleep-test,qemu-address-space-test,qemu-ring3-test,qemu-syscall-test,qemu-user-shell-test,qemu-virtio-vfs-test,qemu-fat32-test"

FEATURES=""
WANT_FAT32=1
PERSIST_TEST=0
SMP_CPUS=1
TIMEOUT=90
DEBUG_EXIT=0
EXPECT=()

while [ $# -gt 0 ]; do
  case "$1" in
    --features) FEATURES="$2"; shift 2 ;;
    --ci-features) FEATURES="$CI_FEATURES"; shift ;;
    --persist) PERSIST_TEST=1; shift ;;
    --smp) SMP_CPUS="$2"; shift 2 ;;
    --timeout) TIMEOUT="$2"; shift 2 ;;
    --expect) EXPECT+=("$2"); shift 2 ;;
    --debug-exit) DEBUG_EXIT=1; shift ;;
    -h|--help) sed -n '2,25p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

need() { command -v "$1" >/dev/null || { echo "ERROR: missing tool: $1" >&2; exit 1; }; }
for tool in cargo objcopy nm gcc ld mkfs.vfat mmd mcopy xorriso qemu-system-x86_64 python3; do need "$tool"; done

mkdir -p "$OUT"

echo "== Build kernel (features='${FEATURES}')"
FEATURE_ARGS=()
if [ -n "$FEATURES" ]; then FEATURE_ARGS=(--features "$FEATURES"); fi
cd "$ROOT"
cargo rustc --manifest-path kernel/Cargo.toml --release --target x86_64-unknown-none \
  "${FEATURE_ARGS[@]}" --bin systemes-kernel -- \
  -C relocation-model=static -C link-arg=-Tlinker.ld || exit 1

KERNEL_ELF="$ROOT/kernel/target/x86_64-unknown-none/release/systemes-kernel"
objcopy -O binary "$KERNEL_ELF" "$OUT/KERNEL.BIN" || exit 1
test -s "$OUT/KERNEL.BIN" || { echo "ERROR: empty KERNEL.BIN" >&2; exit 1; }
kernel_end=$(nm -n "$KERNEL_ELF" | awk '$3 == "__kernel_image_end" { print "0x" $1 }')
test -n "$kernel_end" || { echo "ERROR: __kernel_image_end missing" >&2; exit 1; }
KERNEL_IMAGE_BYTES=$((kernel_end - 0x02000000))
test "$KERNEL_IMAGE_BYTES" -ge "$(stat -c %s "$OUT/KERNEL.BIN")" \
  || { echo "ERROR: kernel image exceeds reservation" >&2; exit 1; }

echo "== Build GNU-EFI loader"
mkdir -p "$GNUEFI_WORK"
EFI=""
if [ -f /usr/include/efi/efi.h ]; then
  EFI=/usr
elif [ -f "$GNUEFI_WORK/usr/include/efi/efi.h" ]; then
  EFI="$GNUEFI_WORK/usr"
else
  if [ ! -f "$GNUEFI_WORK/gnu-efi.deb" ]; then
    ( cd "$GNUEFI_WORK" && apt-get download gnu-efi >/dev/null 2>&1 ) || {
      echo "ERROR: cannot download gnu-efi (need gnu-efi headers)" >&2; exit 1; }
    package=$(find "$GNUEFI_WORK" -maxdepth 1 -type f -name 'gnu-efi_*_*.deb' -print -quit)
    if [ -z "$package" ]; then
      echo "ERROR: apt-get download succeeded but no gnu-efi .deb was found" >&2
      find "$GNUEFI_WORK" -maxdepth 1 -type f -printf '%f\n' >&2
      exit 1
    fi
    mv "$package" "$GNUEFI_WORK/gnu-efi.deb"
  fi
  dpkg-deb -x "$GNUEFI_WORK/gnu-efi.deb" "$GNUEFI_WORK" || exit 1
  EFI="$GNUEFI_WORK/usr"
fi
test -f "$EFI/include/efi/efi.h" || { echo "ERROR: gnu-efi headers missing in $EFI" >&2; exit 1; }
EFI_LIB=$(find "$EFI" -type f -name elf_x86_64_efi.lds -printf '%h\n' -quit)
test -n "$EFI_LIB" || { echo "ERROR: GNU-EFI linker scripts/libraries not found under $EFI" >&2; exit 1; }
test -f "$EFI_LIB/crt0-efi-x86_64.o" || { echo "ERROR: GNU-EFI crt0 object missing in $EFI_LIB" >&2; exit 1; }

gcc -g -O0 -DKERNEL_IMAGE_BYTES=$KERNEL_IMAGE_BYTES \
  -I"$EFI/include/efi" -I"$EFI/include/efi/x86_64" \
  -DEFI_FUNCTION_WRAPPER -fpic -ffreestanding -fno-stack-protector \
  -fno-stack-check -fshort-wchar -mno-red-zone -maccumulate-outgoing-args \
  -c "$ROOT/boot/uefi-loader/main.c" -o "$OUT/loader.o" || exit 1
ld -nostdlib -znocombreloc -T "$EFI_LIB/elf_x86_64_efi.lds" -shared -Bsymbolic \
  "$EFI_LIB/crt0-efi-x86_64.o" "$OUT/loader.o" -L"$EFI_LIB" -lefi -lgnuefi \
  -o "$OUT/loader.so" || exit 1
objcopy -j .text -j .sdata -j .data -j .rodata -j .dynamic -j .dynsym -j .rel \
  -j .rela -j .reloc -O efi-app-x86_64 "$OUT/loader.so" "$OUT/BOOTX64.EFI" || exit 1
test -s "$OUT/BOOTX64.EFI" || exit 1

echo "== Build UEFI bootable ISO"
rm -rf "$OUT/esp.img" "$OUT/iso-root"
truncate -s 16M "$OUT/esp.img"
mkfs.vfat "$OUT/esp.img" >/dev/null
mmd -i "$OUT/esp.img" ::/EFI ::/EFI/BOOT
mcopy -i "$OUT/esp.img" "$OUT/BOOTX64.EFI" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$OUT/esp.img" "$OUT/KERNEL.BIN" ::/EFI/BOOT/KERNEL.BIN
mkdir -p "$OUT/iso-root/EFI/BOOT"
cp "$OUT/BOOTX64.EFI" "$OUT/iso-root/EFI/BOOT/BOOTX64.EFI"
cp "$OUT/KERNEL.BIN" "$OUT/iso-root/EFI/BOOT/KERNEL.BIN"
cp "$OUT/esp.img" "$OUT/iso-root/esp.img"
xorriso -as mkisofs -R -J -V SYSTEMES -o "$OUT/systemes-k1.iso" -e esp.img \
  -no-emul-boot "$OUT/iso-root" >/dev/null || exit 1
test -s "$OUT/systemes-k1.iso" || exit 1

echo "== Build FAT32 test disk (64 MiB)"
FAT32_IMG="$OUT/fat32-test.img"
# Create 64 MiB FAT32 image
truncate -s 64M "$FAT32_IMG"
mkfs.vfat -F 32 "$FAT32_IMG" >/dev/null

# Add some test files to the FAT32 image
mmd -i "$FAT32_IMG" ::/testdir ::/testdir/subdir ::/data
mcopy -i "$FAT32_IMG" /dev/null ::/testdir/empty.txt
echo "Hello from FAT32!" | mcopy -i "$FAT32_IMG" - ::/testdir/hello.txt
echo "Line 1
Line 2
Line 3" | mcopy -i "$FAT32_IMG" - ::/data/multiline.txt
echo "Pre-existing file for truncate test" | mcopy -i "$FAT32_IMG" - ::/data/trunc.txt

DISK_ARGS=(-drive if=none,id=fat32-disk,file="$FAT32_IMG",format=raw
           -device virtio-blk-pci,drive=fat32-disk,disable-modern=on)

echo "== Boot in QEMU/OVMF (timeout ${TIMEOUT}s)"
firmware=$(find /usr/share/OVMF -maxdepth 1 -type f -name 'OVMF_CODE*.fd' | sort | head -n 1)
variables=$(find /usr/share/OVMF -maxdepth 1 -type f -name 'OVMF_VARS*.fd' | sort | head -n 1)
test -n "$firmware" && test -n "$variables" || { echo "ERROR: OVMF firmware not found" >&2; exit 1; }
cp "$variables" "$OUT/OVMF_VARS.fd"
rm -f "$OUT/serial.log" "$OUT/debug.log" "$OUT/qemu.log"

QEMU_CMD=(qemu-system-x86_64 -cpu max -machine q35 -smp "$SMP_CPUS" -m 512M
  -drive if=pflash,format=raw,unit=0,readonly=on,file="$firmware"
  -drive if=pflash,format=raw,unit=1,file="$OUT/OVMF_VARS.fd"
  -drive file="$OUT/systemes-k1.iso",media=cdrom,if=ide,readonly=on
  "${DISK_ARGS[@]}" -boot order=d -monitor none
  -debugcon file:"$OUT/debug.log" -global isa-debugcon.iobase=0xe9
  -d int,cpu_reset -D "$OUT/qemu.log" -display none -no-reboot)

if [ "$DEBUG_EXIT" -ne 1 ]; then
  QEMU_CMD+=(-no-shutdown)
fi
if [ "$DEBUG_EXIT" -eq 1 ]; then
  QEMU_CMD+=(-device isa-debug-exit,iobase=0xf4,iosize=0x04)
fi

# Build test command sequence
TEST_CMDS="
help
ls /
ls /testdir
ls /testdir/subdir
cat /testdir/hello.txt
cat /data/multiline.txt
cat /data/trunc.txt
touch /newfile.txt
mkdir /newdir
write /newfile.txt 'Written from shell!'
cat /newfile.txt
rm /newfile.txt
ls /
truncate /data/trunc.txt 10
cat /data/trunc.txt
"

if [ "$PERSIST_TEST" -eq 1 ]; then
  # First boot: create files and test
  TEST_CMDS="
$TEST_CMDS
write /persist_test.txt 'This should persist after reboot'
cat /persist_test.txt
reboot
"
  echo "== First boot: create persistent data and reboot"
else
  # Single boot test
  TEST_CMDS="
$TEST_CMDS
exit
"
fi

set +e
if [ -n "$TEST_CMDS" ]; then
  { sleep "${INPUT_DELAY:-25}"; printf "$TEST_CMDS"; sleep 2; } | timeout "${TIMEOUT}s" "${QEMU_CMD[@]}" -serial stdio > "$OUT/serial.log"
else
  timeout "${TIMEOUT}s" "${QEMU_CMD[@]}" -serial file:"$OUT/serial.log"
fi
QEMU_STATUS=$?
set -e

if [ "$DEBUG_EXIT" -eq 1 ]; then
  case "$QEMU_STATUS" in
    33) echo "QEMU isa-debug-exit reported success (code 0x10)" ;;
    35) echo "QEMU isa-debug-exit reported kernel test failure (code 0x11)" >&2; exit 1 ;;
    *) echo "QEMU debug-exit test expected status 33, got $QEMU_STATUS" >&2
       cat "$OUT/serial.log" 2>/dev/null
       exit 1 ;;
  esac
else
  case "$QEMU_STATUS" in
    0|124) : ;;
    *) echo "QEMU exited unexpectedly with status $QEMU_STATUS" >&2
       cat "$OUT/serial.log" 2>/dev/null
       exit 1 ;;
  esac
fi

echo "== debug.log"
cat "$OUT/debug.log" 2>/dev/null
echo "== serial.log"
cat "$OUT/serial.log" 2>/dev/null

status=0
if grep -q 'SYSTEMES_KERNEL_FAIL:' "$OUT/debug.log"; then
  echo "FAIL kernel reported SYSTEMES_KERNEL_FAIL:" >&2
  status=1
fi
if grep -qF '\r\n' "$OUT/debug.log"; then
  echo "FAIL debug log contains literal \\r\n escapes" >&2
  status=1
fi
if ! grep -q 'SYSTEMES_KERNEL_OK' "$OUT/debug.log"; then
  echo "FAIL missing marker: SYSTEMES_KERNEL_OK" >&2
  status=1
fi

# Check for FAT32-specific markers
for marker in "${EXPECT[@]}"; do
  if grep -qF "$marker" "$OUT/debug.log" 2>/dev/null; then
    echo "OK   $marker"
  else
    echo "MISS $marker" >&2
    status=1
  fi
done

# FAT32 test markers
FAT32_MARKERS=(
  "SYSTEMES_TEST: rootfs FAT32 detected"
  "SYSTEMES: GOP framebuffer console initialized"
  "SYSTEMES: PS/2 keyboard initialized"
  "SYSTEMES_KERNEL_OK"
  "> "  # shell prompt
)

for marker in "${FAT32_MARKERS[@]}"; do
  if grep -qF "$marker" "$OUT/debug.log" 2>/dev/null; then
    echo "OK   $marker"
  else
    echo "MISS $marker" >&2
    status=1
  fi
done

# Check serial output for shell commands
SERIAL_CHECKS=(
  "SYSTEMES OS 1.0 Shell"
  "testdir"
  "hello.txt"
  "multiline.txt"
  "newfile.txt"
  "Written from shell"
)

for check in "${SERIAL_CHECKS[@]}"; do
  if grep -qF "$check" "$OUT/serial.log" 2>/dev/null; then
    echo "OK   serial: $check"
  else
    echo "MISS serial: $check" >&2
    status=1
  fi
done

if [ "$PERSIST_TEST" -eq 1 ]; then
  echo "== Second boot: verify persistence"
  # Second boot with same FAT32 image to verify persistence
  rm -f "$OUT/serial2.log" "$OUT/debug2.log" "$OUT/qemu2.log"
  cp "$variables" "$OUT/OVMF_VARS2.fd"
  
  QEMU_CMD2=(qemu-system-x86_64 -cpu max -machine q35 -smp "$SMP_CPUS" -m 512M
    -drive if=pflash,format=raw,unit=0,readonly=on,file="$firmware"
    -drive if=pflash,format=raw,unit=1,file="$OUT/OVMF_VARS2.fd"
    -drive file="$OUT/systemes-k1.iso",media=cdrom,if=ide,readonly=on
    "${DISK_ARGS[@]}" -boot order=d -monitor none
    -debugcon file:"$OUT/debug2.log" -global isa-debugcon.iobase=0xe9
    -d int,cpu_reset -D "$OUT/qemu2.log" -display none -no-reboot)
  
  TEST_CMDS2="
cat /persist_test.txt
ls /
exit
"
  
  { sleep "${INPUT_DELAY:-25}"; printf "$TEST_CMDS2"; sleep 2; } | timeout "${TIMEOUT}s" "${QEMU_CMD2[@]}" -serial stdio > "$OUT/serial2.log"
  QEMU_STATUS2=$?
  
  case "$QEMU_STATUS2" in
    0|124) : ;;
    *) echo "QEMU second boot exited unexpectedly with status $QEMU_STATUS2" >&2
       cat "$OUT/serial2.log" 2>/dev/null
       exit 1 ;;
  esac
  
  echo "== Second boot debug.log"
  cat "$OUT/debug2.log" 2>/dev/null
  echo "== Second boot serial.log"
  cat "$OUT/serial2.log" 2>/dev/null
  
  # Verify persistence
  if grep -qF "This should persist after reboot" "$OUT/serial2.log"; then
    echo "OK   persistence verified: file content survived reboot"
  else
    echo "MISS persistence: file content not found after reboot" >&2
    status=1
  fi
fi

if [ "$status" -eq 0 ]; then echo "FAT32_TEST_PROOF_OK"; else echo "FAT32_TEST_PROOF_FAILED" >&2; fi
exit "$status"