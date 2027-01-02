use super::{PAGE_SIZE, direct, page_up};
use crate::{
    boot::{BootInfo, RegionKind},
    sync::{Lock, Rank},
};

pub const MAX_ORDER: usize = 10;

const NONE: u64 = u64::MAX;

const INTERIOR: u8 = 0;
const FREE: u8 = 0x40;
const USED: u8 = 0x80;
const UNMANAGED: u8 = 0xff;

struct Link {
    previous: u64,
    next: u64,
}

struct Buddy {
    states: &'static mut [u8],
    heads: [u64; MAX_ORDER + 1],
    free: u64,
}

static FRAMES: Lock<Buddy> = Lock::new(
    Rank::Frames,
    Buddy {
        states: &mut [],
        heads: [NONE; MAX_ORDER + 1],
        free: 0,
    },
);

fn index(frame: u64) -> usize {
    (frame / PAGE_SIZE) as usize
}

fn link(frame: u64) -> &'static mut Link {
    unsafe { &mut *direct::<Link>(frame) }
}

impl Buddy {
    fn push(&mut self, frame: u64, order: usize) {
        let next = self.heads[order];
        *link(frame) = Link {
            previous: NONE,
            next,
        };
        if next != NONE {
            link(next).previous = frame;
        }
        self.heads[order] = frame;
        self.states[index(frame)] = FREE | order as u8;
    }

    fn remove(&mut self, frame: u64, order: usize) {
        let &mut Link { previous, next } = link(frame);
        if previous == NONE {
            self.heads[order] = next;
        } else {
            link(previous).next = next;
        }
        if next != NONE {
            link(next).previous = previous;
        }
        self.states[index(frame)] = INTERIOR;
    }

    fn add(&mut self, mut start: u64, end: u64) {
        while start < end {
            let aligned = index(start).trailing_zeros();
            let fits = index(end - start).ilog2();
            let order = aligned.min(fits).min(MAX_ORDER as u32) as usize;
            let count = 1 << order;
            self.states[index(start)..][..count].fill(INTERIOR);
            self.free += count as u64;
            self.push(start, order);
            start += PAGE_SIZE << order;
        }
    }

    fn allocate(&mut self, order: usize) -> Option<u64> {
        let mut size = (order..=MAX_ORDER).find(|&size| self.heads[size] != NONE)?;
        let frame = self.heads[size];
        self.remove(frame, size);
        while size > order {
            size -= 1;
            self.push(frame + (PAGE_SIZE << size), size);
        }
        self.states[index(frame)] = USED | order as u8;
        self.free -= 1 << order;
        Some(frame)
    }

    fn free(&mut self, frame: u64, order: usize) {
        let state = self.states.get(index(frame)).copied();
        assert!(
            frame.is_multiple_of(PAGE_SIZE) && state == Some(USED | order as u8),
            "bad free of frame {frame:#x}, order {order}"
        );
        self.states[index(frame)] = INTERIOR;
        self.free += 1 << order;
        self.insert(frame, order);
    }

    fn insert(&mut self, mut frame: u64, mut order: usize) {
        while order < MAX_ORDER {
            let buddy = frame ^ (PAGE_SIZE << order);
            if self.states.get(index(buddy)) != Some(&(FREE | order as u8)) {
                break;
            }
            self.remove(buddy, order);
            frame = frame.min(buddy);
            order += 1;
        }
        self.push(frame, order);
    }
}

pub fn init(info: &BootInfo) {
    let usable = || {
        info.regions()
            .filter(|region| region.kind == RegionKind::Usable)
    };
    let count = index(usable().map(|region| region.end).max().expect("no RAM"));
    let size = page_up(count as u64);
    let home = usable()
        .find(|region| region.start != 0 && region.end - region.start >= size)
        .expect("no room for the frame table")
        .start;

    let mut frames = FRAMES.lock();
    frames.states = unsafe { core::slice::from_raw_parts_mut(direct(home), count) };
    frames.states.fill(UNMANAGED);
    for region in usable() {
        let start = if region.start == home {
            home + size
        } else {
            region.start.max(PAGE_SIZE)
        };
        frames.add(start, region.end);
    }
}

pub fn allocate(order: usize) -> Option<u64> {
    FRAMES.lock().allocate(order)
}

pub fn allocate_zeroed() -> Option<u64> {
    let frame = allocate(0)?;
    unsafe { direct::<u8>(frame).write_bytes(0, PAGE_SIZE as usize) };
    Some(frame)
}

pub fn free(frame: u64, order: usize) {
    FRAMES.lock().free(frame, order);
}

pub fn contains_ram(start: u64, end: u64) -> bool {
    let frames = FRAMES.lock();
    let count = frames.states.len();
    let (first, last) = (index(start).min(count), index(end).min(count));
    frames.states[first..last]
        .iter()
        .any(|&state| state != UNMANAGED)
}

pub fn free_count() -> u64 {
    FRAMES.lock().free
}
