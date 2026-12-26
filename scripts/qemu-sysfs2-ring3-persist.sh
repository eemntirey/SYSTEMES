#!/usr/bin/env bash
set -euo pipefail

ROOT="$(pwd)"
OUT="$ROOT/build/sysfs2-ring3-qemu"
DISK="$OUT/sysfs2-ring3.img"
mkdir -p "$OUT"
python3 scripts/make-sysfs2.py --output "$DISK"
test -s "$DISK"

build_phase() {
  local phase="$1"
  local feature="$2"
  local dir="$OUT/$phase"
  mkdir -p "$dir/iso-root/EFI/BOOT"
  cargo rustc --manifest-path kernel/Cargo.toml --release --target x86_64-unknown-none \
    --features "$feature" --bin systemes-kernel -- \
    -C relocation-model=static -C link-arg=-Tlinker.ld
  local elf="kernel/target/x86_64-unknown-none/release/systemes-kernel"
  objcopy -O binary "$elf" "$dir/KERNEL.BIN"
  test -s "$dir/KERNEL.BIN"
  local kernel_end
  kernel_end="$(nm -n "$elf" | awk '$3 == "__kernel_image_end" { print "0x" $1 }')"
  test -n "$kernel_end"
  local kernel_image_bytes=$((kernel_end - 0x02000000))
  test "$kernel_image_bytes" -ge "$(stat -c %s "$dir/KERNEL.BIN")"
  gcc -g -O0 -DKERNEL_IMAGE_BYTES="$kernel_image_bytes" \
    -I/usr/include/efi -I/usr/include/efi/x86_64 -DEFI_FUNCTION_WRAPPER \
    -fpic -ffreestanding -fno-stack-protector -fno-stack-check -fshort-wchar \
    -mno-red-zone -maccumulate-outgoing-args \
    -c boot/uefi-loader/main.c -o "$dir/loader.o"
  ld -nostdlib -znocombreloc -T /usr/lib/elf_x86_64_efi.lds -shared -Bsymbolic \
    /usr/lib/crt0-efi-x86_64.o "$dir/loader.o" -L/usr/lib -lefi -lgnuefi \
    -o "$dir/loader.so"
  objcopy -j .text -j .sdata -j .data -j .rodata -j .dynamic -j .dynsym \
    -j .rel -j .rela -j .reloc -O efi-app-x86_64 \
    "$dir/loader.so" "$dir/BOOTX64.EFI"
  test -s "$dir/BOOTX64.EFI"
  truncate -s 16M "$dir/esp.img"
  mkfs.vfat "$dir/esp.img"
  mmd -i "$dir/esp.img" ::/EFI ::/EFI/BOOT
  mcopy -i "$dir/esp.img" "$dir/BOOTX64.EFI" ::/EFI/BOOT/BOOTX64.EFI
  mcopy -i "$dir/esp.img" "$dir/KERNEL.BIN" ::/EFI/BOOT/KERNEL.BIN
  cp "$dir/BOOTX64.EFI" "$dir/iso-root/EFI/BOOT/BOOTX64.EFI"
  cp "$dir/KERNEL.BIN" "$dir/iso-root/EFI/BOOT/KERNEL.BIN"
  cp "$dir/esp.img" "$dir/iso-root/esp.img"
  xorriso -as mkisofs -R -J -V "SYSFS2-RING3-$phase" -o "$dir/$phase.iso" \
    -e esp.img -no-emul-boot "$dir/iso-root"
  test -s "$dir/$phase.iso"
}

run_phase() {
  local phase="$1"
  local firmware_vars="$OUT/OVMF_VARS_$phase.fd"
  local iso="$OUT/$phase/$phase.iso"
  local log="$OUT/$phase/debug.log"
  cp "$OVMF_VARS" "$firmware_vars"
  set +e
  timeout 240s qemu-system-x86_64 -machine q35 -m 512M \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -drive if=pflash,format=raw,unit=0,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,unit=1,file="$firmware_vars" \
    -drive file="$iso",media=cdrom,if=ide,readonly=on \
    -drive if=none,id=virtio-disk,file="$DISK",format=raw,cache=writeback \
    -device virtio-blk-pci,drive=virtio-disk,disable-modern=on \
    -boot order=d -serial "file:$OUT/$phase/serial.log" -monitor none \
    -debugcon "file:$log" -global isa-debugcon.iobase=0xe9 \
    -display none -no-reboot
  local status=$?
  set -e
  if [ "$status" -ne 33 ]; then
    echo "QEMU Ring 3 $phase boot exited with status $status (expected 33)"
    cat "$log" || true
    cat "$OUT/$phase/serial.log" || true
    exit 1
  fi
  grep -q 'SYSTEMES_UEFI_ENTRY_REACHED' "$log"
  grep -q 'SYSTEMES_UEFI_EXIT_BOOT_SERVICES_OK' "$log"
  if grep -q 'SYSTEMES_KERNEL_FAIL:' "$log"; then
    cat "$log"
    exit 1
  fi
  case "$phase" in
    write) grep -q 'SYSTEMES_TEST: SYSFS2 Ring 3 CREATE/OPEN/WRITE/CLOSE committed' "$log" ;;
    verify) grep -q 'SYSTEMES_TEST: SYSFS2 Ring 3 reboot OPEN/READ/CLOSE verified' "$log" ;;
    lifecycle-write) grep -q 'SYSTEMES_TEST: SYSFS2 Ring 3 MKDIR/CREATE/WRITE/TRUNCATE/UNLINK/RMDIR verified' "$log" ;;
    lifecycle-verify) grep -q 'SYSTEMES_TEST: SYSFS2 Ring 3 lifecycle reboot READ verified' "$log" ;;
    *) echo "Unknown phase: $phase"; exit 1 ;;
  esac
}

OVMF_CODE="$(find /usr/share/OVMF -maxdepth 1 -type f -name 'OVMF_CODE*.fd' | sort | head -n 1)"
OVMF_VARS="$(find /usr/share/OVMF -maxdepth 1 -type f -name 'OVMF_VARS*.fd' | sort | head -n 1)"
test -n "$OVMF_CODE"
test -n "$OVMF_VARS"

build_phase write qemu-sysfs2-ring3-write-test
build_phase verify qemu-sysfs2-ring3-verify-test
build_phase lifecycle-write qemu-sysfs2-ring3-lifecycle-write-test
build_phase lifecycle-verify qemu-sysfs2-ring3-lifecycle-verify-test
echo "Booting Ring 3 CREATE/WRITE against a fresh SYSFS2 disk"
run_phase write
sync
sha256sum "$DISK" | tee "$OUT/disk-after-ring3-write.sha256"
echo "Rebooting against the exact same SYSFS2 disk and verifying through Ring 3 READ"
run_phase verify
sync
sha256sum "$DISK" | tee "$OUT/disk-after-ring3-verify.sha256"
echo "Running Ring 3 file lifecycle: mkdir/create/write/truncate/unlink/rmdir"
run_phase lifecycle-write
sync
sha256sum "$DISK" | tee "$OUT/disk-after-ring3-lifecycle-write.sha256"
echo "Rebooting to verify lifecycle survivor and deleted namespace"
run_phase lifecycle-verify
sync
sha256sum "$DISK" | tee "$OUT/disk-after-ring3-lifecycle-verify.sha256"
echo "SYSFS2 Ring 3 two-boot persistence and file lifecycle test passed"