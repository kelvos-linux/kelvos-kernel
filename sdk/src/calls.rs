use core::arch::asm;

use kelvos_abi::{
    DeviceInfo, Error, Handle, MemoryUse, Message, NO_DEVICE, ProcessStatus, call, memory,
};

pub fn raw(number: u64, arguments: [u64; 6]) -> Result<u64, Error> {
    let status: i64;
    let value: u64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => status,
            in("rdi") arguments[0],
            in("rsi") arguments[1],
            inlateout("rdx") arguments[2] => value,
            in("r10") arguments[3],
            in("r8") arguments[4],
            in("r9") arguments[5],
            lateout("rcx") _,
            lateout("r11") _,
        );
    }
    if status == 0 {
        Ok(value)
    } else {
        Err(Error::from_status(status))
    }
}

pub fn abi_version() -> u64 {
    raw(call::ABI_VERSION, [0; 6]).unwrap_or(u64::MAX)
}

pub fn process_exit(code: u32) -> ! {
    let _ = raw(call::PROCESS_EXIT, [code.into(), 0, 0, 0, 0, 0]);
    unreachable!()
}

pub fn thread_exit() -> ! {
    let _ = raw(call::THREAD_EXIT, [0; 6]);
    unreachable!()
}

pub fn thread_yield() {
    let _ = raw(call::THREAD_YIELD, [0; 6]);
}

pub fn clock_now() -> u64 {
    raw(call::CLOCK_NOW, [0; 6]).unwrap_or(0)
}

pub fn debug_write(text: &[u8]) -> Result<(), Error> {
    let arguments = [text.as_ptr() as u64, text.len() as u64, 0, 0, 0, 0];
    raw(call::DEBUG_WRITE, arguments).map(|_| ())
}

