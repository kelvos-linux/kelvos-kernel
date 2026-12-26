#![no_std]
#![no_main]

use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};

use kelvos_sdk::{
    abi::{Error, Handle, PAGE_SIZE, USER_END, call, rights},
    calls, entry,
};

entry!(main);

fn main(case: u64) -> u32 {
    match case & 0xff {
        0 => syscalls(),
        1 => unsafe { (0x800 as *mut u64).write_volatile(1) },
        2 => unsafe { asm!("hlt") },
        3 => unsafe { asm!("ud2") },
        4 => unsafe {
            (0xffff_8000_0000_0000 as *const u64).read_volatile();
        },
        5 => private_data(case >> 8),
        6 => float_registers(case >> 8),
        7 => loop {
            core::hint::spin_loop();
        },
        8 => unsafe { (main as fn(u64) -> u32 as *mut u8).write_volatile(0) },
        9 => unsafe {
            static DATA: [u8; 1] = [0xc3];
            asm!("call {}", in(reg) DATA.as_ptr());
        },
        10 => unsafe {
            // Alignment-check and trap flags must not hurt the kernel.
            asm!("pushfq", "or qword ptr [rsp], 0x44000", "popfq");
            calls::thread_yield();
        },
        11 => unsafe { asm!("int 0x80", in("rax") call::ABI_VERSION) },
        12 => call_at_the_end(),
        _ => return 1,
    }
    0
}

// The address after this SYSCALL is not a user address.
fn call_at_the_end() {
    let page = USER_END - PAGE_SIZE;
    let own = Handle::SELF_PROCESS;
    let memory = calls::memory_create(PAGE_SIZE).unwrap();
    let map = |access| calls::memory_map(own, memory, 0, page, PAGE_SIZE, access).unwrap();
    map(rights::READ | rights::WRITE);
    let code = USER_END - 2;
    unsafe { (code as *mut [u8; 2]).write_volatile([0x0f, 0x05]) };
    calls::memory_unmap(own, page, PAGE_SIZE).unwrap();
    map(rights::READ | rights::EXECUTE);
    unsafe { asm!("jmp {}", in(reg) code, in("rax") call::ABI_VERSION) };
}

fn registers_survive() {
    let (mut wrong, status): (u64, u64);
    unsafe {
        asm!(
            "push rbx",
            "push rbp",
            "mov rbx, 1",
            "mov rbp, 2",
            "mov r12, 3",
            "mov r13, 4",
            "mov r14, 5",
            "mov r15, 6",
            "mov rdi, 7",
            "mov rsi, 8",
            "mov r8, 9",
            "mov r9, 10",
            "mov r10, 11",
            "syscall",
            "add rbx, rbp",
            "add rbx, r12",
            "add rbx, r13",
            "add rbx, r14",
            "add rbx, r15",
            "add rbx, rdi",
            "add rbx, rsi",
            "add rbx, r8",
            "add rbx, r9",
            "add rbx, r10",
            "mov rcx, rbx",
            "pop rbp",
            "pop rbx",
            inlateout("rax") call::CLOCK_NOW => status,
            out("rcx") wrong,
            out("rdx") _, out("rdi") _, out("rsi") _, out("r8") _, out("r9") _,
            out("r10") _, out("r11") _, out("r12") _, out("r13") _, out("r14") _, out("r15") _,
        );
    }
    wrong -= 66;
    assert_eq!((status, wrong), (0, 0), "a register was changed");
}

fn syscalls() {
    registers_survive();
    assert_eq!(calls::abi_version(), 1);
    for number in [0, 15, 42, 1000, u64::MAX] {
        assert_eq!(calls::raw(number, [0; 6]), Err(Error::NotSupported));
    }
    for address in [
        0,
        0x7fff_ffff_f000,
        0xffff_8000_0000_0000,
        u64::MAX,
        0x1234_5000,
    ] {
        let result = calls::raw(call::DEBUG_WRITE, [address, 8, 0, 0, 0, 0]);
        assert_eq!(result, Err(Error::BadAddress));
    }
    let long = calls::raw(call::DEBUG_WRITE, [0x40_0000, u64::MAX, 0, 0, 0, 0]);
    assert_eq!(long, Err(Error::InvalidArgument));
    let before = calls::clock_now();
    calls::thread_yield();
    assert!(calls::clock_now() > before);
    calls::debug_write(b"user system calls work\n").unwrap();
}

fn private_data(value: u64) {
    static SHARED_ADDRESS: AtomicU64 = AtomicU64::new(0);
    assert_eq!(SHARED_ADDRESS.swap(value, Ordering::Relaxed), 0);
    let end = calls::clock_now() + 100_000_000;
    while calls::clock_now() < end {
        assert_eq!(SHARED_ADDRESS.load(Ordering::Relaxed), value);
        calls::thread_yield();
    }
}

fn float_registers(seed: u64) {
    let end = calls::clock_now() + 200_000_000;
    unsafe {
        asm!(
            "movq xmm0, {0}",
            "movq xmm15, {0}",
            "push {0}",
            "fild qword ptr [rsp]",
            "pop {0}",
            in(reg) seed,
        );
    }
    while calls::clock_now() < end {
        for _ in 0..10_000 {
            core::hint::spin_loop();
        }
        let (first, last): (u64, u64);
        unsafe { asm!("movq {}, xmm0", "movq {}, xmm15", out(reg) first, out(reg) last) };
        assert_eq!((first, last), (seed, seed));
    }
    let x87: u64;
    unsafe {
        asm!("push 0", "fistp qword ptr [rsp]", "pop {}", out(reg) x87);
    }
    assert_eq!(x87, seed);
    calls::thread_exit();
}
