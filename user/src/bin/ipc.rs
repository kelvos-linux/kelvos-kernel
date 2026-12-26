#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use kelvos_sdk::{
    abi::{Error, Handle, Message, PAGE_SIZE, call, rights, state},
    calls, entry, println, program,
};
use kelvos_user::{
    Partners, exchange, exchange_signals, find_budget, join, partner, start_thread,
    whole_budget_is_back,
};

entry!(main);

const FOREVER: u64 = u64::MAX;
const MILLISECOND: u64 = 1_000_000;
const SEND: u64 = rights::SEND;
const RECEIVE: u64 = rights::RECEIVE;

fn main(argument: u64) -> u32 {
    let info = program::boot_info(argument);
    let budget = find_budget(info);
    let file = program::map_module(program::module(info, "partner").unwrap()).unwrap();
    let partners = Partners { info, file };
    arguments();
    notifications();
    watching(&partners);
    badges_and_handles();
    failed_transfers();
    full_table();
    priority_order();
    not_received_in_time();
    answered_too_late();
    reply_closed();
    last_receiver_closed();
    server_dies(&partners);
    client_killed(&partners);
    bad_buffers();
    many_receivers();
    exchange(&partners, 20_000);
    exchange_signals(10_000);
    kills(&partners);
    whole_budget_is_back(info, budget);
    println!("messages and notifications work");
    0
}

fn text(byte: u8) -> Message {
    let mut message = Message::EMPTY;
    message.data = [byte; 64];
    message
}

fn soon(milliseconds: u64) -> u64 {
    calls::clock_now() + milliseconds * MILLISECOND
}

fn sleep(milliseconds: u64) {
    let nothing = calls::notification_create().unwrap();
    let ended = calls::notification_wait(nothing, 1, soon(milliseconds));
    assert_eq!(ended, Err(Error::TimedOut));
    calls::handle_close(nothing).unwrap();
}

fn close(handles: &[Handle]) {
    handles
        .iter()
        .for_each(|&h| calls::handle_close(h).unwrap());
}

fn is_open(handle: Handle) -> bool {
    match calls::notification_signal(handle, 1 << 63) {
        Ok(()) => true,
        Err(Error::BadHandle) => false,
        other => panic!("{other:?}"),
    }
}

// One helper thread makes a call, and its result is kept here.
static ENDPOINT: AtomicU64 = AtomicU64::new(0);
static DEADLINE: AtomicU64 = AtomicU64::new(0);
static SENT: AtomicU64 = AtomicU64::new(0);
static RESULT: AtomicU64 = AtomicU64::new(0);

extern "C" fn call_once(byte: u64) -> ! {
    let mut message = text(byte as u8);
    message.handles[1] = Handle(SENT.load(Ordering::Relaxed));
    let endpoint = Handle(ENDPOINT.load(Ordering::Relaxed));
    let deadline = DEADLINE.load(Ordering::Relaxed);
    let result = match calls::ipc_call(endpoint, &mut message, deadline) {
        Ok(()) => u64::from(message.data[0]),
        Err(error) => error as i64 as u64,
    };
    RESULT.store(result, Ordering::Release);
    calls::thread_exit()
}

fn start_call(endpoint: Handle, sent: Handle, deadline: u64) -> Handle {
    ENDPOINT.store(endpoint.0, Ordering::Relaxed);
    DEADLINE.store(deadline, Ordering::Relaxed);
    SENT.store(sent.0, Ordering::Relaxed);
    start_thread(1, call_once, 7, 16)
}

fn end_call(thread: Handle, expected: Result<u8, Error>) {
    join(thread);
    let expected = match expected {
        Ok(byte) => u64::from(byte),
        Err(error) => error as i64 as u64,
    };
    assert_eq!(RESULT.load(Ordering::Acquire), expected);
}

