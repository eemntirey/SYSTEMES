#![no_std]
#![no_main]

use core::panic::PanicInfo;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    systemes_userland::exit(101)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start() -> ! {
    use systemes_userland as u;
    u::print("sysinfo: Ring 3 program\n");
    u::print("sysinfo: syscall ABI version = ");
    u::print_u64(u::api_version());
    u::print("\n");
    let ticks = u::uptime();
    u::print("sysinfo: uptime ticks = ");
    u::print_u64(ticks);
    u::print(" (seconds = ");
    u::print_u64(ticks / 100);
    u::print(")\n");
    u::print("sysinfo: this process cannot write kernel memory\n");
    u::exit(0)
}
