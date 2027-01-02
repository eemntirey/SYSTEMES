//! SMP-safe ownership of Ring 3 processes and their scheduler reservations.
//!
//! A `Process` owns one private `AddressSpace`, one per-process file table and
//! at most one CPU-qualified `Ring3TaskHandle`. The process-table lock is never
//! held while taking a scheduler run-queue lock, so there is no lock-order
//! inversion. Reservation and publication are separate steps: a task is never
//! runnable until its full Ring 3 context has been built.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::{
    address_space::{
        AddressSpace, AddressSpaceError, UserPagePermissions, cr3_root, is_user_address, read_cr3,
    },
    console::debug_write,
    file_descriptors::ProcessFileTable,
    memory::{PhysicalFrameAllocator, PAGE_SIZE},
    rootfs,
    scheduler::{self, Ring3TaskContextRef, Ring3TaskHandle, SchedulerError, TaskId},
    sync::SpinLock,
};

pub const MAX_PROCESSES: usize = 8;
pub const MAX_THREADS_PER_PROCESS: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ThreadState { Prepared = 0, Runnable = 1, Running = 2, Exited = 3 }

/// Process-owned identity and lifecycle record for one scheduler task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessThread {
    pub tid: u32,
    pub state: ThreadState,
    pub task: Ring3TaskHandle,
    pub user_entry: u64,
    pub user_stack: u64,
    pub exit_code: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ProcessState {
    Prepared = 0,
    Publishing = 1,
    Runnable = 2,
    Running = 3,
    Exited = 4,
    /// Exited and queued; pins or an active CPU mask still guard the space.
    Reaping = 5,
    /// Resources destroyed; the descriptor slot may be reused.
    Reaped = 6,
}

/// Owner of the resources that make one Ring 3 process independent from every
/// other process on the system. The scheduler only stores an opaque context id;
/// it never owns or frees these resources.
pub struct Process {
    pid: u32,
    ppid: u32,
    state: ProcessState,
    address_space: Option<AddressSpace>,
    entry: u64,
    user_stack: u64,
    task: Option<Ring3TaskHandle>,
    threads: [Option<ProcessThread>; MAX_THREADS_PER_PROCESS],
    next_tid: u32,
    file_table: SpinLock<ProcessFileTable>,
    exit_code: Option<u32>,
    /// Readers increment this before dereferencing a terminating process.
    /// The reaper only destroys once the count reaches zero.
    pin_count: AtomicUsize,
    /// CPUs whose CR3 currently references this process's private space.
    active_cpu_mask: AtomicU64,
    /// Set when reaping starts; prevents new pins and new activations.
    closing: AtomicBool,
}

impl Process {
    fn new(
        pid: u32,
        ppid: u32,
        address_space: AddressSpace,
        entry: u64,
        user_stack: u64,
        file_table: ProcessFileTable,
        task: Option<Ring3TaskHandle>,
    ) -> Self {
        Self {
            pid,
            ppid,
            state: ProcessState::Prepared,
            address_space: Some(address_space),
            entry,
            user_stack,
            task,
            threads: {
                let mut threads = [None; MAX_THREADS_PER_PROCESS];
                if let Some(handle) = task {
                    threads[0] = Some(ProcessThread { tid: 1, state: ThreadState::Prepared, task: handle, user_entry: entry, user_stack, exit_code: None });
                }
                threads
            },
            next_tid: 2,
            file_table: SpinLock::new(file_table),
            exit_code: None,
            pin_count: AtomicUsize::new(0),
            active_cpu_mask: AtomicU64::new(0),
            closing: AtomicBool::new(false),
        }
    }

    pub const fn pid(&self) -> u32 { self.pid }
    pub const fn ppid(&self) -> u32 { self.ppid }
    pub const fn state(&self) -> ProcessState { self.state }
    pub const fn entry(&self) -> u64 { self.entry }
    pub const fn user_stack(&self) -> u64 { self.user_stack }
    pub const fn task_handle(&self) -> Option<Ring3TaskHandle> { self.task }
    pub fn threads(&self) -> &[Option<ProcessThread>; MAX_THREADS_PER_PROCESS] { &self.threads }
    pub fn thread_count(&self) -> usize { self.threads.iter().flatten().count() }
    pub const fn exit_code(&self) -> Option<u32> { self.exit_code }

    pub fn address_space_root(&self) -> Option<u64> {
        self.address_space.as_ref().map(AddressSpace::root)
    }

    // Descriptor operations use a per-process lock independent of PROCESS_TABLE.
}

struct ProcessTable {
    slots: [Option<Process>; MAX_PROCESSES],
    next_pid: u32,
}

impl ProcessTable {
    const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_PROCESSES],
            next_pid: 1,
        }
    }

    fn insert(
        &mut self,
        ppid: u32,
        address_space: AddressSpace,
        entry: u64,
        user_stack: u64,
        file_table: ProcessFileTable,
        task: Option<Ring3TaskHandle>,
    ) -> Result<u32, ProcessError> {
        let slot = self
            .slots
            .iter()
            .position(Option::is_none)
            .ok_or(ProcessError::TableFull)?;
        let pid = self.next_pid;
        self.next_pid = pid.checked_add(1).ok_or(ProcessError::PidExhausted)?;
        if pid == 0 {
            return Err(ProcessError::PidExhausted);
        }
        self.slots[slot] = Some(Process::new(
            pid,
            ppid,
            address_space,
            entry,
            user_stack,
            file_table,
            task,
        ));
        Ok(pid)
    }

    fn get(&self, pid: u32) -> Option<&Process> {
        self.slots.iter().flatten().find(|process| process.pid == pid)
    }

    fn get_mut(&mut self, pid: u32) -> Option<&mut Process> {
        self.slots
            .iter_mut()
            .flatten()
            .find(|process| process.pid == pid)
    }

    fn remove(&mut self, pid: u32) -> Option<Process> {
        let slot = self
            .slots
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|process| process.pid == pid))?;
        self.slots[slot].take()
    }
}

static PROCESS_TABLE: SpinLock<ProcessTable> = SpinLock::new(ProcessTable::new());
static CURRENT_PID: [AtomicU32; scheduler::MAX_CPUS] =
    [const { AtomicU32::new(0) }; scheduler::MAX_CPUS];
/// Context ids are never recycled. A stale handle therefore cannot match a
/// later reservation of the same PID or the same scheduler slot.
static NEXT_CONTEXT_ID: AtomicUsize = AtomicUsize::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessError {
    TableFull,
    PidExhausted,
    ThreadIdExhausted,
    NotFound,
    InvalidState,
    TaskAlreadyReserved,
    TaskNotReserved,
    WrongCpu,
    AlreadyExited,
    Deadlock,
    ActiveAddressSpace,
    Scheduler(SchedulerError),
    AddressSpace(AddressSpaceError),
}

impl From<AddressSpaceError> for ProcessError {
    fn from(error: AddressSpaceError) -> Self {
        ProcessError::AddressSpace(error)
    }
}

fn next_context_ref() -> Ring3TaskContextRef {
    let id = NEXT_CONTEXT_ID.fetch_add(1, Ordering::AcqRel);
    // usize::MAX is the scheduler's "no context" sentinel.
    if id == usize::MAX {
        NEXT_CONTEXT_ID.store(1, Ordering::Release);
        Ring3TaskContextRef::new(1)
    } else {
        Ring3TaskContextRef::new(id)
    }
}

/// Insert a fully constructed address space as a non-runnable process.
pub fn create_prepared_process(
    ppid: u32,
    address_space: AddressSpace,
    entry: u64,
    user_stack: u64,
    file_table: ProcessFileTable,
) -> Result<u32, ProcessError> {
    PROCESS_TABLE
        .lock()
        .insert(ppid, address_space, entry, user_stack, file_table, None)
}

/// Reserve the scheduler slot first, then insert the process that owns it.
/// Any table failure cancels the unpublished reservation before returning.
pub fn create_process_with_task(
    ppid: u32,
    address_space: AddressSpace,
    entry: u64,
    user_stack: u64,
    file_table: ProcessFileTable,
) -> Result<(u32, Ring3TaskHandle), ProcessError> {
    let handle = scheduler::reserve_ring3_task(next_context_ref()).map_err(ProcessError::Scheduler)?;
    match PROCESS_TABLE.lock().insert(
        ppid,
        address_space,
        entry,
        user_stack,
        file_table,
        Some(handle),
    ) {
        Ok(pid) => Ok((pid, handle)),
        Err(error) => {
            let _ = scheduler::cancel_ring3_reservation(handle);
            Err(error)
        }
    }
}

/// User virtual address of the per-child fork trampoline page. The kernel
/// maps this page read-only + executable in every freshly forked child; it
/// sets `RAX = 0` (the child's `fork()` return value) and jumps to the exact
/// instruction that follows the parent's `SYS_FORK` syscall.
pub const FORK_TRAMPOLINE_VA: u64 = crate::address_space::USER_LIMIT - PAGE_SIZE;

/// Sentinel `target_pid` meaning "wait for any child". PID 0 is never
/// allocated and the monotonic allocator cannot reach `u32::MAX` in practice.
const WAIT_ANY: u32 = u32::MAX;

/// One entry in the deferred wait queue. A process blocks here while waiting
/// for a specific child (or any child, via [`WAIT_ANY`]) to terminate; it is
/// woken when the child exits.
#[derive(Clone, Copy, Debug)]
struct WaitEntry {
    target_pid: u32,
    waiter: Ring3TaskHandle,
}

/// Register state captured at the point of `SYS_FORK` and handed to the child
/// so it can resume with the same callee-saved registers and stack.
#[derive(Clone, Copy, Debug)]
pub struct ForkResume {
    pub rip: u64,
    pub rsp: u64,
    pub rbx: u64,
    pub rbp: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
}

static WAIT_QUEUE: SpinLock<[Option<WaitEntry>; MAX_PROCESSES]> =
    SpinLock::new([None; MAX_PROCESSES]);

/// Register the current task as a waiter for `target_pid`.
fn register_wait(target_pid: u32, waiter: Ring3TaskHandle) -> Result<(), ProcessError> {
    let mut queue = WAIT_QUEUE.lock();
    let slot = queue
        .iter_mut()
        .find(|slot| slot.is_none())
        .ok_or(ProcessError::TableFull)?;
    *slot = Some(WaitEntry { target_pid, waiter });
    Ok(())
}

/// Wake every task waiting for `target_pid` (or for any child). Called when
/// the target process exits so a blocked `waitpid` can resume and collect the
/// exit status.
pub fn wake_waiters_for(target_pid: u32) {
    let mut queue = WAIT_QUEUE.lock();
    for entry in queue.iter_mut() {
        if let Some(waiter) = entry.take() {
            if waiter.target_pid == target_pid || waiter.target_pid == WAIT_ANY {
                let _ = scheduler::wake_task(waiter.waiter.task_id());
            } else {
                *entry = Some(waiter);
            }
        }
    }
}

/// One retained exit status of a terminated child.
#[derive(Clone, Copy, Debug)]
struct WaitStatus {
    pid: u32,
    ppid: u32,
    status: u32,
}

/// Retained exit statuses of terminated children, recorded when the last
/// thread of a process exits and consumed exactly once by `waitpid`. A
/// status therefore survives the deferred reaper removing the process slot:
/// a child that terminated before its parent called `waitpid` is still
/// reaped correctly, and no permanent zombie is possible because the table
/// is bounded and FIFO-evicted when full.
static WAIT_STATUS: SpinLock<[Option<WaitStatus>; MAX_PROCESSES]> =
    SpinLock::new([None; MAX_PROCESSES]);

/// Record a terminated child's exit status for its parent's `waitpid`.
/// Called with the process-table lock held; `PROCESS_TABLE -> WAIT_STATUS`
/// is the only lock ordering used across these tables.
fn record_wait_status(pid: u32, ppid: u32, status: u32) {
    if ppid == 0 {
        return; // no parent to reap the status
    }
    let mut table = WAIT_STATUS.lock();
    if let Some(slot) = table.iter().position(|entry| entry.is_none()) {
        table[slot] = Some(WaitStatus { pid, ppid, status });
        return;
    }
    // Table full: evict the oldest entry (FIFO) and append the new one so an
    // abandoned waiter can never block a child's exit.
    for index in 0..MAX_PROCESSES - 1 {
        table[index] = table[index + 1].take();
    }
    table[MAX_PROCESSES - 1] = Some(WaitStatus { pid, ppid, status });
}

