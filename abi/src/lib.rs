#![no_std]

pub const VERSION: u64 = 1;
pub const PAGE_SIZE: u64 = 4096;
pub const USER_START: u64 = 0x1_0000;
pub const USER_END: u64 = 0x7fff_ffff_f000;

pub mod call {
    pub const ABI_VERSION: u64 = 16;
    pub const HANDLE_CLOSE: u64 = 17;
    pub const HANDLE_DUPLICATE: u64 = 18;
    pub const HANDLE_REVOKE: u64 = 19;
    pub const HANDLE_INSTALL: u64 = 20;
    pub const MEMORY_CREATE: u64 = 21;
    pub const MEMORY_MAP: u64 = 22;
    pub const MEMORY_UNMAP: u64 = 23;
    pub const PROCESS_CREATE: u64 = 24;
    pub const PROCESS_KILL: u64 = 25;
    pub const PROCESS_EXIT: u64 = 26;
    pub const PROCESS_STATUS: u64 = 27;
    pub const THREAD_CREATE: u64 = 28;
    pub const THREAD_START: u64 = 29;
    pub const THREAD_EXIT: u64 = 30;
    pub const THREAD_YIELD: u64 = 31;
    pub const OBJECT_WATCH: u64 = 32;
    pub const ENDPOINT_CREATE: u64 = 33;
    pub const IPC_CALL: u64 = 34;
    pub const IPC_RECEIVE: u64 = 35;
    pub const IPC_REPLY: u64 = 36;
    pub const NOTIFICATION_CREATE: u64 = 37;
    pub const NOTIFICATION_SIGNAL: u64 = 38;
    pub const NOTIFICATION_WAIT: u64 = 39;
    pub const CLOCK_NOW: u64 = 40;
    pub const DEBUG_WRITE: u64 = 41;
    pub const DEVICE_NEXT: u64 = 42;
    pub const DEVICE_OPEN: u64 = 43;
    pub const DEVICE_READ: u64 = 44;
    pub const DEVICE_MEMORY: u64 = 45;
    pub const DEVICE_START: u64 = 46;
    pub const DEVICE_BUFFER: u64 = 47;
    pub const DEVICE_INTERRUPT: u64 = 48;
    pub const INTERRUPT_CONFIRM: u64 = 49;
    pub const THREAD_SET_LOCAL: u64 = 50;
    pub const PROCESS_MEMORY: u64 = 51;
}

pub mod rights {
    pub const DUPLICATE: u64 = 1 << 0;
    pub const TRANSFER: u64 = 1 << 1;
    pub const READ: u64 = 1 << 8;
    pub const WRITE: u64 = 1 << 9;
    pub const EXECUTE: u64 = 1 << 10;
    pub const MANAGE: u64 = 1 << 11;
    pub const TERMINATE: u64 = 1 << 12;
    pub const WATCH: u64 = 1 << 13;
    pub const START: u64 = 1 << 14;
    pub const SEND: u64 = 1 << 15;
    pub const RECEIVE: u64 = 1 << 16;
    pub const SIGNAL: u64 = 1 << 17;
    pub const WAIT: u64 = 1 << 18;
    pub const CREATE: u64 = 1 << 19;
}

// Flags for MEMORY_CREATE.
pub mod memory {
    // Handles can be moved to other processes, but pages can never be executed.
    pub const SHAREABLE: u64 = 1 << 0;
}

pub mod state {
    pub const RUNNING: u32 = 0;
    pub const EXITED: u32 = 1;
    pub const FAULTED: u32 = 2;
    pub const KILLED: u32 = 3;
}

#[repr(i64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidArgument = -1,
    BadHandle = -2,
    WrongType = -3,
    AccessDenied = -4,
    NoMemory = -5,
    Limit = -6,
    TimedOut = -7,
    WouldBlock = -8,
    PeerClosed = -9,
    BadAddress = -10,
    BadState = -11,
    AlreadyMapped = -12,
    NotSupported = -13,
}

impl Error {
    pub fn from_status(status: i64) -> Self {
        match status {
            -1 => Self::InvalidArgument,
            -2 => Self::BadHandle,
            -3 => Self::WrongType,
            -4 => Self::AccessDenied,
            -5 => Self::NoMemory,
            -6 => Self::Limit,
            -7 => Self::TimedOut,
            -8 => Self::WouldBlock,
            -9 => Self::PeerClosed,
            -10 => Self::BadAddress,
            -11 => Self::BadState,
            -12 => Self::AlreadyMapped,
            _ => Self::NotSupported,
        }
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle(pub u64);

impl Handle {
    pub const INVALID: Self = Self(0);
    pub const SELF_PROCESS: Self = Self(u64::MAX);
}

pub const MESSAGE_BYTES: usize = 64;
pub const MESSAGE_HANDLES: usize = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Message {
    pub data: [u8; MESSAGE_BYTES],
    pub handles: [Handle; MESSAGE_HANDLES],
    pub badge: u64,
    pub reply: Handle,
}

impl Message {
    pub const EMPTY: Self = Self {
        data: [0; MESSAGE_BYTES],
        handles: [Handle::INVALID; MESSAGE_HANDLES],
        badge: 0,
        reply: Handle::INVALID,
    };
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessStatus {
    pub state: u32,
    pub code: u32,
}

// The budget of a process, in bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryUse {
    pub used: u64,
    pub limit: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BootModule {
    pub memory: Handle,
    pub size: u64,
    pub name: [u8; 32],
}

pub const BOOT_MAGIC: u64 = u64::from_le_bytes(*b"KELVOS\0\0");
pub const BOOT_MODULES: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BootInfo {
    pub magic: u64,
    pub abi_version: u32,
    pub size: u32,
    pub spawn_permit: Handle,
    pub module_count: u32,
    pub reserved: u32,
    pub modules: [BootModule; BOOT_MODULES],
    // Later fields are present only if `size` covers them.
    pub device_permit: Handle,
}

// The result of DEVICE_NEXT when there are no more devices.
pub const NO_DEVICE: u64 = u64::MAX;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    // PCI bus, device and function.
    pub address: u32,
    // PCI class, subclass and programming interface.
    pub class: u32,
    pub vendor: u16,
    pub device: u16,
    pub reserved: u32,
}

const _: () = {
    assert!(size_of::<Message>() == 112);
    assert!(size_of::<ProcessStatus>() == 8);
    assert!(size_of::<MemoryUse>() == 16);
    assert!(size_of::<BootModule>() == 48);
    assert!(size_of::<BootInfo>() == 808);
    assert!(size_of::<DeviceInfo>() == 16);
};
