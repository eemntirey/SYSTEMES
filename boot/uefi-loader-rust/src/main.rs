//! SYSTEMES UEFI boot loader (Rust, no_std).
//!
//! Reads `\EFI\BOOT\KERNEL.BIN` from the boot volume, reserves and fills the
//! kernel's physical range at 0x0200_0000, collects the UEFI memory map, ACPI
//! RSDP and GOP framebuffer, exits Boot Services and enters the kernel with
//! the System V ABI and a `BootInfo` pointer.

#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::c_void;
use core::panic::PanicInfo;

type Handle = *mut c_void;
type Status = usize;
type Char16 = u16;

const KERNEL_LOAD_ADDRESS: u64 = 0x0200_0000;
include!(concat!(env!("OUT_DIR"), "/kernel_image_bytes.rs"));
const MEMORY_MAP_CAPACITY: usize = 128 * 1024;

const EFI_SUCCESS: Status = 0;
const EFI_INVALID_PARAMETER: Status = 0x8000_0000_0000_0002;
const EFI_BUFFER_TOO_SMALL: Status = 0x8000_0000_0000_0005;
const EFI_END_OF_FILE: Status = 0x8000_0000_0000_0004;

const ALLOCATE_ADDRESS: u32 = 2;
const EFI_LOADER_CODE: u32 = 1;
const EFI_LOADER_DATA: u32 = 2;

const FILE_MODE_READ: u64 = 1;

fn is_error(status: Status) -> bool {
    status & (1usize << 63) != 0
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

impl Guid {
    const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
        Self { data1, data2, data3, data4 }
    }
}

