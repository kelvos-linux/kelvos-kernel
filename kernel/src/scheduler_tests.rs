use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use kelvos_abi::{PAGE_SIZE, rights};

use crate::{
    arch,
    memory::{account::Account, frames, object::MemoryObject, space::AddressSpace, stacks},
    scheduler,
    sync::{Event, Lock, Rank},
    thread::{self, Options, Thread},
};

const MILLISECOND: u64 = 1_000_000;
const SECOND: u64 = 1000 * MILLISECOND;

fn account() -> alloc::sync::Arc<Account> {
    Account::new(1 << 40).unwrap()
}

fn on(cpu: usize) -> Options {
    Options {
        cpu,
        ..Options::default()
    }
}

fn last_cpu() -> usize {
    scheduler::online().last().unwrap()
}

fn join(thread: &Arc<Thread>) {
    while !thread.is_dead() {
        scheduler::sleep(MILLISECOND);
    }
}

pub fn registers_survive() {
    static STOP: AtomicBool = AtomicBool::new(false);
    static GOOD: AtomicU64 = AtomicU64::new(0);
    let threads = [1000, 2000, 3000].map(|seed| {
        thread::spawn(move || {
            let kept = arch::with_interrupts(|| arch::tests::hold_registers(seed, &STOP));
            GOOD.fetch_add(kept, Ordering::Relaxed);
        })
    });
    scheduler::sleep(200 * MILLISECOND);
    STOP.store(true, Ordering::Relaxed);
    threads.iter().for_each(join);
    assert!(GOOD.load(Ordering::Relaxed) == 3, "a switch lost registers");
}

pub fn fair_share() {
    static STOP: AtomicBool = AtomicBool::new(false);
    let threads = [(); 2].map(|()| {
        thread::spawn_with(on(0), || {
            arch::with_interrupts(|| {
                while !STOP.load(Ordering::Relaxed) {
                    core::hint::spin_loop();
                }
            })
        })
    });
    scheduler::sleep(SECOND);
    let [a, b] = threads.each_ref().map(|t| t.ticks.load(Ordering::Relaxed));
    STOP.store(true, Ordering::Relaxed);
    threads.iter().for_each(join);
    crate::println!("busy threads ran {a} and {b} ticks");
    assert!(a.min(b) > 200 && a.abs_diff(b) <= 30, "unfair share");
}

pub fn steady_ticks() {
    let (start, ticks) = (arch::now(), scheduler::ticks());
    scheduler::sleep(SECOND);
    let expected = (arch::now() - start) * scheduler::TICKS_PER_SECOND / SECOND;
    let counted = scheduler::ticks() - ticks;
    crate::println!("{counted} ticks, expected {expected}");
    // Emulated CPUs may skip ticks.
    let steady = counted * 2 > expected && counted * 20 < expected * 21;
    assert!(steady, "unsteady ticks");
}

pub fn idle_halts() {
    let before = scheduler::halts();
    scheduler::sleep(100 * MILLISECOND);
    assert!(scheduler::halts() - before > 50, "the CPU did not halt");
}

pub fn clock(seconds: u64) {
    let next_second = || {
        let old = arch::rtc_seconds();
        while arch::rtc_seconds() == old {
            core::hint::spin_loop();
        }
        arch::now()
    };
    let start = next_second();
    let mut end = start;
    for _ in 0..seconds {
        end = next_second();
    }
    let error = (end - start).abs_diff(seconds * SECOND) / 1000;
    crate::println!("clock is off by {error} us after {seconds} s");
    assert!(error < 20_000 + seconds * 1000, "the clock is wrong");
}

pub fn stacks_are_reused() {
    join(&thread::spawn(|| {}));
    scheduler::sleep(20 * MILLISECOND);
    let unused = stacks::unused_frames();
    let before = frames::free_count();
    for _ in 0..100 {
        join(&thread::spawn(|| {}));
        let end = arch::now() + 5 * SECOND;
        while stacks::unused_frames() < unused {
            assert!(arch::now() < end, "a stack was not returned");
            scheduler::yield_now();
        }
    }
    let after = frames::free_count();
    assert!(before.abs_diff(after) <= 2, "threads leak memory");
}

