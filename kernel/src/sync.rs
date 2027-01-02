use alloc::sync::Arc;
use core::{
    cell::UnsafeCell,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicBool, Ordering},
};

use crate::{arch, scheduler, thread::Thread};

// Locks must be taken in this order.
#[derive(Clone, Copy)]
pub enum Rank {
    Process,
    Handles,
    Tree,
    Node,
    Space,
    Device,
    Config,
    Line,
    Object,
    Ready,
    Heap,
    Stacks,
    Tables,
    Frames,
    Log,
}

pub struct Lock<T> {
    rank: Rank,
    locked: AtomicBool,
    value: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for Lock<T> {}

pub struct Guard<'a, T> {
    lock: &'a Lock<T>,
}

#[cfg(debug_assertions)]
mod order {
    use core::sync::atomic::{AtomicU32, Ordering};

    use super::Rank;
    use crate::arch;

    static HELD: [AtomicU32; arch::MAX_CPUS] = [const { AtomicU32::new(0) }; arch::MAX_CPUS];

    pub fn acquire(rank: Rank) {
        assert!(!arch::interrupts_enabled(), "lock taken with interrupts on");
        let held = &HELD[arch::cpu_id()];
        let before = held.load(Ordering::Relaxed);
        assert!(before >> rank as u32 == 0, "wrong lock order: {before:#b}");
        held.store(before | 1 << rank as u32, Ordering::Relaxed);
    }

    pub fn release(rank: Rank) {
        HELD[arch::cpu_id()].fetch_and(!(1 << rank as u32), Ordering::Relaxed);
    }

    pub fn none_held() -> bool {
        HELD[arch::cpu_id()].load(Ordering::Relaxed) == 0
    }
}

pub fn assert_unlocked() {
    #[cfg(debug_assertions)]
    assert!(order::none_held(), "waiting with a lock held");
}

impl<T> Lock<T> {
    pub const fn new(rank: Rank, value: T) -> Self {
        Self {
            rank,
            locked: AtomicBool::new(false),
            value: UnsafeCell::new(value),
        }
    }

    pub fn lock(&self) -> Guard<'_, T> {
        #[cfg(debug_assertions)]
        order::acquire(self.rank);
        while self.locked.swap(true, Ordering::Acquire) {
            while self.locked.load(Ordering::Relaxed) {
                arch::serve_flush();
                core::hint::spin_loop();
            }
        }
        Guard { lock: self }
    }
}

impl<T> Deref for Guard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
        #[cfg(debug_assertions)]
        order::release(self.lock.rank);
        #[cfg(not(debug_assertions))]
        let _ = self.lock.rank;
    }
}

pub struct Event(Lock<Waiting>);

struct Waiting {
    signalled: bool,
    waiter: Option<Arc<Thread>>,
}

impl Event {
    pub const fn new() -> Self {
        Self(Lock::new(
            Rank::Object,
            Waiting {
                signalled: false,
                waiter: None,
            },
        ))
    }

    pub fn wait(&self) {
        let current = scheduler::current();
        loop {
            let mut waiting = self.0.lock();
            if waiting.signalled {
                waiting.signalled = false;
                return;
            }
            waiting.waiter = Some(current.clone());
            scheduler::begin_wait();
            drop(waiting);
            scheduler::wait(u64::MAX);
        }
    }

    pub fn signal(&self) {
        let mut waiting = self.0.lock();
        waiting.signalled = true;
        let waiter = waiting.waiter.take();
        if let Some(waiter) = &waiter {
            scheduler::wake(waiter);
        }
        drop(waiting);
    }
}
