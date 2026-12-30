#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    systemes_userland::exit(101)
}

const DIR: &[u8] = b"/utest";
const FILE: &[u8] = b"/utest/fs.txt";
const PAYLOAD: &[u8] = b"written by fs_test in Ring 3";

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    use systemes_userland as u;
    u::print("fs_test: start\n");
    let created_dir = u::mkdir(DIR);
    if created_dir != 0 && created_dir != -17 {
        u::print("fs_test: mkdir failed: ");
        u::print_u64(created_dir as u64);
        u::print("\n");
        u::exit(1);
    }
    let created = u::create(FILE);
    if created != 0 && created != -17 {
        u::print("fs_test: create failed: ");
        u::print_u64(created as u64);
        u::print("\n");
        u::exit(2);
    }
    let fd = u::open(FILE);
    if fd < 3 {
        u::print("fs_test: open failed: ");
        u::print_u64(fd as u64);
        u::print("\n");
        u::exit(3);
    }
    let written = u::write(fd as u64, PAYLOAD);
    if written != PAYLOAD.len() as i64 {
        u::print("fs_test: write failed: ");
        u::print_u64(written as u64);
        u::print("\n");
        u::exit(4);
    }
    if u::close(fd) != 0 {
        u::print("fs_test: close failed\n");
        u::exit(5);
    }

    let rfd = u::open(FILE);
    if rfd < 3 {
        u::print("fs_test: reopen failed\n");
        u::exit(6);
    }
    let mut buffer = [0u8; 64];
    let count = u::read(rfd as u64, &mut buffer);
    let _ = u::close(rfd);
    if count != PAYLOAD.len() as i64 || &buffer[..PAYLOAD.len()] != &PAYLOAD[..] {
        u::print("fs_test: read-back mismatch: ");
        u::print_u64(count as u64);
        u::print("\n");
        u::exit(7);
    }
    u::print("fs_test: read-back ok: ");
    u::print(core::str::from_utf8(&buffer[..PAYLOAD.len()]).unwrap_or("?"));
    u::print("\n");

    let dirfd = u::open(DIR);
    if dirfd < 3 {
        u::print("fs_test: open dir failed\n");
        u::exit(8);
    }
    let mut names = [0u8; 64];
    let name_count = u::readdir_fd(dirfd, &mut names);
    let _ = u::close(dirfd);
    if name_count <= 0 {
        u::print("fs_test: readdir failed\n");
        u::exit(9);
    }
    let listed = core::str::from_utf8(&names[..name_count as usize]).unwrap_or("");
    if !listed.split('\n').any(|name| name == "fs.txt") {
        u::print("fs_test: fs.txt missing from directory\n");
        u::exit(10);
    }
    u::print("fs_test: readdir ok: ");
    u::print(listed);

    if u::truncate(FILE, 7) != 0 {
        u::print("fs_test: truncate failed\n");
        u::exit(11);
    }
    if u::unlink(FILE) != 0 {
        u::print("fs_test: unlink failed\n");
        u::exit(12);
    }
    if u::rmdir(DIR) != 0 {
        u::print("fs_test: rmdir failed\n");
        u::exit(13);
    }
    u::print("fs_test: PASS\n");
    u::exit(0)
}
