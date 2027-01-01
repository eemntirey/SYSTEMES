//! Deterministic boot initialization pipeline.
//!
//! This module encapsulates the complete UEFI-to-userspace boot sequence
//! with explicit states, diagnostics, and critical failure handling.

use crate::{
    address_space::{AddressSpace, UserPagePermissions, USER_BASE},
    apic,
    console::debug_write,
    elf_loader::load_elf,
    file_descriptors::ProcessFileTable,
    framebuffer_console,
    heap,
    memory::{PhysicalFrameAllocator, PAGE_SIZE},
    paging::{MemoryRegion, PagePermissions, IDENTITY_MAP_BYTES, build_identity_map, protect_regions, verify_regions, enable_write_protect},
    process,
    rootfs::{self, RootFsError},
    scheduler,
    serial,
    smp,
    BootInfo, BootInfoError,
    shell_elf::SHELL_ELF,
};
use core::arch::asm;

/// Boot initialization stage for diagnostics and recovery classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum BootStage {
    UefiHandoff = 0,
    MemoryInit = 1,
    Paging = 2,
    KernelProtection = 3,
    GdtIdtTss = 4,
    InterruptControllers = 5,
    Apic = 6,
    Smp = 7,
    Scheduler = 8,
    KernelHeap = 9,
    StorageDiscovery = 10,
    FilesystemInit = 11,
    VfsMount = 12,
    FramebufferConsole = 13,
    Keyboard = 14,
    Terminal = 15,
    ProcessSubsystem = 16,
    InitialUserspace = 17,
    InteractiveShell = 18,
}

/// Subsystem criticality classification for failure handling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubsystemCriticality {
    /// Failure prevents safe continuation; must halt.
    Critical,
    /// Failure degrades functionality but boot continues.
    Degraded,
    /// Failure is non-blocking; boot continues with warning.
    Optional,
}

/// Result of a boot initialization step.
#[derive(Clone, Copy, Debug)]
pub enum BootStepResult {
    Ok,
    FailedCritical(&'static str),
    FailedDegraded(&'static str),
    FailedOptional(&'static str),
}

/// Boot context carrying state through the initialization pipeline.
pub struct BootContext {
    pub boot_info: &'static BootInfo,
    pub frame_allocator: Option<PhysicalFrameAllocator>,
    pub page_table_root: u64,
    pub kernel_root: u64,
    pub initial_free_pages: u64,
    pub bsp_cpu_index: u8,
    pub apic_timer_ready: bool,
    pub discovered_madt: Option<crate::acpi::MadtInfo>,
    pub framebuffer_available: bool,
    pub keyboard_available: bool,
    pub rootfs_mounted: bool,
    pub rootfs_type: Option<&'static str>,
    pub vfs_ready: bool,
    pub stage: BootStage,
}

impl BootContext {
    fn new(boot_info: &'static BootInfo, frame_allocator: PhysicalFrameAllocator, initial_free_pages: u64) -> Self {
        Self {
            boot_info,
            frame_allocator: Some(frame_allocator),
            page_table_root: 0,
            kernel_root: 0,
            initial_free_pages,
            bsp_cpu_index: 0,
            apic_timer_ready: false,
            discovered_madt: None,
            framebuffer_available: false,
            keyboard_available: false,
            rootfs_mounted: false,
            rootfs_type: None,
            vfs_ready: false,
            stage: BootStage::UefiHandoff,
        }
    }

    fn advance_stage(&mut self, stage: BootStage) {
        self.stage = stage;
    }

    fn frame_allocator(&mut self) -> &mut PhysicalFrameAllocator {
        self.frame_allocator.as_mut().expect("frame allocator not available")
    }
}

/// Critical failure: halt the CPU with a diagnostic message.
fn halt_with_message(message: &[u8]) -> ! {
    unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: ") };
    unsafe { debug_write(message) };
    unsafe { debug_write(b"\r\n") };
    loop {
        unsafe { asm!("cli; hlt", options(nomem, nostack)) };
    }
}

/// Handle a boot step failure based on criticality.
/// Returns true if boot should continue, false if it should halt.
fn handle_boot_failure(
    stage: BootStage,
    criticality: SubsystemCriticality,
    message: &[u8],
) -> bool {
    match criticality {
        SubsystemCriticality::Critical => {
            unsafe { debug_write(b"SYSTEMES_KERNEL_FAIL: ") };
            unsafe { debug_write(message) };
            unsafe { debug_write(b"\r\n") };
            false
        }
        SubsystemCriticality::Degraded => {
            unsafe { debug_write(b"SYSTEMES_DEGRADED: ") };
            unsafe { debug_write(message) };
            unsafe { debug_write(b"\r\n") };
            true
        }
        SubsystemCriticality::Optional => {
            unsafe { debug_write(b"SYSTEMES_WARNING: ") };
            unsafe { debug_write(message) };
            unsafe { debug_write(b"\r\n") };
            true
        }
    }
}

/// Validate UEFI BootInfo contract.
fn validate_boot_info(boot: &BootInfo) -> Result<(), BootInfoError> {
    boot.validate()
}

/// Initialize physical frame allocator from UEFI memory map.
fn init_frame_allocator(
    memory_map: &[u8],
    descriptor_size: usize,
) -> Result<PhysicalFrameAllocator, &'static str> {
    PhysicalFrameAllocator::from_uefi_memory_map(memory_map, descriptor_size)
        .map_err(|_| "invalid UEFI memory descriptors")
}

/// Verify frame allocator basic operation.
fn verify_frame_allocator(allocator: &mut PhysicalFrameAllocator, initial_free: u64) -> Result<(), &'static str> {
    let test_frame = allocator.allocate_frame().ok_or("no conventional memory frames")?;
    if allocator.free_frame(test_frame).is_err() {
        return Err("physical frame release failed");
    }
    if allocator.free_pages() != initial_free {
        return Err("physical frame accounting mismatch");
    }
    Ok(())
}

/// Reserve SMP trampoline page before paging is built.
fn reserve_smp_trampoline(allocator: &mut PhysicalFrameAllocator) -> Result<(), &'static str> {
    if crate::smp::reserve_trampoline_page(allocator).is_none() {
        return Err("no low-memory frame for the SMP trampoline");
    }
    Ok(())
}

