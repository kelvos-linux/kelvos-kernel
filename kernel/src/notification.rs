use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::Ordering;

use kelvos_abi::Error;

use crate::{
    list::List,
    memory::{
        account::{Account, Charge},
        heap,
    },
    scheduler,
    sync::{Lock, Rank},
    thread::{Thread, WAIT},
};

pub struct Notification {
    state: Lock<State>,
    _charge: Charge,
}

struct State {
    bits: u64,
    waiters: List<Thread, WAIT>,
}

impl Notification {
    pub fn new(account: &Arc<Account>) -> Result<Arc<Self>, Error> {
        let state = State {
            bits: 0,
            waiters: List::new(),
        };
        Arc::try_new(Self {
            state: Lock::new(Rank::Object, state),
            _charge: account.charge(heap::arc_cost::<Self>())?,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn signal(&self, bits: u64) {
        let mut state = self.state.lock();
        state.bits |= bits;
        let bits = state.bits;
        state.waiters.for_each(|thread| {
            if thread.wait_mask.load(Ordering::Relaxed) & bits != 0 {
                scheduler::wake(thread);
            }
        });
    }

    pub fn wait(&self, mask: u64, deadline: u64) -> Result<u64, Error> {
        let current = scheduler::current();
        loop {
            let mut state = self.state.lock();
            state.waiters.remove(|thread| thread.is(&current));
            let found = state.bits & mask;
            if found != 0 {
                state.bits &= !found;
                return Ok(found);
            }
            scheduler::may_wait(deadline)?;
            current.wait_mask.store(mask, Ordering::Relaxed);
            state.waiters.push_back(current.clone());
            scheduler::begin_wait();
            drop(state);
            scheduler::wait(deadline);
        }
    }
}

struct Watcher {
    notification: Arc<Notification>,
    bits: u64,
    _charge: Charge,
}

// Told once when a process or thread has fully ended.
pub struct Watchers(Lock<Option<Vec<Watcher>>>);

impl Watchers {
    pub const fn new() -> Self {
        Self(Lock::new(Rank::Object, Some(Vec::new())))
    }

    pub fn add(
        &self,
        account: &Arc<Account>,
        notification: Arc<Notification>,
        bits: u64,
    ) -> Result<(), Error> {
        // The list may have room for four times what it holds.
        let charge = account.charge(heap::cost(4 * size_of::<Watcher>()))?;
        let mut list = self.0.lock();
        let Some(watchers) = list.as_mut() else {
            drop(list);
            notification.signal(bits);
            return Ok(());
        };
        let same = |watcher: &&mut Watcher| Arc::ptr_eq(&watcher.notification, &notification);
        if let Some(watcher) = watchers.iter_mut().find(same) {
            watcher.bits |= bits;
        } else {
            watchers.try_reserve(1).map_err(|_| Error::NoMemory)?;
            watchers.push(Watcher {
                notification: notification.clone(),
                bits,
                _charge: charge,
            });
        }
        Ok(())
    }

    pub fn finish(&self) {
        let watchers = self.0.lock().take();
        for watcher in watchers.into_iter().flatten() {
            watcher.notification.signal(watcher.bits);
        }
    }
}
