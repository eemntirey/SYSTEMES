//! SYSTEMES OS interactive shell.
//!
//! The shell runs as a kernel-owned task on the boot CPU. Every filesystem
//! command goes through the mounted VFS and the persistent SYSFS2 helpers; no
//! command returns simulated data.

use crate::address_space::{AddressSpace, UserPagePermissions, USER_BASE};
use crate::elf_loader::load_elf_from_path;
use crate::file_descriptors::ProcessFileTable;
use crate::framebuffer_console;
use crate::process::{self, ProcessState};
use crate::rootfs;
use crate::scheduler;
use crate::terminal::{self, TerminalColor};
use crate::vfs::{FileHandle, VfsError};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::str;

const PATH_MAX: usize = 256;
const MAX_ARGS: usize = 16;
const USER_STACK_OFFSET: u64 = 0x10_0000;

pub struct ShellContext {
    pub kernel_root: u64,
    pub boot_free_pages: u64,
}

#[derive(Debug)]
pub enum ShellError {
    InvalidArgument,
    TooManyArgs,
    PathTooLong,
    IoError,
    NotFound,
    NotADirectory,
    IsADirectory,
    DirectoryNotEmpty,
    NoFilesystem,
    AlreadyExists,
    OutOfResources,
    LoadFailed,
}

impl From<VfsError> for ShellError {
    fn from(error: VfsError) -> Self {
        match error {
            VfsError::NotMounted => ShellError::NoFilesystem,
            VfsError::NotFound => ShellError::NotFound,
            VfsError::NotAFile | VfsError::IsDirectory => ShellError::IsADirectory,
            VfsError::NotADirectory => ShellError::NotADirectory,
            VfsError::AlreadyExists => ShellError::AlreadyExists,
            VfsError::DirectoryNotEmpty => ShellError::DirectoryNotEmpty,
            VfsError::InvalidPath | VfsError::BadHandle => ShellError::InvalidArgument,
            VfsError::NameTooLong => ShellError::PathTooLong,
            VfsError::OutOfHandles | VfsError::Busy | VfsError::IoError => ShellError::IoError,
            VfsError::BufferTooSmall => ShellError::InvalidArgument,
            VfsError::RootInode => ShellError::InvalidArgument,
        }
    }
}

impl ShellError {
    fn message(&self) -> &'static str {
        match self {
            ShellError::InvalidArgument => "invalid argument",
            ShellError::TooManyArgs => "too many arguments",
            ShellError::PathTooLong => "path too long",
            ShellError::IoError => "I/O error",
            ShellError::NotFound => "not found",
            ShellError::NotADirectory => "not a directory",
            ShellError::IsADirectory => "is a directory",
            ShellError::DirectoryNotEmpty => "directory not empty",
            ShellError::NoFilesystem => "no filesystem mounted",
            ShellError::AlreadyExists => "already exists",
            ShellError::OutOfResources => "out of memory",
            ShellError::LoadFailed => "cannot load ELF",
        }
    }
}

struct ShellState {
    cwd: [u8; PATH_MAX],
    cwd_len: usize,
}

impl ShellState {
    const fn new() -> Self {
        let mut cwd = [0u8; PATH_MAX];
        cwd[0] = b'/';
        Self { cwd, cwd_len: 1 }
    }

    fn cwd_str(&self) -> &str {
        str::from_utf8(&self.cwd[..self.cwd_len]).unwrap_or("/")
    }

