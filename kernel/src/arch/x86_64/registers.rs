use core::arch::asm;

const EFER: u32 = 0xc000_0080;
const EFER_SYSCALL: u64 = 1;
const EFER_NO_EXECUTE: u64 = 1 << 11;
const CR0_WRITE_PROTECT: u64 = 1 << 16;

pub fn read_msr(register: u32) -> u64 {
    let (low, high): (u32, u32);
    unsafe {
        asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high, options(nomem, nostack));
    }
    u64::from(high) << 32 | u64::from(low)
}

pub unsafe fn write_msr(register: u32, value: u64) {
    unsafe {
        asm!(
            "wrmsr",
            in("ecx") register,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nostack),
        );
    }
}

pub fn enable_syscall() {
    unsafe { write_msr(EFER, read_msr(EFER) | EFER_SYSCALL) };
}

pub fn enable_page_protection() {
    unsafe {
        write_msr(EFER, read_msr(EFER) | EFER_NO_EXECUTE);
        let mut value: u64;
        asm!("mov {}, cr0", out(reg) value);
        value |= CR0_WRITE_PROTECT;
        asm!("mov cr0, {}", in(reg) value);
    }
}

pub fn flush_page(address: u64) {
    unsafe { asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags)) };
}

pub fn flush_all() {
    unsafe { asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _, options(nostack, preserves_flags)) };
}

#[cfg(debug_assertions)]
pub fn interrupts_enabled() -> bool {
    let flags: u64;
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(preserves_flags)) };
    flags & 1 << 9 != 0
}

pub fn load_page_table(root: u64) {
    unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags)) };
}
