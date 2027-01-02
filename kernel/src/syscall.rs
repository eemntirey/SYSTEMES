//! Minimal x86_64 syscall ABI; entry stacks and Ring 3 return state are CPU-local.

use core::arch::asm;
use alloc::vec::Vec;

use crate::{
    address_space::{
        AddressSpace, AddressSpaceError, MmapEntry, UserPagePermissions, USER_BASE, USER_LIMIT,
        cr3_root, is_user_address, read_cr3, user_range_is_mapped, write_cr3,
    },
    console::debug_write,
    elf_loader::ElfImage,
    file_descriptors::{FileTableError, ProcessFileTable},
    memory::{PAGE_SIZE, PhysicalFrameAllocator, with_frame_allocator},
    process::{
        exec_replace_process, exec_target_handle, fork_current, ForkResume,
        join_thread, pin_current_ring3_process, prepare_process_thread, publish_process_thread,
        reserve_process_thread, waitpid, with_current_address_space, ProcessError,
        FORK_TRAMPOLINE_VA,
    },
    rootfs,
    scheduler::{cancel_ring3_reservation, current_cpu_index, current_ring3_task_handle, MAX_CPUS, SchedulerError},
    uaccess::is_user_range,
    vfs::VfsError,
};
use core::sync::atomic::{AtomicBool, Ordering};

pub const SYS_GET_API_VERSION: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_READ: u64 = 2;
pub const SYS_EXIT: u64 = 3;
pub const SYS_YIELD: u64 = 4;
pub const SYS_UPTIME: u64 = 5;
pub const SYS_OPEN: u64 = 6;
pub const SYS_CLOSE: u64 = 7;
pub const SYS_READDIR: u64 = 8;
pub const SYS_CREATE: u64 = 9;
pub const SYS_MKDIR: u64 = 10;
pub const SYS_UNLINK: u64 = 11;
pub const SYS_RMDIR: u64 = 12;
pub const SYS_TRUNCATE: u64 = 13;
pub const SYS_EXEC: u64 = 14;
pub const SYS_MMAP: u64 = 15;
pub const SYS_MUNMAP: u64 = 16;
pub const SYS_BRK: u64 = 17;
pub const SYS_FORK: u64 = 18;
pub const SYS_WAITPID: u64 = 19;
pub const SYS_CLONE: u64 = 20;
pub const SYS_JOIN: u64 = 21;
pub const API_VERSION: u64 = 1;
pub const ERROR_NO_SYS: u64 = (-38i64) as u64;
pub const ERROR_BAD_FD: u64 = (-9i64) as u64;
pub const ERROR_BAD_ADDRESS: u64 = (-14i64) as u64;
pub const ERROR_IO: u64 = (-5i64) as u64;
pub const ERROR_NO_ENTRY: u64 = (-2i64) as u64;
pub const ERROR_NO_DEVICE: u64 = (-19i64) as u64;
pub const ERROR_INVALID_ARGUMENT: u64 = (-22i64) as u64;
pub const ERROR_TOO_MANY_FILES: u64 = (-24i64) as u64;
pub const ERROR_NAME_TOO_LONG: u64 = (-36i64) as u64;
pub const ERROR_NOT_DIRECTORY: u64 = (-20i64) as u64;
pub const ERROR_IS_DIRECTORY: u64 = (-21i64) as u64;
pub const ERROR_BUFFER_TOO_SMALL: u64 = (-75i64) as u64;
pub const ERROR_ALREADY_EXISTS: u64 = (-17i64) as u64;
pub const ERROR_DIRECTORY_NOT_EMPTY: u64 = (-39i64) as u64;
pub const ERROR_BUSY: u64 = (-16i64) as u64;
pub const ERROR_NO_MEMORY: u64 = (-12i64) as u64;
pub const ERROR_CHILD: u64 = (-10i64) as u64;
pub const ERROR_RESOURCE: u64 = (-11i64) as u64;
pub const ERROR_DEADLOCK: u64 = (-35i64) as u64;
const MAX_OPEN_PATH: usize = 255;
const FILE_READ_CHUNK: usize = 512;
pub(crate) const SYS_EXIT_DISPATCHED: u64 = u64::MAX;
const USER_FLAGS_MASK: u64 = 0xAD5;

/// Memory-protection flags for `SYS_MMAP`.
const PROT_NONE: u64 = 0x0;
const PROT_READ: u64 = 0x1;
const PROT_WRITE: u64 = 0x2;
const PROT_EXEC: u64 = 0x4;

/// Mapping flags for `SYS_MMAP`. Only anonymous mappings are supported.
const MAP_ANONYMOUS: u64 = 0x20;

#[cfg(not(test))]
static USER_SHELL_UPTIME_SEEN: AtomicBool = AtomicBool::new(false);
#[cfg(not(test))]
static USER_SHELL_READDIR_SEEN: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "qemu-user-shell-test")]
static USER_SHELL_WRITE_SEEN: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "qemu-user-shell-test")]
static USER_SHELL_READ_SEEN: AtomicBool = AtomicBool::new(false);

/// Validate the deliberately small path subset supported by the current SYSFS root.
fn validate_open_path(bytes: &[u8]) -> Result<&str, u64> {
    if bytes.is_empty() {
        return Err(ERROR_INVALID_ARGUMENT);
    }
    if bytes.len() > MAX_OPEN_PATH {
        return Err(ERROR_NAME_TOO_LONG);
    }
    if bytes[0] != b'/' || bytes.contains(&0) {
        return Err(ERROR_INVALID_ARGUMENT);
    }
    let path = core::str::from_utf8(bytes).map_err(|_| ERROR_INVALID_ARGUMENT)?;
    if path == "/" {
        return Ok(path);
    }
    let components = &path[1..];
    if components.is_empty()
        || components.split('/').any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(ERROR_INVALID_ARGUMENT);
    }
    Ok(path)
}

fn validate_create_path(bytes: &[u8]) -> Result<&str, u64> {
    let path = validate_open_path(bytes)?;
    if path == "/" {
        return Err(ERROR_INVALID_ARGUMENT);
    }
    let name = path.rsplit('/').next().ok_or(ERROR_INVALID_ARGUMENT)?;
    if name.len() > 46 {
        return Err(ERROR_NAME_TOO_LONG);
    }
    Ok(path)
}

fn map_vfs_error(error: VfsError) -> u64 {
    match error {
        VfsError::NotMounted => ERROR_NO_DEVICE,
        VfsError::NotFound => ERROR_NO_ENTRY,
        VfsError::NotAFile | VfsError::NotADirectory => ERROR_NOT_DIRECTORY,
        VfsError::IsDirectory => ERROR_IS_DIRECTORY,
        VfsError::BufferTooSmall => ERROR_BUFFER_TOO_SMALL,
        VfsError::InvalidPath => ERROR_INVALID_ARGUMENT,
        VfsError::NameTooLong => ERROR_NAME_TOO_LONG,
        VfsError::OutOfHandles => ERROR_TOO_MANY_FILES,
        VfsError::BadHandle => ERROR_BAD_FD,
        VfsError::AlreadyExists => ERROR_ALREADY_EXISTS,
        VfsError::DirectoryNotEmpty => ERROR_DIRECTORY_NOT_EMPTY,
        VfsError::RootInode => ERROR_INVALID_ARGUMENT,
        VfsError::Busy => ERROR_BUSY,
        VfsError::IoError => ERROR_IO,
    }
}

fn map_file_table_error(error: FileTableError) -> u64 {
    match error {
        FileTableError::BadDescriptor => ERROR_BAD_FD,
        FileTableError::TooManyOpenFiles => ERROR_TOO_MANY_FILES,
    }
}

/// Pin the scheduler-owned Ring 3 process before touching its descriptor table.
fn with_current_process_file_table<R>(
    f: impl FnOnce(&mut ProcessFileTable) -> R,
) -> Result<R, u64> {
    let (_, pin) = crate::process::pin_current_ring3_process().ok_or(ERROR_BAD_FD)?;
    Ok(pin.with_file_table(f))
}

/// Copy a bounded user path before parsing it; no user pointer escapes this function.
fn open_user_file(user_path: u64, path_len: u64) -> u64 {
    if path_len == 0 {
        return ERROR_INVALID_ARGUMENT;
    }
    if path_len > MAX_OPEN_PATH as u64 {
        return ERROR_NAME_TOO_LONG;
    }
    if !is_user_range(user_path, path_len) {
        return ERROR_BAD_ADDRESS;
    }
    // SAFETY: The user range is canonical and bounded; this only inspects current page-table mappings.
    if !unsafe { user_range_is_mapped(user_path, path_len, false) } {
        return ERROR_BAD_ADDRESS;
    }

    let mut path_bytes = [0u8; MAX_OPEN_PATH];
    {
        let _guard = crate::uaccess::UserAccessGuard::new();
        for (index, byte) in path_bytes[..path_len as usize].iter_mut().enumerate() {
            // SAFETY: The full user range was validated and mapped above; SMAP is scoped.
            *byte = unsafe { core::ptr::read_volatile((user_path + index as u64) as *const u8) };
        }
    }
    let path = match validate_open_path(&path_bytes[..path_len as usize]) {
        Ok(path) => path,
        Err(error) => return error,
    };

    let handle = match crate::rootfs::with_root(|vfs| vfs.open(path)) {
        Some(Ok(handle)) => handle,
        Some(Err(error)) => return map_vfs_error(error),
        None => return ERROR_NO_DEVICE,
    };
    match with_current_process_file_table(|table| table.insert(handle)) {
        Ok(Ok(descriptor)) => descriptor as u64,
        Ok(Err(error)) => {
            let _ = crate::rootfs::with_root(|vfs| vfs.close(handle));
            map_file_table_error(error)
        }
        Err(error) => {
            let _ = crate::rootfs::with_root(|vfs| vfs.close(handle));
            error
        }
    }
}

