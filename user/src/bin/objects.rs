#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use kelvos_sdk::{
    abi::{BootInfo, Error, Handle, PAGE_SIZE, call, rights, state},
    calls, entry, println,
    program::{self, Limits},
};
use kelvos_user::{
    create_and_kill, find_budget, join, small_process, small_thread, start_thread,
    whole_budget_is_back,
};

entry!(main);

const OWN: Handle = Handle::SELF_PROCESS;
const READ_WRITE: u64 = rights::READ | rights::WRITE;
const ADDRESS: u64 = 0x5000_0000;

fn main(argument: u64) -> u32 {
    let info = program::boot_info(argument);
    let budget = find_budget(info);
    bad_handles(info);
    rights_only_shrink(info);
    installed_handles(info);
    memory(info);
    limits(info);
    priorities(info);
    life_cycle(info);
    no_permit(info);
    no_loops(info);
    chain(info);
    create_and_kill(info, 300);
    races(info);
    map_while_unmapping();
    whole_budget_is_back(info, budget);
    println!("objects, handles and processes work");
    0
}

fn bad_handles(info: &BootInfo) {
    let memory = calls::memory_create(PAGE_SIZE).unwrap();
    calls::handle_close(memory).unwrap();
    assert_eq!(calls::handle_close(memory), Err(Error::BadHandle));
    let reused = calls::memory_create(PAGE_SIZE).unwrap();
    assert_ne!(memory, reused);
    let old = calls::memory_map(OWN, memory, 0, ADDRESS, PAGE_SIZE, READ_WRITE);
    assert_eq!(old, Err(Error::BadHandle));
    for fake in [
        0,
        1,
        1 << 32 | 4000,
        reused.0 ^ 1 << 32,
        reused.0 | 0xffff_0000,
        u64::MAX - 1,
    ] {
        assert_eq!(calls::handle_close(Handle(fake)), Err(Error::BadHandle));
    }
    assert_eq!(
        calls::process_kill(info.spawn_permit),
        Err(Error::WrongType)
    );
    assert_eq!(calls::thread_start(reused), Err(Error::WrongType));
    assert_eq!(calls::process_kill(OWN), Err(Error::AccessDenied));
    calls::handle_close(reused).unwrap();
}

fn rights_only_shrink(info: &BootInfo) {
    let memory = calls::memory_create(PAGE_SIZE).unwrap();
    let access = rights::READ | rights::DUPLICATE;
    let reader = calls::handle_duplicate(memory, access, 0).unwrap();
    calls::handle_close(memory).unwrap();
    let grown = calls::handle_duplicate(reader, access | rights::WRITE, 0);
    assert_eq!(grown, Err(Error::AccessDenied));
    let unknown = calls::handle_duplicate(reader, 1 << 40, 0);
    assert_eq!(unknown, Err(Error::InvalidArgument));
    let badge = calls::handle_duplicate(reader, rights::READ, 1);
    assert_eq!(badge, Err(Error::InvalidArgument));
    let write = calls::memory_map(OWN, reader, 0, ADDRESS, PAGE_SIZE, READ_WRITE);
    assert_eq!(write, Err(Error::AccessDenied));
    let last = calls::handle_duplicate(reader, rights::READ, 0).unwrap();
    let copy = calls::handle_duplicate(last, rights::READ, 0);
    assert_eq!(copy, Err(Error::AccessDenied));
    calls::memory_map(OWN, last, 0, ADDRESS, PAGE_SIZE, rights::READ).unwrap();
    calls::memory_unmap(OWN, ADDRESS, PAGE_SIZE).unwrap();
    calls::handle_close(last).unwrap();
    calls::handle_close(reader).unwrap();

    let process = small_process(info);
    let weak = calls::handle_duplicate(process, rights::WATCH, 0).unwrap();
    assert_eq!(calls::process_kill(weak), Err(Error::AccessDenied));
    assert_eq!(calls::process_status(weak).unwrap().state, state::RUNNING);
    calls::handle_close(weak).unwrap();
    calls::handle_close(process).unwrap();
}

