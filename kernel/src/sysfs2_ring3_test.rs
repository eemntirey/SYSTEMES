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

fn emit_store_rax(code: &mut [u8], length: &mut usize, displacement: i16) {
    let displacement = if displacement >= 128 { displacement - 256 } else { displacement };
    emit(code, length, &[0x48, 0x89, 0x84, 0x24]);
    emit(code, length, &(displacement as i32).to_le_bytes());
}

fn emit_exit(code: &mut [u8], length: &mut usize) {
    emit_imm32(code, length, 0xB8, systemes_kernel::syscall::SYS_EXIT as u32);
    emit(code, length, &[0x31, 0xFF, 0x0F, 0x05, 0x0F, 0x0B]);
}

fn build_program(verify: bool) -> ([u8; 256], usize) {
    let mut code = [0u8; 256];
    let mut length = 0usize;
    let mut create_path_lea = None;
    let mut open_path_lea = None;
    let mut payload_lea = None;

    if verify {
        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_OPEN as u32);
        open_path_lea = Some(emit_lea_rdi(&mut code, &mut length));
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
        create_path_lea = Some(emit_lea_rdi(&mut code, &mut length));
        emit_imm32(&mut code, &mut length, 0xBE, PATH.len() as u32);
        emit(&mut code, &mut length, &[0x0F, 0x05]);
        emit_store_rax(&mut code, &mut length, 0xF8);

        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_OPEN as u32);
        open_path_lea = Some(emit_lea_rdi(&mut code, &mut length));
        emit_imm32(&mut code, &mut length, 0xBE, PATH.len() as u32);
        emit(&mut code, &mut length, &[0x0F, 0x05, 0x49, 0x89, 0xC4]);
        emit_store_rax(&mut code, &mut length, 0xF0);

        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_WRITE as u32);
        emit(&mut code, &mut length, &[0x4C, 0x89, 0xE7]);
        payload_lea = Some(emit_lea_rsi(&mut code, &mut length));
        emit_imm32(&mut code, &mut length, 0xBA, PAYLOAD.len() as u32);
        emit(&mut code, &mut length, &[0x0F, 0x05]);
        emit_store_rax(&mut code, &mut length, 0xE8);

        emit_imm32(&mut code, &mut length, 0xB8, systemes_kernel::syscall::SYS_CLOSE as u32);
        emit(&mut code, &mut length, &[0x4C, 0x89, 0xE7, 0x0F, 0x05]);
        emit_store_rax(&mut code, &mut length, 0xE0);
    }

    // The user program must branch around all embedded path/payload bytes.
    emit_exit(&mut code, &mut length);
    let path_offset = length;
    emit(&mut code, &mut length, PATH);
    if let Some(offset) = create_path_lea {
        let displacement = (path_offset as i32) - (offset as i32 + 7);
        code[offset + 3..offset + 7].copy_from_slice(&displacement.to_le_bytes());
    }
    if let Some(offset) = open_path_lea {
        let displacement = (path_offset as i32) - (offset as i32 + 7);
        code[offset + 3..offset + 7].copy_from_slice(&displacement.to_le_bytes());
    }
    if let Some(offset) = payload_lea {
        let payload_offset = length;
        emit(&mut code, &mut length, PAYLOAD);
        let displacement = (payload_offset as i32) - (offset as i32 + 7);
        code[offset + 3..offset + 7].copy_from_slice(&displacement.to_le_bytes());
    }
    (code, length)
}


const LIFECYCLE_DIR: &[u8] = b"/work";
const LIFECYCLE_TEMP: &[u8] = b"/work/tmp.txt";
const LIFECYCLE_KEEP: &[u8] = b"/lifecycle.txt";
const LIFECYCLE_PRIMARY_READ_BUFFER_DISTANCE: i32 = 512;
const TEMP_PAYLOAD: &[u8] = b"abcdefgh";
const KEEP_PAYLOAD: &[u8] = b"persistent";

