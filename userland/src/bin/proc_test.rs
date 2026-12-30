#![no_std]
#![no_main]

use core::panic::PanicInfo;

use systemes_userland::{brk, exit, fork, mmap, munmap, print, print_u64, waitpid};

const PAGE_SIZE: u64 = 4096;
const PROT_READ: u64 = 0x1;
const PROT_WRITE: u64 = 0x2;
const PROT_EXEC: u64 = 0x4;
const MAP_ANONYMOUS: u64 = 0x20;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    systemes_userland::exit(101)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    print("proc_test: start\r\n");

    // --- Memory: brk query ---
    let brk0 = brk(0);
    print("proc_test: brk(0)=");
    print_u64(brk0 as u64);
    print("\r\n");

    // --- Memory: mmap + write + read ---
    let addr = mmap(0, PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS, 0, 0);
    print("proc_test: mmap=");
    print_u64(addr as u64);
    print("\r\n");
    if addr > 0 {
        unsafe { core::ptr::write_bytes(addr as *mut u8, 0xAA, PAGE_SIZE as usize) };
        let read_back = unsafe { core::ptr::read_volatile(addr as *const u8) };
        print("proc_test: memval=");
        print_u64(read_back as u64);
        print("\r\n");
    }

    // --- Memory: W^X rejection (PROT_WRITE | PROT_EXEC) ---
    let wx = mmap(0, PAGE_SIZE, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_ANONYMOUS, 0, 0);
    print("proc_test: mmap_wx=");
    print_u64(wx as u64);
    print("\r\n");

    // --- Memory: munmap ---
    if addr > 0 {
        let rc = munmap(addr as u64, PAGE_SIZE);
        print("proc_test: munmap=");
        print_u64(rc as u64);
        print("\r\n");
    }

    // --- Memory: brk grow ---
    let grown = brk(brk0 as u64 + PAGE_SIZE);
    print("proc_test: brk_grow=");
    print_u64(grown as u64);
    print("\r\n");

    // --- Process: fork ---
    print("proc_test: fork\r\n");
    let pid = fork();
    print("proc_test: fork_ret=");
    print_u64(pid as u64);
    print("\r\n");

    if pid == 0 {
        // Child: inherits the parent's mapping, modifies its own private copy,
        // then exits with status 42.
        print("proc_test: child\r\n");
        let caddr = mmap(0, PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS, 0, 0);
        if caddr > 0 {
            let before = unsafe { core::ptr::read_volatile(caddr as *const u8) };
            print("proc_test: child_inherited=");
            print_u64(before as u64);
            print("\r\n");
            unsafe { core::ptr::write_bytes(caddr as *mut u8, 0xBB, PAGE_SIZE as usize) };
            let after = unsafe { core::ptr::read_volatile(caddr as *const u8) };
            print("proc_test: child_modified=");
            print_u64(after as u64);
            print("\r\n");
        }
        print("proc_test: child_exit\r\n");
        exit(42);
    } else if pid > 0 {
        // Parent: wait for the child and collect its status.
        let mut status: u64 = 0;
        let wpid = waitpid(pid as u64, &mut status, 0);
        print("proc_test: waitpid=");
        print_u64(wpid as u64);
        print(" status=");
        print_u64(status);
        print("\r\n");

        // Parent's own mapping must be unchanged (data isolation).
        let paddr = mmap(0, PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS, 0, 0);
        if paddr > 0 {
            let pval = unsafe { core::ptr::read_volatile(paddr as *const u8) };
            print("proc_test: parent_iso=");
            print_u64(pval as u64);
            print("\r\n");
            let _ = munmap(paddr as u64, PAGE_SIZE);
        }

        // waitpid on an already-reaped / unknown child -> ECHILD.
        let bad = waitpid(pid as u64, &mut status, 0);
        print("proc_test: waitpid_again=");
        print_u64(bad as u64);
        print("\r\n");

        print("proc_test: parent_done\r\n");
        exit(0);
    } else {
        print("proc_test: fork_failed\r\n");
        exit(1);
    }
}
