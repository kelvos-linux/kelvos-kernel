use core::arch::{asm, naked_asm};

#[unsafe(naked)]
pub unsafe extern "C" fn switch_stack(save: *mut u64, load: u64) {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    )
}

pub unsafe fn prepare_stack(top: u64, entry: extern "C" fn() -> !) -> u64 {
    let stack = top - 8 * 8;
    unsafe {
        (stack as *mut [u64; 8]).write([0, 0, 0, 0, 0, 0, entry as usize as u64, 0]);
    }
    stack
}

pub fn wait_for_interrupt() {
    unsafe { asm!("sti", "hlt", "cli", options(nomem, nostack)) };
}

// The CPU takes no interrupt before the instruction after STI has run.
pub fn take_interrupts() {
    unsafe { asm!("sti", "nop", "cli", options(nostack)) };
}

pub fn with_interrupts<T>(work: impl FnOnce() -> T) -> T {
    unsafe { asm!("sti", options(nostack)) };
    let result = work();
    unsafe { asm!("cli", options(nostack)) };
    result
}
