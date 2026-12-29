use core::sync::atomic::{AtomicU64, Ordering};

use super::{
    PAGE_SIZE, frames,
    tables::{self, NO_EXECUTE, WRITE},
};
use crate::{
    scheduler,
    sync::{Lock, Rank},
};

const BASE: u64 = 0xffff_d000_0000_0000;
const END: u64 = 0xffff_e000_0000_0000;
const ORDER: usize = 3;
pub const SIZE: u64 = PAGE_SIZE << ORDER;
const SLOT: u64 = 2 * SIZE;
// The memory and a share of the page table.
pub const COST: u64 = SIZE + SLOT / 512;
const GROUP: usize = 32;
pub const MOST_UNUSED: u64 = 2 * GROUP as u64;

struct Pool {
    // Mapped stacks. The first word of each points to the next.
    unused: u64,
    count: u64,
    // Addresses without memory. The page table entry of each points to the next.
    empty: u64,
}

static NEXT: AtomicU64 = AtomicU64::new(BASE);
static POOL: Lock<Pool> = Lock::new(
    Rank::Stacks,
    Pool {
        unused: 0,
        count: 0,
        empty: 0,
    },
);

impl Pool {
    fn take(&mut self) -> Option<u64> {
        let bottom = self.unused;
        if bottom == 0 {
            return None;
        }
        self.unused = unsafe { *(bottom as *const u64) };
        self.count -= 1;
        Some(bottom)
    }

    fn take_empty(&mut self) -> Option<u64> {
        let bottom = self.empty;
        if bottom == 0 {
            return None;
        }
        self.empty = unsafe { *tables::kernel_entry(bottom) };
        Some(bottom)
    }
}

pub struct Stack {
    bottom: u64,
}

impl Stack {
    pub fn new() -> Option<Self> {
        if let Some(bottom) = POOL.lock().take() {
            return Some(Self { bottom });
        }

        let frame = frames::allocate(ORDER)?;
        let empty = POOL.lock().take_empty();
        let bottom = empty.unwrap_or_else(|| NEXT.fetch_add(SLOT, Ordering::Relaxed) + SIZE);
        assert!(bottom < END, "no address space for stacks");
        for offset in (0..SIZE).step_by(PAGE_SIZE as usize) {
            let mapped = tables::map_kernel(bottom + offset, frame + offset, WRITE | NO_EXECUTE);
            if mapped.is_err() {
                tables::unmap_unused(bottom, offset);
                frames::free(frame, ORDER);
                return None;
            }
        }
        Some(Self { bottom })
    }

    pub fn top(&self) -> u64 {
        self.bottom + SIZE
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        let mut pool = POOL.lock();
        unsafe { *(self.bottom as *mut u64) = pool.unused };
        pool.unused = self.bottom;
        pool.count += 1;
        let too_many = pool.count > MOST_UNUSED;
        drop(pool);
        if too_many {
            scheduler::wake_reaper();
        }
    }
}

// Gives the memory of unused stacks back, one group for each TLB flush.
pub fn trim() {
    loop {
        let mut pool = POOL.lock();
        if pool.count <= MOST_UNUSED {
            return;
        }
        let bottoms = [(); GROUP].map(|()| pool.take().expect("the stack count is wrong"));
        drop(pool);

        let frames = bottoms.map(|bottom| tables::unmap_kernel(bottom, SIZE));
        scheduler::flush_online_cpus();
        for (bottom, frame) in bottoms.into_iter().zip(frames) {
            frames::free(frame, ORDER);
            let mut pool = POOL.lock();
            unsafe { *tables::kernel_entry(bottom) = pool.empty };
            pool.empty = bottom;
        }
        scheduler::let_others_run();
    }
}

pub fn unused_frames() -> u64 {
    POOL.lock().count << ORDER
}

pub fn addresses_used() -> u64 {
    NEXT.load(Ordering::Relaxed) - BASE
}

pub fn is_guard(address: u64) -> bool {
    (BASE..NEXT.load(Ordering::Relaxed)).contains(&address) && (address - BASE) % SLOT < SIZE
}