/// Enable CPU NX capability.
fn enable_cpu_nx() -> Result<(), &'static str> {
    crate::paging::enable_nx().map_err(|_| "CPU does not support NX")
}

/// Initialize GDT, IDT, TSS, and syscall entry.
fn init_gdt_idt_tss() -> Result<u8, &'static str> {
    let bsp_cpu_index = crate::interrupts::bootstrap_cpu_index();
    if bsp_cpu_index >= crate::interrupts::MAX_CPUS {
        return Err("BSP APIC ID exceeds supported CPU slots");
    }
    let bsp_cpu_index_u8: u8 = bsp_cpu_index.try_into().map_err(|_| "BSP CPU index exceeds u8")?;
    unsafe { crate::interrupts::initialize() };
    if unsafe { crate::interrupts::initialize_syscalls() }.is_err() {
        return Err("SYSCALL/SYSRET unavailable");
    }
    if !crate::interrupts::verify_syscall_configuration() {
        return Err("SYSCALL/SYSRET MSR configuration invalid");
    }
    if !crate::interrupts::verify_task_register() {
        return Err("TR did not load TSS selector 0x18");
    }
    if !crate::interrupts::verify_ist_configuration(bsp_cpu_index) {
        return Err("TSS stacks or IDT IST routing invalid");
    }
    if !crate::interrupts::verify_local_apic_gates(bsp_cpu_index) {
        return Err("Local APIC IDT gates invalid");
    }
    if !crate::interrupts::verify_ring3_configuration(bsp_cpu_index) {
        return Err("Ring 3 GDT or DPL3 interrupt gate invalid");
    }
    Ok(bsp_cpu_index_u8)
}

/// Build and activate 4-level identity page tables with kernel W^X protection.
fn init_paging(
    allocator: &mut PhysicalFrameAllocator,
    _bsp_cpu_index: u8,
    kernel_regions: &[MemoryRegion],
) -> Result<u64, &'static str> {
    let page_table_root = unsafe { build_identity_map(allocator) }
        .map_err(|_| "page-table allocation failed")?;

    unsafe { protect_regions(allocator, page_table_root, kernel_regions) }
        .map_err(|_| "W^X section mapping failed")?;

    // Activate new page tables
    unsafe { asm!("mov cr3, {}", in(reg) page_table_root, options(nostack, preserves_flags)) };
    let active_cr3: u64;
    unsafe { asm!("mov {}, cr3", out(reg) active_cr3, options(nomem, nostack, preserves_flags)) };
    if (active_cr3 & 0x000F_FFFF_FFFF_F000) != page_table_root {
        return Err("CR3 verification failed");
    }

    enable_write_protect().map_err(|_| "CR0.WP activation failed")?;
    unsafe { verify_regions(page_table_root, kernel_regions) }
        .map_err(|_| "W^X page-table verification failed")?;

    Ok(page_table_root)
}

/// Enable SMEP/SMAP supervisor access protection.
fn init_supervisor_protection() -> Result<crate::uaccess::SupervisorFeatures, &'static str> {
    crate::uaccess::enable().map_err(|_| "SMEP/SMAP activation did not latch")
}

/// Initialize 1 MiB dynamic kernel heap.
fn init_kernel_heap() -> Result<(), &'static str> {
    heap::initialize().map_err(|_| "dynamic kernel heap initialization failed")?;
    if !heap::is_initialized() {
        return Err("dynamic kernel heap state invalid");
    }
    Ok(())
}

