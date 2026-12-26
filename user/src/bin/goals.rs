#![no_std]
#![no_main]

use kelvos_sdk::{
    abi::{Error, Message, rights, state},
    calls, entry, println, program,
};
use kelvos_user::{Partners, exchange, find_budget, partner, whole_budget_is_back};

entry!(main);

// The fourth goal, random input, has its own program.
fn main(argument: u64) -> u32 {
    let info = program::boot_info(argument);
    let budget = find_budget(info);
    let file = program::map_module(program::module(info, "partner").unwrap()).unwrap();
    let partners = Partners { info, file };

    exchange(&partners, 20_000);
    println!("goal 1: two processes exchange messages");

    let shared = calls::notification_create().unwrap();
    let users = [0; 4].map(|_| partners.start(partner::USE_HANDLE, shared, rights::SIGNAL));
    calls::notification_wait(shared, 1, u64::MAX).unwrap();
    calls::handle_revoke(shared).unwrap();
    for user in users {
        let bad_handle = -(Error::BadHandle as i64) as u32;
        assert_eq!(program::wait(user).unwrap().code, bad_handle);
        calls::handle_close(user).unwrap();
    }
    // A signal that was already on its way may still have arrived.
    let _ = calls::notification_wait(shared, 1, 0);
    println!("goal 2: a revoked handle fails everywhere");

    for _ in 0..50 {
        let endpoint = calls::endpoint_create().unwrap();
        let server = partners.start(partner::CRASH, endpoint, rights::RECEIVE);
        let dead = calls::ipc_call(endpoint, &mut Message::EMPTY.clone(), u64::MAX);
        assert_eq!(dead, Err(Error::PeerClosed));
        assert_eq!(program::wait(server).unwrap().state, state::FAULTED);
        calls::handle_close(server).unwrap();
        calls::handle_close(endpoint).unwrap();
    }
    whole_budget_is_back(info, budget);
    println!("goal 3: a crashed process gives its memory back");
    0
}
