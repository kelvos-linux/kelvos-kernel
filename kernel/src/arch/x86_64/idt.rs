use core::{
    arch::{asm, global_asm},
    fmt,
    mem::{offset_of, size_of},
    sync::atomic::{AtomicPtr, Ordering},
};

use kelvos_abi::USER_END;

use super::{
    apic,
    cpu::Cpu,
    flush,
    gdt::{self, TablePointer},
    registers, user,
};

const EXCEPTIONS: usize = 32;
const SYSCALL: u8 = 0x80;
const SELECTORS: u32 = 0xc000_0081;
const SYSCALL_ENTRY: u32 = 0xc000_0082;
const CLEARED_FLAGS: u32 = 0xc000_0084;
const ALL_FLAGS: u64 = 0x3f_7fd5;
const STUB_SIZE: usize = 16;

const NMI: u64 = 2;
const BREAKPOINT: u64 = 3;
const DOUBLE_FAULT: u64 = 8;
const MACHINE_CHECK: u64 = 18;
const GENERAL_PROTECTION: u64 = 13;
const PAGE_FAULT: u64 = 14;

const NAMES: [&str; EXCEPTIONS] = [
    "divide error",
    "debug",
    "non-maskable interrupt",
    "breakpoint",
    "overflow",
    "bound range exceeded",
    "invalid opcode",
    "device not available",
    "double fault",
    "coprocessor segment overrun",
    "invalid TSS",
    "segment not present",
    "stack segment fault",
    "general protection fault",
    "page fault",
    "reserved exception 15",
    "x87 floating point error",
    "alignment check",
    "machine check",
    "SIMD floating point error",
    "virtualization exception",
    "control protection exception",
    "reserved exception 22",
    "reserved exception 23",
    "reserved exception 24",
    "reserved exception 25",
    "reserved exception 26",
    "reserved exception 27",
    "hypervisor injection exception",
    "VMM communication exception",
    "security exception",
    "reserved exception 31",
];

