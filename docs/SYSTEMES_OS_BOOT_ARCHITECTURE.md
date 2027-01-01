# SYSTEMES OS 1.0 — Boot Architecture

## Overview

This document describes the deterministic boot initialization pipeline of SYSTEMES OS 1.0,
implemented in Phase G. The architecture replaces the monolithic inline boot sequence in
`main.rs` with a structured, stage-based pipeline in `kernel/src/boot.rs`.

## Design Principles

1. **Explicit Initialization States**: Every subsystem transitions through well-defined
   `BootStage` values, enabling precise diagnostics and dependency ordering.
2. **Subsystem Criticality Classification**: Each subsystem is classified as `Critical`,
   `Degraded`, or `Optional`. Critical failures halt the kernel; Degraded/Optional
   failures allow boot to continue with reduced functionality.
3. **No Uninitialized Subsystem Usage**: The pipeline enforces strict dependency ordering;
   no subsystem is used before its initialization completes.
4. **Deterministic Failure Handling**: `handle_boot_failure` provides consistent behavior
   based on criticality, with structured logging.
5. **Clear Synchronization**: Interrupts are enabled only after APIC timer calibration;
   SMP APs are brought up after timer and scheduler are ready on BSP.

## Boot Stage Enumeration

```rust
enum BootStage {
    UefiHandoff = 0,        // BootInfo validation
    MemoryInit = 1,         // Physical frame allocator from UEFI memory map
    Paging = 2,             // 4-level identity page tables
    KernelProtection = 3,   // W^X page permissions
    GdtIdtTss = 4,          // GDT, IDT, TSS, SYSCALL/SYSRET
    InterruptControllers = 5, // Local APIC, IOAPIC, timer calibration
    Apic = 6,               // APIC timer + IRQ routing
    Smp = 7,                // Application processor bring-up
    Scheduler = 8,          // Per-CPU schedulers + preemption
    KernelHeap = 9,         // 1 MiB dynamic kernel heap
    StorageDiscovery = 10,  // virtio-blk PCI enumeration
    FilesystemInit = 11,    // SYSFS2 / FAT32 mount
    VfsMount = 12,          // VFS ready for syscalls
    FramebufferConsole = 13, // GOP framebuffer
    Keyboard = 14,          // PS/2 keyboard
    Terminal = 15,          // Line editor (internal)
    ProcessSubsystem = 16,  // Process manager ready
    InitialUserspace = 17,  // Shell process creation
    InteractiveShell = 18,  // Shell prompt ready
}
```

## Subsystem Criticality Matrix

| Subsystem | Criticality | Failure Behavior |
|-----------|-------------|------------------|
| UEFI Handoff / BootInfo | Critical | Halt |
| Physical Frame Allocator | Critical | Halt |
| CPU NX (EFER.NXE) | Critical | Halt |
| GDT / IDT / TSS / SYSCALL | Critical | Halt |
| 4-Level Paging + W^X | Critical | Halt |
| SMEP / SMAP | Critical | Halt |
| Kernel Heap (1 MiB) | Critical | Halt |
| Local APIC Timer | Degraded | Continue, no timer/SMP |
| IOAPIC IRQ1 Routing | Degraded | Continue, no keyboard IRQ |
| SMP AP Bring-up | Optional | Continue on BSP only |
| Scheduler (if APIC timer) | Critical | Halt |
| Scheduler (no APIC timer) | Optional | Continue, no preemption |
| Framebuffer Console (GOP) | Optional | Warning, continue headless |
| PS/2 Keyboard | Degraded | Warning, continue without keyboard |
| Root Filesystem (SYSFS2/FAT32) | Optional | Warning, shell uses embedded fallback |
| Serial UART | Optional | Continue without serial |

## Initialization Pipeline Detail

### Stage 0: UEFI Handoff Validation
- Validate `BootInfo` magic, version, memory map presence, framebuffer geometry.
- Failure: Critical halt.

### Stage 1: Memory Initialization
- Parse UEFI memory map → `PhysicalFrameAllocator`.
- Verify allocator basic operation (allocate/free round-trip, accounting).
- Reserve SMP trampoline page (if SMP features enabled).
- Failure: Critical halt.

### Stage 2: CPU NX Capability
- Enable `EFER.NXE`.
- Failure: Critical halt.

### Stage 3: GDT / IDT / TSS / SYSCALL
- Install BSP GDT/IDT/TSS via `interrupts::initialize()`.
- Install SYSCALL/SYSRET with dedicated kernel stack.
- Verify TR=0x18, IST1/2/3, DPL3 exit gate, local APIC IDT gates, Ring 3 GDT descriptors.
- Failure: Critical halt.