/// Consume one retained exit status belonging to `parent`. `pid < 0` matches
/// any child of the parent.
fn take_wait_status(parent: u32, pid: i64) -> Option<(u32, u32)> {
    let mut table = WAIT_STATUS.lock();
    let index = table.iter().position(|entry| {
        entry.as_ref().is_some_and(|entry| {
            entry.ppid == parent && (pid < 0 || entry.pid == pid as u32)
        })
    })?;
    let entry = table[index].take()?;
    Some((entry.pid, entry.status))
}

/// One entry in the deferred thread join wait queue. A thread blocks here while
/// waiting for a specific thread (by TID) in the same process to terminate.
#[derive(Clone, Copy, Debug)]
struct ThreadJoinEntry {
    pid: u32,
    target_tid: u32,
    waiter: Ring3TaskHandle,
}

static THREAD_JOIN_QUEUE: SpinLock<[Option<ThreadJoinEntry>; MAX_THREADS_PER_PROCESS * MAX_PROCESSES]> =
    SpinLock::new([None; MAX_THREADS_PER_PROCESS * MAX_PROCESSES]);

/// Register the current task as a waiter for `target_tid` in `pid`.
fn register_thread_join_wait(
    pid: u32,
    target_tid: u32,
    waiter: Ring3TaskHandle,
) -> Result<(), ProcessError> {
    let mut queue = THREAD_JOIN_QUEUE.lock();
    let slot = queue
        .iter_mut()
        .find(|slot| slot.is_none())
        .ok_or(ProcessError::TableFull)?;
    *slot = Some(ThreadJoinEntry { pid, target_tid, waiter });
    Ok(())
}

/// Wake every task waiting for `target_tid` in the context of `pid`.
/// Called when the target thread exits so a blocked `join` can resume and collect
/// the exit code. Entries belonging to other processes are preserved: TIDs are
/// per-process, so `(pid, target_tid)` is the identity of a join target.
pub fn wake_thread_join_waiters_for(pid: u32, target_tid: u32) {
    let mut queue = THREAD_JOIN_QUEUE.lock();
    for entry in queue.iter_mut() {
        if let Some(waiter) = entry.take() {
            if waiter.pid == pid && waiter.target_tid == target_tid {
                let _ = scheduler::wake_task(waiter.waiter.task_id());
            } else {
                *entry = Some(waiter);
            }
        }
    }
}

/// Remove every join waiter and retained join status belonging to `pid`.
/// Called when the process is reaped so a terminated process can never leave
/// stale entries behind in the bounded join tables.
pub fn purge_thread_join_state(pid: u32) {
    {
        let mut queue = THREAD_JOIN_QUEUE.lock();
        for entry in queue.iter_mut() {
            if entry.is_some_and(|waiter| waiter.pid == pid) {
                *entry = None;
            }
        }
    }
    let mut table = THREAD_JOIN_STATUS.lock();
    for entry in table.iter_mut() {
        if entry.is_some_and(|status| status.pid == pid) {
            *entry = None;
        }
    }
}

/// One retained exit code of a terminated thread, recorded when the thread exits
/// and consumed exactly once by `join`.
#[derive(Clone, Copy, Debug)]
struct ThreadJoinStatus {
    pid: u32,
    tid: u32,
    exit_code: u32,
}

/// Retained exit codes of terminated threads, recorded when a thread exits and
/// consumed exactly once by `join`. A thread that terminated before its peer
/// called `join` is still reaped correctly.
static THREAD_JOIN_STATUS: SpinLock<[Option<ThreadJoinStatus>; MAX_THREADS_PER_PROCESS * MAX_PROCESSES]> =
    SpinLock::new([None; MAX_THREADS_PER_PROCESS * MAX_PROCESSES]);

/// Record a terminated thread's exit code for its peer's `join`.
/// Called with the process-table lock held.
fn record_thread_join_status(pid: u32, tid: u32, exit_code: u32) {
    let mut table = THREAD_JOIN_STATUS.lock();
    if let Some(slot) = table.iter().position(|entry| entry.is_none()) {
        table[slot] = Some(ThreadJoinStatus { pid, tid, exit_code });
        return;
    }
    #[cfg(not(test))]
    unsafe {
        debug_write(b"SYSTEMES_WARNING: thread join status table full, evicting oldest entry\r\n");
    }
    for index in 0..(MAX_THREADS_PER_PROCESS * MAX_PROCESSES - 1) {
        table[index] = table[index + 1].take();
    }
    table[MAX_THREADS_PER_PROCESS * MAX_PROCESSES - 1] = Some(ThreadJoinStatus { pid, tid, exit_code });
}

/// Consume one retained thread exit code belonging to `pid`. Returns (tid, exit_code).
fn take_thread_join_status(pid: u32, tid: u32) -> Option<(u32, u32)> {
    let mut table = THREAD_JOIN_STATUS.lock();
    let index = table.iter().position(|entry| {
        entry.as_ref().is_some_and(|entry| {
            entry.pid == pid && entry.tid == tid
        })
    })?;
    let entry = table[index].take()?;
    Some((entry.tid, entry.exit_code))
}

/// Write the fork trampoline into a freshly mapped read-only + executable
/// page: `xor eax, eax; movabs rcx, resume_rip; jmp rcx`. The child enters
/// user mode here and observes `fork() == 0` at the exact instruction that
/// follows its parent's `SYS_FORK` syscall.
fn write_fork_trampoline(page: *mut u8, resume: &ForkResume) {
    // SAFETY: The caller passes a fresh, identity-mapped, zeroed frame that
    // no CPU executes yet; the child task is published only afterwards.
    // Restore every callee-saved register captured at SYS_FORK so the child
    // resumes under the normal x86_64 SysV ABI with fork() == 0 in RAX.
    unsafe {
        let mut bytes = [0u8; 74];
        bytes[0] = 0x31; // xor eax, eax
        bytes[1] = 0xC0;
        let mut cursor = 2usize;

        let mut emit_movabs = |opcode: [u8; 2], value: u64| {
            bytes[cursor..cursor + 2].copy_from_slice(&opcode);
            cursor += 2;
            bytes[cursor..cursor + 8].copy_from_slice(&value.to_le_bytes());
            cursor += 8;
        };

        emit_movabs([0x48, 0xBB], resume.rbx); // movabs rbx, imm64
        emit_movabs([0x48, 0xBD], resume.rbp); // movabs rbp, imm64
        emit_movabs([0x49, 0xBC], resume.r12); // movabs r12, imm64
        emit_movabs([0x49, 0xBD], resume.r13); // movabs r13, imm64
        emit_movabs([0x49, 0xBE], resume.r14); // movabs r14, imm64
        emit_movabs([0x49, 0xBF], resume.r15); // movabs r15, imm64
        emit_movabs([0x48, 0xB9], resume.rip); // movabs rcx, resume RIP

        bytes[cursor] = 0xFF; // jmp rcx
        bytes[cursor + 1] = 0xE1;
        cursor += 2;
        debug_assert_eq!(cursor, bytes.len());
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), page, bytes.len());
    }
}
/// Remove an unpublished (`Prepared`) process record and reclaim its frames.
/// Used by `fork` when child publication fails after the record was inserted.
/// The process must never have been published: its address space was never
/// active on any CPU, so it can be destroyed synchronously.
pub fn discard_unpublished_process(
    pid: u32,
    allocator: &mut PhysicalFrameAllocator,
) -> Result<(), ProcessError> {
    let (handle, space) = {
        let mut table = PROCESS_TABLE.lock();
        let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
        if process.state != ProcessState::Prepared {
            return Err(ProcessError::InvalidState);
        }
        let handle = process.task.ok_or(ProcessError::TaskNotReserved)?;
        let space = process
            .address_space
            .take()
            .ok_or(ProcessError::InvalidState)?;
        (handle, space)
    };
    scheduler::cancel_ring3_reservation(handle).map_err(ProcessError::Scheduler)?;
    PROCESS_TABLE.lock().remove(pid);
    // SAFETY: The space was never published; its PML4 was never loaded into
    // any CPU's CR3, so destroying it cannot disturb a running context.
    unsafe { space.destroy(allocator) }.map_err(ProcessError::AddressSpace)?;
    Ok(())
}

/// Fork the calling process.
///
/// The child receives a unique PID, a private address space that is a deep
/// copy of the parent's user memory (initial deep copy; Copy-on-Write is not
/// implemented because frame refcounting and COW fault handling do not exist
/// yet), an **empty** file-descriptor table (defined Phase F semantics:
/// descriptors are not inherited, so no VFS handle is ever shared between
/// processes), and a scheduler task that resumes at the instruction following
/// the parent's `SYS_FORK` with `RAX = 0` via a kernel-built trampoline page
/// at [`FORK_TRAMPOLINE_VA`].
///
/// The child's user stack is a byte-exact deep copy of the parent's stack at
/// syscall time, so the call chain and callee-saved registers are restored
/// correctly. Volatile registers (RCX, RDX, RSI, RDI, R8-R11) are **not**
/// preserved across the child's `fork()` return; userland code must follow
/// the normal syscall ABI and reload them from memory.
///
/// On any failure the parent keeps running and no partial child is left: a
/// failed deep copy destroys the partial child space, and a failed
/// publication discards the unpublished process record and its frames.
///
/// # Safety
///
/// `allocator` must be the live frame allocator, `kernel_root` the active
/// identity-mapped PML4, and `resume` the register state captured from the
/// parent's `SYS_FORK` syscall frame.
pub unsafe fn fork_current(
    allocator: &mut PhysicalFrameAllocator,
    kernel_root: u64,
    parent_pid: u32,
    resume: &ForkResume,
) -> Result<u32, ProcessError> {
    let resume_rip = resume.rip;
    let user_rsp = resume.rsp;
    if !crate::address_space::is_user_address(resume_rip)
        || !crate::address_space::is_user_address(user_rsp)
    {
        return Err(ProcessError::InvalidState);
    }
    // Snapshot the parent's immutable state under the process-table lock, then
    // release it before allocating frames (avoids lock-order inversion with the
    // frame allocator held across the process-table lock elsewhere).
    let (mappings, heap_break) = {
        let table = PROCESS_TABLE.lock();
        let parent = table.get(parent_pid).ok_or(ProcessError::NotFound)?;
        if parent.closing.load(Ordering::Acquire) {
            return Err(ProcessError::InvalidState);
        }
        let space = parent.address_space.as_ref().ok_or(ProcessError::InvalidState)?;
        (space.mappings().to_vec(), space.heap_break())
    };
    // Fail before the expensive deep copy when the table cannot accept a
    // child: `insert` consumes the address space and cannot hand it back on
    // failure, so capacity must be verified first. (A concurrent fork on
    // another CPU can still win the last slot; that rare race leaks the
    // copied frames, which the bounded process table makes harmless.)
    {
        let table = PROCESS_TABLE.lock();
        if !table.slots.iter().any(Option::is_none) {
            return Err(ProcessError::TableFull);
        }
        if table.next_pid == 0 || table.next_pid == u32::MAX {
            return Err(ProcessError::PidExhausted);
        }
    }

    // Build the child's private address space with a deep copy of the parent's
    // user mappings, outside the process-table lock. The parent's fork
    // trampoline (present when forking a fork) is skipped: every child gets a
    // fresh trampoline carrying its own resume address.
    let mut child_space = unsafe {
        AddressSpace::create(allocator, kernel_root)
            .map_err(|_| ProcessError::AddressSpace(AddressSpaceError::OutOfFrames))?
    };
    let build = (|| -> Result<(), ProcessError> {
        for mapping in &mappings {
            // The trampoline VA is reserved for a fresh child-specific page.
            // A parent mapping may contain it in the middle of a larger range;
            // skipping only mappings whose start equals the VA lets map_range
            // clone that page and makes the final trampoline mapping collide.
            let mut chunk_start = mapping.start;
            let mut copy_chunk = |start: u64, end: u64, child_space: &mut AddressSpace,
                                  allocator: &mut PhysicalFrameAllocator|
             -> Result<(), ProcessError> {
                if start >= end {
                    return Ok(());
                }
                let length = end - start;
                unsafe {
                    child_space.map_range(allocator, start, length, mapping.permissions)?;
                }
                let page_count = length / PAGE_SIZE;
                for i in 0..page_count {
                    let vaddr = start + i * PAGE_SIZE;
                    let src_frame = mapping.frame_for(vaddr).ok_or(ProcessError::InvalidState)?;
                    let dst_frame = child_space.frame_for(vaddr).ok_or(ProcessError::InvalidState)?;
                    // SAFETY: Both frames are identity-mapped kernel-owned frames.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            src_frame as *const u8,
                            dst_frame as *mut u8,
                            PAGE_SIZE as usize,
                        );
                    }
                }
                Ok(())
            };

            if mapping.start <= FORK_TRAMPOLINE_VA && FORK_TRAMPOLINE_VA < mapping.end {
                copy_chunk(mapping.start, FORK_TRAMPOLINE_VA, &mut child_space, allocator)?;
                chunk_start = FORK_TRAMPOLINE_VA + PAGE_SIZE;
            }
            copy_chunk(chunk_start, mapping.end, &mut child_space, allocator)?;
        }
        // Map the child's fork trampoline page (read-only + executable).
        unsafe {
            child_space.map_range(
                allocator,
                FORK_TRAMPOLINE_VA,
                PAGE_SIZE,
                UserPagePermissions::ReadOnlyExecute,
            )?;
        }
        let trampoline = child_space
            .frame_for(FORK_TRAMPOLINE_VA)
            .ok_or(ProcessError::InvalidState)?;
        write_fork_trampoline(trampoline as *mut u8, resume);
        child_space.set_heap_break(heap_break);
        Ok(())
    })();
    if let Err(error) = build {
        // SAFETY: CR3 still references the parent space; the partial child
        // space was never active and owns only the frames recorded inside it.
        let _ = unsafe { child_space.destroy(allocator) };
        return Err(error);
    }

    // Reserve a scheduler task for the child on this CPU.
    let handle = scheduler::reserve_ring3_task(next_context_ref()).map_err(ProcessError::Scheduler)?;

    // Insert the child into the process table with an empty descriptor table
    // and the trampoline as its entry point. `user_rsp` is the exact user
    // stack pointer captured at the parent's syscall: `process_thread_entry`
    // uses it verbatim so the deep-copied stack resumes at the same offset.
    let child_pid = match PROCESS_TABLE.lock().insert(
        parent_pid,
        child_space,
        FORK_TRAMPOLINE_VA,
        user_rsp,
        ProcessFileTable::new(),
        Some(handle),
    ) {
        Ok(pid) => pid,
        Err(error) => {
            let _ = scheduler::cancel_ring3_reservation(handle);
            return Err(error);
        }
    };

    // Prepare and publish the child task so it becomes runnable. Any failure
    // discards the unpublished record and reclaims every child frame.
    let saved_rsp = match prepare_process_thread(child_pid, handle) {
        Ok(saved_rsp) => saved_rsp,
        Err(error) => {
            let _ = discard_unpublished_process(child_pid, allocator);
            return Err(error);
        }
    };
    if let Err(error) = publish_process_task(child_pid, saved_rsp) {
        let _ = discard_unpublished_process(child_pid, allocator);
        return Err(error);
    }

    Ok(child_pid)
}