/// Create a persistent SYSFS2 file after copying and validating the user path.
fn create_user_file(user_path: u64, path_len: u64) -> u64 {
    if path_len == 0 {
        return ERROR_INVALID_ARGUMENT;
    }
    if path_len > MAX_OPEN_PATH as u64 {
        return ERROR_NAME_TOO_LONG;
    }
    if !is_user_range(user_path, path_len) {
        return ERROR_BAD_ADDRESS;
    }
    // SAFETY: The complete bounded source range is validated before page-table inspection.
    if !unsafe { user_range_is_mapped(user_path, path_len, false) } {
        return ERROR_BAD_ADDRESS;
    }

    let mut path_bytes = [0u8; MAX_OPEN_PATH];
    {
        let _guard = crate::uaccess::UserAccessGuard::new();
        for (index, byte) in path_bytes[..path_len as usize].iter_mut().enumerate() {
            // SAFETY: The source range is mapped and SMAP is scoped to this copy.
            *byte = unsafe { core::ptr::read_volatile((user_path + index as u64) as *const u8) };
        }
    }
    let path = match validate_create_path(&path_bytes[..path_len as usize]) {
        Ok(path) => path,
        Err(error) => return error,
    };

    // Keep the process alive across the persistent VFS and block-device operation.
    let Some((_pid, _process_pin)) = crate::process::pin_current_ring3_process() else {
        return ERROR_BAD_FD;
    };
    match crate::rootfs::create_sysfs2_file(path) {
        Ok(()) => 0,
        Err(error) => map_vfs_error(error),
    }
}

/// Copy, validate and pin the caller while performing a path-based SYSFS2 mutation.
fn with_user_mutation_path(
    user_path: u64,
    path_len: u64,
    operation: impl FnOnce(&str) -> Result<(), VfsError>,
) -> u64 {
    if path_len == 0 { return ERROR_INVALID_ARGUMENT; }
    if path_len > MAX_OPEN_PATH as u64 { return ERROR_NAME_TOO_LONG; }
    if !is_user_range(user_path, path_len) { return ERROR_BAD_ADDRESS; }
    // SAFETY: The complete bounded source range is validated before page-table inspection.
    if !unsafe { user_range_is_mapped(user_path, path_len, false) } { return ERROR_BAD_ADDRESS; }

    let mut path_bytes = [0u8; MAX_OPEN_PATH];
    {
        let _guard = crate::uaccess::UserAccessGuard::new();
        for (index, byte) in path_bytes[..path_len as usize].iter_mut().enumerate() {
            // SAFETY: The source range is mapped and SMAP is scoped to this copy.
            *byte = unsafe { core::ptr::read_volatile((user_path + index as u64) as *const u8) };
        }
    }
    let path = match validate_open_path(&path_bytes[..path_len as usize]) {
        Ok(path) if path != "/" => path,
        Ok(_) => return ERROR_INVALID_ARGUMENT,
        Err(error) => return error,
    };
    let Some((_pid, _process_pin)) = crate::process::pin_current_ring3_process() else {
        return ERROR_BAD_FD;
    };
    match operation(path) {
        Ok(()) => 0,
        Err(error) => map_vfs_error(error),
    }
}

fn create_user_dir(user_path: u64, path_len: u64) -> u64 {
    with_user_mutation_path(user_path, path_len, crate::rootfs::create_sysfs2_dir)
}

fn unlink_user_file(user_path: u64, path_len: u64) -> u64 {
    with_user_mutation_path(user_path, path_len, crate::rootfs::remove_sysfs2_file)
}

fn remove_user_directory(user_path: u64, path_len: u64) -> u64 {
    with_user_mutation_path(user_path, path_len, crate::rootfs::remove_sysfs2_empty_dir)
}

fn truncate_user_file(user_path: u64, path_len: u64, size: u64) -> u64 {
    let size = match u32::try_from(size) {
        Ok(size) => size,
        Err(_) => return ERROR_INVALID_ARGUMENT,
    };
    with_user_mutation_path(user_path, path_len, |path| {
        crate::rootfs::truncate_sysfs2_file(path, size)
    })
}

/// Upper bound on the ELF image size accepted by SYS_EXEC; matches the shell
/// launcher limit so a hostile volume cannot force an unbounded kernel read.
const MAX_EXEC_IMAGE_BYTES: usize = 1024 * 1024;
/// User stack page used by the exec syscall, mirroring the shell launcher.
const EXEC_USER_STACK_PAGE: u64 = USER_BASE + 0x10_0000;

/// Replace the current process image with an ELF64 executable loaded from the
/// VFS. The PID, descriptor table and scheduler task are preserved; only the
/// user address space, entry point and user stack change. On success control
/// never returns to the caller's old image: the SYSRET path resumes at the ELF
/// entry point on the new stack. On failure the current image keeps running
/// and a negative errno is returned in RAX.
///
/// The work is staged in three phases so no failure can leave the process
/// between two inconsistent states:
/// 1. build and fully validate the new image while the old one is untouched;
/// 2. swap the process record (all validation precedes the swap);
/// 3. commit: switch CR3 and reclaim the superseded space. After the CR3
///    switch the replacement cannot fail — resuming the old image inside a
///    dead space would fault — so reclaim errors are tolerated as bounded
///    leaks instead of being reported.
fn exec_user_program(frame: &mut SyscallFrame, user_path: u64, path_len: u64) -> u64 {
    if path_len == 0 {
        return ERROR_INVALID_ARGUMENT;
    }
    if path_len > MAX_OPEN_PATH as u64 {
        return ERROR_NAME_TOO_LONG;
    }
    if !is_user_range(user_path, path_len) {
        return ERROR_BAD_ADDRESS;
    }
    // SAFETY: The complete bounded source range is canonical before page-table inspection.
    if !unsafe { user_range_is_mapped(user_path, path_len, false) } {
        return ERROR_BAD_ADDRESS;
    }
    let mut path_bytes = [0u8; MAX_OPEN_PATH];
    {
        let _guard = crate::uaccess::UserAccessGuard::new();
        for (index, byte) in path_bytes[..path_len as usize].iter_mut().enumerate() {
            // SAFETY: The full user range was validated and mapped above; SMAP is scoped.
            *byte = unsafe { core::ptr::read_volatile((user_path + index as u64) as *const u8) };
        }
    }
    let path = match validate_open_path(&path_bytes[..path_len as usize]) {
        Ok(path) if path != "/" => path,
        Ok(_) => return ERROR_INVALID_ARGUMENT,
        Err(error) => return error,
    };
    let (pid, _pin) = match pin_current_ring3_process() {
        Some(pair) => pair,
        None => return ERROR_BAD_FD,
    };

    // Phase 1: build the complete new image. No process state changes until
    // every validation and allocation succeeded.
    let built = with_frame_allocator(|alloc| -> Result<(AddressSpace, u64, u64), u64> {
        let data = rootfs::read_file(path).ok_or(ERROR_NO_ENTRY)?;
        if data.is_empty() || data.len() > MAX_EXEC_IMAGE_BYTES {
            return Err(ERROR_INVALID_ARGUMENT);
        }
        let image = ElfImage::parse(&data).map_err(|_| ERROR_INVALID_ARGUMENT)?;
        // SAFETY: The current CR3 is this process's space; its PML4 slot 0 is
        // the shared kernel identity map, which the new space inherits.
        let kernel_base = unsafe { cr3_root(read_cr3()) };
        let mut new_space =
            unsafe { AddressSpace::create(alloc, kernel_base) }.map_err(|_| ERROR_NO_MEMORY)?;
        let entry = match unsafe { image.load_into(&data, alloc, &mut new_space) } {
            Ok(entry) => entry,
            Err(_) => {
                // SAFETY: CR3 still references the old space; the partial new
                // space owns only the frames recorded inside it.
                let _ = unsafe { new_space.destroy(alloc) };
                return Err(ERROR_INVALID_ARGUMENT);
            }
        };
        let stack_top =
            match unsafe { new_space.allocate_user_stack_page(alloc, EXEC_USER_STACK_PAGE) } {
                Ok(top) => top - 16,
                Err(_) => {
                    // SAFETY: CR3 still references the old space; the partial
                    // new space owns only the frames recorded inside it.
                    let _ = unsafe { new_space.destroy(alloc) };
                    return Err(ERROR_NO_MEMORY);
                }
            };
        Ok((new_space, entry, stack_top))
    });
    let (new_space, entry, stack_top) = match built {
        Ok(built) => built,
        Err(error) => return error,
    };

    // Phase 2: reject the replacement before touching any record. On failure
    // the old image keeps running and the new space is reclaimed.
    let new_root = new_space.root();
    if exec_target_handle(pid).is_err() {
        // SAFETY: CR3 still references the old space; new_space is owned here.
        with_frame_allocator(|alloc| {
            let _ = unsafe { new_space.destroy(alloc) };
        });
        return ERROR_INVALID_ARGUMENT;
    }
    let old_space = match exec_replace_process(pid, new_space, entry, stack_top) {
        Ok(old_space) => old_space,
        // Unreachable after exec_target_handle succeeded for this pinned,
        // running process; the moved new space would be a bounded leak.
        Err(_) => return ERROR_INVALID_ARGUMENT,
    };

    // Phase 3: commit. The CR3 switch makes the new space active on this CPU;
    // Ring 3 tasks are CPU-affine, so no other CPU references the old space.
    with_frame_allocator(|alloc| {
        // SAFETY: The new PML4 shares slot 0 with the kernel identity map, so
        // kernel code, stacks and this CPU's GS syscall context remain
        // reachable after the switch.
        unsafe { write_cr3(new_root) };
        // SAFETY: CR3 no longer references old_space and this CPU-affine task
        // cannot run elsewhere; its frames may be reclaimed.
        let _ = unsafe { old_space.destroy(alloc) };
    });
    // Resume user mode at the new entry point on the new user stack.
    frame.rcx = entry;
    crate::interrupts::set_user_rsp(stack_top);
    0
}

