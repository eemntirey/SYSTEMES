//! Tiny SYSTEMES userland runtime: raw SYSCALL wrappers for ABI v1.
#![no_std]

use core::arch::asm;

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

/// Memory-protection flags for `mmap`. `PROT_WRITE | PROT_EXEC` is rejected by
/// the kernel (W^X).
pub const PROT_READ: u64 = 0x1;
pub const PROT_WRITE: u64 = 0x2;
pub const PROT_EXEC: u64 = 0x4;

/// Mapping flags for `mmap`. Only anonymous mappings are supported.
pub const MAP_ANONYMOUS: u64 = 0x20;

/// First user virtual address (PML4 slot 1), matching the kernel layout.
pub const USER_BASE: u64 = 1 << 39;
/// Lower bound of the `brk` heap region (kernel-enforced).
pub const USER_HEAP_BASE: u64 = USER_BASE + 0x20_0000;
/// Exclusive upper bound of the `brk` heap region (kernel-enforced).
pub const USER_HEAP_CEILING: u64 = USER_BASE + 0x100_0000;

/// Sentinel pid selecting "any child" in `waitpid`.
pub const WAIT_ANY: u64 = u64::MAX;

#[inline(always)]
pub unsafe fn syscall3(number: u64, a1: u64, a2: u64, a3: u64) -> i64 {
    let result: i64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number as i64 => result,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    result
}

#[inline(always)]
pub unsafe fn syscall0(number: u64) -> i64 {
    let result: i64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number as i64 => result,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    result
}

#[inline(always)]
pub unsafe fn syscall6(number: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64) -> i64 {
    let result: i64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number as i64 => result,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            in("r10") a4,
            in("r8") a5,
            in("r9") a6,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    result
}

pub fn write(fd: u64, bytes: &[u8]) -> i64 {
    unsafe { syscall3(SYS_WRITE, fd, bytes.as_ptr() as u64, bytes.len() as u64) }
}

pub fn read(fd: u64, buffer: &mut [u8]) -> i64 {
    unsafe { syscall3(SYS_READ, fd, buffer.as_mut_ptr() as u64, buffer.len() as u64) }
}

pub fn exit(status: u64) -> ! {
    unsafe {
        syscall3(SYS_EXIT, status, 0, 0);
    }
    loop {
        core::hint::spin_loop();
    }
}

pub fn uptime() -> u64 {
    unsafe { syscall3(SYS_UPTIME, 0, 0, 0) as u64 }
}

pub fn api_version() -> u64 {
    unsafe { syscall3(SYS_GET_API_VERSION, 0, 0, 0) as u64 }
}

pub fn open(path: &[u8]) -> i64 {
    unsafe { syscall3(SYS_OPEN, path.as_ptr() as u64, path.len() as u64, 0) }
}

pub fn create(path: &[u8]) -> i64 {
    unsafe { syscall3(SYS_CREATE, path.as_ptr() as u64, path.len() as u64, 0) }
}

pub fn mkdir(path: &[u8]) -> i64 {
    unsafe { syscall3(SYS_MKDIR, path.as_ptr() as u64, path.len() as u64, 0) }
}

pub fn unlink(path: &[u8]) -> i64 {
    unsafe { syscall3(SYS_UNLINK, path.as_ptr() as u64, path.len() as u64, 0) }
}

pub fn rmdir(path: &[u8]) -> i64 {
    unsafe { syscall3(SYS_RMDIR, path.as_ptr() as u64, path.len() as u64, 0) }
}

pub fn truncate(path: &[u8], size: u32) -> i64 {
    unsafe { syscall3(SYS_TRUNCATE, path.as_ptr() as u64, path.len() as u64, size as u64) }
}

/// Replace the current process image with the ELF at `path`. On success this
/// never returns: the new program starts at its ELF entry point. On failure a
/// negative errno is returned in `RAX`.
pub fn exec(path: &[u8]) -> i64 {
    unsafe { syscall3(SYS_EXEC, path.as_ptr() as u64, path.len() as u64, 0) }
}