fn arguments() {
    let endpoint = calls::endpoint_create().unwrap();
    let other = calls::notification_create().unwrap();
    let sender = calls::handle_duplicate(endpoint, SEND, 0).unwrap();
    let receiver = calls::handle_duplicate(endpoint, RECEIVE, 0).unwrap();
    let mut message = text(1);
    let denied = Err(Error::AccessDenied);
    assert_eq!(calls::ipc_call(receiver, &mut message, FOREVER), denied);
    assert_eq!(
        calls::ipc_receive(sender, FOREVER).err(),
        Some(Error::AccessDenied)
    );
    let wrong = Err(Error::WrongType);
    assert_eq!(calls::ipc_call(other, &mut message, FOREVER), wrong);
    assert_eq!(calls::ipc_reply(other, &message), wrong);
    assert_eq!(calls::notification_signal(endpoint, 1), wrong);
    let invalid = Err(Error::InvalidArgument);
    message.badge = 1;
    assert_eq!(calls::ipc_call(sender, &mut message, FOREVER), invalid);
    message = text(1);
    message.reply = other;
    assert_eq!(calls::ipc_call(sender, &mut message, FOREVER), invalid);
    message = text(1);
    assert_eq!(
        calls::ipc_call(sender, &mut message, 0),
        Err(Error::WouldBlock)
    );
    assert_eq!(
        calls::ipc_call(sender, &mut message, 1),
        Err(Error::TimedOut)
    );
    assert_eq!(
        calls::ipc_receive(receiver, 0).err(),
        Some(Error::WouldBlock)
    );
    assert_eq!(calls::ipc_receive(receiver, 1).err(), Some(Error::TimedOut));
    for number in [call::ENDPOINT_CREATE, call::NOTIFICATION_CREATE] {
        assert_eq!(
            calls::raw(number, [1, 0, 0, 0, 0, 0]),
            Err(Error::InvalidArgument)
        );
    }
    let kernel = 0xffff_8000_0000_0000;
    let bad = calls::raw(call::IPC_CALL, [sender.0, kernel, FOREVER, 0, 0, 0]);
    assert_eq!(bad, Err(Error::BadAddress));
    close(&[endpoint, other, sender, receiver]);
}

static SHARED: AtomicU64 = AtomicU64::new(0);

extern "C" fn signal_later(bits: u64) -> ! {
    sleep(5);
    calls::notification_signal(Handle(SHARED.load(Ordering::Relaxed)), bits).unwrap();
    calls::thread_exit()
}

fn notifications() {
    let n = calls::notification_create().unwrap();
    assert_eq!(calls::notification_wait(n, 1, 0), Err(Error::WouldBlock));
    assert_eq!(
        calls::notification_wait(n, 0, 0),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        calls::notification_signal(n, 0),
        Err(Error::InvalidArgument)
    );
    calls::notification_signal(n, 0b0110).unwrap();
    calls::notification_signal(n, 0b1010).unwrap();
    assert_eq!(calls::notification_wait(n, 0b0011, 0), Ok(0b0010));
    assert_eq!(
        calls::notification_wait(n, 0b0011, 0),
        Err(Error::WouldBlock)
    );
    assert_eq!(calls::notification_wait(n, u64::MAX, 0), Ok(0b1100));

    let end = soon(20);
    assert_eq!(calls::notification_wait(n, 1, end), Err(Error::TimedOut));
    assert!(calls::clock_now() >= end, "the wait ended too early");

    SHARED.store(n.0, Ordering::Relaxed);
    let thread = start_thread(0, signal_later, 0b11, 16);
    assert_eq!(calls::notification_wait(n, 0b10, soon(5000)), Ok(0b10));
    assert_eq!(calls::notification_wait(n, 0b01, 0), Ok(0b01));
    join(thread);

    let signal = calls::handle_duplicate(n, rights::SIGNAL, 0).unwrap();
    assert_eq!(
        calls::notification_wait(signal, 1, 0),
        Err(Error::AccessDenied)
    );
    let wait = calls::handle_duplicate(n, rights::WAIT, 0).unwrap();
    assert_eq!(
        calls::notification_signal(wait, 1),
        Err(Error::AccessDenied)
    );
    close(&[n, signal, wait]);
}

fn watching(partners: &Partners) {
    let n = calls::notification_create().unwrap();
    let endpoint = calls::endpoint_create().unwrap();
    let process = partners.start(partner::ECHO, endpoint, RECEIVE);
    calls::object_watch(process, n, 0b01).unwrap();
    calls::object_watch(process, n, 0b10).unwrap();
    assert_eq!(
        calls::notification_wait(n, u64::MAX, soon(20)),
        Err(Error::TimedOut)
    );
    assert_eq!(
        calls::object_watch(process, n, 0),
        Err(Error::InvalidArgument)
    );
    assert_eq!(calls::object_watch(n, n, 1), Err(Error::WrongType));
    let blind = calls::handle_duplicate(process, rights::TERMINATE, 0).unwrap();
    assert_eq!(calls::object_watch(blind, n, 1), Err(Error::AccessDenied));

    calls::process_kill(process).unwrap();
    assert_eq!(calls::notification_wait(n, u64::MAX, soon(5000)), Ok(0b11));
    assert_eq!(calls::process_status(process).unwrap().state, state::KILLED);
    calls::object_watch(process, n, 0b100).unwrap();
    assert_eq!(calls::notification_wait(n, u64::MAX, 0), Ok(0b100));
    close(&[n, endpoint, process, blind]);
}