/// Find a page-aligned hole of `length` bytes at or above `hint` within the
/// user window, given the current mapping intervals.
fn find_user_range(mappings: &[MmapEntry], mut hint: u64, length: u64) -> Option<u64> {
    if length == 0 {
        return None;
    }
    hint = hint.max(USER_BASE);
    let mut intervals: Vec<(u64, u64)> = mappings
        .iter()
        .map(|mapping| (mapping.start, mapping.end))
        .collect();
    // The fork trampoline is a kernel-reserved user page. Include it in the
    // allocator's occupied intervals so anonymous mmap never hands it to an
    // application (which would make fork silently replace one inherited page).
    intervals.push((FORK_TRAMPOLINE_VA, FORK_TRAMPOLINE_VA + PAGE_SIZE));
    intervals.sort_by_key(|(start, _)| *start);
    let mut cursor = hint;
    for (start, end) in intervals {
        if end <= cursor {
            continue;
        }
        if start > cursor {
            let gap = start - cursor;
            if gap >= length {
                return Some(cursor);
            }
        }
        cursor = cursor.max(end);
        if cursor >= USER_LIMIT {
            break;
        }
    }
    if cursor < USER_LIMIT {
        USER_LIMIT.checked_sub(cursor).and_then(|remaining| {
            if remaining >= length {
                Some(cursor)
            } else {
                None
            }
        })
    } else {
        None
    }
}

/// `SYS_MMAP`: create an anonymous, page-aligned user mapping.
///
/// Arguments: RDI addr (`0` = kernel chooses), RSI length, RDX prot,
/// R10 flags (`MAP_ANONYMOUS` required), R8 fd (ignored), R9 offset (ignored).
/// Returns the mapped virtual address, or a negative errno.
fn mmap_user(
    addr: u64,
    length: u64,
    prot: u64,
    flags: u64,
    _fd: u64,
    _offset: u64,
) -> u64 {
    if length == 0 {
        return ERROR_INVALID_ARGUMENT;
    }
    let length = match length.checked_add(PAGE_SIZE - 1) {
        Some(rounded) => rounded & !(PAGE_SIZE - 1),
        None => return ERROR_INVALID_ARGUMENT,
    };
    let readable = prot & PROT_READ != 0;
    let writable = prot & PROT_WRITE != 0;
    let executable = prot & PROT_EXEC != 0;
    if !readable {
        return ERROR_INVALID_ARGUMENT;
    }
    if writable && executable {
        return ERROR_INVALID_ARGUMENT; // W^X: writable-executable pages are rejected
    }
    if flags & MAP_ANONYMOUS == 0 {
        return ERROR_NO_SYS; // file-backed mappings are not yet supported
    }
    let permissions = if executable {
        UserPagePermissions::ReadOnlyExecute
    } else if writable {
        UserPagePermissions::ReadWriteNoExecute
    } else {
        UserPagePermissions::ReadOnlyNoExecute
    };

    let result = with_frame_allocator(|alloc| -> Result<u64, u64> {
        let (pid, _pin) = pin_current_ring3_process().ok_or(ERROR_BAD_FD)?;
        match with_current_address_space(pid, alloc, |space, allocator| {
            let chosen = if addr != 0 {
                if addr % PAGE_SIZE != 0 || !is_user_address(addr) {
                    return Err(ERROR_INVALID_ARGUMENT);
                }
                let end = addr.checked_add(length).ok_or(ERROR_INVALID_ARGUMENT)?;
                if end > USER_LIMIT {
                    return Err(ERROR_INVALID_ARGUMENT);
                }
                // Explicit-address mmap must obey the same trampoline reservation
                // as the kernel's automatic range allocator.
                if addr < FORK_TRAMPOLINE_VA + PAGE_SIZE && end > FORK_TRAMPOLINE_VA {
                    return Err(ERROR_INVALID_ARGUMENT);
                }
                if !space.range_is_free(addr, length) {
                    return Err(ERROR_INVALID_ARGUMENT);
                }
                Ok(addr)
            } else {
                let mappings = space.mappings().to_vec();
                find_user_range(&mappings, USER_BASE, length).ok_or(ERROR_INVALID_ARGUMENT)
            }?;
            match unsafe { space.map_range(allocator, chosen, length, permissions) } {
                Ok(_) => Ok(chosen),
                Err(_) => Err(ERROR_NO_MEMORY),
            }
        }) {
            Ok(inner) => inner,
            Err(error) => return Err(match error {
                ProcessError::NotFound => ERROR_BAD_FD,
                _ => ERROR_INVALID_ARGUMENT,
            }),
        }
    });
    match result {
        Ok(v) => v,
        Err(e) => e,
    }
}

/// `SYS_MUNMAP`: unmap the pages overlapping `[addr, addr + length)`.
///
/// Arguments: RDI addr, RSI length. Returns `0` on success, or a negative
/// errno. Partial ranges split the surrounding mappings so untouched head and
/// tail pages are preserved. Double-unmap of an already-free range is a
/// no-op success (no double-free of frames).
fn munmap_user(addr: u64, length: u64) -> u64 {
    if length == 0 || addr % PAGE_SIZE != 0 || length % PAGE_SIZE != 0 {
        return ERROR_INVALID_ARGUMENT;
    }
    let end = match addr.checked_add(length) {
        Some(end) => end,
        None => return ERROR_INVALID_ARGUMENT,
    };
    if !is_user_address(addr) || end > USER_LIMIT {
        return ERROR_BAD_ADDRESS;
    }
    let result = with_frame_allocator(|alloc| -> Result<(), u64> {
        let (pid, _pin) = pin_current_ring3_process().ok_or(ERROR_BAD_FD)?;
        match with_current_address_space(pid, alloc, |space, allocator| {
            match unsafe { space.unmap_range(allocator, addr, length) } {
                Ok(_count) => Ok(()),
                Err(_) => Err(ERROR_INVALID_ARGUMENT),
            }
        }) {
            Ok(inner) => inner,
            Err(error) => return Err(match error {
                ProcessError::NotFound => ERROR_BAD_FD,
                _ => ERROR_INVALID_ARGUMENT,
            }),
        }
    });
    match result {
        Ok(()) => 0,
        Err(e) => e,
    }
}

/// `SYS_BRK`: establish or resize the process heap.
///
/// Argument: RDI addr (desired program break; `0` queries the current break).
/// Returns the new break on success, or a negative errno. The break always
/// stays inside the user window and never overlaps other mappings.
fn brk_user(addr: u64) -> u64 {
    let result = with_frame_allocator(|alloc| -> Result<u64, u64> {
        let (pid, _pin) = pin_current_ring3_process().ok_or(ERROR_BAD_FD)?;
        match with_current_address_space(pid, alloc, |space, allocator| {
            unsafe {
                space.brk(allocator, addr).map_err(|e| match e {
                    AddressSpaceError::InvalidUserAddress => ERROR_INVALID_ARGUMENT,
                    AddressSpaceError::OutOfMemory => ERROR_NO_MEMORY,
                    _ => ERROR_NO_MEMORY,
                })
            }
        }) {
            Ok(inner) => inner,
            Err(error) => return Err(match error {
                ProcessError::NotFound => ERROR_BAD_FD,
                _ => ERROR_INVALID_ARGUMENT,
            }),
        }
    });
    match result {
        Ok(v) => v,
        Err(e) => e,
    }
}