#[repr(C)]
struct Frame {
    registers: [u64; 15],
    vector: u64,
    error: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

static mut IDT: [[u64; 2]; 256] = [[0; 2]; 256];

global_asm!(
    ".global exception_stubs, syscall_entry",
    ".balign 16",
    "exception_stubs:",
    ".set vector, 0",
    ".rept 256",
    ".balign 16",
    // Vectors where the CPU pushes an error code.
    ".if vector > 31 || ((0x60227d00 >> vector) & 1) == 0",
    "push 0",
    ".endif",
    "push vector",
    "jmp exception_entry",
    ".set vector, vector + 1",
    ".endr",
    // The CPU saved rip in rcx and the flags in r11, and still uses the user stack.
    "syscall_entry:",
    "swapgs",
    "mov gs:[{user_stack}], rsp",
    "mov rsp, gs:[{kernel_stack}]",
    "push {data}",
    "push qword ptr gs:[{user_stack}]",
    "push r11",
    "push {code}",
    "push rcx",
    "push 0",
    "push {syscall}",
    "exception_entry:",
    "push rax",
    "push rbx",
    "push rcx",
    "push rdx",
    "push rsi",
    "push rdi",
    "push rbp",
    "push r8",
    "push r9",
    "push r10",
    "push r11",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "cld",
    // These can arrive before the entry code has run swapgs.
    "mov rax, [rsp + 120]",
    "cmp rax, 2",
    "je 3f",
    "cmp rax, 8",
    "je 3f",
    "cmp rax, 18",
    "je 3f",
    "cmp rax, {syscall}",
    "je 5f",
    "test byte ptr [rsp + 144], 3",
    "jz 5f",
    "jmp 4f",
    "3:",
    "mov ecx, 0xc0000101",
    "rdmsr",
    "test edx, edx",
    "js 5f",
    "4:",
    "swapgs",
    "5:",
    "mov rdi, rsp",
    "call {handler}",
    "test byte ptr [rsp + 144], 3",
    "jz 6f",
    "swapgs",
    "cmp qword ptr [rsp + 120], {syscall}",
    "je 7f",
    "6:",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop r11",
    "pop r10",
    "pop r9",
    "pop r8",
    "pop rbp",
    "pop rdi",
    "pop rsi",
    "pop rdx",
    "pop rcx",
    "pop rbx",
    "pop rax",
    "add rsp, 16",
    "iretq",
    "7:",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "add rsp, 8",
    "pop r10",
    "pop r9",
    "pop r8",
    "pop rbp",
    "pop rdi",
    "pop rsi",
    "pop rdx",
    "add rsp, 8",
    "pop rbx",
    "pop rax",
    "mov rcx, [rsp + 16]",
    "mov r11, [rsp + 32]",
    "mov rsp, [rsp + 40]",
    "sysretq",
    handler = sym handle,
    syscall = const SYSCALL as i32,
    data = const user::USER_DATA,
    code = const user::USER_CODE,
    user_stack = const offset_of!(Cpu, user_stack),
    kernel_stack = const offset_of!(Cpu, kernel_stack),
);

unsafe extern "C" {
    static exception_stubs: u8;
    static syscall_entry: u8;
}

fn gate(handler: u64, fault_stack: u8) -> [u64; 2] {
    let low = handler & 0xffff
        | (gdt::KERNEL_CODE as u64) << 16
        | (fault_stack as u64) << 32
        | 0x8e << 40
        | (handler >> 16 & 0xffff) << 48;
    [low, handler >> 32]
}

pub fn init() {
    unsafe {
        let stubs = &raw const exception_stubs as u64;
        let idt = &raw mut IDT;
        let idt = &mut *idt;
        for (vector, entry) in idt.iter_mut().take(EXCEPTIONS).enumerate() {
            let fault_stack = match vector {
                2 => gdt::NMI_STACK,
                8 => gdt::DOUBLE_FAULT_STACK,
                18 => gdt::MACHINE_CHECK_STACK,
                _ => 0,
            };
            *entry = gate(stubs + (vector * STUB_SIZE) as u64, fault_stack);
        }
        for vector in [apic::TIMER, apic::RESCHEDULE, apic::FLUSH, apic::SPURIOUS]
            .into_iter()
            .chain(apic::PIC_SPURIOUS)
            .chain(apic::FIRST_DEVICE..=apic::LAST_DEVICE)
        {
            let vector = usize::from(vector);
            idt[vector] = gate(stubs + (vector * STUB_SIZE) as u64, 0);
        }
    }
}

pub fn enable_syscall() {
    let user = u64::from(gdt::KERNEL_DATA) | 3;
    unsafe {
        registers::write_msr(SELECTORS, user << 48 | u64::from(gdt::KERNEL_CODE) << 32);
        registers::write_msr(SYSCALL_ENTRY, &raw const syscall_entry as u64);
        registers::write_msr(CLEARED_FLAGS, ALL_FLAGS);
    }
    registers::enable_syscall();
}

pub fn load() {
    unsafe {
        let pointer = TablePointer {
            limit: size_of::<[[u64; 2]; 256]>() as u16 - 1,
            base: &raw const IDT as u64,
        };
        asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));
    }
}

pub struct Handlers {
    pub tick: fn(),
    pub leave: fn(),
    pub poked: fn(),
    pub device: fn(usize),
    pub is_stopping: fn() -> bool,
    pub is_guard_page: fn(u64) -> bool,
    pub syscall: fn(u64, [u64; 6]) -> (i64, u64),
    pub user_fault: fn(u32, fmt::Arguments),
    pub leave_to_user: fn(),
}

static HANDLERS: AtomicPtr<Handlers> = AtomicPtr::new(core::ptr::null_mut());

pub fn set_handlers(handlers: &'static Handlers) {
    HANDLERS.store((&raw const *handlers).cast_mut(), Ordering::Release);
}

fn handlers() -> Option<&'static Handlers> {
    unsafe { HANDLERS.load(Ordering::Acquire).as_ref() }
}