fn badges_and_handles() {
    let endpoint = calls::endpoint_create().unwrap();
    let copy = rights::DUPLICATE | SEND;
    let badged = calls::handle_duplicate(endpoint, copy, 55).unwrap();
    let again = calls::handle_duplicate(badged, SEND, 0).unwrap();
    let changed = calls::handle_duplicate(badged, SEND, 56);
    assert_eq!(changed, Err(Error::InvalidArgument));

    let sent = calls::notification_create().unwrap();
    let thread = start_call(again, sent, FOREVER);
    let message = calls::ipc_receive(endpoint, FOREVER).unwrap();
    assert_eq!((message.badge, message.data[63]), (55, 7));
    assert!(!is_open(sent), "the client kept a handle it sent");
    let got = message.handles[1];
    assert!(is_open(got));
    assert_eq!(message.handles[0], Handle::INVALID);
    let copy = calls::handle_duplicate(message.reply, 0, 0);
    assert_eq!(copy, Err(Error::AccessDenied));

    let mut answer = text(8);
    answer.handles = [got, message.reply, Handle::INVALID, Handle::INVALID];
    let own = calls::ipc_reply(message.reply, &answer);
    assert_eq!(own, Err(Error::BadHandle));
    assert!(is_open(got), "a failed reply lost a handle");
    answer.handles = [Handle::INVALID, Handle::INVALID, Handle::INVALID, got];
    calls::ipc_reply(message.reply, &answer).unwrap();
    assert!(!is_open(got));
    assert_eq!(
        calls::ipc_reply(message.reply, &text(8)),
        Err(Error::BadHandle)
    );
    end_call(thread, Ok(8));
    close(&[endpoint, badged, again]);
}

fn failed_transfers() {
    let endpoint = calls::endpoint_create().unwrap();
    let good = calls::notification_create().unwrap();
    let memory = calls::memory_create(PAGE_SIZE).unwrap();
    let fixed = calls::handle_duplicate(good, rights::SIGNAL, 0).unwrap();
    let none = Handle::INVALID;
    for (bad, error) in [
        (memory, Error::AccessDenied),
        (fixed, Error::AccessDenied),
        (Handle(77 << 32), Error::BadHandle),
        (good, Error::BadHandle),
    ] {
        let mut message = text(1);
        message.handles = [good, none, bad, none];
        assert_eq!(
            calls::ipc_call(endpoint, &mut message, soon(1000)),
            Err(error)
        );
        assert!(is_open(good), "part of a message was sent");
    }
    assert_eq!(
        calls::ipc_receive(endpoint, 0).err(),
        Some(Error::WouldBlock)
    );
    close(&[endpoint, good, memory, fixed]);
}

fn full_table() {
    let endpoint = calls::endpoint_create().unwrap();
    let sent = calls::notification_create().unwrap();
    let mut copies = [Handle::INVALID; 4096];
    let mut count = 0;
    while let Ok(copy) = calls::handle_duplicate(sent, rights::SIGNAL, 0) {
        copies[count] = copy;
        count += 1;
    }
    assert_eq!(calls::ipc_receive(endpoint, 0).err(), Some(Error::Limit));
    let mut message = text(1);
    assert_eq!(
        calls::ipc_call(endpoint, &mut message, FOREVER),
        Err(Error::Limit)
    );
    for _ in 0..5 {
        count -= 1;
        calls::handle_close(copies[count]).unwrap();
    }
    assert_eq!(
        calls::ipc_receive(endpoint, 0).err(),
        Some(Error::WouldBlock)
    );
    close(&copies[..count]);
    close(&[endpoint, sent]);
}

static ORDER_ENDPOINT: AtomicU64 = AtomicU64::new(0);

extern "C" fn call_in_order(number: u64) -> ! {
    let endpoint = Handle(ORDER_ENDPOINT.load(Ordering::Relaxed));
    let mut message = text(number as u8);
    calls::ipc_call(endpoint, &mut message, FOREVER).unwrap();
    assert_eq!(u64::from(message.data[0]), number + 100);
    calls::thread_exit()
}

