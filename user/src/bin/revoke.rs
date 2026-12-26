#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use kelvos_sdk::{
    abi::{Error, Handle, Message, PAGE_SIZE, rights},
    calls, entry, println, program,
};
use kelvos_user::{
    Partners, find_budget, join, partner, small_process, start_thread, whole_budget_is_back,
};

entry!(main);

const FOREVER: u64 = u64::MAX;
const COPY: u64 = rights::DUPLICATE | rights::TRANSFER | rights::SIGNAL;

fn main(argument: u64) -> u32 {
    let info = program::boot_info(argument);
    let budget = find_budget(info);
    let file = program::map_module(program::module(info, "partner").unwrap()).unwrap();
    let partners = Partners { info, file };
    only_copies_are_removed();
    wrong_types();
    deepest_copy();
    objects_are_freed();
    slots_are_reused();
    in_a_message();
    last_receiver();
    other_processes(&partners);
    let process = small_process(info);
    calls::handle_install(process, info.spawn_permit, rights::CREATE).unwrap();
    calls::handle_revoke(info.spawn_permit).unwrap();
    calls::handle_close(process).unwrap();
    busy_copies();
    whole_budget_is_back(info, budget);
    println!("revoke works");
    0
}

fn copy(handle: Handle) -> Handle {
    calls::handle_duplicate(handle, COPY, 0).unwrap()
}

fn is_open(handle: Handle) -> bool {
    match calls::notification_signal(handle, 1) {
        Ok(()) => true,
        Err(Error::BadHandle) => false,
        other => panic!("{other:?}"),
    }
}

fn only_copies_are_removed() {
    let top = calls::notification_create().unwrap();
    let a = copy(top);
    let b = copy(top);
    let a1 = copy(a);
    let a2 = copy(a1);
    calls::handle_revoke(a).unwrap();
    assert_eq!([top, a, b].map(is_open), [true; 3]);
    assert_eq!([a1, a2].map(is_open), [false; 2]);
    assert_eq!(calls::handle_duplicate(a1, COPY, 0), Err(Error::BadHandle));
    assert_eq!(calls::handle_revoke(a1), Err(Error::BadHandle));
    for closed in [a1, a1, a2] {
        assert_eq!(calls::handle_close(closed), Err(Error::BadHandle));
    }

    // Closing a handle keeps its copies in the tree.
    let a3 = copy(a);
    calls::handle_close(a).unwrap();
    assert!(is_open(a3));
    calls::handle_revoke(b).unwrap();
    assert!(is_open(a3));
    calls::handle_revoke(top).unwrap();
    assert_eq!([top, a3, b].map(is_open), [true, false, false]);
    calls::handle_revoke(top).unwrap();
    let again = copy(top);
    assert!(is_open(again));
    calls::handle_close(again).unwrap();
    calls::handle_close(top).unwrap();
}

fn wrong_types() {
    let memory = calls::memory_create(PAGE_SIZE).unwrap();
    assert_eq!(calls::handle_revoke(memory), Err(Error::WrongType));
    calls::handle_close(memory).unwrap();
    assert_eq!(calls::handle_revoke(memory), Err(Error::BadHandle));
    let own = calls::handle_revoke(Handle::SELF_PROCESS);
    assert_eq!(own, Err(Error::BadHandle));
}

fn deepest_copy() {
    let top = calls::notification_create().unwrap();
    let mut last = top;
    for _ in 1..16 {
        last = copy(last);
    }
    assert_eq!(calls::handle_duplicate(last, COPY, 0), Err(Error::Limit));
    calls::handle_revoke(top).unwrap();
    assert!(is_open(top) && !is_open(last));
    calls::handle_close(top).unwrap();
}

fn objects_are_freed() {
    // A revoked copy of the last RECEIVE handle must not keep the endpoint open.
    let endpoint = calls::endpoint_create().unwrap();
    let access = rights::DUPLICATE | rights::SEND;
    let sender = calls::handle_duplicate(endpoint, access, 0).unwrap();
    let sender_copy = calls::handle_duplicate(sender, rights::SEND, 9).unwrap();
    calls::handle_revoke(sender).unwrap();
    let mut message = Message::EMPTY;
    let gone = calls::ipc_call(sender_copy, &mut message, FOREVER);
    assert_eq!(gone, Err(Error::BadHandle));
    calls::handle_close(endpoint).unwrap();
    let closed = calls::ipc_call(sender, &mut message, FOREVER);
    assert_eq!(closed, Err(Error::PeerClosed));
    calls::handle_close(sender).unwrap();
}

fn slots_are_reused() {
    let top = calls::notification_create().unwrap();
    for _ in 0..3 {
        let mut count = 0;
        while calls::handle_duplicate(top, rights::SIGNAL, 0).is_ok() {
            count += 1;
        }
        assert!(count > 4000, "only {count} copies");
        calls::handle_revoke(top).unwrap();
    }
    calls::handle_close(top).unwrap();
}

static ENDPOINT: AtomicU64 = AtomicU64::new(0);
static SENT: AtomicU64 = AtomicU64::new(0);