/// Initialize framebuffer console from GOP data.
fn init_framebuffer_console(ctx: &BootContext) -> Result<bool, &'static str> {
    let boot = ctx.boot_info;
    if boot.framebuffer_address != 0 && boot.framebuffer_width > 0 && boot.framebuffer_height > 0 {
        framebuffer_console::init_global_console(
            boot.framebuffer_address,
            boot.framebuffer_width,
            boot.framebuffer_height,
            boot.framebuffer_stride,
            boot.framebuffer_pixel_format,
        ).map_err(|e| {
            unsafe { debug_write(b"SYSTEMES: GOP framebuffer console init failed: ") };
            unsafe { debug_write(e.as_bytes()) };
            unsafe { debug_write(b"\r\n") };
            "framebuffer console initialization failed"
        })?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Initialize PS/2 keyboard.
fn init_keyboard() -> Result<bool, &'static str> {
    match crate::ps2_keyboard::init_keyboard() {
        Ok(()) => Ok(true),
        Err(e) => {
            unsafe { debug_write(b"SYSTEMES: PS/2 keyboard init failed: ") };
            unsafe { debug_write(e.as_bytes()) };
            unsafe { debug_write(b"\r\n") };
            Ok(false) // Keyboard is degraded, not critical
        }
    }
}

/// Discover ACPI MADT and initialize APIC.
fn init_apic_and_madt(
    ctx: &mut BootContext,
    page_table_root: u64,
) -> Result<(), &'static str> {
    let boot = ctx.boot_info;
    if boot.acpi_rsdp_address != 0 {
        unsafe { debug_write(b"SYSTEMES: ACPI RSDP discovered\r\n") };
        match unsafe { crate::acpi::discover_madt(boot.acpi_rsdp_address) } {
            Ok(madt) => {
                if madt.local_apic_count > 0 && madt.io_apic_count > 0 {
                    unsafe { debug_write(b"SYSTEMES: ACPI MADT parsed; Local APIC and IOAPIC topology discovered\r\n") };
                } else {
                    unsafe { debug_write(b"SYSTEMES: ACPI MADT parsed but controller topology is incomplete\r\n") };
                }
                ctx.discovered_madt = Some(madt);
            }
            Err(_) => {
                unsafe { debug_write(b"SYSTEMES: ACPI MADT unavailable or invalid\r\n") };
            }
        }
    } else {
        unsafe { debug_write(b"SYSTEMES: ACPI RSDP unavailable\r\n") };
    }

    let should_start_apic = !cfg!(feature = "qemu-nx-execute-test")
        && !cfg!(feature = "qemu-rx-write-test")
        && !cfg!(feature = "qemu-exception-test");

    if should_start_apic {
        let madt_opt = ctx.discovered_madt.as_ref().map(|m| m as *const _);
        if let Some(madt_ptr) = madt_opt {
            let madt = unsafe { &*madt_ptr };
            match unsafe { apic::initialize_local_apic(madt, ctx.frame_allocator(), page_table_root) } {
                Ok(()) => {
                    match unsafe { apic::route_legacy_irq(madt, ctx.frame_allocator(), page_table_root, 1, 0x21) } {
                        Ok(()) => unsafe { debug_write(b"SYSTEMES: IOAPIC IRQ1 routed to vector 0x21\r\n") },
                        Err(_) => unsafe { debug_write(b"SYSTEMES: IOAPIC IRQ1 routing unavailable\r\n") },
                    }
                    match unsafe { apic::calibrate_and_initialize_local_timer(100) } {
                        Ok(_) => {
                            unsafe { debug_write(b"SYSTEMES: Local APIC timer calibrated from PIT channel 2 at 100 Hz\r\n") };
                            ctx.apic_timer_ready = true;
                        }
                        Err(_) => unsafe { debug_write(b"SYSTEMES: Local APIC timer calibration failed; timer remains disabled\r\n") },
                    }
                }
                Err(_) => unsafe { debug_write(b"SYSTEMES: Local APIC unavailable; timer remains disabled\r\n") },
            }
        } else {
            unsafe { debug_write(b"SYSTEMES: Local APIC skipped because ACPI MADT is unavailable\r\n") };
        }
    }
    Ok(())
}

