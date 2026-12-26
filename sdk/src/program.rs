use kelvos_abi::{BootInfo, BootModule, Error, Handle, PAGE_SIZE, ProcessStatus, rights};
use kelvos_elf::Program;

use crate::calls;

const WINDOW: u64 = 0x2_0000_0000;
const FILES: u64 = 0x3_0000_0000;
const STACK_TOP: u64 = 0x7fff_0000_0000;
const STACK_SIZE: u64 = 64 * 1024;
const READ_WRITE: u64 = rights::READ | rights::WRITE;

pub struct Limits {
    pub memory: u64,
    pub max_priority: u8,
}

pub struct Loaded {
    pub process: Handle,
    pub entry: u64,
    pub stack: u64,
}

pub fn boot_info(argument: u64) -> &'static BootInfo {
    unsafe { &*(argument as *const BootInfo) }
}

pub fn module<'a>(info: &'a BootInfo, name: &str) -> Option<&'a BootModule> {
    let named = |module: &&BootModule| {
        let length = module.name.iter().position(|&b| b == 0).unwrap_or(32);
        &module.name[..length] == name.as_bytes()
    };
    info.modules[..info.module_count as usize]
        .iter()
        .find(named)
}

pub fn map_module(module: &BootModule) -> Result<&'static [u8], Error> {
    let size = module.size.next_multiple_of(PAGE_SIZE);
    calls::memory_map(
        Handle::SELF_PROCESS,
        module.memory,
        0,
        FILES,
        size,
        rights::READ,
    )?;
    Ok(unsafe { core::slice::from_raw_parts(FILES as *const u8, module.size as usize) })
}

pub fn unmap_module(module: &BootModule) -> Result<(), Error> {
    let size = module.size.next_multiple_of(PAGE_SIZE);
    calls::memory_unmap(Handle::SELF_PROCESS, FILES, size)
}

fn fill(memory: Handle, size: u64, data: &[u8]) -> Result<(), Error> {
    let own = Handle::SELF_PROCESS;
    calls::memory_map(own, memory, 0, WINDOW, size, READ_WRITE)?;
    unsafe { (WINDOW as *mut u8).copy_from_nonoverlapping(data.as_ptr(), data.len()) };
    calls::memory_unmap(own, WINDOW, size)
}

fn add(process: Handle, address: u64, size: u64, data: &[u8], access: u64) -> Result<(), Error> {
    let memory = calls::memory_create(size)?;
    let result = fill(memory, size, data)
        .and_then(|()| calls::memory_map(process, memory, 0, address, size, access));
    let _ = calls::handle_close(memory);
    result
}

pub fn load(permit: Handle, file: &[u8], limits: &Limits) -> Result<Loaded, Error> {
    let program = Program::parse(file).map_err(|_| Error::InvalidArgument)?;
    let process = calls::process_create(permit, limits.memory, limits.max_priority)?;
    let fill_process = || {
        for part in program.segments() {
            add(process, part.address, part.size, part.data, part.protection)?;
        }
        add(process, STACK_TOP - STACK_SIZE, STACK_SIZE, &[], READ_WRITE)
    };
    if let Err(error) = fill_process() {
        let _ = calls::handle_close(process);
        return Err(error);
    }
    Ok(Loaded {
        process,
        entry: program.entry,
        stack: STACK_TOP,
    })
}

impl Loaded {
    pub fn start(&self, argument: u64, priority: u8) -> Result<(), Error> {
        let thread =
            calls::thread_create(self.process, self.entry, self.stack, argument, priority)?;
        let started = calls::thread_start(thread);
        calls::handle_close(thread)?;
        started
    }
}

pub fn wait(process: Handle) -> Result<ProcessStatus, Error> {
    let ended = calls::notification_create()?;
    let waited = calls::object_watch(process, ended, 1)
        .and_then(|()| calls::notification_wait(ended, 1, u64::MAX));
    calls::handle_close(ended)?;
    waited?;
    calls::process_status(process)
}
