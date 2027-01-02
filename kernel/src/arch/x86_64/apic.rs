use core::{
    arch::asm,
    sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering},
};

use super::{
    cpu::{MAX_CPUS, cpu_id},
    port, registers,
};

pub const TIMER: u8 = 0x40;
pub const RESCHEDULE: u8 = 0x41;
pub const FLUSH: u8 = 0x42;
pub const SPURIOUS: u8 = 0xff;
// Vectors for the interrupts of devices. 0x80 stands for a system call.
pub const FIRST_DEVICE: u8 = 0x81;
pub const LAST_DEVICE: u8 = 0xef;
pub const DEVICE_COUNT: usize = (LAST_DEVICE - FIRST_DEVICE) as usize + 1;
pub const PIC_BASE: u8 = 0x20;
pub const PIC_SPURIOUS: [u8; 2] = [PIC_BASE + 7, PIC_BASE + 15];

const APIC_BASE: u32 = 0x1b;
const X2APIC_ENABLED: u64 = 1 << 10;
const X2APIC_REGISTERS: u32 = 0x800;

const MESSAGE_ADDRESS: u32 = 0xfee0_0000;

const TASK_PRIORITY: usize = 0x80;
const END_OF_INTERRUPT: usize = 0xb0;
const SPURIOUS_VECTOR: usize = 0xf0;
const COMMAND_LOW: usize = 0x300;
const COMMAND_HIGH: usize = 0x310;
const TIMER_VECTOR: usize = 0x320;
const TIMER_START: usize = 0x380;
const TIMER_NOW: usize = 0x390;
const TIMER_DIVIDE: usize = 0x3e0;

const SENDING: u32 = 1 << 12;
const ASSERT: u32 = 1 << 14;
const NMI: u32 = 0b100 << 8;
const ALL_OTHERS: u32 = 0b11 << 18;
const SOFTWARE_ENABLE: u32 = 1 << 8;
const PERIODIC: u32 = 1 << 17;
const MASKED: u32 = 1 << 16;
const DIVIDE_BY_16: u32 = 0b0011;

// Without x2APIC, the registers are in memory.
static REGISTERS: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
static X2APIC: AtomicBool = AtomicBool::new(false);
static IDS: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
static TICK_COUNT: AtomicU32 = AtomicU32::new(0);

fn register(offset: usize) -> *mut u32 {
    unsafe { REGISTERS.load(Ordering::Relaxed).add(offset).cast() }
}

pub fn is_x2apic() -> bool {
    X2APIC.load(Ordering::Relaxed)
}

fn model_register(offset: usize) -> u32 {
    X2APIC_REGISTERS + offset as u32 / 16
}

fn read(offset: usize) -> u32 {
    if is_x2apic() {
        return registers::read_msr(model_register(offset)) as u32;
    }
    unsafe { register(offset).read_volatile() }
}

fn write(offset: usize, value: u32) {
    if is_x2apic() {
        unsafe { registers::write_msr(model_register(offset), value.into()) };
        return;
    }
    unsafe { register(offset).write_volatile(value) };
}

// Finds out how to reach the registers, and returns their address if they are in memory.
pub fn detect() -> Option<u64> {
    let base = registers::read_msr(APIC_BASE);
    if base & X2APIC_ENABLED != 0 {
        X2APIC.store(true, Ordering::Relaxed);
        return None;
    }
    Some(base & 0x000f_ffff_ffff_f000)
}

pub fn disable_pic() {
    unsafe {
        for (command, base, wiring) in [(0x20, PIC_BASE, 4), (0xa0, PIC_BASE + 8, 2)] {
            port::write_u8(command, 0x11);
            port::write_u8(command + 1, base);
            port::write_u8(command + 1, wiring);
            port::write_u8(command + 1, 0x01);
            port::write_u8(command + 1, 0xff);
        }
    }
}

pub fn set_registers(address: *mut u8) {
    REGISTERS.store(address, Ordering::Relaxed);
}

pub fn enable() {
    let base = registers::read_msr(APIC_BASE);
    let same = (base & X2APIC_ENABLED != 0) == is_x2apic();
    assert!(same, "the CPUs use different APIC modes");
    write(TASK_PRIORITY, 0);
    write(SPURIOUS_VECTOR, SOFTWARE_ENABLE | u32::from(SPURIOUS));
}

pub fn calibrate_timer(ticks_per_second: u64, now: fn() -> u64) {
    const SAMPLE: u64 = 20_000_000;
    write(TIMER_DIVIDE, DIVIDE_BY_16);
    write(TIMER_VECTOR, MASKED);
    write(TIMER_START, u32::MAX);
    let start = now();
    while now() - start < SAMPLE {
        core::hint::spin_loop();
    }
    let elapsed = now() - start;
    let counted = u64::from(u32::MAX - read(TIMER_NOW));
    let count = counted * 1_000_000_000 / elapsed / ticks_per_second;
    TICK_COUNT.store(count as u32, Ordering::Relaxed);
}

pub fn start_timer() {
    write(TIMER_DIVIDE, DIVIDE_BY_16);
    write(TIMER_VECTOR, PERIODIC | u32::from(TIMER));
    write(TIMER_START, TICK_COUNT.load(Ordering::Relaxed));
}

pub fn set_id(cpu: usize, apic_id: u32) {
    IDS[cpu].store(apic_id, Ordering::Relaxed);
}

fn command(target: u32, value: u32) {
    if is_x2apic() {
        let command = u64::from(target) << 32 | u64::from(value | ASSERT);
        unsafe {
            // Unlike a write to memory, this could overtake earlier writes.
            asm!("mfence", "lfence", options(nostack, preserves_flags));
            registers::write_msr(model_register(COMMAND_LOW), command);
        }
        return;
    }
    while read(COMMAND_LOW) & SENDING != 0 {
        core::hint::spin_loop();
    }
    write(COMMAND_HIGH, target << 24);
    write(COMMAND_LOW, value | ASSERT);
}

pub fn send(cpu: usize, vector: u8) {
    debug_assert!(cpu != cpu_id());
    command(IDS[cpu].load(Ordering::Relaxed), vector.into());
}

// A device message has only 8 bits for the CPU.
pub fn can_serve_devices(cpu: usize) -> bool {
    IDS[cpu].load(Ordering::Relaxed) < 256
}

// What a device writes, and where, to interrupt a CPU.
pub fn device_message(cpu: usize, line: usize) -> (u32, u32) {
    let address = MESSAGE_ADDRESS | IDS[cpu].load(Ordering::Relaxed) << 12;
    (address, u32::from(FIRST_DEVICE) + line as u32)
}

pub fn stop_other_cpus() {
    if is_x2apic() || !REGISTERS.load(Ordering::Relaxed).is_null() {
        command(0, NMI | ALL_OTHERS);
    }
}

pub fn end_of_interrupt() {
    write(END_OF_INTERRUPT, 0);
}