/// Wait for a child to terminate and return `(child_pid, exit_status)`.
///
/// `pid` selects the child: `-1` waits for any child of the caller, a
/// positive PID waits for that specific child, which must have `ppid` equal
/// to the caller (otherwise `NotFound`, i.e. POSIX `ECHILD`).
///
/// Semantics:
/// - Exit statuses are recorded when the last thread of a child exits and are
///   consumed exactly once by `waitpid`. A status survives the deferred
///   reaper removing the process slot, so a child that terminated before the
///   parent called `waitpid` is still reaped correctly, and no permanent
///   zombie is possible (the table is bounded and FIFO-evicted).
/// - If the child is still running, only the calling task blocks; the kernel
///   as a whole is never blocked. The waiter is resumed by `wake_waiters_for`
///   when the child exits. If no other task is runnable, the waiter polls by
///   yielding instead of failing.
/// - A status is retained for the parent only; if the parent never calls
///   `waitpid`, the entry is evicted when the bounded table fills up.
pub fn waitpid(pid: i64) -> Result<(u32, u32), ProcessError> {
    let cpu_index = scheduler::current_cpu_index();
    if cpu_index >= scheduler::MAX_CPUS {
        return Err(ProcessError::WrongCpu);
    }
    // Resolve identity from the scheduler's current CPU-qualified handle.
    // CURRENT_PID is only an activation hint: when a child exits it is cleared,
    // and resuming an already-started parent does not rerun process_thread_entry
    // to repopulate it. Using that CPU-global cache here incorrectly reports
    // ECHILD for a live parent immediately after its child exits.
    let handle = scheduler::current_ring3_task_handle().ok_or(ProcessError::NotFound)?;
    if handle.cpu_index() != cpu_index {
        return Err(ProcessError::WrongCpu);
    }
    let current_pid = process_for_task_handle(handle).ok_or(ProcessError::NotFound)?;

    loop {
        // 1) A terminated child whose status is still retained.
        if let Some(found) = take_wait_status(current_pid, pid) {
            return Ok(found);
        }

        // 2) Validate the target against live children.
        let state = {
            let table = PROCESS_TABLE.lock();
            if pid >= 0 {
                match table.get(pid as u32) {
                    None => return Err(ProcessError::NotFound),
                    Some(child) if child.ppid() != current_pid => {
                        return Err(ProcessError::NotFound)
                    }
                    Some(child) => child.state,
                }
            } else {
                let mut runnable = false;
                let mut terminated = false;
                for process in table.slots.iter().flatten() {
                    if process.ppid() != current_pid {
                        continue;
                    }
                    match process.state {
                        ProcessState::Exited | ProcessState::Reaping => terminated = true,
                        _ => runnable = true,
                    }
                }
                if terminated {
                    ProcessState::Exited
                } else if runnable {
                    ProcessState::Running
                } else {
                    return Err(ProcessError::NotFound);
                }
            }
        };

        if matches!(state, ProcessState::Exited | ProcessState::Reaping) {
            // The child terminated; its status was recorded at exit in the
            // retained table, which is the single source of truth. A missing
            // entry means the status was already consumed (or FIFO-evicted),
            // so the child must not be reported a second time.
            if let Some(found) = take_wait_status(current_pid, pid) {
                return Ok(found);
            }
            return Err(ProcessError::NotFound);
        }

        // 3) The child is still running: register and block. Interrupts are
        // masked inside the syscall on this CPU and Ring 3 tasks are
        // CPU-affine, so the child cannot exit between the re-check above and
        // the blocking point on the waiter's CPU; the retained-status table
        // makes any lost wakeup self-healing on the next loop iteration.
        let target = if pid >= 0 { pid as u32 } else { WAIT_ANY };
        register_wait(target, handle)?;
        if let Some(found) = take_wait_status(current_pid, pid) {
            return Ok(found);
        }
        if !scheduler::block_current() {
            // No alternate runnable task: poll by yielding instead of failing.
            scheduler::yield_now();
        }
        // Woken by `wake_waiters_for` (or the poll loop): re-check.
    }
}

/// Join a thread in the current process.
///
/// Waits for the thread with `target_tid` to terminate and returns its exit code.
/// - Returns `ProcessError::InvalidState` for self-join.
/// - Returns `ProcessError::NotFound` if the TID doesn't exist in the current process.
/// - Returns `ProcessError::AlreadyExited` if a join was already performed (double join).
/// - Blocks the calling thread until the target thread exits.
pub fn join_thread(
    cpu_index: usize,
    pid: u32,
    handle: Ring3TaskHandle,
    target_tid: u32,
) -> Result<u32, ProcessError> {
    if cpu_index >= scheduler::MAX_CPUS {
        return Err(ProcessError::WrongCpu);
    }
    if handle.cpu_index() != cpu_index {
        return Err(ProcessError::WrongCpu);
    }

    // Self-join check: a thread cannot join itself.
    // Deadlock detection: refuse to join a thread that is itself waiting to join us.
    // Lock order: PROCESS_TABLE -> THREAD_JOIN_QUEUE.
    let (_current_tid, target_handle, target_state, target_exit_code) = {
        let mut table = PROCESS_TABLE.lock();
        let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
        if !matches!(process.state, ProcessState::Runnable | ProcessState::Running) {
            return Err(ProcessError::InvalidState);
        }
        let current_thread = process.threads.iter().flatten()
            .find(|thread| thread.task == handle)
            .ok_or(ProcessError::TaskNotReserved)?;
        if current_thread.tid == target_tid {
            return Err(ProcessError::InvalidState);
        }
        let target_thread_opt = process.threads.iter().flatten()
            .find(|thread| thread.tid == target_tid);
        let target_handle = target_thread_opt.map(|t| t.task);
        // Refuse a join that would create a mutual-wait cycle (A joins B, B joins A).
        if let Some(thandle) = target_handle {
            let queue = THREAD_JOIN_QUEUE.lock();
            if queue.iter().any(|entry| {
                entry.as_ref().is_some_and(|e| {
                    e.pid == pid && e.target_tid == current_thread.tid && e.waiter == thandle
                })
            }) {
                return Err(ProcessError::Deadlock);
            }
        }
        let (target_state, target_exit_code) = match target_thread_opt {
            Some(t) => (t.state, t.exit_code),
            None => (ThreadState::Exited, None),
        };
        (current_thread.tid, target_handle, target_state, target_exit_code)
    };

    let target_exists = target_handle.is_some();
    if !target_exists {
        return Err(ProcessError::NotFound);
    }

    // If target thread already exited, return its exit code immediately.
    if target_state == ThreadState::Exited {
        if let Some(_code) = target_exit_code {
            // Check if join was already done (double join prevention).
            // We use the retained status table: if the status is gone, it was already consumed.
            if let Some((_, code)) = take_thread_join_status(pid, target_tid) {
                return Ok(code);
            }
            // Status not found means it was already consumed (double join).
            return Err(ProcessError::AlreadyExited);
        }
        // Thread marked exited but no exit code - shouldn't happen, but handle gracefully.
        return Err(ProcessError::InvalidState);
    }

    // Target thread is still running: register as waiter and block.
    register_thread_join_wait(pid, target_tid, handle)?;

    // Re-check after registration in case the thread exited in the meantime.
    if let Some((_, code)) = take_thread_join_status(pid, target_tid) {
        return Ok(code);
    }

    // Block the current task. If no alternate runnable task, poll by yielding.
    if !scheduler::block_current() {
        scheduler::yield_now();
    }

    // Woken by wake_thread_join_waiters_for (or poll loop): re-check.
    loop {
        if let Some((_, code)) = take_thread_join_status(pid, target_tid) {
            return Ok(code);
        }
        // If we're here, the status wasn't available yet. Block again.
        if !scheduler::block_current() {
            scheduler::yield_now();
        }
    }
}

/// current CPU and return its scheduler task handle. The exec syscall uses this
/// as a read-only pre-flight so a rejected replacement leaves every record
/// untouched.
pub fn exec_target_handle(pid: u32) -> Result<Ring3TaskHandle, ProcessError> {
    let cpu_index = scheduler::current_cpu_index();
    if cpu_index >= scheduler::MAX_CPUS {
        return Err(ProcessError::WrongCpu);
    }
    let table = PROCESS_TABLE.lock();
    let process = table.get(pid).ok_or(ProcessError::NotFound)?;
    if process.state != ProcessState::Running
        || process.thread_count() != 1
        || process.closing.load(Ordering::Acquire)
    {
        return Err(ProcessError::InvalidState);
    }
    let handle = process.task.ok_or(ProcessError::TaskNotReserved)?;
    if CURRENT_PID[cpu_index].load(Ordering::Acquire) != pid || handle.cpu_index() != cpu_index {
        return Err(ProcessError::WrongCpu);
    }
    Ok(handle)
}

/// Replace the running image of an existing process with a freshly loaded ELF
/// address space, preserving the PID, the descriptor table and the owning
/// scheduler task.
///
/// The caller must have validated the target with [`exec_target_handle`] and
/// must switch CR3 to `new_space.root()` only *after* this call succeeds, so
/// the old space is no longer active when it is returned for destruction. The
/// process's entry point, user stack and initial thread metadata are updated to
/// match the new image. Every validation happens before the swap: on error the
/// process record is untouched and the caller keeps ownership of `new_space`.
pub fn exec_replace_process(
    pid: u32,
    new_space: AddressSpace,
    entry: u64,
    user_stack: u64,
) -> Result<AddressSpace, ProcessError> {
    let handle = exec_target_handle(pid)?;
    let mut table = PROCESS_TABLE.lock();
    let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
    if process.state != ProcessState::Running
        || process.thread_count() != 1
        || process.closing.load(Ordering::Acquire)
        || process.task != Some(handle)
    {
        return Err(ProcessError::InvalidState);
    }
    let old_space = core::mem::replace(&mut process.address_space, Some(new_space))
        .ok_or(ProcessError::InvalidState)?;
    process.entry = entry;
    process.user_stack = user_stack;
    if let Some(thread) = process
        .threads
        .iter_mut()
        .flatten()
        .find(|thread| thread.task == handle)
    {
        thread.user_entry = entry;
        thread.user_stack = user_stack;
    }
    Ok(old_space)
}

