use core::sync::atomic::Ordering;

use kelvos_abi::{
    DeviceInfo, Error, Handle, NO_DEVICE, USER_END, VERSION, call, memory, rights, state,
};

use crate::{
    arch,
    device::{self, Device, DevicePermit},
    handles::{Kind, Object},
    interrupt::Interrupt,
    ipc::{self, Endpoint},
    lease::Lease,
    memory::{
        account::{Account, SpawnPermit},
        object::MemoryObject,
    },
    notification::Notification,
    process::{self, Process},
    scheduler,
    thread::{HIGHEST, Thread},
    tree,
};

#[cfg(any(debug_assertions, feature = "debug-write"))]
const LONGEST_TEXT: u64 = 4096;

pub fn handle(number: u64, arguments: [u64; 6]) -> (i64, u64) {
    match dispatch(number, arguments) {
        Ok(value) => (0, value),
        Err(error) => (error as i64, 0),
    }
}

fn dispatch(number: u64, arguments: [u64; 6]) -> Result<u64, Error> {
    let [a, b, c, ..] = arguments;
    match number {
        call::ABI_VERSION => Ok(VERSION),
        call::HANDLE_CLOSE => process::current().close(a).map(|()| 0),
        call::HANDLE_DUPLICATE => handle_duplicate(a, b, c),
        call::HANDLE_REVOKE => {
            let source = process::current().source(a)?;
            if !source.object.can_be_revoked() {
                return Err(Error::WrongType);
            }
            tree::revoke(&source.node);
            Ok(0)
        }
        call::HANDLE_INSTALL => handle_install(a, b, c),
        call::MEMORY_CREATE => memory_create(a, b),
        call::MEMORY_MAP => memory_map(arguments),
        call::MEMORY_UNMAP => {
            let target = process::current().find_process(a, rights::MANAGE)?;
            target.space.unmap(b, c).map(|()| 0)
        }
        call::PROCESS_CREATE => process_create(arguments),
        call::PROCESS_KILL => {
            let target = process::current().find_process(a, rights::TERMINATE)?;
            target.end(state::KILLED, 0);
            Ok(0)
        }
        call::PROCESS_EXIT => {
            let code = u32::try_from(a).map_err(|_| Error::InvalidArgument)?;
            process::current().end(state::EXITED, code);
            Ok(0)
        }
        call::PROCESS_STATUS => process_status(a, b),
        call::THREAD_CREATE => thread_create(arguments),
        call::THREAD_START => {
            let thread = process::current().find::<Thread>(a, rights::START)?;
            process::of_thread(&thread)
                .start_thread(&thread)
                .map(|()| 0)
        }
        call::THREAD_EXIT => scheduler::exit(),
        call::THREAD_YIELD => {
            scheduler::yield_now();
            Ok(0)
        }
        call::OBJECT_WATCH => object_watch(a, b, c),
        call::ENDPOINT_CREATE => {
            no_flags(a)?;
            let process = process::current();
            let endpoint = Endpoint::new(&process.account)?;
            process.insert_all_rights(Object::Endpoint(endpoint))
        }
        call::IPC_CALL => ipc::call(&process::current(), a, b, c),
        call::IPC_RECEIVE => ipc::receive(&process::current(), a, b, c),
        call::IPC_REPLY => ipc::reply(&process::current(), a, b),
        call::NOTIFICATION_CREATE => {
            no_flags(a)?;
            let process = process::current();
            let notification = Notification::new(&process.account)?;
            process.insert_all_rights(Object::Notification(notification))
        }
        call::NOTIFICATION_SIGNAL => {
            some_bits(b)?;
            let process = process::current();
            process.find::<Notification>(a, rights::SIGNAL)?.signal(b);
            Ok(0)
        }
        call::NOTIFICATION_WAIT => {
            some_bits(b)?;
            let process = process::current();
            process.find::<Notification>(a, rights::WAIT)?.wait(b, c)
        }
        call::CLOCK_NOW => Ok(arch::now()),
        #[cfg(any(debug_assertions, feature = "debug-write"))]
        call::DEBUG_WRITE => debug_write(a, b),
        call::DEVICE_NEXT => device_next(a, b, c),
        call::THREAD_SET_LOCAL => thread_set_local(a),
        call::PROCESS_MEMORY => process_memory(a, b),
        call::DEVICE_OPEN => {
            let process = process::current();
            process.find::<DevicePermit>(a, rights::CREATE)?;
            let device = Device::open(&process.account, b)?;
            process.insert_all_rights(Object::Device(device))
        }
        call::DEVICE_READ => {
            let device = process::current().find::<Device>(a, rights::READ)?;
            device.read(b, c)
        }
        call::DEVICE_MEMORY => device_memory(a, b),
        call::DEVICE_START => device_start(a),
        call::DEVICE_BUFFER => device_buffer(a, b, c),
        call::DEVICE_INTERRUPT => device_interrupt(arguments),
        call::INTERRUPT_CONFIRM => {
            let process = process::current();
            process.find::<Interrupt>(a, rights::WAIT)?.confirm();
            Ok(0)
        }
        _ => Err(Error::NotSupported),
    }
}

