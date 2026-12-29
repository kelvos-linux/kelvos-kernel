use alloc::{sync::Arc, vec::Vec};

use kelvos_abi::{Error, PAGE_SIZE, ProcessStatus, rights, state};

use crate::{
    arch, boot,
    handles::{Entry, Object},
    ipc::Endpoint,
    memory::{
        account::{Account, SpawnPermit},
        direct, frames,
        object::MemoryObject,
        space::AddressSpace,
        stacks,
    },
    notification::Notification,
    process::{self, Process},
    scheduler,
    thread::{self, Options},
};

const EXITED: ProcessStatus = ProcessStatus {
    state: state::EXITED,
    code: 0,
};
const ADDRESS: u64 = 0x1000_0000;

fn checks() -> &'static [u8] {
    let find = |(name, file)| (name == "checks").then_some(file);
    boot::modules().find_map(find).expect("no checks module")
}

fn run_checks(arguments: &[u64]) -> ProcessStatus {
    process::wait(&process::start(checks(), arguments).unwrap())
}

fn account() -> Arc<Account> {
    Account::new(1 << 40).unwrap()
}

pub fn run() {
    let good = EXITED;
    let faulted = |code| ProcessStatus {
        state: state::FAULTED,
        code,
    };
    assert!(run_checks(&[0]) == good, "a system call check failed");
    for (case, vector) in [
        (1, 14),
        (2, 13),
        (3, 6),
        (4, 14),
        (8, 14),
        (9, 14),
        (10, 17),
        (11, 13),
        (12, 13),
    ] {
        let status = run_checks(&[case]);
        assert!(
            status == faulted(vector) || (case == 10 && status == good),
            "case {case} ended with {status:?}"
        );
    }

    let two = [5 | 111 << 8, 5 | 222 << 8].map(|a| process::start(checks(), &[a]).unwrap());
    assert!(two.iter().all(|p| process::wait(p) == good), "shared data");
    let seeds: Vec<u64> = (1..=3).map(|seed| 6 | (seed * 1000) << 8).collect();
    assert!(run_checks(&seeds) == good, "a thread lost its float state");

    let busy = process::start(checks(), &[7]).unwrap();
    scheduler::sleep(20_000_000);
    busy.end(state::KILLED, 0);
    assert!(process::wait(&busy).state == state::KILLED);

    let file = checks();
    assert!(process::start(&file[..file.len() / 2], &[0]).is_err());
    assert!(process::start(b"not a program", &[0]).is_err());

    protections();
    nothing_is_lost();
    limits_are_honest();
    crate::handles::tests::table();
    objects("objects");
    objects("ipc");
    objects("revoke");
    objects("random");
}

pub fn objects(name: &str) {
    process::wait(&process::start_first("init").unwrap());
    scheduler::sleep(20_000_000);
    let before = frames::free_count() + stacks::unused_frames();
    let first = process::start_first(name).unwrap();
    let status = process::wait(&first);
    drop(first);
    assert!(status == EXITED, "{name} ended with {status:?}");
    process::wait_for_all();
    let end = crate::arch::now() + 5_000_000_000;
    let mut after = 0;
    while after < before && crate::arch::now() < end {
        scheduler::sleep(20_000_000);
        after = frames::free_count() + stacks::unused_frames();
    }
    crate::println!("{name}: {before} free frames before, {after} after");
    assert!(after + 8 >= before, "{name} leaks memory");
}

fn protections() {
    let space = AddressSpace::new(&account()).unwrap();
    let memory = MemoryObject::new(&account(), 4 * PAGE_SIZE).unwrap();
    let all = rights::READ | rights::WRITE | rights::EXECUTE;
    let map = |address, size, access| space.map(&memory, 0, address, size, access);
    assert!(map(ADDRESS, PAGE_SIZE, all) == Err(Error::InvalidArgument));
    assert!(map(ADDRESS, PAGE_SIZE, rights::WRITE) == Err(Error::InvalidArgument));
    assert!(map(0, PAGE_SIZE, rights::READ) == Err(Error::InvalidArgument));
    assert!(map(ADDRESS + 1, PAGE_SIZE, rights::READ) == Err(Error::InvalidArgument));
    assert!(map(ADDRESS, 5 * PAGE_SIZE, rights::READ) == Err(Error::InvalidArgument));
    assert!(map(u64::MAX - 4095, PAGE_SIZE, rights::READ) == Err(Error::InvalidArgument));
    map(ADDRESS, 4 * PAGE_SIZE, rights::READ).unwrap();
    assert!(map(ADDRESS + PAGE_SIZE, PAGE_SIZE, rights::READ) == Err(Error::AlreadyMapped));
    space.unmap(ADDRESS + PAGE_SIZE, PAGE_SIZE).unwrap();
    assert!(space.unmap(ADDRESS, 4 * PAGE_SIZE) == Err(Error::InvalidArgument));
    map(ADDRESS + PAGE_SIZE, PAGE_SIZE, rights::READ).unwrap();
    space.unmap(ADDRESS, 4 * PAGE_SIZE).unwrap();
}