extern "C" fn handle(frame: &mut Frame) {
    user::deny_user_access();
    let from_user = frame.cs & 3 != 0;
    match frame.vector as u8 {
        0..32 => handle_exception(frame, from_user),
        apic::TIMER => {
            apic::end_of_interrupt();
            if let Some(handlers) = handlers() {
                (handlers.tick)();
                if !from_user {
                    (handlers.leave)();
                }
            }
        }
        apic::RESCHEDULE => {
            apic::end_of_interrupt();
            if let Some(handlers) = handlers() {
                (handlers.poked)();
                if !from_user {
                    (handlers.leave)();
                }
            }
        }
        vector @ apic::FIRST_DEVICE..=apic::LAST_DEVICE => {
            apic::end_of_interrupt();
            if let Some(handlers) = handlers() {
                (handlers.device)(usize::from(vector - apic::FIRST_DEVICE));
                if !from_user {
                    (handlers.leave)();
                }
            }
        }
        apic::FLUSH => {
            apic::end_of_interrupt();
            flush::serve_flush();
        }
        SYSCALL => syscall(frame),
        _ => {}
    }
    if from_user && let Some(handlers) = handlers() {
        (handlers.leave_to_user)();
    }
}

fn syscall(frame: &mut Frame) {
    let [.., _, r10, r9, r8, _, rdi, rsi, rdx, _, _, rax] = &mut frame.registers;
    let handlers = handlers().expect("no system call handler");
    let (status, value) = (handlers.syscall)(*rax, [*rdi, *rsi, *rdx, *r10, *r8, *r9]);
    *rax = status as u64;
    *rdx = value;
    // SYSRET to any other address would fault in kernel mode.
    if frame.rip >= USER_END {
        let text = format_args!("bad return address {:#x}", frame.rip);
        (handlers.user_fault)(GENERAL_PROTECTION as u32, text);
    }
}

fn fault_address() -> u64 {
    let address;
    unsafe { asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags)) };
    address
}

fn handle_exception(frame: &mut Frame, from_user: bool) {
    let name = NAMES[frame.vector as usize];
    let (rip, rsp) = (frame.rip, frame.rsp);
    let address = fault_address();
    match frame.vector {
        NMI if handlers().is_some_and(|h| (h.is_stopping)()) => super::halt(),
        BREAKPOINT if !from_user => crate::println!("breakpoint at {rip:#x}"),
        PAGE_FAULT => page_fault(frame, address, from_user),
        DOUBLE_FAULT if handlers().is_some_and(|h| (h.is_guard_page)(address)) => {
            panic!("kernel stack overflow, rip {rip:#x}, rsp {rsp:#x}")
        }
        NMI | DOUBLE_FAULT | MACHINE_CHECK => {
            panic!(
                "{name}, error {:#x}, rip {rip:#x}, rsp {rsp:#x}",
                frame.error
            )
        }
        _ => fault(
            frame,
            from_user,
            format_args!(
                "{name}, error {:#x}, rip {rip:#x}, rsp {rsp:#x}",
                frame.error
            ),
        ),
    }
}

fn fault(frame: &Frame, from_user: bool, text: fmt::Arguments) {
    match handlers() {
        Some(handlers) if from_user => (handlers.user_fault)(frame.vector as u32, text),
        _ => panic!("{text}"),
    }
}

fn page_fault(frame: &mut Frame, address: u64, from_user: bool) {
    if !from_user && let Some(recovery) = user::copy_recovery(frame.rip, address) {
        frame.rip = recovery;
        return;
    }

    let has = |bit: u64| frame.error & 1 << bit != 0;
    let mode = if from_user { "user" } else { "kernel" };
    let access = if has(4) {
        "execute"
    } else if has(1) {
        "write"
    } else {
        "read"
    };
    let cause = if has(3) {
        "corrupt page table"
    } else if has(0) {
        "access denied"
    } else {
        "not mapped"
    };
    let (rip, rsp) = (frame.rip, frame.rsp);
    fault(
        frame,
        from_user,
        format_args!(
            "page fault at {address:#x}: {mode} {access}, {cause}, rip {rip:#x}, rsp {rsp:#x}"
        ),
    );
}
