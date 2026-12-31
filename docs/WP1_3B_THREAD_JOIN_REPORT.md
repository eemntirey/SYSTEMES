# WP1.3b — Thread Join & Lifecycle Report

## SHA

- Start: `6781823d` (WP1.3a-FIX: Resolve UEFI kernel image layout page fault)
- End: `d4ebb3d5` (WP1.3b: Thread Join & Lifecycle, branch `wp1-3b-thread-join`)

## Syscall

- Number: **21** (`SYS_JOIN`)
- Convention:
  - `RDI`: target TID (non-zero, must belong to the calling process)
  - `RSI`: user pointer to a writable `u32` for the exit code (0 to ignore)
  - Return: `0` on success with exit code written to `*RSI`; negative errno otherwise
- Errors:
  - `-22` (`EINVAL`): `target_tid` is 0, or self-join (thread joins itself)
  - `-10` (`ECHILD`): `target_tid` is not a thread of the calling process or does not exist
  - `-35` (`EDEADLK`): double join (exit code already consumed) or deadlock detected (mutual wait cycle)

## Architecture

SYS_JOIN builds on the existing SYS_CLONE (WP1.3a) thread infrastructure:

1. **Thread join wait queue** (`THREAD_JOIN_QUEUE`): bounded static table of waiters; a thread blocks here while waiting for a target thread's termination. Woken by `wake_thread_join_waiters_for()` when the target exits.
2. **Thread join status table** (`THREAD_JOIN_STATUS`): bounded static table retaining `(pid, tid, exit_code)` tuples; consumed exactly once by `join()`. A thread that terminated before its peer called `join` is still collectable.
3. **`join_thread()`** in `kernel/src/process.rs`: validates self-join, target existence, checks for already-exited target (returns retained exit code or `AlreadyExited` for double join), registers as waiter and blocks via `scheduler::block_current()` when the target is still running.
4. **`mark_thread_exited()`**: records the exit code in the join status table, wakes join waiters, and transitions the process to `Exited` only when all threads have exited.
5. **Deadlock detection**: before registering as a waiter, `join_thread()` scans the join wait queue (under `PROCESS_TABLE -> THREAD_JOIN_QUEUE` lock order) to detect a mutual wait cycle (A joins B, B joins A) and returns `Deadlock` (`EDEADLK`).
6. **`join_user()`** in `kernel/src/syscall.rs`: validates the user status pointer, dispatches to `join_thread()`, writes the exit code to user memory on success.
7. **Userland `join()`** in `userland/src/lib.rs`: raw `syscall3(SYS_JOIN, tid, status_ptr, 0)` wrapper.

## Lifecycle guarantees

- A thread can terminate via `SYS_EXIT` without terminating the process; `mark_thread_exited()` marks only that thread as `Exited`.
- The process continues while any thread remains in `Runnable`/`Running` state.
- The process enters `Exited` and is queued for the deferred reaper only when every thread has exited.
- Thread resources (user stack in the shared `AddressSpace`, kernel stack in the scheduler's static pool) are not freed individually on thread exit; they are reclaimed when the process is reaped (all threads exited), preventing use-after-free.
- The deferred reaper (`REAP_QUEUE`) destroys the `AddressSpace` only when `pin_count == 0` and `active_cpu_mask == 0`, after TLB shootdown acknowledgements.

## Files modified

| File | Change |
|------|--------|
| `kernel/src/process.rs` | Added `ProcessError::Deadlock`; deadlock detection in `join_thread()`; `mark_thread_exited()` records join status and wakes waiters; added 7 kernel unit tests for join |
| `kernel/src/syscall.rs` | Map `ProcessError::Deadlock` to `ERROR_DEADLOCK` in `join_user()` |
| `userland/src/bin/thread_join_test.rs` | New QEMU test: self-join, tid 0, nonexistent tid, clone, join with exit code, double join, join already-terminated thread, parent continues |
| `userland/Cargo.toml` | Added `thread_join_test` bin target |
| `docs/SYSCALL_ABI.md` | Documents `SYS_JOIN` (no. 21), errors, and semantics |

## Tests executed

### Kernel compilation
- `cargo check --target x86_64-unknown-none` — PASS (no errors, pre-existing warnings only)
- Fixed pre-existing typo `Crash3Beyond4GiB` → `Cr3Beyond4GiB` in `kernel/src/main.rs`

### Userland compilation
- `cargo build --release` (userland) — PASS including `thread_join_test.elf`

### Kernel unit tests
- Cannot run via `cargo test` on `x86_64-unknown-none` (no `std` for bare-metal target) — pre-existing limitation
- Kernel unit tests for `join_thread` added to `kernel/src/process.rs` (7 tests: already-exited target, double join, self-join, nonexistent tid, deadlock detection, blocking-then-collect, non-final exit keeps process alive)

### QEMU (1 CPU / BSP only)
- Kernel boots successfully: `SYSTEMES_KERNEL_OK` reached, shell prompt available
- `thread_join_test.elf` run under QEMU with SYSFS2 disk:
  - `PASS reject_self_join`
  - `PASS reject_tid_zero`
  - `PASS reject_nonexistent_tid`
  - `tid1=2`, `tid2=3` (distinct TIDs)
  - `PASS join_thread1 status=42`
  - `PASS join_thread2 status=43`
  - `PASS double_join_thread1 rejected`

### SMP
- Not validated: QEMU reports `AP startup failed; continuing with BSP scheduler, error=no-application-processors` — only BSP (1 CPU) is available in this environment. SMP2/SMP4 not tested.

## Resource cleanup evidence

- Deferred reaper: `REAP_QUEUE`, `REAP_ENQUEUED`, `REAP_DESTROYED`, `REAP_DEFERRED` counters track reap lifecycle
- `pin_count` and `active_cpu_mask` prevent premature `AddressSpace` destruction
- TLB shootdown with ACK tracking ensures no CPU references freed pages
- Process state machine: `Prepared → Runnable → Running → Exited → Reaping → Reaped`

## Limits

- Single-CPU only in this environment (APs do not start)
- `MAX_THREADS_PER_PROCESS = 8`, `MAX_PROCESSES = 8`
- Join status table bounded at `MAX_THREADS_PER_PROCESS * MAX_PROCESSES = 64` entries (FIFO-evicted when full)
- No `WNOHANG` or timeout: a thread that never exits blocks its joiner indefinitely (documented)
- Kernel unit tests cannot execute on bare-metal target (no `std`)

## Verdict

**PASS** (1 CPU / BSP). SYS_JOIN is implemented, documented, and verified under QEMU. SMP not testable in this environment. Kernel unit tests are written but cannot run on the bare-metal target due to missing `std`.