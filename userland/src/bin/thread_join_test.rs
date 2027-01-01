#![no_std]
#![no_main]

//! Phase WP1.3b thread validation: SYS_JOIN (syscall 21) allows a thread to wait
//! for another thread's termination and retrieve its exit code.
//!
//! All threads are created before any join, so the process does not transition
//! to Exited prematurely when a non-parent thread exits while the parent is
//! still running.

use core::panic::PanicInfo;

use systemes_userland::{clone, exit, join, print, print_u64, yield_, USER_BASE};

const EINVAL: i64 = -22;
const ECHILD: i64 = -10;
const EDEADLK: i64 = -35;

static mut THREAD1_EXIT_CODE: u64 = 0;
static mut THREAD2_EXIT_CODE: u64 = 0;
static mut THREAD3_EXIT_CODE: u64 = 0;

extern "C" fn thread1_entry() {
    print("thread1: running\r\n");
    unsafe { THREAD1_EXIT_CODE = 42; }
    print("thread1: exiting with code 42\r\n");
    exit(42);
}

extern "C" fn thread2_entry() {
    print("thread2: running\r\n");
    unsafe { THREAD2_EXIT_CODE = 43; }
    print("thread2: exiting with code 43\r\n");
    exit(43);
}

extern "C" fn thread3_entry() {
    print("thread3: running\r\n");
    unsafe { THREAD3_EXIT_CODE = 44; }
    print("thread3: exiting with code 44\r\n");
    exit(44);
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    systemes_userland::exit(101)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    print("thread_join_test: start\r\n");
    let mut failures = 0u64;

    // --- Test 1: Reject self-join ---
    let self_join = join(1, core::ptr::null_mut());
    if self_join != EINVAL {
        failures += 1;
        print("thread_join_test: FAIL reject_self_join (got ");
        print_u64(self_join as u64);
        print(" expected EINVAL)\r\n");
    } else {
        print("thread_join_test: PASS reject_self_join\r\n");
    }

    // --- Test 2: Reject invalid TID (0) ---
    let bad_tid = join(0, core::ptr::null_mut());
    if bad_tid != EINVAL {
        failures += 1;
        print("thread_join_test: FAIL reject_tid_zero (got ");
        print_u64(bad_tid as u64);
        print(" expected EINVAL)\r\n");
    } else {
        print("thread_join_test: PASS reject_tid_zero\r\n");
    }

    // --- Test 3: Reject non-existent TID ---
    let bad_tid = join(9999, core::ptr::null_mut());
    if bad_tid != ECHILD {
        failures += 1;
        print("thread_join_test: FAIL reject_nonexistent_tid (got ");
        print_u64(bad_tid as u64);
        print(" expected ECHILD)\r\n");
    } else {
        print("thread_join_test: PASS reject_nonexistent_tid\r\n");
    }

    // --- Test 4: Create three threads with kernel-allocated stacks ---
    // All threads are created before any join, so the process stays Running
    // while the parent joins each one individually.
    let tid1 = clone(thread1_entry as u64, 0);
    if tid1 <= 0 {
        failures += 1;
        print("thread_join_test: FAIL clone_thread1\r\n");
        exit(1);
    }
    print("thread_join_test: tid1=");
    print_u64(tid1 as u64);
    print("\r\n");

    let tid2 = clone(thread2_entry as u64, 0);
    if tid2 <= 0 {
        failures += 1;
        print("thread_join_test: FAIL clone_thread2\r\n");
        exit(1);
    }
    print("thread_join_test: tid2=");
    print_u64(tid2 as u64);
    print("\r\n");

    let tid3 = clone(thread3_entry as u64, 0);
    if tid3 <= 0 {
        failures += 1;
        print("thread_join_test: FAIL clone_thread3\r\n");
        exit(1);
    }
    print("thread_join_test: tid3=");
    print_u64(tid3 as u64);
    print("\r\n");

    // --- Test 5: Join thread1 and retrieve exit code ---
    let mut status1: u32 = 0;
    let join1 = join(tid1 as u64, &mut status1 as *mut u32);
    if join1 != 0 {
        failures += 1;
        print("thread_join_test: FAIL join_thread1 (got ");
        print_u64(join1 as u64);
        print(")\r\n");
    } else if status1 != 42 {
        failures += 1;
        print("thread_join_test: FAIL join_thread1_status (got ");
        print_u64(status1 as u64);
        print(" expected 42)\r\n");
    } else {
        print("thread_join_test: PASS join_thread1 status=42\r\n");
    }

    // --- Test 6: Join thread2 and retrieve exit code ---
    let mut status2: u32 = 0;
    let join2 = join(tid2 as u64, &mut status2 as *mut u32);
    if join2 != 0 {
        failures += 1;
        print("thread_join_test: FAIL join_thread2 (got ");
        print_u64(join2 as u64);
        print(")\r\n");
    } else if status2 != 43 {
        failures += 1;
        print("thread_join_test: FAIL join_thread2_status (got ");
        print_u64(status2 as u64);
        print(" expected 43)\r\n");
    } else {
        print("thread_join_test: PASS join_thread2 status=43\r\n");
    }

    // --- Test 7: Join thread3 and retrieve exit code ---
    let mut status3: u32 = 0;
    let join3 = join(tid3 as u64, &mut status3 as *mut u32);
    if join3 != 0 {
        failures += 1;
        print("thread_join_test: FAIL join_thread3 (got ");
        print_u64(join3 as u64);
        print(")\r\n");
    } else if status3 != 44 {
        failures += 1;
        print("thread_join_test: FAIL join_thread3_status (got ");
        print_u64(status3 as u64);
        print(" expected 44)\r\n");
    } else {
        print("thread_join_test: PASS join_thread3 status=44\r\n");
    }

    // --- Test 8: Double join on thread1 should fail with EDEADLK ---
    let mut status4: u32 = 0;
    let join4 = join(tid1 as u64, &mut status4 as *mut u32);
    if join4 != EDEADLK {
        failures += 1;
        print("thread_join_test: FAIL double_join_thread1 (got ");
        print_u64(join4 as u64);
        print(" expected EDEADLK)\r\n");
    } else {
        print("thread_join_test: PASS double_join_thread1 rejected\r\n");
    }

    // --- Test 9: Double join on thread2 should fail with EDEADLK ---
    let mut status5: u32 = 0;
    let join5 = join(tid2 as u64, &mut status5 as *mut u32);
    if join5 != EDEADLK {
        failures += 1;
        print("thread_join_test: FAIL double_join_thread2 (got ");
        print_u64(join5 as u64);
        print(" expected EDEADLK)\r\n");
    } else {
        print("thread_join_test: PASS double_join_thread2 rejected\r\n");
    }

    // --- Test 10: Double join on thread3 should fail with EDEADLK ---
    let mut status6: u32 = 0;
    let join6 = join(tid3 as u64, &mut status6 as *mut u32);
    if join6 != EDEADLK {
        failures += 1;
        print("thread_join_test: FAIL double_join_thread3 (got ");
        print_u64(join6 as u64);
        print(" expected EDEADLK)\r\n");
    } else {
        print("thread_join_test: PASS double_join_thread3 rejected\r\n");
    }

    // --- Test 11: Join with null status pointer (ignore exit code) ---
    // Create a fourth thread that exits independently, then join with null status.
    let tid4 = clone(thread1_entry as u64, 0);
    if tid4 <= 0 {
        failures += 1;
        print("thread_join_test: FAIL clone_thread4\r\n");
        exit(1);
    }
    print("thread_join_test: tid4=");
    print_u64(tid4 as u64);
    print("\r\n");

    let join7 = join(tid4 as u64, core::ptr::null_mut());
    if join7 != 0 {
        failures += 1;
        print("thread_join_test: FAIL join_null_status (got ");
        print_u64(join7 as u64);
        print(")\r\n");
    } else {
        print("thread_join_test: PASS join_null_status\r\n");
    }

    // --- Test 12: Parent continues after all joins ---
    print("thread_join_test: parent_continuing_after_joins\r\n");

    // --- Test 13: Verify TIDs are distinct ---
    let tids = [tid1, tid2, tid3, tid4];
    let mut distinct = true;
    for i in 0..tids.len() {
        for j in (i + 1)..tids.len() {
            if tids[i] == tids[j] {
                distinct = false;
            }
        }
    }
    if !distinct {
        failures += 1;
        print("thread_join_test: FAIL tids_not_distinct\r\n");
    } else {
        print("thread_join_test: PASS tids_distinct\r\n");
    }

    print("thread_join_test: failures=");
    print_u64(failures);
    print("\r\n");
    if failures == 0 {
        print("thread_join_test: PASS\r\n");
        exit(0);
    }
    print("thread_join_test: FAIL\r\n");
    exit(1);
}
