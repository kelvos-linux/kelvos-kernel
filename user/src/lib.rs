#![no_std]

use core::sync::atomic::{AtomicU64, Ordering};

use kelvos_sdk::{
    abi::{BootInfo, Handle, Message, PAGE_SIZE, rights, state},
    calls, println,
    program::{self, Limits},
};

pub const LIMITS: Limits = Limits {
    memory: 1 << 20,
    max_priority: 16,
};

// `jmp $`
const LOOP: [u8; 2] = [0xeb, 0xfe];
const CODE: u64 = 0x10_0000;

pub fn small_process(info: &BootInfo) -> Handle {
    let own = Handle::SELF_PROCESS;
    let access = rights::READ | rights::WRITE;
    let process = calls::process_create(info.spawn_permit, LIMITS.memory, 16).unwrap();
    let memory = calls::memory_create(PAGE_SIZE).unwrap();
    calls::memory_map(own, memory, 0, CODE, PAGE_SIZE, access).unwrap();
    unsafe { (CODE as *mut [u8; 2]).write_volatile(LOOP) };
    calls::memory_unmap(own, CODE, PAGE_SIZE).unwrap();
    let access = rights::READ | rights::EXECUTE;
    calls::memory_map(process, memory, 0, CODE, PAGE_SIZE, access).unwrap();
    calls::handle_close(memory).unwrap();
    process
}

pub fn small_thread(process: Handle) -> Result<Handle, kelvos_sdk::abi::Error> {
    calls::thread_create(process, CODE, CODE, 0, 16)
}

pub fn create_and_kill(info: &BootInfo, cycles: u32) {
    for cycle in 0..cycles {
        let process = small_process(info);
        if cycle % 4 != 0 {
            for _ in 0..cycle % 4 {
                let thread = small_thread(process).unwrap();
                calls::thread_start(thread).unwrap();
                calls::handle_close(thread).unwrap();
            }
        }
        if cycle % 8 >= 4 {
            calls::thread_yield();
        }
        if cycle % 16 != 0 {
            calls::process_kill(process).unwrap();
            assert_eq!(program::wait(process).unwrap().state, state::KILLED);
        }
        calls::handle_close(process).unwrap();
    }
}

// The kernel returns a budget shortly after the last handle is closed.
fn can_spend(info: &BootInfo, amount: u64, patience: u64) -> bool {
    let end = calls::clock_now() + patience;
    loop {
        if let Ok(process) = calls::process_create(info.spawn_permit, amount, 16) {
            calls::handle_close(process).unwrap();
            return true;
        }
        if calls::clock_now() > end {
            return false;
        }
        pause();
    }
}

// Unlike a yield, this also lets threads with a lower priority run.
fn pause() {
    let nothing = calls::notification_create().unwrap();
    let _ = calls::notification_wait(nothing, 1, calls::clock_now() + 1_000_000);
    calls::handle_close(nothing).unwrap();
}

pub fn whole_budget_is_back(info: &BootInfo, budget: u64) {
    assert!(can_spend(info, budget, 5_000_000_000), "budget was lost");
}

pub fn find_budget(info: &BootInfo) -> u64 {
    let (mut good, mut bad) = (1 << 20, 1 << 40);
    while bad - good > 1 {
        let middle = (good + bad) / 2;
        if can_spend(info, middle, 20_000_000) {
            good = middle;
        } else {
            bad = middle;
        }
    }
    whole_budget_is_back(info, LIMITS.memory);
    good
}

pub mod partner {
    pub const ECHO: u64 = 0;
    pub const CALL: u64 = 1;
    pub const EXIT_WITH_CALL: u64 = 2;
    pub const KEEP_CALLING: u64 = 3;
    pub const USE_HANDLE: u64 = 4;
    pub const CRASH: u64 = 5;

    // In the last byte of a message, this ends an echo server.
    pub const LAST: u8 = 0xee;
}

pub const FIRST_HANDLE: Handle = Handle(1 << 32);

pub struct Partners<'a> {
    pub info: &'a BootInfo,
    pub file: &'a [u8],
}

