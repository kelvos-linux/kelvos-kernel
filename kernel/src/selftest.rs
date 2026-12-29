use core::sync::atomic::{AtomicBool, Ordering};

use crate::{arch, boot::BootInfo, memory, process_tests, scheduler_tests};

static TESTING: AtomicBool = AtomicBool::new(false);

pub fn run(info: &BootInfo) {
    let option = |name: &str| {
        info.command_line
            .split_whitespace()
            .find_map(|word| word.strip_prefix(name))
    };
    let Some(mode) = option("test=") else {
        return;
    };
    TESTING.store(true, Ordering::Relaxed);

    match mode {
        "pass" => {
            arch::tests::breakpoint_returns();
            if let Some(ram) = option("ram=") {
                memory::tests::ram_matches(info, ram.parse().unwrap());
            }
            memory::tests::frames();
            memory::tests::high_memory();
            memory::tests::heap();
            crate::scheduler::pin(0);
            arch::tests::spurious_interrupts();
            scheduler_tests::registers_survive();
            scheduler_tests::fair_share();
            scheduler_tests::steady_ticks();
            scheduler_tests::idle_halts();
            scheduler_tests::clock(2);
            scheduler_tests::stacks_are_reused();
            scheduler_tests::unused_stacks_are_freed();
            scheduler_tests::cpu_ids();
            scheduler_tests::cross_interrupts();
            scheduler_tests::priorities();
            scheduler_tests::deadlines();
            scheduler_tests::long_calls_let_others_run();
            scheduler_tests::sleep_and_wake(20_000);
            scheduler_tests::wake_latency();
            scheduler_tests::map_stress(2);
            process_tests::run();
            crate::println!("TEST PASS");
            arch::qemu_exit(true);
        }
        "clock" => {
            crate::scheduler::pin(0);
            scheduler_tests::clock(60);
            crate::println!("TEST PASS");
            arch::qemu_exit(true);
        }
        "wake" => {
            scheduler_tests::sleep_and_wake(1_000_000);
            crate::println!("TEST PASS");
            arch::qemu_exit(true);
        }
        "random" => {
            let seconds = option("seconds=").map_or(60, |s| s.parse().unwrap());
            let end = arch::now() + seconds * 1_000_000_000;
            while arch::now() < end {
                process_tests::objects(mode);
            }
            crate::println!("TEST PASS");
            arch::qemu_exit(true);
        }
        "goals" => {
            process_tests::objects(mode);
            process_tests::objects("random");
            crate::println!("TEST PASS");
            arch::qemu_exit(true);
        }
        "cycles" | "messages" => {
            process_tests::objects(mode);
            crate::println!("TEST PASS");
            arch::qemu_exit(true);
        }
        "stress" => {
            let seconds = option("seconds=").map_or(60, |text| text.parse().unwrap());
            scheduler_tests::map_stress(seconds);
            crate::println!("TEST PASS");
            arch::qemu_exit(true);
        }
        "smap" => process_tests::read_user_memory(),
        "smep" => process_tests::run_user_memory(),
        "lock-order" => scheduler_tests::wrong_lock_order(),
        "stack-overflow" => panic!("no overflow: {}", arch::tests::overflow_stack(0)),
        "panic" => panic!("test panic"),
        "page-fault" => arch::tests::page_fault(),
        "double-fault" => arch::tests::double_fault(),
        "write-code" => arch::tests::write_kernel_code(0),
        "write-code-alias" => arch::tests::write_kernel_code(memory::tests::alias(info)),
        "double-free" => memory::tests::double_free(),
        "hang" => arch::halt(),
        other => panic!("unknown test mode: {other}"),
    }
}

pub fn fail_if_testing() {
    if TESTING.load(Ordering::Relaxed) {
        arch::qemu_exit(false);
    }
}