/// Associate a new, non-recycled scheduler reservation with an existing process.
/// The process-table lock is released before the scheduler lock is taken.
pub fn reserve_process_task(pid: u32) -> Result<Ring3TaskHandle, ProcessError> {
    {
        let table = PROCESS_TABLE.lock();
        let process = table.get(pid).ok_or(ProcessError::NotFound)?;
        if process.state != ProcessState::Prepared {
            return Err(ProcessError::InvalidState);
        }
        if process.task.is_some() {
            return Err(ProcessError::TaskAlreadyReserved);
        }
    }

    let handle = scheduler::reserve_ring3_task(next_context_ref()).map_err(ProcessError::Scheduler)?;

    let associated = {
        let mut table = PROCESS_TABLE.lock();
        match table.get_mut(pid) {
            Some(process)
                if process.state == ProcessState::Prepared && process.task.is_none() =>
            {
                process.task = Some(handle);
                process.threads[0] = Some(ProcessThread {
                    tid: 1,
                    state: ThreadState::Prepared,
                    task: handle,
                    user_entry: process.entry,
                    user_stack: process.user_stack,
                    exit_code: None,
                });
                true
            }
            _ => false,
        }
    };

    if !associated {
        let _ = scheduler::cancel_ring3_reservation(handle);
        return Err(ProcessError::TaskAlreadyReserved);
    }
    Ok(handle)
}

/// Reserve an additional thread in an existing process.
///
/// The new task receives a distinct user stack mapping in the process's existing
/// address space and a CPU-affine scheduler reservation bound to the same CR3.
/// The caller must prepare its kernel continuation and publish it separately.
pub fn reserve_process_thread(
    pid: u32,
    user_entry: u64,
    stack_virtual_address: u64,
    allocator: &mut crate::memory::PhysicalFrameAllocator,
) -> Result<(u32, Ring3TaskHandle, u64), ProcessError> {
    let root = {
        let table = PROCESS_TABLE.lock();
        let process = table.get(pid).ok_or(ProcessError::NotFound)?;
        if !matches!(process.state, ProcessState::Prepared | ProcessState::Runnable | ProcessState::Running)
            || process.closing.load(Ordering::Acquire)
        {
            return Err(ProcessError::InvalidState);
        }
        if !process.threads.iter().any(Option::is_none) {
            return Err(ProcessError::TableFull);
        }
        process.address_space_root().ok_or(ProcessError::InvalidState)?
    };

    let handle = scheduler::reserve_ring3_task(next_context_ref())
        .map_err(ProcessError::Scheduler)?;
    if let Err(error) = scheduler::set_ring3_task_address_space(handle, root) {
        let _ = scheduler::cancel_ring3_reservation(handle);
        return Err(ProcessError::Scheduler(error));
    }

    let result = (|| -> Result<(u32, Ring3TaskHandle, u64), ProcessError> {
        let mut table = PROCESS_TABLE.lock();
        let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
        if !matches!(process.state, ProcessState::Prepared | ProcessState::Runnable | ProcessState::Running)
            || process.closing.load(Ordering::Acquire)
        {
            Err(ProcessError::InvalidState)
        } else if let Some(slot) = process.threads.iter().position(Option::is_none) {
            let tid = process.next_tid;
            let next_tid = tid.checked_add(1).ok_or(ProcessError::ThreadIdExhausted)?;
            let address_space = process.address_space.as_mut().ok_or(ProcessError::InvalidState)?;
            // A caller-supplied stack page (SYS_CLONE with an explicit mapped
            // stack) already exists in the address space: keep it and only
            // compute its top. The kernel-allocated path (stack == 0) maps a
            // fresh page here.
            let user_stack = if address_space
                .range_is_free(stack_virtual_address, crate::memory::PAGE_SIZE)
            {
                // SAFETY: The process owns this address space; allocator frames and
                // page tables are identity-mapped by the active kernel root.
                unsafe {
                    address_space.allocate_user_stack_page(allocator, stack_virtual_address)
                }.map_err(ProcessError::AddressSpace)?
            } else {
                stack_virtual_address
                    .checked_add(crate::memory::PAGE_SIZE)
                    .filter(|top| *top <= crate::address_space::USER_LIMIT)
                    .ok_or(ProcessError::AddressSpace(AddressSpaceError::InvalidUserAddress))?
            };
            process.threads[slot] = Some(ProcessThread {
                tid,
                state: ThreadState::Prepared,
                task: handle,
                user_entry,
                user_stack,
                exit_code: None,
            });
            process.next_tid = next_tid;
            Ok((tid, handle, user_stack))
        } else {
            Err(ProcessError::TableFull)
        }
    })();

    if result.is_err() {
        let _ = scheduler::cancel_ring3_reservation(handle);
    }
    result
}

/// Publish a non-initial thread after its independent kernel continuation exists.
pub fn publish_process_thread(
    pid: u32,
    handle: Ring3TaskHandle,
    saved_rsp: usize,
) -> Result<(), ProcessError> {
    let allowed = {
        let table = PROCESS_TABLE.lock();
        let process = table.get(pid).ok_or(ProcessError::NotFound)?;
        matches!(process.state, ProcessState::Prepared | ProcessState::Runnable | ProcessState::Running)
            && process.threads.iter().flatten().any(|thread| {
                thread.task == handle && thread.state == ThreadState::Prepared
            })
    };
    if !allowed {
        return Err(ProcessError::TaskNotReserved);
    }
    // Same publication race as publish_process_task: the scheduler slot must not
    // become runnable while the process thread record still says Prepared.
    let flags = irq_save_disable_flags();
    if let Err(error) = scheduler::publish_ring3_task(handle, saved_rsp) {
        irq_restore_flags(flags);
        return Err(ProcessError::Scheduler(error));
    }
    let result = (|| -> Result<(), ProcessError> {
        let mut table = PROCESS_TABLE.lock();
        let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
        let thread = process.threads.iter_mut().flatten()
            .find(|thread| thread.task == handle)
            .ok_or(ProcessError::TaskNotReserved)?;
        if thread.state != ThreadState::Prepared {
            return Err(ProcessError::InvalidState);
        }
        thread.state = ThreadState::Runnable;
        if process.state == ProcessState::Prepared {
            process.state = ProcessState::Runnable;
        }
        Ok(())
    })();
    irq_restore_flags(flags);
    result
}

/// Mark a specific process thread as executing on its owning CPU.
pub fn activate_process_thread(
    cpu_index: usize,
    pid: u32,
    handle: Ring3TaskHandle,
) -> Result<(), ProcessError> {
    if cpu_index >= scheduler::MAX_CPUS || handle.cpu_index() != cpu_index {
        return Err(ProcessError::WrongCpu);
    }
    let mut table = PROCESS_TABLE.lock();
    let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
    if !matches!(process.state, ProcessState::Runnable | ProcessState::Running) {
        return Err(ProcessError::InvalidState);
    }
    let thread = process.threads.iter_mut().flatten()
        .find(|thread| thread.task == handle)
        .ok_or(ProcessError::TaskNotReserved)?;
    if thread.state != ThreadState::Runnable && thread.state != ThreadState::Running {
        return Err(ProcessError::InvalidState);
    }
    thread.state = ThreadState::Running;
    process.state = ProcessState::Running;
    CURRENT_PID[cpu_index].store(pid, Ordering::Release);
    Ok(())
}

/// Retrieve one thread's immutable user entry and stack metadata.
pub fn process_thread(pid: u32, tid: u32) -> Option<ProcessThread> {
    PROCESS_TABLE.lock().get(pid)?.threads.iter().flatten()
        .find(|thread| thread.tid == tid).copied()
}

/// Build the scheduler continuation for a prepared process thread.
/// The returned stack pointer must be passed to publish_process_thread.
pub fn prepare_process_thread(
    pid: u32,
    handle: Ring3TaskHandle,
) -> Result<usize, ProcessError> {
    let allowed = {
        let table = PROCESS_TABLE.lock();
        let process = table.get(pid).ok_or(ProcessError::NotFound)?;
        matches!(process.state, ProcessState::Prepared | ProcessState::Runnable | ProcessState::Running)
            && process.threads.iter().flatten().any(|thread| {
                thread.task == handle && thread.state == ThreadState::Prepared
            })
    };
    if !allowed {
        return Err(ProcessError::TaskNotReserved);
    }
    scheduler::prepare_ring3_task(handle, process_thread_entry)
        .map_err(ProcessError::Scheduler)
}

/// First kernel continuation for every process-owned user thread.
/// It resolves identity from the scheduler's CPU-qualified current handle,
/// activates the matching process thread, then performs the CPL3 IRETQ entry.
extern "C" fn process_thread_entry() {
    let Some(handle) = scheduler::current_ring3_task_handle() else {
        halt_invalid_process_thread();
    };
    let Some(pid) = process_for_task_handle(handle) else {
        halt_invalid_process_thread();
    };
    let Some(thread) = process_thread_for_task_handle(pid, handle) else {
        halt_invalid_process_thread();
    };
    let cpu_index = scheduler::current_cpu_index();
    if activate_process_thread(cpu_index, pid, handle).is_err() {
        halt_invalid_process_thread();
    }

    // Normal processes pass an exclusive, 16-byte-aligned stack top; `fork`
    // captures the exact user RSP at syscall time (8 mod 16 under the SysV
    // ABI). Both are used verbatim so the user entry — or a forked child's
    // deep-copied stack — resumes at the exact offset the creator intended.
    let user_rsp = thread.user_stack;
    // SAFETY: The process owns the mapped executable entry and writable stack;
    // the scheduler restored this task's CR3, GS continuation, TSS and SYSCALL stack.
    // A thread started via `SYS_CLONE` must observe RAX == 0 (like a forked child).
    unsafe { core::arch::asm!("xor rax, rax", options(nostack)); }
    unsafe { crate::interrupts::enter_user_mode(thread.user_entry, user_rsp); }
    // Scheduler-owned Ring 3 exits use the non-returning task-exit handoff.
    // Reaching this point indicates an invalid/legacy return path; never return
    // into task_bootstrap and mark a still-owned process thread exited implicitly.
    halt_invalid_process_thread();
}

fn halt_invalid_process_thread() -> ! {
    loop {
        // SAFETY: This is a terminal kernel invariant failure; do not resume user code.
        unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)); }
    }
}

/// Save the interrupt flag and disable interrupts on the current CPU.
/// Host tests run at CPL3 and must not execute `cli`/`sti`.
fn irq_save_disable_flags() -> u64 {
    #[cfg(test)]
    {
        0
    }
    #[cfg(not(test))]
    {
        let flags: u64;
        // SAFETY: CPL0 kernel code; the caller restores IF via irq_restore_flags.
        unsafe {
            core::arch::asm!("pushfq; pop {}", out(reg) flags, options(nomem));
            core::arch::asm!("cli", options(nomem, nostack));
        }
        flags
    }
}

fn irq_restore_flags(flags: u64) {
    #[cfg(not(test))]
    {
        if flags & (1 << 9) != 0 {
            // SAFETY: Restores the interrupt flag captured by irq_save_disable_flags.
            unsafe { core::arch::asm!("sti", options(nomem, nostack)); }
        }
    }
    #[cfg(test)]
    {
        let _ = flags;
    }
}