impl Partners<'_> {
    pub fn start(&self, job: u64, endpoint: Handle, access: u64) -> Handle {
        let loaded = program::load(self.info.spawn_permit, self.file, &LIMITS).unwrap();
        let handle = calls::handle_install(loaded.process, endpoint, access).unwrap();
        assert_eq!(handle, FIRST_HANDLE);
        loaded.start(job, 16).unwrap();
        loaded.process
    }
}

const STACKS: u64 = 0x6000_0000;
const STACK_SIZE: u64 = 0x4000;

// Each slot is one stack, and is mapped only once.
pub fn start_thread(slot: u64, entry: extern "C" fn(u64) -> !, argument: u64, level: u8) -> Handle {
    static MAPPED: AtomicU64 = AtomicU64::new(0);
    let own = Handle::SELF_PROCESS;
    let bottom = STACKS + slot * 2 * STACK_SIZE;
    if MAPPED.fetch_or(1 << slot, Ordering::Relaxed) & 1 << slot == 0 {
        let memory = calls::memory_create(STACK_SIZE).unwrap();
        let access = rights::READ | rights::WRITE;
        calls::memory_map(own, memory, 0, bottom, STACK_SIZE, access).unwrap();
        calls::handle_close(memory).unwrap();
    }
    let entry = entry as usize as u64;
    let stack = bottom + STACK_SIZE - 8;
    let thread = calls::thread_create(own, entry, stack, argument, level).unwrap();
    calls::thread_start(thread).unwrap();
    thread
}

pub fn join(thread: Handle) {
    let ended = calls::notification_create().unwrap();
    calls::object_watch(thread, ended, 1).unwrap();
    calls::notification_wait(ended, 1, u64::MAX).unwrap();
    calls::handle_close(ended).unwrap();
    calls::handle_close(thread).unwrap();
}

pub fn exchange(partners: &Partners, count: u64) {
    let endpoint = calls::endpoint_create().unwrap();
    let server = partners.start(partner::ECHO, endpoint, rights::RECEIVE);
    let client = calls::handle_duplicate(endpoint, rights::SEND, 0).unwrap();
    calls::handle_close(endpoint).unwrap();
    let start = calls::clock_now();
    for number in 1..=count {
        let mut message = Message::EMPTY;
        message.data[..8].copy_from_slice(&number.to_le_bytes());
        message.data[8] = !number as u8;
        if number == count {
            message.data[63] = partner::LAST;
        }
        let sent = message.data;
        calls::ipc_call(client, &mut message, u64::MAX).unwrap();
        assert_eq!(message.data, sent, "a wrong reply");
    }
    let time = (calls::clock_now() - start) / count;
    println!("{count} messages, {time} ns each");
    assert_eq!(program::wait(server).unwrap().code, 0);
    calls::handle_close(client).unwrap();
    calls::handle_close(server).unwrap();
}

static PING: AtomicU64 = AtomicU64::new(0);
static PONG: AtomicU64 = AtomicU64::new(0);

extern "C" fn answer_signals(count: u64) -> ! {
    let [ping, pong] = [&PING, &PONG].map(|n| Handle(n.load(Ordering::Relaxed)));
    for number in 0..count {
        let bit = 1 << (number % 64);
        assert_eq!(calls::notification_wait(ping, bit, u64::MAX), Ok(bit));
        calls::notification_signal(pong, bit).unwrap();
    }
    calls::thread_exit()
}

pub fn exchange_signals(count: u64) {
    let ping = calls::notification_create().unwrap();
    let pong = calls::notification_create().unwrap();
    PING.store(ping.0, Ordering::Relaxed);
    PONG.store(pong.0, Ordering::Relaxed);
    let thread = start_thread(0, answer_signals, count, 16);
    for number in 0..count {
        let bit = 1 << (number % 64);
        calls::notification_signal(ping, bit).unwrap();
        assert_eq!(calls::notification_wait(pong, bit, u64::MAX), Ok(bit));
    }
    join(thread);
    println!("{} signals, none lost", 2 * count);
    calls::handle_close(ping).unwrap();
    calls::handle_close(pong).unwrap();
}