fn emit_path_call(
    code: &mut [u8],
    length: &mut usize,
    syscall: u32,
    path_index: usize,
    paths: [&[u8]; 3],
    path_leas: &mut [(usize, usize); 32],
    path_lease_count: &mut usize,
    size: Option<u32>,
    result_slot: i16,
) {
    emit_imm32(code, length, 0xB8, syscall);
    let lea = emit_lea_rdi(code, length);
    path_leas[*path_lease_count] = (lea, path_index);
    *path_lease_count += 1;
    emit_imm32(code, length, 0xBE, paths[path_index].len() as u32);
    if let Some(size) = size {
        emit_imm32(code, length, 0xBA, size);
    }
    emit(code, length, &[0x0F, 0x05]);
    emit_store_rax(code, length, result_slot);
}

fn emit_open_path(
    code: &mut [u8],
    length: &mut usize,
    path_index: usize,
    paths: [&[u8]; 3],
    path_leas: &mut [(usize, usize); 32],
    path_lease_count: &mut usize,
    result_slot: i16,
) {
    emit_imm32(code, length, 0xB8, systemes_kernel::syscall::SYS_OPEN as u32);
    let lea = emit_lea_rdi(code, length);
    path_leas[*path_lease_count] = (lea, path_index);
    *path_lease_count += 1;
    emit_imm32(code, length, 0xBE, paths[path_index].len() as u32);
    emit(code, length, &[0x0F, 0x05, 0x49, 0x89, 0xC4]);
    emit_store_rax(code, length, result_slot);
}

fn emit_close_fd(code: &mut [u8], length: &mut usize, result_slot: i16) {
    emit_imm32(code, length, 0xB8, systemes_kernel::syscall::SYS_CLOSE as u32);
    emit(code, length, &[0x4C, 0x89, 0xE7, 0x0F, 0x05]);
    emit_store_rax(code, length, result_slot);
}

fn emit_write_fd(
    code: &mut [u8],
    length: &mut usize,
    payload: &[u8],
    payload_index: usize,
    payload_leas: &mut [(usize, usize); 4],
    payload_lease_count: &mut usize,
    result_slot: i16,
) {
    emit_imm32(code, length, 0xB8, systemes_kernel::syscall::SYS_WRITE as u32);
    emit(code, length, &[0x4C, 0x89, 0xE7]);
    let lea = emit_lea_rsi(code, length);
    payload_leas[*payload_lease_count] = (lea, payload_index);
    *payload_lease_count += 1;
    emit_imm32(code, length, 0xBA, payload.len() as u32);
    emit(code, length, &[0x0F, 0x05]);
    emit_store_rax(code, length, result_slot);
}

fn emit_read_fd(
    code: &mut [u8],
    length: &mut usize,
    capacity: u32,
    stack_displacement: i32,
    result_slot: i16,
) {
    emit_imm32(code, length, 0xB8, systemes_kernel::syscall::SYS_READ as u32);
    emit(code, length, &[0x4C, 0x89, 0xE7, 0x48, 0x8D, 0xB4, 0x24]);
    emit(code, length, &stack_displacement.to_le_bytes());
    emit_imm32(code, length, 0xBA, capacity);
    emit(code, length, &[0x0F, 0x05]);
    emit_store_rax(code, length, result_slot);
}