pub fn handle_close(handle: Handle) -> Result<(), Error> {
    raw(call::HANDLE_CLOSE, [handle.0, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn handle_duplicate(handle: Handle, rights: u64, badge: u64) -> Result<Handle, Error> {
    raw(call::HANDLE_DUPLICATE, [handle.0, rights, badge, 0, 0, 0]).map(Handle)
}

pub fn handle_revoke(handle: Handle) -> Result<(), Error> {
    raw(call::HANDLE_REVOKE, [handle.0, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn handle_install(process: Handle, handle: Handle, rights: u64) -> Result<Handle, Error> {
    let arguments = [process.0, handle.0, rights, 0, 0, 0];
    raw(call::HANDLE_INSTALL, arguments).map(Handle)
}

pub fn memory_create(size: u64) -> Result<Handle, Error> {
    raw(call::MEMORY_CREATE, [size, 0, 0, 0, 0, 0]).map(Handle)
}

pub fn memory_create_shareable(size: u64) -> Result<Handle, Error> {
    raw(call::MEMORY_CREATE, [size, memory::SHAREABLE, 0, 0, 0, 0]).map(Handle)
}

pub fn memory_map(
    process: Handle,
    memory: Handle,
    offset: u64,
    address: u64,
    size: u64,
    protection: u64,
) -> Result<(), Error> {
    let arguments = [process.0, memory.0, offset, address, size, protection];
    raw(call::MEMORY_MAP, arguments).map(|_| ())
}

pub fn memory_unmap(process: Handle, address: u64, size: u64) -> Result<(), Error> {
    raw(call::MEMORY_UNMAP, [process.0, address, size, 0, 0, 0]).map(|_| ())
}

pub fn process_create(permit: Handle, limit: u64, max_priority: u8) -> Result<Handle, Error> {
    let arguments = [permit.0, limit, max_priority.into(), 0, 0, 0];
    raw(call::PROCESS_CREATE, arguments).map(Handle)
}

pub fn process_kill(process: Handle) -> Result<(), Error> {
    raw(call::PROCESS_KILL, [process.0, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn process_status(process: Handle) -> Result<ProcessStatus, Error> {
    let mut status = ProcessStatus { state: 0, code: 0 };
    let out = &raw mut status as u64;
    raw(call::PROCESS_STATUS, [process.0, out, 0, 0, 0, 0])?;
    Ok(unsafe { (&raw const status).read_volatile() })
}

pub fn thread_create(
    process: Handle,
    entry: u64,
    stack: u64,
    argument: u64,
    priority: u8,
) -> Result<Handle, Error> {
    let arguments = [process.0, entry, stack, argument, priority.into(), 0];
    raw(call::THREAD_CREATE, arguments).map(Handle)
}

pub fn thread_start(thread: Handle) -> Result<(), Error> {
    raw(call::THREAD_START, [thread.0, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn object_watch(object: Handle, notification: Handle, bits: u64) -> Result<(), Error> {
    let arguments = [object.0, notification.0, bits, 0, 0, 0];
    raw(call::OBJECT_WATCH, arguments).map(|_| ())
}

pub fn endpoint_create() -> Result<Handle, Error> {
    raw(call::ENDPOINT_CREATE, [0; 6]).map(Handle)
}

pub fn ipc_call(endpoint: Handle, message: &mut Message, deadline: u64) -> Result<(), Error> {
    let arguments = [endpoint.0, &raw mut *message as u64, deadline, 0, 0, 0];
    raw(call::IPC_CALL, arguments).map(|_| ())
}

pub fn ipc_receive(endpoint: Handle, deadline: u64) -> Result<Message, Error> {
    let mut message = Message::EMPTY;
    let arguments = [endpoint.0, &raw mut message as u64, deadline, 0, 0, 0];
    raw(call::IPC_RECEIVE, arguments)?;
    Ok(message)
}

pub fn ipc_reply(reply: Handle, message: &Message) -> Result<(), Error> {
    let arguments = [reply.0, &raw const *message as u64, 0, 0, 0, 0];
    raw(call::IPC_REPLY, arguments).map(|_| ())
}

pub fn notification_create() -> Result<Handle, Error> {
    raw(call::NOTIFICATION_CREATE, [0; 6]).map(Handle)
}

pub fn notification_signal(notification: Handle, bits: u64) -> Result<(), Error> {
    let arguments = [notification.0, bits, 0, 0, 0, 0];
    raw(call::NOTIFICATION_SIGNAL, arguments).map(|_| ())
}

pub fn notification_wait(notification: Handle, mask: u64, deadline: u64) -> Result<u64, Error> {
    let arguments = [notification.0, mask, deadline, 0, 0, 0];
    raw(call::NOTIFICATION_WAIT, arguments)
}

// The first device at this address or after it.
pub fn device_next(permit: Handle, start: u32) -> Result<Option<DeviceInfo>, Error> {
    let mut info = DeviceInfo {
        address: 0,
        class: 0,
        vendor: 0,
        device: 0,
        reserved: 0,
    };
    let out = &raw mut info as u64;
    let found = raw(call::DEVICE_NEXT, [permit.0, start.into(), out, 0, 0, 0])?;
    let info = unsafe { (&raw const info).read_volatile() };
    Ok((found != NO_DEVICE).then_some(info))
}

pub fn device_open(permit: Handle, address: u32) -> Result<Handle, Error> {
    raw(call::DEVICE_OPEN, [permit.0, address.into(), 0, 0, 0, 0]).map(Handle)
}

// Reads 1, 2 or 4 bytes of the PCI configuration.
pub fn device_read(device: Handle, offset: u64, width: u64) -> Result<u64, Error> {
    raw(call::DEVICE_READ, [device.0, offset, width, 0, 0, 0])
}

// The registers in one of the 6 memory areas (BARs) of the device.
pub fn device_memory(device: Handle, area: u64) -> Result<Handle, Error> {
    raw(call::DEVICE_MEMORY, [device.0, area, 0, 0, 0, 0]).map(Handle)
}

// Lets the device reach memory until the new handle is closed.
pub fn device_start(device: Handle) -> Result<Handle, Error> {
    raw(call::DEVICE_START, [device.0, 0, 0, 0, 0, 0]).map(Handle)
}

// Memory in one piece of at most 4 MiB, and its address for the device.
pub fn device_buffer(device: Handle, size: u64) -> Result<(Handle, u64), Error> {
    let mut address = 0;
    let out = &raw mut address as u64;
    let memory = raw(call::DEVICE_BUFFER, [device.0, size, out, 0, 0, 0])?;
    Ok((Handle(memory), unsafe {
        (&raw const address).read_volatile()
    }))
}

// Signals the notification when this interrupt of the device arrives. The next
// one comes only after `interrupt_confirm`.
pub fn device_interrupt(
    device: Handle,
    index: u64,
    notification: Handle,
    bits: u64,
) -> Result<Handle, Error> {
    let arguments = [device.0, index, notification.0, bits, 0, 0];
    raw(call::DEVICE_INTERRUPT, arguments).map(Handle)
}

pub fn interrupt_confirm(interrupt: Handle) -> Result<(), Error> {
    raw(call::INTERRUPT_CONFIRM, [interrupt.0, 0, 0, 0, 0, 0]).map(|_| ())
}

// Sets the FS base of this thread, for its thread-local data.
pub fn thread_set_local(address: u64) -> Result<(), Error> {
    raw(call::THREAD_SET_LOCAL, [address, 0, 0, 0, 0, 0]).map(|_| ())
}

// Needs the WATCH right, except for the own process.
pub fn process_memory(process: Handle) -> Result<MemoryUse, Error> {
    let mut usage = MemoryUse { used: 0, limit: 0 };
    let out = &raw mut usage as u64;
    raw(call::PROCESS_MEMORY, [process.0, out, 0, 0, 0, 0])?;
    Ok(unsafe { (&raw const usage).read_volatile() })
}
