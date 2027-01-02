use alloc::{sync::Arc, vec::Vec};
use core::{
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

use kelvos_abi::{DeviceInfo, Error};

use crate::{
    arch,
    interrupt::{Entry, Interrupt},
    memory::{
        PAGE_SIZE,
        account::{Account, Charge},
        direct, frames, heap,
        object::MemoryObject,
        try_map_device,
    },
    notification::Notification,
    scheduler,
    sync::{Guard, Lock, Rank},
};

// An address is the bus, device and function number of PCI.
const ADDRESSES: u64 = 1 << 16;
const FUNCTIONS: u64 = 8;
const CONFIG_SIZE: u64 = 256;

const IDENTITY: u64 = 0x00;
const COMMAND: u64 = 0x04;
const CLASS: u64 = 0x08;
const HEADER: u64 = 0x0c;
const AREAS: u64 = 0x10;
const CAPABILITIES: u64 = 0x34;

// Bits of COMMAND, with the status in the upper half.
const USE_MEMORY: u32 = 1 << 1;
const REACH_MEMORY: u32 = 1 << 2;
const NO_PIN_INTERRUPTS: u32 = 1 << 10;
const HAS_CAPABILITIES: u32 = 1 << 20;

const LARGEST_BUFFER: u64 = PAGE_SIZE << frames::MAX_ORDER;
const STEP: u64 = 64;

const MSIX: u32 = 0x11;
const MSIX_ENTRY: u64 = 16;
const MSIX_ENABLE: u32 = 1 << 31;
const MSIX_MASK_ALL: u32 = 1 << 30;

const NO_DEVICE: u32 = 0xffff;
const BRIDGE: u32 = 0x06;

static CONFIG: Lock<()> = Lock::new(Rank::Config, ());
static OPEN: [AtomicU64; ADDRESSES as usize / 64] =
    [const { AtomicU64::new(0) }; ADDRESSES as usize / 64];

// The right to list and open devices.
pub struct DevicePermit;

pub struct Device {
    claim: Claim,
    areas: [Area; 6],
    interrupts: Option<InterruptTable>,
    state: Lock<State>,
    _charge: Charge,
}

struct State {
    running: bool,
    // The first entry of the interrupt table, once it is in use.
    entries: Option<u64>,
    buffers: Vec<Buffer>,
}

// Memory in one piece that the device may use. Dropping it frees the memory.
struct Buffer {
    start: u64,
    order: usize,
    // Nobody uses it any more, except perhaps the device.
    released: bool,
    _charge: Charge,
}

// Held by the memory object of a buffer.
pub struct BufferUse {
    device: Arc<Device>,
    pub start: u64,
}

// The device can reach memory until this is dropped.
pub struct Running {
    device: Arc<Device>,
    _charge: Charge,
}

// Registers in physical memory. An unused area has no size.
#[derive(Clone, Copy)]
struct Area {
    start: u64,
    size: u64,
}

// The part of an area that decides where interrupts go. Only the kernel uses it.
struct InterruptTable {
    // Of the capability in the configuration.
    place: u64,
    area: u64,
    offset: u64,
    count: u64,
}

// A device is open only once.
struct Claim {
    address: u64,
}

impl Claim {
    fn new(address: u64) -> Result<Self, Error> {
        let bit = 1 << (address % 64);
        let before = OPEN[address as usize / 64].fetch_or(bit, Ordering::Acquire);
        if before & bit != 0 {
            return Err(Error::BadState);
        }
        Ok(Self { address })
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let bit = 1 << (self.address % 64);
        OPEN[self.address as usize / 64].fetch_and(!bit, Ordering::Release);
    }
}

// The configuration of one device.
struct Config {
    address: u16,
    _guard: Guard<'static, ()>,
}

impl Config {
    fn lock(address: u64) -> Self {
        Self {
            address: address as u16,
            _guard: CONFIG.lock(),
        }
    }

    fn read(&self, offset: u64) -> u32 {
        arch::pci::read(self.address, offset as u8)
    }

    fn write(&self, offset: u64, value: u32) {
        arch::pci::write(self.address, offset as u8, value);
    }

    // The device shows the size of an area when all bits are written.
    fn measure(&self, offset: u64) -> u32 {
        let before = self.read(offset);
        self.write(offset, u32::MAX);
        let bits = self.read(offset);
        self.write(offset, before);
        bits
    }

    fn areas(&self) -> [Area; 6] {
        let mut areas = [Area { start: 0, size: 0 }; 6];
        let mut index = 0;
        while index < areas.len() {
            let offset = AREAS + index as u64 * 4;
            let low = self.read(offset);
            let is_port = low & 1 != 0;
            let is_wide = !is_port && low >> 1 & 3 == 2 && index + 1 < areas.len();
            let low_bits = self.measure(offset) & !0xf;
            let (high, high_bits) = if is_wide {
                (self.read(offset + 4), self.measure(offset + 4))
            } else {
                (0, u32::MAX)
            };
            if !is_port && (is_wide || low_bits != 0) {
                let bits = u64::from(high_bits) << 32 | u64::from(low_bits);
                areas[index] = Area {
                    start: u64::from(high) << 32 | u64::from(low & !0xf),
                    size: bits.wrapping_neg(),
                };
            }
            index += if is_wide { 2 } else { 1 };
        }
        areas
    }

    fn interrupt_table(&self) -> Option<InterruptTable> {
        if self.read(COMMAND) & HAS_CAPABILITIES == 0 {
            return None;
        }
        let mut place = u64::from(self.read(CAPABILITIES) & 0xfc);
        // A broken list could go around in circles.
        for _ in 0..48 {
            if !(0x40..=0xf4).contains(&place) {
                return None;
            }
            let header = self.read(place);
            if header & 0xff == MSIX {
                let table = self.read(place + 4);
                return Some(InterruptTable {
                    place,
                    area: u64::from(table & 7),
                    offset: u64::from(table & !7),
                    count: u64::from(header >> 16 & 0x7ff) + 1,
                });
            }
            place = u64::from(header >> 8 & 0xfc);
        }
        None
    }
}

impl InterruptTable {
    fn pages(&self) -> Range<u64> {
        let end = self.offset + self.count * MSIX_ENTRY;
        self.offset / PAGE_SIZE..end.div_ceil(PAGE_SIZE)
    }
}

fn config(address: u64, offset: u64) -> u32 {
    Config::lock(address).read(offset)
}

fn has_functions(address: u64) -> bool {
    config(address, HEADER) & 1 << 23 != 0
}

fn info(address: u64) -> Option<DeviceInfo> {
    let identity = config(address, IDENTITY);
    if identity & 0xffff == NO_DEVICE {
        return None;
    }
    Some(DeviceInfo {
        address: address as u32,
        class: config(address, CLASS) >> 8,
        vendor: identity as u16,
        device: (identity >> 16) as u16,
        reserved: 0,
    })
}

// The first device at this address or after it.
pub fn next(mut address: u64) -> Option<DeviceInfo> {
    while address < ADDRESSES && !scheduler::is_dying() {
        let function = address % FUNCTIONS;
        let first = address - function;
        if function != 0 && !(info(first).is_some() && has_functions(first)) {
            address = first + FUNCTIONS;
            continue;
        }
        let found = info(address);
        if found.is_some() {
            return found;
        }
        // Without function 0 there is no device.
        address += if function == 0 { FUNCTIONS } else { 1 };
        scheduler::let_others_run();
    }
    None
}

impl Device {
    pub fn open(account: &Arc<Account>, address: u64) -> Result<Arc<Self>, Error> {
        let found = next(address).filter(|found| u64::from(found.address) == address);
        let found = found.ok_or(Error::InvalidArgument)?;
        let kind = config(address, HEADER) >> 16 & 0x7f;
        if kind != 0 || found.class >> 16 == BRIDGE {
            return Err(Error::NotSupported);
        }
        let charge = account.charge(heap::arc_cost::<Self>())?;
        let claim = Claim::new(address)?;

        // The device must not use its areas while they are measured. It also
        // cannot reach memory or send pin interrupts after this.
        let config = Config::lock(address);
        config.write(COMMAND, NO_PIN_INTERRUPTS);
        let areas = config.areas();
        let interrupts = config.interrupt_table();
        config.write(COMMAND, NO_PIN_INTERRUPTS | USE_MEMORY);
        drop(config);

        Arc::try_new(Self {
            claim,
            areas,
            interrupts,
            state: Lock::new(
                Rank::Device,
                State {
                    running: false,
                    entries: None,
                    buffers: Vec::new(),
                },
            ),
            _charge: charge,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn registers(
        self: &Arc<Self>,
        account: &Arc<Account>,
        index: u64,
    ) -> Result<Arc<MemoryObject>, Error> {
        let Area { start, size } = self.area(index)?;
        // The rest of a page could belong to another device.
        if !(start | size).is_multiple_of(PAGE_SIZE) {
            return Err(Error::NotSupported);
        }
        let hidden = match &self.interrupts {
            Some(table) if table.area == index => table.pages(),
            _ => 0..0,
        };
        MemoryObject::registers(account, self, start, size, hidden)
    }

    fn area(&self, index: u64) -> Result<Area, Error> {
        let area = usize::try_from(index).ok().and_then(|i| self.areas.get(i));
        let area = *area
            .filter(|area| area.size != 0)
            .ok_or(Error::InvalidArgument)?;
        let end = area.start.checked_add(area.size);
        let end = end.ok_or(Error::NotSupported)?;
        if area.start == 0 || frames::contains_ram(area.start, end) {
            return Err(Error::NotSupported);
        }
        Ok(area)
    }

    pub fn interrupt(
        self: &Arc<Self>,
        account: &Arc<Account>,
        index: u64,
        notification: Arc<Notification>,
        bits: u64,
    ) -> Result<Arc<Interrupt>, Error> {
        let table = self.interrupts.as_ref().ok_or(Error::NotSupported)?;
        if index >= table.count {
            return Err(Error::InvalidArgument);
        }
        let mut state = self.state.lock();
        let entries = match state.entries {
            Some(entries) => entries,
            None => self.prepare_interrupts(table)?,
        };
        state.entries = Some(entries);
        let entry = Entry(entries + index * MSIX_ENTRY);
        Interrupt::new(account, self, entry, notification, bits)
    }

    fn prepare_interrupts(&self, table: &InterruptTable) -> Result<u64, Error> {
        let Area { start, size } = self.area(table.area)?;
        let bytes = table.count * MSIX_ENTRY;
        if table.offset + bytes > size {
            return Err(Error::NotSupported);
        }
        let first = start + table.offset;
        let entries = try_map_device(first)? as u64;
        for page in (first / PAGE_SIZE + 1)..(first + bytes).div_ceil(PAGE_SIZE) {
            try_map_device(page * PAGE_SIZE)?;
        }
        for index in 0..table.count {
            Entry(entries + index * MSIX_ENTRY).mask();
        }
        let config = Config::lock(self.claim.address);
        let control = config.read(table.place) & !MSIX_MASK_ALL;
        config.write(table.place, control | MSIX_ENABLE);
        Ok(entries)
    }

    pub fn start(self: &Arc<Self>, account: &Arc<Account>) -> Result<Arc<Running>, Error> {
        let charge = account.charge(heap::arc_cost::<Running>())?;
        let mut state = self.state.lock();
        if state.running {
            return Err(Error::BadState);
        }
        state.running = true;
        self.set_command(REACH_MEMORY);
        drop(state);
        // If this fails, dropping the value stops the device again.
        Arc::try_new(Running {
            device: self.clone(),
            _charge: charge,
        })
        .map_err(|_| Error::NoMemory)
    }

    fn stop(&self) {
        let mut state = self.state.lock();
        self.set_command(0);
        state.running = false;
        state.buffers.retain(|buffer| !buffer.released);
    }

    fn set_command(&self, more: u32) {
        let config = Config::lock(self.claim.address);
        config.write(COMMAND, NO_PIN_INTERRUPTS | USE_MEMORY | more);
        // The answer comes after everything that the device wrote before.
        config.read(COMMAND);
    }

    // Returns the memory and its physical address.
    pub fn buffer(
        self: &Arc<Self>,
        account: &Arc<Account>,
        size: u64,
    ) -> Result<(Arc<MemoryObject>, u64), Error> {
        if size == 0 || !size.is_multiple_of(PAGE_SIZE) || size > LARGEST_BUFFER {
            return Err(Error::InvalidArgument);
        }
        let order = (size / PAGE_SIZE).next_power_of_two().ilog2() as usize;
        let place = heap::cost(4 * size_of::<Buffer>());
        let charge = account.charge((PAGE_SIZE << order) + place)?;
        let start = frames::allocate(order).ok_or(Error::NoMemory)?;
        let buffer = Buffer {
            start,
            order,
            released: false,
            _charge: charge,
        };
        for index in 0..1 << order {
            unsafe { direct::<u8>(start + index * PAGE_SIZE).write_bytes(0, PAGE_SIZE as usize) };
            if index % STEP == STEP - 1 {
                scheduler::let_others_run();
            }
        }

        let mut state = self.state.lock();
        state.buffers.try_reserve(1).map_err(|_| Error::NoMemory)?;
        state.buffers.push(buffer);
        drop(state);
        let buffer = BufferUse {
            device: self.clone(),
            start,
        };
        Ok((MemoryObject::buffer(account, buffer, size)?, start))
    }

    pub fn read(&self, offset: u64, width: u64) -> Result<u64, Error> {
        let mask = match width {
            1 => 0xff,
            2 => 0xffff,
            4 => 0xffff_ffff,
            _ => return Err(Error::InvalidArgument),
        };
        if offset >= CONFIG_SIZE || !offset.is_multiple_of(width) {
            return Err(Error::InvalidArgument);
        }
        let value = u64::from(config(self.claim.address, offset));
        Ok((value >> (offset % 4 * 8)) & mask)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.device.stop();
    }
}

impl Drop for BufferUse {
    fn drop(&mut self) {
        let mut state = self.device.state.lock();
        let running = state.running;
        let this = |buffer: &Buffer| buffer.start == self.start;
        let index = state.buffers.iter().position(this);
        let index = index.expect("the device does not know its buffer");
        if running {
            state.buffers[index].released = true;
        } else {
            state.buffers.swap_remove(index);
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        frames::free(self.start, self.order);
    }
}