const LOADED_IMAGE_GUID: Guid =
    Guid::new(0x5b1b31a1, 0x9562, 0x11d2, [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const SIMPLE_FILE_SYSTEM_GUID: Guid =
    Guid::new(0x964e5b22, 0x6459, 0x11d2, [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const GRAPHICS_OUTPUT_GUID: Guid =
    Guid::new(0x9042a9de, 0x23dc, 0x4a38, [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a]);
const ACPI20_GUID: Guid =
    Guid::new(0x8868e871, 0xe4f1, 0x11d3, [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81]);
const ACPI10_GUID: Guid =
    Guid::new(0xeb9d2d30, 0x2d88, 0x11d3, [0x9a, 0x16, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d]);
const FILE_INFO_GUID: Guid =
    Guid::new(0x09576e92, 0x6d3f, 0x11d2, [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);

fn guid_eq(a: &Guid, b: &Guid) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

#[repr(C)]
struct TableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

#[repr(C)]
struct SimpleTextOutput {
    reset: usize,
    output_string: unsafe extern "efiapi" fn(*mut SimpleTextOutput, *const Char16) -> Status,
    test_string: usize,
    query_mode: usize,
    set_mode: usize,
    set_attribute: usize,
    clear_screen: usize,
    set_cursor_position: usize,
    enable_cursor: usize,
    mode: usize,
}

#[repr(C)]
struct ConfigurationTable {
    vendor_guid: Guid,
    vendor_table: *mut c_void,
}

#[repr(C)]
struct SystemTable {
    hdr: TableHeader,
    firmware_vendor: *const Char16,
    firmware_revision: u32,
    console_in_handle: Handle,
    con_in: *mut c_void,
    console_out_handle: Handle,
    con_out: *mut SimpleTextOutput,
    standard_error_handle: Handle,
    std_err: *mut c_void,
    runtime_services: *mut c_void,
    boot_services: *mut BootServices,
    number_of_table_entries: usize,
    configuration_table: *mut ConfigurationTable,
}

type AllocatePagesFn = unsafe extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status;
type GetMemoryMapFn =
    unsafe extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status;
type AllocatePoolFn = unsafe extern "efiapi" fn(u32, usize, *mut *mut u8) -> Status;
type FreePoolFn = unsafe extern "efiapi" fn(*mut u8) -> Status;
type HandleProtocolFn = unsafe extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status;
type LocateProtocolFn =
    unsafe extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Status;
type ExitBootServicesFn = unsafe extern "efiapi" fn(Handle, usize) -> Status;
type SetWatchdogTimerFn = unsafe extern "efiapi" fn(usize, u64, usize, *mut c_void) -> Status;

#[repr(C)]
struct BootServices {
    hdr: TableHeader,
    raise_tpl: usize,
    restore_tpl: usize,
    allocate_pages: AllocatePagesFn,
    free_pages: usize,
    get_memory_map: GetMemoryMapFn,
    allocate_pool: AllocatePoolFn,
    free_pool: FreePoolFn,
    create_event: usize,
    set_timer: usize,
    wait_for_event: usize,
    signal_event: usize,
    close_event: usize,
    check_event: usize,
    install_protocol_interface: usize,
    reinstall_protocol_interface: usize,
    uninstall_protocol_interface: usize,
    handle_protocol: HandleProtocolFn,
    reserved: usize,
    register_protocol_notify: usize,
    locate_handle: usize,
    locate_device_path: usize,
    install_configuration_table: usize,
    load_image: usize,
    start_image: usize,
    exit: usize,
    unload_image: usize,
    exit_boot_services: ExitBootServicesFn,
    get_next_monotonic_count: usize,
    stall: usize,
    set_watchdog_timer: SetWatchdogTimerFn,
    connect_controller: usize,
    disconnect_controller: usize,
    open_protocol: usize,
    close_protocol: usize,
    open_protocol_information: usize,
    protocols_per_handle: usize,
    locate_handle_buffer: usize,
    locate_protocol: LocateProtocolFn,
    install_multiple_protocol_interfaces: usize,
    uninstall_multiple_protocol_interfaces: usize,
    calculate_crc32: usize,
    copy_mem: usize,
    set_mem: usize,
    create_event_ex: usize,
}

#[repr(C)]
struct LoadedImage {
    revision: u32,
    parent_handle: Handle,
    system_table: *mut SystemTable,
    device_handle: Handle,
    file_path: *mut c_void,
    reserved: *mut c_void,
    load_options_size: u32,
    load_options: *mut c_void,
    image_base: *mut c_void,
    image_size: u64,
    image_code_type: u32,
    image_data_type: u32,
    unload: usize,
}

type OpenVolumeFn = unsafe extern "efiapi" fn(*mut SimpleFileSystem, *mut *mut FileProtocol) -> Status;

#[repr(C)]
struct SimpleFileSystem {
    revision: u64,
    open_volume: OpenVolumeFn,
}

type FileOpenFn =
    unsafe extern "efiapi" fn(*mut FileProtocol, *mut *mut FileProtocol, *const Char16, u64, u64) -> Status;
type FileCloseFn = unsafe extern "efiapi" fn(*mut FileProtocol) -> Status;
type FileReadFn = unsafe extern "efiapi" fn(*mut FileProtocol, *mut usize, *mut u8) -> Status;
type FileGetInfoFn =
    unsafe extern "efiapi" fn(*mut FileProtocol, *const Guid, *mut usize, *mut u8) -> Status;

#[repr(C)]
struct FileProtocol {
    revision: u64,
    open: FileOpenFn,
    close: FileCloseFn,
    delete: usize,
    read: FileReadFn,
    write: usize,
    get_position: usize,
    set_position: usize,
    get_info: FileGetInfoFn,
    set_info: usize,
    flush: usize,
}

#[repr(C)]
struct GraphicsOutputModeInfo {
    version: u32,
    horizontal_resolution: u32,
    vertical_resolution: u32,
    pixel_format: u32,
    pixel_information: [u32; 4],
    pixels_per_scan_line: u32,
}

#[repr(C)]
struct GraphicsOutputProtocolMode {
    max_mode: u32,
    mode: u32,
    info: *mut GraphicsOutputModeInfo,
    size_of_info: usize,
    framebuffer_base: u64,
    framebuffer_size: usize,
}

#[repr(C)]
struct GraphicsOutputProtocol {
    query_mode: usize,
    set_mode: usize,
    blt: usize,
    mode: *mut GraphicsOutputProtocolMode,
}

#[repr(C)]
struct BootInfo {
    magic: u64,
    version: u32,
    reserved: u32,
    memory_map_address: u64,
    memory_map_size: u64,
    memory_map_entries: u64,
    memory_map_descriptor_size: u64,
    memory_map_descriptor_version: u32,
    reserved2: u32,
    acpi_rsdp_address: u64,
    framebuffer_address: u64,
    framebuffer_width: u32,
    framebuffer_height: u32,
    framebuffer_stride: u32,
    framebuffer_pixel_format: u32,
}

const SYSTEMES_BOOT_MAGIC: u64 = 0x5359_5354_454D_4553;
const SYSTEMES_BOOT_VERSION: u32 = 2;

fn debug_byte(byte: u8) {
    // SAFETY: QEMU maps the isa-debugcon device at port 0xE9 during boot.
    unsafe {
        asm!("out dx, al", in("dx") 0xE9u16, in("al") byte, options(nomem, nostack, preserves_flags));
    }
}

fn debug_text(text: &[u8]) {
    for byte in text {
        debug_byte(*byte);
    }
}

fn console_text(st: *mut SystemTable, text: &[u16]) {
    if st.is_null() {
        return;
    }
    // SAFETY: UEFI supplies a live SystemTable with a ConOut pointer until ExitBootServices.
    unsafe {
        let con_out = (*st).con_out;
        if !con_out.is_null() {
            let _ = ((*con_out).output_string)(con_out, text.as_ptr());
        }
    }
}

fn wide(text: &[u16]) {
    console_text(null_st(), text);
}

fn null_st() -> *mut SystemTable {
    core::ptr::null_mut()
}

fn fail(st: *mut SystemTable, message: &[u16]) -> ! {
    debug_text(b"SYSTEMES_UEFI_FAIL\r\n");
    if !st.is_null() {
        console_text(st, message);
        console_text(st, &[b'\r' as u16, b'\n' as u16, 0]);
    }
    let _ = wide;
    loop {
        // SAFETY: A fatal loader error must not return to firmware.
        unsafe { asm!("cli; hlt", options(nomem, nostack)) };
    }
}

fn wide_path(bytes: &[u8]) -> ([u16; 64], usize) {
    let mut out = [0u16; 64];
    let mut len = 0usize;
    for byte in bytes {
        if len + 1 >= out.len() {
            break;
        }
        out[len] = *byte as u16;
        len += 1;
    }
    out[len] = 0;
    (out, len)
}

unsafe fn read_kernel(
    bs: *mut BootServices,
    image: Handle,
    st: *mut SystemTable,
) -> (*mut u8, usize) {
    let mut loaded: *mut c_void = core::ptr::null_mut();
    let status = unsafe { ((*bs).handle_protocol)(image, &LOADED_IMAGE_GUID, &mut loaded) };
    if is_error(status) || loaded.is_null() {
        debug_text(b"SYSTEMES_UEFI_FAIL_LOADED_IMAGE\r\n");
        fail(st, &to_wide(b"SYSTEMES: LoadedImage protocol failed\r\n"));
    }
    debug_text(b"SYSTEMES_UEFI_LOADED_IMAGE_OK\r\n");
    let loaded = loaded as *mut LoadedImage;

    let mut filesystem: *mut c_void = core::ptr::null_mut();
    let status = unsafe {
        ((*bs).handle_protocol)(
            (*loaded).device_handle,
            &SIMPLE_FILE_SYSTEM_GUID,
            &mut filesystem,
        )
    };
    if is_error(status) || filesystem.is_null() {
        debug_text(b"SYSTEMES_UEFI_FAIL_FILESYSTEM\r\n");
        fail(st, &to_wide(b"SYSTEMES: SimpleFileSystem protocol failed\r\n"));
    }
    debug_text(b"SYSTEMES_UEFI_FILESYSTEM_OK\r\n");
    let filesystem = filesystem as *mut SimpleFileSystem;

    let mut root: *mut FileProtocol = core::ptr::null_mut();
    let status = unsafe { ((*filesystem).open_volume)(filesystem, &mut root) };
    if is_error(status) || root.is_null() {
        debug_text(b"SYSTEMES_UEFI_FAIL_OPEN_VOLUME\r\n");
        fail(st, &to_wide(b"SYSTEMES: OpenVolume failed\r\n"));
    }
    debug_text(b"SYSTEMES_UEFI_VOLUME_OK\r\n");

    let (path, _) = wide_path(b"\\EFI\\BOOT\\KERNEL.BIN");
    let mut file: *mut FileProtocol = core::ptr::null_mut();
    let status =
        unsafe { ((*root).open)(root, &mut file, path.as_ptr(), FILE_MODE_READ, 0) };
    if is_error(status) || file.is_null() {
        debug_text(b"SYSTEMES_UEFI_FAIL_KERNEL_OPEN\r\n");
        fail(st, &to_wide(b"SYSTEMES: cannot open EFI\\BOOT\\KERNEL.BIN\r\n"));
    }
    debug_text(b"SYSTEMES_UEFI_KERNEL_OPEN_OK\r\n");

    let mut info_size: usize = 0;
    let status = unsafe {
        ((*file).get_info)(file, &FILE_INFO_GUID, &mut info_size, core::ptr::null_mut())
    };
    if status != EFI_BUFFER_TOO_SMALL || info_size < 16 {
        debug_text(b"SYSTEMES_UEFI_FAIL_FILE_INFO\r\n");
        fail(st, &to_wide(b"SYSTEMES: GetInfo failed\r\n"));
    }
    let mut info: *mut u8 = core::ptr::null_mut();
    let status = unsafe { ((*bs).allocate_pool)(EFI_LOADER_DATA, info_size, &mut info) };
    if is_error(status) || info.is_null() {
        debug_text(b"SYSTEMES_UEFI_FAIL_FILE_INFO_ALLOC\r\n");
        fail(st, &to_wide(b"SYSTEMES: cannot allocate file info\r\n"));
    }
    let status = unsafe { ((*file).get_info)(file, &FILE_INFO_GUID, &mut info_size, info) };
    if is_error(status) {
        debug_text(b"SYSTEMES_UEFI_FAIL_FILE_INFO_READ\r\n");
        fail(st, &to_wide(b"SYSTEMES: GetInfo read failed\r\n"));
    }
    // EFI_FILE_INFO: Size (u64) at 0, FileSize (u64) at 8.
    let file_size = unsafe { *(info.add(8) as *const u64) } as usize;
    let _ = ((*bs).free_pool)(info);
    debug_text(b"SYSTEMES_UEFI_KERNEL_FILE_BYTES=");
    debug_hex(file_size as u64);
    if file_size == 0 || file_size > KERNEL_IMAGE_BYTES {
        debug_text(b"SYSTEMES_UEFI_FAIL_KERNEL_SIZE_BOUNDS\r\n");
        fail(st, &to_wide(b"SYSTEMES: KERNEL.BIN size exceeds linked image bounds\r\n"));
    }

    let mut buffer: *mut u8 = core::ptr::null_mut();
    let status = unsafe { ((*bs).allocate_pool)(EFI_LOADER_DATA, file_size, &mut buffer) };
    if is_error(status) || buffer.is_null() {
        debug_text(b"SYSTEMES_UEFI_FAIL_KERNEL_ALLOC\r\n");
        fail(st, &to_wide(b"SYSTEMES: cannot allocate kernel read buffer\r\n"));
    }
    let mut total_read = 0usize;
    while total_read < file_size {
        let mut chunk = file_size - total_read;
        let status = unsafe { ((*file).read)(file, &mut chunk, buffer.add(total_read)) };
        if is_error(status) {
            debug_text(b"SYSTEMES_UEFI_FAIL_KERNEL_READ\r\n");
            fail(st, &to_wide(b"SYSTEMES: KERNEL.BIN read failed\r\n"));
        }
        if chunk == 0 || chunk > file_size - total_read {
            debug_text(b"SYSTEMES_UEFI_FAIL_KERNEL_SHORT_READ\r\n");
            fail(st, &to_wide(b"SYSTEMES: KERNEL.BIN short read\r\n"));
        }
        total_read += chunk;
    }
    let mut extra_size: usize = 1;
    let mut extra_byte = 0u8;
    let status = unsafe { ((*file).read)(file, &mut extra_size, &mut extra_byte) };
    if is_error(status) {
        debug_text(b"SYSTEMES_UEFI_FAIL_KERNEL_EOF\r\n");
        fail(st, &to_wide(b"SYSTEMES: KERNEL.BIN EOF check failed\r\n"));
    }
    if extra_size != 0 {
        debug_text(b"SYSTEMES_UEFI_FAIL_KERNEL_SIZE_CHANGED\r\n");
        fail(st, &to_wide(b"SYSTEMES: KERNEL.BIN size changed\r\n"));
    }
    let _ = ((*file).close)(file);
    let _ = ((*root).close)(root);
    debug_text(b"SYSTEMES_UEFI_KERNEL_READ_OK\r\n");
    (buffer, total_read)
}

fn debug_hex(value: u64) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    for shift in (0..64).step_by(4).rev() {
        debug_byte(DIGITS[((value >> shift) & 0xF) as usize]);
    }
    debug_text(b"\r\n");
}

struct WideBuffer {
    data: [u16; 96],
}

fn to_wide(text: &[u8]) -> [u16; 96] {
    let mut out = [0u16; 96];
    for (index, byte) in text.iter().enumerate() {
        if index + 1 >= out.len() {
            break;
        }
        out[index] = *byte as u16;
    }
    out
}

#[no_mangle]
pub unsafe extern "efiapi" fn efi_main(image: Handle, st: *mut SystemTable) -> Status {
    debug_text(b"SYSTEMES_UEFI_ENTRY_REACHED\r\n");
    debug_text(b"SYSTEMES_UEFI_START\r\n");
    if st.is_null() {
        loop {
            unsafe { asm!("cli; hlt", options(nomem, nostack)) };
        }
    }
    console_text(st, &to_wide(b"SYSTEMES OS 1.0 UEFI loader: start\r\n"));
    let bs = unsafe { (*st).boot_services };
    if bs.is_null() {
        fail(st, &to_wide(b"SYSTEMES: BootServices unavailable\r\n"));
    }

    let (kernel_buffer, kernel_bytes) = unsafe { read_kernel(bs, image, st) };
    if kernel_bytes == 0 {
        fail(st, &to_wide(b"SYSTEMES: empty kernel image\r\n"));
    }

    let pages = (KERNEL_IMAGE_BYTES + 4095) / 4096;
    let mut kernel_address = KERNEL_LOAD_ADDRESS;
    let status = unsafe {
        ((*bs).allocate_pages)(ALLOCATE_ADDRESS, EFI_LOADER_CODE, pages, &mut kernel_address)
    };
    if is_error(status) || kernel_address != KERNEL_LOAD_ADDRESS {
        debug_text(b"SYSTEMES_UEFI_FAIL_KERNEL_ALLOC_PAGES\r\n");
        fail(st, &to_wide(b"SYSTEMES: cannot reserve linked kernel physical range\r\n"));
    }
    unsafe {
        core::ptr::copy_nonoverlapping(
            kernel_buffer,
            kernel_address as *mut u8,
            kernel_bytes,
        );
        core::ptr::write_bytes(
            (kernel_address as *mut u8).add(kernel_bytes),
            0,
            KERNEL_IMAGE_BYTES - kernel_bytes,
        );
        let _ = ((*bs).free_pool)(kernel_buffer);
    }
    debug_text(b"SYSTEMES_UEFI_KERNEL_LOADED\r\n");

    let mut boot_info_ptr: *mut u8 = core::ptr::null_mut();
    let status = unsafe {
        ((*bs).allocate_pool)(
            EFI_LOADER_DATA,
            core::mem::size_of::<BootInfo>(),
            &mut boot_info_ptr,
        )
    };
    if is_error(status) || boot_info_ptr.is_null() {
        fail(st, &to_wide(b"SYSTEMES: cannot allocate BootInfo\r\n"));
    }
    let boot_info = boot_info_ptr as *mut BootInfo;

    let mut framebuffer = 0u64;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut stride = 0u32;
    let mut pixel_format = 0u32;
    let mut gop: *mut c_void = core::ptr::null_mut();
    let status = unsafe {
        ((*bs).locate_protocol)(&GRAPHICS_OUTPUT_GUID, core::ptr::null_mut(), &mut gop)
    };
    if !is_error(status) && !gop.is_null() {
        let gop = gop as *mut GraphicsOutputProtocol;
        unsafe {
            let mode = (*gop).mode;
            if !mode.is_null() {
                let info = (*mode).info;
                if !info.is_null() {
                    let format = (*info).pixel_format;
                    if format <= 1 && (*mode).framebuffer_base != 0 {
                        framebuffer = (*mode).framebuffer_base;
                        width = (*info).horizontal_resolution;
                        height = (*info).vertical_resolution;
                        stride = (*info).pixels_per_scan_line;
                        pixel_format = format;
                    }
                }
            }
        }
    }
    debug_text(if framebuffer != 0 {
        b"SYSTEMES_UEFI_GOP_OK\r\n" as &[u8]
    } else {
        b"SYSTEMES_UEFI_GOP_UNAVAILABLE\r\n"
    });

    let mut acpi_rsdp = 0u64;
    unsafe {
        let entries = (*st).configuration_table;
        for index in 0..(*st).number_of_table_entries {
            let entry = entries.add(index);
            let guid = (*entry).vendor_guid;
            if guid_eq(&guid, &ACPI20_GUID) || guid_eq(&guid, &ACPI10_GUID) {
                acpi_rsdp = (*entry).vendor_table as u64;
                break;
            }
        }
    }
    debug_text(if acpi_rsdp != 0 {
        b"SYSTEMES_UEFI_ACPI_OK\r\n" as &[u8]
    } else {
        b"SYSTEMES_UEFI_ACPI_UNAVAILABLE\r\n"
    });

    let _ = unsafe { ((*bs).set_watchdog_timer)(0, 0, 0, core::ptr::null_mut()) };

    let mut memory_map: *mut u8 = core::ptr::null_mut();
    let status = unsafe {
        ((*bs).allocate_pool)(EFI_LOADER_DATA, MEMORY_MAP_CAPACITY, &mut memory_map)
    };
    if is_error(status) || memory_map.is_null() {
        fail(st, &to_wide(b"SYSTEMES: cannot allocate memory map buffer\r\n"));
    }

    for _ in 0..4 {
        let mut map_size = MEMORY_MAP_CAPACITY;
        let mut map_key: usize = 0;
        let mut descriptor_size: usize = 0;
        let mut descriptor_version: u32 = 0;
        let status = unsafe {
            ((*bs).get_memory_map)(
                &mut map_size,
                memory_map,
                &mut map_key,
                &mut descriptor_size,
                &mut descriptor_version,
            )
        };
        if status == EFI_BUFFER_TOO_SMALL {
            fail(st, &to_wide(b"SYSTEMES: memory map buffer capacity exceeded\r\n"));
        }
        if is_error(status) {
            fail(st, &to_wide(b"SYSTEMES: GetMemoryMap failed\r\n"));
        }
        unsafe {
            (*boot_info).magic = SYSTEMES_BOOT_MAGIC;
            (*boot_info).version = SYSTEMES_BOOT_VERSION;
            (*boot_info).reserved = 0;
            (*boot_info).memory_map_address = memory_map as u64;
            (*boot_info).memory_map_size = map_size as u64;
            (*boot_info).memory_map_entries = if descriptor_size == 0 {
                0
            } else {
                (map_size / descriptor_size) as u64
            };
            (*boot_info).memory_map_descriptor_size = descriptor_size as u64;
            (*boot_info).memory_map_descriptor_version = descriptor_version;
            (*boot_info).reserved2 = 0;
            (*boot_info).acpi_rsdp_address = acpi_rsdp;
            (*boot_info).framebuffer_address = framebuffer;
            (*boot_info).framebuffer_width = width;
            (*boot_info).framebuffer_height = height;
            (*boot_info).framebuffer_stride = stride;
            (*boot_info).framebuffer_pixel_format = pixel_format;
        }
        debug_text(b"SYSTEMES_UEFI_MEMORY_MAP_OK\r\n");
        let status = unsafe { ((*bs).exit_boot_services)(image, map_key) };
        if !is_error(status) {
            debug_text(b"SYSTEMES_UEFI_EXIT_BOOT_SERVICES_OK\r\n");
            let entry: unsafe extern "sysv64" fn(*const BootInfo) -> ! =
                unsafe { core::mem::transmute(KERNEL_LOAD_ADDRESS as usize) };
            // SAFETY: Boot Services are gone; the UEFI identity map is still
            // active and the kernel entry expects the SysV ABI BootInfo pointer.
            unsafe {
                asm!("cli");
                entry(boot_info);
            }
        }
        debug_text(b"SYSTEMES_UEFI_EXIT_BOOT_SERVICES_RETRY\r\n");
        if status != EFI_INVALID_PARAMETER {
            break;
        }
    }
    fail(st, &to_wide(b"SYSTEMES: ExitBootServices failed\r\n"));
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    debug_text(b"SYSTEMES_UEFI_FAIL_PANIC\r\n");
    loop {
        unsafe { asm!("cli; hlt", options(nomem, nostack)) };
    }
}
