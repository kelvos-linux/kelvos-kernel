#![no_std]
#![no_main]

use kelvos_sdk::{
    abi::{BootInfo, DeviceInfo, Error, Handle, rights},
    calls, entry, println,
    program::{self, Limits, Loaded},
};

entry!(main);

const LIMITS: Limits = Limits {
    memory: 4 << 20,
    max_priority: 16,
};

const VIRTIO: u16 = 0x1af4;
const NETWORK_CARD: u16 = 0x1041;

fn main(argument: u64) -> u32 {
    println!("Hello from init, ABI version {}", calls::abi_version());
    let info = program::boot_info(argument);
    let mut failed = 0;
    for (name, result) in [
        ("hello", run_hello(info).map(Some)),
        ("network", run_network(info)),
    ] {
        match result {
            Ok(Some(code)) => println!("init: {name} ended with code {code}"),
            Ok(None) => {}
            Err(error) => {
                println!("init: cannot run {name}: {error:?}");
                failed = 1;
            }
        }
    }
    failed
}

fn load(info: &BootInfo, name: &str) -> Result<Loaded, Error> {
    let module = program::module(info, name).ok_or(Error::InvalidArgument)?;
    let file = program::map_module(module)?;
    let loaded = program::load(info.spawn_permit, file, &LIMITS);
    program::unmap_module(module)?;
    loaded
}

fn run_hello(info: &BootInfo) -> Result<u32, Error> {
    let hello = load(info, "hello")?;
    hello.start(42, 16)?;
    Ok(program::wait(hello.process)?.code)
}

fn find_network_card(permit: Handle) -> Result<Option<DeviceInfo>, Error> {
    let mut start = 0;
    while let Some(device) = calls::device_next(permit, start)? {
        if (device.vendor, device.device) == (VIRTIO, NETWORK_CARD) {
            return Ok(Some(device));
        }
        start = device.address + 1;
    }
    Ok(None)
}

// The driver gets a handle for its card, and nothing else.
fn run_network(info: &BootInfo) -> Result<Option<u32>, Error> {
    let Some(card) = find_network_card(info.device_permit)? else {
        return Ok(None);
    };
    let device = calls::device_open(info.device_permit, card.address)?;
    let driver = load(info, "network")?;
    let access = rights::READ | rights::START;
    let handle = calls::handle_install(driver.process, device, access)?;
    driver.start(handle.0, 16)?;
    Ok(Some(program::wait(driver.process)?.code))
}
