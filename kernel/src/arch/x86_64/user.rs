use core::{
    arch::{asm, naked_asm, x86_64::__cpuid_count},
    cell::UnsafeCell,
    sync::atomic::{AtomicBool, Ordering},
};

use kelvos_abi::{Error, USER_END, USER_START};

use super::registers;

const CR0_MONITOR: u64 = 1 << 1;
const CR0_EMULATE: u64 = 1 << 2;
const CR0_TASK_SWITCHED: u64 = 1 << 3;
const CR4_FXSAVE: u64 = 1 << 9;
const CR4_SIMD_EXCEPTIONS: u64 = 1 << 10;
const CR4_UMIP: u64 = 1 << 11;
const CR4_SMEP: u64 = 1 << 20;
const CR4_SMAP: u64 = 1 << 21;

pub const USER_CODE: u64 = 0x23;
pub const USER_DATA: u64 = 0x1b;
const INTERRUPTS_ON: u64 = 0x202;

const FS_BASE: u32 = 0xc000_0100;

static SMAP: AtomicBool = AtomicBool::new(false);

pub fn init_user_mode() {
    let features = __cpuid_count(7, 0);
    let mut cr4: u64;
    unsafe {
        asm!("mov {}, cr4", out(reg) cr4);
        cr4 |= CR4_FXSAVE | CR4_SIMD_EXCEPTIONS;
        if features.ebx & 1 << 7 != 0 {
            cr4 |= CR4_SMEP;
        }
        if features.ebx & 1 << 20 != 0 {
            cr4 |= CR4_SMAP;
            SMAP.store(true, Ordering::Relaxed);
        }
        if features.ecx & 1 << 2 != 0 {
            cr4 |= CR4_UMIP;
        }
        asm!("mov cr4, {}", in(reg) cr4);

        let mut cr0: u64;
        asm!("mov {}, cr0", out(reg) cr0);
        cr0 = cr0 & !(CR0_EMULATE | CR0_TASK_SWITCHED) | CR0_MONITOR;
        asm!("mov cr0, {}", in(reg) cr0);
    }
}

// Programs reach their thread-local data through FS, which the kernel never uses.
// Another kind of address would fault here, in kernel mode.
pub fn set_local(address: u64) {
    assert!(address <= USER_END, "not a user address");
    unsafe { registers::write_msr(FS_BASE, address) };
}

pub fn deny_user_access() {
    if SMAP.load(Ordering::Relaxed) {
        unsafe { asm!("clac", options(nostack)) };
    }
}

fn allow_user_access() {
    if SMAP.load(Ordering::Relaxed) {
        unsafe { asm!("stac", options(nostack)) };
    }
}

#[repr(C, align(16))]
pub struct FloatState(UnsafeCell<[u8; 512]>);

impl FloatState {
    pub const fn new() -> Self {
        let mut bytes = [0; 512];
        [bytes[0], bytes[1]] = 0x037fu16.to_le_bytes();
        [bytes[24], bytes[25]] = 0x1f80u16.to_le_bytes();
        Self(UnsafeCell::new(bytes))
    }

    pub fn save(&self) {
        unsafe { asm!("fxsave64 [{}]", in(reg) self.0.get(), options(nostack)) };
    }

    pub fn restore(&self) {
        unsafe { asm!("fxrstor64 [{}]", in(reg) self.0.get(), options(nostack)) };
    }
}

pub fn enter_user(entry: u64, stack: u64, argument: u64) -> ! {
    unsafe {
        asm!(
            "push {data}",
            "push {stack}",
            "push {flags}",
            "push {code}",
            "push {entry}",
            "xor eax, eax",
            "xor ebx, ebx",
            "xor ecx, ecx",
            "xor edx, edx",
            "xor esi, esi",
            "xor ebp, ebp",
            "xor r8d, r8d",
            "xor r9d, r9d",
            "xor r10d, r10d",
            "xor r11d, r11d",
            "xor r12d, r12d",
            "xor r13d, r13d",
            "xor r14d, r14d",
            "xor r15d, r15d",
            "swapgs",
            "iretq",
            data = const USER_DATA,
            flags = const INTERRUPTS_ON,
            code = const USER_CODE,
            stack = in(reg) stack,
            entry = in(reg) entry,
            in("rdi") argument,
            options(noreturn),
        );
    }
}

#[unsafe(naked)]
unsafe extern "C" fn copy(to: *mut u8, from: *const u8, length: usize) -> u64 {
    naked_asm!(
        "mov rcx, rdx",
        ".global user_copy_access",
        "user_copy_access:",
        "rep movsb",
        "xor eax, eax",
        "ret",
        ".global user_copy_failed",
        "user_copy_failed:",
        "mov eax, 1",
        "ret",
    )
}

unsafe extern "C" {
    static user_copy_access: u8;
    static user_copy_failed: u8;
}

pub fn copy_recovery(rip: u64, address: u64) -> Option<u64> {
    let in_copy = rip == &raw const user_copy_access as u64;
    (in_copy && address < USER_END).then_some(&raw const user_copy_failed as u64)
}

fn checked_copy(to: *mut u8, from: *const u8, length: usize, user: u64) -> Result<(), Error> {
    let end = user.checked_add(length as u64).ok_or(Error::BadAddress)?;
    if user < USER_START || end > USER_END {
        return Err(Error::BadAddress);
    }
    crate::sync::assert_unlocked();
    allow_user_access();
    let failed = unsafe { copy(to, from, length) };
    deny_user_access();
    if failed == 0 {
        Ok(())
    } else {
        Err(Error::BadAddress)
    }
}

pub fn copy_from_user(to: &mut [u8], from: u64) -> Result<(), Error> {
    checked_copy(to.as_mut_ptr(), from as *const u8, to.len(), from)
}

pub fn copy_to_user(to: u64, from: &[u8]) -> Result<(), Error> {
    checked_copy(to as *mut u8, from.as_ptr(), from.len(), to)
}
