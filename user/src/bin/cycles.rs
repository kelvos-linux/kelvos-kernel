#![no_std]
#![no_main]

use kelvos_sdk::{entry, println, program};
use kelvos_user::{create_and_kill, find_budget, whole_budget_is_back};

entry!(main);

fn main(argument: u64) -> u32 {
    let info = program::boot_info(argument);
    let budget = find_budget(info);
    create_and_kill(info, 10_000);
    whole_budget_is_back(info, budget);
    println!("10000 processes created and ended, the whole budget is back");
    0
}