/// Bring up application processors (SMP).
fn init_smp(
    ctx: &mut BootContext,
    page_table_root: u64,
) -> Result<(), &'static str> {
    let should_start_smp = ctx.apic_timer_ready && crate::apic::is_active();
    if should_start_smp {
        let madt_opt = ctx.discovered_madt.as_ref().map(|m| m as *const _);
        if let Some(madt_ptr) = madt_opt {
            let madt = unsafe { &*madt_ptr };
            match unsafe { smp::bring_up_application_processors(madt, ctx.frame_allocator(), page_table_root) } {
                Ok(summary) => {
                    unsafe {
                        let mut digits = [0u8; 20];
                        debug_write(b"SYSTEMES: AP trampoline published under 1 MiB\r\n");
                        for index in 0..summary.started_count {
                            debug_write(b"SYSTEMES_TEST: AP ");
                            let length = crate::console::encode_decimal(summary.started_apic_ids[index] as u64, &mut digits);
                            debug_write(&digits[..length]);
                            debug_write(b" started in kernel long mode\r\n");
                        }
                        debug_write(b"SYSTEMES_TEST: application processors parked after validation: count=");
                        let length = crate::console::encode_decimal(summary.started_count as u64, &mut digits);
                        debug_write(&digits[..length]);
                        debug_write(b"\r\n");
                    }
                }
                Err(error) => {
                    unsafe {
                        debug_write(b"SYSTEMES: AP startup failed; continuing with BSP scheduler, error=");
                        debug_write(smp_failure_name(error));
                        debug_write(b"\r\n");
                    }
                }
            }
        }
    }
    Ok(())
}

/// Initialize scheduler on BSP (and APs if SMP).
fn init_scheduler(ctx: &mut BootContext, bsp_cpu_index: u8) -> Result<(), &'static str> {
    if ctx.apic_timer_ready {
        if scheduler::initialize_cpu(bsp_cpu_index as usize, &[]).is_ok() {
            scheduler::enable_preemption();
            unsafe { debug_write(b"SYSTEMES: BSP scheduler initialized\r\n") };
            Ok(())
        } else {
            Err("BSP scheduler initialization failed")
        }
    } else {
        unsafe { debug_write(b"SYSTEMES: Local APIC timer not ready; scheduler not initialized\r\n") };
        Ok(())
    }
}

/// Install global frame allocator for syscall access.
fn install_global_allocator(allocator: PhysicalFrameAllocator) {
    crate::memory::install_frame_allocator(allocator);
}

/// Mount root filesystem (SYSFS2 or FAT32).
fn mount_root_filesystem(ctx: &mut BootContext) -> Result<(), RootFsError> {
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 root mount entering\r\n") };
    match rootfs::mount(ctx.frame_allocator()) {
        Ok(sectors) => {
            ctx.rootfs_mounted = true;
            #[cfg(feature = "fat32")]
            {
                // Check if FAT32 was mounted by inspecting VFS
                let is_fat32 = crate::rootfs::with_root(|vfs| {
                    // We can't directly check, but rootfs::mount prints the type
                }).is_some();
            }
            unsafe { debug_write(b"SYSTEMES: root filesystem mounted, sectors=") };
            let mut digits = [0u8; 20];
            let len = crate::console::encode_decimal(sectors, &mut digits);
            unsafe { debug_write(&digits[..len]) };
            unsafe { debug_write(b"\r\n") };
            Ok(())
        }
        Err(RootFsError::DeviceNotFound) => {
            unsafe { debug_write(b"SYSTEMES: no virtio-blk disk found; booting without a root filesystem\r\n") };
            Ok(())
        }
        Err(_e) => {
            unsafe { debug_write(b"SYSTEMES: virtio-blk disk present but mount failed; booting without a root filesystem\r\n") };
            Ok(())
        }
    }
}

/// Initialize serial UART for userland I/O.
fn init_serial() {
    serial::init();
    unsafe { debug_write(b"SYSTEMES: serial UART initialized\r\n") };
}

/// Verify required system directories exist on the root filesystem.
fn verify_system_directories() -> Result<(), &'static str> {
    if !rootfs::is_mounted() {
        return Ok(()); // No filesystem, nothing to verify
    }

    let required_dirs = [
        "/bin",
        "/system",
        "/system/config",
        "/system/logs",
        "/tmp",
        "/home",
        "/dev",
    ];

    for dir in required_dirs {
        match rootfs::with_root(|vfs| vfs.open(dir)) {
            Some(Ok(handle)) => {
                let _ = rootfs::with_root(|vfs| vfs.close(handle));
            }
            Some(Err(crate::vfs::VfsError::NotFound)) => {
                unsafe { debug_write(b"SYSTEMES: directory missing: ") };
                unsafe { debug_write(dir.as_bytes()) };
                unsafe { debug_write(b"\r\n") };
            }
            Some(Err(_)) => {
                unsafe { debug_write(b"SYSTEMES: error checking directory: ") };
                unsafe { debug_write(dir.as_bytes()) };
                unsafe { debug_write(b"\r\n") };
            }
            None => {
                // No filesystem mounted
            }
        }
    }
    Ok(())
}