pub fn unused_stacks_are_freed() {
    const THREADS: usize = 300;
    static STOP: AtomicBool = AtomicBool::new(false);
    let before = frames::free_count() + stacks::unused_frames();
    let mut addresses = 0;
    for round in 0..5 {
        STOP.store(false, Ordering::Relaxed);
        let threads: Vec<_> = (0..THREADS)
            .map(|_| {
                thread::spawn(|| {
                    while !STOP.load(Ordering::Relaxed) {
                        scheduler::sleep(MILLISECOND);
                    }
                })
            })
            .collect();
        STOP.store(true, Ordering::Relaxed);
        threads.iter().for_each(join);
        drop(threads);
        let end = arch::now() + 5 * SECOND;
        // The page tables of the stacks stay.
        while stacks::unused_frames() > stacks::MOST_UNUSED * stacks::SIZE / PAGE_SIZE
            || frames::free_count() + stacks::unused_frames() + 32 < before
        {
            assert!(arch::now() < end, "unused stacks keep their memory");
            scheduler::sleep(MILLISECOND);
        }
        if round == 0 {
            addresses = stacks::addresses_used();
        }
    }
    let grown = stacks::addresses_used() - addresses;
    assert!(
        grown <= 8 * 2 * stacks::SIZE,
        "stack addresses are not reused"
    );
}

pub fn cpu_ids() {
    static SEEN: AtomicU64 = AtomicU64::new(0);
    for cpu in scheduler::online() {
        join(&thread::spawn_with(on(cpu), move || {
            assert!(arch::cpu_id() == cpu, "wrong CPU ID");
            SEEN.fetch_or(1 << cpu, Ordering::Relaxed);
        }));
    }
    let count = SEEN.load(Ordering::Relaxed).count_ones() as usize;
    assert!(count == scheduler::online().count(), "a CPU is missing");
}

pub fn cross_interrupts() {
    for cpu in scheduler::online().filter(|&cpu| cpu != arch::cpu_id()) {
        let before = scheduler::interrupt_count(cpu);
        scheduler::poke(cpu);
        let deadline = arch::now() + SECOND;
        while scheduler::interrupt_count(cpu) == before {
            assert!(arch::now() < deadline, "CPU {cpu} did not answer");
        }
    }
}

pub fn priorities() {
    static ORDER: Lock<Vec<u8>> = Lock::new(Rank::Object, Vec::new());
    let threads = [5, 20, 10, 30].map(|priority| {
        let options = Options {
            priority,
            ..on(arch::cpu_id())
        };
        thread::spawn_with(options, move || ORDER.lock().push(priority))
    });
    threads.iter().for_each(join);
    assert!(*ORDER.lock() == [30, 20, 10, 5], "wrong priority order");
}

pub fn deadlines() {
    const COUNT: u64 = 60;
    static ENDED: Lock<Vec<(u64, u64)>> = Lock::new(Rank::Object, Vec::new());
    let start = arch::now() + 200 * MILLISECOND;
    let threads: Vec<_> = (0..COUNT)
        .map(|index| {
            // Every deadline is used twice.
            let deadline = start + (index * 7 % (COUNT / 2)) * 2 * MILLISECOND;
            thread::spawn_with(on(arch::cpu_id()), move || {
                scheduler::sleep_until(deadline);
                ENDED.lock().push((deadline, arch::now()));
            })
        })
        .collect();
    threads.iter().for_each(join);
    let ended = core::mem::take(&mut *ENDED.lock());
    assert!(ended.len() as u64 == COUNT);
    assert!(ended.is_sorted_by_key(|end| end.0), "wrong deadline order");
    let mut late: Vec<u64> = ended.iter().map(|end| end.1 - end.0).collect();
    late.sort_unstable();
    let median = late[late.len() / 2] / 1000;
    crate::println!("waits end {median} us after their deadline");
    assert!(median < 5000, "waits end too late");
}

