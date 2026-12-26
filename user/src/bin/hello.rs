#![no_std]
#![no_main]

use kelvos_sdk::{entry, println};

entry!(main);

fn main(argument: u64) -> u32 {
    println!("Hello from a second program");
    argument as u32
}