    fn resolve(&self, path: &str) -> Result<[u8; PATH_MAX], ShellError> {
        if path.is_empty() || path.len() >= PATH_MAX {
            return Err(if path.is_empty() { ShellError::InvalidArgument } else { ShellError::PathTooLong });
        }
        let mut joined = [0u8; PATH_MAX];
        let joined_len;
        if path.starts_with('/') {
            joined[..path.len()].copy_from_slice(path.as_bytes());
            joined_len = path.len();
        } else {
            if self.cwd_len + 1 + path.len() >= PATH_MAX {
                return Err(ShellError::PathTooLong);
            }
            joined[..self.cwd_len].copy_from_slice(&self.cwd[..self.cwd_len]);
            joined[self.cwd_len] = b'/';
            joined[self.cwd_len + 1..self.cwd_len + 1 + path.len()].copy_from_slice(path.as_bytes());
            joined_len = self.cwd_len + 1 + path.len();
        }

        let mut out = [0u8; PATH_MAX];
        let mut out_len = 0usize;
        let mut i = 0usize;
        while i < joined_len {
            if joined[i] == b'/' {
                if out_len == 0 || out[out_len - 1] != b'/' {
                    out[out_len] = b'/';
                    out_len += 1;
                }
                i += 1;
                continue;
            }
            let start = i;
            while i < joined_len && joined[i] != b'/' {
                i += 1;
            }
            let component = &joined[start..i];
            if component == b"." {
                continue;
            }
            if component == b".." {
                if out_len > 1 {
                    out_len -= 1;
                    while out_len > 0 && out[out_len - 1] != b'/' {
                        out_len -= 1;
                    }
                }
                continue;
            }
            let needs_separator = out_len > 0 && out[out_len - 1] != b'/';
            if out_len + (needs_separator as usize) + component.len() >= PATH_MAX {
                return Err(ShellError::PathTooLong);
            }
            if needs_separator {
                out[out_len] = b'/';
                out_len += 1;
            }
            out[out_len..out_len + component.len()].copy_from_slice(component);
            out_len += component.len();
        }
        if out_len == 0 {
            out[0] = b'/';
            out_len = 1;
        }
        let mut result = [0u8; PATH_MAX];
        result[..out_len].copy_from_slice(&out[..out_len]);
        Ok(result)
    }

    fn set_cwd(&mut self, path: &[u8]) {
        let len = path.iter().position(|&b| b == 0).unwrap_or(path.len());
        self.cwd[..len].copy_from_slice(&path[..len]);
        self.cwd_len = len;
    }
}

static SHELL_STATE: crate::sync::SpinLock<ShellState> = crate::sync::SpinLock::new(ShellState::new());

fn resolve_path(path: &str) -> Result<([u8; PATH_MAX], String), ShellError> {
    let resolved = SHELL_STATE.lock().resolve(path)?;
    let len = resolved.iter().position(|&b| b == 0).unwrap_or(0);
    let text = str::from_utf8(&resolved[..len]).map_err(|_| ShellError::InvalidArgument)?;
    Ok((resolved, String::from(text)))
}

fn vfs_exists(path: &str) -> Result<bool, ShellError> {
    match rootfs::with_root(|vfs| vfs.open(path)) {
        None => Err(ShellError::NoFilesystem),
        Some(Ok(handle)) => {
            let _ = rootfs::with_root(|vfs| vfs.close(handle));
            Ok(true)
        }
        Some(Err(VfsError::NotFound)) => Ok(false),
        Some(Err(error)) => Err(error.into()),
    }
}

fn is_directory(path: &str) -> Result<bool, ShellError> {
    let handle = match rootfs::with_root(|vfs| vfs.open(path)) {
        None => return Err(ShellError::NoFilesystem),
        Some(Ok(handle)) => handle,
        Some(Err(error)) => return Err(error.into()),
    };
    let mut probe = [0u8; 1];
    let result = rootfs::with_root(|vfs| vfs.read(handle, &mut probe));
    let _ = rootfs::with_root(|vfs| vfs.close(handle));
    match result {
        None => Err(ShellError::NoFilesystem),
        Some(Err(VfsError::IsDirectory)) => Ok(true),
        Some(Ok(_)) => Ok(false),
        Some(Err(VfsError::NotAFile)) => Ok(true),
        Some(Err(error)) => Err(error.into()),
    }
}

