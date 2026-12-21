//! The program behind app.elf: it writes its defmt frames to stdout on aarch64 Linux.
//! Built with defmt 1.2, `opt-level = "s"`, `debug = 2`, `panic = "abort"`, `lto = true`, DEFMT_LOG=trace, rust-lld and
//! `--target aarch64-unknown-linux-musl -C link-arg=-Tlink.x -C relocation-model=static -C link-self-contained=no
//! -C link-arg=-nostdlib -C link-arg=--gc-sections -C link-arg=--no-eh-frame-hdr -C link-arg=-zmax-page-size=4096`.
//! link.x is defmt.x with the .text, .rodata, .got, .bss and /DISCARD/ sections added.
#![no_std]
#![no_main]
use core::arch::{asm, global_asm};
mod sensor {
    pub fn read() {
        defmt::warn!("temp {=i16} above {=u8}", -40, 85);
    }
}
#[defmt::global_logger]
struct Logger;
static mut ENC: defmt::Encoder = defmt::Encoder::new();
fn put(b: &[u8]) {
    unsafe {
        asm!("svc 0", in("x8") 64, inlateout("x0") 1usize => _, in("x1") b.as_ptr(), in("x2") b.len())
    }
}
#[allow(static_mut_refs)]
unsafe impl defmt::Logger for Logger {
    fn acquire() {
        unsafe { ENC.start_frame(put) }
    }
    unsafe fn flush() {}
    unsafe fn release() {
        ENC.end_frame(put)
    }
    unsafe fn write(b: &[u8]) {
        ENC.write(b, put)
    }
}
defmt::timestamp!("{=u32:ms}", 1500);
#[derive(defmt::Format)]
struct P {
    x: u8,
    on: bool,
}
global_asm!(".globl _start", "_start: bl main");
#[no_mangle]
extern "C" fn main() -> ! {
    defmt::info!("boot {=str}", "ok");
    sensor::read();
    defmt::error!("point {}", P { x: 3, on: true });
    defmt::println!("plain");
    unsafe { asm!("svc 0", in("x8") 93, in("x0") 0, options(noreturn)) }
}
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
