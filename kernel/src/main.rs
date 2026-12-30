#![no_std]
#![no_main]

extern crate alloc;

use core::arch::asm;
use core::panic::PanicInfo;
use systemes_kernel::{address_space::{AddressSpace, UserPagePermissions, USER_BASE}, console::{debug_write, encode_decimal}, elf_loader::load_elf, framebuffer_console, memory::PhysicalFrameAllocator, paging::{MemoryRegion, PagePermissions, IDENTITY_MAP_BYTES}, ps2_keyboard, rootfs::{self, RootFsError}, serial, shell_elf::SHELL_ELF, BootInfo, BOOT_INFO_MAGIC, BOOT_INFO_VERSION};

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
    unsafe { asm!("out dx, eax", in("dx") 0xf4u16, in("eax") code, options(nomem, nostack)); }
    halt()
}

#[cfg(feature = "qemu-ring3-task-test")]
fn ring3_task_failure_name(error: systemes_kernel::address_space::AddressSpaceError) -> &'static [u8] {
    use systemes_kernel::address_space::AddressSpaceError as Error;
    match error {
        Error::Ring3TaskStateMismatch => b"task-state-mismatch",
        Error::Ring3TaskExitReasonMismatch => b"exit-reason-mismatch",
        Error::Ring3TaskCr3Mismatch => b"per-task-cr3-mismatch",
        Error::Ring3TaskStackMismatch => b"per-task-stack-mismatch",
        Error::Ring3TaskResumedInUserMode => b"user-mode-resumed-after-exit",
        Error::Ring3TaskObserverMissing => b"observer-not-scheduled",
        Error::TlbShootdownTimeout => b"tlb-shootdown-timeout",
        Error::Ring3TransitionFailed => b"ring3-transition-failed",
        Error::FrameReclaimMismatch => b"frame-reclaim-mismatch",
        Error::OutOfFrames => b"out-of-frames",
        Error::OutOfMemory => b"out-of-memory",
        _ => b"other-address-space-error",
    }
}

#[cfg(feature = "qemu-ring3-smp-test")]
fn ring3_smp_failure_name(error: systemes_kernel::address_space::AddressSpaceError) -> &'static [u8] {
    use systemes_kernel::address_space::AddressSpaceError as Error;
    match error {
        Error::Ring3TransitionFailed => b"ring3-transition-failed",
        Error::SyscallReturnMismatch => b"syscall-return-mismatch",
        Error::FrameReclaimMismatch => b"frame-reclaim-mismatch",
        Error::OutOfFrames => b"out-of-frames",
        Error::OutOfMemory => b"out-of-memory",
        _ => b"other-address-space-error",
    }
}

/// Stable spelling of a bring-up failure so CI can match one marker prefix.
fn smp_failure_name(error: systemes_kernel::smp::SmpBringUpError) -> &'static [u8] {
    use systemes_kernel::smp::SmpBringUpError as BringUp;
    match error {
        BringUp::ApicUnavailable => b"apic-unavailable",
        BringUp::NoApplicationProcessors => b"no-application-processors",
        BringUp::NoLowMemoryPage => b"no-low-memory-page",
        BringUp::TrampolineTooLarge => b"trampoline-too-large",
        BringUp::Crash3Beyond4GiB => b"cr3-beyond-4gib",
        BringUp::KernelEntryBeyond4GiB => b"kernel-entry-beyond-4gib",
        BringUp::LapicBaseBeyond4GiB => b"lapic-base-beyond-4gib",
        BringUp::ApicIdOutOfRange => b"apic-id-out-of-range",
        BringUp::MissingPatchSite => b"missing-patch-site",
        BringUp::AmbiguousPatchSite => b"ambiguous-patch-site",
        BringUp::TrampolineRxVerificationFailed => b"trampoline-rx-verification",
        BringUp::ApStackAllocationFailed => b"ap-stack-allocation",
        BringUp::ApDidNotStart { .. } => b"ap-did-not-start",
        BringUp::ApDidNotPark { .. } => b"ap-did-not-park",
        BringUp::CrossCoreCounterMismatch => b"cross-core-counter-mismatch",
    }
}

#[cfg(feature = "qemu-virtio-vfs-test")]
#[derive(Clone, Copy)]
enum VirtioVfsTestError {
    DeviceNotFound,
    DeviceInitialization,
    SectorRead,
    InvalidImage,
    ImageTooLarge,
    Allocation,
    Filesystem,
    VfsMount,
    VfsOpen,
    VfsRead,
    VfsClose,
    SectorWrite,
    SectorFlush,
    SectorWriteReadback,
}

#[cfg(feature = "qemu-virtio-vfs-test")]
fn run_qemu_virtio_vfs_test(
    allocator: &mut PhysicalFrameAllocator,
) -> Result<(), VirtioVfsTestError> {
    let pci = unsafe { systemes_kernel::pci::discover_virtio_blk() }
        .map_err(|_| VirtioVfsTestError::DeviceNotFound)?;
    let mut device = unsafe { systemes_kernel::virtio_blk::VirtioBlk::configure(pci, allocator) }
        .map_err(|_| VirtioVfsTestError::DeviceInitialization)?;

    let mut header = [0; 512];
    unsafe { device.read_sector(0, &mut header, allocator) }.map_err(|error| {
        let message = match error {
            systemes_kernel::virtio_blk::VirtioBlkError::OutOfFrames =>
                b"SYSTEMES_TEST_FAIL: virtio-blk has no DMA frames\r\n" as &[u8],
            systemes_kernel::virtio_blk::VirtioBlkError::InvalidFrame =>
                b"SYSTEMES_TEST_FAIL: virtio-blk DMA frame is invalid\r\n",
            systemes_kernel::virtio_blk::VirtioBlkError::SectorOutOfRange =>
                b"SYSTEMES_TEST_FAIL: virtio-blk sector is out of range\r\n",
            systemes_kernel::virtio_blk::VirtioBlkError::RequestFailed =>
                b"SYSTEMES_TEST_FAIL: virtio-blk used ring response is invalid\r\n",
            systemes_kernel::virtio_blk::VirtioBlkError::IoError =>
                b"SYSTEMES_TEST_FAIL: virtio-blk returned I/O error\r\n",
            systemes_kernel::virtio_blk::VirtioBlkError::UnsupportedRequest =>
                b"SYSTEMES_TEST_FAIL: virtio-blk rejected read request\r\n",
            systemes_kernel::virtio_blk::VirtioBlkError::DmaTimeout =>
                b"SYSTEMES_TEST_FAIL: virtio-blk DMA request timed out\r\n",
            _ => b"SYSTEMES_TEST_FAIL: virtio-blk sector read failed\r\n",
        };
        unsafe { debug_write(message); }
        VirtioVfsTestError::SectorRead
    })?;
    unsafe { debug_write(b"SYSTEMES_TEST: virtio-blk DMA sector read verified\r\n"); }

    let image_size = systemes_kernel::simple_fs::SimpleFs::required_image_size(&header)
        .map_err(|_| VirtioVfsTestError::InvalidImage)?;
    if image_size > 64 * 1024 || image_size % 512 != 0 {
        return Err(VirtioVfsTestError::ImageTooLarge);
    }
    let mut image = alloc::vec::Vec::new();
    image
        .try_reserve_exact(image_size)
        .map_err(|_| VirtioVfsTestError::Allocation)?;
    image.resize(image_size, 0);
    image[..512].copy_from_slice(&header);

    let sectors = image_size / 512;
    for sector in 1..sectors {
        let mut contents = [0; 512];
        unsafe { device.read_sector(sector as u64, &mut contents, allocator) }
            .map_err(|_| VirtioVfsTestError::SectorRead)?;
        let offset = sector * 512;
        image[offset..offset + 512].copy_from_slice(&contents);
    }

    let mut write_pattern = [0u8; 512];
    for (index, byte) in write_pattern.iter_mut().enumerate() {
        *byte = (index as u8).wrapping_mul(37).wrapping_add(0x5A);
    }
    let reserved_sector = sectors as u64;
    unsafe { device.write_sector(reserved_sector, &write_pattern, allocator) }
        .map_err(|_| VirtioVfsTestError::SectorWrite)?;
    unsafe { device.flush() }.map_err(|_| VirtioVfsTestError::SectorFlush)?;
    unsafe { debug_write(b"SYSTEMES_TEST: virtio-blk flush completed\r\n"); }
    let mut readback = [0u8; 512];
    unsafe { device.read_sector(reserved_sector, &mut readback, allocator) }
        .map_err(|_| VirtioVfsTestError::SectorWriteReadback)?;
    if readback != write_pattern {
        return Err(VirtioVfsTestError::SectorWriteReadback);
    }
    unsafe { debug_write(b"SYSTEMES_TEST: virtio-blk sector write/readback verified\r\n"); }

    let filesystem = systemes_kernel::simple_fs::SimpleFs::parse(&image)
        .map_err(|_| VirtioVfsTestError::Filesystem)?;
    let mut vfs = systemes_kernel::vfs::Vfs::new();
    vfs.mount(filesystem)
        .map_err(|_| VirtioVfsTestError::VfsMount)?;
    let handle = vfs.open("/hello.txt").map_err(|_| VirtioVfsTestError::VfsOpen)?;
    let mut contents = [0; 5];
    let read_result = vfs.read(handle, &mut contents);
    let close_result = vfs.close(handle);
    if read_result != Ok(contents.len()) || contents != *b"hello" {
        return Err(VirtioVfsTestError::VfsRead);
    }
    if close_result.is_err() {
        return Err(VirtioVfsTestError::VfsClose);
    }
    unsafe {
        debug_write(b"SYSTEMES_TEST: virtio SYSFS mount/open/read/close verified\r\n");
    }
    Ok(())
}