pub fn long_calls_let_others_run() {
    const ROUNDS: usize = 20;
    static STOP: AtomicBool = AtomicBool::new(false);
    static WAKES: AtomicU64 = AtomicU64::new(0);
    let options = Options {
        priority: thread::HIGHEST,
        ..on(arch::cpu_id())
    };
    let sleeper = thread::spawn_with(options, || {
        while !STOP.load(Ordering::Relaxed) {
            scheduler::sleep(MILLISECOND);
            WAKES.fetch_add(1, Ordering::Relaxed);
        }
    });
    let wakes = || WAKES.load(Ordering::Relaxed);
    let account = account();
    let (mut creating, mut freeing) = (0, 0);
    for _ in 0..ROUNDS {
        let start = wakes();
        let memory = MemoryObject::new(&account, 64 << 20).unwrap();
        let created = wakes();
        drop(memory);
        creating += created - start;
        freeing += wakes() - created;
    }
    STOP.store(true, Ordering::Relaxed);
    join(&sleeper);
    crate::println!("{creating} wakes while creating memory, {freeing} while freeing it");
    assert!(creating > 0 && freeing > 0, "a long call blocked the CPU");
}

pub fn sleep_and_wake(pairs: u64) {
    static PING: Event = Event::new();
    static PONG: Event = Event::new();
    let threads = [
        thread::spawn_with(on(0), move || {
            for _ in 0..pairs {
                PING.signal();
                PONG.wait();
            }
        }),
        thread::spawn_with(on(last_cpu()), move || {
            for _ in 0..pairs {
                PING.wait();
                PONG.signal();
            }
        }),
    ];
    threads.iter().for_each(join);
    crate::println!("{pairs} sleep and wake pairs");
}

pub fn wake_latency() {
    const ROUNDS: usize = 101;
    static GO: Event = Event::new();
    static RECEIVED: Event = Event::new();
    static SENT: AtomicU64 = AtomicU64::new(0);
    static DELAYS: Lock<Vec<u64>> = Lock::new(Rank::Object, Vec::new());
    if last_cpu() == 0 {
        return;
    }
    let thread = thread::spawn_with(on(last_cpu()), || {
        for _ in 0..ROUNDS {
            GO.wait();
            let delay = arch::now() - SENT.load(Ordering::Acquire);
            DELAYS.lock().push(delay);
            RECEIVED.signal();
        }
    });
    for _ in 0..ROUNDS {
        scheduler::sleep(2 * MILLISECOND);
        SENT.store(arch::now(), Ordering::Release);
        GO.signal();
        RECEIVED.wait();
    }
    join(&thread);
    let mut delays = core::mem::take(&mut *DELAYS.lock());
    delays.sort_unstable();
    let median = delays[ROUNDS / 2] / 1000;
    crate::println!("a thread on another CPU starts after {median} us");
    assert!(median < 300, "waking waits for the tick");
}

const SHARED: u64 = 0x5000_0000;

struct Stress {
    space: Arc<AddressSpace>,
    round: AtomicU64,
    readers: AtomicU64,
    stop: AtomicBool,
    maps: AtomicU64,
}

fn read_user(address: u64) -> u64 {
    let mut bytes = [0; 8];
    arch::copy_from_user(&mut bytes, address).unwrap();
    u64::from_le_bytes(bytes)
}

