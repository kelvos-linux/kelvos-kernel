#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};

use kelvos_sdk::{
    abi::{BootInfo, Handle, PAGE_SIZE, call, rights},
    calls, entry, println,
    program::{self, Limits},
};
use kelvos_user::{FIRST_HANDLE, find_budget, start_thread, whole_budget_is_back};

entry!(main);

const CHILDREN: usize = 3;
const ROUNDS: u64 = 12;
const ROUND_TIME: u64 = 200_000_000;
const HANDLES: usize = 64;

// Seen handles are sorted by type, eight of each. The last are from messages.
const PROCESS: u64 = 0;
const THREAD: u64 = 1;
const MEMORY: u64 = 2;
const PERMIT: u64 = 3;
const ENDPOINT: u64 = 4;
const NOTIFICATION: u64 = 5;
const REPLY: u64 = 6;
const MIXED: u64 = 7;
const BUFFER: u64 = 0x5000_0000;
const COUNTS: u64 = 0x5100_0000;
const READ_WRITE: u64 = rights::READ | rights::WRITE;

const LIMITS: Limits = Limits {
    memory: 4 << 20,
    max_priority: 15,
};

fn main(argument: u64) -> u32 {
    if argument < 1 << 32 {
        make_random_calls(argument);
    }
    let info = program::boot_info(argument);
    let budget = find_budget(info);
    let file = program::map_module(program::module(info, "random").unwrap()).unwrap();
    let seed = calls::clock_now();
    println!("random calls, seed {seed}");
    let counts = calls::memory_create(PAGE_SIZE).unwrap();
    map_counts(Handle::SELF_PROCESS, counts);
    let mut round = 0;
    // A slow computer may need more rounds until every call has succeeded.
    while round < ROUNDS || (least_done() == 0 && round < 5 * ROUNDS) {
        run_children(info, file, counts, seed.wrapping_add(round * 1000));
        round += 1;
    }
    whole_budget_is_back(info, budget);
    let total: u64 = tested().map(|n| done(n).load(Ordering::Relaxed)).sum();
    let least = least_done();
    println!("{total} random calls succeeded, at least {least} of each, and none did harm");
    assert!(least > 0, "a call never succeeded");
    0
}

fn tested() -> impl Iterator<Item = u64> {
    let numbers = call::ABI_VERSION..call::DEBUG_WRITE;
    numbers.filter(|n| ![call::PROCESS_EXIT, call::THREAD_EXIT].contains(n))
}

fn least_done() -> u64 {
    let counts = tested().map(|n| done(n).load(Ordering::Relaxed));
    counts.min().unwrap_or(0)
}

fn map_counts(process: Handle, counts: Handle) {
    calls::memory_map(process, counts, 0, COUNTS, PAGE_SIZE, READ_WRITE).unwrap();
}

fn run_children(info: &BootInfo, file: &[u8], counts: Handle, seed: u64) {
    let endpoint = calls::endpoint_create().unwrap();
    let ended = calls::notification_create().unwrap();
    // The children share a permit that ends with this round.
    let access = rights::DUPLICATE | rights::TRANSFER | rights::CREATE;
    let permit = calls::handle_duplicate(info.spawn_permit, access, 0).unwrap();
    let children: [Handle; CHILDREN] = core::array::from_fn(|index| {
        let child = program::load(info.spawn_permit, file, &LIMITS).unwrap();
        for (handle, access) in [
            (endpoint, rights::SEND | rights::RECEIVE),
            (ended, rights::SIGNAL | rights::WAIT),
            (permit, rights::CREATE),
        ] {
            let access = access | rights::DUPLICATE | rights::TRANSFER;
            calls::handle_install(child.process, handle, access).unwrap();
        }
        map_counts(child.process, counts);
        let seed = (seed + index as u64) as u32;
        child.start(u64::from(seed), 15).unwrap();
        child.process
    });
    let nothing = calls::notification_create().unwrap();
    let end = calls::clock_now() + ROUND_TIME;
    for (index, child) in children.into_iter().enumerate() {
        let _ = calls::notification_wait(nothing, 1, end + index as u64 * 10_000_000);
        calls::process_kill(child).unwrap();
        program::wait(child).unwrap();
        calls::handle_close(child).unwrap();
    }
    for handle in [endpoint, ended, permit, nothing] {
        calls::handle_revoke(handle).unwrap();
        calls::handle_close(handle).unwrap();
    }
}

