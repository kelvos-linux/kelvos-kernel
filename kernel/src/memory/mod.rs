pub mod account;
pub mod frames;
pub mod heap;
pub mod object;
pub mod space;
pub mod stacks;
pub mod tables;
pub mod tests;

use crate::boot::BootInfo;

pub const PAGE_SIZE: u64 = 4096;
pub const DIRECT_MAP: u64 = 0xffff_8000_0000_0000;
const DEVICES: u64 = 0xffff_c000_0000_0000;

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
    let page = page_down(physical);
    tables::map_kernel(DEVICES + page, page, tables::DEVICE).expect("no memory for page tables");
    (DEVICES + physical) as *mut u8
}

pub fn init(info: &BootInfo) {
    assert!(info.direct_map == DIRECT_MAP, "unexpected direct map");
    frames::init(info);
    tables::init(info);
}