/// Publish only after the caller has built the complete initial interrupt frame
/// on the reserved task's pinned kernel stack.
pub fn publish_process_task(pid: u32, saved_rsp: usize) -> Result<(), ProcessError> {
    let (handle, address_space_root) = {
        let mut table = PROCESS_TABLE.lock();
        let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
        if process.state != ProcessState::Prepared {
            return Err(ProcessError::InvalidState);
        }
        let handle = process.task.ok_or(ProcessError::TaskNotReserved)?;
        let root = process.address_space_root().ok_or(ProcessError::InvalidState)?;
        process.state = ProcessState::Publishing;
        (handle, root)
    };

    if let Err(error) = scheduler::set_ring3_task_address_space(handle, address_space_root) {
        if let Some(process) = PROCESS_TABLE.lock().get_mut(pid) {
            if process.task == Some(handle) && process.state == ProcessState::Publishing {
                process.state = ProcessState::Prepared;
            }
        }
        return Err(ProcessError::Scheduler(error));
    }

    // A timer interrupt between making the scheduler task runnable and
    // publishing Runnable in the process table would let the new task run while
    // its process record still looks unpublished. Mask interrupts across the
    // two publications on this CPU; the task is CPU-affine to this CPU.
    let flags = irq_save_disable_flags();
    if let Err(error) = scheduler::publish_ring3_task(handle, saved_rsp) {
        if let Some(process) = PROCESS_TABLE.lock().get_mut(pid) {
            if process.task == Some(handle) && process.state == ProcessState::Publishing {
                process.state = ProcessState::Prepared;
            }
        }
        irq_restore_flags(flags);
        return Err(ProcessError::Scheduler(error));
    }

    let result = if let Some(process) = PROCESS_TABLE.lock().get_mut(pid) {
        if process.task == Some(handle) && process.state == ProcessState::Publishing {
            process.state = ProcessState::Runnable;
            if let Some(thread) = process.threads.iter_mut().flatten().find(|thread| thread.task == handle) { thread.state = ThreadState::Runnable; }
            Ok(())
        } else {
            Err(ProcessError::InvalidState)
        }
    } else {
        Err(ProcessError::InvalidState)
    };
    irq_restore_flags(flags);
    result
}

/// Cancel a reservation only while its process remains unpublished.
pub fn cancel_process_task(pid: u32) -> Result<(), ProcessError> {
    let handle = {
        let table = PROCESS_TABLE.lock();
        let process = table.get(pid).ok_or(ProcessError::NotFound)?;
        if process.state != ProcessState::Prepared {
            return Err(ProcessError::InvalidState);
        }
        process.task.ok_or(ProcessError::TaskNotReserved)?
    };

    scheduler::cancel_ring3_reservation(handle).map_err(ProcessError::Scheduler)?;
    let mut table = PROCESS_TABLE.lock();
    let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
    if process.state != ProcessState::Prepared || process.task != Some(handle) {
        return Err(ProcessError::InvalidState);
    }
    process.task = None;
    for slot in process.threads.iter_mut() {
        if let Some(thread) = *slot {
            if thread.task == handle { *slot = None; }
        }
    }
    Ok(())
}

/// Mark a published process as the active owner on `cpu_index` before entering
/// Ring 3. The CPU-qualified handle prevents a cross-CPU activation.
pub fn activate_process(cpu_index: usize, pid: u32) -> Result<(), ProcessError> {
    if cpu_index >= scheduler::MAX_CPUS {
        return Err(ProcessError::WrongCpu);
    }
    let mut table = PROCESS_TABLE.lock();
    let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
    if process.state != ProcessState::Runnable && process.state != ProcessState::Running {
        return Err(ProcessError::InvalidState);
    }
    let handle = process.task.ok_or(ProcessError::TaskNotReserved)?;
    if handle.cpu_index() != cpu_index {
        return Err(ProcessError::WrongCpu);
    }
    process.state = ProcessState::Running;
    if let Some(thread) = process.threads.iter_mut().flatten().find(|thread| thread.task == handle) { thread.state = ThreadState::Running; }
    CURRENT_PID[cpu_index].store(pid, Ordering::Release);
    Ok(())
}

/// Publish a single, idempotent voluntary exit for the current process.
pub fn mark_process_exited(cpu_index: usize, pid: u32, exit_code: u32) -> Result<(), ProcessError> {
    if cpu_index >= scheduler::MAX_CPUS {
        return Err(ProcessError::WrongCpu);
    }
    let mut table = PROCESS_TABLE.lock();
    let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
    if process.state == ProcessState::Exited {
        return Err(ProcessError::AlreadyExited);
    }
    if process.state != ProcessState::Running {
        return Err(ProcessError::InvalidState);
    }
    let handle = process.task.ok_or(ProcessError::TaskNotReserved)?;
    if handle.cpu_index() != cpu_index {
        return Err(ProcessError::WrongCpu);
    }
    for thread in process.threads.iter_mut().flatten() {
        if thread.task == handle {
            thread.state = ThreadState::Exited;
            thread.exit_code = Some(exit_code);
        }
    }
    process.state = ProcessState::Exited;
    process.exit_code = Some(exit_code);
    // Retain the status for the parent's `waitpid`; mutually exclusive with
    // the `mark_thread_exited` hook because both reject an already-exited
    // process. Lock order: PROCESS_TABLE -> WAIT_STATUS.
    record_wait_status(pid, process.ppid, exit_code);
    if CURRENT_PID[cpu_index].load(Ordering::Acquire) == pid {
        CURRENT_PID[cpu_index].store(0, Ordering::Release);
    }
    Ok(())
}

/// Mark one thread exited. Returns true only when every registered thread has
/// exited and the process can enter the deferred-reaping lifecycle.
pub fn mark_thread_exited(
    cpu_index: usize,
    pid: u32,
    handle: Ring3TaskHandle,
    exit_code: u32,
) -> Result<bool, ProcessError> {
    if cpu_index >= scheduler::MAX_CPUS { return Err(ProcessError::WrongCpu); }
    if handle.cpu_index() != cpu_index { return Err(ProcessError::WrongCpu); }
    let mut table = PROCESS_TABLE.lock();
    let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
    if process.state != ProcessState::Running && process.state != ProcessState::Runnable {
        return Err(if process.state == ProcessState::Exited { ProcessError::AlreadyExited } else { ProcessError::InvalidState });
    }
    let thread = process.threads.iter_mut().flatten()
        .find(|thread| thread.task == handle)
        .ok_or(ProcessError::TaskNotReserved)?;
    if thread.state == ThreadState::Exited { return Err(ProcessError::AlreadyExited); }
    let tid = thread.tid;
    thread.state = ThreadState::Exited;
    thread.exit_code = Some(exit_code);

    // Record thread join status for peers waiting on this thread.
    // Lock order: PROCESS_TABLE -> THREAD_JOIN_STATUS.
    record_thread_join_status(pid, tid, exit_code);

    let all_exited = process.threads.iter().flatten().all(|thread| thread.state == ThreadState::Exited);
    if all_exited {
        process.state = ProcessState::Exited;
        // The process exit code is the initial thread's exit code. Using the
        // exit code of whichever sibling happened to exit last would leak a
        // non-zero clone code (e.g. 43) to the parent/shell as the process
        // status even though the main thread exited cleanly.
        let process_exit_code = process.threads.iter().flatten()
            .find(|thread| thread.tid == 1)
            .and_then(|thread| thread.exit_code)
            .unwrap_or(exit_code);
        process.exit_code = Some(process_exit_code);
        // Retain the status for the parent's `waitpid` even after the deferred
        // reaper removes this record. Lock order: PROCESS_TABLE -> WAIT_STATUS.
        record_wait_status(pid, process.ppid, process_exit_code);
        // Only clear CURRENT_PID when the process is actually exiting; sibling
        // threads may still be running on this CPU.
        if CURRENT_PID[cpu_index].load(Ordering::Acquire) == pid {
            CURRENT_PID[cpu_index].store(0, Ordering::Release);
        }
    }
    drop(table);

    // Wake any threads waiting to join this thread.
    wake_thread_join_waiters_for(pid, tid);

    Ok(all_exited)
}

