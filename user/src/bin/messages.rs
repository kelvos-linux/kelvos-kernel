#![no_std]
#![no_main]

use kelvos_sdk::{entry, program};
use kelvos_user::{Partners, exchange, exchange_signals};

entry!(main);

fn main(argument: u64) -> u32 {
    let info = program::boot_info(argument);
    let file = program::map_module(program::module(info, "partner").unwrap()).unwrap();
    exchange(&Partners { info, file }, 1_000_000);
    exchange_signals(500_000);
    0
}
