use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};

use kelvos_abi::{Error, USER_END, USER_START, rights};

use super::{
    PAGE_SIZE,
    account::{Account, Charge},
    frames, heap,
    object::MemoryObject,
    tables::{self, NO_EXECUTE, UNCACHED, WRITE},
};
use crate::{
    arch,
    lease::Lease,
    scheduler,
    sync::{Guard, Lock, Rank},
    tree::Node,
};

// Memory that is taken back with the lock held once.
const STEP: u64 = 4096 * PAGE_SIZE;

pub struct AddressSpace {
    pub account: Arc<Account>,
    root: u64,
    cpus: AtomicU64,
    layout: Lock<Layout>,
    _charge: Charge,
}

struct Layout {
    regions: Vec<Region>,
    // For the memory of the list, which never gets smaller.
    charge: Charge,
    // Unmaps that are removing page tables.
    removing: usize,
    closed: bool,
}

struct Region {
    start: u64,
    end: u64,
    offset: u64,
    // None once it was taken back. The pages then show the scratch page.
    memory: Option<Arc<MemoryObject>>,
    lease: Option<Arc<Lease>>,
    leaving: bool,
}

impl Layout {
    fn list_cost(room: usize) -> u64 {
        if room == 0 {
            return 0;
        }
        heap::cost(room * size_of::<Region>())
    }

    fn reserve(
        &mut self,
        count: usize,
        pay: fn(&mut Charge, u64) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (used, room) = (self.regions.len(), self.regions.capacity());
        if room - used >= count {
            return Ok(());
        }
        let new = (2 * room).max(8);
        let cost = Self::list_cost(new) - Self::list_cost(room);
        pay(&mut self.charge, cost)?;
        self.regions.try_reserve_exact(new - used).map_err(|_| {
            self.charge.shrink(cost);
            Error::NoMemory
        })
    }
}

fn check_range(address: u64, size: u64) -> Result<u64, Error> {
    let end = address.checked_add(size).ok_or(Error::InvalidArgument)?;
    let aligned = (address | size).is_multiple_of(PAGE_SIZE);
    if size == 0 || !aligned || address < USER_START || end > USER_END {
        return Err(Error::InvalidArgument);
    }
    Ok(end)
}

fn page_flags(protection: u64) -> Result<u64, Error> {
    match protection {
        rights::READ => Ok(NO_EXECUTE),
        p if p == rights::READ | rights::WRITE => Ok(NO_EXECUTE | WRITE),
        p if p == rights::READ | rights::EXECUTE => Ok(0),
        _ => Err(Error::InvalidArgument),
    }
}

fn split(regions: &mut Vec<Region>, address: u64) {
    let inside = |region: &&mut Region| region.start < address && address < region.end;
    if let Some(region) = regions.iter_mut().find(inside) {
        let second = Region {
            start: address,
            end: region.end,
            offset: region.offset + (address - region.start),
            memory: region.memory.clone(),
            lease: region.lease.clone(),
            leaving: region.leaving,
        };
        region.end = address;
        regions.push(second);
    }
}