/// `SYS_FORK`: create a child process as a deep copy of the caller.
///
/// No arguments. Returns the child's PID to the parent and `0` to the child
/// (the child resumes at the instruction after this syscall via a kernel
/// trampoline with `RAX == 0`). Returns a negative errno on failure; the
/// parent keeps running and no partial child is left behind.
fn fork_user(frame: &mut SyscallFrame) -> u64 {
    let result = with_frame_allocator(|alloc| -> Result<u64, u64> {
        let (pid, _pin) = pin_current_ring3_process().ok_or(ERROR_BAD_FD)?;
        let kernel_root = unsafe { cr3_root(read_cr3()) };
        let resume = crate::process::ForkResume {
            rip: frame.rcx,
            rsp: frame.user_rsp,
            rbx: frame.rbx,
            rbp: frame.rbp,
            r12: frame.r12,
            r13: frame.r13,
            r14: frame.r14,
            r15: frame.r15,
        };
        match unsafe { fork_current(alloc, kernel_root, pid, &resume) } {
            Ok(child_pid) => Ok(child_pid as u64),
            Err(error) => {
                #[cfg(not(test))]
                unsafe {
                    if let ProcessError::AddressSpace(address_error) = &error {
                        let diagnostic = alloc::format!(
                            "SYSTEMES_FORK_FAIL: address-space={:?}\\r\\n",
                            address_error
                        );
                        debug_write(diagnostic.as_bytes());
                    }
                    let message: &[u8] = match error {
                        ProcessError::TableFull => b"SYSTEMES_FORK_FAIL: process-table-full\\r\\n",
                        ProcessError::PidExhausted => b"SYSTEMES_FORK_FAIL: pid-exhausted\\r\\n",
                        ProcessError::ThreadIdExhausted => b"SYSTEMES_FORK_FAIL: thread-id-exhausted\\r\\n",
                        ProcessError::NotFound => b"SYSTEMES_FORK_FAIL: parent-not-found\\r\\n",
                        ProcessError::InvalidState => b"SYSTEMES_FORK_FAIL: invalid-state\\r\\n",
                        ProcessError::TaskAlreadyReserved => b"SYSTEMES_FORK_FAIL: task-already-reserved\\r\\n",
                        ProcessError::TaskNotReserved => b"SYSTEMES_FORK_FAIL: task-not-reserved\\r\\n",
                        ProcessError::WrongCpu => b"SYSTEMES_FORK_FAIL: wrong-cpu\\r\\n",
                        ProcessError::AlreadyExited => b"SYSTEMES_FORK_FAIL: already-exited\\r\\n",
                        ProcessError::Deadlock => b"SYSTEMES_FORK_FAIL: deadlock\\r\\n",
                        ProcessError::ActiveAddressSpace => b"SYSTEMES_FORK_FAIL: active-address-space\\r\\n",
                        ProcessError::Scheduler(SchedulerError::NoFreeTaskSlot) => b"SYSTEMES_FORK_FAIL: scheduler-no-free-task-slot\\r\\n",
                        ProcessError::Scheduler(_) => b"SYSTEMES_FORK_FAIL: scheduler-other\\r\\n",
                        ProcessError::AddressSpace(AddressSpaceError::OutOfFrames) => b"SYSTEMES_FORK_FAIL: address-space-out-of-frames\\r\\n",
                        ProcessError::AddressSpace(AddressSpaceError::OutOfMemory) => b"SYSTEMES_FORK_FAIL: address-space-out-of-memory\\r\\n",
                        ProcessError::AddressSpace(_) => b"SYSTEMES_FORK_FAIL: address-space-other\\r\\n",
                    };
                    debug_write(message);
                }
                Err(match error {
                    ProcessError::TableFull | ProcessError::PidExhausted => ERROR_RESOURCE,
                    ProcessError::AddressSpace(
                        AddressSpaceError::OutOfFrames | AddressSpaceError::OutOfMemory,
                    ) => ERROR_NO_MEMORY,
                    ProcessError::Scheduler(SchedulerError::NoFreeTaskSlot) => ERROR_RESOURCE,
                    _ => ERROR_INVALID_ARGUMENT,
                })
            },
        }
    });
    match result {
        Ok(v) => v,
        Err(e) => e,
    }
}

/// `SYS_CLONE`: create a new thread in the calling process.
///
/// Arguments: RDI user_entry (thread entry point; must be a mapped user address),
/// RSI stack_virtual_address (page-aligned user address for the new thread stack;
/// 0 means the kernel chooses a free stack page in the process's address space).
/// Returns the child's TID to the parent in RAX. The child resumes at `user_entry`
/// with `RAX == 0` on its own stack, sharing the parent's `AddressSpace`/CR3.
/// Returns a negative errno on failure; the parent keeps running and no partial
/// thread is left behind.
fn clone_user(frame: &mut SyscallFrame) -> u64 {
    let user_entry = frame.rdi;
    let mut stack_vaddr = frame.rsi;
    if !is_user_address(user_entry) {
        return ERROR_INVALID_ARGUMENT;
    }

    // If stack_vaddr is 0, find a free page in the process's address space for the stack.
    let stack_vaddr = if stack_vaddr == 0 {
        let result = with_frame_allocator(|alloc| -> Result<u64, u64> {
            let (pid, _pin) = pin_current_ring3_process().ok_or(ERROR_BAD_FD)?;
            let inner = with_current_address_space(pid, alloc, |space, _allocator| {
                // Search for a free page starting from a reasonable hint.
                // Use a hint that avoids common regions: code (USER_BASE+0x4000),
                // initial stack (USER_BASE+0x10_0000), heap (USER_BASE+0x20_0000).
                let hint = USER_BASE + 0x100_0000;
                let mappings = space.mappings().to_vec();
                find_user_range(&mappings, hint, PAGE_SIZE)
                    .ok_or(ERROR_NO_MEMORY)
            });
            inner.map_err(|e| match e {
                ProcessError::NotFound => ERROR_BAD_FD,
                _ => ERROR_INVALID_ARGUMENT,
            })?
        });
        match result {
            Ok(addr) => addr,
            Err(e) => return e,
        }
    } else {
        if stack_vaddr % PAGE_SIZE != 0 || !is_user_address(stack_vaddr) {
            return ERROR_INVALID_ARGUMENT;
        }
        // Validate that the user-provided stack page is already mapped and writable
        let result = with_frame_allocator(|alloc| -> Result<u64, u64> {
            let (pid, _pin) = pin_current_ring3_process().ok_or(ERROR_BAD_FD)?;
            let kernel_root = unsafe { read_cr3() };
            with_current_address_space(pid, alloc, |space, _allocator| {
                let user_root = space.root();
                // Temporarily switch to user CR3 to check mapping
                unsafe { write_cr3(user_root) };
                let ok = unsafe { user_range_is_mapped(stack_vaddr, PAGE_SIZE, true) };
                unsafe { write_cr3(kernel_root) };
                if !ok {
                    return Err(ERROR_BAD_ADDRESS);
                }
                Ok(stack_vaddr)
            }).map_err(|e| match e {
                ProcessError::NotFound => ERROR_BAD_FD,
                _ => ERROR_INVALID_ARGUMENT,
            })?
        });
        match result {
            Ok(addr) => addr,
            Err(e) => return e,
        }
    };

    let result = with_frame_allocator(|alloc| -> Result<u64, u64> {
        let (pid, _pin) = pin_current_ring3_process().ok_or(ERROR_BAD_FD)?;
        let (tid, _handle, _user_stack) = reserve_process_thread(
            pid,
            user_entry,
            stack_vaddr,
            alloc,
        ).map_err(|e| match e {
            ProcessError::NotFound => ERROR_BAD_FD,
            ProcessError::InvalidState => ERROR_INVALID_ARGUMENT,
            ProcessError::TableFull | ProcessError::ThreadIdExhausted => ERROR_RESOURCE,
            ProcessError::Scheduler(SchedulerError::NoFreeTaskSlot) => ERROR_RESOURCE,
            ProcessError::AddressSpace(
                AddressSpaceError::OutOfFrames | AddressSpaceError::OutOfMemory,
            ) => ERROR_NO_MEMORY,
            _ => ERROR_INVALID_ARGUMENT,
        })?;
        let saved_rsp = prepare_process_thread(pid, _handle)
            .map_err(|_| ERROR_INVALID_ARGUMENT)?;
        if let Err(e) = publish_process_thread(pid, _handle, saved_rsp) {
            let _ = cancel_ring3_reservation(_handle);
            return Err(match e {
                ProcessError::TaskNotReserved => ERROR_INVALID_ARGUMENT,
                _ => ERROR_INVALID_ARGUMENT,
            });
        }
        Ok(tid as u64)
    });
    match result {
        Ok(v) => v,
        Err(e) => e,
    }
}