fn cmd_help(_args: &[&str]) -> Result<(), ShellError> {
    terminal::write_line("Commands:");
    terminal::write_line("  help                    show this help");
    terminal::write_line("  clear                   clear the screen");
    terminal::write_line("  version                 show the OS version");
    terminal::write_line("  uptime                  show uptime since boot");
    terminal::write_line("  meminfo                 show physical frame usage");
    terminal::write_line("  cpuinfo                 show CPU vendor and APIC id");
    terminal::write_line("  ps                      list processes");
    terminal::write_line("  ls [path]               list a directory");
    terminal::write_line("  pwd                     print the current directory");
    terminal::write_line("  cd [path]               change the current directory");
    terminal::write_line("  mkdir <path>            create a directory");
    terminal::write_line("  touch <path>            create an empty file");
    terminal::write_line("  cat <path>              print a file");
    terminal::write_line("  write <path> <text>     write text to a file");
    terminal::write_line("  rm <path>               remove a file or empty directory");
    terminal::write_line("  truncate <path> <size>  change a file size");
    terminal::write_line("  echo <text>             print text");
    terminal::write_line("  run <path>              load and run an ELF64 program");
    terminal::write_line("  reboot                  reboot the machine");
    terminal::write_line("  exit                    leave the shell");
    Ok(())
}

fn cmd_clear(_args: &[&str]) -> Result<(), ShellError> {
    terminal::clear_screen();
    Ok(())
}

fn cmd_version(_args: &[&str]) -> Result<(), ShellError> {
    terminal::write_line("SYSTEMES OS 1.0 (kernel 0.1.0)");
    terminal::write_line("Architecture: x86_64 UEFI, 4-level paging, Ring 3");
    terminal::write_line("Build: Rust no_std, syscall ABI v1");
    Ok(())
}

fn cmd_uptime(_args: &[&str]) -> Result<(), ShellError> {
    let ticks = crate::clock::ticks();
    let seconds = ticks / crate::clock::TICK_HZ;
    let centiseconds = (ticks % crate::clock::TICK_HZ) * 100 / crate::clock::TICK_HZ;
    terminal::write_line(&format!("Uptime: {}.{:02}s", seconds, centiseconds));
    Ok(())
}

fn cmd_meminfo(args: &[&str], ctx: &ShellContext) -> Result<(), ShellError> {
    if !args.is_empty() {
        return Err(ShellError::InvalidArgument);
    }
    let page = crate::memory::PAGE_SIZE;
    let total = ctx.boot_free_pages;
    let free = crate::memory::with_frame_allocator(|alloc| alloc.free_pages());
    let used = total.saturating_sub(free);
    terminal::write_line("Memory (4 KiB frames, usable RAM reported by UEFI):");
    terminal::write_line(&format!("  total: {} frames ({} MiB)", total, total * page / (1024 * 1024)));
    terminal::write_line(&format!("  used:  {} frames ({} KiB)", used, used * page / 1024));
    terminal::write_line(&format!("  free:  {} frames ({} MiB)", free, free * page / (1024 * 1024)));
    Ok(())
}

fn cmd_cpuinfo(args: &[&str]) -> Result<(), ShellError> {
    if !args.is_empty() {
        return Err(ShellError::InvalidArgument);
    }
    #[cfg(target_arch = "x86_64")]
    let (vendor, logical) = unsafe {
        let leaf0 = core::arch::x86_64::__cpuid(0);
        let mut name = [0u8; 12];
        name[0..4].copy_from_slice(&leaf0.ebx.to_le_bytes());
        name[4..8].copy_from_slice(&leaf0.edx.to_le_bytes());
        name[8..12].copy_from_slice(&leaf0.ecx.to_le_bytes());
        let leaf1 = core::arch::x86_64::__cpuid(1);
        let logical = (leaf1.ebx >> 16) & 0xFF;
        (name, logical)
    };
    #[cfg(not(target_arch = "x86_64"))]
    let (vendor, logical) = ([0u8; 12], 1u32);
    let vendor = str::from_utf8(&vendor).unwrap_or("unknown");
    terminal::write_line(&format!("CPU vendor: {}", vendor));
    terminal::write_line(&format!("Logical processors: {}", logical));
    terminal::write_line(&format!(
        "BSP APIC id: {}",
        crate::interrupts::bootstrap_cpu_index()
    ));
    terminal::write_line("Features: NX, SMEP, SMAP, SYSCALL/SYSRET, FPU/SSE context switch");
    Ok(())
}