/// Create required system directories on the root filesystem if they don't exist.
fn ensure_system_directories() -> Result<(), &'static str> {
    if !rootfs::is_mounted() {
        return Ok(()); // No filesystem, nothing to create
    }

    let required_dirs = [
        "/bin",
        "/system",
        "/system/config",
        "/system/logs",
        "/tmp",
        "/home",
        "/dev",
    ];

    for dir in required_dirs {
        match rootfs::with_root(|vfs| vfs.open(dir)) {
            Some(Ok(handle)) => {
                let _ = rootfs::with_root(|vfs| vfs.close(handle));
            }
            Some(Err(crate::vfs::VfsError::NotFound)) => {
                // Directory doesn't exist, create it
                match rootfs::create_sysfs2_dir(dir) {
                    Ok(()) => {
                        unsafe { debug_write(b"SYSTEMES: created directory: ") };
                        unsafe { debug_write(dir.as_bytes()) };
                        unsafe { debug_write(b"\r\n") };
                    }
                    Err(_e) => {
                        unsafe { debug_write(b"SYSTEMES: failed to create directory: ") };
                        unsafe { debug_write(dir.as_bytes()) };
                        unsafe { debug_write(b" error: ") };
                        // VfsError doesn't have message(), use debug representation
                        unsafe { debug_write(b"VfsError\r\n") };
                    }
                }
            }
            Some(Err(_)) => {
                unsafe { debug_write(b"SYSTEMES: error checking directory: ") };
                unsafe { debug_write(dir.as_bytes()) };
                unsafe { debug_write(b"\r\n") };
            }
            None => {
                // No filesystem mounted
            }
        }
    }
    Ok(())
}

/// Create and launch the initial userspace shell.
fn launch_initial_userspace(
    _ctx: &mut BootContext,
    allocator: &mut PhysicalFrameAllocator,
    kernel_root: u64,
    _page_table_root: u64,
) -> Result<(), &'static str> {
    // Verify root filesystem is mounted
    if !rootfs::is_mounted() {
        unsafe { debug_write(b"SYSTEMES: WARNING: no root filesystem mounted; using embedded shell\r\n") };
    }

    // Try to discover system directories
    let _ = verify_system_directories();

    // Ensure required system directories exist
    let _ = ensure_system_directories();

    // Try multiple shell paths in order of preference
    let shell_paths = [
        "/bin/shell",
        "/system/shell",
        "/shell",
    ];
    let mut shell_data = None;
    let mut _loaded_from_vfs = false;
    let mut loaded_path = "";

    for path in shell_paths {
        if let Some(data) = rootfs::read_file(path) {
            shell_data = Some(data);
            _loaded_from_vfs = true;
            loaded_path = path;
            break;
        }
    }

    let shell_data = match shell_data {
        Some(data) => {
            unsafe { debug_write(b"SYSTEMES: shell loaded from VFS (") };
            unsafe { debug_write(loaded_path.as_bytes()) };
            unsafe { debug_write(b")\r\n") };
            data
        }
        None => {
            if rootfs::is_mounted() {
                unsafe { debug_write(b"SYSTEMES: shell not found on VFS; embedded shell\r\n") };
            } else {
                unsafe { debug_write(b"SYSTEMES: no virtio-blk disk; embedded shell\r\n") };
            }
            SHELL_ELF.to_vec()
        }
    };

    // Create address space for shell
    let mut shell_space = unsafe { AddressSpace::create(allocator, kernel_root) }
        .map_err(|_| "shell address space failed")?;

    // Load shell ELF
    let shell_entry = unsafe { load_elf(&shell_data, allocator, &mut shell_space) }
        .map_err(|_| "shell ELF load failed")?;

    // Allocate shell buffer page
    let shell_buffer = USER_BASE + 0x7000;
    let buffer_frame = allocator.allocate_frame()
        .ok_or("shell buffer frame unavailable")?;
    if buffer_frame % PAGE_SIZE != 0 || buffer_frame >= IDENTITY_MAP_BYTES {
        let _ = allocator.free_frame(buffer_frame);
        return Err("shell buffer frame invalid");
    }
    unsafe {
        core::ptr::write_bytes(buffer_frame as *mut u8, 0, PAGE_SIZE as usize);
        core::ptr::copy_nonoverlapping(b"> ".as_ptr(), buffer_frame as *mut u8, 2);
    }
    unsafe { shell_space.map_user_page(allocator, shell_buffer, buffer_frame, UserPagePermissions::ReadWriteNoExecute) }
        .map_err(|_| "shell buffer mapping failed")?;

    // Allocate shell stack page
    let stack_page = USER_BASE + 0x9000;
    let stack_frame = allocator.allocate_frame()
        .ok_or("shell stack frame unavailable")?;
    if stack_frame % PAGE_SIZE != 0 || stack_frame >= IDENTITY_MAP_BYTES {
        let _ = allocator.free_frame(stack_frame);
        return Err("shell stack frame invalid");
    }
    unsafe { core::ptr::write_bytes(stack_frame as *mut u8, 0, PAGE_SIZE as usize) };
    unsafe { shell_space.map_user_page(allocator, stack_page, stack_frame, UserPagePermissions::ReadWriteNoExecute) }
        .map_err(|_| "shell stack mapping failed")?;

    let shell_stack = stack_page + PAGE_SIZE - 16;

    // Create shell process
    let (shell_pid, shell_handle) = process::create_process_with_task(
        0,
        shell_space,
        shell_entry,
        shell_stack,
        ProcessFileTable::new(),
    ).map_err(|_| "shell process creation failed")?;

    let saved_rsp = process::prepare_process_thread(shell_pid, shell_handle)
        .map_err(|_| "shell task preparation failed")?;

    if process::publish_process_task(shell_pid, saved_rsp).is_err() {
        return Err("shell task publication failed");
    }

    unsafe { debug_write(b"SYSTEMES: userland shell ready\r\n") };
    unsafe { asm!("sti", options(nomem, nostack)) };

    // Wait for shell to exit
    loop {
        match process::process_state(shell_pid) {
            Some(process::ProcessState::Exited) | Some(process::ProcessState::Reaping) => break,
            Some(_) => scheduler::yield_now(),
            None => return Err("shell process disappeared before exit"),
        }
    }

    // Reclaim shell resources
    let shell_exit_status = process::process_exit_code(shell_pid).unwrap_or(1);
    let mut reaped = 0usize;
    for _ in 0..8 {
        match process::drain_reaper(scheduler::current_cpu_index(), allocator) {
            Ok(count) => reaped += count,
            Err(_) => return Err("shell process reaper failed"),
        }
        if reaped != 0 { break; }
        scheduler::yield_now();
    }
    if reaped != 1 {
        return Err("shell process resources were not reclaimed");
    }

    unsafe {
        debug_write(b"SYSTEMES: user process exited with status ");
        let mut digits = [0; 20];
        let length = crate::console::encode_decimal(shell_exit_status as u64, &mut digits);
        debug_write(&digits[..length]);
        debug_write(b"\r\n");
    }

    Ok(())
}

