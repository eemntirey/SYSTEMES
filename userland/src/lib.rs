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