fn cmd_ps(args: &[&str]) -> Result<(), ShellError> {
    if !args.is_empty() {
        return Err(ShellError::InvalidArgument);
    }
    terminal::write_line("  PID  STATE       NAME");
    terminal::write_line("    0  Running     kernel shell task");
    let mut found = false;
    for pid in 1..=process::MAX_PROCESSES as u32 {
        if let Some(state) = process::process_state(pid) {
            if state == ProcessState::Reaped {
                continue;
            }
            found = true;
            let state_name = match state {
                ProcessState::Prepared => "Prepared",
                ProcessState::Publishing => "Publishing",
                ProcessState::Runnable => "Runnable",
                ProcessState::Running => "Running",
                ProcessState::Exited => "Exited",
                ProcessState::Reaping => "Reaping",
                ProcessState::Reaped => "Reaped",
            };
            terminal::write_line(&format!("{:>5}  {:<11} ring3-process", pid, state_name));
        }
    }
    if !found {
        terminal::write_line("  (no Ring 3 processes alive)");
    }
    Ok(())
}

fn cmd_ls(args: &[&str]) -> Result<(), ShellError> {
    if args.len() > 1 {
        return Err(ShellError::TooManyArgs);
    }
    let path = if args.is_empty() { "." } else { args[0] };
    let (_raw, resolved) = resolve_path(path)?;
    let handle = match rootfs::with_root(|vfs| vfs.open(&resolved)) {
        None => return Err(ShellError::NoFilesystem),
        Some(Ok(handle)) => handle,
        Some(Err(error)) => return Err(error.into()),
    };
    let mut buf = [0u8; 256];
    loop {
        let result = rootfs::with_root(|vfs| vfs.read_dir(handle, &mut buf));
        match result {
            None => {
                let _ = rootfs::with_root(|vfs| vfs.close(handle));
                return Err(ShellError::NoFilesystem);
            }
            Some(Ok(0)) => break,
            Some(Ok(count)) => {
                let names = str::from_utf8(&buf[..count]).unwrap_or("");
                for name in names.split('\n') {
                    if !name.is_empty() {
                        terminal::write_line(name);
                    }
                }
            }
            Some(Err(VfsError::BufferTooSmall)) => {
                let _ = rootfs::with_root(|vfs| vfs.close(handle));
                return Err(ShellError::IoError);
            }
            Some(Err(error)) => {
                let _ = rootfs::with_root(|vfs| vfs.close(handle));
                return Err(error.into());
            }
        }
    }
    let _ = rootfs::with_root(|vfs| vfs.close(handle));
    Ok(())
}

fn cmd_pwd(_args: &[&str]) -> Result<(), ShellError> {
    let cwd = String::from(SHELL_STATE.lock().cwd_str());
    terminal::write_line(&cwd);
    Ok(())
}

fn cmd_cd(args: &[&str]) -> Result<(), ShellError> {
    if args.len() > 1 {
        return Err(ShellError::TooManyArgs);
    }
    let target = if args.is_empty() { "/" } else { args[0] };
    let (resolved, text) = resolve_path(target)?;
    if !rootfs::is_mounted() {
        return Err(ShellError::NoFilesystem);
    }
    if !is_directory(&text)? {
        return Err(ShellError::NotADirectory);
    }
    SHELL_STATE.lock().set_cwd(&resolved);
    Ok(())
}

