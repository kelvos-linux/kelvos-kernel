use core::sync::atomic::{AtomicU64, Ordering, fence};

use super::{
    apic,
    cpu::{MAX_CPUS, cpu_id},
    registers,
};

static REQUESTED: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static DONE: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

pub fn serve_flush() {
    let cpu = cpu_id();
    let requested = REQUESTED[cpu].load(Ordering::SeqCst);
    if DONE[cpu].load(Ordering::Relaxed) != requested {
        registers::flush_all();
        DONE[cpu].store(requested, Ordering::Release);
    }
}

pub fn flush_cpus(cpus: &AtomicU64) {
    fence(Ordering::SeqCst);
    let cpus = cpus.load(Ordering::SeqCst);
    let this = cpu_id();
    let targets = || (0..MAX_CPUS).filter(move |&cpu| cpus & 1 << cpu != 0);
    let mut tickets = [0; MAX_CPUS];
    for cpu in targets() {
        if cpu == this {
            registers::flush_all();
        } else {
            tickets[cpu] = REQUESTED[cpu].fetch_add(1, Ordering::SeqCst) + 1;
            apic::send(cpu, apic::FLUSH);
        }
    }
    for cpu in targets().filter(|&cpu| cpu != this) {
        while DONE[cpu].load(Ordering::Acquire) < tickets[cpu] {
            serve_flush();
            core::hint::spin_loop();
        }
    }
}