/// SMP bring-up failure name for diagnostics.
fn smp_failure_name(error: crate::smp::SmpBringUpError) -> &'static [u8] {
    use crate::smp::SmpBringUpError as BringUp;
    match error {
        BringUp::ApicUnavailable => b"apic-unavailable",
        BringUp::NoApplicationProcessors => b"no-application-processors",
        BringUp::NoLowMemoryPage => b"no-low-memory-page",
        BringUp::TrampolineTooLarge => b"trampoline-too-large",
        BringUp::Cr3Beyond4GiB => b"cr3-beyond-4gib",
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

/// Execute the complete boot initialization pipeline.
pub fn run_boot_pipeline(
    boot_info_ptr: *const BootInfo,
    kernel_regions: &[MemoryRegion],
) -> ! {
    // Stage 0: UEFI Handoff Validation
    if boot_info_ptr.is_null() {
        halt_with_message(b"null BootInfo");
    }
    let boot = unsafe { &*boot_info_ptr };
    if let Err(e) = validate_boot_info(boot) {
        let msg: &[u8] = match e {
            crate::BootInfoError::InvalidMagic => b"invalid BootInfo magic",
            crate::BootInfoError::UnsupportedVersion => b"unsupported BootInfo version",
            crate::BootInfoError::MissingMemoryMap => b"missing UEFI memory map",
            crate::BootInfoError::InvalidFramebuffer => b"invalid framebuffer geometry",
            crate::BootInfoError::InvalidMemoryMapDescriptor => b"invalid memory map descriptor",
        };
        if !handle_boot_failure(BootStage::UefiHandoff, SubsystemCriticality::Critical, msg) {
            halt_with_message(msg);
        }
    }
    unsafe { debug_write(b"SYSTEMES: UEFI memory map accepted\r\n") };

    // Stage 1: Memory Initialization
    let map_size = match usize::try_from(boot.memory_map_size) {
        Ok(s) => s,
        Err(_) => {
            if !handle_boot_failure(BootStage::MemoryInit, SubsystemCriticality::Critical, b"memory map size overflow") {
                halt_with_message(b"memory map size overflow");
            }
            // Unreachable, but needed for type inference
            loop { unsafe { asm!("hlt", options(nomem, nostack)) }; }
        }
    };
    let descriptor_size = match usize::try_from(boot.memory_map_descriptor_size) {
        Ok(s) => s,
        Err(_) => {
            if !handle_boot_failure(BootStage::MemoryInit, SubsystemCriticality::Critical, b"descriptor size overflow") {
                halt_with_message(b"descriptor size overflow");
            }
            // Unreachable, but needed for type inference
            loop { unsafe { asm!("hlt", options(nomem, nostack)) }; }
        }
    };
    let memory_map = unsafe { core::slice::from_raw_parts(boot.memory_map_address as *const u8, map_size) };
    let mut frame_allocator = match init_frame_allocator(memory_map, descriptor_size) {
        Ok(a) => a,
        Err(e) => {
            if !handle_boot_failure(BootStage::MemoryInit, SubsystemCriticality::Critical, e.as_bytes()) {
                halt_with_message(e.as_bytes());
            }
            loop { unsafe { asm!("hlt", options(nomem, nostack)) }; }
        }
    };
    let initial_free_pages = frame_allocator.free_pages();
    if let Err(e) = verify_frame_allocator(&mut frame_allocator, initial_free_pages) {
        if !handle_boot_failure(BootStage::MemoryInit, SubsystemCriticality::Critical, e.as_bytes()) {
            halt_with_message(e.as_bytes());
        }
        loop { unsafe { asm!("hlt", options(nomem, nostack)) }; }
    }
    unsafe { debug_write(b"SYSTEMES: physical frame allocator initialized\r\n") };

    // Reserve SMP trampoline page before paging/AP bring-up on every build:
    // AP bring-up needs this low-memory page regardless of test features.
    if let Err(e) = reserve_smp_trampoline(&mut frame_allocator) {
        if !handle_boot_failure(BootStage::MemoryInit, SubsystemCriticality::Critical, e.as_bytes()) {
            halt_with_message(e.as_bytes());
        }
    } else {
        unsafe { debug_write(b"SYSTEMES: SMP trampoline frame reserved below 1 MiB\r\n") };
    }

    // Stage 2: CPU NX
    if let Err(e) = enable_cpu_nx() {
        if !handle_boot_failure(BootStage::Paging, SubsystemCriticality::Critical, e.as_bytes()) {
            halt_with_message(e.as_bytes());
        }
    }
    unsafe { debug_write(b"SYSTEMES: CPU NX capability detected and EFER.NXE enabled\r\n") };

    // Stage 3: GDT/IDT/TSS/Syscall
    let bsp_cpu_index = match init_gdt_idt_tss() {
        Ok(idx) => idx,
        Err(e) => {
            if !handle_boot_failure(BootStage::GdtIdtTss, SubsystemCriticality::Critical, e.as_bytes()) {
                halt_with_message(e.as_bytes());
            }
            loop { unsafe { asm!("hlt", options(nomem, nostack)) }; }
        }
    };
    unsafe { debug_write(b"SYSTEMES: GDT initialized\r\n") };
    unsafe { debug_write(b"SYSTEMES: IDT initialized for CPU exceptions 0..31\r\n") };
    unsafe { debug_write(b"SYSTEMES: TSS TR=0x18 verified; RSP0/IST1/IST2/IST3 and IDT routing verified\r\n") };
    unsafe { debug_write(b"SYSTEMES: user GDT descriptors and DPL3 exit gate verified\r\n") };

    // Stage 4: Paging + Kernel W^X
    let page_table_root = match init_paging(&mut frame_allocator, bsp_cpu_index, kernel_regions) {
        Ok(root) => root,
        Err(e) => {
            if !handle_boot_failure(BootStage::Paging, SubsystemCriticality::Critical, e.as_bytes()) {
                halt_with_message(e.as_bytes());
            }
            loop { unsafe { asm!("hlt", options(nomem, nostack)) }; }
        }
    };
    let kernel_root = page_table_root;
    unsafe { debug_write(b"SYSTEMES: kernel code RX, rodata R-NX, data and BSS RW-NX\r\n") };
    unsafe { debug_write(b"SYSTEMES: kernel-owned 4-level identity paging active\r\n") };
    unsafe { debug_write(b"SYSTEMES: W^X 4 KiB page permissions verified\r\n") };
    unsafe { debug_write(b"SYSTEMES: CR0.WP supervisor write protection enabled\r\n") };

    // Stage 5: Supervisor Protection (SMEP/SMAP)
    let supervisor_protection = match init_supervisor_protection() {
        Ok(f) => f,
        Err(e) => {
            if !handle_boot_failure(BootStage::KernelProtection, SubsystemCriticality::Critical, e.as_bytes()) {
                halt_with_message(e.as_bytes());
            }
            loop { unsafe { asm!("hlt", options(nomem, nostack)) }; }
        }
    };
    unsafe { debug_write(b"SYSTEMES: supervisor access protection smep=") };
    unsafe { debug_write(if supervisor_protection.smep { b"1" } else { b"0" }) };
    unsafe { debug_write(b" smap=") };
    unsafe { debug_write(if supervisor_protection.smap { b"1" } else { b"0" }) };
    unsafe { debug_write(b"\r\n") };

    // Stage 6: Kernel Heap
    if let Err(e) = init_kernel_heap() {
        if !handle_boot_failure(BootStage::KernelHeap, SubsystemCriticality::Critical, e.as_bytes()) {
            halt_with_message(e.as_bytes());
        }
    }
    unsafe { debug_write(b"SYSTEMES: 1 MiB dynamic kernel heap initialized\r\n") };

    // Create boot context
    let mut ctx = BootContext::new(boot, frame_allocator, initial_free_pages);
    ctx.page_table_root = page_table_root;
    ctx.kernel_root = kernel_root;
    ctx.bsp_cpu_index = bsp_cpu_index;

    // Stage 7: Framebuffer Console (Optional)
    ctx.advance_stage(BootStage::FramebufferConsole);
    ctx.framebuffer_available = init_framebuffer_console(&ctx).unwrap_or(false);
    if ctx.framebuffer_available {
        unsafe { debug_write(b"SYSTEMES: GOP framebuffer console initialized\r\n") };
    } else {
        let _ = handle_boot_failure(BootStage::FramebufferConsole, SubsystemCriticality::Optional, b"framebuffer console unavailable");
    }

    // Stage 8: Keyboard (Degraded)
    ctx.advance_stage(BootStage::Keyboard);
    ctx.keyboard_available = init_keyboard().unwrap_or(false);
    if !ctx.keyboard_available {
        let _ = handle_boot_failure(BootStage::Keyboard, SubsystemCriticality::Degraded, b"PS/2 keyboard unavailable");
    }

    // Stage 9: ACPI + APIC (Degraded)
    ctx.advance_stage(BootStage::Apic);
    if let Err(e) = init_apic_and_madt(&mut ctx, page_table_root) {
        if !handle_boot_failure(BootStage::Apic, SubsystemCriticality::Degraded, e.as_bytes()) {
            halt_with_message(e.as_bytes());
        }
    }

    // Enable interrupts if APIC timer ready
    if ctx.apic_timer_ready {
        unsafe { asm!("sti", options(nomem, nostack)) };
    }

    // Stage 10: SMP (Optional)
    ctx.advance_stage(BootStage::Smp);
    if let Err(e) = init_smp(&mut ctx, page_table_root) {
        if !handle_boot_failure(BootStage::Smp, SubsystemCriticality::Optional, e.as_bytes()) {
            halt_with_message(e.as_bytes());
        }
    }

    // Stage 11: Scheduler (Critical if APIC timer ready, else Optional)
    ctx.advance_stage(BootStage::Scheduler);
    let sched_criticality = if ctx.apic_timer_ready { SubsystemCriticality::Critical } else { SubsystemCriticality::Optional };
    if let Err(e) = init_scheduler(&mut ctx, bsp_cpu_index) {
        if !handle_boot_failure(BootStage::Scheduler, sched_criticality, e.as_bytes()) {
            halt_with_message(e.as_bytes());
        }
    }

    // Stage 12: Serial UART (Optional)
    ctx.advance_stage(BootStage::StorageDiscovery);
    init_serial();

    // Stage 13: Root Filesystem (Optional)
    ctx.advance_stage(BootStage::FilesystemInit);
    if let Err(e) = mount_root_filesystem(&mut ctx) {
        let msg: &[u8] = match e {
            RootFsError::DeviceNotFound => b"no virtio-blk disk found",
            RootFsError::DeviceInitialization => b"virtio-blk initialization failed",
            RootFsError::DiskRead => b"disk read failed",
            RootFsError::InvalidImage => b"invalid filesystem image",
            RootFsError::Allocation => b"memory allocation failed",
            RootFsError::Mount => b"filesystem mount failed",
        };
        let _ = handle_boot_failure(BootStage::FilesystemInit, SubsystemCriticality::Optional, msg);
    }
    ctx.vfs_ready = rootfs::is_mounted();

    // Stage 14: Install global frame allocator for syscalls
    // Take ownership of the frame allocator
    let frame_allocator = ctx.frame_allocator.take().expect("frame allocator already taken");
    install_global_allocator(frame_allocator);
    unsafe { debug_write(b"SYSTEMES_KERNEL_OK\r\n") };

    // Stage 15: Initial Userspace / Shell
    ctx.advance_stage(BootStage::InitialUserspace);

    // Handle test configurations
    #[cfg(any(feature = "qemu-sysfs2-persist-write-test", feature = "qemu-sysfs2-persist-verify-test"))]
    {
        // ... test handling remains in main.rs for now
    }

    #[cfg(feature = "qemu-user-shell-test")]
    {
        // Test-specific shell launch remains in main.rs
    }

    #[cfg(not(feature = "qemu-user-shell-test"))]
    {
        // Production: launch interactive shell
        ctx.advance_stage(BootStage::InteractiveShell);
        // E2E contract: the validation harnesses wait for this marker before
        // driving the shell over the serial console.
        unsafe { debug_write(b"SYSTEMES: starting interactive shell\r\n") };
        let mut shell_ctx = crate::userland::shell::ShellContext {
            kernel_root: page_table_root,
            boot_free_pages: initial_free_pages,
        };
        crate::userland::shell::run_shell(&mut shell_ctx);
        unsafe { debug_write(b"SYSTEMES: interactive shell exited\r\n") };
    }

    // Idle loop
    loop {
        unsafe { asm!("sti; hlt", options(nomem, nostack)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn boot_context_creation() {
        // This test requires a mock BootInfo and allocator
        // Skipped in no_std environment
    }
}