/// Mount the optional root filesystem and report the outcome on the boot log.
///
/// A missing disk or an unreadable image is never fatal: the shell still starts
/// and reports the missing filesystem when a file command is used.
fn report_root_filesystem(allocator: &mut PhysicalFrameAllocator) {
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 root mount entering\r\n"); }
    match rootfs::mount(allocator) {
        Ok(sectors) => {
            unsafe { debug_write(b"SYSTEMES: SYSFS root mounted from virtio-blk, sectors=") };
            let mut digits = [0u8; 20];
            let len = encode_decimal(sectors, &mut digits);
            unsafe { debug_write(&digits[..len]) };
            unsafe { debug_write(b"\r\n") };
        }
        Err(RootFsError::DeviceNotFound) => unsafe {
            debug_write(b"SYSTEMES: no virtio-blk disk found; booting without a root filesystem\r\n")
        },
        Err(_) => unsafe {
            debug_write(b"SYSTEMES: virtio-blk disk present but SYSFS mount failed; booting without a root filesystem\r\n")
        },
    }
}

#[cfg(feature = "qemu-smp-scheduler-test")]
#[repr(align(4096))]
struct QemuMigrationProbePage([core::sync::atomic::AtomicU64; 512]);

#[cfg(feature = "qemu-smp-scheduler-test")]
static QEMU_MIGRATION_PROBE_PAGE: QemuMigrationProbePage = QemuMigrationProbePage([
    const { core::sync::atomic::AtomicU64::new(0) }; 512
]);

#[cfg(feature = "qemu-smp-scheduler-test")]
static QEMU_MIGRATION_INTEGRITY_CHECKS: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
#[cfg(feature = "qemu-smp-scheduler-test")]
static QEMU_MIGRATION_INTEGRITY_FAILURES: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
#[cfg(feature = "qemu-smp-scheduler-test")]
static QEMU_MIGRATION_MAX_PER_TASK: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
#[cfg(feature = "qemu-smp-scheduler-test")]
static QEMU_MIGRATION_PROBE_ATTEMPTS: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);
#[cfg(feature = "qemu-smp-scheduler-test")]
static QEMU_MIGRATION_FAILURE_REASON: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(0);