/// `SYS_JOIN`: wait for a thread in the same process to terminate and collect its exit code.
///
/// Arguments: RDI target TID, RSI user pointer to store exit code (u32*, optional, can be 0).
/// Returns 0 on success with exit code written to *RSI (if non-zero), or negative errno.
/// Errors: EINVAL (self-join, invalid TID), ECHILD (TID not found in current process),
/// EDEADLK (double join detected).
fn join_user(frame: &mut SyscallFrame) -> u64 {
    let target_tid = frame.rdi as u32;
    let status_ptr = frame.rsi;

    if target_tid == 0 {
        return ERROR_INVALID_ARGUMENT;
    }

    // Validate status pointer if provided (non-zero).
    if status_ptr != 0 {
        if !is_user_range(status_ptr, 4) {
            return ERROR_BAD_ADDRESS;
        }
        if !unsafe { user_range_is_mapped(status_ptr, 4, true) } {
            return ERROR_BAD_ADDRESS;
        }
    }

    let result = (|| -> Result<u32, u64> {
        let (pid, _pin) = pin_current_ring3_process().ok_or(ERROR_BAD_FD)?;
        let handle = current_ring3_task_handle().ok_or(ERROR_BAD_FD)?;
        let cpu_index = current_cpu_index();
        if cpu_index >= MAX_CPUS {
            return Err(ERROR_INVALID_ARGUMENT);
        }
        let target_tid_u32: u32 = match target_tid.try_into() {
            Ok(t) => t,
            Err(_) => return Err(ERROR_INVALID_ARGUMENT),
        };
        match crate::process::join_thread(cpu_index, pid, handle, target_tid_u32) {
            Ok(exit_code) => Ok(exit_code),
            Err(ProcessError::InvalidState) => Err(ERROR_INVALID_ARGUMENT),
            Err(ProcessError::NotFound) => Err(ERROR_CHILD),
            Err(ProcessError::AlreadyExited) => Err(ERROR_DEADLOCK),
            Err(ProcessError::Deadlock) => Err(ERROR_DEADLOCK),
            Err(ProcessError::WrongCpu) => Err(ERROR_INVALID_ARGUMENT),
            Err(_) => Err(ERROR_INVALID_ARGUMENT),
        }
    })();

    match result {
        Ok(exit_code) => {
            if status_ptr != 0 {
                let _guard = crate::uaccess::UserAccessGuard::new();
                unsafe { core::ptr::write_volatile(status_ptr as *mut u32, exit_code) };
            }
            0
        }
        Err(e) => e,
    }
}

/// `SYS_WAITPID`: wait for a child to terminate and collect its status.
///
/// Arguments: RDI pid (`-1` waits for any child of the caller), RSI status
/// pointer (writable mapped u64), RDX options (ignored). Returns the reaped
/// child's PID, writes its exit status to `*status_ptr`, or a negative errno.
/// Already-terminated children are reported immediately from the retained
/// status table; running children block only the calling task (never the
/// whole kernel).
fn waitpid_user(pid_arg: u64, status_ptr: u64, _options: u64) -> u64 {
    let pid: i64 = if pid_arg == u64::MAX {
        -1
    } else {
        match i64::try_from(pid_arg) {
            Ok(value) if value > 0 => value,
            _ => return ERROR_INVALID_ARGUMENT,
        }
    };
    // The status pointer must be a single writable, mapped u64 in user space.
    if !is_user_range(status_ptr, 8) {
        return ERROR_BAD_ADDRESS;
    }
    if !unsafe { user_range_is_mapped(status_ptr, 8, true) } {
        return ERROR_BAD_ADDRESS;
    }
    match waitpid(pid) {
        Ok((child_pid, exit_code)) => {
            let _guard = crate::uaccess::UserAccessGuard::new();
            // SAFETY: The full u64 range was validated and mapped writable above.
            unsafe { core::ptr::write_volatile(status_ptr as *mut u64, exit_code as u64) };
            child_pid as u64
        }
        Err(ProcessError::NotFound) => ERROR_CHILD,
        Err(_) => ERROR_INVALID_ARGUMENT,
    }
}

/// Copy user bytes in bounded chunks and commit each chunk before reporting it written.
fn write_user_file(descriptor: u64, user_buffer: u64, length: u64) -> u64 {
    let descriptor = match u32::try_from(descriptor) {
        Ok(descriptor) if descriptor >= crate::file_descriptors::FIRST_FILE_DESCRIPTOR => descriptor,
        _ => return ERROR_BAD_FD,
    };
    if length != 0 {
        if !is_user_range(user_buffer, length) {
            return ERROR_BAD_ADDRESS;
        }
        // SAFETY: The complete source range is canonical and bounded before page-table inspection.
        if !unsafe { user_range_is_mapped(user_buffer, length, false) } {
            return ERROR_BAD_ADDRESS;
        }
    }

    match with_current_process_file_table(|table| {
        let handle = match table.get(descriptor) {
            Ok(handle) => handle,
            Err(error) => return map_file_table_error(error),
        };
        if length == 0 {
            return 0;
        }

        let mut total = 0u64;
        let mut chunk = [0u8; FILE_READ_CHUNK];
        while total < length {
            let chunk_len = core::cmp::min(length - total, FILE_READ_CHUNK as u64) as usize;
            {
                let _guard = crate::uaccess::UserAccessGuard::new();
                for (index, byte) in chunk[..chunk_len].iter_mut().enumerate() {
                    let Some(address) = user_buffer.checked_add(total + index as u64) else {
                        return if total == 0 { ERROR_BAD_ADDRESS } else { total };
                    };
                    // SAFETY: The complete source range was validated and SMAP is scoped.
                    *byte = unsafe { core::ptr::read_volatile(address as *const u8) };
                }
            }

            let count = match crate::rootfs::write_sysfs2_file(handle, &chunk[..chunk_len]) {
                Ok(count) => count,
                Err(error) => return if total == 0 { map_vfs_error(error) } else { total },
            };
            if count > chunk_len {
                return if total == 0 { ERROR_IO } else { total };
            }
            total += count as u64;
            if count < chunk_len {
                break;
            }
        }
        total
    }) {
        Ok(result) => result,
        Err(error) => error,
    }
}

/// Copy a NUL-terminated path one byte at a time, validating every user page before access.
fn copy_user_c_path(user_path: u64) -> Result<([u8; MAX_OPEN_PATH], usize), u64> {
    let mut bytes = [0u8; MAX_OPEN_PATH];
    for index in 0..=MAX_OPEN_PATH {
        let address = user_path.checked_add(index as u64).ok_or(ERROR_BAD_ADDRESS)?;
        if !is_user_range(address, 1) {
            return Err(ERROR_BAD_ADDRESS);
        }
        // SAFETY: This single-byte user range is canonical and bounded before the page-table walk.
        if !unsafe { user_range_is_mapped(address, 1, false) } {
            return Err(ERROR_BAD_ADDRESS);
        }
        let byte = {
            let _guard = crate::uaccess::UserAccessGuard::new();
            // SAFETY: The byte mapping was validated above and SMAP is enabled only for this load.
            unsafe { core::ptr::read_volatile(address as *const u8) }
        };
        if byte == 0 {
            return Ok((bytes, index));
        }
        if index == MAX_OPEN_PATH {
            return Err(ERROR_NAME_TOO_LONG);
        }
        bytes[index] = byte;
    }
    Err(ERROR_NAME_TOO_LONG)
}

/// Read directory entries while retaining the descriptor-table lock when the
/// caller supplied a process-owned descriptor.
fn read_directory_from_handle(handle: crate::vfs::FileHandle, user_buffer: u64, length: u64) -> u64 {
    let mut total = 0u64;
    let mut error = None;
    let mut chunk = [0u8; FILE_READ_CHUNK];
    while total < length {
        let chunk_len = core::cmp::min(length - total, FILE_READ_CHUNK as u64) as usize;
        let count = match crate::rootfs::with_root(|vfs| vfs.read_dir(handle, &mut chunk[..chunk_len])) {
            Some(Ok(count)) => count,
            Some(Err(VfsError::BufferTooSmall)) if total != 0 => break,
            Some(Err(vfs_error)) => {
                if total == 0 { error = Some(map_vfs_error(vfs_error)); }
                break;
            }
            None => {
                if total == 0 { error = Some(ERROR_NO_DEVICE); }
                break;
            }
        };
        if count == 0 { break; }
        if count > chunk_len {
            error = Some(ERROR_IO);
            break;
        }
        {
            let _guard = crate::uaccess::UserAccessGuard::new();
            for (index, byte) in chunk[..count].iter().copied().enumerate() {
                // SAFETY: The entire user destination was validated and mapped above.
                unsafe { core::ptr::write_volatile((user_buffer + total + index as u64) as *mut u8, byte); }
            }
        }
        total += count as u64;
    }
    error.unwrap_or(total)
}