/// Create an anonymous, page-aligned user mapping. Returns the mapped virtual
/// address, or a negative errno.
pub fn mmap(addr: u64, length: u64, prot: u64, flags: u64, fd: u64, offset: u64) -> i64 {
    unsafe { syscall6(SYS_MMAP, addr, length, prot, flags, fd, offset) }
}

/// Unmap the pages overlapping `[addr, addr + length)`. Returns `0` on
/// success, or a negative errno.
pub fn munmap(addr: u64, length: u64) -> i64 {
    unsafe { syscall3(SYS_MUNMAP, addr, length, 0) }
}

/// Establish or query the program break. With `addr == 0` returns the current
/// break; otherwise sets it to `addr` and returns the new break, or a negative
/// errno.
pub fn brk(addr: u64) -> i64 {
    unsafe { syscall3(SYS_BRK, addr, 0, 0) }
}

/// Create a child process as a copy of the caller. Returns the child's PID to
/// the parent and `0` to the child, or a negative errno.
pub fn fork() -> i64 {
    unsafe { syscall0(SYS_FORK) }
}

/// Wait for child `pid` to terminate and write its exit status to `*status`.
/// Returns the child's PID, or a negative errno.
pub fn waitpid(pid: u64, status: *mut u64, options: u64) -> i64 {
    unsafe { syscall3(SYS_WAITPID, pid, status as u64, options) }
}

/// Wait for any child of the caller to terminate. Returns the child's pid and
/// writes its exit status to `*status`, or a negative errno.
pub fn waitpid_any(status: *mut u64) -> i64 {
    waitpid(WAIT_ANY, status, 0)
}

/// Yield the CPU to another runnable task. Returns `0` on success.
pub fn yield_() -> i64 {
    unsafe { syscall0(SYS_YIELD) }
}

/// Create a new thread in the calling process. `entry` is the user-mode entry
/// point and `stack` is a page-aligned user virtual address for the new stack
/// (pass 0 to let the kernel allocate a stack). Returns the child's TID to the
/// parent and `0` to the child, or a negative errno. The child shares the
/// parent's address space and gets its own stack.
pub fn clone(entry: u64, stack: u64) -> i64 {
    unsafe { syscall6(SYS_CLONE, entry, stack, 0, 0, 0, 0) }
}

/// Wait for a thread in the same process to terminate and collect its exit code.
/// `tid` is the target thread ID. `status` is an optional pointer to store the
/// exit code (pass a null pointer to ignore). Returns 0 on success, or a negative errno.
/// Errors: EINVAL (self-join, invalid TID), ECHILD (TID not found), EDEADLK (double join).
pub fn join(tid: u64, status: *mut u32) -> i64 {
    unsafe { syscall3(SYS_JOIN, tid, status as u64, 0) }
}

pub fn close(fd: i64) -> i64 {
    unsafe { syscall3(SYS_CLOSE, fd as u64, 0, 0) }
}

pub fn readdir_fd(fd: i64, buffer: &mut [u8]) -> i64 {
    unsafe { syscall3(SYS_READDIR, fd as u64, buffer.as_mut_ptr() as u64, buffer.len() as u64) }
}

pub fn print(text: &str) {
    let _ = write(1, text.as_bytes());
}

pub fn print_hex(value: u64) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = [0u8; 18];
    out[0] = b'0';
    out[1] = b'x';
    for index in 0..16 {
        out[2 + index] = DIGITS[((value >> (60 - index * 4)) & 0xF) as usize];
    }
    let _ = write(1, &out);
}

pub fn print_u64(mut value: u64) {
    let mut out = [0u8; 20];
    let mut index = out.len();
    loop {
        index -= 1;
        out[index] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    let _ = write(1, &out[index..]);
}