/// Reap an exited process: close its descriptors and destroy its private space.
/// The caller must have switched off the process CR3 before calling.
pub fn reap_process(
    pid: u32,
    allocator: &mut crate::memory::PhysicalFrameAllocator,
) -> Result<(), ProcessError> {
    let mut process = {
        let mut table = PROCESS_TABLE.lock();
        let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
        if process.state != ProcessState::Exited {
            return Err(ProcessError::InvalidState);
        }
        let active_root = if cfg!(test) { 0 } else { cr3_root(unsafe { read_cr3() }) };
        if process.pin_count.load(Ordering::Acquire) != 0
            || process.active_cpu_mask.load(Ordering::Acquire) != 0
            || process
                .address_space_root()
                .is_some_and(|root| active_root == root)
        {
            return Err(ProcessError::ActiveAddressSpace);
        }
        // Close the pin gate while holding the same registry lock used by pin_process.
        process.closing.store(true, Ordering::Release);
        let removed = table.remove(pid).ok_or(ProcessError::NotFound)?;
        drop(table);
        // The process is gone: release any join state still retained for it.
        purge_thread_join_state(pid);
        removed
    };
    let handles = process.file_table.lock().take_all();
    let _ = rootfs::with_root(|vfs| {
        for handle in handles.iter().flatten().copied() {
            let _ = vfs.close(handle);
        }
    });
    let thread_handles: Vec<Ring3TaskHandle> = process
        .threads
        .iter()
        .flatten()
        .map(|thread| thread.task)
        .collect();
    let space = process.address_space.take().ok_or(ProcessError::InvalidState)?;
    // SAFETY: The active CR3 was checked above and the caller owns the allocator.
    unsafe { space.destroy(allocator).map_err(ProcessError::AddressSpace)? }
    // Release every scheduler slot owned by the reaped process so later
    // processes/threads can reuse them.
    for handle in thread_handles {
        let _ = scheduler::release_ring3_task(handle);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ReapEntry {
    pid: u32,
    cpu_index: usize,
    root: u64,
    /// Snapshot of CPUs referencing this space when the exit was published.
    target_mask: u64,
    /// Non-zero while a shootdown has been issued but not fully acknowledged.
    shootdown_generation: u64,
}

/// CPU-affine deferred-destruction queue. The owner CPU briefly takes this lock
/// to pop or requeue an entry, then releases it before any shootdown or allocator
/// work. No scheduler run-queue lock is ever held across these operations.
static REAP_QUEUE: SpinLock<[Option<ReapEntry>; MAX_PROCESSES]> = SpinLock::new([None; MAX_PROCESSES]);
static REAP_ENQUEUED: AtomicU64 = AtomicU64::new(0);
static REAP_DESTROYED: AtomicU64 = AtomicU64::new(0);
static REAP_DEFERRED: AtomicU64 = AtomicU64::new(0);
static REAP_SHOOTDOWNS: AtomicU64 = AtomicU64::new(0);
static REAP_SHOOTDOWN_ACKS: AtomicU64 = AtomicU64::new(0);

/// RAII reader pin: prevents deferred destruction while a context is inspected.
pub struct ProcessPin {
    pid: u32,
    /// Stable while this pin is held: the reaper cannot remove the owning
    /// Process slot until pin_count reaches zero.
    file_table: *const SpinLock<ProcessFileTable>,
}

impl ProcessPin {
    /// Serialize descriptor operations without holding the global process lock.
    pub fn with_file_table<R>(&self, f: impl FnOnce(&mut ProcessFileTable) -> R) -> R {
        // SAFETY: pin_process captures this address while PROCESS_TABLE is
        // locked and increments pin_count before releasing that lock. Both
        // reapers refuse removal while pins remain.
        let table = unsafe { &*self.file_table };
        let mut guard = table.lock();
        f(&mut guard)
    }

    #[cfg(test)]
    fn try_with_file_table<R>(&self, f: impl FnOnce(&mut ProcessFileTable) -> R) -> Option<R> {
        // SAFETY: This is the same pinned pointer invariant as with_file_table.
        let table = unsafe { &*self.file_table };
        let mut guard = table.try_lock()?;
        Some(f(&mut guard))
    }
}

impl Drop for ProcessPin {
    fn drop(&mut self) {
        unpin_process(self.pid);
    }
}

/// Take a reader pin on a live process. A process already being reaped refuses
/// new pins, so a late reader can never keep a destroyed space alive.
pub fn pin_process(pid: u32) -> Option<ProcessPin> {
    let table = PROCESS_TABLE.lock();
    let process = table.get(pid)?;
    if matches!(process.state, ProcessState::Reaping | ProcessState::Reaped)
        || process.closing.load(Ordering::Acquire)
    {
        return None;
    }
    process.pin_count.fetch_add(1, Ordering::AcqRel);
    let file_table = core::ptr::addr_of!(process.file_table);
    Some(ProcessPin { pid, file_table })
}

/// Resolve and pin the currently executing scheduler-owned Ring 3 process.
/// A bare TaskId or CURRENT_PID is insufficient for process-owned resources.
pub fn pin_current_ring3_process() -> Option<(u32, ProcessPin)> {
    let handle = scheduler::current_ring3_task_handle()?;
    let pid = process_for_task_handle(handle)?;
    let pin = pin_process(pid)?;
    Some((pid, pin))
}

pub fn unpin_process(pid: u32) {
    let table = PROCESS_TABLE.lock();
    if let Some(process) = table.get(pid) {
        let _ = process.pin_count.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |count| count.checked_sub(1),
        );
    }
}

/// Record that `cpu_index` installed `root` as CR3. Unknown roots (kernel idle
/// space) are ignored; new activations of a closing space are refused.
pub fn mark_address_space_active(root: u64, cpu_index: usize) -> bool {
    if cpu_index >= scheduler::MAX_CPUS || root == 0 {
        return false;
    }
    let table = PROCESS_TABLE.lock();
    for process in table.get_slots().iter().flatten() {
        if process.address_space_root() == Some(root) && !process.closing.load(Ordering::Acquire) {
            process
                .active_cpu_mask
                .fetch_or(1u64 << cpu_index, Ordering::AcqRel);
            return true;
        }
    }
    false
}

/// Remove `cpu_index` from the active mask of the process owning `root`.
pub fn mark_address_space_inactive(root: u64, cpu_index: usize) -> bool {
    if cpu_index >= scheduler::MAX_CPUS || root == 0 {
        return false;
    }
    let table = PROCESS_TABLE.lock();
    for process in table.get_slots().iter().flatten() {
        if process.address_space_root() == Some(root) {
            process
                .active_cpu_mask
                .fetch_and(!(1u64 << cpu_index), Ordering::AcqRel);
            return true;
        }
    }
    false
}

pub fn process_pin_count(pid: u32) -> Option<usize> {
    let table = PROCESS_TABLE.lock();
    table.get(pid).map(|process| process.pin_count.load(Ordering::Acquire))
}

pub fn process_active_cpu_mask(pid: u32) -> Option<u64> {
    let table = PROCESS_TABLE.lock();
    table.get(pid).map(|process| process.active_cpu_mask.load(Ordering::Acquire))
}

/// Mutably access the current process's private address space together with the
/// live frame allocator. The frame allocator lock is held by the caller
/// (FRAME_ALLOCATOR -> PROCESS_TABLE order, matching `exec`).
pub fn with_current_address_space<R>(
    pid: u32,
    allocator: &mut PhysicalFrameAllocator,
    f: impl FnOnce(&mut AddressSpace, &mut PhysicalFrameAllocator) -> R,
) -> Result<R, ProcessError> {
    let mut table = PROCESS_TABLE.lock();
    let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
    let space = process.address_space.as_mut().ok_or(ProcessError::InvalidState)?;
    Ok(f(space, allocator))
}

/// Move an exited process into the deferred reaper queue. This is the only path
/// from task termination to resource reclamation; it never destroys directly.
pub fn queue_process_for_reap(pid: u32) -> Result<(), ProcessError> {
    let entry = {
        let mut table = PROCESS_TABLE.lock();
        let process = table.get_mut(pid).ok_or(ProcessError::NotFound)?;
        if process.state != ProcessState::Exited {
            return Err(ProcessError::InvalidState);
        }
        let root = process.address_space_root().ok_or(ProcessError::InvalidState)?;
        let cpu_index = process
            .task
            .map(|handle| handle.cpu_index())
            .ok_or(ProcessError::InvalidState)?;
        let target_mask = process.active_cpu_mask.load(Ordering::Acquire);
        process.closing.store(true, Ordering::Release);
        process.state = ProcessState::Reaping;
        ReapEntry { pid, cpu_index, root, target_mask, shootdown_generation: 0 }
    };
    let mut queue = REAP_QUEUE.lock();
    let slot = queue
        .iter_mut()
        .find(|slot| slot.is_none())
        .ok_or(ProcessError::TableFull)?;
    *slot = Some(entry);
    REAP_ENQUEUED.fetch_add(1, Ordering::AcqRel);
    Ok(())
}

fn requeap_entry(entry: ReapEntry) {
    let mut queue = REAP_QUEUE.lock();
    if let Some(slot) = queue.iter_mut().find(|slot| slot.is_none()) {
        *slot = Some(entry);
    }
}

/// Destroy a process that is already in `Reaping` and has no pins or active CPUs.
fn destroy_reaped_process(
    pid: u32,
    allocator: &mut crate::memory::PhysicalFrameAllocator,
) -> Result<(), ProcessError> {
    let mut process = PROCESS_TABLE.lock().remove(pid).ok_or(ProcessError::NotFound)?;
    if process.state != ProcessState::Reaping {
        return Err(ProcessError::InvalidState);
    }
    process.state = ProcessState::Reaped;
    let handles = process.file_table.lock().take_all();
    let _ = rootfs::with_root(|vfs| {
        for handle in handles.iter().flatten().copied() {
            let _ = vfs.close(handle);
        }
    });
    let space = process.address_space.take().ok_or(ProcessError::InvalidState)?;
    // SAFETY: pins and the active CPU mask were checked before destruction, and
    // the shootdown acknowledged every CPU in the snapshot mask.
    unsafe { space.destroy(allocator).map_err(ProcessError::AddressSpace)? }
    // A reaped process owns no further join state or scheduler task slots.
    let thread_handles: Vec<Ring3TaskHandle> = process
        .threads
        .iter()
        .flatten()
        .map(|thread| thread.task)
        .collect();
    purge_thread_join_state(pid);
    for handle in thread_handles {
        let _ = scheduler::release_ring3_task(handle);
    }
    Ok(())
}

/// Drain this CPU's reaper entries. Entries with outstanding pins or active CPUs
/// are requeued without taking any scheduler lock or waiting for an ACK inside
/// the queue lock.
pub fn drain_reaper(
    cpu_index: usize,
    allocator: &mut crate::memory::PhysicalFrameAllocator,
) -> Result<usize, ProcessError> {
    if cpu_index >= scheduler::MAX_CPUS {
        return Err(ProcessError::WrongCpu);
    }
    let mut taken = [None; MAX_PROCESSES];
    {
        let mut queue = REAP_QUEUE.lock();
        let mut used = 0;
        for slot in queue.iter_mut() {
            if let Some(entry) = *slot {
                if entry.cpu_index == cpu_index {
                    taken[used] = Some(entry);
                    used += 1;
                    *slot = None;
                }
            }
        }
    }

    let mut destroyed = 0;
    for entry in taken.iter().flatten().copied() {
        let mut entry = entry;
        let ready = {
            let table = PROCESS_TABLE.lock();
            let Some(process) = table.get(entry.pid) else { continue };
            process.pin_count.load(Ordering::Acquire) == 0
                && process.active_cpu_mask.load(Ordering::Acquire) == 0
        };
        // A pending shootdown is checked without spin-waiting. The entry returns
        // to the queue and destruction resumes on a later drain once every
        // remote CPU has acknowledged the generation.
        let pending_shootdown = if entry.shootdown_generation != 0 {
            let status = crate::address_space::tlb_shootdown_status(
                entry.target_mask,
                entry.shootdown_generation,
            );
            status.acks < status.targets
        } else {
            false
        };
        if !ready || pending_shootdown {
            requeap_entry(entry);
            REAP_DEFERRED.fetch_add(1, Ordering::AcqRel);
            continue;
        }
        if entry.shootdown_generation == 0 && entry.target_mask != 0 {
            let stats = crate::address_space::tlb_shootdown(entry.root, entry.target_mask);
            REAP_SHOOTDOWNS.fetch_add(1, Ordering::AcqRel);
            REAP_SHOOTDOWN_ACKS.fetch_add(stats.acks as u64, Ordering::AcqRel);
            if stats.acks < stats.targets {
                entry.shootdown_generation = stats.generation;
                requeap_entry(entry);
                REAP_DEFERRED.fetch_add(1, Ordering::AcqRel);
                continue;
            }
        }
        destroy_reaped_process(entry.pid, allocator)?;
        destroyed += 1;
        REAP_DESTROYED.fetch_add(1, Ordering::AcqRel);
    }
    Ok(destroyed)
}

pub fn reaper_pending_count() -> usize {
    REAP_QUEUE.lock().iter().flatten().count()
}

pub fn reaper_enqueued_count() -> u64 {
    REAP_ENQUEUED.load(Ordering::Acquire)
}

pub fn reaper_destroyed_count() -> u64 {
    REAP_DESTROYED.load(Ordering::Acquire)
}

pub fn reaper_deferred_count() -> u64 {
    REAP_DEFERRED.load(Ordering::Acquire)
}

pub fn reaper_shootdown_count() -> u64 {
    REAP_SHOOTDOWNS.load(Ordering::Acquire)
}

pub fn reaper_shootdown_ack_count() -> u64 {
    REAP_SHOOTDOWN_ACKS.load(Ordering::Acquire)
}

pub fn current_process(cpu_index: usize) -> Option<u32> {
    CURRENT_PID
        .get(cpu_index)
        .map(|pid| pid.load(Ordering::Acquire))
        .filter(|pid| *pid != 0)
}

pub fn process_state(pid: u32) -> Option<ProcessState> {
    PROCESS_TABLE.lock().get(pid).map(|process| process.state)
}

/// PML4 root of the process's currently owned address space, for diagnostics
/// and lifecycle tests.
pub fn process_address_space_root(pid: u32) -> Option<u64> {
    PROCESS_TABLE.lock().get(pid).and_then(|process| process.address_space_root())
}

pub fn process_exit_code(pid: u32) -> Option<u32> {
    PROCESS_TABLE.lock().get(pid).and_then(|process| process.exit_code)
}

pub fn process_task_handle(pid: u32) -> Option<Ring3TaskHandle> {
    PROCESS_TABLE.lock().get(pid).and_then(|process| process.task)
}

/// Snapshot the process-owned thread records for diagnostics and lifecycle tests.
pub fn process_threads(pid: u32) -> Option<[Option<ProcessThread>; MAX_THREADS_PER_PROCESS]> {
    PROCESS_TABLE.lock().get(pid).map(|process| process.threads)
}


/// Reverse lookup: which process owns a CPU-qualified scheduler handle?
pub fn process_for_task_handle(handle: Ring3TaskHandle) -> Option<u32> {
    PROCESS_TABLE
        .lock()
        .get_slots()
        .iter()
        .flatten()
        .find(|process| process.threads.iter().flatten().any(|thread| thread.task == handle))
        .map(|process| process.pid)
}

/// Resolve immutable metadata for the thread owning a CPU-qualified handle.
fn process_thread_for_task_handle(pid: u32, handle: Ring3TaskHandle) -> Option<ProcessThread> {
    PROCESS_TABLE.lock().get(pid)?.threads.iter().flatten()
        .find(|thread| thread.task == handle).copied()
}

/// Reverse lookup by the scheduler's local task id.
pub fn process_for_task_id(task_id: TaskId) -> Option<u32> {
    PROCESS_TABLE
        .lock()
        .get_slots()
        .iter()
        .flatten()
        .find(|process| process.threads.iter().flatten().any(|thread| thread.task.task_id() == task_id))
        .map(|process| process.pid)
}

impl ProcessTable {
    fn get_slots(&self) -> &[Option<Process>; MAX_PROCESSES] {
        &self.slots
    }
}

#[cfg(test)]
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub fn reset_reaper_for_test() {
    let mut queue = REAP_QUEUE.lock();
    for slot in queue.iter_mut() {
        *slot = None;
    }
}

#[cfg(test)]
pub fn reset_wait_status_for_test() {
    let mut table = WAIT_STATUS.lock();
    for slot in table.iter_mut() {
        *slot = None;
    }
}

#[cfg(test)]
pub fn reset_thread_join_for_test() {
    let mut queue = THREAD_JOIN_QUEUE.lock();
    for slot in queue.iter_mut() {
        *slot = None;
    }
    let mut table = THREAD_JOIN_STATUS.lock();
    for slot in table.iter_mut() {
        *slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::file_descriptors::FileTableError;

    extern "C" fn noop_task() {}

    fn prepare_scheduler() {
        scheduler::initialize_for_process_test();
        NEXT_CONTEXT_ID.store(1, Ordering::Release);
        PROCESS_TABLE.lock().reset_for_test();
        reset_reaper_for_test();
        reset_wait_status_for_test();
        reset_thread_join_for_test();
    }

    #[test]
    fn process_to_task_binding_is_bidirectional_and_exclusive() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle) = create_process_with_task(
            0,
            AddressSpace::for_test(0x1000),
            0x2000,
            0x3000,
            ProcessFileTable::new(),
        )
        .unwrap();

        assert_eq!(process_task_handle(pid), Some(handle));
        assert_eq!(process_thread(pid, 1).unwrap().user_entry, 0x2000);
        assert_eq!(process_thread(pid, 1).unwrap().user_stack, 0x3000);
        assert_eq!(process_for_task_handle(handle), Some(pid));
        assert_eq!(process_for_task_id(handle.task_id()), Some(pid));
        assert_eq!(process_state(pid), Some(ProcessState::Prepared));

        let saved_rsp = scheduler::prepare_ring3_task(handle, noop_task).unwrap();
        publish_process_task(pid, saved_rsp).unwrap();
        assert_eq!(process_state(pid), Some(ProcessState::Runnable));
        activate_process(0, pid).unwrap();
        assert_eq!(current_process(0), Some(pid));
        mark_process_exited(0, pid, 42).unwrap();
        assert_eq!(process_state(pid), Some(ProcessState::Exited));
        assert_eq!(process_task_handle(pid), Some(handle));
        assert_eq!(process_for_task_handle(handle), Some(pid));
        assert_eq!(current_process(0), None);
        assert_eq!(mark_process_exited(0, pid, 43), Err(ProcessError::AlreadyExited));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn distinct_processes_own_independent_descriptor_tables() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();
        let first_pid = create_prepared_process(
            0,
            AddressSpace::for_test(0xD100), 0xE100, 0xF100, ProcessFileTable::new(),
        ).unwrap();
        let second_pid = create_prepared_process(
            0,
            AddressSpace::for_test(0xD200), 0xE200, 0xF200, ProcessFileTable::new(),
        ).unwrap();
        let first = pin_process(first_pid).unwrap();
        let second = pin_process(second_pid).unwrap();

        let first_fd = first.with_file_table(|table| table.insert(crate::vfs::FileHandle(41)).unwrap());
        let second_fd = second.with_file_table(|table| table.insert(crate::vfs::FileHandle(99)).unwrap());
        assert_eq!(first_fd, crate::file_descriptors::FIRST_FILE_DESCRIPTOR);
        assert_eq!(second_fd, crate::file_descriptors::FIRST_FILE_DESCRIPTOR);
        assert_eq!(first.with_file_table(|table| table.get(first_fd)), Ok(crate::vfs::FileHandle(41)));
        assert_eq!(second.with_file_table(|table| table.get(second_fd)), Ok(crate::vfs::FileHandle(99)));
        assert_eq!(first.with_file_table(|table| table.remove(first_fd)), Ok(crate::vfs::FileHandle(41)));
        assert_eq!(first.with_file_table(|table| table.get(first_fd)), Err(FileTableError::BadDescriptor));
        assert_eq!(second.with_file_table(|table| table.get(second_fd)), Ok(crate::vfs::FileHandle(99)));

        drop(first);
        drop(second);
        scheduler::reset_for_process_test();
    }

    #[test]
    fn read_and_close_on_one_process_are_serialized() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();
        let pid = create_prepared_process(
            0,
            AddressSpace::for_test(0xD300), 0xE300, 0xF300, ProcessFileTable::new(),
        ).unwrap();
        let initial_pin = pin_process(pid).unwrap();
        let fd = initial_pin.with_file_table(|table| {
            table.insert(crate::vfs::FileHandle(123)).unwrap()
        });
        drop(initial_pin);

        let (read_started_tx, read_started_rx) = std::sync::mpsc::channel();
        let (release_read_tx, release_read_rx) = std::sync::mpsc::channel();
        let read_thread = std::thread::spawn(move || {
            let pin = pin_process(pid).unwrap();
            pin.with_file_table(|table| {
                let handle = table.get(fd).unwrap();
                read_started_tx.send(handle).unwrap();
                release_read_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
                assert_eq!(table.get(fd), Ok(handle));
                handle
            })
        });

        let read_handle = read_started_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert_eq!(read_handle, crate::vfs::FileHandle(123));
        let close_pin = pin_process(pid).unwrap();
        assert!(close_pin.try_with_file_table(|table| table.remove(fd)).is_none());

        release_read_tx.send(()).unwrap();
        assert_eq!(read_thread.join().unwrap(), read_handle);
        assert_eq!(close_pin.with_file_table(|table| table.remove(fd)), Ok(read_handle));
        assert_eq!(
            close_pin.with_file_table(|table| table.get(fd)),
            Err(FileTableError::BadDescriptor),
        );
        drop(close_pin);
        scheduler::reset_for_process_test();
    }

    #[test]
    fn deferred_task_reservation_registers_the_initial_thread() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();
        let pid = create_prepared_process(
            0,
            AddressSpace::for_test(0xD000),
            0xE000,
            0xF000,
            ProcessFileTable::new(),
        ).unwrap();
        let handle = reserve_process_task(pid).unwrap();
        let threads = process_threads(pid).unwrap();
        assert_eq!(threads.iter().flatten().count(), 1);
        assert_eq!(threads[0].unwrap().task, handle);
        assert_eq!(threads[0].unwrap().user_stack, 0xF000);
        cancel_process_task(pid).unwrap();
        assert_eq!(process_threads(pid).unwrap().iter().flatten().count(), 0);
        scheduler::reset_for_process_test();
    }

    #[test]
    fn process_starts_with_one_owned_thread_and_reaps_only_after_final_exit() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle) = create_process_with_task(
            0,
            AddressSpace::for_test(0xA000),
            0xB000,
            0xC000,
            ProcessFileTable::new(),
        ).unwrap();
        let threads = process_threads(pid).unwrap();
        assert_eq!(threads.iter().flatten().count(), 1);
        let initial = threads[0].unwrap();
        assert_eq!(initial.tid, 1);
        assert_eq!(initial.state, ThreadState::Prepared);
        assert_eq!(initial.task, handle);
        assert_eq!(initial.user_stack, 0xC000);

        let saved_rsp = scheduler::prepare_ring3_task(handle, noop_task).unwrap();
        publish_process_task(pid, saved_rsp).unwrap();
        activate_process(0, pid).unwrap();
        assert_eq!(mark_thread_exited(0, pid, handle, 9), Ok(true));
        assert_eq!(process_state(pid), Some(ProcessState::Exited));
        assert_eq!(process_threads(pid).unwrap()[0].unwrap().state, ThreadState::Exited);
        scheduler::reset_for_process_test();
    }

    #[test]
    fn failed_publication_rolls_back_and_a_stale_handle_cannot_be_reused() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle) = create_process_with_task(
            0,
            AddressSpace::for_test(0x4000),
            0x5000,
            0x6000,
            ProcessFileTable::new(),
        )
        .unwrap();

        assert_eq!(
            publish_process_task(pid, 1),
            Err(ProcessError::Scheduler(SchedulerError::InvalidSavedStack))
        );
        assert_eq!(process_state(pid), Some(ProcessState::Prepared));
        assert_eq!(process_task_handle(pid), Some(handle));

        // The failed publication did not consume the reservation: a valid retry works.
        let saved_rsp = scheduler::prepare_ring3_task(handle, noop_task).unwrap();
        publish_process_task(pid, saved_rsp).unwrap();
        assert_eq!(process_state(pid), Some(ProcessState::Runnable));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn pins_and_active_cpu_mask_defer_reaper_destruction() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();
        let deferred_before = reaper_deferred_count();

        let (pid, handle) = create_process_with_task(
            0,
            AddressSpace::for_test(0x7000),
            0x8000,
            0x9000,
            ProcessFileTable::new(),
        )
        .unwrap();
        let saved_rsp = scheduler::prepare_ring3_task(handle, noop_task).unwrap();
        publish_process_task(pid, saved_rsp).unwrap();
        activate_process(0, pid).unwrap();

        assert!(mark_address_space_active(0x7000, 0));
        assert_eq!(process_active_cpu_mask(pid), Some(1));
        let pin = pin_process(pid).unwrap();
        assert_eq!(process_pin_count(pid), Some(1));

        mark_process_exited(0, pid, 7).unwrap();
        queue_process_for_reap(pid).unwrap();
        assert_eq!(process_state(pid), Some(ProcessState::Reaping));
        assert!(pin_process(pid).is_none());
        assert_eq!(reaper_pending_count(), 1);

        // No allocator work is done while a pin or an active CPU still exists.
        let mut allocator = crate::memory::PhysicalFrameAllocator::empty();
        assert_eq!(drain_reaper(0, &mut allocator), Ok(0));
        assert_eq!(reaper_pending_count(), 1);
        assert!(reaper_deferred_count() > deferred_before);

        drop(pin);
        assert!(mark_address_space_inactive(0x7000, 0));
        assert_eq!(process_pin_count(pid), Some(0));
        assert_eq!(process_active_cpu_mask(pid), Some(0));

        // The reaper queue is drained by CPU affinity; a different CPU must not
        // consume this owner's entry.
        assert_eq!(drain_reaper(1, &mut allocator), Ok(0));
        assert_eq!(reaper_pending_count(), 1);
        scheduler::reset_for_process_test();
    }

    #[test]
    fn exec_target_requires_a_single_threaded_running_process_on_this_cpu() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle) = create_process_with_task(
            0,
            AddressSpace::for_test(0x51000),
            0x52000,
            0x53000,
            ProcessFileTable::new(),
        )
        .unwrap();
        // A prepared process is not yet an exec target.
        assert_eq!(exec_target_handle(pid), Err(ProcessError::InvalidState));
        // An unknown pid is not a target of this CPU either.
        assert_eq!(exec_target_handle(pid + 999), Err(ProcessError::NotFound));

        let saved_rsp = scheduler::prepare_ring3_task(handle, noop_task).unwrap();
        publish_process_task(pid, saved_rsp).unwrap();
        // Published but not yet running on this CPU: still not a target.
        assert_eq!(exec_target_handle(pid), Err(ProcessError::InvalidState));

        activate_process(0, pid).unwrap();
        assert_eq!(exec_target_handle(pid), Ok(handle));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn exec_replace_swaps_the_space_and_updates_thread_metadata() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle) = create_process_with_task(
            0,
            AddressSpace::for_test(0x61000),
            0x62000,
            0x63000,
            ProcessFileTable::new(),
        )
        .unwrap();
        let saved_rsp = scheduler::prepare_ring3_task(handle, noop_task).unwrap();
        publish_process_task(pid, saved_rsp).unwrap();
        activate_process(0, pid).unwrap();

        let old_space = exec_replace_process(
            pid,
            AddressSpace::for_test(0x69000),
            0x6A000,
            0x6B000,
        )
        .expect("a running single-threaded process is a valid exec target");
        assert_eq!(old_space.root(), 0x61000);
        assert_eq!(process_state(pid), Some(ProcessState::Running));
        assert_eq!(process_task_handle(pid), Some(handle));
        assert_eq!(process_address_space_root(pid), Some(0x69000));
        let thread = process_thread(pid, 1).expect("the initial thread survives exec");
        assert_eq!(thread.tid, 1);
        assert_eq!(thread.task, handle);
        assert_eq!(thread.user_entry, 0x6A000);
        assert_eq!(thread.user_stack, 0x6B000);
        // The replacement keeps the process a valid exec target.
        assert_eq!(exec_target_handle(pid), Ok(handle));

        scheduler::reset_for_process_test();
    }

    #[test]
    fn reaping_requires_a_terminal_process() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, _handle) = create_process_with_task(
            0,
            AddressSpace::for_test(0x7000),
            0x8000,
            0x9000,
            ProcessFileTable::new(),
        )
        .unwrap();

        // No allocator is needed on the invalid-state path.
        let mut allocator = crate::memory::PhysicalFrameAllocator::empty();
        assert_eq!(
            reap_process(pid, &mut allocator),
            Err(ProcessError::InvalidState)
        );
        assert_eq!(process_state(pid), Some(ProcessState::Prepared));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn wait_status_is_recorded_for_the_parent_and_consumed_exactly_once() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        record_wait_status(7, 3, 42);
        // Another parent's status is invisible, and a wrong child does not match.
        assert_eq!(take_wait_status(4, -1), None);
        assert_eq!(take_wait_status(3, 8), None);
        // The specific child matches; the status is consumed exactly once.
        assert_eq!(take_wait_status(3, 7), Some((7, 42)));
        assert_eq!(take_wait_status(3, 7), None);
        // Any-child selection (`pid < 0`) works for remaining entries.
        record_wait_status(9, 3, 1);
        assert_eq!(take_wait_status(3, -1), Some((9, 1)));
        // A status with no parent (ppid 0) is never recorded.
        record_wait_status(11, 0, 5);
        assert_eq!(take_wait_status(0, -1), None);
        scheduler::reset_for_process_test();
    }

    #[test]
    fn wait_status_table_evicts_the_oldest_entry_when_full() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        for pid in 1..=(MAX_PROCESSES as u32) {
            record_wait_status(pid, 1, pid * 10);
        }
        // The table is full; the newest record evicts the oldest entry.
        record_wait_status(99, 1, 990);
        assert_eq!(take_wait_status(1, 1), None);
        assert_eq!(take_wait_status(1, 2), Some((2, 20)));
        assert_eq!(take_wait_status(1, 99), Some((99, 990)));
        // Any-child returns the next remaining entry (pid 3).
        assert_eq!(take_wait_status(1, -1), Some((3, 30)));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn final_thread_exit_retains_the_status_for_the_parent() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle) = create_process_with_task(
            5, // parent pid
            AddressSpace::for_test(0xA000),
            0xB000,
            0xC000,
            ProcessFileTable::new(),
        )
        .unwrap();
        let saved_rsp = prepare_process_thread(pid, handle).unwrap();
        publish_process_task(pid, saved_rsp).unwrap();
        activate_process(0, pid).unwrap();

        assert_eq!(mark_thread_exited(0, pid, handle, 77), Ok(true));
        // The retained status survives reaping and is consumed exactly once.
        assert_eq!(take_wait_status(5, pid as i64), Some((pid, 77)));
        assert_eq!(take_wait_status(5, pid as i64), None);
        // A non-parent cannot see it.
        record_wait_status(pid, 6, 1);
        assert_eq!(take_wait_status(7, -1), None);
        scheduler::reset_for_process_test();
    }

    /// Add a second runnable thread to `pid` without touching page tables.
    /// Host tests cannot allocate user stacks (there is no identity-mapped page
    /// table root), so the thread record and scheduler reservation are created
    /// directly while preserving the production thread lifecycle contract.
    fn add_test_thread(pid: u32) -> (u32, Ring3TaskHandle) {
        let handle = scheduler::reserve_ring3_task(next_context_ref()).unwrap();
        let mut table = PROCESS_TABLE.lock();
        let process = table.get_mut(pid).unwrap();
        let slot = process.threads.iter().position(Option::is_none).unwrap();
        let tid = process.next_tid;
        process.next_tid = tid.checked_add(1).unwrap();
        process.threads[slot] = Some(ProcessThread {
            tid,
            state: ThreadState::Prepared,
            task: handle,
            user_entry: 0xD000,
            user_stack: 0xE000,
            exit_code: None,
        });
        (tid, handle)
    }

    /// Create a process with one thread, then add and publish a second thread.
    fn setup_two_threads_with_parent(ppid: u32) -> (u32, Ring3TaskHandle, Ring3TaskHandle, u32) {
        let (pid, handle1) = create_process_with_task(
            ppid,
            AddressSpace::for_test(0xA000),
            0xB000,
            0xC000,
            ProcessFileTable::new(),
        )
        .unwrap();
        let saved_rsp1 = prepare_process_thread(pid, handle1).unwrap();
        publish_process_task(pid, saved_rsp1).unwrap();
        activate_process(0, pid).unwrap();

        let (tid2, handle2) = add_test_thread(pid);
        let saved_rsp2 = prepare_process_thread(pid, handle2).unwrap();
        publish_process_thread(pid, handle2, saved_rsp2).unwrap();

        (pid, handle1, handle2, tid2)
    }

    fn setup_two_threads() -> (u32, Ring3TaskHandle, Ring3TaskHandle, u32) {
        setup_two_threads_with_parent(0)
    }

    #[test]
    fn join_thread_returns_exit_code_for_already_exited_target() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle1, handle2, _tid2) = setup_two_threads();

        // Thread 1 exits with code 42 (not the final thread, so process stays alive).
        assert_eq!(mark_thread_exited(0, pid, handle1, 42), Ok(false));
        assert_eq!(process_state(pid), Some(ProcessState::Running));
        assert_eq!(process_thread(pid, 1).unwrap().state, ThreadState::Exited);

        // Thread 2 joins the already-exited thread 1 and collects its exit code.
        assert_eq!(join_thread(0, pid, handle2, 1), Ok(42));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn join_thread_double_join_is_rejected() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle1, handle2, _tid2) = setup_two_threads();

        assert_eq!(mark_thread_exited(0, pid, handle1, 42), Ok(false));

        // First join collects the exit code.
        assert_eq!(join_thread(0, pid, handle2, 1), Ok(42));
        // Second join on the same thread is rejected (already consumed).
        assert_eq!(join_thread(0, pid, handle2, 1), Err(ProcessError::AlreadyExited));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn join_thread_rejects_self_join() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle, _handle2, _tid2) = setup_two_threads();

        assert_eq!(join_thread(0, pid, handle, 1), Err(ProcessError::InvalidState));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn join_thread_rejects_nonexistent_tid() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle, _handle2, _tid2) = setup_two_threads();

        assert_eq!(join_thread(0, pid, handle, 9999), Err(ProcessError::NotFound));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn join_thread_detects_deadlock_on_mutual_wait() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle1, handle2, tid2) = setup_two_threads();

        // Thread 1 is registered as waiting for thread 2.
        register_thread_join_wait(pid, tid2, handle1).unwrap();

        // Thread 2 attempts to join thread 1: mutual wait cycle detected.
        assert_eq!(join_thread(0, pid, handle2, 1), Err(ProcessError::Deadlock));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn join_waiter_is_released_and_status_retained_when_target_exits() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle1, handle2, tid2) = setup_two_threads();

        // Thread 1 blocks waiting for thread 2.
        register_thread_join_wait(pid, tid2, handle1).unwrap();
        assert!(THREAD_JOIN_QUEUE.lock().iter().any(Option::is_some));

        // Thread 2 exits with 43: the waiter entry is removed (no leak in the
        // bounded queue) and the status is retained for exactly one collection.
        assert_eq!(mark_thread_exited(0, pid, handle2, 43), Ok(false));
        assert!(THREAD_JOIN_QUEUE.lock().iter().all(Option::is_none));
        assert_eq!(take_thread_join_status(pid, tid2), Some((tid2, 43)));
        assert_eq!(take_thread_join_status(pid, tid2), None);
        scheduler::reset_for_process_test();
    }

    #[test]
    fn join_waiter_for_another_process_is_preserved() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid_a, _handle_a1, handle_a2, tid_a2) = setup_two_threads();
        let (pid_b, handle_b1, handle_b2, tid_b2) = setup_two_threads();

        // Same numeric TID in two processes: waking A's tid must not consume B's waiter.
        assert_eq!(tid_a2, tid_b2);
        register_thread_join_wait(pid_b, tid_b2, handle_b1).unwrap();

        assert_eq!(mark_thread_exited(0, pid_a, handle_a2, 7), Ok(false));
        assert!(THREAD_JOIN_QUEUE.lock().iter().flatten().any(|entry| {
            entry.pid == pid_b && entry.target_tid == tid_b2 && entry.waiter == handle_b1
        }));

        // B's waiter is still registered and B's status was not recorded by A.
        assert_eq!(take_thread_join_status(pid_a, tid_a2), Some((tid_a2, 7)));
        assert_eq!(take_thread_join_status(pid_b, tid_b2), None);

        // B's exit now wakes its own waiter and records its own status.
        assert_eq!(mark_thread_exited(0, pid_b, handle_b2, 9), Ok(false));
        assert!(THREAD_JOIN_QUEUE.lock().iter().all(Option::is_none));
        assert_eq!(take_thread_join_status(pid_b, tid_b2), Some((tid_b2, 9)));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn reap_purges_thread_join_state_for_the_process() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle1, handle2, tid2) = setup_two_threads();

        // Thread 2 exits with a retained status; thread 1 remains alive.
        assert_eq!(mark_thread_exited(0, pid, handle2, 44), Ok(false));
        assert_eq!(take_thread_join_status(pid, tid2), Some((tid2, 44)));

        // Reap the process after the final thread exits. The final thread's own
        // join status is retained until the process is removed.
        assert_eq!(mark_thread_exited(0, pid, handle1, 0), Ok(true));
        record_thread_join_status(pid, tid2, 44);
        assert!(THREAD_JOIN_STATUS.lock().iter().any(Option::is_some));

        let mut allocator = crate::memory::PhysicalFrameAllocator::empty();
        assert_eq!(reap_process(pid, &mut allocator), Ok(()));
        // The removed process leaves no retained join state behind.
        assert!(THREAD_JOIN_QUEUE.lock().iter().all(Option::is_none));
        assert!(THREAD_JOIN_STATUS.lock().iter().all(Option::is_none));
        assert!(PROCESS_TABLE.lock().get(pid).is_none());
        scheduler::reset_for_process_test();
    }

    #[test]
    fn reap_releases_ring3_task_slots_for_reuse() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle1, handle2, _tid2) = setup_two_threads();
        assert_eq!(handle1.task_id().0, 1);
        assert_eq!(handle2.task_id().0, 2);

        assert_eq!(mark_thread_exited(0, pid, handle1, 0), Ok(false));
        assert_eq!(mark_thread_exited(0, pid, handle2, 0), Ok(true));
        let mut allocator = crate::memory::PhysicalFrameAllocator::empty();
        assert_eq!(reap_process(pid, &mut allocator), Ok(()));

        // Both terminal task slots are released and the lowest free slot is
        // immediately reusable by a later process/thread.
        let reused = scheduler::reserve_ring3_task(next_context_ref()).unwrap();
        assert_eq!(reused.task_id().0, 1);
        scheduler::cancel_ring3_reservation(reused).unwrap();
        scheduler::reset_for_process_test();
    }

    #[test]
    fn final_sibling_exit_does_not_mask_initial_threads_exit_code() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        // Parent pid 5 so the retained waitpid status is observable.
        let (pid, handle1, handle2, _tid2) = setup_two_threads_with_parent(5);

        // Initial thread exits with 0 first; sibling remains.
        assert_eq!(mark_thread_exited(0, pid, handle1, 0), Ok(false));
        assert_eq!(process_state(pid), Some(ProcessState::Running));
        // The final sibling exits with 43 — this exact code leaked to the shell
        // as the process exit code before the fix.
        assert_eq!(mark_thread_exited(0, pid, handle2, 43), Ok(true));
        assert_eq!(process_state(pid), Some(ProcessState::Exited));
        // The process exit code and the retained waitpid status must come from
        // the initial thread (0), not from the last-exiting sibling (43).
        assert_eq!(process_exit_code(pid), Some(0));
        assert_eq!(take_wait_status(5, pid as i64), Some((pid, 0)));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn initial_thread_exits_last_keeps_its_own_exit_code() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle1, handle2, _tid2) = setup_two_threads();

        // Sibling exits with 43 first; initial thread exits with 0 last.
        assert_eq!(mark_thread_exited(0, pid, handle2, 43), Ok(false));
        assert_eq!(mark_thread_exited(0, pid, handle1, 0), Ok(true));
        assert_eq!(process_state(pid), Some(ProcessState::Exited));
        assert_eq!(process_exit_code(pid), Some(0));
        scheduler::reset_for_process_test();
    }

    #[test]
    fn mark_thread_exited_non_final_keeps_process_alive() {
        let _guard = TEST_LOCK.lock().unwrap();
        prepare_scheduler();

        let (pid, handle1, handle2, _tid2) = setup_two_threads();

        // Thread 1 exits; thread 2 still running, process must stay alive.
        assert_eq!(mark_thread_exited(0, pid, handle1, 10), Ok(false));
        assert_eq!(process_state(pid), Some(ProcessState::Running));
        assert_eq!(process_thread(pid, 1).unwrap().state, ThreadState::Exited);
        assert_eq!(process_thread(pid, 2).unwrap().state, ThreadState::Runnable);

        // Thread 2 exits; now all threads exited, process enters Exited.
        // The process status is the initial thread's status (10), not the
        // last-exiting sibling's (20).
        assert_eq!(mark_thread_exited(0, pid, handle2, 20), Ok(true));
        assert_eq!(process_state(pid), Some(ProcessState::Exited));
        assert_eq!(process_exit_code(pid), Some(10));
        scheduler::reset_for_process_test();
    }
}

#[cfg(test)]
impl ProcessTable {
    fn reset_for_test(&mut self) {
        for slot in self.slots.iter_mut() {
            *slot = None;
        }
        self.next_pid = 1;
    }
}
