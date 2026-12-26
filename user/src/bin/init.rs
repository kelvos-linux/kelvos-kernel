#![no_std]
#![no_main]

use kelvos_sdk::{
    abi::Error,
    calls, entry, println,
    program::{self, Limits},
};

entry!(main);

const LIMITS: Limits = Limits {
    memory: 4 << 20,
    max_priority: 16,
};

fn main(argument: u64) -> u32 {
    println!("Hello from init, ABI version {}", calls::abi_version());
    match run_hello(argument) {
        Ok(code) => {
            println!("init: hello ended with code {code}");
            0
        }
        Err(error) => {
            println!("init: cannot run hello: {error:?}");
            1
        }
    }
}

fn run_hello(argument: u64) -> Result<u32, Error> {
    let info = program::boot_info(argument);
    let module = program::module(info, "hello").ok_or(Error::InvalidArgument)?;
    let file = program::map_module(module)?;
    let hello = program::load(info.spawn_permit, file, &LIMITS)?;
    program::unmap_module(module)?;
    hello.start(42, 16)?;
    Ok(program::wait(hello.process)?.code)
}