fn no_flags(flags: u64) -> Result<(), Error> {
    if flags == 0 {
        Ok(())
    } else {
        Err(Error::InvalidArgument)
    }
}

fn some_bits(bits: u64) -> Result<(), Error> {
    if bits == 0 {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

fn priority(value: u64) -> Result<u8, Error> {
    if value > HIGHEST.into() {
        return Err(Error::InvalidArgument);
    }
    Ok(value as u8)
}

fn handle_duplicate(handle: u64, rights: u64, badge: u64) -> Result<u64, Error> {
    let process = process::current();
    let source = process.source(handle)?;
    source.need(rights::DUPLICATE)?;
    // Only endpoints have badges, and a badge never changes.
    let badge_fits = matches!(source.object, Object::Endpoint(_)) && source.badge == 0;
    if badge != 0 && !badge_fits {
        return Err(Error::InvalidArgument);
    }
    let mut copy = source.copy(&process.account, rights)?;
    copy.badge |= badge;
    process.insert_entry(copy)
}

fn handle_install(target: u64, handle: u64, rights: u64) -> Result<u64, Error> {
    let process = process::current();
    let target = process.find_process(target, rights::MANAGE)?;
    let source = process.source(handle)?;
    source.need(rights::DUPLICATE | rights::TRANSFER)?;
    if !target.may_hold(&source.object) {
        return Err(Error::BadState);
    }
    target.insert_entry(source.copy(&target.account, rights)?)
}

fn object_watch(object: u64, notification: u64, bits: u64) -> Result<u64, Error> {
    some_bits(bits)?;
    let process = process::current();
    let source = process.source(object)?;
    let watchers = match &source.object {
        Object::Process(target) => &target.watchers,
        Object::Thread(target) => &target.watchers,
        _ => return Err(Error::WrongType),
    };
    source.need(rights::WATCH)?;
    let notification = process.find::<Notification>(notification, rights::SIGNAL)?;
    watchers.add(&process.account, notification, bits)?;
    Ok(0)
}

fn memory_create(size: u64, flags: u64) -> Result<u64, Error> {
    no_flags(flags & !memory::SHAREABLE)?;
    let shareable = flags & memory::SHAREABLE != 0;
    let process = process::current();
    let memory = MemoryObject::create(&process.account, size, shareable)?;
    if shareable {
        process.insert_below(&process.origin, Object::Memory(memory))
    } else {
        process.insert_all_rights(Object::Memory(memory))
    }
}

fn memory_map([target, memory, offset, address, size, access]: [u64; 6]) -> Result<u64, Error> {
    let process = process::current();
    let target = process.find_process(target, rights::MANAGE)?;
    if access & !(rights::READ | rights::WRITE | rights::EXECUTE) != 0 {
        return Err(Error::InvalidArgument);
    }
    let source = process.source(memory)?;
    let memory = MemoryObject::of(&source.object).ok_or(Error::WrongType)?;
    source.need(access)?;
    let space = &target.space;
    let lease = if memory.shareable {
        Some(Lease::new(space, &source.node)?)
    } else {
        None
    };
    space.map_leased(memory, lease, offset, address, size, access)?;
    Ok(0)
}

fn process_create([permit, limit, max_priority, flags, ..]: [u64; 6]) -> Result<u64, Error> {
    no_flags(flags)?;
    let max_priority = priority(max_priority)?;
    let process = process::current();
    let permit = process.find::<SpawnPermit>(permit, rights::CREATE)?;
    if max_priority > process.max_priority {
        return Err(Error::AccessDenied);
    }
    let account = Account::from_permit(&permit, limit)?;
    let new = Process::new(account, max_priority)?;
    process.insert_all_rights(Object::Process(new))
}

fn device_next(permit: u64, start: u64, out: u64) -> Result<u64, Error> {
    process::current().find::<DevicePermit>(permit, rights::READ)?;
    let Some(info) = device::next(start) else {
        return Ok(NO_DEVICE);
    };
    let bytes =
        unsafe { core::slice::from_raw_parts((&raw const info).cast(), size_of::<DeviceInfo>()) };
    arch::copy_to_user(out, bytes)?;
    Ok(info.address.into())
}

fn device_memory(device: u64, area: u64) -> Result<u64, Error> {
    let process = process::current();
    let source = process.source(device)?;
    let device = Device::of(&source.object).ok_or(Error::WrongType)?;
    source.need(rights::START)?;
    let memory = device.registers(&process.account, area)?;
    process.insert_below(&source.node, Object::Memory(memory))
}

// The device stops when the new handle is closed.
fn device_start(device: u64) -> Result<u64, Error> {
    let process = process::current();
    let source = process.source(device)?;
    let device = Device::of(&source.object).ok_or(Error::WrongType)?;
    source.need(rights::START)?;
    let running = device.start(&process.account)?;
    process.insert_below(&source.node, Object::Running(running))
}

fn device_buffer(device: u64, size: u64, out: u64) -> Result<u64, Error> {
    let process = process::current();
    let source = process.source(device)?;
    let device = Device::of(&source.object).ok_or(Error::WrongType)?;
    source.need(rights::START)?;
    let (memory, address) = device.buffer(&process.account, size)?;
    arch::copy_to_user(out, &address.to_le_bytes())?;
    process.insert_below(&source.node, Object::Memory(memory))
}

fn device_interrupt([device, index, notification, bits, ..]: [u64; 6]) -> Result<u64, Error> {
    some_bits(bits)?;
    let process = process::current();
    let source = process.source(device)?;
    let device = Device::of(&source.object).ok_or(Error::WrongType)?;
    source.need(rights::START)?;
    let notification = process.find::<Notification>(notification, rights::SIGNAL)?;
    let interrupt = device.interrupt(&process.account, index, notification, bits)?;
    process.insert_below(&source.node, Object::Interrupt(interrupt))
}

fn process_status(target: u64, out: u64) -> Result<u64, Error> {
    let target = process::current().find_process(target, rights::WATCH)?;
    let status = target.status();
    let mut bytes = [0; 8];
    bytes[..4].copy_from_slice(&status.state.to_le_bytes());
    bytes[4..].copy_from_slice(&status.code.to_le_bytes());
    arch::copy_to_user(out, &bytes)?;
    Ok(0)
}

fn process_memory(target: u64, out: u64) -> Result<u64, Error> {
    // A process may always look at itself.
    let target = if target == Handle::SELF_PROCESS.0 {
        process::current()
    } else {
        process::current().find_process(target, rights::WATCH)?
    };
    let usage = target.account.usage();
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&usage.used.to_le_bytes());
    bytes[8..].copy_from_slice(&usage.limit.to_le_bytes());
    arch::copy_to_user(out, &bytes)?;
    Ok(0)
}

fn thread_set_local(address: u64) -> Result<u64, Error> {
    if address > USER_END {
        return Err(Error::InvalidArgument);
    }
    // Interrupts are off, so the thread cannot change its CPU in between.
    scheduler::current().local.store(address, Ordering::Relaxed);
    arch::set_local(address);
    Ok(0)
}

fn thread_create([target, entry, stack, argument, level, flags]: [u64; 6]) -> Result<u64, Error> {
    no_flags(flags)?;
    let level = priority(level)?;
    let process = process::current();
    let target = process.find_process(target, rights::MANAGE)?;
    if level > target.max_priority {
        return Err(Error::AccessDenied);
    }
    let thread = target.create_thread(entry, stack, argument, level)?;
    process.insert_all_rights(Object::Thread(thread))
}

#[cfg(any(debug_assertions, feature = "debug-write"))]
fn debug_write(address: u64, length: u64) -> Result<u64, Error> {
    if length > LONGEST_TEXT {
        return Err(Error::InvalidArgument);
    }
    let mut buffer = [0; 128];
    for offset in (0..length).step_by(buffer.len()) {
        let size = buffer.len().min((length - offset) as usize);
        arch::copy_from_user(&mut buffer[..size], address + offset)?;
        crate::log::write_bytes(&buffer[..size]);
        scheduler::let_others_run();
    }
    Ok(0)
}