fn cmd_mkdir(args: &[&str]) -> Result<(), ShellError> {
    if args.len() != 1 {
        return Err(ShellError::InvalidArgument);
    }
    let (_raw, path) = resolve_path(args[0])?;
    rootfs::create_sysfs2_dir(&path)?;
    Ok(())
}

fn cmd_touch(args: &[&str]) -> Result<(), ShellError> {
    if args.len() != 1 {
        return Err(ShellError::InvalidArgument);
    }
    let (_raw, path) = resolve_path(args[0])?;
    match rootfs::create_sysfs2_file(&path) {
        Ok(()) | Err(VfsError::AlreadyExists) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn cmd_cat(args: &[&str]) -> Result<(), ShellError> {
    if args.len() != 1 {
        return Err(ShellError::InvalidArgument);
    }
    let (_raw, path) = resolve_path(args[0])?;
    let handle: FileHandle = match rootfs::with_root(|vfs| vfs.open(&path)) {
        None => return Err(ShellError::NoFilesystem),
        Some(Ok(handle)) => handle,
        Some(Err(error)) => return Err(error.into()),
    };
    let mut buf = [0u8; 512];
    let mut newline = false;
    loop {
        let result = rootfs::with_root(|vfs| vfs.read(handle, &mut buf));
        match result {
            None => {
                let _ = rootfs::with_root(|vfs| vfs.close(handle));
                return Err(ShellError::NoFilesystem);
            }
            Some(Ok(0)) => break,
            Some(Ok(count)) => {
                if count > 0 {
                    newline = buf[count - 1] == b'\n';
                }
                let text = str::from_utf8(&buf[..count]).unwrap_or("");
                terminal::write_str(text);
            }
            Some(Err(error)) => {
                let _ = rootfs::with_root(|vfs| vfs.close(handle));
                return Err(error.into());
            }
        }
    }
    let _ = rootfs::with_root(|vfs| vfs.close(handle));
    if !newline {
        terminal::write_line("");
    }
    Ok(())
}

fn cmd_write(args: &[&str]) -> Result<(), ShellError> {
    if args.len() < 2 || args.len() > MAX_ARGS {
        return Err(ShellError::InvalidArgument);
    }
    let (_raw, path) = resolve_path(args[0])?;
    if !rootfs::is_mounted() {
        return Err(ShellError::NoFilesystem);
    }
    let existed = vfs_exists(&path)?;
    if existed {
        if is_directory(&path)? {
            return Err(ShellError::IsADirectory);
        }
        rootfs::truncate_sysfs2_file(&path, 0)?;
    } else {
        rootfs::create_sysfs2_file(&path)?;
    }
    let handle = match rootfs::with_root(|vfs| vfs.open(&path)) {
        None => return Err(ShellError::NoFilesystem),
        Some(Ok(handle)) => handle,
        Some(Err(error)) => return Err(error.into()),
    };
    let text = args[1..].join(" ");
    let mut total = 0usize;
    for chunk in text.as_bytes().chunks(256) {
        let count = match rootfs::write_sysfs2_file(handle, chunk) {
            Ok(count) => count,
            Err(error) => {
                let _ = rootfs::with_root(|vfs| vfs.close(handle));
                return Err(error.into());
            }
        };
        total += count;
        if count < chunk.len() {
            break;
        }
    }
    let _ = rootfs::with_root(|vfs| vfs.close(handle));
    terminal::write_line(&format!("Wrote {} bytes", total));
    Ok(())
}

fn cmd_rm(args: &[&str]) -> Result<(), ShellError> {
    if args.len() != 1 {
        return Err(ShellError::InvalidArgument);
    }
    let (_raw, path) = resolve_path(args[0])?;
    match rootfs::remove_sysfs2_file(&path) {
        Ok(()) => Ok(()),
        Err(VfsError::IsDirectory) => rootfs::remove_sysfs2_empty_dir(&path).map_err(Into::into),
        Err(error) => Err(error.into()),
    }
}

fn cmd_truncate(args: &[&str]) -> Result<(), ShellError> {
    if args.len() != 2 {
        return Err(ShellError::InvalidArgument);
    }
    let (_raw, path) = resolve_path(args[0])?;
    let size: u32 = args[1].parse().map_err(|_| ShellError::InvalidArgument)?;
    rootfs::truncate_sysfs2_file(&path, size)?;
    terminal::write_line(&format!("Truncated to {} bytes", size));
    Ok(())
}

fn cmd_echo(args: &[&str]) -> Result<(), ShellError> {
    if args.is_empty() {
        terminal::write_line("");
    } else {
        terminal::write_line(&args.join(" "));
    }
    Ok(())
}

fn drain_process_resources(_ctx: &mut ShellContext, pid: u32) -> Result<(), ShellError> {
    for _ in 0..64 {
        let reaped = crate::memory::with_frame_allocator(|alloc| {
            process::drain_reaper(scheduler::current_cpu_index(), alloc)
        })
        .map_err(|_| ShellError::IoError)?;
        if reaped != 0 || process::process_state(pid).is_none() {
            // The asynchronous reaper may win the race after the observer
            // releases its pin. A missing process slot means cleanup already
            // completed; it is not a failed synchronous reap.
            return Ok(());
        }
        scheduler::yield_now();
    }
    Err(ShellError::IoError)
}

fn cmd_run(args: &[&str], ctx: &mut ShellContext) -> Result<(), ShellError> {
    launch_user_program(args, ctx, "[run]")
}

/// Launch a program from the VFS, wait for it to terminate, then return to the
/// shell. Used by both the `run` and `exec` shell commands.
fn launch_user_program(args: &[&str], ctx: &mut ShellContext, tag: &str) -> Result<(), ShellError> {
    if args.len() != 1 {
        return Err(ShellError::InvalidArgument);
    }
    let (_raw, path) = resolve_path(args[0])?;
    if scheduler::current_task_id().is_none() {
        return Err(ShellError::LoadFailed);
    }
    // SAFETY: The kernel root page table is identity-mapped and owned by boot.
    let mut space = crate::memory::with_frame_allocator(|alloc| {
        unsafe { AddressSpace::create(alloc, ctx.kernel_root) }
    })
    .map_err(|_| ShellError::OutOfResources)?;
    // SAFETY: The ELF parser validates headers, segment bounds, alignment and W^X.
    // The loader reads the program from the VFS and never trusts on-disk data.
    let entry = match crate::memory::with_frame_allocator(|alloc| {
        unsafe { load_elf_from_path(&path, alloc, &mut space) }
    }) {
        Ok(entry) => entry,
        Err(_) => {
            // SAFETY: The fresh address space owns only the pages mapped so far.
            crate::memory::with_frame_allocator(|alloc| {
                let _ = unsafe { space.destroy(alloc) };
            });
            return Err(ShellError::LoadFailed);
        }
    };

    let stack_page = USER_BASE + USER_STACK_OFFSET;
    let stack_frame = crate::memory::with_frame_allocator(|alloc| {
        alloc.allocate_frame().ok_or(ShellError::OutOfResources)
    })?;
    if stack_frame % crate::memory::PAGE_SIZE != 0
        || stack_frame
            .checked_add(crate::memory::PAGE_SIZE)
            .is_none_or(|end| end > crate::paging::IDENTITY_MAP_BYTES)
    {
        crate::memory::with_frame_allocator(|alloc| {
            let _ = alloc.free_frame(stack_frame);
        });
        crate::memory::with_frame_allocator(|alloc| {
            let _ = unsafe { space.destroy(alloc) };
        });
        return Err(ShellError::OutOfResources);
    }
    // SAFETY: The frame was just allocated and is identity-mapped.
    unsafe {
        core::ptr::write_bytes(stack_frame as *mut u8, 0, crate::memory::PAGE_SIZE as usize);
    }
    if crate::memory::with_frame_allocator(|alloc| {
            unsafe {
                space.map_user_page(
                    alloc,
                    stack_page,
                    stack_frame,
                    UserPagePermissions::ReadWriteNoExecute,
                )
            }
        })
        .is_err()
    {
        crate::memory::with_frame_allocator(|alloc| {
            let _ = alloc.free_frame(stack_frame);
        });
        crate::memory::with_frame_allocator(|alloc| {
            let _ = unsafe { space.destroy(alloc) };
        });
        return Err(ShellError::OutOfResources);
    }
    let stack_top = stack_page + crate::memory::PAGE_SIZE - 16;

    let (pid, handle) = process::create_process_with_task(
        0,
        space,
        entry,
        stack_top,
        ProcessFileTable::new(),
    )
    .map_err(|_| ShellError::OutOfResources)?;
    let saved_rsp = process::prepare_process_thread(pid, handle).map_err(|_| {
        let _ = process::cancel_process_task(pid);
        ShellError::OutOfResources
    })?;
    // Pin the process before publication: once Ring 3 can run, its exit path
    // may enqueue it for asynchronous reaping before this shell observer reads
    // the exit status. The pin keeps the process record and exit code alive.
    let process_pin = process::pin_process(pid).ok_or(ShellError::LoadFailed)?;
    // Print the start message before the new task can be scheduled so the
    // Ring 3 output never interleaves with the shell announcement.
    terminal::write_line(&format!("{} started {} (pid {})", tag, path, pid));
    if process::publish_process_task(pid, saved_rsp).is_err() {
        drop(process_pin);
        let _ = process::cancel_process_task(pid);
        return Err(ShellError::OutOfResources);
    }
    loop {
        match process::process_state(pid) {
            Some(ProcessState::Exited) | Some(ProcessState::Reaping) => break,
            Some(_) => scheduler::yield_now(),
            None => {
                drop(process_pin);
                return Err(ShellError::LoadFailed);
            }
        }
    }
    let status = process::process_exit_code(pid).unwrap_or(1);
    drop(process_pin);
    drain_process_resources(ctx, pid)?;
    terminal::write_line(&format!("{} exited with status {}", tag, status));
    Ok(())
}

/// Shell builtin: load and run an ELF program from the disk, then return to the
/// shell once it terminates. Usage: `exec /bin/hello.elf`
fn cmd_exec(args: &[&str], ctx: &mut ShellContext) -> Result<(), ShellError> {
    launch_user_program(args, ctx, "[exec]")
}

fn cmd_reboot(_args: &[&str]) -> Result<(), ShellError> {
    terminal::write_line("Rebooting...");
    // SAFETY: Port 0xCF9 is the standard x86 reset control register on QEMU/q35.
    unsafe {
        crate::console::outb(0xCF9, 0x06);
    }
    let mut spin = 0u64;
    loop {
        spin = spin.wrapping_add(1);
        core::hint::spin_loop();
        if spin == 0 {
            // Fallback: triple fault through a null IDT.
            unsafe {
                core::arch::asm!("cli; xor eax, eax; lidt [rax]; int 3", options(noreturn));
            }
        }
    }
}

fn parse_command(line: &str) -> Result<Vec<String>, ShellError> {
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escape = false;
    let mut has_token = false;

    for ch in line.chars() {
        if escape {
            current.push(ch);
            escape = false;
            has_token = true;
        } else if ch == '\\' {
            escape = true;
        } else if ch == '"' {
            in_quotes = !in_quotes;
            has_token = true;
        } else if ch.is_whitespace() && !in_quotes {
            if has_token {
                if args.len() >= MAX_ARGS {
                    return Err(ShellError::TooManyArgs);
                }
                args.push(core::mem::take(&mut current));
                has_token = false;
            }
        } else {
            current.push(ch);
            has_token = true;
        }
    }
    if escape {
        current.push('\\');
    }
    if in_quotes {
        return Err(ShellError::InvalidArgument);
    }
    if has_token {
        if args.len() >= MAX_ARGS {
            return Err(ShellError::TooManyArgs);
        }
        args.push(current);
    }
    Ok(args)
}

/// Run the interactive shell forever, or return when the user types `exit`.
pub fn run_shell(ctx: &mut ShellContext) {
    terminal::set_prompt("systemes> ", TerminalColor::Green);
    terminal::write_line("SYSTEMES OS 1.0 Shell");
    terminal::write_line("Type 'help' for commands");

    loop {
        let line = terminal::read_line();
        let len = line.iter().position(|&b| b == 0).unwrap_or(line.len());
        let text = match str::from_utf8(&line[..len]) {
            Ok(text) => text,
            Err(_) => {
                terminal::write_line("error: command is not valid UTF-8");
                continue;
            }
        };
        if text.trim().is_empty() {
            continue;
        }
        let args = match parse_command(text) {
            Ok(args) => args,
            Err(error) => {
                terminal::write_line(&format!("error: {}", error.message()));
                continue;
            }
        };
        if args.is_empty() {
            continue;
        }
        let command = args[0].as_str();
        let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
        if command == "exit" {
            terminal::write_line("Leaving shell.");
            return;
        }
        let result = match command {
            "help" => cmd_help(&rest),
            "clear" => cmd_clear(&rest),
            "version" => cmd_version(&rest),
            "uptime" => cmd_uptime(&rest),
            "meminfo" => cmd_meminfo(&rest, ctx),
            "cpuinfo" => cmd_cpuinfo(&rest),
            "ps" => cmd_ps(&rest),
            "ls" => cmd_ls(&rest),
            "pwd" => cmd_pwd(&rest),
            "cd" => cmd_cd(&rest),
            "mkdir" => cmd_mkdir(&rest),
            "touch" => cmd_touch(&rest),
            "cat" => cmd_cat(&rest),
            "write" => cmd_write(&rest),
            "rm" => cmd_rm(&rest),
            "truncate" => cmd_truncate(&rest),
            "echo" => cmd_echo(&rest),
            "run" => cmd_run(&rest, ctx),
            "exec" => cmd_exec(&rest, ctx),
            "reboot" => cmd_reboot(&rest),
            _ => {
                terminal::write_line(&format!("Unknown command: {}. Type 'help'.", command));
                continue;
            }
        };
        if let Err(error) = result {
            terminal::write_line(&format!("{}: error: {}", command, error.message()));
        }
    }
}

/// Report the screen console state so the boot log shows whether the GOP
/// console is present.
pub fn console_available() -> bool {
    framebuffer_console::console_is_initialized()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_and_escaped_arguments() {
        assert_eq!(parse_command("ls /home").unwrap(), alloc::vec!["ls", "/home"]);
        assert_eq!(parse_command("echo \"hello world\"").unwrap(), alloc::vec!["echo", "hello world"]);
        assert_eq!(parse_command("echo hello\\ world").unwrap(), alloc::vec!["echo", "hello world"]);
        assert!(parse_command("echo \"unterminated").is_err());
    }

    #[test]
    fn resolves_relative_and_dotdot_paths() {
        let mut state = ShellState::new();
        let path = state.resolve("docs/readme.txt").unwrap();
        assert_eq!(&path[..16], b"/docs/readme.txt");
        state.set_cwd(b"/docs");
        let path = state.resolve("../hello.txt").unwrap();
        assert_eq!(str::from_utf8(&path[..10]).unwrap(), "/hello.txt");
    }
}
