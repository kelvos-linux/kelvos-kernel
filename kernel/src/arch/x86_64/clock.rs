use core::{
    arch::{
        asm,
        x86_64::{__cpuid, _rdtsc},
    },
    sync::atomic::{AtomicPtr, AtomicU64, Ordering},
};

use super::port;

const HPET_PERIOD: usize = 0x4;
const HPET_CAPABILITIES: usize = 0x0;
const HPET_CONFIGURATION: usize = 0x10;
const HPET_COUNTER: usize = 0xf0;
const HPET_64_BIT: u32 = 1 << 13;

const FEMTOSECONDS: u128 = 1_000_000;
const PIT_HZ: u64 = 1_193_182;

static HPET: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
static START: AtomicU64 = AtomicU64::new(0);
// Femtoseconds per count; zero while the clock is the TSC.
static PERIOD: AtomicU64 = AtomicU64::new(0);
static TSC_HZ: AtomicU64 = AtomicU64::new(0);

fn hpet(offset: usize) -> *mut u8 {
    unsafe { HPET.load(Ordering::Relaxed).add(offset) }
}

fn hpet_counter() -> u64 {
    unsafe { hpet(HPET_COUNTER).cast::<u64>().read_volatile() }
}

fn hpet_period() -> u64 {
    u64::from(unsafe { hpet(HPET_PERIOD).cast::<u32>().read_volatile() })
}

fn tsc() -> u64 {
    unsafe {
        asm!("lfence", options(nostack, preserves_flags));
        _rdtsc()
    }
}

fn tsc_is_invariant() -> bool {
    __cpuid(0x8000_0000).eax >= 0x8000_0007 && __cpuid(0x8000_0007).edx & 1 << 8 != 0
}

fn start_hpet(address: *mut u8) -> bool {
    HPET.store(address, Ordering::Relaxed);
    unsafe {
        if hpet(HPET_CAPABILITIES).cast::<u32>().read_volatile() & HPET_64_BIT == 0 {
            return false;
        }
        let configuration = hpet(HPET_CONFIGURATION).cast::<u64>();
        configuration.write_volatile(configuration.read_volatile() | 1);
    }
    true
}

fn tsc_hz_from_hpet() -> u64 {
    let period = hpet_period();
    let wait = 50_000_000_000_000 / period;
    let (start, tsc_start) = (hpet_counter(), tsc());
    while hpet_counter() - start < wait {
        core::hint::spin_loop();
    }
    let (end, tsc_end) = (hpet_counter(), tsc());
    let elapsed = u128::from(end - start) * u128::from(period);
    (u128::from(tsc_end - tsc_start) * 1_000_000_000_000_000 / elapsed) as u64
}

fn tsc_hz_from_pit() -> u64 {
    const COUNT: u64 = PIT_HZ / 20;
    unsafe {
        port::write_u8(0x61, port::read_u8(0x61) & !0x03);
        port::write_u8(0x43, 0xb0);
        port::write_u8(0x42, COUNT as u8);
        port::write_u8(0x42, (COUNT >> 8) as u8);
        port::write_u8(0x61, port::read_u8(0x61) | 0x01);
        let start = tsc();
        while port::read_u8(0x61) & 0x20 == 0 {
            core::hint::spin_loop();
        }
        (tsc() - start) * PIT_HZ / COUNT
    }
}

pub fn init_clock(hpet: Option<*mut u8>) -> &'static str {
    let has_hpet = hpet.is_some_and(start_hpet);
    if has_hpet && !tsc_is_invariant() {
        PERIOD.store(hpet_period(), Ordering::Relaxed);
        START.store(hpet_counter(), Ordering::Relaxed);
        return "HPET";
    }
    let hz = if has_hpet {
        tsc_hz_from_hpet()
    } else {
        tsc_hz_from_pit()
    };
    TSC_HZ.store(hz, Ordering::Relaxed);
    START.store(tsc(), Ordering::Relaxed);
    "TSC"
}

pub fn now() -> u64 {
    let period = PERIOD.load(Ordering::Relaxed);
    let start = START.load(Ordering::Relaxed);
    if period != 0 {
        return (u128::from(hpet_counter() - start) * u128::from(period) / FEMTOSECONDS) as u64;
    }
    let hz = u128::from(TSC_HZ.load(Ordering::Relaxed));
    (u128::from(tsc().saturating_sub(start)) * 1_000_000_000 / hz) as u64
}

pub fn rtc_seconds() -> u8 {
    let read = |index: u8| unsafe {
        port::write_u8(0x70, 0x80u8 | index);
        port::read_u8(0x71)
    };
    loop {
        while read(0x0a) & 0x80 != 0 {
            core::hint::spin_loop();
        }
        let seconds = read(0);
        if seconds == read(0) {
            return seconds;
        }
    }
}