pub(crate) fn build_lifecycle_program(verify: bool) -> ([u8; 1024], usize) {
    let mut code = [0u8; 1024];
    let mut length = 0usize;
    let paths = [LIFECYCLE_DIR, LIFECYCLE_TEMP, LIFECYCLE_KEEP];
    let mut path_leas = [(0usize, 0usize); 32];
    let mut path_lease_count = 0usize;
    let mut payload_leas = [(0usize, 0usize); 4];
    let mut payload_lease_count = 0usize;

    if verify {
        emit_open_path(&mut code, &mut length, 2, paths, &mut path_leas, &mut path_lease_count, 0xF8);
        emit_read_fd(
            &mut code,
            &mut length,
            12,
            -LIFECYCLE_PRIMARY_READ_BUFFER_DISTANCE,
            0xF0,
        );
        emit_close_fd(&mut code, &mut length, 0xE8);
        // The temporary directory must remain absent after its removal.
        emit_open_path(&mut code, &mut length, 0, paths, &mut path_leas, &mut path_lease_count, 0xE0);
    } else {
        emit_path_call(&mut code, &mut length, systemes_kernel::syscall::SYS_MKDIR as u32, 0,
            paths, &mut path_leas, &mut path_lease_count, None, 0xF8);
        emit_path_call(&mut code, &mut length, systemes_kernel::syscall::SYS_CREATE as u32, 1,
            paths, &mut path_leas, &mut path_lease_count, None, 0xF0);
        emit_open_path(&mut code, &mut length, 1, paths, &mut path_leas, &mut path_lease_count, 0xE8);
        emit_path_call(&mut code, &mut length, systemes_kernel::syscall::SYS_UNLINK as u32, 1,
            paths, &mut path_leas, &mut path_lease_count, None, 0xE0);
        emit_write_fd(&mut code, &mut length, TEMP_PAYLOAD, 0, &mut payload_leas, &mut payload_lease_count, 0xD8);
        emit_close_fd(&mut code, &mut length, 0xD0);

        emit_open_path(&mut code, &mut length, 1, paths, &mut path_leas, &mut path_lease_count, 0xC8);
        emit_path_call(&mut code, &mut length, systemes_kernel::syscall::SYS_TRUNCATE as u32, 1,
            paths, &mut path_leas, &mut path_lease_count, Some(3), 0xC0);
        emit_close_fd(&mut code, &mut length, 0xB8);
        emit_open_path(&mut code, &mut length, 1, paths, &mut path_leas, &mut path_lease_count, 0xB0);
        // Keep readback away from result slots written by later syscalls.
        emit_read_fd(
            &mut code,
            &mut length,
            8,
            -LIFECYCLE_PRIMARY_READ_BUFFER_DISTANCE,
            0xA8,
        );
        emit_close_fd(&mut code, &mut length, 0xA0);
        emit_path_call(&mut code, &mut length, systemes_kernel::syscall::SYS_UNLINK as u32, 1,
            paths, &mut path_leas, &mut path_lease_count, None, 0x98);
        emit_path_call(&mut code, &mut length, systemes_kernel::syscall::SYS_RMDIR as u32, 0,
            paths, &mut path_leas, &mut path_lease_count, None, 0x90);
        emit_open_path(&mut code, &mut length, 0, paths, &mut path_leas, &mut path_lease_count, 0x88);

        emit_path_call(&mut code, &mut length, systemes_kernel::syscall::SYS_CREATE as u32, 2,
            paths, &mut path_leas, &mut path_lease_count, None, 0x80);
        emit_open_path(&mut code, &mut length, 2, paths, &mut path_leas, &mut path_lease_count, -136);
        emit_write_fd(&mut code, &mut length, KEEP_PAYLOAD, 1, &mut payload_leas, &mut payload_lease_count, -144);
        emit_close_fd(&mut code, &mut length, -152);
        emit_path_call(&mut code, &mut length, systemes_kernel::syscall::SYS_TRUNCATE as u32, 2,
            paths, &mut path_leas, &mut path_lease_count, Some(4), -160);
        emit_path_call(&mut code, &mut length, systemes_kernel::syscall::SYS_TRUNCATE as u32, 2,
            paths, &mut path_leas, &mut path_lease_count, Some(12), -168);
        emit_open_path(&mut code, &mut length, 2, paths, &mut path_leas, &mut path_lease_count, -176);
        emit_read_fd(&mut code, &mut length, 12, -256, -184);
        emit_close_fd(&mut code, &mut length, -192);
    }

    emit_exit(&mut code, &mut length);
    let mut path_offsets = [0usize; 3];
    for (index, path) in paths.iter().enumerate() {
        path_offsets[index] = length;
        emit(&mut code, &mut length, path);
    }
    let payloads = [TEMP_PAYLOAD, KEEP_PAYLOAD];
    let mut payload_offsets = [0usize; 2];
    for (index, payload) in payloads.iter().enumerate() {
        payload_offsets[index] = length;
        emit(&mut code, &mut length, payload);
    }
    for (lea, path_index) in path_leas[..path_lease_count].iter().copied() {
        let displacement = (path_offsets[path_index] as i32) - (lea as i32 + 7);
        code[lea + 3..lea + 7].copy_from_slice(&displacement.to_le_bytes());
    }
    for (lea, payload_index) in payload_leas[..payload_lease_count].iter().copied() {
        let displacement = (payload_offsets[payload_index] as i32) - (lea as i32 + 7);
        code[lea + 3..lea + 7].copy_from_slice(&displacement.to_le_bytes());
    }
    (code, length)
}

