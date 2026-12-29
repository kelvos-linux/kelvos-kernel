use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::{
    scheduler,
    sync::{Lock, Rank},
    thread::Thread,
};

const ABSENT: usize = usize::MAX;

struct Item {
    // Equal deadlines end in the order they were added.
    key: (u64, u64),
    thread: Arc<Thread>,
}

// The list may have room for twice what it holds, rounded up.
pub const COST: u64 = 4 * size_of::<Item>() as u64;

struct Heap {
    items: Vec<Item>,
    places: usize,
    added: u64,
}

static HEAP: Lock<Heap> = Lock::new(
    Rank::Object,
    Heap {
        items: Vec::new(),
        places: 0,
        added: 0,
    },
);

// Room in the heap for one thread, so adding to it cannot fail.
pub struct Place(AtomicUsize);

impl Place {
    pub fn new() -> Option<Self> {
        let mut heap = HEAP.lock();
        let missing = heap.places + 1 - heap.items.len();
        heap.items.try_reserve(missing).ok()?;
        heap.places += 1;
        Some(Self(AtomicUsize::new(ABSENT)))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        HEAP.lock().places -= 1;
    }
}

impl Heap {
    fn swap(&mut self, a: usize, b: usize) {
        self.items.swap(a, b);
        self.note(a);
        self.note(b);
    }

    fn note(&self, index: usize) {
        let place = &self.items[index].thread.place.0;
        place.store(index, Ordering::Relaxed);
    }

    fn up(&mut self, mut index: usize) {
        while index > 0 {
            let parent = (index - 1) / 2;
            if self.items[parent].key <= self.items[index].key {
                break;
            }
            self.swap(parent, index);
            index = parent;
        }
    }

    fn down(&mut self, mut index: usize) {
        loop {
            let children = 2 * index + 1..(2 * index + 3).min(self.items.len());
            let Some(child) = children.min_by_key(|&child| self.items[child].key) else {
                break;
            };
            if self.items[index].key <= self.items[child].key {
                break;
            }
            self.swap(index, child);
            index = child;
        }
    }

    fn remove(&mut self, index: usize) -> Arc<Thread> {
        let item = self.items.swap_remove(index);
        item.thread.place.0.store(ABSENT, Ordering::Relaxed);
        if index < self.items.len() {
            self.note(index);
            self.up(index);
            self.down(index);
        }
        item.thread
    }
}

pub fn add(deadline: u64, thread: &Arc<Thread>) {
    let mut heap = HEAP.lock();
    heap.added += 1;
    let key = (deadline, heap.added);
    let index = heap.items.len();
    heap.items.push(Item {
        key,
        thread: thread.clone(),
    });
    heap.note(index);
    heap.up(index);
}

pub fn cancel(thread: &Thread) {
    let mut heap = HEAP.lock();
    let index = thread.place.0.load(Ordering::Relaxed);
    if index != ABSENT {
        heap.remove(index);
    }
}

pub fn wake_expired(now: u64) {
    let mut heap = HEAP.lock();
    while heap.items.first().is_some_and(|item| item.key.0 <= now) {
        let thread = heap.remove(0);
        scheduler::wake(&thread);
    }
}
