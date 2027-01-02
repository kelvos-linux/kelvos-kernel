use super::port;

const ADDRESS: u16 = 0xcf8;
const DATA: u16 = 0xcfc;
const ENABLE: u32 = 1 << 31;

// Two steps, so the caller must keep other CPUs out.
pub fn read(function: u16, offset: u8) -> u32 {
    let offset = u32::from(offset & !3);
    unsafe {
        port::write_u32(ADDRESS, ENABLE | u32::from(function) << 8 | offset);
        port::read_u32(DATA)
    }
}

pub fn write(function: u16, offset: u8, value: u32) {
    let offset = u32::from(offset & !3);
    unsafe {
        port::write_u32(ADDRESS, ENABLE | u32::from(function) << 8 | offset);
        port::write_u32(DATA, value);
    }
}