fn installed_handles(info: &BootInfo) {
    let process = small_process(info);
    let access = rights::CREATE;
    calls::handle_install(process, info.spawn_permit, access).unwrap();
    let memory = calls::memory_create(PAGE_SIZE).unwrap();
    let moved = calls::handle_install(process, memory, rights::READ);
    assert_eq!(moved, Err(Error::AccessDenied));
    calls::handle_close(memory).unwrap();
    calls::process_kill(process).unwrap();
    let late = calls::handle_install(process, info.spawn_permit, access);
    assert_eq!(late, Err(Error::BadState));
    assert_eq!(small_thread(process), Err(Error::BadState));
    calls::handle_close(process).unwrap();
}

fn memory(_: &BootInfo) {
    for size in [0, 1, PAGE_SIZE + 1] {
        assert_eq!(calls::memory_create(size), Err(Error::InvalidArgument));
    }
    let memory = calls::memory_create(3 * PAGE_SIZE).unwrap();
    let map = |offset, address, size, access| {
        calls::memory_map(OWN, memory, offset, address, size, access)
    };
    map(0, ADDRESS, 3 * PAGE_SIZE, READ_WRITE).unwrap();
    map(2 * PAGE_SIZE, ADDRESS + 0x10_0000, PAGE_SIZE, rights::READ).unwrap();
    let word = (ADDRESS + 2 * PAGE_SIZE) as *mut u64;
    let alias = (ADDRESS + 0x10_0000) as *const u64;
    unsafe {
        assert_eq!(word.read_volatile(), 0);
        word.write_volatile(77);
        assert_eq!(alias.read_volatile(), 77);
    }
    let both = map(
        0,
        ADDRESS + 0x20_0000,
        PAGE_SIZE,
        READ_WRITE | rights::EXECUTE,
    );
    assert_eq!(both, Err(Error::InvalidArgument));
    let again = map(0, ADDRESS, PAGE_SIZE, READ_WRITE);
    assert_eq!(again, Err(Error::AlreadyMapped));
    let outside = map(3 * PAGE_SIZE, ADDRESS + 0x20_0000, PAGE_SIZE, READ_WRITE);
    assert_eq!(outside, Err(Error::InvalidArgument));

    calls::memory_unmap(OWN, ADDRESS, PAGE_SIZE).unwrap();
    calls::handle_close(memory).unwrap();
    assert_eq!(unsafe { alias.read_volatile() }, 77);
    calls::memory_unmap(OWN, ADDRESS + PAGE_SIZE, 2 * PAGE_SIZE).unwrap();
    calls::memory_unmap(OWN, ADDRESS + 0x10_0000, PAGE_SIZE).unwrap();
    let bad = calls::raw(call::PROCESS_STATUS, [0, ADDRESS, 0, 0, 0, 0]);
    assert_eq!(bad, Err(Error::BadHandle));
}

fn limits(info: &BootInfo) {
    assert_eq!(calls::memory_create(1 << 40), Err(Error::Limit));
    assert_eq!(calls::memory_create(u64::MAX - 4095), Err(Error::Limit));
    let mut held = [Handle::INVALID; 128];
    let mut count = 0;
    let error = loop {
        match calls::memory_create(8 << 20) {
            Ok(memory) => held[count] = memory,
            Err(error) => break error,
        }
        count += 1;
    };
    assert_eq!(error, Error::Limit);
    held[..count]
        .iter()
        .for_each(|&h| calls::handle_close(h).unwrap());

    let first = calls::memory_create(PAGE_SIZE).unwrap();
    let mut copies = 0;
    let error = loop {
        match calls::handle_duplicate(first, rights::READ, 0) {
            Ok(_) => copies += 1,
            Err(error) => break error,
        }
    };
    assert_eq!(error, Error::Limit);
    assert!(copies > 4000 && copies < 4096);
    let process = calls::process_create(info.spawn_permit, 1 << 20, 16);
    assert_eq!(process, Err(Error::Limit));
    assert_eq!(calls::memory_create(PAGE_SIZE), Err(Error::Limit));
    // Close every handle that is not the permit or a module.
    for index in 0..4096u64 {
        let handle = Handle(1 << 32 | index);
        let keep = handle == info.spawn_permit || info.modules.iter().any(|m| m.memory == handle);
        if !keep {
            for generation in 1..200 {
                let _ = calls::handle_close(Handle(generation << 32 | index));
            }
        }
    }

    let tiny = calls::process_create(info.spawn_permit, PAGE_SIZE, 16);
    assert_eq!(tiny, Err(Error::Limit));
    let process = small_process(info);
    let mut threads = 0;
    let error = loop {
        match small_thread(process) {
            Ok(thread) => {
                calls::thread_start(thread).unwrap();
                calls::handle_close(thread).unwrap();
            }
            Err(error) => break error,
        }
        threads += 1;
    };
    assert_eq!(error, Error::Limit);
    assert!(threads > 10);
    calls::process_kill(process).unwrap();
    program::wait(process).unwrap();
    calls::handle_close(process).unwrap();
}