impl AddressSpace {
    pub fn new(account: &Arc<Account>) -> Result<Arc<Self>, Error> {
        let charge = account.charge(PAGE_SIZE + heap::arc_cost::<Self>())?;
        let list = account.charge(0)?;
        let root = tables::new_user_root().ok_or(Error::NoMemory)?;
        Arc::try_new(Self {
            account: account.clone(),
            root,
            cpus: AtomicU64::new(0),
            layout: Lock::new(
                Rank::Space,
                Layout {
                    regions: Vec::new(),
                    charge: list,
                    removing: 0,
                    closed: false,
                },
            ),
            _charge: charge,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn enter(&self) {
        self.cpus.fetch_or(1 << arch::cpu_id(), Ordering::SeqCst);
        arch::load_page_table(self.root);
    }

    pub fn left(&self) {
        self.cpus
            .fetch_and(!(1 << arch::cpu_id()), Ordering::SeqCst);
    }

    // Other CPUs may still cache a removed table, so its slot cannot be filled yet.
    fn lock_for_map(&self) -> Guard<'_, Layout> {
        loop {
            let layout = self.layout.lock();
            if layout.removing == 0 {
                return layout;
            }
            drop(layout);
            arch::serve_flush();
            core::hint::spin_loop();
        }
    }

    pub fn map(
        &self,
        memory: &Arc<MemoryObject>,
        offset: u64,
        address: u64,
        size: u64,
        protection: u64,
    ) -> Result<(), Error> {
        self.map_leased(memory, None, offset, address, size, protection)
    }

    pub fn map_leased(
        &self,
        memory: &Arc<MemoryObject>,
        lease: Option<Arc<Lease>>,
        offset: u64,
        address: u64,
        size: u64,
        protection: u64,
    ) -> Result<(), Error> {
        let end = check_range(address, size)?;
        let mut flags = page_flags(protection)?;
        if memory.is_registers() {
            flags |= UNCACHED;
        }
        let last = offset.checked_add(size).ok_or(Error::InvalidArgument)?;
        if !offset.is_multiple_of(PAGE_SIZE) || last > memory.size() {
            return Err(Error::InvalidArgument);
        }

        let mut layout = self.lock_for_map();
        if layout.closed {
            return Err(Error::BadState);
        }
        // A later revoke waits for the lock, and finds the new region.
        if lease.as_ref().is_some_and(|lease| lease.node.is_revoked()) {
            return Err(Error::BadHandle);
        }
        let taken = |r: &Region| address < r.end && r.start < end;
        if layout.regions.iter().any(taken) {
            return Err(Error::AlreadyMapped);
        }
        layout.reserve(1, Charge::grow)?;
        let mut unused = Vec::new();
        unused
            .try_reserve(tables::most_tables(address, end))
            .map_err(|_| Error::NoMemory)?;
        let prepared = tables::prepare_user(self.root, address, end, &mut || self.new_table());
        if let Err(error) = prepared {
            self.detach(layout, address, end, unused);
            return Err(error);
        }
        tables::map_user(self.root, address, memory.frames(offset, size), flags);
        layout.regions.push(Region {
            start: address,
            end,
            offset,
            memory: Some(memory.clone()),
            lease,
            leaving: false,
        });
        Ok(())
    }

    pub fn unmap(&self, address: u64, size: u64) -> Result<(), Error> {
        let end = check_range(address, size)?;
        let within = |region: &Region| region.start < end && address < region.end;

        let mut layout = self.layout.lock();
        let covered: u64 = layout
            .regions
            .iter()
            .filter(|region| within(region) && !region.leaving)
            .map(|region| region.end.min(end) - region.start.max(address))
            .sum();
        if covered != size {
            return Err(Error::InvalidArgument);
        }
        // An unmap may split two regions, and must work when the budget is used up.
        layout.reserve(2, |charge, bytes| {
            charge.force(bytes);
            Ok(())
        })?;
        let regions = &mut layout.regions;
        let mut unused = Vec::new();
        unused
            .try_reserve(tables::most_tables(address, end))
            .map_err(|_| Error::NoMemory)?;
        let mut ended = Vec::new();
        ended
            .try_reserve(regions.iter().filter(|region| within(region)).count())
            .map_err(|_| Error::NoMemory)?;
        split(regions, address);
        split(regions, end);
        for region in regions.iter_mut().filter(|region| within(region)) {
            region.leaving = true;
        }
        self.detach(layout, address, end, unused);

        // Taken out together: once the lock is released, the range can be mapped again.
        let mut layout = self.layout.lock();
        while let Some(index) = layout.regions.iter().position(within) {
            ended.push(layout.regions.swap_remove(index));
        }
        drop(layout);
        Ok(())
    }

    // Afterwards no CPU reaches memory that was mapped with this node.
    pub fn take_back(&self, node: &Node) {
        loop {
            let mut memory = None;
            let mut size = 0;
            let mut layout = self.layout.lock();
            let closed = layout.closed;
            for region in &mut layout.regions {
                let Some(lease) = &region.lease else { continue };
                if !core::ptr::eq(&*lease.node, node) {
                    continue;
                }
                if size >= STEP {
                    break;
                }
                let Some(old) = region.memory.take() else {
                    continue;
                };
                // An unmap has already cleared the pages of a leaving region.
                if !closed && !region.leaving {
                    tables::redirect_user(self.root, region.start, region.end, lease.scratch);
                }
                size += region.end - region.start;
                memory = Some(old);
            }
            drop(layout);

            crate::sync::assert_unlocked();
            arch::flush_cpus(&self.cpus);
            drop(memory);
            if size < STEP {
                return;
            }
            scheduler::let_others_run();
        }
    }

    fn new_table(&self) -> Result<u64, Error> {
        self.account.take(PAGE_SIZE)?;
        frames::allocate_zeroed().ok_or_else(|| {
            self.account.give_back(PAGE_SIZE);
            Error::NoMemory
        })
    }

    fn detach(&self, mut layout: Guard<Layout>, start: u64, end: u64, mut unused: Vec<u64>) {
        tables::clear_user(self.root, start, end, &mut unused);
        layout.removing += usize::from(!unused.is_empty());
        drop(layout);

        crate::sync::assert_unlocked();
        arch::flush_cpus(&self.cpus);
        if !unused.is_empty() {
            self.layout.lock().removing -= 1;
        }
        for table in unused {
            frames::free(table, 0);
            self.account.give_back(PAGE_SIZE);
        }
    }
}

impl AddressSpace {
    pub fn close(&self) {
        debug_assert!(self.cpus.load(Ordering::Relaxed) == 0);
        let mut layout = self.layout.lock();
        layout.closed = true;
        let freed = tables::clear_all_user(self.root);
        self.account.give_back(freed * PAGE_SIZE);
        while let Some(index) = layout.regions.iter().position(|region| !region.leaving) {
            let region = layout.regions.swap_remove(index);
            drop(layout);
            drop(region);
            layout = self.layout.lock();
        }
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        self.close();
        frames::free(self.root, 0);
    }
}
