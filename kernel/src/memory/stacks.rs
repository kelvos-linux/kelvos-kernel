use core::sync::atomic::{AtomicU64, Ordering};

use super::{
    PAGE_SIZE, frames,
    tables::{self, NO_EXECUTE, WRITE},
};
use crate::sync::{Lock, Rank};

const BASE: u64 = 0xffff_d000_0000_0000;
const END: u64 = 0xffff_e000_0000_0000;
const ORDER: usize = 3;
pub const SIZE: u64 = PAGE_SIZE << ORDER;
const SLOT: u64 = 2 * SIZE;

static NEXT: AtomicU64 = AtomicU64::new(BASE);
static UNUSED: Lock<u64> = Lock::new(Rank::Stacks, 0);
static UNUSED_COUNT: AtomicU64 = AtomicU64::new(0);

pub struct Stack {
    bottom: u64,
}

impl Stack {
    pub fn new() -> Option<Self> {
        let mut unused = UNUSED.lock();
        if *unused != 0 {
            let bottom = *unused;
            *unused = unsafe { *(bottom as *const u64) };
            UNUSED_COUNT.fetch_sub(1, Ordering::Relaxed);
            return Some(Self { bottom });
        }
        drop(unused);

        let frame = frames::allocate(ORDER)?;
        let bottom = NEXT.fetch_add(SLOT, Ordering::Relaxed) + SIZE;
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
        let mut unused = UNUSED.lock();
        unsafe { *(self.bottom as *mut u64) = *unused };
        *unused = self.bottom;
        UNUSED_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn unused_frames() -> u64 {
    UNUSED_COUNT.load(Ordering::Relaxed) << ORDER
}

pub fn is_guard(address: u64) -> bool {
    (BASE..NEXT.load(Ordering::Relaxed)).contains(&address) && (address - BASE) % SLOT < SIZE
}
