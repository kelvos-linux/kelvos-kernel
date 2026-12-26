use core::{
    arch::{asm, naked_asm},
    sync::atomic::AtomicBool,
};

pub fn breakpoint_returns() {
    let mut values: [u64; 9] = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    let [a, b, c, d, e, f, g, h, i] = &mut values;
    unsafe {
        asm!(
            "int3",
            inout("rax") * a,
            inout("rcx") * b,
            inout("rdx") * c,
            inout("rsi") * d,
            inout("rdi") * e,
            inout("r8") * f,
            inout("r9") * g,
            inout("r10") * h,
            inout("r11") * i,
        );
    }
    assert!(values == [1, 2, 3, 4, 5, 6, 7, 8, 9]);
}

pub fn spurious_interrupts() {
    unsafe { asm!("int 39", "int 47", "int 255") };
}

// Returns 1 if every register kept its value until `stop` was set.
#[unsafe(naked)]
pub extern "C" fn hold_registers(seed: u64, stop: *const AtomicBool) -> u64 {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        ".irp number, 8, 9, 10, 11, 12, 13, 14, 15",
        "lea r\\number, [rdi + \\number]",
        ".endr",
        "lea rax, [rdi + 1]",
        "lea rbx, [rdi + 2]",
        "lea rcx, [rdi + 3]",
        "lea rdx, [rdi + 4]",
        "lea rbp, [rdi + 5]",
        "2:",
        "cmp byte ptr [rsi], 0",
        "je 2b",
        ".irp number, 8, 9, 10, 11, 12, 13, 14, 15",
        "sub r\\number, \\number",
        "cmp r\\number, rdi",
        "jne 3f",
        ".endr",
        "sub rax, 1",
        "cmp rax, rdi",
        "jne 3f",
        "sub rbx, 2",
        "cmp rbx, rdi",
        "jne 3f",
        "sub rcx, 3",
        "cmp rcx, rdi",
        "jne 3f",
        "sub rdx, 4",
        "cmp rdx, rdi",
        "jne 3f",
        "sub rbp, 5",
        "cmp rbp, rdi",
        "jne 3f",
        "mov eax, 1",
        "jmp 4f",
        "3:",
        "xor eax, eax",
        "4:",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    )
}

#[allow(unconditional_recursion)]
pub fn overflow_stack(depth: u64) -> u64 {
    let filler = core::hint::black_box([depth; 32]);
    overflow_stack(depth + 1) + filler[0]
}

pub fn write_kernel_code(offset: u64) -> ! {
    let code = (write_kernel_code as fn(u64) -> ! as usize as u64).wrapping_add(offset);
    unsafe { (code as *mut u8).write_volatile(0) };
    panic!("the write did not fault")
}

pub fn page_fault() -> ! {
    unsafe { (0xffff_d000_0000_0000 as *mut u8).write_volatile(1) };
    panic!("the write did not fault")
}

pub fn double_fault() -> ! {
    unsafe { asm!("xor esp, esp", "push 0", options(noreturn)) }
}
