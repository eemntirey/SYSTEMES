#![no_std]
#![no_main]

extern crate alloc;

use core::arch::asm;
use core::panic::PanicInfo;
use systemes_kernel::{address_space::{AddressSpace, UserPagePermissions, USER_BASE}, console::{debug_write, encode_decimal}, elf_loader::load_elf, memory::PhysicalFrameAllocator, paging::{MemoryRegion, PagePermissions, IDENTITY_MAP_BYTES}, rootfs::{self, RootFsError}, serial, shell_elf::SHELL_ELF, BootInfo, BOOT_INFO_MAGIC, BOOT_INFO_VERSION};

/// The normal boot (no qemu-* feature) and the dedicated user-shell test both
/// hand control to the userland shell. Kernel-only test configurations stay in
/// the idle loop instead.
#[cfg(feature = "qemu-user-fs-test")]
mod user_fs_test;

#[cfg(any(feature = "qemu-sysfs2-ring3-write-test", feature = "qemu-sysfs2-ring3-verify-test", feature = "qemu-sysfs2-ring3-lifecycle-write-test", feature = "qemu-sysfs2-ring3-lifecycle-verify-test"))]
mod sysfs2_ring3_test;

#[cfg(any(feature = "qemu-sysfs2-persist-write-test", feature = "qemu-sysfs2-persist-verify-test"))]
mod sysfs2_persist_qemu;

#[allow(dead_code)]
const LAUNCH_USER_SHELL: bool = cfg!(feature = "qemu-user-shell-test")
    || !cfg!(any(
        feature = "qemu-exception-test",
        feature = "qemu-nx-execute-test",
        feature = "qemu-rx-write-test",
        feature = "qemu-ist-nmi-test",
        feature = "qemu-ist-machine-check-test",
        feature = "qemu-heap-test",
        feature = "qemu-acpi-madt-test",
        feature = "qemu-apic-clock-test",
        feature = "qemu-cooperative-scheduler-test",
        feature = "qemu-preemptive-scheduler-test",
        feature = "qemu-fpu-context-test",
        feature = "qemu-task-sleep-test",
        feature = "qemu-address-space-test",
        feature = "qemu-ring3-test",
        feature = "qemu-syscall-test",
        feature = "qemu-virtio-vfs-test",
        feature = "qemu-sysfs2-persist-write-test",
        feature = "qemu-sysfs2-persist-verify-test",
        feature = "qemu-sysfs2-ring3-write-test",
        feature = "qemu-sysfs2-ring3-verify-test",
        feature = "qemu-sysfs2-ring3-lifecycle-write-test",
        feature = "qemu-sysfs2-ring3-lifecycle-verify-test",
        feature = "qemu-user-fs-test",
        feature = "qemu-smap-violation-test",
        feature = "qemu-smep-violation-test",
        feature = "qemu-smp-test",
        feature = "qemu-smp-scheduler-test",
        feature = "qemu-ring3-smp-test",
        feature = "qemu-ring3-task-test",
    ));

unsafe extern "C" {
    static __text_start: u8;
    static __text_end: u8;
    static __rodata_start: u8;
    static __rodata_end: u8;
    static __data_start: u8;
    static __data_end: u8;
    static __bss_start: u8;
    static __bss_end: u8;
}

fn halt() -> ! {
    loop {
        // SAFETY: A fatal boot error must stop execution without returning to the loader.
        unsafe { asm!("cli; hlt", options(nomem, nostack)) };
    }
}

#[cfg(any(feature = "qemu-smp-scheduler-test", feature = "qemu-ring3-smp-test", feature = "qemu-ring3-task-test", feature = "qemu-syscall-pointer-isolation-test", feature = "qemu-sysfs2-persist-write-test", feature = "qemu-sysfs2-persist-verify-test", feature = "qemu-sysfs2-ring3-write-test", feature = "qemu-sysfs2-ring3-verify-test", feature = "qemu-sysfs2-ring3-lifecycle-write-test", feature = "qemu-sysfs2-ring3-lifecycle-verify-test"))]
fn qemu_debug_exit(code: u32) -> ! {
    // Do not let a local APIC tick preempt the final test/exit sequence.
    unsafe { asm!("cli", options(nomem, nostack)); }
    #[cfg(feature = "qemu-ring3-task-test")]
    unsafe { debug_write(b"SYSTEMES_TEST: Ring 3 test requested QEMU debug-exit\r\n"); }
    // QEMU isa-debug-exit maps the value to (code << 1) | 1 and requests VM termination.
    // The I/O instruction may retire before QEMU stops the vCPU, so never execute
    // diagnostic code after it: park the CPU until the host terminates the VM.