use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};

use kelvos_abi::Error;

use crate::{
    arch,
    device::Device,
    memory::{
        account::{Account, Charge},
        heap,
    },
    notification::Notification,
    scheduler,
    sync::{Lock, Rank},
};

const COUNT: usize = arch::apic::DEVICE_COUNT;

// Device interrupts by vector. An interrupt arrives only while no lock is held.
static LINES: [Lock<Option<Line>>; COUNT] = [const { Lock::new(Rank::Line, None) }; COUNT];
static NEXT_CPU: AtomicUsize = AtomicUsize::new(0);

struct Line {
    entry: Entry,
    notification: Arc<Notification>,
    bits: u64,
}

// One entry of an MSI-X table, mapped for the kernel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Entry(pub u64);

impl Entry {
    const MASK: u64 = 12;

    fn write(self, offset: u64, value: u32) {
        unsafe { ((self.0 + offset) as *mut u32).write_volatile(value) };
    }

    pub fn mask(self) {
        self.write(Self::MASK, 1);
    }

    fn unmask(self) {
        self.write(Self::MASK, 0);
    }

    fn set_target(self, cpu: usize, line: usize) {
        let (address, data) = arch::apic::device_message(cpu, line);
        self.write(0, address);
        self.write(4, 0);
        self.write(8, data);
    }
}

// Dropping it ends the interrupt.
pub struct Interrupt {
    line: usize,
    entry: Entry,
    _device: Arc<Device>,
    _charge: Charge,
}

impl Interrupt {
    // The caller keeps others from using the same device meanwhile.
    pub fn new(
        account: &Arc<Account>,
        device: &Arc<Device>,
        entry: Entry,
        notification: Arc<Notification>,
        bits: u64,
    ) -> Result<Arc<Self>, Error> {
        let uses_entry = |line: &Option<Line>| line.as_ref().is_some_and(|l| l.entry == entry);
        if LINES.iter().any(|line| uses_entry(&line.lock())) {
            return Err(Error::BadState);
        }
        let charge = account.charge(heap::arc_cost::<Self>())?;
        let mut new = Some(Line {
            entry,
            notification,
            bits,
        });
        let line = LINES.iter().position(|line| {
            let mut line = line.lock();
            if line.is_none() {
                *line = new.take();
                return true;
            }
            false
        });
        let line = line.ok_or(Error::Limit)?;

        let cpus = || scheduler::online().filter(|&cpu| arch::apic::can_serve_devices(cpu));
        let turn = NEXT_CPU.fetch_add(1, Ordering::Relaxed) % cpus().count().max(1);
        entry.set_target(cpus().nth(turn).unwrap_or(0), line);
        entry.unmask();
        // If this fails, dropping the value frees the line again.
        Arc::try_new(Self {
            line,
            entry,
            _device: device.clone(),
            _charge: charge,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn confirm(&self) {
        self.entry.unmask();
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        self.entry.mask();
        let line = LINES[self.line].lock().take();
        drop(line);
    }
}

// The next interrupt comes only after `confirm`, so a device cannot keep a CPU busy.
pub fn arrived(line: usize) {
    if let Some(line) = &*LINES[line].lock() {
        line.entry.mask();
        line.notification.signal(line.bits);
    }
}
