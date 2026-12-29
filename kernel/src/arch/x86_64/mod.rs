pub mod apic;
mod clock;
mod cpu;
mod flush;
mod gdt;
mod idt;
mod port;
mod registers;
mod serial;
mod switch;
pub mod tests;
mod user;

pub use clock::{init_clock, now, rtc_seconds};
pub use cpu::{MAX_CPUS, cpu_id, init_boot_cpu, init_cpu, prepare_cpu, set_kernel_stack};
pub use flush::{flush_cpus, serve_flush};
pub use idt::{Handlers, set_handlers};
pub use registers::{enable_page_protection, flush_page, interrupts_enabled, load_page_table};
pub use serial::{init as init_console, write as console_write};
pub use switch::{
    prepare_stack, switch_stack, take_interrupts, wait_for_interrupt, with_interrupts,
};
pub use user::{FloatState, copy_from_user, copy_to_user, enter_user, init_user_mode};

pub fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

pub fn qemu_exit(passed: bool) {
    // QEMU exit status: 33 pass, 35 fail.
    let value = if passed { 0x10 } else { 0x11 };
    unsafe { port::write_u8(0xf4, value) };
}
