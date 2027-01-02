use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use kelvos_abi::Error;

use super::{DIRECT_MAP, PAGE_SIZE, direct, frames, page_down, page_up};
use crate::{
    arch,
    boot::{BootInfo, RegionKind},
    sync::{Lock, Rank},
};

pub const PRESENT: u64 = 1;
pub const WRITE: u64 = 1 << 1;
pub const USER: u64 = 1 << 2;
pub const HUGE: u64 = 1 << 7;
pub const NO_EXECUTE: u64 = 1 << 63;
pub const UNCACHED: u64 = 1 << 4 | 1 << 3;
pub const DEVICE: u64 = WRITE | NO_EXECUTE | UNCACHED;

const ADDRESS: u64 = 0x000f_ffff_ffff_f000;
const HUGE_SIZE: u64 = 2 << 20;
pub const KERNEL_BASE: u64 = 0xffff_ffff_8000_0000;

static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);
static KERNEL_TABLES: Lock<()> = Lock::new(Rank::Tables, ());

unsafe extern "C" {
    static __text_start: u8;
    static __text_end: u8;
    static __rodata_start: u8;
    static __rodata_end: u8;
    static __data_start: u8;
    static __kernel_end: u8;
}

fn slot(table: u64, address: u64, level: u32) -> *mut u64 {
    let index = address >> (12 + 9 * (level - 1)) & 511;
    direct::<u64>(table + index * 8)
}

type Allocate<'a> = &'a mut dyn FnMut() -> Result<u64, Error>;

fn kernel_frame() -> Result<u64, Error> {
    frames::allocate_zeroed().ok_or(Error::NoMemory)
}

fn table_for(root: u64, address: u64, leaf: u32, allocate: Allocate) -> Result<u64, Error> {
    let mut table = root;
    let user = if address >> 63 == 0 { USER } else { 0 };
    for level in (leaf + 1..=4).rev() {
        let entry = slot(table, address, level);
        unsafe {
            if *entry & PRESENT == 0 {
                let new = allocate()?;
                *entry = new | PRESENT | WRITE | user;
            }
            assert!(*entry & HUGE == 0, "address is already mapped");
            table = *entry & ADDRESS;
        }
    }
    Ok(table)
}

fn map(root: u64, address: u64, value: u64, leaf: u32) -> Result<(), Error> {
    assert!(
        value & WRITE == 0 || value & NO_EXECUTE != 0,
        "writable and executable mapping"
    );
    let table = table_for(root, address, leaf, &mut kernel_frame)?;
    unsafe { *slot(table, address, leaf) = value | PRESENT };
    Ok(())
}

pub fn new_user_root() -> Option<u64> {
    let root = frames::allocate_zeroed()?;
    let kernel = direct::<u64>(kernel_root());
    unsafe {
        direct::<u64>(root)
            .add(256)
            .copy_from_nonoverlapping(kernel.add(256), 256);
    }
    Some(root)
}

pub fn prepare_user(root: u64, start: u64, end: u64, allocate: Allocate) -> Result<(), Error> {
    let mut address = start;
    while address < end {
        table_for(root, address, 1, allocate)?;
        address = (address / HUGE_SIZE + 1) * HUGE_SIZE;
    }
    Ok(())
}

pub fn map_user(root: u64, mut address: u64, mut frames: &[u64], flags: u64) {
    assert!(
        flags & WRITE == 0 || flags & NO_EXECUTE != 0,
        "writable and executable mapping"
    );
    while !frames.is_empty() {
        let table = table_for(root, address, 1, &mut || Err(Error::NoMemory))
            .expect("page tables were not prepared");
        let room = 512 - (address / PAGE_SIZE % 512) as usize;
        let (now, later) = frames.split_at(room.min(frames.len()));
        let first = slot(table, address, 1);
        for (index, &frame) in now.iter().enumerate() {
            unsafe { *first.add(index) = frame | flags | USER | PRESENT };
        }
        address += now.len() as u64 * PAGE_SIZE;
        frames = later;
    }
}

// Points every page of a mapped range to one frame.
pub fn redirect_user(root: u64, start: u64, end: u64, frame: u64) {
    let mut address = start;
    while address < end {
        let table = table_for(root, address, 1, &mut || Err(Error::NoMemory))
            .expect("the range is not mapped");
        let next = end.min((address / HUGE_SIZE + 1) * HUGE_SIZE);
        for page in (address..next).step_by(PAGE_SIZE as usize) {
            let entry = slot(table, page, 1);
            unsafe { *entry = *entry & !ADDRESS | frame };
        }
        address = next;
    }
}

pub fn most_tables(start: u64, end: u64) -> usize {
    (1..4)
        .map(|level| {
            let shift = 12 + 9 * level;
            (((end - 1) >> shift) - (start >> shift) + 1) as usize
        })
        .sum()
}

pub fn clear_user(root: u64, start: u64, end: u64, unused: &mut Vec<u64>) {
    clear(root, 4, start, end, unused);
}

