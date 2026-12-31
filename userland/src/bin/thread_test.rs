#![no_std]
#![no_main]

//! Phase H thread validation: SYS_CLONE (syscall 20) creates a new thread in
//! the calling process. Two threads execute concurrently, share memory, use
//! distinct stacks, and terminate independently.

use core::panic::PanicInfo;

use systemes_userland::{clone, exit, mmap, print, print_u64, yield_, USER_BASE};
use systemes_userland::{PROT_READ, PROT_WRITE, MAP_ANONYMOUS};

const PAGE_SIZE: u64 = 4096;
const STACK_PAGES: u64 = 1;

const EINVAL: i64 = -22;

static mut THREAD1_RESULT: u64 = 0;
static mut THREAD2_RESULT: u64 = 0;
static mut BOTH_SEEN: u64 = 0;

extern "C" fn thread1_entry() {
    print("thread1: running\r\n");
    // Write to shared slot to prove execution.
    unsafe { THREAD1_RESULT = 21; }
    // Also increment the shared flag (both threads write distinct bits).
    unsafe {
        let v = core::ptr::read_volatile(&BOTH_SEEN as *const u64);
        core::ptr::write_volatile(&mut BOTH_SEEN as *mut u64, v | 1);
    }
    print("thread1: exiting\r\n");
    exit(21);
}

extern "C" fn thread2_entry() {
    print("thread2: running\r\n");
    unsafe { THREAD2_RESULT = 22; }
    unsafe {
        let v = core::ptr::read_volatile(&BOTH_SEEN as *const u64);
        core::ptr::write_volatile(&mut BOTH_SEEN as *mut u64, v | 2);
    }
    print("thread2: exiting\r\n");
    exit(22);
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    systemes_userland::exit(101)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    print("thread_test: start\r\n");
    let mut failures = 0u64;

    // --- Test 1: Reject unaligned stack address ---
    let bad = clone(thread1_entry as u64, USER_BASE + 1);
    if bad != EINVAL {
        failures += 1;
        print("thread_test: FAIL clone_unaligned_stack (got ");
        print_u64(bad as u64);
        print(")\r\n");
    } else {
        print("thread_test: PASS clone_unaligned_stack\r\n");
    }

    // --- Test 2: Reject stack outside user window ---
    let bad2 = clone(thread1_entry as u64, USER_BASE - PAGE_SIZE);
    if bad2 != EINVAL {
        failures += 1;
        print("thread_test: FAIL clone_stack_outside_user\r\n");
    } else {
        print("thread_test: PASS clone_stack_outside_user\r\n");
    }

    // --- Test 3: Create two threads with distinct stacks ---
    let stack1_base = mmap(0, PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS, 0, 0);
    if stack1_base <= 0 {
        failures += 1;
        print("thread_test: FAIL mmap_stack1\r\n");
        exit(1);
    }
    let stack2_base = mmap(0, PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS, 0, 0);
    if stack2_base <= 0 {
        failures += 1;
        print("thread_test: FAIL mmap_stack2\r\n");
        exit(1);
    }

    let tid1 = clone(thread1_entry as u64, stack1_base as u64);
    if tid1 <= 0 {
        failures += 1;
        print("thread_test: FAIL clone_thread1\r\n");
        exit(1);
    }
    print("thread_test: tid1=");
    print_u64(tid1 as u64);
    print("\r\n");

    let tid2 = clone(thread2_entry as u64, stack2_base as u64);
    if tid2 <= 0 {
        failures += 1;
        print("thread_test: FAIL clone_thread2\r\n");
        exit(1);
    }
    print("thread_test: tid2=");
    print_u64(tid2 as u64);
    print("\r\n");

    // --- Test 4: Wait for both threads (preemption via yield) ---
    let mut waited = 0u64;
    loop {
        if unsafe { THREAD1_RESULT != 0 && THREAD2_RESULT != 0 } {
            break;
        }
        waited += 1;
        if waited % 50000 == 0 {
            let _ = yield_();
        }
        if waited > 5_000_000 {
            failures += 1;
            print("thread_test: FAIL timeout_waiting_threads\r\n");
            exit(1);
        }
    }

    // --- Test 5: Verify shared memory and distinct execution ---
    if unsafe { THREAD1_RESULT != 21 } {
        failures += 1;
        print("thread_test: FAIL thread1_result (got ");
        print_u64(unsafe { THREAD1_RESULT });
        print(")\r\n");
    } else {
        print("thread_test: PASS thread1_result\r\n");
    }
    if unsafe { THREAD2_RESULT != 22 } {
        failures += 1;
        print("thread_test: FAIL thread2_result (got ");
        print_u64(unsafe { THREAD2_RESULT });
        print(")\r\n");
    } else {
        print("thread_test: PASS thread2_result\r\n");
    }
    if unsafe { BOTH_SEEN != 3 } {
        failures += 1;
        print("thread_test: FAIL both_seen (got ");
        print_u64(unsafe { BOTH_SEEN });
        print(")\r\n");
    } else {
        print("thread_test: PASS both_seen\r\n");
    }

    // --- Test 6: TIDs are distinct and non-zero ---
    if tid1 == tid2 {
        failures += 1;
        print("thread_test: FAIL tids_equal\r\n");
    }
    if tid1 == 0 || tid2 == 0 {
        failures += 1;
        print("thread_test: FAIL tid_zero\r\n");
    }

    // --- Test 7: Parent continues after thread termination ---
    print("thread_test: parent_continuing\r\n");

    print("thread_test: failures=");
    print_u64(failures);
    print("\r\n");
    if failures == 0 {
        print("thread_test: PASS\r\n");
        exit(0);
    }
    print("thread_test: FAIL\r\n");
    exit(1);
}
