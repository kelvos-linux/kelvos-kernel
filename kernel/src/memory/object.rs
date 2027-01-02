use alloc::{sync::Arc, vec::Vec};

use kelvos_abi::Error;

use super::{
    PAGE_SIZE,
    account::{Account, Charge},
    direct, frames, heap,
};
use crate::scheduler;

const STEP: usize = 64;

pub struct MemoryObject {
    pub shareable: bool,
    frames: Vec<u64>,
    _charge: Charge,
}

impl MemoryObject {
    pub fn new(account: &Arc<Account>, size: u64) -> Result<Arc<Self>, Error> {
        Self::create(account, size, false)
    }

    pub fn create(account: &Arc<Account>, size: u64, shareable: bool) -> Result<Arc<Self>, Error> {
        if size == 0 || !size.is_multiple_of(PAGE_SIZE) {
            return Err(Error::InvalidArgument);
        }
        let count = size / PAGE_SIZE;
        let list = heap::cost(count as usize * size_of::<u64>()) + heap::arc_cost::<Self>();
        let bytes = size.checked_add(list).ok_or(Error::Limit)?;
        let mut object = Self {
            _charge: account.charge(bytes)?,
            shareable,
            frames: Vec::new(),
        };
        object
            .frames
            .try_reserve_exact(count as usize)
            .map_err(|_| Error::NoMemory)?;
        for index in 0..count as usize {
            if index % STEP == STEP - 1 {
                scheduler::let_others_run();
                if scheduler::is_dying() {
                    return Err(Error::BadState);
                }
            }
            let frame = frames::allocate_zeroed().ok_or(Error::NoMemory)?;
            object.frames.push(frame);
        }
        Arc::try_new(object).map_err(|_| Error::NoMemory)
    }

    pub fn size(&self) -> u64 {
        self.frames.len() as u64 * PAGE_SIZE
    }

    pub fn write(&self, offset: u64, data: &[u8]) {
        let page = PAGE_SIZE as usize;
        for (index, chunk) in data.chunks(page).enumerate() {
            let frame = self.frame(offset + (index * page) as u64);
            unsafe { direct::<u8>(frame).copy_from_nonoverlapping(chunk.as_ptr(), chunk.len()) };
        }
    }

    pub fn frames(&self, offset: u64, size: u64) -> &[u64] {
        &self.frames[(offset / PAGE_SIZE) as usize..][..(size / PAGE_SIZE) as usize]
    }

    pub fn frame(&self, offset: u64) -> u64 {
        self.frames[(offset / PAGE_SIZE) as usize]
    }
}

impl Drop for MemoryObject {
    fn drop(&mut self) {
        for step in self.frames.chunks(STEP) {
            for &frame in step {
                frames::free(frame, 0);
            }
            if step.len() == STEP {
                scheduler::let_others_run();
            }
        }
    }
}