fn nothing_is_lost() {
    run_checks(&[1]);
    scheduler::sleep(10_000_000);
    let before = frames::free_count();
    for _ in 0..50 {
        run_checks(&[1]);
    }
    scheduler::sleep(10_000_000);
    let after = frames::free_count();
    assert!(after + 8 >= before, "processes leak: {before} {after}");
}

// Other CPUs may still be freeing memory.
fn settled_free_frames() -> u64 {
    let free = || frames::free_count() + stacks::unused_frames();
    let mut last = free();
    loop {
        scheduler::sleep(20_000_000);
        let now = free();
        if now == last {
            return now;
        }
        last = now;
    }
}

fn limits_are_honest() {
    fn check<T>(name: &str, count: usize, make: impl Fn(&Arc<Account>) -> T) {
        let account = account();
        let mut held = Vec::with_capacity(count);
        let before = settled_free_frames();
        held.extend((0..count).map(|_| make(&account)));
        let really = (before - settled_free_frames()) * PAGE_SIZE;
        let charged = account.used();
        crate::println!("{count} x {name}: {charged} bytes charged, {really} used");
        // Shared pages may be partly empty.
        assert!(
            really <= charged + 8 * PAGE_SIZE,
            "{name} uses more than it pays for"
        );
    }
    check("endpoint", 1000, |a| Endpoint::new(a).unwrap());
    check("notification", 1000, |a| Notification::new(a).unwrap());
    let permit = SpawnPermit::new(0).unwrap();
    check("handle", 1000, |a| {
        Entry::new(a, Object::SpawnPermit(permit.clone()), 0).unwrap()
    });
    check("small memory", 500, |a| {
        MemoryObject::new(a, PAGE_SIZE).unwrap()
    });
    check("memory with a long list", 50, |a| {
        MemoryObject::new(a, 129 * PAGE_SIZE).unwrap()
    });
    check("process", 200, |a| Process::new(a.clone(), 0).unwrap());
    check("process with handles", 20, |a| {
        let process = Process::new(a.clone(), 0).unwrap();
        for _ in 0..600 {
            let notification = Notification::new(a).unwrap();
            process
                .insert(Object::Notification(notification), 0)
                .unwrap();
        }
        process
    });
    check("process with regions", 20, |a| {
        let process = Process::new(a.clone(), 0).unwrap();
        let memory = MemoryObject::new(a, PAGE_SIZE).unwrap();
        for page in 0..300 {
            let address = ADDRESS + 2 * page * PAGE_SIZE;
            let space = &process.space;
            space
                .map(&memory, 0, address, PAGE_SIZE, rights::READ)
                .unwrap();
        }
        process
    });
    check("process with ended threads", 10, |a| {
        let process = Process::new(a.clone(), 0).unwrap();
        for _ in 0..200 {
            process.create_thread(ADDRESS, ADDRESS, 0, 0).unwrap();
        }
        process
    });
    check("process with threads", 10, |a| {
        let process = Process::new(a.clone(), 0).unwrap();
        let new = || process.create_thread(ADDRESS, ADDRESS, 0, 0).unwrap();
        let threads: Vec<_> = (0..100).map(|_| new()).collect();
        (process, threads)
    });
}

fn with_user_page(entry: fn(u64)) -> ! {
    let space = AddressSpace::new(&account()).unwrap();
    let memory = MemoryObject::new(&account(), PAGE_SIZE).unwrap();
    unsafe { *direct::<u8>(memory.frame(0)) = 0xc3 };
    let access = rights::READ | rights::EXECUTE;
    space.map(&memory, 0, ADDRESS, PAGE_SIZE, access).unwrap();
    let options = Options {
        space: Some(space),
        ..Options::default()
    };
    thread::spawn_with(options, move || entry(ADDRESS));
    scheduler::sleep(1_000_000_000);
    panic!("the access did not fault")
}

pub fn read_user_memory() -> ! {
    with_user_page(|address| {
        let mut byte = [0];
        arch::copy_from_user(&mut byte, address).unwrap();
        unsafe { (address as *const u8).read_volatile() };
    })
}

pub fn run_user_memory() -> ! {
    with_user_page(|address| {
        let code: extern "C" fn() = unsafe { core::mem::transmute(address) };
        code();
    })
}
