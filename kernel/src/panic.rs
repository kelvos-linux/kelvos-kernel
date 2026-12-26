use core::{
    panic::PanicInfo,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::arch;

const NOBODY: usize = usize::MAX;

static PANICKING: AtomicUsize = AtomicUsize::new(NOBODY);

pub fn is_panicking() -> bool {
    PANICKING.load(Ordering::Relaxed) != NOBODY
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let cpu = arch::cpu_id();
    match PANICKING.compare_exchange(NOBODY, cpu, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => {
            arch::apic::stop_other_cpus();
            match info.location() {
                Some(at) => {
                    crate::println!("\nPANIC at {}:{}: {}", at.file(), at.line(), info.message());
                }
                None => crate::println!("\nPANIC: {}", info.message()),
            }
        }
        Err(first) if first != cpu => arch::halt(),
        Err(_) => {}
    }
    crate::selftest::fail_if_testing();
    arch::halt()
}
