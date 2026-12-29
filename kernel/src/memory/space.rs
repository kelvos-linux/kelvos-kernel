use alloc::{sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};

use kelvos_abi::{Error, USER_END, USER_START, rights};

use super::{
    PAGE_SIZE,
    account::Account,
    frames,
    object::MemoryObject,
    tables::{self, NO_EXECUTE, WRITE},
};
use crate::{
    arch,
    sync::{Guard, Lock, Rank},
};

const REGION_COST: u64 = size_of::<Region>() as u64 * 2;

pub struct AddressSpace {
    account: Arc<Account>,
    root: u64,
    cpus: AtomicU64,
    layout: Lock<Layout>,
}

struct Layout {
    regions: Vec<Region>,
    // Unmaps that are removing page tables.
    removing: usize,
    closed: bool,
}

struct Region {
    start: u64,
    end: u64,
    offset: u64,
    memory: Arc<MemoryObject>,
    leaving: bool,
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
            leaving: region.leaving,
        };
        region.end = address;
        regions.push(second);
    }
}

impl AddressSpace {
    pub fn new(account: &Arc<Account>) -> Result<Arc<Self>, Error> {
        account.take(PAGE_SIZE)?;
        let Some(root) = tables::new_user_root() else {
            account.give_back(PAGE_SIZE);
            return Err(Error::NoMemory);
        };
        Arc::try_new(Self {
            account: account.clone(),
            root,
            cpus: AtomicU64::new(0),
            layout: Lock::new(
                Rank::Space,
                Layout {
                    regions: Vec::new(),
                    removing: 0,
                    closed: false,
                },
            ),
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
        let end = check_range(address, size)?;
        let flags = page_flags(protection)?;
        let last = offset.checked_add(size).ok_or(Error::InvalidArgument)?;
        if !offset.is_multiple_of(PAGE_SIZE) || last > memory.size() {
            return Err(Error::InvalidArgument);
        }

        let mut layout = self.lock_for_map();
        if layout.closed {
            return Err(Error::BadState);
        }
        let regions = &mut layout.regions;
        if regions.iter().any(|r| address < r.end && r.start < end) {
            return Err(Error::AlreadyMapped);
        }
        regions.try_reserve(1).map_err(|_| Error::NoMemory)?;
        let mut unused = Vec::new();
        unused
            .try_reserve(tables::most_tables(address, end))
            .map_err(|_| Error::NoMemory)?;
        self.account.take(REGION_COST)?;
        let prepared = tables::prepare_user(self.root, address, end, &mut || self.new_table());
        if let Err(error) = prepared {
            self.account.give_back(REGION_COST);
            self.detach(layout, address, end, unused);
            return Err(error);
        }
        for page in (0..size).step_by(PAGE_SIZE as usize) {
            let frame = memory.frame(offset + page);
            tables::map_user(self.root, address + page, frame, flags);
        }
        regions.push(Region {
            start: address,
            end,
            offset,
            memory: memory.clone(),
            leaving: false,
        });
        Ok(())
    }

    pub fn unmap(&self, address: u64, size: u64) -> Result<(), Error> {
        let end = check_range(address, size)?;
        let within = |region: &Region| region.start < end && address < region.end;

        let mut layout = self.layout.lock();
        let regions = &mut layout.regions;
        let covered: u64 = regions
            .iter()
            .filter(|region| within(region) && !region.leaving)
            .map(|region| region.end.min(end) - region.start.max(address))
            .sum();
        if covered != size {
            return Err(Error::InvalidArgument);
        }
        regions.try_reserve(2).map_err(|_| Error::NoMemory)?;
        let mut unused = Vec::new();
        unused
            .try_reserve(tables::most_tables(address, end))
            .map_err(|_| Error::NoMemory)?;
        let mut ended = Vec::new();
        ended
            .try_reserve(regions.iter().filter(|region| within(region)).count())
            .map_err(|_| Error::NoMemory)?;
        let before = regions.len();
        split(regions, address);
        split(regions, end);
        self.account
            .force((regions.len() - before) as u64 * REGION_COST);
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
        self.account.give_back(ended.len() as u64 * REGION_COST);
        Ok(())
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
            self.account.give_back(REGION_COST);
            layout = self.layout.lock();
        }
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        self.close();
        frames::free(self.root, 0);
        self.account.give_back(PAGE_SIZE);
    }
}