fn priorities(info: &BootInfo) {
    let high = calls::process_create(info.spawn_permit, 1 << 20, 32);
    assert_eq!(high, Err(Error::InvalidArgument));
    let process = small_process(info);
    let thread = calls::thread_create(process, 0x10_0000, 0x10_0000, 0, 17);
    assert_eq!(thread, Err(Error::AccessDenied));
    let kernel = calls::thread_create(process, 0xffff_8000_0000_0000, 0x10_0000, 0, 16);
    assert_eq!(kernel, Err(Error::InvalidArgument));
    calls::handle_close(process).unwrap();
}

fn life_cycle(info: &BootInfo) {
    let module = program::module(info, "hello").unwrap();
    let file = program::map_module(module).unwrap();
    let limits = Limits {
        memory: 1 << 20,
        max_priority: 16,
    };
    let hello = program::load(info.spawn_permit, file, &limits).unwrap();
    hello.start(9, 16).unwrap();
    let status = program::wait(hello.process).unwrap();
    assert_eq!((status.state, status.code), (state::EXITED, 9));
    calls::process_kill(hello.process).unwrap();
    assert_eq!(calls::process_status(hello.process).unwrap(), status);
    calls::handle_close(hello.process).unwrap();

    let crash = program::load(info.spawn_permit, file, &limits).unwrap();
    let thread = calls::thread_create(crash.process, 0x7000_0000, crash.stack, 0, 16).unwrap();
    calls::thread_start(thread).unwrap();
    assert_eq!(calls::thread_start(thread), Err(Error::BadState));
    let status = program::wait(crash.process).unwrap();
    assert_eq!((status.state, status.code), (state::FAULTED, 14));
    calls::handle_close(thread).unwrap();
    calls::handle_close(crash.process).unwrap();

    let broken = program::load(info.spawn_permit, &file[..200], &limits);
    assert!(broken.is_err());
    program::unmap_module(module).unwrap();
}

fn no_permit(info: &BootInfo) {
    let weak = calls::handle_duplicate(info.spawn_permit, rights::DUPLICATE, 0).unwrap();
    let denied = calls::process_create(weak, 1 << 20, 16);
    assert_eq!(denied, Err(Error::AccessDenied));
    calls::handle_close(weak).unwrap();
    let none = calls::process_create(Handle::INVALID, 1 << 20, 16);
    assert_eq!(none, Err(Error::BadHandle));
    let module = calls::process_create(info.modules[0].memory, 1 << 20, 16);
    assert_eq!(module, Err(Error::WrongType));
}

// These would keep each other alive if both were never started.
fn no_loops(info: &BootInfo) {
    let old = small_process(info);
    let new = small_process(info);
    let thread = small_thread(new).unwrap();
    let refused = Err(Error::BadState);
    assert_eq!(calls::handle_install(old, old, rights::WATCH), refused);
    assert_eq!(calls::handle_install(old, new, rights::WATCH), refused);
    assert_eq!(calls::handle_install(old, thread, rights::WATCH), refused);
    calls::handle_install(new, old, rights::WATCH).unwrap();
    calls::thread_start(thread).unwrap();
    calls::handle_install(old, new, rights::WATCH).unwrap();
    calls::process_kill(new).unwrap();
    for handle in [old, new, thread] {
        calls::handle_close(handle).unwrap();
    }
}

// Each process holds the only handle to the one before it.
fn chain(info: &BootInfo) {
    let mut last = small_process(info);
    for _ in 0..60 {
        let next = small_process(info);
        calls::handle_install(next, last, rights::TERMINATE).unwrap();
        calls::handle_close(last).unwrap();
        last = next;
    }
    calls::handle_close(last).unwrap();
}

