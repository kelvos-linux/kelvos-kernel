pub mod apic;
mod clock;
mod cpu;
mod flush;
mod gdt;
mod idt;
pub mod pci;
mod port;
mod registers;
mod serial;
mod switch;
mod user;

pub use clock::{init_clock, now};
pub use cpu::{MAX_CPUS, cpu_id, init_boot_cpu, init_cpu, prepare_cpu, set_kernel_stack};
pub use flush::{flush_cpus, serve_flush};
pub use idt::{Handlers, set_handlers};
#[cfg(debug_assertions)]
pub use registers::interrupts_enabled;
pub use registers::{enable_page_protection, flush_page, load_page_table};
pub use serial::{init as init_console, write as console_write};
pub use switch::{prepare_stack, switch_stack, take_interrupts, wait_for_interrupt};
pub use user::{FloatState, copy_from_user, copy_to_user, enter_user, init_user_mode, set_local};

pub fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("cli", "hlt", options(nomem, nostack)) };
    }
}
