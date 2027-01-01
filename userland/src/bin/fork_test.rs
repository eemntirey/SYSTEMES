#![no_std]
#![no_main]

//! Phase F multiprocess validation: heap lifecycle, allocation failure
//! scenarios, fork with memory load, data isolation, multiple children,
//! any-child wait, exactly-once status consumption and user-crash cleanup.

use core::panic::PanicInfo;

use systemes_userland::{
    brk, exit, fork, mmap, munmap, print, print_u64, waitpid, waitpid_any, MAP_ANONYMOUS,
    PROT_EXEC, PROT_READ, PROT_WRITE, USER_HEAP_BASE, USER_HEAP_CEILING,
};

const PAGE_SIZE: u64 = 4096;
/// Truncated `USER_FAULT_EXIT_STATUS` recorded by the kernel for a child
/// terminated by a Ring 3 page fault.
const FAULT_EXIT_STATUS: u64 = 0x7FA0_1701;
const EINVAL: i64 = -22;
const ENOMEM: i64 = -12;
const ECHILD: i64 = -10;

static mut SHARED_VALUE: u64 = 0x1122_3344;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    systemes_userland::exit(101)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    print("fork_test: start\r\n");
    let mut failures = 0u64;

    // --- 1. Heap lifecycle: query, grow, write, shrink, regrow ---
    let brk0 = brk(0);
    if brk0 != USER_HEAP_BASE as i64 {
        failures += 1;
        print("fork_test: FAIL brk_base\r\n");
    }
    let grown = brk(USER_HEAP_BASE + 2 * PAGE_SIZE);
    if grown != (USER_HEAP_BASE + 2 * PAGE_SIZE) as i64 {
        failures += 1;
        print("fork_test: FAIL brk_grow\r\n");
    }
    unsafe { core::ptr::write_volatile(USER_HEAP_BASE as *mut u64, 0xDEAD_BEEF); }
    let shrunk = brk(USER_HEAP_BASE);
    if shrunk != USER_HEAP_BASE as i64 {
        failures += 1;
        print("fork_test: FAIL brk_shrink\r\n");
    }
    let regrown = brk(USER_HEAP_BASE + 2 * PAGE_SIZE);
    if regrown != (USER_HEAP_BASE + 2 * PAGE_SIZE) as i64 {
        failures += 1;
        print("fork_test: FAIL brk_regrow\r\n");
    }
    // Fresh heap pages are zeroed: the shrunk-away write must be gone.
    let heap_val = unsafe { core::ptr::read_volatile(USER_HEAP_BASE as *const u64) };
    if heap_val != 0 {
        failures += 1;
        print("fork_test: FAIL heap_zeroed\r\n");
    }

    // --- 2. Failure scenarios ---
    // W^X rejection.
    let wx = mmap(0, PAGE_SIZE, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_ANONYMOUS, 0, 0);
    if wx != EINVAL {
        failures += 1;
        print("fork_test: FAIL mmap_wx\r\n");
    }
    // Zero length.
    let zero = mmap(0, 0, PROT_READ, MAP_ANONYMOUS, 0, 0);
    if zero != EINVAL {
        failures += 1;
        print("fork_test: FAIL mmap_zero\r\n");
    }
    // Unaligned munmap.
    let badmunmap = munmap(USER_HEAP_BASE + 1, PAGE_SIZE);
    if badmunmap != EINVAL {
        failures += 1;
        print("fork_test: FAIL munmap_unaligned\r\n");
    }
    // brk below the heap base and above the ceiling.
    let below = brk(USER_HEAP_BASE - PAGE_SIZE);
    if below != EINVAL {
        failures += 1;
        print("fork_test: FAIL brk_below\r\n");
    }
    let above = brk(USER_HEAP_CEILING + PAGE_SIZE);
    if above != ENOMEM {
        failures += 1;
        print("fork_test: FAIL brk_above\r\n");
    }
    // Double munmap of the same range: both calls succeed (no double-free).
    let double = mmap(0, PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS, 0, 0);
    if double > 0 {
        let first = munmap(double as u64, PAGE_SIZE);
        let second = munmap(double as u64, PAGE_SIZE);
        if first != 0 || second != 0 {
            failures += 1;
            print("fork_test: FAIL double_munmap\r\n");
        }
    } else {
        failures += 1;
        print("fork_test: FAIL mmap_for_double\r\n");
    }

    // --- 3. Fork under memory load + data isolation ---
    let region = mmap(0, 4 * PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS, 0, 0);
    if region <= 0 {
        failures += 1;
        print("fork_test: FAIL mmap_region\r\n");
    } else {
        for index in 0..4u64 {
            unsafe {
                core::ptr::write_volatile(
                    (region as *mut u8).add(index as usize * PAGE_SIZE as usize),
                    0xC0 + index as u8,
                );
            }
        }
        unsafe { SHARED_VALUE = 0x1122_3344; }
        let pid = fork();
        if pid == 0 {
            // Child: the inherited region and the shared value must match.
            let mut ok = true;
            for index in 0..4u64 {
                if unsafe {
                    core::ptr::read_volatile(
                        (region as *const u8).add(index as usize * PAGE_SIZE as usize),
                    )
                } != 0xC0 + index as u8
                {
                    ok = false;
                }
            }
            if unsafe { SHARED_VALUE } != 0x1122_3344 {
                ok = false;
            }
            // The child's writes stay private.
            unsafe {
                SHARED_VALUE = 0xBAD;
                core::ptr::write_volatile(region as *mut u8, 0xFF);
            }
            print("fork_test: child_inherit_ok=");
            print_u64(ok as u64);
            print("\r\n");
            exit(if ok { 21 } else { 22 });
        } else if pid > 0 {
            let mut status = 0u64;
            let wpid = waitpid(pid as u64, &mut status, 0);
            if wpid != pid || status != 21 {
                failures += 1;
                print("fork_test: FAIL child_inherit\r\n");
            }
            // The parent's own copies are untouched by the child.
            let mut ok = true;
            for index in 0..4u64 {
                if unsafe {
                    core::ptr::read_volatile(
                        (region as *const u8).add(index as usize * PAGE_SIZE as usize),
                    )
                } != 0xC0 + index as u8
                {
                    ok = false;
                }
            }
            if unsafe { SHARED_VALUE } != 0x1122_3344 {
                ok = false;
            }
            if !ok {
                failures += 1;
                print("fork_test: FAIL parent_isolation\r\n");
            }
            let _ = munmap(region as u64, 4 * PAGE_SIZE);
        } else {
            failures += 1;
            print("fork_test: FAIL fork_load\r\n");
        }
    }

    // --- 4. Specific child: status collection, then exactly-once ---
    let specific = fork();
    if specific == 0 {
        print("fork_test: specific_child\r\n");
        exit(7);
    } else if specific > 0 {
        let mut status = 0u64;
        let first = waitpid(specific as u64, &mut status, 0);
        if first != specific || status != 7 {
            failures += 1;
            print("fork_test: FAIL specific_wait\r\n");
        }
        let second = waitpid(specific as u64, &mut status, 0);
        if second != ECHILD {
            failures += 1;
            print("fork_test: FAIL exactly_once\r\n");
        }
    } else {
        failures += 1;
        print("fork_test: FAIL fork_specific\r\n");
    }

    // --- 5. Multiple children + any-child wait ---
    let mut spawned = 0u64;
    for index in 0..3u64 {
        let pid = fork();
        if pid == 0 {
            print("fork_test: batch_child\r\n");
            exit(30 + index);
        } else if pid > 0 {
            spawned += 1;
        } else {
            failures += 1;
            print("fork_test: FAIL fork_batch\r\n");
        }
    }
    if spawned == 3 {
        let mut sum = 0u64;
        for _ in 0..3 {
            let mut status = 0u64;
            let wpid = waitpid_any(&mut status);
            if wpid <= 0 {
                failures += 1;
                print("fork_test: FAIL wait_any\r\n");
                break;
            }
            sum += status;
        }
        if sum != 30 + 31 + 32 {
            failures += 1;
            print("fork_test: FAIL batch_statuses\r\n");
        }
        // No children remain: any-child wait reports ECHILD.
        let mut status = 0u64;
        if waitpid_any(&mut status) != ECHILD {
            failures += 1;
            print("fork_test: FAIL echild_any\r\n");
        }
    }

    // --- 6. Waiting for a never-existing child ---
    let mut status = 0u64;
    if waitpid(9999, &mut status, 0) != ECHILD {
        failures += 1;
        print("fork_test: FAIL echild_missing\r\n");
    }

    // --- 7. Faulting child: kernel cleanup + fault status collection ---
    let faulty = fork();
    if faulty == 0 {
        print("fork_test: faulting_child\r\n");
        // Touch an unmapped user address just below USER_BASE: Ring 3 page fault, terminal exit.
        const PAGE_SIZE: u64 = 4096;
        let fault_addr = (systemes_userland::USER_BASE - PAGE_SIZE) as *mut u8;
        unsafe { core::ptr::write_volatile(fault_addr, 1); }
        exit(0); // unreachable
    } else if faulty > 0 {
        let mut status = 0u64;
        let wpid = waitpid(faulty as u64, &mut status, 0);
        if wpid != faulty || status != FAULT_EXIT_STATUS {
            failures += 1;
            print("fork_test: FAIL fault_child status=");
            print_u64(status);
            print("\r\n");
        }
    } else {
        failures += 1;
        print("fork_test: FAIL fork_fault\r\n");
    }

    print("fork_test: failures=");
    print_u64(failures);
    print("\r\n");
    if failures == 0 {
        print("fork_test: PASS\r\n");
        exit(0);
    }
    print("fork_test: FAIL\r\n");
    exit(1);
}