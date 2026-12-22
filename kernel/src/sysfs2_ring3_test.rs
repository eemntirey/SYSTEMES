//! End-to-end Ring 3 SYS_CREATE/SYS_WRITE persistence test for SYSFS2.

use super::*;

const CODE_ADDRESS: u64 = USER_BASE + 0x80_0000;
const STACK_ADDRESS: u64 = USER_BASE + 0x80_1000;
const PATH: &[u8] = b"/persist.txt";
const PAYLOAD: &[u8] = b"ring3 durable payload\n";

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

fn emit_lea_rsi(code: &mut [u8], length: &mut usize) -> usize {
    let offset = *length;
    emit(code, length, &[0x48, 0x8D, 0x35, 0, 0, 0, 0]);
    offset
}

fn emit_store_rax(code: &mut [u8], length: &mut usize, displacement: u8) {
    emit(code, length, &[0x48, 0x89, 0x44, 0x24, displacement]);
}

fn emit_exit(code: &mut [u8], length: &mut usize) {
    emit_imm32(code, length, 0xB8, systemes_kernel::syscall::SYS_EXIT as u32);
    emit(code, length, &[0x31, 0xFF, 0x0F, 0x05, 0x0F, 0x0B]);
}

fn build_program(verify: bool) -> ([u8; 256], usize, [usize; 2]) {
    let mut code = [0u8; 256];
    let mut length = 0usize;
    let mut path_lea = 0usize;
    let mut payload_lea = 0usize;

    if verify {
        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_OPEN as u32);
        path_lea = emit_lea_rdi(&mut code, &mut length);
        emit_imm32(&mut code, &mut length, 0xBE, PATH.len() as u32);
        emit(&mut code, &mut length, &[0x0F, 0x05, 0x49, 0x89, 0xC4]);
        emit_store_rax(&mut code, &mut length, 0xF8);

        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_READ as u32);
        emit(&mut code, &mut length, &[0x4C, 0x89, 0xE7, 0x48, 0x8D, 0x74, 0x24, 0xC0]);
        emit_imm32(&mut code, &mut length, 0xBA, PAYLOAD.len() as u32);
        emit(&mut code, &mut length, &[0x0F, 0x05]);
        emit_store_rax(&mut code, &mut length, 0xF0);

        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_CLOSE as u32);
        emit(&mut code, &mut length, &[0x4C, 0x89, 0xE7, 0x0F, 0x05]);
        emit_store_rax(&mut code, &mut length, 0xE8);
    } else {
        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_CREATE as u32);
        path_lea = emit_lea_rdi(&mut code, &mut length);
        emit_imm32(&mut code, &mut length, 0xBE, PATH.len() as u32);
        emit(&mut code, &mut length, &[0x0F, 0x05]);
        emit_store_rax(&mut code, &mut length, 0xF8);

        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_OPEN as u32);
        let open_lea = emit_lea_rdi(&mut code, &mut length);
        emit_imm32(&mut code, &mut length, 0xBE, PATH.len() as u32);
        emit(&mut code, &mut length, &[0x0F, 0x05, 0x49, 0x89, 0xC4]);
        emit_store_rax(&mut code, &mut length, 0xF0);

        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_WRITE as u32);
        emit(&mut code, &mut length, &[0x4C, 0x89, 0xE7]);
        payload_lea = emit_lea_rsi(&mut code, &mut length);
        emit_imm32(&mut code, &mut length, 0xBA, PAYLOAD.len() as u32);
        emit(&mut code, &mut length, &[0x0F, 0x05]);
        emit_store_rax(&mut code, &mut length, 0xE8);

        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_CLOSE as u32);
        emit(&mut code, &mut length, &[0x4C, 0x89, 0xE7, 0x0F, 0x05]);
        emit_store_rax(&mut code, &mut length, 0xE0);

        // The second RIP-relative path reference is patched to the same path.
        let path_offset = length;
        emit(&mut code, &mut length, PATH);
        let path_disp = (path_offset as i32) - (open_lea as i32 + 7);
        code[open_lea + 3..open_lea + 7].copy_from_slice(&path_disp.to_le_bytes());
    }

    let path_offset = length;
    emit(&mut code, &mut length, PATH);
    if verify {
        let path_disp = (path_offset as i32) - (path_lea as i32 + 7);
        code[path_lea + 3..path_lea + 7].copy_from_slice(&path_disp.to_le_bytes());
    } else {
        let path_disp = (path_offset as i32) - (path_lea as i32 + 7);
        code[path_lea + 3..path_lea + 7].copy_from_slice(&path_disp.to_le_bytes());
        let payload_offset = length;
        emit(&mut code, &mut length, PAYLOAD);
        let payload_disp = (payload_offset as i32) - (payload_lea as i32 + 7);
        code[payload_lea + 3..payload_lea + 7].copy_from_slice(&payload_disp.to_le_bytes());
    }

    emit_exit(&mut code, &mut length);
    (code, length, [path_offset, length])
}