fn priority_order() {
    let endpoint = calls::endpoint_create().unwrap();
    ORDER_ENDPOINT.store(endpoint.0, Ordering::Relaxed);
    let threads = [5, 9, 5, 20, 9].map(|level| {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let thread = start_thread(number, call_in_order, number, level);
        // Long enough to be waiting before the next one starts.
        sleep(50);
        thread
    });
    for expected in [3, 1, 4, 0, 2] {
        let message = calls::ipc_receive(endpoint, soon(5000)).unwrap();
        assert_eq!(message.data[0], expected, "wrong order");
        calls::ipc_reply(message.reply, &text(expected + 100)).unwrap();
    }
    threads.into_iter().for_each(join);
    calls::handle_close(endpoint).unwrap();
}

fn not_received_in_time() {
    let endpoint = calls::endpoint_create().unwrap();
    let sent = calls::notification_create().unwrap();
    let mut message = text(1);
    message.handles[2] = sent;
    let end = soon(10);
    let late = calls::ipc_call(endpoint, &mut message, end);
    assert_eq!(late, Err(Error::TimedOut));
    assert!(calls::clock_now() >= end);
    assert!(is_open(sent), "the client lost its handle");
    assert_eq!(
        calls::ipc_receive(endpoint, 0).err(),
        Some(Error::WouldBlock)
    );
    close(&[endpoint, sent]);
}

fn answered_too_late() {
    let endpoint = calls::endpoint_create().unwrap();
    let sent = calls::notification_create().unwrap();
    let thread = start_call(endpoint, sent, soon(300));
    let message = calls::ipc_receive(endpoint, soon(290)).unwrap();
    end_call(thread, Err(Error::TimedOut));
    assert!(!is_open(sent));
    let got = message.handles[1];
    assert!(is_open(got), "the server lost the handle");
    let mut answer = text(2);
    answer.handles[0] = got;
    let late = calls::ipc_reply(message.reply, &answer);
    assert_eq!(late, Err(Error::PeerClosed));
    assert!(is_open(got), "a late reply lost a handle");
    assert_eq!(calls::handle_close(message.reply), Err(Error::BadHandle));
    close(&[endpoint, got]);
}

fn reply_closed() {
    let endpoint = calls::endpoint_create().unwrap();
    let thread = start_call(endpoint, Handle::INVALID, FOREVER);
    let message = calls::ipc_receive(endpoint, FOREVER).unwrap();
    calls::handle_close(message.reply).unwrap();
    end_call(thread, Err(Error::PeerClosed));
    calls::handle_close(endpoint).unwrap();
}

extern "C" fn receive_until_closed(endpoint: u64) -> ! {
    let result = calls::ipc_receive(Handle(endpoint), FOREVER);
    assert_eq!(result.err(), Some(Error::PeerClosed));
    calls::thread_exit()
}

fn last_receiver_closed() {
    let endpoint = calls::endpoint_create().unwrap();
    let sender = calls::handle_duplicate(endpoint, SEND, 0).unwrap();
    let second = calls::handle_duplicate(endpoint, RECEIVE, 0).unwrap();
    let sent = calls::notification_create().unwrap();
    RESULT.store(1000, Ordering::Relaxed);
    let thread = start_call(sender, sent, FOREVER);
    calls::handle_close(endpoint).unwrap();
    sleep(20);
    assert_eq!(RESULT.load(Ordering::Acquire), 1000, "closed too early");
    calls::handle_close(second).unwrap();
    end_call(thread, Err(Error::PeerClosed));
    assert!(is_open(sent), "the client lost its handle");
    let closed = calls::ipc_call(sender, &mut text(1), FOREVER);
    assert_eq!(closed, Err(Error::PeerClosed));

    let endpoint = calls::endpoint_create().unwrap();
    let thread = start_thread(2, receive_until_closed, endpoint.0, 16);
    sleep(20);
    calls::handle_close(endpoint).unwrap();
    join(thread);
    close(&[sender, sent]);
}

fn server_dies(partners: &Partners) {
    let endpoint = calls::endpoint_create().unwrap();
    let server = partners.start(partner::EXIT_WITH_CALL, endpoint, RECEIVE);
    let dead = calls::ipc_call(endpoint, &mut text(1), FOREVER);
    assert_eq!(dead, Err(Error::PeerClosed));
    program::wait(server).unwrap();
    close(&[endpoint, server]);
}

fn client_killed(partners: &Partners) {
    let endpoint = calls::endpoint_create().unwrap();
    let client = partners.start(partner::CALL, endpoint, SEND);
    sleep(50);
    calls::process_kill(client).unwrap();
    program::wait(client).unwrap();
    assert_eq!(
        calls::ipc_receive(endpoint, 0).err(),
        Some(Error::WouldBlock)
    );
    calls::handle_close(client).unwrap();

    let client = partners.start(partner::CALL, endpoint, SEND);
    let message = calls::ipc_receive(endpoint, FOREVER).unwrap();
    calls::process_kill(client).unwrap();
    program::wait(client).unwrap();
    let late = calls::ipc_reply(message.reply, &text(1));
    assert_eq!(late, Err(Error::PeerClosed));
    close(&[endpoint, client]);
}

