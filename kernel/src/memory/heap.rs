use core::{
    alloc::{GlobalAlloc, Layout},
    ptr::null_mut,
};

use super::{DIRECT_MAP, PAGE_SIZE, direct, frames, page_down};
use crate::sync::{Lock, Rank};

const SMALLEST: usize = 16;
const CLASSES: usize = 7;
const LARGEST: usize = SMALLEST << (CLASSES - 1);

struct Slab {
    previous: *mut Slab,
    next: *mut Slab,
    free: *mut FreeSlot,
    used: usize,
}

struct FreeSlot {
    next: *mut FreeSlot,
}

struct Slabs([*mut Slab; CLASSES]);

unsafe impl Send for Slabs {}

struct Heap(Lock<Slabs>);

#[global_allocator]
static HEAP: Heap = Heap(Lock::new(Rank::Heap, Slabs([null_mut(); CLASSES])));

impl Slabs {
    unsafe fn link(&mut self, class: usize, slab: *mut Slab) {
        unsafe {
            let next = self.0[class];
            (*slab).previous = null_mut();
            (*slab).next = next;
            if !next.is_null() {
                (*next).previous = slab;
            }
            self.0[class] = slab;
        }
    }

    unsafe fn unlink(&mut self, class: usize, slab: *mut Slab) {
        unsafe {
            let Slab { previous, next, .. } = *slab;
            if previous.is_null() {
                self.0[class] = next;
            } else {
                (*previous).next = next;
            }
            if !next.is_null() {
                (*next).previous = previous;
            }
        }
    }

    unsafe fn add(&mut self, class: usize) -> bool {
        let Some(frame) = frames::allocate(0) else {
            return false;
        };
        let slab = direct::<Slab>(frame);
        let size = SMALLEST << class;
        let first = size.max(size_of::<Slab>());
        unsafe {
            (*slab).free = null_mut();
            (*slab).used = 0;
            for offset in (first..=PAGE_SIZE as usize - size).step_by(size) {
                let slot = slab.byte_add(offset).cast::<FreeSlot>();
                (*slot).next = (*slab).free;
                (*slab).free = slot;
            }
            self.link(class, slab);
        }
        true
    }
}

fn class_of(size: usize) -> usize {
    (size.max(SMALLEST).next_power_of_two() / SMALLEST).ilog2() as usize
}

fn order_of(size: usize) -> usize {
    size.div_ceil(PAGE_SIZE as usize)
        .next_power_of_two()
        .ilog2() as usize
}

// What an allocation really takes, with its share of the page.
pub fn cost(size: usize) -> u64 {
    if size > LARGEST {
        return PAGE_SIZE << order_of(size);
    }
    let slot = SMALLEST << class_of(size);
    let slots = (PAGE_SIZE as usize - slot.max(size_of::<Slab>())) / slot;
    PAGE_SIZE.div_ceil(slots as u64)
}

pub fn arc_cost<T>() -> u64 {
    cost(size_of::<T>() + 2 * size_of::<usize>())
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size().max(layout.align());
        if size > LARGEST {
            let order = order_of(size);
            if order > frames::MAX_ORDER {
                return null_mut();
            }
            return frames::allocate(order).map_or(null_mut(), direct);
        }
        let class = class_of(size);
        let mut slabs = self.0.lock();
        unsafe {
            if slabs.0[class].is_null() && !slabs.add(class) {
                return null_mut();
            }
            let slab = slabs.0[class];
            let slot = (*slab).free;
            (*slab).free = (*slot).next;
            (*slab).used += 1;
            if (*slab).free.is_null() {
                slabs.unlink(class, slab);
            }
            slot.cast()
        }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let size = layout.size().max(layout.align());
        if size > LARGEST {
            frames::free(pointer as u64 - DIRECT_MAP, order_of(size));
            return;
        }
        let class = class_of(size);
        let page = page_down(pointer as u64);
        let slab = page as *mut Slab;
        let slot = pointer.cast::<FreeSlot>();
        let mut slabs = self.0.lock();
        unsafe {
            let was_full = (*slab).free.is_null();
            (*slot).next = (*slab).free;
            (*slab).free = slot;
            (*slab).used -= 1;
            if was_full {
                slabs.link(class, slab);
            }
            if (*slab).used == 0 {
                slabs.unlink(class, slab);
                frames::free(page - DIRECT_MAP, 0);
            }
        }
    }
}