fn stress_private(stress: &Stress, cpu: u64) {
    let base = 0x1_0000_0000 * (cpu + 1);
    let mut round = 0;
    while !stress.stop.load(Ordering::Relaxed) {
        round += 1;
        let pages = 1 + round % 40;
        let size = pages * PAGE_SIZE;
        let address = base + 0x20_0000 - (round % 7) * PAGE_SIZE;
        let memory = MemoryObject::new(&account(), size).unwrap();
        let access = rights::READ | rights::WRITE;
        stress.space.map(&memory, 0, address, size, access).unwrap();
        for page in 0..pages {
            let word = address + page * PAGE_SIZE;
            assert!(read_user(word) == 0, "a new page is not zero");
            arch::copy_to_user(word, &round.to_le_bytes()).unwrap();
            let frame = memory.frame(page * PAGE_SIZE);
            let seen = unsafe { crate::memory::direct::<u64>(frame).read_volatile() };
            assert!(seen == round, "a write went to an old frame");
        }
        stress.space.unmap(address, size).unwrap();
        stress.maps.fetch_add(1, Ordering::Relaxed);
        scheduler::yield_now();
    }
}

fn stress_reader(stress: &Stress) {
    let mut seen = 0;
    loop {
        let round = stress.round.load(Ordering::Acquire);
        if round == u64::MAX {
            return;
        }
        if round != seen {
            let value = read_user(SHARED);
            assert!(value == round, "an old mapping was used");
            seen = round;
            stress.readers.fetch_add(1, Ordering::Release);
        }
        scheduler::yield_now();
    }
}

fn stress_writer(stress: &Stress, readers: u64, end: u64) {
    let mut round = 0;
    while arch::now() < end {
        round += 1;
        let memory = MemoryObject::new(&account(), PAGE_SIZE).unwrap();
        unsafe { *crate::memory::direct::<u64>(memory.frame(0)) = round };
        let space = &stress.space;
        space
            .map(&memory, 0, SHARED, PAGE_SIZE, rights::READ)
            .unwrap();
        stress.readers.store(0, Ordering::Relaxed);
        stress.round.store(round, Ordering::Release);
        while stress.readers.load(Ordering::Acquire) < readers {
            scheduler::yield_now();
        }
        space.unmap(SHARED, PAGE_SIZE).unwrap();
        stress.maps.fetch_add(1, Ordering::Relaxed);
    }
    stress.round.store(u64::MAX, Ordering::Release);
    stress.stop.store(true, Ordering::Relaxed);
}

pub fn map_stress(seconds: u64) {
    let before = frames::free_count();
    let stress = Arc::new(Stress {
        space: AddressSpace::new(&account()).unwrap(),
        round: AtomicU64::new(0),
        readers: AtomicU64::new(0),
        stop: AtomicBool::new(false),
        maps: AtomicU64::new(0),
    });
    let options = |cpu| Options {
        space: Some(stress.space.clone()),
        ..on(cpu)
    };
    let mut threads = Vec::new();
    for cpu in scheduler::online() {
        let shared = stress.clone();
        threads.push(thread::spawn_with(options(cpu), move || {
            stress_private(&shared, cpu as u64);
        }));
        let shared = stress.clone();
        threads.push(thread::spawn_with(options(cpu), move || {
            stress_reader(&shared);
        }));
    }
    let shared = stress.clone();
    let readers = scheduler::online().count() as u64;
    let end = arch::now() + seconds * SECOND;
    threads.push(thread::spawn_with(options(0), move || {
        stress_writer(&shared, readers, end);
    }));
    threads.iter().for_each(join);
    drop(threads);
    let maps = stress.maps.load(Ordering::Relaxed);
    crate::println!("{maps} map and unmap rounds in {seconds} s");
    drop(stress);
    scheduler::sleep(10 * MILLISECOND);
    let after = frames::free_count();
    assert!(
        after + 100 >= before,
        "mapping leaks memory: {before} {after}"
    );
}

pub fn wrong_lock_order() -> ! {
    static FIRST: Lock<()> = Lock::new(Rank::Space, ());
    static SECOND: Lock<()> = Lock::new(Rank::Object, ());
    let _second = SECOND.lock();
    let _first = FIRST.lock();
    panic!("the wrong order was accepted")
}