const PAGE: u64 = 0x5000_0000;

extern "C" fn call_from_page(endpoint: u64) -> ! {
    let result = calls::raw(call::IPC_CALL, [endpoint, PAGE, FOREVER, 0, 0, 0]);
    assert_eq!(result, Err(Error::BadAddress));
    calls::thread_exit()
}

fn bad_buffers() {
    let endpoint = calls::endpoint_create().unwrap();
    let sent = calls::notification_create().unwrap();
    let thread = start_call(endpoint, sent, FOREVER);
    let bad = calls::raw(call::IPC_RECEIVE, [endpoint.0, PAGE, FOREVER, 0, 0, 0]);
    assert_eq!(bad, Err(Error::BadAddress));
    end_call(thread, Err(Error::PeerClosed));
    assert!(!is_open(sent));

    let own = Handle::SELF_PROCESS;
    let access = rights::READ | rights::WRITE;
    let memory = calls::memory_create(PAGE_SIZE).unwrap();
    calls::memory_map(own, memory, 0, PAGE, PAGE_SIZE, access).unwrap();
    let thread = start_thread(2, call_from_page, endpoint.0, 16);
    let message = calls::ipc_receive(endpoint, FOREVER).unwrap();
    calls::memory_unmap(own, PAGE, PAGE_SIZE).unwrap();
    calls::ipc_reply(message.reply, &text(1)).unwrap();
    join(thread);
    close(&[endpoint, memory]);
}

const SERVERS: u64 = 3;
const CLIENTS: u64 = 3;
static SERVED: AtomicU32 = AtomicU32::new(0);

extern "C" fn serve(endpoint: u64) -> ! {
    // Short waits make timeouts meet new calls.
    loop {
        match calls::ipc_receive(Handle(endpoint), calls::clock_now() + 100_000) {
            Ok(message) => {
                SERVED.fetch_add(1, Ordering::Relaxed);
                calls::ipc_reply(message.reply, &text(message.data[0] + 1)).unwrap();
            }
            Err(Error::TimedOut) => {}
            Err(_) => calls::thread_exit(),
        }
    }
}

extern "C" fn use_servers(endpoint: u64) -> ! {
    for round in 0..2000u32 {
        let byte = (round % 200) as u8;
        let mut message = text(byte);
        calls::ipc_call(Handle(endpoint), &mut message, FOREVER).unwrap();
        assert_eq!(
            message.data,
            [byte + 1; 64],
            "a reply went to the wrong client"
        );
    }
    calls::thread_exit()
}

fn many_receivers() {
    let endpoint = calls::endpoint_create().unwrap();
    let sender = calls::handle_duplicate(endpoint, SEND, 0).unwrap();
    let servers = [0, 1, 2].map(|slot| start_thread(slot, serve, endpoint.0, 16));
    let clients = [3, 4, 5].map(|slot| start_thread(slot, use_servers, sender.0, 16));
    clients.into_iter().for_each(join);
    assert_eq!(u64::from(SERVED.load(Ordering::Relaxed)), CLIENTS * 2000);
    assert_eq!(servers.len() as u64, SERVERS);
    calls::handle_close(endpoint).unwrap();
    servers.into_iter().for_each(join);
    calls::handle_close(sender).unwrap();
}

// Clients and servers are killed in the middle of calls.
fn kills(partners: &Partners) {
    for round in 0..100u64 {
        let endpoint = calls::endpoint_create().unwrap();
        let server = partners.start(partner::ECHO, endpoint, RECEIVE);
        let client = partners.start(partner::KEEP_CALLING, endpoint, SEND);
        calls::handle_close(endpoint).unwrap();
        let nothing = calls::notification_create().unwrap();
        let end = calls::clock_now() + round * 20_000;
        let _ = calls::notification_wait(nothing, 1, end);
        let (first, second) = match round % 2 {
            0 => (server, client),
            _ => (client, server),
        };
        calls::process_kill(first).unwrap();
        program::wait(first).unwrap();
        if first == server {
            assert_eq!(program::wait(client).unwrap().state, state::EXITED);
        }
        calls::process_kill(second).unwrap();
        program::wait(second).unwrap();
        close(&[nothing, first, second]);
    }
}
