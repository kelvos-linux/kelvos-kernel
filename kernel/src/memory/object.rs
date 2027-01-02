use alloc::{sync::Arc, vec::Vec};
use core::ops::Range;

use kelvos_abi::Error;

use super::{
    PAGE_SIZE,
    account::{Account, Charge},
    direct, frames, heap,
};
use crate::{
    device::{BufferUse, Device},
    scheduler,
};

const STEP: usize = 64;

pub struct MemoryObject {
    pub shareable: bool,
    frames: Vec<u64>,
    backing: Backing,
    _charge: Charge,
}

enum Backing {
    // The frames belong to the object.
    Ram,
    Registers {
        // Shown instead of pages that a driver must not reach.
        hidden: Option<u64>,
        _device: Arc<Device>,
    },
    // The device decides when the frames are free.
    Buffer {
        _use: BufferUse,
    },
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
            backing: Backing::Ram,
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

    // `hidden` counts pages from the start.
    pub fn registers(
        account: &Arc<Account>,
        device: &Arc<Device>,
        start: u64,
        size: u64,
        hidden: Range<u64>,
    ) -> Result<Arc<Self>, Error> {
        let count = size / PAGE_SIZE;
        let list = heap::cost(count as usize * size_of::<u64>()) + heap::arc_cost::<Self>();
        let charge = account.charge(list + PAGE_SIZE)?;
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(count as usize)
            .map_err(|_| Error::NoMemory)?;
        let page = if hidden.is_empty() {
            None
        } else {
            Some(frames::allocate_zeroed().ok_or(Error::NoMemory)?)
        };
        frames.extend((0..count).map(|index| match page {
            Some(page) if hidden.contains(&index) => page,
            _ => start + index * PAGE_SIZE,
        }));
        Arc::try_new(Self {
            shareable: true,
            frames,
            backing: Backing::Registers {
                hidden: page,
                _device: device.clone(),
            },
            _charge: charge,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn buffer(
        account: &Arc<Account>,
        buffer: BufferUse,
        size: u64,
    ) -> Result<Arc<Self>, Error> {
        let count = size / PAGE_SIZE;
        let list = heap::cost(count as usize * size_of::<u64>()) + heap::arc_cost::<Self>();
        let charge = account.charge(list)?;
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(count as usize)
            .map_err(|_| Error::NoMemory)?;
        frames.extend((0..count).map(|index| buffer.start + index * PAGE_SIZE));
        Arc::try_new(Self {
            shareable: true,
            frames,
            backing: Backing::Buffer { _use: buffer },
            _charge: charge,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn is_registers(&self) -> bool {
        matches!(self.backing, Backing::Registers { .. })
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
        match &self.backing {
            Backing::Ram => {}
            Backing::Buffer { .. } => return,
            Backing::Registers { hidden, .. } => {
                if let Some(page) = *hidden {
                    frames::free(page, 0);
                }
                return;
            }
        }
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
