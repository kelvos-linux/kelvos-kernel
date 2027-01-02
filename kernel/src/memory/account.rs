use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use kelvos_abi::{Error, MemoryUse};

pub struct SpawnPermit {
    budget: AtomicU64,
}

impl SpawnPermit {
    pub fn new(budget: u64) -> Result<Arc<Self>, Error> {
        let budget = AtomicU64::new(budget);
        Arc::try_new(Self { budget }).map_err(|_| Error::NoMemory)
    }
}

pub struct Account {
    limit: u64,
    used: AtomicU64,
    permit: Option<Arc<SpawnPermit>>,
    ended: AtomicBool,
    // The part that the permit already has back. It also counts as used.
    returned: AtomicU64,
}

impl Account {
    pub fn new(limit: u64) -> Result<Arc<Self>, Error> {
        Self::create(limit, None)
    }

    pub fn from_permit(permit: &Arc<SpawnPermit>, limit: u64) -> Result<Arc<Self>, Error> {
        permit
            .budget
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(limit)
            })
            .map_err(|_| Error::Limit)?;
        Self::create(limit, Some(permit.clone()))
    }

    // If this fails, dropping the account returns its limit to the permit.
    fn create(limit: u64, permit: Option<Arc<SpawnPermit>>) -> Result<Arc<Self>, Error> {
        let used = AtomicU64::new(0);
        Arc::try_new(Self {
            limit,
            used,
            permit,
            ended: AtomicBool::new(false),
            returned: AtomicU64::new(0),
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn take(&self, bytes: u64) -> Result<(), Error> {
        self.used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|&used| used <= self.limit)
            })
            .map(|_| ())
            .map_err(|_| {
                if self.ended.load(Ordering::SeqCst) {
                    Error::BadState
                } else {
                    Error::Limit
                }
            })
    }

    // The process has ended. Others may still hold some of its objects, but what
    // is free goes back to the permit, now and whenever more becomes free.
    pub fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
        self.return_unused();
    }

    fn return_unused(&self) {
        let Some(permit) = &self.permit else { return };
        let claim = |used: u64| (used < self.limit).then_some(self.limit);
        let claimed = self
            .used
            .try_update(Ordering::SeqCst, Ordering::SeqCst, claim);
        if let Ok(used) = claimed {
            let unused = self.limit - used;
            self.returned.fetch_add(unused, Ordering::SeqCst);
            permit.budget.fetch_add(unused, Ordering::Relaxed);
        }
    }

    pub fn usage(&self) -> MemoryUse {
        let returned = self.returned.load(Ordering::SeqCst);
        let used = self.used.load(Ordering::SeqCst);
        MemoryUse {
            used: used.saturating_sub(returned),
            limit: self.limit,
        }
    }

    // For small costs of an operation that must not fail.
    pub fn force(&self, bytes: u64) {
        self.used.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn give_back(&self, bytes: u64) {
        let before = self.used.fetch_sub(bytes, Ordering::SeqCst);
        debug_assert!(before >= bytes, "more memory returned than taken");
        if self.ended.load(Ordering::SeqCst) {
            self.return_unused();
        }
    }

    pub fn charge(self: &Arc<Self>, bytes: u64) -> Result<Charge, Error> {
        self.take(bytes)?;
        Ok(Charge {
            account: self.clone(),
            bytes,
        })
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        let returned = self.returned.load(Ordering::SeqCst);
        debug_assert!(
            self.used.load(Ordering::SeqCst) == returned,
            "a charge was lost"
        );
        if let Some(permit) = &self.permit {
            permit
                .budget
                .fetch_add(self.limit - returned, Ordering::Relaxed);
        }
    }
}

pub struct Charge {
    account: Arc<Account>,
    bytes: u64,
}

impl Charge {
    pub fn grow(&mut self, bytes: u64) -> Result<(), Error> {
        self.account.take(bytes)?;
        self.bytes += bytes;
        Ok(())
    }

    pub fn force(&mut self, bytes: u64) {
        self.account.force(bytes);
        self.bytes += bytes;
    }

    pub fn shrink(&mut self, bytes: u64) {
        self.account.give_back(bytes);
        self.bytes -= bytes;
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.account.give_back(self.bytes);
    }
}
