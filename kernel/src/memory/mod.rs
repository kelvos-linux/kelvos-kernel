pub mod account;
pub mod frames;
pub mod heap;
pub mod object;
pub mod space;
pub mod stacks;
pub mod tables;

use kelvos_abi::Error;

use crate::boot::BootInfo;

pub const PAGE_SIZE: u64 = 4096;
pub const DIRECT_MAP: u64 = 0xffff_8000_0000_0000;
const DEVICES: u64 = 0xffff_c000_0000_0000;
const DEVICES_SIZE: u64 = 1 << 44;

pub fn direct<T>(physical: u64) -> *mut T {
    (DIRECT_MAP + physical) as *mut T
}

pub fn page_down(address: u64) -> u64 {
    address & !(PAGE_SIZE - 1)
}

pub fn page_up(address: u64) -> u64 {
    page_down(address + PAGE_SIZE - 1)
}

pub fn map_device(physical: u64) -> *mut u8 {
    try_map_device(physical).expect("cannot map a device")
}

// The page stays mapped.
pub fn try_map_device(physical: u64) -> Result<*mut u8, Error> {
    if physical >= DEVICES_SIZE {
        return Err(Error::NotSupported);
    }
    let page = page_down(physical);
    tables::map_kernel(DEVICES + page, page, tables::DEVICE)?;
    Ok((DEVICES + physical) as *mut u8)
}

pub fn init(info: &BootInfo) {
    assert!(info.direct_map == DIRECT_MAP, "unexpected direct map");
    frames::init(info);
    tables::init(info);
}