static TARGET: AtomicU64 = AtomicU64::new(0);
static ROUND: AtomicU32 = AtomicU32::new(0);
static FINISHED: AtomicU32 = AtomicU32::new(0);
const ROUNDS: u32 = 200;
const HELPERS: u32 = 2;

extern "C" fn helper(_: u64) -> ! {
    let mut seen = 0;
    while seen < ROUNDS {
        if ROUND.load(Ordering::Acquire) == seen {
            calls::thread_yield();
            continue;
        }
        seen += 1;
        let process = Handle(TARGET.load(Ordering::Relaxed));
        for _ in 0..20 {
            let Ok(thread) = small_thread(process) else {
                break;
            };
            let _ = calls::thread_start(thread);
            let _ = calls::handle_close(thread);
            let _ = calls::memory_unmap(process, 0x10_0000, PAGE_SIZE);
        }
        FINISHED.fetch_add(1, Ordering::Release);
    }
    calls::thread_exit()
}

// Threads change a process while another thread kills it.
fn races(info: &BootInfo) {
    let stacks = calls::memory_create(HELPERS as u64 * 0x4000).unwrap();
    let size = HELPERS as u64 * 0x4000;
    calls::memory_map(OWN, stacks, 0, ADDRESS, size, READ_WRITE).unwrap();
    for index in 1..=HELPERS as u64 {
        let stack = ADDRESS + index * 0x4000 - 8;
        let entry = helper as extern "C" fn(u64) -> ! as usize as u64;
        let thread = calls::thread_create(OWN, entry, stack, 0, 16).unwrap();
        calls::thread_start(thread).unwrap();
        calls::handle_close(thread).unwrap();
    }
    for round in 1..=ROUNDS {
        let process = small_process(info);
        TARGET.store(process.0, Ordering::Relaxed);
        FINISHED.store(0, Ordering::Relaxed);
        ROUND.store(round, Ordering::Release);
        for _ in 0..round % 5 {
            calls::thread_yield();
        }
        calls::process_kill(process).unwrap();
        while FINISHED.load(Ordering::Acquire) < HELPERS {
            calls::thread_yield();
        }
        let ended = program::wait(process).unwrap().state;
        assert!(ended == state::KILLED || ended == state::FAULTED);
        calls::handle_close(process).unwrap();
    }
    // The helpers may still be leaving their stacks, so those stay mapped.
    calls::handle_close(stacks).unwrap();
}

const REUSED: u64 = 0x5100_0000;
const REUSED_SIZE: u64 = 64 * PAGE_SIZE;
const REUSE_ROUNDS: u32 = 500;
static UNMAPPING: AtomicU32 = AtomicU32::new(0);
static MAPPED: AtomicU32 = AtomicU32::new(0);

extern "C" fn map_again(_: u64) -> ! {
    for round in 1..=REUSE_ROUNDS {
        let memory = calls::memory_create(PAGE_SIZE).unwrap();
        while UNMAPPING.load(Ordering::Acquire) < round {
            calls::thread_yield();
        }
        while calls::memory_map(OWN, memory, 0, REUSED, PAGE_SIZE, READ_WRITE).is_err() {
            calls::thread_yield();
        }
        calls::handle_close(memory).unwrap();
        MAPPED.store(round, Ordering::Release);
    }
    calls::thread_exit()
}

fn map_while_unmapping() {
    let thread = start_thread(0, map_again, 0, 16);
    for round in 1..=REUSE_ROUNDS {
        let memory = calls::memory_create(REUSED_SIZE).unwrap();
        calls::memory_map(OWN, memory, 0, REUSED, REUSED_SIZE, READ_WRITE).unwrap();
        calls::handle_close(memory).unwrap();
        UNMAPPING.store(round, Ordering::Release);
        calls::memory_unmap(OWN, REUSED, REUSED_SIZE).unwrap();
        while MAPPED.load(Ordering::Acquire) < round {
            calls::thread_yield();
        }
        calls::memory_unmap(OWN, REUSED, PAGE_SIZE).expect("a new mapping was lost");
    }
    join(thread);
}