static SEEN: [AtomicU64; HANDLES] = [const { AtomicU64::new(0) }; HANDLES];

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, end: u64) -> u64 {
        (self.next() >> 16) % end
    }

    fn handle(&mut self) -> u64 {
        match self.below(20) {
            0 => u64::MAX,
            1 => FIRST_HANDLE.0 + self.below(4),
            _ => SEEN[self.below(HANDLES as u64) as usize].load(Ordering::Relaxed),
        }
    }

    fn of_type(&mut self, kind: u64) -> u64 {
        if self.below(10) == 0 {
            return self.handle();
        }
        SEEN[(kind * 8 + self.below(8)) as usize].load(Ordering::Relaxed)
    }

    fn argument(&mut self) -> u64 {
        match self.below(12) {
            0 => self.next(),
            1 => self.below(8),
            2 => 1 << self.below(64),
            3 => self.next() & 0xf_ff03,
            4 => self.below(16) * PAGE_SIZE,
            5 => BUFFER + self.below(8) * PAGE_SIZE,
            6 => BUFFER + self.below(8 * PAGE_SIZE),
            7 => 0xffff_8000_0000_0000 | self.next(),
            8 => calls::clock_now() + self.below(300_000),
            _ => self.handle(),
        }
    }
}

// The end of a wait, so that threads do not all stop.
fn deadline(random: &mut Random) -> u64 {
    match random.below(200) {
        0 => u64::MAX,
        1..40 => 0,
        _ => calls::clock_now() + random.below(300_000),
    }
}

// Counts the successful calls. One page is shared with all children.
fn done(number: u64) -> &'static AtomicU64 {
    let page = unsafe { &*(COUNTS as *const [AtomicU64; 64]) };
    &page[number.min(63) as usize]
}

// Arguments that often fit the call.
fn fitting(random: &mut Random, number: u64) -> [u64; 6] {
    let one = random.handle();
    let two = random.handle();
    let bits = 1 << random.below(4);
    let copy = rights::DUPLICATE | rights::TRANSFER;
    let special = [
        rights::SEND,
        rights::RECEIVE,
        rights::SIGNAL,
        rights::WAIT,
        rights::WATCH,
        rights::TERMINATE,
        rights::MANAGE,
        rights::READ,
    ][random.below(8) as usize];
    let page = |random: &mut Random| BUFFER + (8 + random.below(24)) * PAGE_SIZE;
    let owner = if random.below(3) == 0 {
        random.of_type(PROCESS)
    } else {
        u64::MAX
    };
    let watched = random.below(2);
    let buffer = BUFFER + random.below(7 * PAGE_SIZE);
    match number {
        call::HANDLE_DUPLICATE => [one, copy | special, random.below(2), 0, 0, 0],
        call::HANDLE_INSTALL => [owner, two, copy | special, 0, 0, 0],
        call::MEMORY_CREATE => [(1 + random.below(6)) * PAGE_SIZE, 0, 0, 0, 0, 0],
        call::MEMORY_MAP => {
            let access = [rights::READ, rights::READ | rights::WRITE][random.below(2) as usize];
            [
                owner,
                random.of_type(MEMORY),
                0,
                page(random),
                PAGE_SIZE,
                access,
            ]
        }
        call::MEMORY_UNMAP => [owner, page(random), PAGE_SIZE, 0, 0, 0],
        call::PROCESS_CREATE => [
            random.of_type(PERMIT),
            (1 + random.below(40)) << 14,
            random.below(16),
            0,
            0,
            0,
        ],
        call::PROCESS_KILL => [random.of_type(PROCESS), 0, 0, 0, 0, 0],
        call::PROCESS_STATUS => [random.of_type(PROCESS), buffer, 0, 0, 0, 0],
        call::THREAD_CREATE => {
            let process = random.of_type(PROCESS);
            [process, buffer, buffer, 0, random.below(16), 0]
        }
        call::THREAD_START => [random.of_type(THREAD), 0, 0, 0, 0, 0],
        call::OBJECT_WATCH => [
            random.of_type(watched),
            random.of_type(NOTIFICATION),
            bits,
            0,
            0,
            0,
        ],
        call::ENDPOINT_CREATE | call::NOTIFICATION_CREATE => [0; 6],
        call::IPC_CALL => [random.of_type(ENDPOINT), write_message(random), 0, 0, 0, 0],
        call::IPC_REPLY => [random.of_type(REPLY), write_message(random), 0, 0, 0, 0],
        call::IPC_RECEIVE => [random.of_type(ENDPOINT), buffer, 0, 0, 0, 0],
        call::NOTIFICATION_SIGNAL | call::NOTIFICATION_WAIT => {
            [random.of_type(NOTIFICATION), bits, 0, 0, 0, 0]
        }
        _ => [one, 0, 0, 0, 0, 0],
    }
}