/// Yield a kernel task and validate its complete GPR/stack/CR3/translation
/// context if that yield resumes on a different CPU.
#[cfg(feature = "qemu-smp-scheduler-test")]
fn qemu_migration_integrity_probe(slot: usize) -> u8 {
    use core::sync::atomic::Ordering;

    QEMU_MIGRATION_PROBE_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
    if slot >= 512 {
        QEMU_MIGRATION_INTEGRITY_FAILURES.fetch_add(1, Ordering::AcqRel);
        return 2;
    }

    let mut stack_canary = [0x5a5a_c3c3_9696_3c3cu64; 8];
    let stack_address = stack_canary.as_ptr() as usize;

    let mut saved_context = [0usize; 4];
    let saved_context_ptr = saved_context.as_mut_ptr();
    core::hint::black_box(&mut saved_context);

    let before_flags: u64;
    // SAFETY: This test runs in ring 0. Disable maskable interrupts while
    // taking a consistent CPU/migration/CR3 snapshot and touching the probe page.
    unsafe {
        asm!("pushfq", "pop {}", "cli", out(reg) before_flags);
    }
    let before_cpu = systemes_kernel::scheduler::current_cpu_index();
    let before_migrations = systemes_kernel::scheduler::current_task_migration_count();
    // SAFETY: The probe executes in ring 0.
    let cr3_before = unsafe { systemes_kernel::address_space::read_cr3() };
    let tlb_value = 0x5359_5354_454d_4553u64
        ^ ((before_cpu as u64) << 32)
        ^ before_migrations as u64;
    stack_canary[0] = tlb_value;
    core::hint::black_box(&mut stack_canary);
    QEMU_MIGRATION_PROBE_PAGE.0[slot].store(tlb_value, Ordering::Release);

    let register_status: u64;
    // SAFETY: Vector 0x41 is the installed ring-0 scheduler-yield gate. The
    // interrupt path saves/restores the interrupted register frame before iretq.
    unsafe {
        asm!(
            "mov qword ptr [r15], rsp",
            "mov qword ptr [r15 + 8], rbp",
            "mov qword ptr [r15 + 16], r15",
            "mov qword ptr [r15 + 24], rbx",
            "mov rax, 0x10203040",
            "mov rcx, 0x30405060",
            "mov rdx, 0x40506070",
            "mov rsi, 0x50607011",
            "mov rdi, 0x60701122",
            "mov r8,  0x70112233",
            "mov r9,  0x11223344",
            "mov r10, 0x22334455",
            "mov r11, 0x33445566",
            "mov r12, 0x44556677",
            "mov r13, 0x55667701",
            "mov r14, 0x66770112",
            "int 0x41",
            "cmp rsp, qword ptr [r15]",
            "jne 2f",
            "cmp rbp, qword ptr [r15 + 8]",
            "jne 3f",
            "cmp r15, qword ptr [r15 + 16]",
            "jne 3f",
            "cmp rbx, qword ptr [r15 + 24]",
            "jne 3f",
            "cmp rax, 0x10203040",
            "jne 3f",
            "cmp rcx, 0x30405060",
            "jne 3f",
            "cmp rdx, 0x40506070",
            "jne 3f",
            "cmp rsi, 0x50607011",
            "jne 3f",
            "cmp rdi, 0x60701122",
            "jne 3f",
            "cmp r8, 0x70112233",
            "jne 3f",
            "cmp r9, 0x11223344",
            "jne 3f",
            "cmp r10, 0x22334455",
            "jne 3f",
            "cmp r11, 0x33445566",
            "jne 3f",
            "cmp r12, 0x44556677",
            "jne 3f",
            "cmp r13, 0x55667701",
            "jne 3f",
            "cmp r14, 0x66770112",
            "jne 3f",
            "xor eax, eax",
            "jmp 4f",
            "2: mov eax, 1",
            "jmp 4f",
            "3: mov eax, 2",
            "4:",
            in("r15") saved_context_ptr,
            lateout("rax") register_status,
            lateout("rcx") _,
            lateout("rdx") _,
            lateout("rsi") _,
            lateout("rdi") _,
            lateout("r8") _,
            lateout("r9") _,
            lateout("r10") _,
            lateout("r11") _,
            lateout("r12") _,
            lateout("r13") _,
            lateout("r14") _,
        );
    }

    // IF remains disabled from the baseline snapshot through the software
    // yield and all post-resume checks, so only this explicit int 0x41 can
    // migrate the task during the canary window.
    let after_cpu = systemes_kernel::scheduler::current_cpu_index();
    let after_migrations = systemes_kernel::scheduler::current_task_migration_count();
    // SAFETY: The probe executes in ring 0.
    let cr3_after = unsafe { systemes_kernel::address_space::read_cr3() };
    let translation_after = QEMU_MIGRATION_PROBE_PAGE.0[slot].load(Ordering::Acquire);
    let stack_ok = stack_address == stack_canary.as_ptr() as usize
        && stack_canary[0] == tlb_value
        && stack_canary[1..].iter().all(|value| *value == 0x5a5a_c3c3_9696_3c3cu64)
        && saved_context[0] != 0
        && saved_context[1] != 0
        && saved_context[2] == saved_context_ptr as usize;
    let migrated = after_migrations > before_migrations;
    let failure_reason = if register_status == 1 {
        1
    } else if register_status == 2 {
        2
    } else if !stack_ok {
        3
    } else if cr3_before != cr3_after {
        4
    } else if translation_after != tlb_value {
        5
    } else if after_cpu != before_cpu && !migrated {
        6
    } else {
        0
    };

    let mut outcome = 0;
    if failure_reason != 0 {
        let _ = QEMU_MIGRATION_FAILURE_REASON.compare_exchange(
            0, failure_reason, Ordering::AcqRel, Ordering::Acquire
        );
        QEMU_MIGRATION_INTEGRITY_FAILURES.fetch_add(1, Ordering::AcqRel);
        outcome = 2;
    } else if migrated {
        QEMU_MIGRATION_INTEGRITY_CHECKS.fetch_add(1, Ordering::AcqRel);
        QEMU_MIGRATION_MAX_PER_TASK.fetch_max(after_migrations, Ordering::AcqRel);
        outcome = 1;
    }
    if before_flags & (1 << 9) != 0 {
        // SAFETY: Restore the task's original interrupt-enable state after all checks.
        unsafe { asm!("sti", options(nostack)); }
    }
    outcome
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
#[allow(unreachable_code)] // QEMU persistence test features terminate through isa-debug-exit.
pub extern "sysv64" fn _start(info: *const BootInfo) -> ! {
    
    unsafe { debug_write(b"SYSTEMES: kernel entry reached\r\n") };

    if info.is_null() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: null BootInfo\r\n") };
        halt();
    }

    // SAFETY: The UEFI loader owns this stable BootInfo allocation and passes its address.
    let boot = unsafe { &*info };
    if boot.magic != BOOT_INFO_MAGIC || boot.version != BOOT_INFO_VERSION {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: invalid BootInfo contract\r\n") };
        halt();
    }
    if boot.memory_map_address == 0 || boot.memory_map_size == 0 || boot.memory_map_descriptor_size == 0 {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: missing UEFI memory map\r\n") };
        halt();
    }

    unsafe { debug_write(b"SYSTEMES: UEFI memory map accepted\r\n") };

    let map_size = match usize::try_from(boot.memory_map_size) {
        Ok(size) => size,
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: memory map size overflow\r\n") };
            halt();
        }
    };
    let descriptor_size = match usize::try_from(boot.memory_map_descriptor_size) {
        Ok(size) => size,
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: descriptor size overflow\r\n") };
            halt();
        }
    };

    // SAFETY: BootInfo was validated by the loader contract; UEFI keeps this
    // identity-mapped allocation valid after ExitBootServices for the boot phase.
    let memory_map = unsafe {
        core::slice::from_raw_parts(boot.memory_map_address as *const u8, map_size)
    };
    let mut frame_allocator = match PhysicalFrameAllocator::from_uefi_memory_map(memory_map, descriptor_size) {
        Ok(allocator) => allocator,
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: invalid UEFI memory descriptors\r\n") };
            halt();
        }
    };
    let initial_free_pages = frame_allocator.free_pages();
    let test_frame = match frame_allocator.allocate_frame() {
        Some(address) => address,
        None => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: no conventional memory frames\r\n") };
            halt();
        }
    };
    if frame_allocator.free_frame(test_frame).is_err() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: physical frame release failed\r\n") };
        halt();
    }
    if frame_allocator.free_pages() != initial_free_pages {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: physical frame accounting mismatch\r\n") };
        halt();
    }
    unsafe { debug_write(b"SYSTEMES: physical frame allocator initialized\r\n") };
    #[cfg(any(feature = "qemu-smp-test", feature = "qemu-ring3-task-test"))]
    {
        // The identity map allocates its tables from the lowest frames, so the
        // SIPI page must be claimed before paging is built.
        if systemes_kernel::smp::reserve_trampoline_page(&mut frame_allocator).is_none() {
            unsafe {
                debug_write(b"SYSTEMES_KERNEL_FAIL: no low-memory frame for the SMP trampoline\r\n");
            }
            halt();
        }
        unsafe { debug_write(b"SYSTEMES: SMP trampoline frame reserved below 1 MiB\r\n") };
    }
    if systemes_kernel::paging::enable_nx().is_err() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: CPU does not support NX\r\n"); }
        halt();
    }
    unsafe { debug_write(b"SYSTEMES: CPU NX capability detected and EFER.NXE enabled\r\n"); }
    // CPU contexts are indexed by the hardware APIC ID, not an assumed slot zero.
    let bsp_cpu_index = systemes_kernel::interrupts::bootstrap_cpu_index();
    if bsp_cpu_index >= systemes_kernel::interrupts::MAX_CPUS {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: BSP APIC ID exceeds supported CPU slots\r\n"); }
        halt();
    }
    // SAFETY: CPU tables are installed during single-core boot while IRQs remain disabled.
    unsafe { systemes_kernel::interrupts::initialize() };
    if unsafe { systemes_kernel::interrupts::initialize_syscalls() }.is_err() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: SYSCALL/SYSRET unavailable\r\n"); }
        halt();
    }
    if !systemes_kernel::interrupts::verify_syscall_configuration() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: SYSCALL/SYSRET MSR configuration invalid\r\n"); }
        halt();
    }
    unsafe { debug_write(b"SYSTEMES: SYSCALL/SYSRET configured with a dedicated kernel stack\r\n"); }
    if !systemes_kernel::interrupts::verify_task_register() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: TR did not load TSS selector 0x18\r\n"); }
        halt();
    }
    if !systemes_kernel::interrupts::verify_ist_configuration(bsp_cpu_index) {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: TSS stacks or IDT IST routing invalid\r\n"); }
        halt();
    }
    unsafe { debug_write(b"SYSTEMES: TSS TR=0x18 verified; RSP0/IST1/IST2/IST3 and IDT routing verified\r\n") };
    unsafe { debug_write(b"SYSTEMES: GDT initialized\r\n") };
    unsafe { debug_write(b"SYSTEMES: IDT initialized for CPU exceptions 0..31\r\n") };
    if !systemes_kernel::interrupts::verify_local_apic_gates(bsp_cpu_index) {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: Local APIC IDT gates invalid\r\n"); }
        halt();
    }
    if !systemes_kernel::interrupts::verify_ring3_configuration(bsp_cpu_index) {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: Ring 3 GDT or DPL3 interrupt gate invalid\r\n"); }
        halt();
    }
    unsafe { debug_write(b"SYSTEMES: user GDT descriptors and DPL3 exit gate verified\r\n"); }
    // SAFETY: UEFI identity mappings remain active while the new page tables are built.
    let page_table_root = match unsafe {
        systemes_kernel::paging::build_identity_map(&mut frame_allocator)
    } {
        Ok(root) => root,
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: page-table allocation failed\r\n"); }
            halt();
        }
    };
    let kernel_regions = [
        MemoryRegion { start: core::ptr::addr_of!(__text_start) as u64, end: core::ptr::addr_of!(__text_end) as u64, permissions: PagePermissions::ReadOnlyExecute },
        MemoryRegion { start: core::ptr::addr_of!(__rodata_start) as u64, end: core::ptr::addr_of!(__rodata_end) as u64, permissions: PagePermissions::ReadOnlyNoExecute },
        MemoryRegion { start: core::ptr::addr_of!(__data_start) as u64, end: core::ptr::addr_of!(__data_end) as u64, permissions: PagePermissions::ReadWriteNoExecute },
        MemoryRegion { start: core::ptr::addr_of!(__bss_start) as u64, end: core::ptr::addr_of!(__bss_end) as u64, permissions: PagePermissions::ReadWriteNoExecute },
    ];
    // SAFETY: The inherited UEFI identity map is active and linker bounds are page aligned.
    if unsafe { systemes_kernel::paging::protect_regions(&mut frame_allocator, page_table_root, &kernel_regions) }.is_err() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: W^X section mapping failed\r\n"); }
        halt();
    }
    unsafe { debug_write(b"SYSTEMES: kernel code RX, rodata R-NX, data and BSS RW-NX\r\n"); }
    // SAFETY: The new PML4 identity-maps boot data, stack, descriptors and framebuffer.
    unsafe { asm!("mov cr3, {}", in(reg) page_table_root, options(nostack, preserves_flags)) };
    let active_cr3: u64;
    // SAFETY: Reading CR3 is valid in ring 0 on x86_64.
    unsafe { asm!("mov {}, cr3", out(reg) active_cr3, options(nomem, nostack, preserves_flags)) };
    if (active_cr3 & 0x000F_FFFF_FFFF_F000) != page_table_root {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: CR3 verification failed\r\n") };
        halt();
    }
    if systemes_kernel::paging::enable_write_protect().is_err() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: CR0.WP activation failed\r\n"); }
        halt();
    }
    unsafe { debug_write(b"SYSTEMES: CR0.WP supervisor write protection enabled\r\n"); }
    if unsafe { systemes_kernel::paging::verify_regions(page_table_root, &kernel_regions) }.is_err() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: W^X page-table verification failed\r\n"); }
        halt();
    }
    unsafe { debug_write(b"SYSTEMES: W^X 4 KiB page permissions verified\r\n") };
    // interrupts::initialize already installed this BSP's private GDT/IDT/TSS.
    // Do not initialize the legacy per_cpu module here: it owns a second set of
    // descriptor tables and would replace the stacks used by exception dispatch.
    let supervisor_protection = match systemes_kernel::uaccess::enable() {
        Ok(features) => features,
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: SMEP/SMAP activation did not latch\r\n"); }
            halt();
        }
    };
    unsafe { debug_write(b"SYSTEMES: supervisor access protection smep=") };
    unsafe { debug_write(if supervisor_protection.smep { b"1" } else { b"0" }) };
    unsafe { debug_write(b" smap=") };
    unsafe { debug_write(if supervisor_protection.smap { b"1" } else { b"0" }) };
    unsafe { debug_write(b"\r\n") };
    if systemes_kernel::heap::initialize().is_err() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: dynamic kernel heap initialization failed\r\n"); }
        halt();
    }
    if !systemes_kernel::heap::is_initialized() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: dynamic kernel heap state invalid\r\n"); }
        halt();
    }
    unsafe { debug_write(b"SYSTEMES: 1 MiB dynamic kernel heap initialized\r\n"); }
    #[cfg(any(feature = "qemu-sysfs2-persist-write-test", feature = "qemu-sysfs2-persist-verify-test"))]
    {
        let result = if cfg!(feature = "qemu-sysfs2-persist-write-test") {
            sysfs2_persist_qemu::write_phase(&mut frame_allocator)
        } else {
            sysfs2_persist_qemu::verify_phase(&mut frame_allocator)
        };
        match result {
            Ok(()) => qemu_debug_exit(0x10),
            Err(message) => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: SYSFS2 QEMU persistence test: "); }
                unsafe { debug_write(message.as_bytes()); }
                unsafe { debug_write(b"\r\n"); }
                qemu_debug_exit(0x11);
            }
        }
    }
    #[cfg(feature = "qemu-virtio-vfs-test")]
    if let Err(error) = run_qemu_virtio_vfs_test(&mut frame_allocator) {
        let message = match error {
            VirtioVfsTestError::DeviceNotFound =>
                b"SYSTEMES_KERNEL_FAIL: virtio-blk PCI discovery failed\r\n" as &[u8],
            VirtioVfsTestError::DeviceInitialization =>
                b"SYSTEMES_KERNEL_FAIL: virtio-blk initialization failed\r\n",
            VirtioVfsTestError::SectorRead =>
                b"SYSTEMES_KERNEL_FAIL: virtio-blk DMA sector read failed\r\n",
            VirtioVfsTestError::InvalidImage =>
                b"SYSTEMES_KERNEL_FAIL: SYSFS superblock is invalid\r\n",
            VirtioVfsTestError::ImageTooLarge =>
                b"SYSTEMES_KERNEL_FAIL: SYSFS image exceeds test limit\r\n",
            VirtioVfsTestError::Allocation =>
                b"SYSTEMES_KERNEL_FAIL: SYSFS image allocation failed\r\n",
            VirtioVfsTestError::Filesystem =>
                b"SYSTEMES_KERNEL_FAIL: SYSFS image parsing failed\r\n",
            VirtioVfsTestError::VfsMount =>
                b"SYSTEMES_KERNEL_FAIL: SYSFS VFS mount failed\r\n",
            VirtioVfsTestError::VfsOpen =>
                b"SYSTEMES_KERNEL_FAIL: SYSFS VFS open failed\r\n",
            VirtioVfsTestError::VfsRead =>
                b"SYSTEMES_KERNEL_FAIL: SYSFS VFS read returned invalid content\r\n",
            VirtioVfsTestError::VfsClose =>
                b"SYSTEMES_KERNEL_FAIL: SYSFS VFS close failed\r\n",
            VirtioVfsTestError::SectorWrite =>
                b"SYSTEMES_KERNEL_FAIL: virtio-blk reserved-sector write failed\r\n",
            VirtioVfsTestError::SectorFlush =>
                b"SYSTEMES_KERNEL_FAIL: virtio-blk FLUSH request failed or unsupported\r\n",
            VirtioVfsTestError::SectorWriteReadback =>
                b"SYSTEMES_KERNEL_FAIL: virtio-blk write readback mismatch\r\n",
        };
        unsafe { debug_write(message); }
        halt();
    }
    #[cfg(feature = "qemu-heap-test")]
    {
        let layout = match core::alloc::Layout::from_size_align(128, 64) {
            Ok(layout) => layout,
            Err(_) => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: invalid heap test layout\r\n"); }
                halt();
            }
        };
        let initial_free = systemes_kernel::heap::free_bytes();
        // SAFETY: The global allocator has been initialized and this layout is valid.
        let allocation = unsafe { alloc::alloc::alloc(layout) };
        if allocation.is_null() {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: heap test allocation failed\r\n"); }
            halt();
        }
        // SAFETY: The allocation contains 128 writable bytes and remains live here.
        unsafe { allocation.write(0x5A); }
        // SAFETY: The allocation is still live and contains the byte written above.
        if unsafe { allocation.read() } != 0x5A {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: heap test data mismatch\r\n"); }
            halt();
        }
        // SAFETY: Return the exact pointer with the original layout.
        unsafe { alloc::alloc::dealloc(allocation, layout); }
        if systemes_kernel::heap::free_bytes() != initial_free {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: heap test coalescing failed\r\n"); }
            halt();
        }
        unsafe { debug_write(b"SYSTEMES_TEST: dynamic heap allocation, alignment and free coalescing verified\r\n"); }
    }
    unsafe { debug_write(b"SYSTEMES: kernel-owned 4-level identity paging active\r\n") };
    if boot.framebuffer_address != 0 && boot.framebuffer_width > 0 && boot.framebuffer_height > 0 {
        match systemes_kernel::framebuffer_console::init_global_console(
            boot.framebuffer_address,
            boot.framebuffer_width,
            boot.framebuffer_height,
            boot.framebuffer_stride,
            boot.framebuffer_pixel_format,
        ) {
            Ok(()) => {
                unsafe { debug_write(b"SYSTEMES: GOP framebuffer console initialized\r\n") };
            }
            Err(e) => {
                unsafe { debug_write(b"SYSTEMES: GOP framebuffer console init failed: ") };
                unsafe { debug_write(e.as_bytes()) };
                unsafe { debug_write(b"\r\n") };
            }
        }
    }

    if let Err(e) = systemes_kernel::ps2_keyboard::init_keyboard() {
        unsafe { debug_write(b"SYSTEMES: PS/2 keyboard init failed: ") };
        unsafe { debug_write(e.as_bytes()) };
        unsafe { debug_write(b"\r\n") };
    }

    let mut discovered_madt: Option<systemes_kernel::acpi::MadtInfo> = None;
    if boot.acpi_rsdp_address != 0 {
        unsafe { debug_write(b"SYSTEMES: ACPI RSDP discovered\r\n"); }
        // SAFETY: The RSDP address comes from UEFI and the active identity map
        // covers the firmware ACPI tables within the 512-GiB physical window.
        match unsafe { systemes_kernel::acpi::discover_madt(boot.acpi_rsdp_address) } {
            Ok(madt) => {
                if madt.local_apic_count > 0 && madt.io_apic_count > 0 {
                    unsafe { debug_write(b"SYSTEMES: ACPI MADT parsed; Local APIC and IOAPIC topology discovered\r\n"); }
                } else {
                    unsafe { debug_write(b"SYSTEMES: ACPI MADT parsed but controller topology is incomplete\r\n"); }
                }
                discovered_madt = Some(madt);
            }
            Err(_) => unsafe { debug_write(b"SYSTEMES: ACPI MADT unavailable or invalid\r\n"); },
        }
    } else {
        unsafe { debug_write(b"SYSTEMES: ACPI RSDP unavailable\r\n"); }
    }
    #[cfg(feature = "qemu-acpi-madt-test")]
    if discovered_madt.is_none() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: QEMU ACPI MADT discovery test failed\r\n"); }
        halt();
    }

    let should_start_apic_clock = cfg!(feature = "qemu-apic-clock-test")
        || (!cfg!(feature = "qemu-nx-execute-test")
            && !cfg!(feature = "qemu-rx-write-test")
            && !cfg!(feature = "qemu-exception-test"));
    let mut apic_timer_ready = false;
    if should_start_apic_clock {
        if let Some(madt) = discovered_madt.as_ref() {
            // SAFETY: MADT is validated, page tables are active, and interrupts remain disabled.
            match unsafe { systemes_kernel::apic::initialize_local_apic(madt, &mut frame_allocator, page_table_root) } {
                Ok(()) => {
                    // SAFETY: The IOAPIC MMIO page comes from the validated MADT and paging is active.
                    match unsafe { systemes_kernel::apic::route_legacy_irq(madt, &mut frame_allocator, page_table_root, 1, 0x21) } {
                        Ok(()) => unsafe { debug_write(b"SYSTEMES: IOAPIC IRQ1 routed to vector 0x21\r\n"); },
                        Err(_) => unsafe { debug_write(b"SYSTEMES: IOAPIC IRQ1 routing unavailable\r\n"); },
                    }
                    match unsafe { systemes_kernel::apic::calibrate_and_initialize_local_timer(100) } {
                        Ok(_) => {
                            unsafe { debug_write(b"SYSTEMES: Local APIC timer calibrated from PIT channel 2 at 100 Hz\r\n"); }
                            apic_timer_ready = true;
                        }
                        Err(_) => unsafe { debug_write(b"SYSTEMES: Local APIC timer calibration failed; timer remains disabled\r\n"); },
                    }
                },
                Err(_) => unsafe { debug_write(b"SYSTEMES: Local APIC unavailable; timer remains disabled\r\n"); },
            }
        } else {
            unsafe { debug_write(b"SYSTEMES: Local APIC skipped because ACPI MADT is unavailable\r\n"); }
        }
    }
    #[cfg(feature = "qemu-apic-clock-test")]
    if !apic_timer_ready {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: QEMU Local APIC timer test could not initialize\r\n"); }
        halt();
    }
    if apic_timer_ready {
        // SAFETY: IDT timer/spurious gates and UC Local APIC mapping are installed; PIC lines are masked.
        unsafe { asm!("sti", options(nomem, nostack)); }
    }

    unsafe { debug_write(b"SYSTEMES_KERNEL_OK\r\n") };
    #[cfg(feature = "qemu-ring3-smp-test")]
    let mut ring3_smp_apic_ids = [0u8; systemes_kernel::smp::MAX_CPUS_PER_APIC_ID];
    #[cfg(feature = "qemu-ring3-smp-test")]
    let mut ring3_smp_ap_count = 0usize;
    #[cfg(feature = "qemu-ring3-smp-test")]
    let mut ring3_smp_madt_ap_count = 0usize;

    if let Some(madt) = discovered_madt.as_ref().filter(|_| apic_timer_ready && systemes_kernel::apic::is_active()) {
        // SAFETY: page tables, Local APIC and the kernel heap are active; the
        // bring-up saves and masks the caller's interrupt flag itself.
        match unsafe {
            systemes_kernel::smp::bring_up_application_processors(
                madt,
                &mut frame_allocator,
                page_table_root,
            )
        } {
            Ok(summary) => {
                #[cfg(feature = "qemu-ring3-smp-test")]
                {
                    ring3_smp_madt_ap_count = summary.discovered_count;
                    ring3_smp_ap_count = summary.started_count;
                    ring3_smp_apic_ids[..ring3_smp_ap_count]
                        .copy_from_slice(&summary.started_apic_ids[..ring3_smp_ap_count]);
                }
                #[cfg(feature = "qemu-smp-test")]
                unsafe {
                    let mut digits = [0u8; 20];
                    debug_write(b"SYSTEMES: AP trampoline published under 1 MiB\r\n");
                    for index in 0..summary.started_count {
                        debug_write(b"SYSTEMES_TEST: AP ");
                        let length = encode_decimal(summary.started_apic_ids[index] as u64, &mut digits);
                        debug_write(&digits[..length]);
                        debug_write(b" started in kernel long mode\r\n");
                    }
                    debug_write(b"SYSTEMES_TEST: application processors parked after validation: count=");
                    let length = encode_decimal(summary.started_count as u64, &mut digits);
                    debug_write(&digits[..length]);
                    debug_write(b"\r\n");
                    let cpu_count = 1 + summary.started_count;
                    debug_write(b"SYSTEMES_TEST: cross-core SpinLock counter verified across ");
                    let length = encode_decimal(cpu_count as u64, &mut digits);
                    debug_write(&digits[..length]);
                    debug_write(b" CPUs\r\n");
                    debug_write(b"SYSTEMES_TEST: cross-core relaxed counter verified\r\n");
                    debug_write(b"SYSTEMES_TEST: per-AP private counters verified\r\n");
                    debug_write(b"SYSTEMES_TEST: SMP bring-up validation complete\r\n");
                }
                #[cfg(not(feature = "qemu-smp-test"))]
                unsafe {
                    let mut digits = [0u8; 20];
                    debug_write(b"SYSTEMES: AP schedulers online count=");
                    let length = encode_decimal(summary.started_count as u64, &mut digits);
                    debug_write(&digits[..length]);
                    debug_write(b"\r\n");
                }
            }
            Err(error) => {
                #[cfg(feature = "qemu-ring3-smp-test")]
                if error != systemes_kernel::smp::SmpBringUpError::NoApplicationProcessors {
                    unsafe {
                        debug_write(b"SYSTEMES_KERNEL_FAIL: Ring 3 SMP AP bring-up failed, error=");
                        debug_write(smp_failure_name(error));
                        debug_write(b"\r\n");
                    }
                    qemu_debug_exit(0x11);
                }
                #[cfg(all(feature = "qemu-smp-test", not(feature = "qemu-ring3-smp-test")))]
                {
                    unsafe {
                        debug_write(b"SYSTEMES_KERNEL_FAIL: SMP bring-up failed, error=");
                        debug_write(smp_failure_name(error));
                        debug_write(b"\r\n");
                    }
                    #[cfg(feature = "qemu-smp-scheduler-test")]
                    qemu_debug_exit(0x11);
                    #[cfg(not(feature = "qemu-smp-scheduler-test"))]
                    halt();
                }
                #[cfg(not(feature = "qemu-smp-test"))]
                unsafe {
                    debug_write(b"SYSTEMES: AP startup failed; continuing with BSP scheduler, error=");
                    debug_write(smp_failure_name(error));
                    debug_write(b"\r\n");
                }
            }
        }

        // AP schedulers were initialized before the APs reported themselves online.
        // This BSP scheduler seeds work that idle APs can steal through the timer path.
        #[cfg(feature = "qemu-smp-scheduler-test")]
        {
            // The BSP scheduler regression test uses the BSP's actual APIC slot.
            static SMP_TASK_A_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
            static SMP_TASK_B_COUNT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
            static RING3_AFFINE_COUNTS: [core::sync::atomic::AtomicUsize; 2] = [
                core::sync::atomic::AtomicUsize::new(0),
                core::sync::atomic::AtomicUsize::new(0),
            ];
            static RING3_AFFINE_MIGRATIONS: [core::sync::atomic::AtomicUsize; 2] = [
                core::sync::atomic::AtomicUsize::new(0),
                core::sync::atomic::AtomicUsize::new(0),
            ];
            const RING3_AFFINE_ITERATIONS: usize = 64;

            extern "C" fn smp_worker_a() {
                loop {
                    if qemu_migration_integrity_probe(0) == 2 {
                        break;
                    }
                    SMP_TASK_A_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    if systemes_kernel::scheduler::current_task_migration_count() >= 4
                        && QEMU_MIGRATION_INTEGRITY_CHECKS.load(core::sync::atomic::Ordering::Acquire) >= 4
                    {
                        break;
                    }
                }
            }
            extern "C" fn smp_worker_b() {
                // A bounded companion creates temporary BSP load, then exits
                // deterministically. The integrity worker itself is the source
                // of repeated-resumption evidence; this helper must not become
                // an additional migration prerequisite.
                for iteration in 0..RING3_AFFINE_ITERATIONS {
                    SMP_TASK_B_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    if iteration & 0x0f == 0 { systemes_kernel::scheduler::yield_now(); }
                }
            }

            // Keep the CPU-affinity regression bounded: both workers must
            // complete so the BSP can become genuinely idle and participate in
            // repeated work-stealing. Their exact completion counts are asserted
            // below; this does not relax the no-migration requirement.
            extern "C" fn ring3_affine_worker_a() {
                for _ in 0..RING3_AFFINE_ITERATIONS {
                    if systemes_kernel::scheduler::current_task_migration_count() != 0 {
                        RING3_AFFINE_MIGRATIONS[0].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    }
                    RING3_AFFINE_COUNTS[0].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    systemes_kernel::scheduler::yield_now();
                }
            }
            extern "C" fn ring3_affine_worker_b() {
                for _ in 0..RING3_AFFINE_ITERATIONS {
                    if systemes_kernel::scheduler::current_task_migration_count() != 0 {
                        RING3_AFFINE_MIGRATIONS[1].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    }
                    RING3_AFFINE_COUNTS[1].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    systemes_kernel::scheduler::yield_now();
                }
            }

            if systemes_kernel::scheduler::initialize_cpu(
                bsp_cpu_index,
                &[smp_worker_a, smp_worker_b, ring3_affine_worker_a, ring3_affine_worker_b],
            ).is_ok()
                && systemes_kernel::scheduler::validate_initial_contexts()
                && systemes_kernel::scheduler::attach_ring3_context(
                    systemes_kernel::scheduler::TaskId(3),
                    systemes_kernel::scheduler::Ring3TaskContextRef::new(0xA001),
                ).is_ok()
                && systemes_kernel::scheduler::attach_ring3_context(
                    systemes_kernel::scheduler::TaskId(4),
                    systemes_kernel::scheduler::Ring3TaskContextRef::new(0xA002),
                ).is_ok()
            {
                systemes_kernel::scheduler::enable_preemption();
                unsafe { debug_write(b"SYSTEMES: per-CPU schedulers initialized; work-stealing enabled\r\n"); }
                // Give the two pinned Ring 3 workers enough scheduler quanta to
                // finish their bounded no-steal proof before the migration deadline.
                let migration_deadline = systemes_kernel::clock::ticks().saturating_add(1500);
                while (systemes_kernel::scheduler::migration_count() < 4
                    || QEMU_MIGRATION_INTEGRITY_CHECKS.load(core::sync::atomic::Ordering::Acquire) < 4
                    || RING3_AFFINE_COUNTS.iter().any(|count| {
                        count.load(core::sync::atomic::Ordering::Acquire) != RING3_AFFINE_ITERATIONS
                    }))
                    && systemes_kernel::clock::ticks() < migration_deadline
                {
                    // SAFETY: Local APIC timer is active and wakes this boot task.
                    unsafe { asm!("hlt", options(nomem, nostack)); }
                }
                let migrations = systemes_kernel::scheduler::migration_count();
                let integrity_checks = QEMU_MIGRATION_INTEGRITY_CHECKS.load(core::sync::atomic::Ordering::Acquire);
                let integrity_failures = QEMU_MIGRATION_INTEGRITY_FAILURES.load(core::sync::atomic::Ordering::Acquire);
                let integrity_migrations = QEMU_MIGRATION_MAX_PER_TASK.load(core::sync::atomic::Ordering::Acquire);
                let ap1_preemptions = systemes_kernel::scheduler::preemption_count_for_cpu(1);
                let ap1_preemption_enabled = systemes_kernel::scheduler::preemption_enabled_for_cpu(1);
                let mut failure_digits = [0u8; 20];
                if integrity_failures != 0 || integrity_checks < 4 || integrity_migrations < 4 || migrations > 128 {
                    let failure_reason = QEMU_MIGRATION_FAILURE_REASON.load(core::sync::atomic::Ordering::Acquire);
                    let probe_attempts = QEMU_MIGRATION_PROBE_ATTEMPTS.load(core::sync::atomic::Ordering::Acquire);
                    unsafe {
                        debug_write(b"SYSTEMES_KERNEL_FAIL: migration integrity reason=");
                        let length = encode_decimal(failure_reason as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b" attempts=");
                        let length = encode_decimal(probe_attempts as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b" checks=");
                        let length = encode_decimal(integrity_checks as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b" max-migrations=");
                        let length = encode_decimal(integrity_migrations as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b" failures=");
                        let length = encode_decimal(integrity_failures as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b" global-migrations=");
                        let length = encode_decimal(migrations as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b" ap1-preemptions=");
                        let length = encode_decimal(ap1_preemptions as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(if ap1_preemption_enabled { b" ap1-enabled=1" } else { b" ap1-enabled=0" });
                        debug_write(b"\r\n");
                    }
                    qemu_debug_exit(0x11);
                }
                if migrations < 4
                    || SMP_TASK_B_COUNT.load(core::sync::atomic::Ordering::Acquire) != RING3_AFFINE_ITERATIONS
                    || RING3_AFFINE_COUNTS.iter().any(|count| count.load(core::sync::atomic::Ordering::Acquire) != RING3_AFFINE_ITERATIONS)
                    || RING3_AFFINE_MIGRATIONS.iter().any(|count| count.load(core::sync::atomic::Ordering::Acquire) != 0)
                {
                    unsafe {
                        debug_write(b"SYSTEMES_KERNEL_FAIL: CPU-affine Ring 3 task was stolen or failed to execute ring3-a=");
                        let length = encode_decimal(RING3_AFFINE_COUNTS[0].load(core::sync::atomic::Ordering::Acquire) as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b" ring3-b=");
                        let length = encode_decimal(RING3_AFFINE_COUNTS[1].load(core::sync::atomic::Ordering::Acquire) as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b" ring3-a-migrations=");
                        let length = encode_decimal(RING3_AFFINE_MIGRATIONS[0].load(core::sync::atomic::Ordering::Acquire) as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b" ring3-b-migrations=");
                        let length = encode_decimal(RING3_AFFINE_MIGRATIONS[1].load(core::sync::atomic::Ordering::Acquire) as u64, &mut failure_digits);
                        debug_write(&failure_digits[..length]);
                        debug_write(b"\r\n");
                    }
                    qemu_debug_exit(0x11);
                }
                unsafe {
                    debug_write(b"SYSTEMES_TEST: CPU-affine Ring 3 tasks were not stolen while idle CPUs attempted work-stealing\r\n");
                }
                unsafe {
                    debug_write(b"SYSTEMES_TEST: cross-CPU work-stealing migration confirmed count=");
                    let mut digits = [0u8; 20];
                    let length = encode_decimal(migrations as u64, &mut digits);
                    debug_write(&digits[..length]);
                    debug_write(b"\r\n");
                    debug_write(b"SYSTEMES_TEST: migrated task resumed after repeated migrations count=");
                    let length = encode_decimal(integrity_checks as u64, &mut digits);
                    debug_write(&digits[..length]);
                    debug_write(b"\r\n");
                    debug_write(b"SYSTEMES_TEST: task migration integrity verified migrations=");
                    let length = encode_decimal(integrity_migrations as u64, &mut digits);
                    debug_write(&digits[..length]);
                    debug_write(b" checks=");
                    let length = encode_decimal(integrity_checks as u64, &mut digits);
                    debug_write(&digits[..length]);
                    debug_write(b" registers=ok stack=ok cr3=ok translation=ok\r\n");
                }
                qemu_debug_exit(0x10);
            } else {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: multi-core scheduler init failed\r\n"); }
                qemu_debug_exit(0x11);
            }
        }
    } else {
        #[cfg(feature = "qemu-smp-test")]
        {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: SMP test requires the ACPI MADT and an active Local APIC\r\n"); }
            #[cfg(feature = "qemu-smp-scheduler-test")]
            qemu_debug_exit(0x11);
            #[cfg(not(feature = "qemu-smp-scheduler-test"))]
            halt();
        }
        #[cfg(not(feature = "qemu-smp-test"))]
        unsafe { debug_write(b"SYSTEMES: SMP unavailable; continuing in BSP mode\r\n"); }
    }

    // AP startup needs its reserved low-memory trampoline page. Allocate the
    // Ring 3 test address space only after every AP has reached its rendezvous,
    // so user page-table frames cannot consume that page.
    #[cfg(feature = "qemu-ring3-smp-test")]
    let ring3_smp_plan = {
        let previous_flags: u64;
        // SAFETY: Keep the BSP out of timer scheduling while shared test mappings
        // are constructed; APs are parked at the Ring 3 test start gate.
        unsafe { asm!("pushfq; pop {}; cli", out(reg) previous_flags); }
        let prepared = unsafe {
            systemes_kernel::address_space::prepare_qemu_ring3_smp_test(&mut frame_allocator, page_table_root)
        };
        if previous_flags & (1 << 9) != 0 {
            // SAFETY: Restore the original BSP interrupt state after preparation.
            unsafe { asm!("sti", options(nomem, nostack)); }
        }
        match prepared {
            Ok(plan) => Some(plan),
            Err(_) => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: Ring 3 SMP test preparation failed\r\n"); }
                qemu_debug_exit(0x11);
            }
        }
    };

    #[cfg(feature = "qemu-ring3-smp-test")]
    {
        let plan = ring3_smp_plan.expect("Ring 3 SMP test plan prepared after AP startup");
        let apic_ids = &ring3_smp_apic_ids[..ring3_smp_ap_count];
        match unsafe {
            systemes_kernel::address_space::run_qemu_ring3_smp_test(
                plan,
                &mut frame_allocator,
                bsp_cpu_index,
                apic_ids,
            )
        } {
            Ok(()) => unsafe {
                debug_write(b"SYSTEMES_TEST: Ring 3 AP rendezvous completed: MADT APs=");
                let mut digits = [0u8; 20];
                let length = encode_decimal(ring3_smp_madt_ap_count as u64, &mut digits);
                debug_write(&digits[..length]);
                debug_write(b", Ring 3 APs=");
                let length = encode_decimal(ring3_smp_ap_count as u64, &mut digits);
                debug_write(&digits[..length]);
                debug_write(b"\r\n");
                debug_write(b"SYSTEMES_TEST: simultaneous Ring 3 SYSCALL and per-CPU exit contexts verified across ");
                let mut digits = [0u8; 20];
                let length = encode_decimal((ring3_smp_ap_count + 1) as u64, &mut digits);
                debug_write(&digits[..length]);
                debug_write(b" CPUs\r\n");
                debug_write(b"SYSTEMES_TEST: Ring 3-origin APIC timer interrupts verified on IF-enabled CPUs\r\n");
                qemu_debug_exit(0x10);
            },
            Err(error) => {
                unsafe {
                    debug_write(b"SYSTEMES_KERNEL_FAIL: simultaneous Ring 3 SYSCALL test failed, error=");
                    debug_write(ring3_smp_failure_name(error));
                    debug_write(b"\r\n");
                    for cpu_index in 0..systemes_kernel::smp::MAX_CPUS_PER_APIC_ID {
                        let result = systemes_kernel::address_space::qemu_ring3_smp_test_result(cpu_index);
                        if result != 0 {
                            debug_write(b"SYSTEMES_TEST: Ring 3 CPU ");
                            let mut digits = [0u8; 20];
                            let length = encode_decimal(cpu_index as u64, &mut digits);
                            debug_write(&digits[..length]);
                            debug_write(b" result=");
                            let length = encode_decimal(result, &mut digits);
                            debug_write(&digits[..length]);
                            debug_write(b"\r\n");
                        }
                    }
                }
                qemu_debug_exit(0x11);
            }
        }
    }

    // The BSP always owns a scheduler when the Local APIC timer is available.
    // The dedicated SMP scheduler test supplies workers; production starts with
    // the boot/idle task and can accept kernel tasks in a later process phase.
    #[cfg(all(
        not(feature = "qemu-smp-scheduler-test"),
        not(feature = "qemu-cooperative-scheduler-test"),
        not(feature = "qemu-preemptive-scheduler-test"),
        not(feature = "qemu-fpu-context-test"),
        not(feature = "qemu-task-sleep-test"),
        not(feature = "qemu-ring3-task-test"),
    ))]
    if apic_timer_ready {
        if systemes_kernel::scheduler::initialize_cpu(bsp_cpu_index, &[]).is_ok() {
            systemes_kernel::scheduler::enable_preemption();
            unsafe { debug_write(b"SYSTEMES: BSP scheduler initialized\r\n"); }
        } else {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: BSP scheduler initialization failed\r\n"); }
            halt();
        }
    }

    #[cfg(feature = "qemu-ring3-task-test")]
    {
        // SAFETY: The test owns the BSP, prepares private user spaces, and enters
        // Ring 3 with interrupts masked.
        unsafe { asm!("cli", options(nomem, nostack)); }
        match unsafe {
            systemes_kernel::address_space::run_qemu_ring3_task_exit_test(
                &mut frame_allocator,
                page_table_root,
            )
        } {
            Ok(()) => qemu_debug_exit(0x10),
            Err(error) => {
                unsafe {
                    debug_write(b"SYSTEMES_KERNEL_FAIL: Ring 3 schedulable task exit test failed, error=");
                    debug_write(ring3_task_failure_name(error));
                    debug_write(b"\r\n");
                }
                qemu_debug_exit(0x11);
            }
        }
    }

    #[cfg(feature = "qemu-ring3-test")]
    match unsafe {
        systemes_kernel::address_space::run_qemu_ring3_test(&mut frame_allocator, page_table_root)
    } {
        Ok(()) => unsafe {
            debug_write(b"SYSTEMES_TEST: Ring 3 code executed with user CS and writable user stack\r\n");
            debug_write(b"SYSTEMES_TEST: Ring 3 user stack write verified\r\n");
        },
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: Ring 3 transition test failed\r\n"); }
            halt();
        }
    }
    #[cfg(feature = "qemu-syscall-test")]
    match unsafe {
        systemes_kernel::address_space::run_qemu_syscall_test(&mut frame_allocator, page_table_root)
    } {
        Ok(()) => unsafe {
            debug_write(b"SYSTEMES_TEST: SYSCALL/SYSRET fast path executed\r\n");
            debug_write(b"SYSTEMES_TEST: Syscall return value verified in user stack\r\n");
            debug_write(b"SYSTEMES_TEST: SYS_YIELD returned to user process\r\n");
            debug_write(b"SYSTEMES_TEST: invalid syscall numbers and user pointers returned errors\r\n");
            debug_write(b"SYSTEMES_TEST: invalid SYS_READ/SYS_WRITE pointers returned -EFAULT; Ring 3 continued\r\n");
            debug_write(b"SYSTEMES_TEST: user process exited and kernel resumed\r\n");
            debug_write(b"SYSTEMES_TEST: exited process frames reclaimed\r\n");
        },
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: Syscall transition test failed\r\n"); }
            halt();
        }
    }
    #[cfg(feature = "qemu-syscall-pointer-isolation-test")]
    qemu_debug_exit(0x10);

    #[cfg(feature = "qemu-address-space-test")]
    {
        let interrupt_flag: u64;
        // SAFETY: Save the interrupt state and keep the CR3 test non-preemptible.
        unsafe {
            asm!("pushfq; pop {}", out(reg) interrupt_flag, options(nomem, nostack, preserves_flags));
            asm!("cli", options(nomem, nostack));
        }
        let result = unsafe {
            systemes_kernel::address_space::run_qemu_address_space_test(&mut frame_allocator, page_table_root)
        };
        // SAFETY: Restore the interrupt flag captured before the test.
        unsafe {
            if interrupt_flag & (1 << 9) != 0 {
                asm!("sti", options(nomem, nostack));
            }
        }
        match result {
            Ok(()) => {
                unsafe { debug_write(b"SYSTEMES: process address space created\r\n"); }
                unsafe { debug_write(b"SYSTEMES_TEST: user page mapped with U/S and survived CR3 switch\r\n"); }
                unsafe { debug_write(b"SYSTEMES_TEST: kernel identity mapping shared by the process address space\r\n"); }
                if supervisor_protection.smap {
                    unsafe { debug_write(b"SYSTEMES_TEST: user page access succeeded with SMAP enabled and AC scoped\r\n"); }
                }
            }
            Err(_) => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: address space test failed\r\n"); }
                halt();
            }
        }
    }
    #[cfg(feature = "qemu-smap-violation-test")]
    {
        // SAFETY: The deliberate fault below must not race a timer-driven context switch.
        unsafe { asm!("cli", options(nomem, nostack)); }
        match unsafe {
            systemes_kernel::uaccess::run_qemu_smap_violation_test(&mut frame_allocator, page_table_root)
        } {
            Ok(()) => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: SMAP fault expected but the read succeeded\r\n"); }
            }
            Err(_) => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: SMAP violation test setup failed\r\n"); }
            }
        }
        halt();
    }
    #[cfg(feature = "qemu-smep-violation-test")]
    {
        // SAFETY: The deliberate fault below must not race a timer-driven context switch.
        unsafe { asm!("cli", options(nomem, nostack)); }
        match unsafe {
            systemes_kernel::uaccess::run_qemu_smep_violation_test(&mut frame_allocator, page_table_root)
        } {
            Ok(()) => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: SMEP fault expected but the call returned\r\n"); }
            }
            Err(_) => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: SMEP violation test setup failed\r\n"); }
            }
        }
        halt();
    }
    #[cfg(feature = "qemu-ist-nmi-test")]
    {
        unsafe { debug_write(b"SYSTEMES_TEST: invoke vector 2 through IST2\r\n"); }
        unsafe { asm!("int 2"); }
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: IST2 test interrupt returned\r\n"); }
        halt();
    }
    #[cfg(feature = "qemu-ist-machine-check-test")]
    {
        unsafe { debug_write(b"SYSTEMES_TEST: invoke vector 18 through IST3\r\n"); }
        unsafe { asm!("int 18"); }
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: IST3 test interrupt returned\r\n"); }
        halt();
    }
    #[cfg(feature = "qemu-apic-clock-test")]
    {
        while systemes_kernel::clock::ticks() < 3 {
            // SAFETY: The calibrated Local APIC timer is enabled and will wake HLT.
            unsafe { asm!("hlt", options(nomem, nostack)); }
        }
        if systemes_kernel::clock::ticks() < 3 || systemes_kernel::clock::now_millis() < 30 {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: monotonic clock did not advance with APIC ticks\r\n"); }
            halt();
        }
        unsafe { debug_write(b"SYSTEMES_TEST: Local APIC timer delivered three ticks; monotonic clock advanced\r\n"); }
        if !cfg!(feature = "qemu-preemptive-scheduler-test") {
            // SAFETY: No preemptive test follows, so the timer can be stopped after this proof.
            unsafe { asm!("cli", options(nomem, nostack)); }
            unsafe { systemes_kernel::apic::stop_local_timer(); }
        }
    }
    #[cfg(feature = "qemu-cooperative-scheduler-test")]
    {
        if !systemes_kernel::scheduler::run_cooperative_qemu_test() {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: cooperative scheduler task switching failed\r\n"); }
            halt();
        }
        unsafe { debug_write(b"SYSTEMES_TEST: cooperative scheduler switched three kernel tasks\r\n"); }
        unsafe { debug_write(b"SYSTEMES_TEST: all cooperative tasks exited and returned to boot task\r\n"); }
    }
    #[cfg(feature = "qemu-preemptive-scheduler-test")]
    {
        if !systemes_kernel::scheduler::run_preemptive_qemu_test() {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: timer-driven preemption test failed\r\n"); }
            halt();
        }
        unsafe { debug_write(b"SYSTEMES_TEST: Local APIC preempted non-yielding tasks\r\n"); }
        unsafe { debug_write(b"SYSTEMES_TEST: three CPU-bound tasks completed under timer preemption\r\n"); }

    }

    #[cfg(feature = "qemu-task-sleep-test")]
    {
        if !systemes_kernel::scheduler::run_task_sleep_qemu_test() {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: task sleep/wakeup test failed\r\n"); }
            halt();
        }
        unsafe { debug_write(b"SYSTEMES_TEST: blocked task slept for four monotonic ticks\r\n"); }
        unsafe { debug_write(b"SYSTEMES_TEST: timer woke the blocked task at its deadline\r\n"); }
    }

    #[cfg(feature = "qemu-fpu-context-test")]
    {
        if !systemes_kernel::scheduler::run_fpu_context_qemu_test() {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: x87 SSE context isolation failed\r\n"); }
            halt();
        }
        unsafe { debug_write(b"SYSTEMES_TEST: x87 state survived timer-driven task switches\r\n"); }
        unsafe { debug_write(b"SYSTEMES_TEST: XMM15 state survived timer-driven task switches\r\n"); }
        // SAFETY: All FPU test tasks exited; stop the periodic source before exception tests.
        unsafe { asm!("cli", options(nomem, nostack)); }
        unsafe { systemes_kernel::apic::stop_local_timer(); }
    }

    #[cfg(not(feature = "qemu-apic-clock-test"))]
    if apic_timer_ready
        && !cfg!(feature = "qemu-exception-test")
        && !LAUNCH_USER_SHELL
        && !cfg!(any(
            feature = "qemu-sysfs2-ring3-write-test",
            feature = "qemu-sysfs2-ring3-verify-test",
            feature = "qemu-sysfs2-ring3-lifecycle-write-test",
            feature = "qemu-sysfs2-ring3-lifecycle-verify-test",
        ))
    {
        loop {
            // SAFETY: Idle with interrupts enabled; Local APIC timer remains active.
            unsafe { asm!("hlt", options(nomem, nostack)); }
        }
    }
    #[cfg(feature = "qemu-nx-execute-test")]
    {
        let test_frame = match frame_allocator.allocate_frame() {
            Some(address) => address,
            None => { unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: NX test frame unavailable\r\n"); } halt(); }
        };
        let test_end = match test_frame.checked_add(systemes_kernel::memory::PAGE_SIZE) {
            Some(end) if test_frame < systemes_kernel::paging::IDENTITY_MAP_BYTES => end,
            _ => { unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: invalid NX test frame\r\n"); } halt(); }
        };
        let test_region = [MemoryRegion { start: test_frame, end: test_end, permissions: PagePermissions::ReadWriteNoExecute }];
        if unsafe { systemes_kernel::paging::protect_regions(&mut frame_allocator, page_table_root, &test_region) }.is_err()
            || unsafe { systemes_kernel::paging::verify_regions(page_table_root, &test_region) }.is_err() {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: NX test mapping verification failed\r\n"); }
            halt();
        }
        // SAFETY: The allocated identity-mapped frame is deliberately RW+NX for this fault test.
        unsafe { core::ptr::write_volatile(test_frame as *mut u8, 0xC3); }
        unsafe { debug_write(b"SYSTEMES_TEST: attempting instruction fetch from NX page\r\n"); }
        // SAFETY: This call must fault with #PF(P=1, I/D=1), error code 0x11.
        let test_function: extern "C" fn() = unsafe { core::mem::transmute(test_frame as usize) };
        test_function();
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: NX execution was not blocked\r\n"); }
        halt();
    }
    #[cfg(feature = "qemu-rx-write-test")]
    {
        unsafe { debug_write(b"SYSTEMES_TEST: attempting write to RX kernel text\r\n"); }
        // SAFETY: This deliberate volatile write must fault with #PF(P=1, W/R=1), error code 0x3.
        unsafe { core::ptr::write_volatile(core::ptr::addr_of!(__text_start) as *mut u8, 0x90); }
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: RX text write was not blocked\r\n"); }
        halt();
    }
    #[cfg(feature = "qemu-exception-test")]
    {
        // The CI boot test deliberately raises #BP to prove the handler can
        // advance RIP past INT3 and return through iretq.
        unsafe { debug_write(b"SYSTEMES_TEST: invoking INT3 breakpoint\r\n"); }
        unsafe { asm!("int3", options(nomem, nostack)) };
        unsafe { debug_write(b"SYSTEMES_TEST: breakpoint returned to caller through iretq\r\n"); }
        if !cfg!(feature = "qemu-user-shell-test") {
            halt();
        }
    }

    // T12: initialize the polled UART console for userland input/output.
    serial::init();
    unsafe { debug_write(b"SYSTEMES: serial UART initialized\r\n"); }

    // P1-1: mount the optional virtio-blk root filesystem. A missing or invalid
    // disk is reported and the boot continues without a root filesystem.
    report_root_filesystem(&mut frame_allocator);
    #[cfg(any(feature = "qemu-user-fs-test", feature = "qemu-sysfs2-ring3-write-test", feature = "qemu-sysfs2-ring3-verify-test", feature = "qemu-sysfs2-ring3-lifecycle-write-test", feature = "qemu-sysfs2-ring3-lifecycle-verify-test"))]
    if systemes_kernel::scheduler::current_task_id().is_none() {
        if systemes_kernel::scheduler::initialize_cpu(bsp_cpu_index, &[]).is_err() {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: scheduler reinitialization for user FS process failed\r\n"); }
            halt();
        }
        systemes_kernel::scheduler::enable_preemption();
        unsafe { debug_write(b"SYSTEMES: BSP scheduler reinitialized for process-backed FS test\r\n"); }
    }
    #[cfg(any(feature = "qemu-sysfs2-ring3-write-test", feature = "qemu-sysfs2-ring3-verify-test", feature = "qemu-sysfs2-ring3-lifecycle-write-test", feature = "qemu-sysfs2-ring3-lifecycle-verify-test"))]
    {
        let verify = cfg!(any(feature = "qemu-sysfs2-ring3-verify-test", feature = "qemu-sysfs2-ring3-lifecycle-verify-test"));
        let lifecycle = cfg!(any(feature = "qemu-sysfs2-ring3-lifecycle-write-test", feature = "qemu-sysfs2-ring3-lifecycle-verify-test"));
        if let Err(message) = sysfs2_ring3_test::run(&mut frame_allocator, page_table_root, verify, lifecycle) {
            unsafe { debug_write(message); }
            qemu_debug_exit(0x11);
        }
        qemu_debug_exit(0x10);
    }

    #[cfg(feature = "qemu-user-fs-test")]
    if let Err(message) = user_fs_test::run(&mut frame_allocator, page_table_root) {
        // SAFETY: The debug console is initialized and the kernel remains in ring 0.
        unsafe { debug_write(message); }
        // SAFETY: The debug console is initialized and the kernel remains in ring 0.
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: user file syscall test failed\r\n"); }
        halt();
    }

    #[cfg(not(feature = "qemu-user-shell-test"))]
    {
        // Publish the frame allocator so the shell's program-loading path
        // (SYS_EXEC / `run`) can allocate user frames without a threaded handle.
        systemes_kernel::memory::install_frame_allocator(frame_allocator);
        unsafe { debug_write(b"SYSTEMES: starting interactive shell\r\n"); }
        let mut shell_ctx = systemes_kernel::userland::shell::ShellContext {
            kernel_root: page_table_root,
            boot_free_pages: initial_free_pages,
        };
        unsafe { asm!("sti", options(nomem, nostack)); }
        systemes_kernel::userland::shell::run_shell(&mut shell_ctx);
        unsafe { debug_write(b"SYSTEMES: interactive shell exited\r\n"); }
        loop {
            // SAFETY: The interactive shell returned; idle with interrupts enabled.
            unsafe { asm!("sti; hlt", options(nomem, nostack)); }
        }
    }

    #[cfg(feature = "qemu-user-shell-test")]
    {
    // T11/T12: load and launch the userland shell (ELF64), which uses
    // SYS_WRITE (prompt/echo) and SYS_READ (console input) via the serial UART.
    // The ELF is loaded from the VFS (`/shell`) when a virtio-blk disk is
    // present, falling back to the embedded image otherwise.
    let (shell_data, loaded_from_vfs) = match rootfs::read_file("/shell") {
        Some(data) => (data, true),
        None => (SHELL_ELF.to_vec(), false),
    };
    if loaded_from_vfs {
        unsafe { debug_write(b"SYSTEMES: shell loaded from VFS (/shell)\r\n"); }
    } else if rootfs::is_mounted() {
        unsafe { debug_write(b"SYSTEMES: /shell not found on VFS; embedded shell\r\n"); }
    } else {
        unsafe { debug_write(b"SYSTEMES: no virtio-blk disk; embedded shell\r\n"); }
    }

    unsafe { debug_write(b"SYSTEMES: launching userland shell\r\n"); }
    let mut shell_space = match unsafe { AddressSpace::create(&mut frame_allocator, page_table_root) } {
        Ok(space) => space,
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell address space failed\r\n"); }
            halt();
        }
    };
    let shell_entry = match unsafe {
        load_elf(&shell_data, &mut frame_allocator, &mut shell_space)
    } {
        Ok(entry) => entry,
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell ELF load failed\r\n"); }
            halt();
        }
    };
    let shell_buffer = USER_BASE + 0x7000;
    let buffer_frame = match frame_allocator.allocate_frame() {
        Some(frame) if frame % systemes_kernel::memory::PAGE_SIZE == 0 && frame < IDENTITY_MAP_BYTES => frame,
        _ => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell buffer frame unavailable\r\n"); }
            halt();
        }
    };
    unsafe {
        core::ptr::write_bytes(buffer_frame as *mut u8, 0, systemes_kernel::memory::PAGE_SIZE as usize);
        core::ptr::copy_nonoverlapping(b"> ".as_ptr(), buffer_frame as *mut u8, 2);
    }
    if unsafe {
        shell_space.map_user_page(
            &mut frame_allocator,
            shell_buffer,
            buffer_frame,
            UserPagePermissions::ReadWriteNoExecute,
        )
    }
    .is_err()
    {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell buffer mapping failed\r\n"); }
        halt();
    }

    let stack_page = USER_BASE + 0x9000;
    let stack_frame = match frame_allocator.allocate_frame() {
        Some(frame) if frame % systemes_kernel::memory::PAGE_SIZE == 0 && frame < IDENTITY_MAP_BYTES => frame,
        _ => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell stack frame unavailable\r\n"); }
            halt();
        }
    };
    unsafe {
        core::ptr::write_bytes(stack_frame as *mut u8, 0, systemes_kernel::memory::PAGE_SIZE as usize);
    }
    if unsafe {
        shell_space.map_user_page(
            &mut frame_allocator,
            stack_page,
            stack_frame,
            UserPagePermissions::ReadWriteNoExecute,
        )
    }
    .is_err()
    {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell stack mapping failed\r\n"); }
        halt();
    }

    let shell_stack = stack_page + systemes_kernel::memory::PAGE_SIZE - 16;

    // The shell is a normal scheduler-owned Process. The boot continuation
    // remains the synchronous observer and resumes after the task exit handoff.
    let (shell_pid, shell_handle) = match systemes_kernel::process::create_process_with_task(
        0,
        shell_space,
        shell_entry,
        shell_stack,
        systemes_kernel::file_descriptors::ProcessFileTable::new(),
    ) {
        Ok(process) => process,
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell process creation failed\r\n"); }
            halt();
        }
    };
    let saved_rsp = match systemes_kernel::process::prepare_process_thread(shell_pid, shell_handle) {
        Ok(saved_rsp) => saved_rsp,
        Err(_) => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell task preparation failed\r\n"); }
            halt();
        }
    };
    if systemes_kernel::process::publish_process_task(shell_pid, saved_rsp).is_err() {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell task publication failed\r\n"); }
        halt();
    }

    unsafe { debug_write(b"SYSTEMES_TEST: user shell address space published to Process manager\r\n"); }
    unsafe { debug_write(b"SYSTEMES: userland shell ready\r\n"); }
    unsafe { asm!("sti", options(nomem, nostack)); }
    loop {
        match systemes_kernel::process::process_state(shell_pid) {
            Some(systemes_kernel::process::ProcessState::Exited)
            | Some(systemes_kernel::process::ProcessState::Reaping) => break,
            Some(_) => systemes_kernel::scheduler::yield_now(),
            None => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell process disappeared before exit\r\n"); }
                halt();
            }
        }
    }
    let shell_exit_status = match systemes_kernel::process::process_exit_code(shell_pid) {
        Some(status) => status,
        None => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell exit status missing\r\n"); }
            halt();
        }
    };

    // Reclamation is deferred until the scheduler has switched away from the
    // shell CR3 and all CPU acknowledgements/pins have cleared.
    let mut reaped = 0usize;
    for _ in 0..8 {
        match systemes_kernel::process::drain_reaper(
            systemes_kernel::scheduler::current_cpu_index(),
            &mut frame_allocator,
        ) {
            Ok(count) => reaped += count,
            Err(_) => {
                unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell process reaper failed\r\n"); }
                halt();
            }
        }
        if reaped != 0 { break; }
        systemes_kernel::scheduler::yield_now();
    }
    if reaped != 1 {
        unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: shell process resources were not reclaimed\r\n"); }
        halt();
    }
    unsafe {
        debug_write(b"SYSTEMES: user process exited with status ");
        let mut digits = [0; 20];
        let length = encode_decimal(shell_exit_status as u64, &mut digits);
        debug_write(&digits[..length]);
        debug_write(b"\r\n");
    }
    loop {
        // SAFETY: The user process has exited and the kernel can idle with interrupts enabled.
        unsafe { asm!("sti; hlt", options(nomem, nostack)); }
    }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: panic\r\n"); }
    halt();
}