### Stage 4: 4-Level Paging + Kernel W^X
- Build identity page tables via `paging::build_identity_map()`.
- Apply W^X to kernel sections:
  - `.text` → RX
  - `.rodata` → R-NX
  - `.data` + `.bss` → RW-NX
- Activate new CR3, verify CR3, enable `CR0.WP`, verify permissions.
- Failure: Critical halt.

### Stage 5: Supervisor Protection (SMEP/SMAP)
- Enable CR4.SMEP + CR4.SMAP via `uaccess::enable()`.
- Failure: Critical halt.

### Stage 6: Kernel Heap
- Initialize 1 MiB dynamic heap via `heap::initialize()`.
- Failure: Critical halt.

### Stage 7: ACPI + APIC
- Discover RSDP → parse MADT → discover Local APIC + IOAPIC.
- Initialize Local APIC, route IOAPIC IRQ1 → vector 0x21.
- Calibrate Local APIC timer from PIT channel 2 at 100 Hz.
- Failure: Degraded (continue without timer/SMP).

### Stage 8: SMP Bring-up
- If APIC timer ready and Local APIC active, bring up APs via `smp::bring_up_application_processors()`.
- APs install private GDT/IDT/TSS, initialize per-CPU schedulers, park at rendezvous.
- Failure: Optional (continue on BSP only).

### Stage 9: Scheduler
- Initialize per-CPU schedulers on BSP (and APs if SMP).
- Enable preemption if APIC timer ready.
- Failure: Critical if APIC timer ready, else Optional.

### Stage 10: Serial UART
- Initialize 16550 UART for userland I/O.
- Failure: Optional.

### Stage 11: Root Filesystem
- Probe virtio-blk PCI device.
- Read sector 0 → detect SYSFS2 (magic "SYSFS2") or FAT32 (BPB signature + "FAT32   ").
- SYSFS2: `load_sysfs2()` with journal recovery → `Vfs::mount_sysfs2()`.
- FAT32: `Fat32Root::mount()` → `Vfs::mount_fat32()` (read-only).
- Failure: Optional (shell uses embedded fallback).

### Stage 12: Initial Userspace
- Verify/ensure system directories: `/bin`, `/system`, `/system/config`, `/system/logs`, `/tmp`, `/home`, `/dev`.
- Discover shell ELF from VFS (priority: `/bin/shell`, `/system/shell`, `/shell`).
- Fallback to embedded `SHELL_ELF` if VFS unavailable or shell not found.
- Create `AddressSpace`, load ELF via `load_elf_from_path()`, map stack + buffer pages.
- Create process via `process::create_process_with_task()` (PID=1, PPID=0).
- Prepare + publish task → enters Ring 3 at shell entry point.
- Wait for shell exit, reclaim resources via deferred reaper.

## Boot Context

```rust
struct BootContext {
    boot_info: &'static BootInfo,
    frame_allocator: Option<PhysicalFrameAllocator>,
    page_table_root: u64,
    kernel_root: u64,
    initial_free_pages: u64,
    bsp_cpu_index: u8,
    apic_timer_ready: bool,
    discovered_madt: Option<MadtInfo>,
    framebuffer_available: bool,
    keyboard_available: bool,
    rootfs_mounted: bool,
    vfs_ready: bool,
    stage: BootStage,
}
```

The `Option<PhysicalFrameAllocator>` enables ownership transfer to the global
frame allocator for syscall access after filesystem initialization.

## Degradation Examples

### Missing Framebuffer (Headless Boot)
```
SYSTEMES_WARNING: framebuffer console unavailable
SYSTEMES: no virtio-blk disk; embedded shell
SYSTEMES: userland shell ready
```

### PS/2 Keyboard Unavailable
```
SYSTEMES_DEGRADED: PS/2 keyboard unavailable
SYSTEMES: userland shell ready
```

### No Root Filesystem
```
SYSTEMES: no virtio-blk disk found; booting without a root filesystem
SYSTEMES_WARNING: no root filesystem mounted; using embedded shell
SYSTEMES: userland shell ready
```

### SMP Bring-up Failed
```
SYSTEMES: AP startup failed; continuing with BSP scheduler, error=ap-did-not-start
SYSTEMES: BSP scheduler initialized
```

## Test Configuration Handling

Test-specific features (`qemu-*`) bypass the common pipeline and execute inline
sequences in `main.rs`. The common pipeline is used only when no test feature
is active:

```rust
#[cfg(not(any(feature = "qemu-...")))]
{
    systemes_kernel::boot::run_boot_pipeline(info, &kernel_regions);
}
```

This preserves all existing test behaviors while providing a clean production path.

## Dependencies Graph

```
UEFI Handoff
    ↓
Memory Init (frame allocator)
    ↓
CPU NX
    ↓
GDT/IDT/TSS/SYSCALL
    ↓
Paging + W^X
    ↓
SMEP/SMAP
    ↓
Kernel Heap
    ↓
    ├─→ Framebuffer Console (Optional)
    ├─→ Keyboard (Degraded)
    ├─→ ACPI/APIC (Degraded)
    │     ↓
    │   SMP (Optional)
    │     ↓
    │   Scheduler (Critical if APIC timer)
    │     ↓
    │   Serial UART (Optional)
    │     ↓
    │   Root Filesystem (Optional)
    │     ↓
    │   Global Frame Allocator (for syscalls)
    │     ↓
    │   Initial Userspace → Interactive Shell
    │
    └─→ (all stages tracked in BootContext.stage)
```

## Verification Markers

The boot sequence emits deterministic log markers for automated validation:

- `SYSTEMES: kernel entry reached`
- `SYSTEMES: UEFI memory map accepted`
- `SYSTEMES: physical frame allocator initialized`
- `SYSTEMES: CPU NX capability detected and EFER.NXE enabled`
- `SYSTEMES: GDT initialized`
- `SYSTEMES: TSS TR=0x18 verified; RSP0/IST1/IST2/IST3 and IDT routing verified`
- `SYSTEMES: kernel code RX, rodata R-NX, data and BSS RW-NX`
- `SYSTEMES: CR0.WP supervisor write protection enabled`
- `SYSTEMES: W^X 4 KiB page permissions verified`
- `SYSTEMES: supervisor access protection smep=1 smap=1`
- `SYSTEMES: 1 MiB dynamic kernel heap initialized`
- `SYSTEMES: GOP framebuffer console initialized` / `SYSTEMES_WARNING: framebuffer console unavailable`
- `SYSTEMES: PS/2 keyboard init failed: ...` / `SYSTEMES: GOP framebuffer console initialized`
- `SYSTEMES: ACPI RSDP discovered` / `SYSTEMES: ACPI RSDP unavailable`
- `SYSTEMES: Local APIC timer calibrated from PIT channel 2 at 100 Hz`
- `SYSTEMES: AP trampoline published under 1 MiB` / `SYSTEMES: SMP unavailable; continuing in BSP mode`
- `SYSTEMES: BSP scheduler initialized`
- `SYSTEMES: serial UART initialized`
- `SYSTEMES: SYSFS2 root mounted from virtio-blk, sectors=...` / `SYSTEMES: no virtio-blk disk found...`
- `SYSTEMES_KERNEL_OK`
- `SYSTEMES: userland shell ready`
- `SYSTEMES: interactive shell exited` (on shell exit)

Critical failures emit `SYSTEMES_KERNEL_FAIL: <reason>` and halt.
Degraded/Optional failures emit `SYSTEMES_DEGRADED: <reason>` or `SYSTEMES_WARNING: <reason>` and continue.

## Build Artifacts

- `build/uefi/esp.img` — FAT32 ESP (40 MB) with `EFI/BOOT/BOOTX64.EFI` + `KERNEL.BIN`
- `build/uefi/systemes-os-1.0.iso` — El Torito UEFI ISO (63 MB)
- `build/uefi/sysfs2.img` — SYSFS2 disk (58 KB) with 5 userland ELF64 programs
- `build/userland/{hello,sysinfo,fs_test,proc_test,fork_test}.elf` — Ring 3 programs

## Addendum — état vérifié au 1er janvier 2027

Le boot courant initialise la console framebuffer GOP, le contrôleur PS/2 et l'IRQ1 ; le rootfs prend en charge SYSFS2 et un backend FAT32 en lecture seule (feature `fat32`). Le shell userland est lancé et pilotable par UART. Les mutations persistantes décrites concernent SYSFS2, pas FAT32. Le run CI [53127309901](https://github.com/eemntirey/SYSTEMES/actions/runs/53127309901) valide le boot de production et plusieurs scénarios SMP, mais son job de persistance SYSFS2 Ring 3 échoue par timeout après l'entrée dans le processus syscall. Les tâches Ring 3 restent CPU-affines dans les scénarios validés.