// The type of the new handle, for calls that return one.
fn result_type(number: u64, used: u64) -> Option<u64> {
    Some(match number {
        call::HANDLE_DUPLICATE => {
            let same = |seen: &AtomicU64| seen.load(Ordering::Relaxed) == used;
            SEEN.iter()
                .position(same)
                .map_or(MIXED, |index| index as u64 / 8)
        }
        call::MEMORY_CREATE => MEMORY,
        call::PROCESS_CREATE => PROCESS,
        call::THREAD_CREATE => THREAD,
        call::ENDPOINT_CREATE => ENDPOINT,
        call::NOTIFICATION_CREATE => NOTIFICATION,
        _ => return None,
    })
}

fn keep(random: &mut Random, kind: u64, handle: u64) {
    if handle != 0 {
        SEEN[(kind * 8 + random.below(8)) as usize].store(handle, Ordering::Relaxed);
    }
}

extern "C" fn random_calls(seed: u64) -> ! {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    loop {
        let number = match random.below(100) {
            0 => random.next(),
            1..12 => call::IPC_CALL,
            12..23 => call::IPC_RECEIVE,
            23..30 => call::IPC_REPLY,
            _ => 14 + random.below(29),
        };
        let mut arguments = match random.below(5) {
            0 => core::array::from_fn(|_| random.argument()),
            _ => fitting(&mut random, number),
        };
        match number {
            // Text would hide the kernel's own messages.
            call::PROCESS_EXIT | call::THREAD_EXIT | call::DEBUG_WRITE => continue,
            // This would only end the test early.
            call::MEMORY_UNMAP if arguments[0] == u64::MAX && arguments[1] < BUFFER => continue,
            call::HANDLE_CLOSE | call::HANDLE_REVOKE if random.below(4) != 0 => continue,
            call::PROCESS_KILL if random.below(4) != 0 => continue,
            call::THREAD_START if random.below(10) != 0 => continue,
            call::IPC_CALL | call::IPC_RECEIVE | call::NOTIFICATION_WAIT => {
                arguments[2] = deadline(&mut random);
            }
            _ => {}
        }
        let Ok(value) = calls::raw(number, arguments) else {
            continue;
        };
        if let Some(kind) = result_type(number, arguments[0]) {
            keep(&mut random, kind, value);
        }
        if number == call::IPC_RECEIVE || number == call::IPC_CALL {
            // Another thread may have changed it, which is fine.
            let message = arguments[1] as *const [u64; 14];
            let message = unsafe { message.read_unaligned() };
            for &handle in &message[8..12] {
                keep(&mut random, MIXED, handle);
            }
            keep(&mut random, REPLY, message[13]);
        }
        done(number).fetch_add(1, Ordering::Relaxed);
    }
}

// Mostly valid, so that handles really move between the processes.
fn write_message(random: &mut Random) -> u64 {
    static MESSAGES: [[AtomicU64; 14]; 8] = [const { [const { AtomicU64::new(0) }; 14] }; 8];
    let message = &MESSAGES[random.below(8) as usize];
    for word in &message[..8] {
        word.store(random.next(), Ordering::Relaxed);
    }
    for word in &message[8..12] {
        let handle = if random.below(3) == 0 {
            random.handle()
        } else {
            0
        };
        word.store(handle, Ordering::Relaxed);
    }
    message[12].store(u64::from(random.below(30) == 0), Ordering::Relaxed);
    message[13].store(0, Ordering::Relaxed);
    message as *const _ as u64
}

fn make_random_calls(seed: u64) -> ! {
    let own = Handle::SELF_PROCESS;
    let memory = calls::memory_create(8 * PAGE_SIZE).unwrap();
    calls::memory_map(own, memory, 0, BUFFER, 8 * PAGE_SIZE, READ_WRITE).unwrap();
    for (index, seen) in SEEN.iter().enumerate() {
        let first = match index as u64 / 8 {
            ENDPOINT => 0,
            NOTIFICATION => 1,
            PERMIT => 2,
            _ => index as u64 % 4,
        };
        seen.store(FIRST_HANDLE.0 + first, Ordering::Relaxed);
    }
    for slot in 1..4 {
        start_thread(slot, random_calls, seed * 4 + slot, 15);
    }
    random_calls(seed * 4)
}