/// SYS_READDIR accepts either an open directory descriptor or a NUL-terminated user path.
fn read_user_directory(argument: u64, user_buffer: u64, length: u64) -> u64 {
    if length != 0 {
        if !is_user_range(user_buffer, length) { return ERROR_BAD_ADDRESS; }
        // SAFETY: The output range is canonical and bounded before inspecting page mappings.
        if !unsafe { user_range_is_mapped(user_buffer, length, true) } { return ERROR_BAD_ADDRESS; }
    }

    if argument >= crate::address_space::USER_BASE {
        let (path_bytes, path_len) = match copy_user_c_path(argument) {
            Ok(path) => path,
            Err(error) => return error,
        };
        let path = match validate_open_path(&path_bytes[..path_len]) {
            Ok(path) => path,
            Err(error) => return error,
        };
        let handle = match crate::rootfs::with_root(|vfs| vfs.open(path)) {
            Some(Ok(handle)) => handle,
            Some(Err(error)) => return map_vfs_error(error),
            None => return ERROR_NO_DEVICE,
        };
        let result = read_directory_from_handle(handle, user_buffer, length);
        let close_result = crate::rootfs::with_root(|vfs| vfs.close(handle));
        if result == 0 {
            if let Some(Err(error)) = close_result { return map_vfs_error(error); }
            if close_result.is_none() { return ERROR_NO_DEVICE; }
        }
        result
    } else {
        let descriptor = match u32::try_from(argument) {
            Ok(descriptor) if descriptor >= crate::file_descriptors::FIRST_FILE_DESCRIPTOR => descriptor,
            _ => return ERROR_BAD_FD,
        };
        match with_current_process_file_table(|table| {
            let handle = match table.get(descriptor) {
                Ok(handle) => handle,
                Err(error) => return map_file_table_error(error),
            };
            read_directory_from_handle(handle, user_buffer, length)
        }) {
            Ok(result) => result,
            Err(error) => error,
        }
    }
}

fn close_user_file(descriptor: u64) -> u64 {
    let descriptor = match u32::try_from(descriptor) {
        Ok(descriptor) if descriptor >= crate::file_descriptors::FIRST_FILE_DESCRIPTOR => descriptor,
        _ => return ERROR_BAD_FD,
    };
    match with_current_process_file_table(|table| {
        let handle = match table.get(descriptor) {
            Ok(handle) => handle,
            Err(error) => return map_file_table_error(error),
        };
        match crate::rootfs::with_root(|vfs| vfs.close(handle)) {
            Some(Ok(())) => match table.remove(descriptor) {
                Ok(_) => 0,
                Err(error) => map_file_table_error(error),
            },
            Some(Err(error)) => map_vfs_error(error),
            None => ERROR_NO_DEVICE,
        }
    }) {
        Ok(result) => result,
        Err(error) => error,
    }
}

/// Copy file bytes from the kernel VFS into a validated writable user range.
fn read_user_file(descriptor: u64, user_buffer: u64, length: u64) -> u64 {
    let descriptor = match u32::try_from(descriptor) {
        Ok(descriptor) if descriptor >= crate::file_descriptors::FIRST_FILE_DESCRIPTOR => descriptor,
        _ => return ERROR_BAD_FD,
    };
    if length != 0 {
        if !is_user_range(user_buffer, length) { return ERROR_BAD_ADDRESS; }
        // SAFETY: The user range is canonical and bounded; this only inspects current page-table mappings.
        if !unsafe { user_range_is_mapped(user_buffer, length, true) } { return ERROR_BAD_ADDRESS; }
    }

    match with_current_process_file_table(|table| {
        let handle = match table.get(descriptor) {
            Ok(handle) => handle,
            Err(error) => return map_file_table_error(error),
        };
        if length == 0 { return 0; }

        let mut total = 0u64;
        let mut chunk = [0u8; FILE_READ_CHUNK];
        while total < length {
            let chunk_len = core::cmp::min(length - total, FILE_READ_CHUNK as u64) as usize;
            let count = match crate::rootfs::with_root(|vfs| vfs.read(handle, &mut chunk[..chunk_len])) {
                Some(Ok(count)) => count,
                Some(Err(error)) => return if total == 0 { map_vfs_error(error) } else { total },
                None => return if total == 0 { ERROR_NO_DEVICE } else { total },
            };
            if count == 0 { break; }
            if count > chunk_len { return if total == 0 { ERROR_IO } else { total }; }
            {
                let _guard = crate::uaccess::UserAccessGuard::new();
                for (index, byte) in chunk[..count].iter().copied().enumerate() {
                    // SAFETY: The entire user destination was validated and mapped above.
                    unsafe { core::ptr::write_volatile((user_buffer + total + index as u64) as *mut u8, byte); }
                }
            }
            total += count as u64;
            if count < chunk_len { break; }
        }
        total
    }) {
        Ok(result) => result,
        Err(error) => error,
    }
}

#[repr(C)]
pub(crate) struct SyscallFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub user_rsp: u64,
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn systemes_syscall_dispatch(frame: *mut SyscallFrame) -> u64 {
    if frame.is_null() {
        syscall_halt(b"SYSTEMES_KERNEL_FAIL: null syscall frame\r\n");
    }

    // SAFETY: The assembly entry point passes a pointer to its fixed kernel-stack frame.
    let frame = unsafe { &mut *frame };
    if !valid_return_context(frame) {
        syscall_halt(b"SYSTEMES_KERNEL_FAIL: invalid syscall return context\r\n");
    }

    frame.r11 = (frame.r11 & USER_FLAGS_MASK) | 0x02;
    match frame.rax {
        SYS_GET_API_VERSION => API_VERSION,
        SYS_YIELD => {
            crate::scheduler::yield_now();
            0
        }
        SYS_UPTIME => {
            let ticks = crate::clock::ticks();
            #[cfg(not(test))]
            if !USER_SHELL_UPTIME_SEEN.swap(true, Ordering::Relaxed) {
                unsafe { debug_write(b"SYSTEMES_TEST: user SYS_UPTIME succeeded\r\n") };
            }
            ticks
        }
        SYS_OPEN => {
            #[cfg(not(test))]
            unsafe { debug_write(b"SYSTEMES_TRACE: SYS_OPEN enter\r\n"); }
            let result = open_user_file(frame.rdi, frame.rsi);
            #[cfg(not(test))]
            unsafe { debug_write(b"SYSTEMES_TRACE: SYS_OPEN return\r\n"); }
            result
        },
        SYS_CREATE => create_user_file(frame.rdi, frame.rsi),
        SYS_MKDIR => create_user_dir(frame.rdi, frame.rsi),
        SYS_UNLINK => unlink_user_file(frame.rdi, frame.rsi),
        SYS_RMDIR => remove_user_directory(frame.rdi, frame.rsi),
        SYS_TRUNCATE => truncate_user_file(frame.rdi, frame.rsi, frame.rdx),
        SYS_EXEC => exec_user_program(frame, frame.rdi, frame.rsi),
        SYS_MMAP => mmap_user(frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9),
        SYS_MUNMAP => munmap_user(frame.rdi, frame.rsi),
        SYS_BRK => brk_user(frame.rdi),
        SYS_FORK => fork_user(frame),
        SYS_WAITPID => waitpid_user(frame.rdi, frame.rsi, frame.rdx),
        SYS_CLONE => clone_user(frame),
        SYS_JOIN => join_user(frame),
        SYS_CLOSE => {
            #[cfg(not(test))]
            unsafe { debug_write(b"SYSTEMES_TRACE: SYS_CLOSE enter\r\n"); }
            let result = close_user_file(frame.rdi);
            #[cfg(not(test))]
            unsafe { debug_write(b"SYSTEMES_TRACE: SYS_CLOSE return\r\n"); }
            result
        },
        SYS_READDIR => {
            let result = read_user_directory(frame.rdi, frame.rsi, frame.rdx);
            #[cfg(not(test))]
            if result > 0 && !USER_SHELL_READDIR_SEEN.swap(true, Ordering::Relaxed) {
                // SAFETY: The kernel debug console is initialized before Ring 3 syscalls are enabled.
                unsafe { debug_write(b"SYSTEMES_TEST: user SYS_READDIR succeeded\r\n") };
            }
            result
        },
        SYS_EXIT => {
            #[cfg(not(test))]
            unsafe { debug_write(b"SYSTEMES_TRACE: SYS_EXIT enter\r\n"); }
            // The final-thread deferred reaper closes the process-owned table.
            crate::interrupts::set_user_exit_status(frame.rdi);
            SYS_EXIT_DISPATCHED
        }
        SYS_WRITE => {
            if frame.rdi >= crate::file_descriptors::FIRST_FILE_DESCRIPTOR as u64 {
                write_user_file(frame.rdi, frame.rsi, frame.rdx)
            } else if frame.rdi != 1 {
                ERROR_BAD_FD
            } else {
                let buf = frame.rsi;
                let len = frame.rdx;
                if !is_user_range(buf, len) {
                    return ERROR_BAD_ADDRESS;
                }
                // SAFETY: The user range is canonical and bounded; this only inspects current page-table mappings.
                if !unsafe { user_range_is_mapped(buf, len, false) } {
                    ERROR_BAD_ADDRESS
                } else {
                    let _guard = crate::uaccess::UserAccessGuard::new();
                    let mut written: u64 = 0;
                    while written < len {
                        let byte = unsafe { core::ptr::read_volatile((buf + written) as *const u8) };
                        if unsafe { crate::serial::write_byte(byte) }.is_err() {
                            return if written == 0 { ERROR_IO } else { written };
                        }
                        crate::framebuffer_console::console_write_byte(byte);
                        written += 1;
                    }
                    #[cfg(feature = "qemu-user-shell-test")]
                    if written != 0 && !USER_SHELL_WRITE_SEEN.swap(true, Ordering::Relaxed) {
                        unsafe { debug_write(b"SYSTEMES_TEST: user shell address space activated\r\n"); }
                        unsafe { debug_write(b"SYSTEMES_TEST: user SYS_WRITE succeeded\r\n"); }
                    }
                    written
                }
            }
        }
        SYS_READ => {
            #[cfg(not(test))]
            unsafe { debug_write(b"SYSTEMES_TRACE: SYS_READ enter\r\n"); }
            if frame.rdi == 1 {
                let buf = frame.rsi;
                let len = frame.rdx;
                if len == 0 {
                    0
                } else {
                    if !is_user_range(buf, len) {
                        return ERROR_BAD_ADDRESS;
                    }
                    // SAFETY: The user range is canonical and bounded; this only inspects current page-table mappings.
                    if !unsafe { user_range_is_mapped(buf, len, true) } {
                        return ERROR_BAD_ADDRESS;
                    }
                    let mut read: u64 = 0;
                    // SAFETY: This enables timer IRQs while the polled UART read waits.
                    unsafe { asm!("sti", options(nomem, nostack)); }
                    while read < len {
                        // SAFETY: The serial driver owns the UART port access.
                        match unsafe { crate::serial::read_byte() } {
                            Ok(Some(byte)) => {
                                {
                                    let _guard = crate::uaccess::UserAccessGuard::new();
                                    // SAFETY: The complete destination range was validated above.
                                    unsafe { core::ptr::write_volatile((buf + read) as *mut u8, byte) };
                                }
                                read += 1;
                                if byte == b'\n' || byte == b'\r' {
                                    break;
                                }
                            }
                            Ok(None) => core::hint::spin_loop(),
                            Err(_) => {
                                // SAFETY: Restore the syscall-entry interrupt mask before returning.
                                unsafe { asm!("cli", options(nomem, nostack)); }
                                return if read == 0 { ERROR_IO } else { read };
                            },
                        }
                    }
                    // SAFETY: Restore the syscall-entry interrupt mask before returning.
                    unsafe { asm!("cli", options(nomem, nostack)); }
                    #[cfg(feature = "qemu-user-shell-test")]
                    if read != 0 && !USER_SHELL_READ_SEEN.swap(true, Ordering::Relaxed) {
                        unsafe { debug_write(b"SYSTEMES_TEST: user SYS_READ received UART input\r\n") };
                    }
                    read
                }
            } else if frame.rdi >= crate::file_descriptors::FIRST_FILE_DESCRIPTOR as u64 {
                read_user_file(frame.rdi, frame.rsi, frame.rdx)
            } else {
                ERROR_BAD_FD
            }
        }
        _ => ERROR_NO_SYS,
    }
}

