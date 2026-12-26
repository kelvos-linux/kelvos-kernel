use alloc::boxed::Box;
use core::{
    arch::asm,
    mem::offset_of,
    sync::atomic::{AtomicPtr, Ordering},
};

use super::{
    apic,
    gdt::{FAULT_STACKS, Tables},
    idt, registers,
};

pub const MAX_CPUS: usize = 64;

const GS_BASE: u32 = 0xc000_0101;
const BOOT_STACK_SIZE: usize = 16 * 1024;

#[repr(C)]
pub struct Cpu {
    this: *mut Cpu,
    id: usize,
    pub kernel_stack: u64,
    pub user_stack: u64,
    tables: Tables,
}

#[repr(C, align(16))]
struct BootStack([u8; BOOT_STACK_SIZE]);

static mut BOOT_CPU: Cpu = Cpu {
    this: core::ptr::null_mut(),
    id: 0,
    kernel_stack: 0,
    user_stack: 0,
    tables: Tables::new(),
};
static mut BOOT_FAULT_STACKS: [BootStack; FAULT_STACKS] =
    [const { BootStack([0; BOOT_STACK_SIZE]) }; FAULT_STACKS];

static CPUS: [AtomicPtr<Cpu>; MAX_CPUS] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];

pub fn init_boot_cpu() {
    idt::init();
    let stacks = &raw const BOOT_FAULT_STACKS as u64;
    let tops = core::array::from_fn(|i| stacks + ((i + 1) * BOOT_STACK_SIZE) as u64);
    let cpu = &raw mut BOOT_CPU;
    unsafe { (*cpu).tables.set_fault_stacks(tops) };
    CPUS[0].store(cpu, Ordering::Relaxed);
    init_cpu(0);
}

pub fn prepare_cpu(id: usize, apic_id: u32, fault_stacks: [u64; FAULT_STACKS]) {
    let mut tables = Tables::new();
    tables.set_fault_stacks(fault_stacks);
    let cpu = Box::leak(Box::new(Cpu {
        this: core::ptr::null_mut(),
        id,
        kernel_stack: 0,
        user_stack: 0,
        tables,
    }));
    apic::set_id(id, apic_id);
    CPUS[id].store(cpu, Ordering::Release);
}

pub fn init_cpu(id: usize) {
    let cpu = CPUS[id].load(Ordering::Acquire);
    unsafe {
        (*cpu).this = cpu;
        (*cpu).tables.load();
        registers::write_msr(GS_BASE, cpu as u64);
    }
    idt::load();
    idt::enable_syscall();
}

pub fn cpu_id() -> usize {
    let id;
    unsafe {
        asm!(
            "mov {}, gs:[{}]",
            out(reg) id,
            const offset_of!(Cpu, id),
            options(nostack, preserves_flags, readonly),
        );
    }
    id
}

pub fn set_kernel_stack(top: u64) {
    let cpu: *mut Cpu;
    unsafe {
        asm!("mov {}, gs:[0]", out(reg) cpu, options(nostack, preserves_flags, readonly));
        (*cpu).kernel_stack = top;
        (*cpu).tables.set_kernel_stack(top);
    }
}
