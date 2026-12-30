//! Feature-gated Ring 3 integration test for SYS_OPEN/SYS_READ/SYS_CLOSE.

use super::*;

pub fn run(
    allocator: &mut PhysicalFrameAllocator,
    kernel_root: u64,
) -> Result<(), &'static [u8]> {
    const CODE_ADDRESS: u64 = USER_BASE + 0x80_0000;
    const STACK_ADDRESS: u64 = USER_BASE + 0x80_1000;

    fn emit(code: &mut [u8], length: &mut usize, bytes: &[u8]) {
        let end = *length + bytes.len();
        code[*length..end].copy_from_slice(bytes);
        *length = end;
    }

    fn emit_imm32(code: &mut [u8], length: &mut usize, opcode: u8, value: u32) {
        emit(code, length, &[opcode]);
        emit(code, length, &value.to_le_bytes());
    }

    fn emit_lea_rdi(code: &mut [u8], length: &mut usize) -> usize {
        let offset = *length;
        emit(code, length, &[0x48, 0x8D, 0x3D, 0, 0, 0, 0]);
        offset
    }

    fn emit_read_buffer(code: &mut [u8], length: &mut usize) {
        emit(code, length, &[0x48, 0x8D, 0x74, 0x24, 0xC0]); // lea rsi,[rsp-64]
    }

    fn emit_store_rax(code: &mut [u8], length: &mut usize, displacement: u8) {
        emit(code, length, &[0x48, 0x89, 0x44, 0x24, displacement]);
    }

    // SAFETY: The debug console is initialized before the feature-gated test is called.
    unsafe { debug_write(b"SYSTEMES_TEST: user file syscall test start\r\n"); }
    let free_pages_before = allocator.free_pages();
    let code_frame = allocator.allocate_frame()
        .ok_or(b"SYSTEMES_KERNEL_FAIL: user FS code frame unavailable\r\n" as &'static [u8])?;
    let stack_frame = allocator.allocate_frame()
        .ok_or(b"SYSTEMES_KERNEL_FAIL: user FS stack frame unavailable\r\n" as &'static [u8])?;
    let page_size = systemes_kernel::memory::PAGE_SIZE;
    if code_frame % page_size != 0 || stack_frame % page_size != 0
        || code_frame >= IDENTITY_MAP_BYTES || stack_frame >= IDENTITY_MAP_BYTES
    {
        return Err(b"SYSTEMES_KERNEL_FAIL: user FS test frame invalid\r\n");
    }

    let mut code = [0u8; 256];
    let mut code_len = 0usize;

    emit_imm32(&mut code, &mut code_len, 0xB8, systemes_kernel::syscall::SYS_OPEN as u32);
    let hello_lea = emit_lea_rdi(&mut code, &mut code_len);
    emit_imm32(&mut code, &mut code_len, 0xBE, 10);
    emit(&mut code, &mut code_len, &[0x0F, 0x05]); // open /hello.txt
    emit(&mut code, &mut code_len, &[0x49, 0x89, 0xC4]); // mov r12,rax

    emit_imm32(&mut code, &mut code_len, 0xB8, systemes_kernel::syscall::SYS_READ as u32);
    emit(&mut code, &mut code_len, &[0x4C, 0x89, 0xE7]); // mov rdi,r12
    emit_read_buffer(&mut code, &mut code_len);
    emit_imm32(&mut code, &mut code_len, 0xBA, 6);
    emit(&mut code, &mut code_len, &[0x0F, 0x05]);
    emit_store_rax(&mut code, &mut code_len, 0xF8); // [rsp-8] = read count

    emit_imm32(&mut code, &mut code_len, 0xB8, systemes_kernel::syscall::SYS_READ as u32);
    emit(&mut code, &mut code_len, &[0x4C, 0x89, 0xE7]);
    emit_read_buffer(&mut code, &mut code_len);
    emit_imm32(&mut code, &mut code_len, 0xBA, 1);
    emit(&mut code, &mut code_len, &[0x0F, 0x05]);
    emit_store_rax(&mut code, &mut code_len, 0xE0); // [rsp-32] = EOF count

    emit_imm32(&mut code, &mut code_len, 0xB8, systemes_kernel::syscall::SYS_CLOSE as u32);
    emit(&mut code, &mut code_len, &[0x4C, 0x89, 0xE7]);
    emit(&mut code, &mut code_len, &[0x0F, 0x05]);
    emit_store_rax(&mut code, &mut code_len, 0xF0); // [rsp-16] = close result

    emit_imm32(&mut code, &mut code_len, 0xB8, systemes_kernel::syscall::SYS_OPEN as u32);
    let absent_lea = emit_lea_rdi(&mut code, &mut code_len);
    emit_imm32(&mut code, &mut code_len, 0xBE, 7);
    emit(&mut code, &mut code_len, &[0x0F, 0x05]);
    emit_store_rax(&mut code, &mut code_len, 0xE8); // [rsp-24] = ENOENT result

    // Deliberately leave one successful descriptor open: SYS_EXIT's reaper
    // must close it before the VFS handle pool can be fully reused.
    emit_imm32(&mut code, &mut code_len, 0xB8, systemes_kernel::syscall::SYS_OPEN as u32);
    let leaked_lea = emit_lea_rdi(&mut code, &mut code_len);
    emit_imm32(&mut code, &mut code_len, 0xBE, 10);
    emit(&mut code, &mut code_len, &[0x0F, 0x05]);

    emit_imm32(&mut code, &mut code_len, 0xB8, systemes_kernel::syscall::SYS_EXIT as u32);
    emit(&mut code, &mut code_len, &[0x31, 0xFF, 0x0F, 0x05, 0x0F, 0x0B]);

    // SAFETY: The debug console is initialized before the feature-gated test is called.
    unsafe { debug_write(b"SYSTEMES_TEST: user file syscall test program encoded\r\n"); }
    let hello_path_offset = code_len;
    emit(&mut code, &mut code_len, b"/hello.txt");
    let absent_path_offset = code_len;
    emit(&mut code, &mut code_len, b"/absent");
    let leaked_path_offset = code_len;
    emit(&mut code, &mut code_len, b"/hello.txt");
    let hello_disp = (hello_path_offset as i32) - (hello_lea as i32 + 7);
    let absent_disp = (absent_path_offset as i32) - (absent_lea as i32 + 7);
    let leaked_disp = (leaked_path_offset as i32) - (leaked_lea as i32 + 7);
    code[hello_lea + 3..hello_lea + 7].copy_from_slice(&hello_disp.to_le_bytes());
    code[absent_lea + 3..absent_lea + 7].copy_from_slice(&absent_disp.to_le_bytes());
    code[leaked_lea + 3..leaked_lea + 7].copy_from_slice(&leaked_disp.to_le_bytes());

    // SAFETY: These are fresh identity-mapped physical frames owned by the allocator.
    unsafe {
        core::ptr::write_bytes(code_frame as *mut u8, 0, page_size as usize);
        core::ptr::write_bytes(stack_frame as *mut u8, 0, page_size as usize);
        core::ptr::copy_nonoverlapping(code.as_ptr(), code_frame as *mut u8, code_len);
    }
    // SAFETY: The allocator and kernel root are valid during this single-core boot test.
    let mut space = unsafe { AddressSpace::create(allocator, kernel_root) }
        .map_err(|_| b"SYSTEMES_KERNEL_FAIL: user FS address space creation failed\r\n" as &'static [u8])?;
    // SAFETY: Both mappings use aligned allocated frames and addresses inside the user window.
    unsafe {
        space.map_user_page(allocator, CODE_ADDRESS, code_frame, UserPagePermissions::ReadOnlyExecute)
            .map_err(|_| b"SYSTEMES_KERNEL_FAIL: user FS code mapping failed\r\n" as &'static [u8])?;
        space.map_user_page(allocator, STACK_ADDRESS, stack_frame, UserPagePermissions::ReadWriteNoExecute)
            .map_err(|_| b"SYSTEMES_KERNEL_FAIL: user FS stack mapping failed\r\n" as &'static [u8])?;
    }

    let user_rsp = STACK_ADDRESS + page_size - 16;

    // Transfer ownership of the address space and its mapped frames to a
    // scheduler-owned Process so file syscalls resolve the real Ring 3 identity.
    let (pid, handle) = systemes_kernel::process::create_process_with_task(
        0,
        space,
        CODE_ADDRESS,
        user_rsp,
        systemes_kernel::file_descriptors::ProcessFileTable::new(),
    ).map_err(|_| b"SYSTEMES_KERNEL_FAIL: user FS process creation failed\r\n" as &'static [u8])?;
    let saved_rsp = systemes_kernel::process::prepare_process_thread(pid, handle)
        .map_err(|_| b"SYSTEMES_KERNEL_FAIL: user FS task preparation failed\r\n" as &'static [u8])?;
    systemes_kernel::process::publish_process_task(pid, saved_rsp)
        .map_err(|_| b"SYSTEMES_KERNEL_FAIL: user FS task publication failed\r\n" as &'static [u8])?;

    unsafe { debug_write(b"SYSTEMES_TEST: entering scheduler-owned Ring 3 file syscall test\r\n"); }
    // The boot continuation remains runnable as the synchronous observer. The
    // process exits through the non-returning task handoff and resumes this loop.
    unsafe { asm!("sti", options(nomem, nostack)); }
    loop {
        match systemes_kernel::process::process_state(pid) {
            Some(systemes_kernel::process::ProcessState::Exited)
            | Some(systemes_kernel::process::ProcessState::Reaping) => break,
            Some(_) => systemes_kernel::scheduler::yield_now(),
            None => return Err(b"SYSTEMES_KERNEL_FAIL: user FS process disappeared before exit\r\n"),
        }
    }
    unsafe { debug_write(b"SYSTEMES_TEST: Ring 3 file syscall task returned to observer\r\n"); }
    let exit_status = systemes_kernel::process::process_exit_code(pid)
        .ok_or(b"SYSTEMES_KERNEL_FAIL: user FS process exit status missing\r\n" as &'static [u8])?;

    // The process is queued for deferred reaping, so its stack frame remains
    // owned and identity-mapped until the assertions have copied their results.
    let stack_base = stack_frame as u64;
    let page_bytes = page_size as usize;
    let read_count = unsafe { core::ptr::read_volatile((stack_base + page_bytes as u64 - 24) as *const u64) };
    let close_result = unsafe { core::ptr::read_volatile((stack_base + page_bytes as u64 - 32) as *const u64) };
    let missing_result = unsafe { core::ptr::read_volatile((stack_base + page_bytes as u64 - 40) as *const u64) };
    let eof_count = unsafe { core::ptr::read_volatile((stack_base + page_bytes as u64 - 48) as *const u64) };
    let mut contents = [0u8; 6];
    for (index, byte) in contents.iter_mut().enumerate() {
        *byte = unsafe { core::ptr::read_volatile((stack_base + page_bytes as u64 - 80 + index as u64) as *const u8) };
    }

    let reaped = systemes_kernel::process::drain_reaper(
        systemes_kernel::scheduler::current_cpu_index(),
        allocator,
    ).map_err(|_| b"SYSTEMES_KERNEL_FAIL: user FS process reaping failed\r\n" as &'static [u8])?;
    if reaped != 1 {
        return Err(b"SYSTEMES_KERNEL_FAIL: user FS process was not reclaimed\r\n");
    }
    if allocator.free_pages() != free_pages_before {
        return Err(b"SYSTEMES_KERNEL_FAIL: user FS process frame leak\r\n");
    }
    // The VFS has a fixed pool of 16 handles. All 16 must be reusable after
    // the process exits with one descriptor intentionally left open.
    let all_vfs_handles_reclaimed = systemes_kernel::rootfs::with_root(|vfs| {
        let mut handles: [Option<systemes_kernel::vfs::FileHandle>; 16] = [None; 16];
        for slot in &mut handles {
            match vfs.open("/hello.txt") {
                Ok(handle) => *slot = Some(handle),
                Err(_) => return false,
            }
        }
        for handle in handles.into_iter().flatten() {
            if vfs.close(handle).is_err() { return false; }
        }
        true
    });
    if all_vfs_handles_reclaimed != Some(true) {
        return Err(b"SYSTEMES_KERNEL_FAIL: SYS_EXIT did not reclaim all VFS handles\r\n");
    }
    unsafe { debug_write(b"SYSTEMES_TEST: SYS_EXIT reaper reclaimed every VFS handle\r\n"); }

    if exit_status != 0 || read_count != 6 || eof_count != 0 || close_result != 0
        || missing_result != systemes_kernel::syscall::ERROR_NO_ENTRY || contents != *b"hello\n"
    {
        return Err(b"SYSTEMES_KERNEL_FAIL: user SYS_OPEN/READ/CLOSE assertions failed\r\n");
    }
    // SAFETY: The debug console is initialized and the user test has returned to ring 0.
    unsafe { debug_write(b"SYSTEMES_TEST: user SYS_OPEN/READ/CLOSE succeeded\r\n"); }
    Ok(())
}