pub fn run(
    allocator: &mut PhysicalFrameAllocator,
    kernel_root: u64,
    verify: bool,
) -> Result<(), &'static [u8]> {
    let phase = if verify { b"verify" as &[u8] } else { b"write" as &[u8] };
    unsafe {
        debug_write(b"SYSTEMES_TEST: Ring 3 SYSFS2 persistence phase ");
        debug_write(phase);
        debug_write(b" started\r\n");
    }

    let free_pages_before = allocator.free_pages();
    let code_frame = allocator.allocate_frame()
        .ok_or(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 code frame unavailable\r\n" as &'static [u8])?;
    let stack_frame = allocator.allocate_frame()
        .ok_or(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 stack frame unavailable\r\n" as &'static [u8])?;
    let page_size = systemes_kernel::memory::PAGE_SIZE;
    if code_frame % page_size != 0 || stack_frame % page_size != 0
        || code_frame >= IDENTITY_MAP_BYTES || stack_frame >= IDENTITY_MAP_BYTES
    {
        return Err(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 test frame invalid\r\n");
    }

    let (code, code_len, _) = build_program(verify);
    unsafe {
        core::ptr::write_bytes(code_frame as *mut u8, 0, page_size as usize);
        core::ptr::write_bytes(stack_frame as *mut u8, 0, page_size as usize);
        core::ptr::copy_nonoverlapping(code.as_ptr(), code_frame as *mut u8, code_len);
    }

    let mut space = unsafe { AddressSpace::create(allocator, kernel_root) }
        .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 address space creation failed\r\n" as &'static [u8])?;
    unsafe {
        space.map_user_page(allocator, CODE_ADDRESS, code_frame, UserPagePermissions::ReadOnlyExecute)
            .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 code mapping failed\r\n" as &'static [u8])?;
        space.map_user_page(allocator, STACK_ADDRESS, stack_frame, UserPagePermissions::ReadWriteNoExecute)
            .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 stack mapping failed\r\n" as &'static [u8])?;
    }

    let user_rsp = STACK_ADDRESS + page_size - 16;
    let (pid, handle) = systemes_kernel::process::create_process_with_task(
        space,
        CODE_ADDRESS,
        user_rsp,
        systemes_kernel::file_descriptors::ProcessFileTable::new(),
    ).map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 process creation failed\r\n" as &'static [u8])?;
    let saved_rsp = systemes_kernel::process::prepare_process_thread(pid, handle)
        .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 task preparation failed\r\n" as &'static [u8])?;
    systemes_kernel::process::publish_process_task(pid, saved_rsp)
        .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 task publication failed\r\n" as &'static [u8])?;

    unsafe { debug_write(b"SYSTEMES_TEST: entering SYSFS2 Ring 3 syscall process\r\n"); }
    unsafe { asm!("sti", options(nomem, nostack)); }
    loop {
        match systemes_kernel::process::process_state(pid) {
            Some(systemes_kernel::process::ProcessState::Exited)
            | Some(systemes_kernel::process::ProcessState::Reaping) => break,
            Some(_) => systemes_kernel::scheduler::yield_now(),
            None => return Err(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 process disappeared\r\n"),
        }
    }

    let exit_status = systemes_kernel::process::process_exit_code(pid)
        .ok_or(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 process exit status missing\r\n" as &'static [u8])?;
    let stack_base = stack_frame as u64;
    let page_bytes = page_size as usize;
    let read_slot = |offset: u64| unsafe {
        core::ptr::read_volatile((stack_base + page_bytes as u64 - 16 - offset) as *const u64)
    };
    let mut readback = [0u8; PAYLOAD.len()];
    for (index, byte) in readback.iter_mut().enumerate() {
        *byte = unsafe {
            core::ptr::read_volatile((stack_base + page_bytes as u64 - 16 - 64 + index as u64) as *const u8)
        };
    }

    let reaped = systemes_kernel::process::drain_reaper(
        systemes_kernel::scheduler::current_cpu_index(),
        allocator,
    ).map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 process reaping failed\r\n" as &'static [u8])?;
    if reaped != 1 || allocator.free_pages() != free_pages_before {
        return Err(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 process resources leaked\r\n");
    }

    if exit_status != 0 {
        return Err(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 process returned failure status\r\n");
    }
    if verify {
        if read_slot(8) < systemes_kernel::file_descriptors::FIRST_FILE_DESCRIPTOR as u64
            || read_slot(16) != PAYLOAD.len() as u64
            || read_slot(24) != 0
            || readback != *PAYLOAD
        {
            return Err(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 OPEN/READ/CLOSE verification failed\r\n");
        }
        unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 Ring 3 reboot OPEN/READ/CLOSE verified\r\n"); }
    } else {
        if read_slot(8) != 0
            || read_slot(16) < systemes_kernel::file_descriptors::FIRST_FILE_DESCRIPTOR as u64
            || read_slot(24) != PAYLOAD.len() as u64
            || read_slot(32) != 0
        {
            return Err(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 CREATE/OPEN/WRITE/CLOSE failed\r\n");
        }
        unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 Ring 3 CREATE/OPEN/WRITE/CLOSE committed\r\n"); }
    }

    Ok(())
}