fn valid_return_context(frame: &SyscallFrame) -> bool {
    is_user_address(frame.rcx) && is_user_address(frame.user_rsp)
}

fn syscall_halt(message: &[u8]) -> ! {
    unsafe { debug_write(message) };
    loop {
        // SAFETY: An invalid syscall return context must not return to user mode.
        unsafe {
            asm!("cli; hlt", options(nomem, nostack));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    fn valid_frame(number: u64) -> SyscallFrame {
        SyscallFrame {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            r11: u64::MAX,
            r10: 0,
            r9: 0,
            r8: 0,
            rbp: 0,
            rdi: 0,
            rsi: 0,
            rdx: 0,
            rcx: crate::address_space::USER_BASE + 0x4000,
            rbx: 0,
            rax: number,
            user_rsp: crate::address_space::USER_BASE + 0x8000,
        }
    }

    #[test]
    fn dispatches_api_version_and_sanitizes_return_flags() {
        let mut frame = valid_frame(SYS_GET_API_VERSION);
        assert_eq!(systemes_syscall_dispatch(&mut frame), API_VERSION);
        assert_eq!(frame.r11, USER_FLAGS_MASK | 0x02);
    }

    #[test]
    fn reports_unknown_syscalls_with_enosys() {
        let mut frame = valid_frame(99);
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_NO_SYS);
    }

    #[test]
    fn yields_to_the_scheduler_and_returns_success() {
        let mut frame = valid_frame(SYS_YIELD);
        assert_eq!(systemes_syscall_dispatch(&mut frame), 0);
    }

    #[test]
    fn exit_dispatch_records_status_and_requests_kernel_return() {
        let mut frame = valid_frame(SYS_EXIT);
        frame.rdi = 23;
        assert_eq!(systemes_syscall_dispatch(&mut frame), SYS_EXIT_DISPATCHED);
        assert_eq!(crate::interrupts::user_exit_status(), 23);
    }

    #[test]
    fn rejects_kernel_and_noncanonical_return_addresses() {
        let mut frame = valid_frame(SYS_GET_API_VERSION);
        frame.rcx = crate::address_space::USER_BASE - 1;
        assert!(!valid_return_context(&frame));
        frame.rcx = crate::address_space::USER_LIMIT;
        assert!(!valid_return_context(&frame));
        frame.rcx = crate::address_space::USER_BASE + 0x4000;
        frame.user_rsp = crate::address_space::USER_LIMIT;
        assert!(!valid_return_context(&frame));
    }

    #[test]
    fn syscall_frame_matches_the_assembly_push_order() {
        assert_eq!(core::mem::size_of::<SyscallFrame>(), 16 * 8);
        assert_eq!(core::mem::offset_of!(SyscallFrame, r15), 0);
        assert_eq!(core::mem::offset_of!(SyscallFrame, rax), 112);
        assert_eq!(core::mem::offset_of!(SyscallFrame, user_rsp), 120);
    }

    #[test]
    fn write_syscall_rejects_bad_fd() {
        let mut frame = valid_frame(SYS_WRITE);
        frame.rdi = 2;
        frame.rsi = crate::address_space::USER_BASE + 0x4000;
        frame.rdx = 5;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_FD);
    }

    #[test]
    fn write_syscall_rejects_non_user_buffer() {
        let mut frame = valid_frame(SYS_WRITE);
        frame.rdi = 1;
        frame.rsi = crate::address_space::USER_BASE - 1;
        frame.rdx = 5;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_ADDRESS);
    }

    #[test]
    fn write_syscall_rejects_non_user_length() {
        let mut frame = valid_frame(SYS_WRITE);
        frame.rdi = 1;
        frame.rsi = crate::address_space::USER_LIMIT - 4;
        frame.rdx = 8;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_ADDRESS);
    }

    #[test]
    fn read_syscall_rejects_bad_fd() {
        let mut frame = valid_frame(SYS_READ);
        frame.rdi = 2;
        frame.rsi = crate::address_space::USER_BASE + 0x4000;
        frame.rdx = 5;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_FD);
    }

    #[test]
    fn read_syscall_rejects_non_user_buffer() {
        let mut frame = valid_frame(SYS_READ);
        frame.rdi = 1;
        frame.rsi = crate::address_space::USER_BASE - 1;
        frame.rdx = 5;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_ADDRESS);
    }

    #[test]
    fn read_syscall_rejects_non_user_length() {
        let mut frame = valid_frame(SYS_READ);
        frame.rdi = 1;
        frame.rsi = crate::address_space::USER_LIMIT - 4;
        frame.rdx = 8;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_ADDRESS);
    }

    #[test]
    fn open_path_accepts_nested_absolute_paths_and_rejects_traversal() {
        assert_eq!(validate_open_path(b"/hello.txt"), Ok("/hello.txt"));
        assert_eq!(validate_open_path(b"/docs/hello.txt"), Ok("/docs/hello.txt"));
        assert_eq!(validate_open_path(b"/"), Ok("/"));
        assert_eq!(validate_open_path(b"hello.txt"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(validate_open_path(b"/../hello.txt"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(validate_open_path(b"/docs/../hello.txt"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(validate_open_path(b"/docs//hello.txt"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(validate_open_path(b"/bad\xFF"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(validate_open_path(b"/bad\0name"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(validate_open_path(&vec![b'a'; 256]), Err(ERROR_NAME_TOO_LONG));
    }

    #[test]
    fn create_path_requires_a_non_root_absolute_path_and_valid_final_name() {
        assert_eq!(validate_create_path(b"/created.txt"), Ok("/created.txt"));
        assert_eq!(validate_create_path(b"/docs/created.txt"), Ok("/docs/created.txt"));
        assert_eq!(validate_create_path(b"/"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(validate_create_path(b"relative.txt"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(validate_create_path(b"/docs/../created.txt"), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(validate_create_path(b"/a"), Ok("/a"));
    }

    #[test]
    fn create_syscall_rejects_untrusted_user_path() {
        let mut frame = valid_frame(SYS_CREATE);
        frame.rdi = crate::address_space::USER_BASE - 1;
        frame.rsi = 5;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_ADDRESS);
    }

    #[test]
    fn file_write_rejects_untrusted_user_source_before_descriptor_lookup() {
        let mut frame = valid_frame(SYS_WRITE);
        frame.rdi = crate::file_descriptors::FIRST_FILE_DESCRIPTOR as u64;
        frame.rsi = crate::address_space::USER_BASE - 1;
        frame.rdx = 5;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_ADDRESS);
    }

    #[test]
    fn maps_vfs_errors_to_stable_errno_values() {
        assert_eq!(map_vfs_error(VfsError::NotMounted), ERROR_NO_DEVICE);
        assert_eq!(map_vfs_error(VfsError::NotFound), ERROR_NO_ENTRY);
        assert_eq!(map_vfs_error(VfsError::NameTooLong), ERROR_NAME_TOO_LONG);
        assert_eq!(map_vfs_error(VfsError::NotAFile), ERROR_NOT_DIRECTORY);
        assert_eq!(map_vfs_error(VfsError::NotADirectory), ERROR_NOT_DIRECTORY);
        assert_eq!(map_vfs_error(VfsError::IsDirectory), ERROR_IS_DIRECTORY);
        assert_eq!(map_vfs_error(VfsError::BufferTooSmall), ERROR_BUFFER_TOO_SMALL);
        assert_eq!(map_vfs_error(VfsError::OutOfHandles), ERROR_TOO_MANY_FILES);
        assert_eq!(map_vfs_error(VfsError::BadHandle), ERROR_BAD_FD);
    }

    #[test]
    fn open_and_close_reject_untrusted_pointers_and_descriptors() {
        let mut open = valid_frame(SYS_OPEN);
        open.rdi = crate::address_space::USER_BASE - 1;
        open.rsi = 5;
        assert_eq!(systemes_syscall_dispatch(&mut open), ERROR_BAD_ADDRESS);

        let mut close = valid_frame(SYS_CLOSE);
        close.rdi = 2;
        assert_eq!(systemes_syscall_dispatch(&mut close), ERROR_BAD_FD);

        let mut file_read = valid_frame(SYS_READ);
        file_read.rdi = crate::file_descriptors::FIRST_FILE_DESCRIPTOR as u64;
        file_read.rsi = crate::address_space::USER_BASE - 1;
        file_read.rdx = 5;
        assert_eq!(systemes_syscall_dispatch(&mut file_read), ERROR_BAD_ADDRESS);

        let mut readdir_bad_buffer = valid_frame(SYS_READDIR);
        readdir_bad_buffer.rdi = crate::file_descriptors::FIRST_FILE_DESCRIPTOR as u64;
        readdir_bad_buffer.rsi = crate::address_space::USER_BASE - 1;
        readdir_bad_buffer.rdx = 16;
        assert_eq!(systemes_syscall_dispatch(&mut readdir_bad_buffer), ERROR_BAD_ADDRESS);

        let mut readdir_bad_fd = valid_frame(SYS_READDIR);
        readdir_bad_fd.rdi = 2;
        readdir_bad_fd.rdx = 0;
        assert_eq!(systemes_syscall_dispatch(&mut readdir_bad_fd), ERROR_BAD_FD);
    }

    #[test]
    fn uptime_syscall_returns_the_monotonic_tick_count() {
        let mut frame = valid_frame(SYS_UPTIME);
        assert_eq!(systemes_syscall_dispatch(&mut frame), crate::clock::ticks());
    }

    #[test]
    fn exec_syscall_keeps_the_reserved_number_and_rejects_bad_lengths() {
        // The ABI reserves 14 for SYS_EXEC; old callers never see this number.
        assert_eq!(SYS_EXEC, 14);
        assert!(SYS_TRUNCATE < SYS_EXEC);

        let mut frame = valid_frame(SYS_EXEC);
        frame.rdi = crate::address_space::USER_BASE + 0x4000;
        frame.rsi = 0;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_INVALID_ARGUMENT);

        let mut frame = valid_frame(SYS_EXEC);
        frame.rdi = crate::address_space::USER_BASE + 0x4000;
        frame.rsi = MAX_OPEN_PATH as u64 + 1;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_NAME_TOO_LONG);
    }

    #[test]
    fn exec_syscall_rejects_non_user_path_pointers() {
        let mut frame = valid_frame(SYS_EXEC);
        frame.rdi = crate::address_space::USER_BASE - 1;
        frame.rsi = 5;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_ADDRESS);

        let mut frame = valid_frame(SYS_EXEC);
        frame.rdi = crate::address_space::USER_LIMIT;
        frame.rsi = 5;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_ADDRESS);
    }

    #[test]
    fn find_user_range_selects_a_gap_around_the_hint() {
        use crate::address_space::{MmapEntry, UserPagePermissions};
        let entry = |start: u64, pages: u64| MmapEntry {
            start,
            end: start + pages * crate::memory::PAGE_SIZE,
            permissions: UserPagePermissions::ReadWriteNoExecute,
            frames: vec![start; pages as usize],
        };
        let page = crate::memory::PAGE_SIZE;
        let mappings = vec![entry(USER_BASE, 4), entry(USER_BASE + 0x10 * page, 4)];

        // A hint inside the first gap returns that gap's start.
        assert_eq!(
            find_user_range(&mappings, USER_BASE + 4 * page, page),
            Some(USER_BASE + 4 * page)
        );
        // A hint below the second mapping fits in the gap before it.
        assert_eq!(
            find_user_range(&mappings, USER_BASE + 8 * page, 2 * page),
            Some(USER_BASE + 8 * page)
        );
        // A hint whose gap is too small moves past the mapping.
        assert_eq!(
            find_user_range(&mappings, USER_BASE + 15 * page, 4 * page),
            Some(USER_BASE + 20 * page)
        );
        // A request larger than the whole window never fits.
        assert_eq!(
            find_user_range(&mappings, USER_BASE, USER_LIMIT - USER_BASE),
            None
        );
        // The final user page is reserved for fork's child trampoline even
        // when the address-space mapping table is otherwise empty.
        assert_eq!(FORK_TRAMPOLINE_VA, USER_LIMIT - page);
        assert_eq!(find_user_range(&[], FORK_TRAMPOLINE_VA, page), None);
        assert_eq!(
            find_user_range(&[], FORK_TRAMPOLINE_VA - page, 2 * page),
            None
        );
        // A request ending immediately before the reserved page remains valid.
        assert_eq!(
            find_user_range(&[], FORK_TRAMPOLINE_VA - page, page),
            Some(FORK_TRAMPOLINE_VA - page)
        );
        // A request larger than the whole window never fits.
        assert_eq!(
            find_user_range(&mappings, USER_BASE, USER_LIMIT - USER_BASE),
            None
        );
    }

    #[test]
    fn memory_syscalls_reject_malformed_arguments_without_a_process() {
        // mmap: zero length, W^X, and missing MAP_ANONYMOUS are rejected up front.
        let mut frame = valid_frame(SYS_MMAP);
        frame.rsi = 0;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_INVALID_ARGUMENT);

        let mut frame = valid_frame(SYS_MMAP);
        frame.rsi = crate::memory::PAGE_SIZE;
        frame.rdx = PROT_READ | PROT_WRITE | PROT_EXEC;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_INVALID_ARGUMENT);

        let mut frame = valid_frame(SYS_MMAP);
        frame.rsi = crate::memory::PAGE_SIZE;
        frame.rdx = PROT_READ;
        frame.r10 = 0;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_NO_SYS);

        // munmap: unaligned base and zero length.
        let mut frame = valid_frame(SYS_MUNMAP);
        frame.rdi = USER_BASE + 1;
        frame.rsi = crate::memory::PAGE_SIZE;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_INVALID_ARGUMENT);

        let mut frame = valid_frame(SYS_MUNMAP);
        frame.rdi = USER_BASE;
        frame.rsi = 0;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_INVALID_ARGUMENT);

        // waitpid: pid 0 is invalid and a non-user status pointer is EFAULT.
        let mut frame = valid_frame(SYS_WAITPID);
        frame.rdi = 0;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_INVALID_ARGUMENT);

        let mut frame = valid_frame(SYS_WAITPID);
        frame.rdi = 3;
        frame.rsi = USER_BASE - 1;
        assert_eq!(systemes_syscall_dispatch(&mut frame), ERROR_BAD_ADDRESS);
    }
}