pub fn run(
    allocator: &mut PhysicalFrameAllocator,
    kernel_root: u64,
    verify: bool,
    lifecycle: bool,
) -> Result<(), &'static [u8]> {
    let phase = if verify { b"verify" as &[u8] } else { b"write" as &[u8] };
    unsafe {
        debug_write(b"SYSTEMES_TEST: Ring 3 SYSFS2 persistence phase ");
        debug_write(phase);
        debug_write(b" started\r\n");
    }

    let free_pages_before = allocator.free_pages();
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic allocate code frame begin\r\n"); }
    let code_frame = allocator.allocate_frame()
        .ok_or(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 code frame unavailable\r\n" as &'static [u8])?;
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic allocate code frame done\r\n"); }
    let stack_frame = allocator.allocate_frame()
        .ok_or(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 stack frame unavailable\r\n" as &'static [u8])?;
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic allocate stack frame done\r\n"); }
    let page_size = systemes_kernel::memory::PAGE_SIZE;
    if code_frame % page_size != 0 || stack_frame % page_size != 0
        || code_frame >= IDENTITY_MAP_BYTES || stack_frame >= IDENTITY_MAP_BYTES
    {
        return Err(b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 test frame invalid\r\n");
    }

    let (code, code_len) = if lifecycle {
        build_lifecycle_program(verify)
    } else {
        let (small, length) = build_program(verify);
        let mut expanded = [0u8; 1024];
        expanded[..length].copy_from_slice(&small[..length]);
        (expanded, length)
    };
    unsafe {
        core::ptr::write_bytes(code_frame as *mut u8, 0, page_size as usize);
        core::ptr::write_bytes(stack_frame as *mut u8, 0, page_size as usize);
        core::ptr::copy_nonoverlapping(code.as_ptr(), code_frame as *mut u8, code_len);
    }

    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic address space create begin\r\n"); }
    let mut space = unsafe { AddressSpace::create(allocator, kernel_root) }
        .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 address space creation failed\r\n" as &'static [u8])?;
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic address space create done\r\n"); }
    unsafe {
        debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic code map begin\r\n");
        space.map_user_page(allocator, CODE_ADDRESS, code_frame, UserPagePermissions::ReadOnlyExecute)
            .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 code mapping failed\r\n" as &'static [u8])?;
        debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic code map done\r\n");
        debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic stack map begin\r\n");
        space.map_user_page(allocator, STACK_ADDRESS, stack_frame, UserPagePermissions::ReadWriteNoExecute)
            .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 stack mapping failed\r\n" as &'static [u8])?;
        debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic stack map done\r\n");
    }

    let user_rsp = STACK_ADDRESS + page_size - 16;
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic process create/reserve begin\r\n"); }
    let (pid, handle) = systemes_kernel::process::create_process_with_task(
        space,
        CODE_ADDRESS,
        user_rsp,
        systemes_kernel::file_descriptors::ProcessFileTable::new(),
    ).map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 process creation failed\r\n" as &'static [u8])?;
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic process create/reserve done\r\n"); }
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic task prepare begin\r\n"); }
    let saved_rsp = systemes_kernel::process::prepare_process_thread(pid, handle)
        .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 task preparation failed\r\n" as &'static [u8])?;
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic task prepare done\r\n"); }
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic task publish begin\r\n"); }
    systemes_kernel::process::publish_process_task(pid, saved_rsp)
        .map_err(|_| b"SYSTEMES_KERNEL_FAIL: SYSFS2 Ring 3 task publication failed\r\n" as &'static [u8])?;
    unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 diagnostic task publish done\r\n"); }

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
    let mut result_slots = [0u64; 24];
    for (index, slot) in result_slots.iter_mut().enumerate() {
        *slot = unsafe {
            core::ptr::read_volatile(
                (stack_base + page_bytes as u64 - 16 - ((index as u64 + 1) * 8)) as *const u64
            )
        };
    }
    let read_slot = |offset: u64| result_slots[(offset / 8 - 1) as usize];

    let mut readback = [0u8; PAYLOAD.len()];
    for (index, byte) in readback.iter_mut().enumerate() {
        *byte = unsafe {
            core::ptr::read_volatile((stack_base + page_bytes as u64 - 16 - 64 + index as u64) as *const u8)
        };
    }
    let mut lifecycle_primary = [0u8; 12];
    let mut lifecycle_secondary = [0u8; 12];
    for index in 0..12 {
        lifecycle_primary[index] = unsafe {
            core::ptr::read_volatile(
                (stack_base + page_bytes as u64 - 16
                    - LIFECYCLE_PRIMARY_READ_BUFFER_DISTANCE as u64
                    + index as u64) as *const u8,
            )
        };
        lifecycle_secondary[index] = unsafe {
            core::ptr::read_volatile((stack_base + page_bytes as u64 - 16 - 256 + index as u64) as *const u8)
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
    if lifecycle {
        let no_entry = (-2i64) as u64;
        if verify {
            if read_slot(8) < systemes_kernel::file_descriptors::FIRST_FILE_DESCRIPTOR as u64
                || read_slot(16) != 12
                || read_slot(24) != 0
                || read_slot(32) != no_entry
            {
                return Err(b"SYSTEMES_KERNEL_FAIL: Ring 3 lifecycle reboot verification failed\r\n");
            }
            if &lifecycle_primary[..4] != b"pers" || lifecycle_primary[4..].iter().any(|byte| *byte != 0) {
                return Err(b"SYSTEMES_KERNEL_FAIL: Ring 3 truncate growth exposed nonzero data\r\n");
            }
            unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 Ring 3 lifecycle reboot READ verified\r\n"); }
        } else {
            if read_slot(8) != 0 || read_slot(16) != 0
                || read_slot(24) < systemes_kernel::file_descriptors::FIRST_FILE_DESCRIPTOR as u64
                || read_slot(32) != (-16i64) as u64
                || read_slot(40) != TEMP_PAYLOAD.len() as u64
                || read_slot(48) != 0
                || read_slot(56) < systemes_kernel::file_descriptors::FIRST_FILE_DESCRIPTOR as u64
                || read_slot(64) != 0 || read_slot(72) != 0
                || read_slot(80) < systemes_kernel::file_descriptors::FIRST_FILE_DESCRIPTOR as u64
                || read_slot(88) != 3 || read_slot(96) != 0
                || read_slot(104) != 0 || read_slot(112) != 0
                || read_slot(120) != no_entry
                || read_slot(128) != 0
                || read_slot(136) < systemes_kernel::file_descriptors::FIRST_FILE_DESCRIPTOR as u64
                || read_slot(144) != KEEP_PAYLOAD.len() as u64
                || read_slot(152) != 0 || read_slot(160) != 0
                || read_slot(168) != 0
                || read_slot(176) < systemes_kernel::file_descriptors::FIRST_FILE_DESCRIPTOR as u64
                || read_slot(184) != 12 || read_slot(192) != 0
            {
                return Err(b"SYSTEMES_KERNEL_FAIL: Ring 3 lifecycle syscall sequence failed\r\n");
            }
            if &lifecycle_primary[..3] != b"abc" {
                return Err(b"SYSTEMES_KERNEL_FAIL: Ring 3 partial truncate content mismatch\r\n");
            }
            if &lifecycle_secondary[..4] != b"pers" || lifecycle_secondary[4..].iter().any(|byte| *byte != 0) {
                return Err(b"SYSTEMES_KERNEL_FAIL: Ring 3 truncate growth content mismatch\r\n");
            }
            unsafe { debug_write(b"SYSTEMES_TEST: SYSFS2 Ring 3 MKDIR/CREATE/WRITE/TRUNCATE/UNLINK/RMDIR verified\r\n"); }
        }
    } else if verify {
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

/// Host-side layout contract for the lifecycle program: syscall result slots
/// and SYS_READ stack buffers live on the same user stack, so a slot that
/// overlaps a buffer silently overwrites the bytes just read from disk
/// (`Ring 3 partial truncate content mismatch` in QEMU).
#[cfg(test)]
mod layout_tests {
    use super::*;

    /// `[start, end)` ranges of `lea rsi, [rsp + disp32]` read buffers, each
    /// followed by the `mov edx, capacity` of SYS_READ.
    fn read_buffers(code: &[u8]) -> alloc::vec::Vec<(i32, i32)> {
        let mut buffers = alloc::vec::Vec::new();
        let mut index = 0;
        while index + 13 <= code.len() {
            if code[index..index + 4] == [0x48, 0x8D, 0xB4, 0x24] {
                let displacement =
                    i32::from_le_bytes(code[index + 4..index + 8].try_into().unwrap());
                assert_eq!(
                    code[index + 8], 0xBA,
                    "read buffer lea must be followed by mov edx, capacity"
                );
                let capacity =
                    u32::from_le_bytes(code[index + 9..index + 13].try_into().unwrap());
                buffers.push((displacement, displacement + capacity as i32));
                index += 13;
            } else {
                index += 1;
            }
        }
        buffers
    }

    /// `[start, end)` ranges of `mov [rsp + disp32], rax` result slots.
    fn result_stores(code: &[u8]) -> alloc::vec::Vec<(i32, i32)> {
        let mut stores = alloc::vec::Vec::new();
        let mut index = 0;
        while index + 8 <= code.len() {
            if code[index..index + 4] == [0x48, 0x89, 0x84, 0x24] {
                let displacement =
                    i32::from_le_bytes(code[index + 4..index + 8].try_into().unwrap());
                stores.push((displacement, displacement + 8));
                index += 8;
            } else {
                index += 1;
            }
        }
        stores
    }

    fn assert_layout_is_disjoint(verify: bool) {
        let (program, length) = build_lifecycle_program(verify);
        let code = &program[..length];
        let buffers = read_buffers(code);
        let stores = result_stores(code);
        assert!(!buffers.is_empty(), "lifecycle program must read into a stack buffer");
        assert!(stores.len() >= 4, "lifecycle program must store syscall results");
        for (store_start, store_end) in &stores {
            for (buffer_start, buffer_end) in &buffers {
                assert!(
                    *store_end <= *buffer_start || *buffer_end <= *store_start,
                    "syscall result store [{store_start}, {store_end}) overlaps read \
                     buffer [{buffer_start}, {buffer_end}): the store overwrites bytes \
                     that SYS_READ returned"
                );
            }
        }
    }

    #[test]
    fn lifecycle_write_program_does_not_store_over_the_read_buffer() {
        assert_layout_is_disjoint(false);
    }

    #[test]
    fn lifecycle_verify_program_does_not_store_over_the_read_buffer() {
        assert_layout_is_disjoint(true);
    }
}