fn clear(table: u64, level: u32, start: u64, end: u64, unused: &mut Vec<u64>) {
    let size = PAGE_SIZE << (9 * (level - 1));
    let mut address = start;
    while address < end {
        let next = end.min((address / size + 1) * size);
        let entry = slot(table, address, level);
        let value = unsafe { *entry };
        if value & PRESENT != 0 {
            if level == 1 {
                unsafe { *entry = 0 };
            } else {
                let child = value & ADDRESS;
                clear(child, level - 1, address, next, unused);
                let entries = unsafe { &*direct::<[u64; 512]>(child) };
                if entries.iter().all(|&entry| entry == 0) {
                    unsafe { *entry = 0 };
                    unused.push(child);
                }
            }
        }
        address = next;
    }
}

pub fn clear_all_user(root: u64) -> u64 {
    let mut freed = 0;
    for index in 0..256 {
        let entry = unsafe { &mut *direct::<u64>(root).add(index) };
        if *entry & PRESENT != 0 {
            freed += free_tables(*entry & ADDRESS, 3);
            *entry = 0;
        }
    }
    freed
}

fn free_tables(table: u64, level: u32) -> u64 {
    let mut freed = 1;
    if level > 1 {
        for index in 0..512 {
            let entry = unsafe { *direct::<u64>(table).add(index) };
            if entry & PRESENT != 0 {
                freed += free_tables(entry & ADDRESS, level - 1);
            }
        }
    }
    frames::free(table, 0);
    freed
}

pub fn kernel_root() -> u64 {
    KERNEL_ROOT.load(Ordering::Relaxed)
}

pub fn activate_kernel() {
    arch::enable_page_protection();
    arch::load_page_table(kernel_root());
}

pub fn map_kernel(address: u64, physical: u64, flags: u64) -> Result<(), Error> {
    let _guard = KERNEL_TABLES.lock();
    map(kernel_root(), address, physical | flags, 1)
}

// The page tables above this entry must exist.
pub fn kernel_entry(address: u64) -> *mut u64 {
    let mut table = kernel_root();
    for level in (2..=4).rev() {
        table = unsafe { *slot(table, address, level) } & ADDRESS;
    }
    slot(table, address, 1)
}

pub fn unmap_unused(address: u64, size: u64) {
    let _guard = KERNEL_TABLES.lock();
    for address in (address..address + size).step_by(PAGE_SIZE as usize) {
        unsafe { *kernel_entry(address) = 0 };
        arch::flush_page(address);
    }
}

// Returns the first frame. The caller must flush the TLB of every CPU.
pub fn unmap_kernel(address: u64, size: u64) -> u64 {
    let _guard = KERNEL_TABLES.lock();
    let first = unsafe { *kernel_entry(address) } & ADDRESS;
    for address in (address..address + size).step_by(PAGE_SIZE as usize) {
        unsafe { *kernel_entry(address) = 0 };
    }
    first
}

struct Section {
    start: u64,
    end: u64,
    flags: u64,
}

fn sections() -> [Section; 3] {
    let section = |start: *const u8, end: *const u8, flags| Section {
        start: start as u64,
        end: page_up(end as u64),
        flags,
    };
    [
        section(&raw const __text_start, &raw const __text_end, 0),
        section(
            &raw const __rodata_start,
            &raw const __rodata_end,
            NO_EXECUTE,
        ),
        section(
            &raw const __data_start,
            &raw const __kernel_end,
            WRITE | NO_EXECUTE,
        ),
    ]
}

pub fn init(info: &BootInfo) {
    const FULL: &str = "no memory for page tables";
    let root = frames::allocate_zeroed().expect(FULL);
    for index in 256..512 {
        let table = frames::allocate_zeroed().expect(FULL);
        unsafe { *direct::<u64>(root + index * 8) = table | PRESENT | WRITE };
    }

    let sections = sections();
    let kernel = info.kernel_physical..info.kernel_physical + sections[2].end - KERNEL_BASE;
    for region in info
        .regions()
        .filter(|region| region.kind != RegionKind::Reserved)
    {
        let end = page_up(region.end);
        let mut physical = page_down(region.start);
        while physical < end {
            let huge = physical.is_multiple_of(HUGE_SIZE)
                && physical + HUGE_SIZE <= end
                && (physical + HUGE_SIZE <= kernel.start || physical >= kernel.end);
            let mut flags = WRITE | NO_EXECUTE;
            if kernel.contains(&physical) {
                let address = physical - kernel.start + KERNEL_BASE;
                if address < sections[2].start {
                    flags = NO_EXECUTE;
                }
            }
            if huge {
                map(root, DIRECT_MAP + physical, physical | flags | HUGE, 2).expect(FULL);
                physical += HUGE_SIZE;
            } else {
                map(root, DIRECT_MAP + physical, physical | flags, 1).expect(FULL);
                physical += PAGE_SIZE;
            }
        }
    }
    for Section { start, end, flags } in sections {
        for address in (start..end).step_by(PAGE_SIZE as usize) {
            let physical = address - KERNEL_BASE + kernel.start;
            map(root, address, physical | flags, 1).expect(FULL);
        }
    }

    KERNEL_ROOT.store(root, Ordering::Relaxed);
    activate_kernel();
}
