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

---

## Addendum — WP1.3b-FIX (branch `fix/wp1-3b-join-validation`)

The counter-audit found that the QEMU harness declared PASS while `thread_join_test.elf` exited with status 43. Both defects are fixed below; the SYS_JOIN implementation and commit `bb8df07a` are conserved.

### Root cause 1 — kernel: process exit code came from the last-exiting thread

`mark_thread_exited()` set `process.exit_code = Some(exit_code)` using the exit code of the thread that happened to exit last. A clone exiting with 43 therefore leaked its code to the shell as the process status, even though the main thread exited cleanly.

**Fix** (`kernel/src/process.rs`): when all threads have exited, the process exit code and the retained `waitpid` status are the **initial thread's** (TID 1) exit code. Regression tests:
- `final_sibling_exit_does_not_mask_initial_threads_exit_code` — sibling exits 43 last; process code and `waitpid` status must be 0.
- `initial_thread_exits_last_keeps_its_own_exit_code` — sibling exits 43 first; initial thread exits 0.
- `mark_thread_exited_non_final_keeps_process_alive` updated: the final sibling's 20 no longer masks the initial thread's 10.

### Root cause 2 — harness: PASS was declared without exit-status evidence

`run_join_test.py` fell back to "program printed `thread_join_test: PASS`" when no `[run] exited with status N` line was found, ignoring the exit code. `qemu_test_harness.py` reported success without checking the status.

**Fix**:
- `scripts/qemu_test_harness.py`: module-level `command_exit_statuses()` parser and `verify_command_exit_status()` strict validator. A `run`/`exec` command with no status line is a failure; any non-zero status in the chunk is a failure; non-program shell commands are not judged. `check_command_exit_status()` wraps it and is wired into `run_qemu_test`, the `--cmd` CLI path, and the regression/e2e suites.
- `run_join_test.py`: strict validation via `verify_command_exit_status`; the program's PASS marker alone is never sufficient.
- `scripts/test_harness_status.py` (new): host unit tests locking in the defect — status 43 rejected despite a PASS marker, missing status rejected, non-zero exec rejected, any non-zero in a multi-status chunk rejected; exit status pair `(42, 0)` extraction; plain shell commands not judged.

### Host unit tests made executable

`cargo test --lib` (lib target only; the binary has `test = false`) now builds and passes on the host:
- `scheduler::yield_now` is a no-op under `cfg(test)` (host has no IDT gate 0x41).
- `reap_process` skips the `read_cr3()` guard under `cfg(test)`.
- `allocate_user_stack_page` returns `UnsupportedOnHost` under `cfg(test)` instead of walking a nonexistent identity map (no host test exercises it; fail cleanly).
- `process.rs` test fixtures no longer allocate real frames: `add_test_thread()` registers a directly-built thread record + scheduler reservation (host-safe).
- Pre-existing compile defects fixed: 2-tuple destructuring of `reserve_process_thread` (returns 3), missing `alloc::vec::Vec` import.
- Result: **256 passed, 0 failed** on the host.

### Join-state cleanup (reaping)

- `ThreadJoinEntry` now carries `pid`; `wake_thread_join_waiters_for(pid, tid)` wakes only matching `(pid, tid)` — same numeric TID in another process no longer steals a wakeup.
- `purge_thread_join_state(pid)` (new) is called from `reap_process` and `destroy_reaped_process`: a reaped process leaves no join queue/status entries behind.
- `scheduler::release_ring3_task(handle)` (new) returns terminal task slots to the pool on reap, refusing live reservations.
- Host tests: `join_waiter_is_released_and_status_retained_when_target_exits`, `join_waiter_for_another_process_is_preserved`, `reap_purges_thread_join_state_for_the_process`.

### Evidence

- `cargo test --lib` — **256 passed; 0 failed** (host, single-threaded).
- `cargo test --lib --all-features` — **296 passed; 0 failed** (CI gate, executable on host).
- `cargo check --all-features --target x86_64-unknown-none` — PASS (warnings only).
- `python scripts/test_harness_status.py` — **PASS** (7/7), including "status 43 rejected despite PASS marker".
- QEMU (1 CPU / BSP), current build (`test-e2e.py` cycle):
  - `thread_join_test: PASS`, `thread_join_test: failures=0`
  - shell reports **`[run] exited with status 0`** (was 43 before the fix)
  - `ps` after the run: `(no Ring 3 processes alive)` — join waiters released, status table purged at reap
  - second boot (same disk): identical result, `[run] exited with status 0`
- SMP: **partially validated** — with `-smp 2`, `AP 1 started in kernel long mode`
  (`scripts/test_smp2_join.py`, statuses `[0, 0, 0]`). APs are parked after
  validation and Ring 3 threads stay BSP-affine, so concurrent multi-CPU
  `SYS_JOIN` is **not proven**.

Additional root causes found while making the QEMU tests actually pass
(`user_rsp` missing from `Ring3CpuState`, task-publication timer race, explicit
stack double-map, scheduler slot leak) are documented in
`docs/WP1_3B_FIX_REPORT.md`.

### Amended verdict

**PARTIAL** — SYS_JOIN implementation conserved; validation defects fixed; merge still requires SMP concurrency evidence and CI on a fresh rebuild. WP1.4 stays blocked.

## Addendum de suivi — 1er janvier 2027

La validation WP1.3b-FIX reste **PARTIAL**. Même si les tests hôte et le scénario QEMU mono-CPU décrits dans le rapport précédent ont réussi sur leur arbre de test, le run CI plus récent [53127309901](https://github.com/eemntirey/SYSTEMES/actions/runs/53127309901), SHA `83aeef2ba94636191736767b1b1cb4995b6a600b`, échoue sur le test de persistance SYSFS2 Ring 3 CREATE/WRITE après timeout QEMU (124 au lieu de 33). Les derniers marqueurs montrent l'entrée dans le processus syscall, mais ne révèlent pas la cause racine.

La preuve SMP actuelle se limite au démarrage de l'AP ; les threads Ring 3 restent BSP-affines. Cela ne démontre pas une exécution concurrente de `SYS_JOIN` sur plusieurs CPU. La fusion reste bloquée jusqu'à résolution du timeout, CI complète verte sur le SHA candidat et preuve SMP conforme.
