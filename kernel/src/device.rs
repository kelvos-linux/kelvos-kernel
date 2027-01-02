use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

use kelvos_abi::{DeviceInfo, Error};

use crate::{
    arch,
    memory::{
        account::{Account, Charge},
        heap,
    },
    scheduler,
    sync::{Lock, Rank},
};

// An address is the bus, device and function number of PCI.
const ADDRESSES: u64 = 1 << 16;
const FUNCTIONS: u64 = 8;
const CONFIG_SIZE: u64 = 256;

const IDENTITY: u64 = 0x00;
const CLASS: u64 = 0x08;
const HEADER: u64 = 0x0c;

const NO_DEVICE: u32 = 0xffff;
const BRIDGE: u32 = 0x06;

static CONFIG: Lock<()> = Lock::new(Rank::Config, ());
static OPEN: [AtomicU64; ADDRESSES as usize / 64] =
    [const { AtomicU64::new(0) }; ADDRESSES as usize / 64];

// The right to list and open devices.
pub struct DevicePermit;

pub struct Device {
    claim: Claim,
    _charge: Charge,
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

fn config(address: u64, offset: u64) -> u32 {
    let _guard = CONFIG.lock();
    arch::pci::read(address as u16, offset as u8)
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
        Arc::try_new(Self {
            claim: Claim::new(address)?,
            _charge: charge,
        })
        .map_err(|_| Error::NoMemory)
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
