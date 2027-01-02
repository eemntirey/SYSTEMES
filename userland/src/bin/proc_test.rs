#![no_std]
#![no_main]

use core::panic::PanicInfo;

use systemes_userland::{
    brk, exit, fork, mmap, munmap, print, print_u64, waitpid, MAP_ANONYMOUS,
    PROT_EXEC, PROT_READ, PROT_WRITE, USER_HEAP_BASE,
};

const PAGE_SIZE: u64 = 4096;
const EINVAL: i64 = -22;
const ECHILD: i64 = -10;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    systemes_userland::exit(101)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    print("proc_test: start\r\n");
    let mut failures = 0u64;

    // brk query and growth.
    let brk0 = brk(0);
    if brk0 != USER_HEAP_BASE as i64 {
        failures += 1;
        print("proc_test: FAIL brk_query\r\n");
    }
    let grown = brk(USER_HEAP_BASE + PAGE_SIZE);
    if grown != (USER_HEAP_BASE + PAGE_SIZE) as i64 {
        failures += 1;
        print("proc_test: FAIL brk_grow\r\n");
    }

    // mmap, user read/write, and W^X enforcement.
    let addr = mmap(0, PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS, 0, 0);
    if addr <= 0 {
        failures += 1;
        print("proc_test: FAIL mmap\r\n");
    } else {
        unsafe { core::ptr::write_bytes(addr as *mut u8, 0xAA, PAGE_SIZE as usize) };
        let value = unsafe { core::ptr::read_volatile(addr as *const u8) };
        if value != 0xAA {
            failures += 1;
            print("proc_test: FAIL mmap_read_write\r\n");
        }
    }

    let wx = mmap(
        0,
        PAGE_SIZE,
        PROT_READ | PROT_WRITE | PROT_EXEC,
        MAP_ANONYMOUS,
        0,
        0,
    );
    if wx != EINVAL {
        failures += 1;
        print("proc_test: FAIL mmap_wx_rejected\r\n");
    }

    // Fork must preserve the child's initial memory while isolating its writes.
    let pid = fork();
    if pid == 0 {
        if addr <= 0 {
            print("proc_test: child_no_mapping\r\n");
            exit(43);
        }
        let inherited = unsafe { core::ptr::read_volatile(addr as *const u8) };
        if inherited != 0xAA {
            print("proc_test: child_inherit_failed\r\n");
            exit(43);
        }
        unsafe { core::ptr::write_volatile(addr as *mut u8, 0xBB) };
        print("proc_test: child\r\n");
        exit(42);
    } else if pid > 0 {
        let mut status = 0u64;
        let wpid = waitpid(pid as u64, &mut status, 0);
        print("proc_test: waitpid_pid=");
        print_u64(wpid as u64);
        print(" status=");
        print_u64(status);
        print(" expected_pid=");
        print_u64(pid as u64);
        print(" expected_status=42\\r\\n");
        if wpid != pid || status != 42 {
            failures += 1;
            print("proc_test: FAIL waitpid_status\r\n");
        }

        if addr > 0 {
            let parent_value = unsafe { core::ptr::read_volatile(addr as *const u8) };
            if parent_value != 0xAA {
                failures += 1;
                print("proc_test: FAIL fork_memory_isolation\r\n");
            }
            if munmap(addr as u64, PAGE_SIZE) != 0 {
                failures += 1;
                print("proc_test: FAIL munmap\r\n");
            }
        }

        let again = waitpid(pid as u64, &mut status, 0);
        if again != ECHILD {
            failures += 1;
            print("proc_test: FAIL waitpid_reaped_child\r\n");
        }
    } else {
        failures += 1;
        print("proc_test: FAIL fork\r\n");
    }

    print("proc_test: failures=");
    print_u64(failures);
    print("\r\n");
    if failures == 0 {
        print("proc_test: PASS\r\n");
        exit(0);
    }
    print("proc_test: FAIL\r\n");
    exit(1);
}
