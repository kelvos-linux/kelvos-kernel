#![no_std]
#![no_main]
#![feature(allocator_ext)]

extern crate alloc;

mod acpi;
mod arch;
mod boot;
mod deadlines;
mod device;
mod handles;
mod interrupt;
mod ipc;
mod lease;
mod list;
mod log;
mod memory;
mod notification;
mod panic;
mod process;
mod scheduler;
mod sync;
mod syscall;
mod thread;
mod tree;

use core::mem::ManuallyDrop;

use memory::stacks::Stack;

static HANDLERS: arch::Handlers = arch::Handlers {
    tick: scheduler::tick,
    leave: scheduler::leave,
    poked: scheduler::poked,
    device: interrupt::arrived,
    is_stopping: panic::is_panicking,
    is_guard_page: memory::stacks::is_guard,
    syscall: syscall::handle,
    user_fault: process::user_fault,
    leave_to_user: scheduler::leave_to_user,
};

const CPU_START_TIMEOUT: u64 = 2_000_000_000;

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    arch::init_console();
    arch::init_boot_cpu();
    println!();
    println!("Hello from KelvOS");

    let info = boot::BootInfo::read();
    println!("bootloader: {} {}", info.loader_name, info.loader_version);
    println!("RAM: {} MiB", info.ram() >> 20);
    memory::init(&info);

    let hpet = info.acpi.and_then(acpi::hpet_address);
    let clock = arch::init_clock(hpet.map(memory::map_device));
    println!("clock: {clock}");

    arch::set_handlers(&HANDLERS);
    arch::init_user_mode();
    arch::apic::disable_pic();
    if let Some(address) = arch::apic::detect() {
        arch::apic::set_registers(memory::map_device(address));
    }
    let name = if arch::apic::is_x2apic() {
        "x2APIC"
    } else {
        "xAPIC"
    };
    println!("interrupts: {name}");
    arch::apic::enable();
    arch::apic::calibrate_timer(scheduler::TICKS_PER_SECOND, arch::now);
    arch::apic::start_timer();

    arch::apic::set_id(0, boot::boot_apic_id());

    thread::spawn(main);
    scheduler::start()
}

fn start_cpus() {
    for (apic_id, id) in boot::other_apic_ids().zip(1..arch::MAX_CPUS) {
        let stacks = [(); 3].map(|()| {
            let stack = Stack::new().expect("no memory for fault stacks");
            ManuallyDrop::new(stack).top()
        });
        arch::prepare_cpu(id, apic_id, stacks);
        boot::start_cpu(apic_id, id, enter_cpu);
        let deadline = arch::now() + CPU_START_TIMEOUT;
        while !scheduler::online().any(|cpu| cpu == id) {
            assert!(arch::now() < deadline, "CPU {id} did not start");
            core::hint::spin_loop();
        }
    }
    println!("{} CPUs online", scheduler::online().count());
}

fn enter_cpu(id: usize) -> ! {
    memory::tables::activate_kernel();
    arch::init_cpu(id);
    arch::init_user_mode();
    arch::apic::enable();
    arch::apic::start_timer();
    scheduler::start()
}

fn main() {
    start_cpus();
    thread::spawn_with(
        thread::Options {
            priority: thread::HIGHEST,
            ..Default::default()
        },
        || scheduler::reap(process::reap),
    );

    let init = process::start_first("init").expect("cannot start init");
    let status = process::wait(&init);
    println!("init ended: {status:?}");
    process::wait_for_all();
    println!("no user process is left, halting");
}