extern "C" fn send(expected: u64) -> ! {
    let mut message = Message::EMPTY;
    message.handles[0] = Handle(SENT.load(Ordering::Relaxed));
    let endpoint = Handle(ENDPOINT.load(Ordering::Relaxed));
    let status = match calls::ipc_call(endpoint, &mut message, FOREVER) {
        Ok(()) => 0,
        Err(error) => error as i64 as u64,
    };
    assert_eq!(status, expected);
    calls::thread_exit()
}

fn sleep(milliseconds: u64) {
    let nothing = calls::notification_create().unwrap();
    let end = calls::clock_now() + milliseconds * 1_000_000;
    let _ = calls::notification_wait(nothing, 1, end);
    calls::handle_close(nothing).unwrap();
}

fn in_a_message() {
    let endpoint = calls::endpoint_create().unwrap();
    let top = calls::notification_create().unwrap();
    ENDPOINT.store(endpoint.0, Ordering::Relaxed);

    // Before the message is received.
    SENT.store(copy(top).0, Ordering::Relaxed);
    let thread = start_thread(0, send, 0, 16);
    sleep(50);
    calls::handle_revoke(top).unwrap();
    let message = calls::ipc_receive(endpoint, FOREVER).unwrap();
    assert!(!is_open(message.handles[0]));
    calls::ipc_reply(message.reply, &Message::EMPTY).unwrap();
    join(thread);

    // After it: a sent handle keeps its place in the tree.
    SENT.store(copy(top).0, Ordering::Relaxed);
    let thread = start_thread(0, send, 0, 16);
    let message = calls::ipc_receive(endpoint, FOREVER).unwrap();
    let got = message.handles[0];
    let below = copy(got);
    assert!(is_open(got) && is_open(below));
    calls::handle_revoke(top).unwrap();
    assert!(!is_open(got) && !is_open(below));
    calls::ipc_reply(message.reply, &Message::EMPTY).unwrap();
    join(thread);
    calls::handle_close(top).unwrap();
    calls::handle_close(endpoint).unwrap();
}

fn last_receiver() {
    let first = calls::endpoint_create().unwrap();
    let access = rights::DUPLICATE | rights::SEND;
    let top = calls::handle_duplicate(first, access | rights::RECEIVE, 0).unwrap();
    let receiver = calls::handle_duplicate(top, rights::RECEIVE, 0).unwrap();
    let sender = calls::handle_duplicate(first, rights::SEND, 0).unwrap();
    calls::handle_close(top).unwrap();
    calls::handle_revoke(first).unwrap();
    assert_eq!(
        calls::ipc_receive(receiver, 0).err(),
        Some(Error::BadHandle)
    );
    assert_eq!(calls::handle_close(sender), Err(Error::BadHandle));
    calls::handle_close(first).unwrap();
}

fn other_processes(partners: &Partners) {
    let top = calls::notification_create().unwrap();
    let bad_handle = -(Error::BadHandle as i64) as u32;
    for round in 0..20 {
        let users = [0; 3].map(|_| partners.start(partner::USE_HANDLE, top, rights::SIGNAL));
        calls::notification_wait(top, 1, FOREVER).unwrap();
        if round % 2 == 0 {
            sleep(1);
        }
        calls::handle_revoke(top).unwrap();
        for user in users {
            assert_eq!(program::wait(user).unwrap().code, bad_handle);
            calls::handle_close(user).unwrap();
        }
    }
    calls::handle_close(top).unwrap();
}

static TOP: AtomicU64 = AtomicU64::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static MADE: AtomicU64 = AtomicU64::new(0);

extern "C" fn keep_copying(_: u64) -> ! {
    let top = Handle(TOP.load(Ordering::Relaxed));
    let mut last = top;
    while !STOP.load(Ordering::Relaxed) {
        match calls::handle_duplicate(last, COPY, 0) {
            Ok(new) => {
                MADE.fetch_add(1, Ordering::Relaxed);
                let old = core::mem::replace(&mut last, new);
                if new.0 & 1 == 0 && old != top {
                    let _ = calls::handle_close(old);
                }
            }
            Err(Error::BadHandle | Error::Limit) => {
                if last != top {
                    let _ = calls::handle_revoke(last);
                }
                last = top;
            }
            Err(Error::BadState) => {}
            Err(error) => panic!("{error:?}"),
        }
    }
    calls::thread_exit()
}

// Other CPUs keep making copies while everything below is revoked.
fn busy_copies() {
    let top = calls::notification_create().unwrap();
    TOP.store(top.0, Ordering::Relaxed);
    let threads = [0, 1, 2].map(|slot| start_thread(slot, keep_copying, 0, 16));
    let mut slowest = 0;
    let mut rounds = 0;
    let end = calls::clock_now() + 1_000_000_000;
    while calls::clock_now() < end {
        let start = calls::clock_now();
        calls::handle_revoke(top).unwrap();
        slowest = slowest.max(calls::clock_now() - start);
        rounds += 1;
    }
    STOP.store(true, Ordering::Relaxed);
    // The copies may have filled the handle table.
    calls::handle_revoke(top).unwrap();
    threads.into_iter().for_each(join);
    let made = MADE.load(Ordering::Relaxed);
    println!(
        "{rounds} revokes and {made} copies, slowest revoke {} us",
        slowest / 1000
    );
    assert!(made > 100);
    calls::handle_revoke(top).unwrap();
    calls::handle_close(top).unwrap();
}
