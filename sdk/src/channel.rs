// One-way messages through shared memory, for one sender and one receiver.
// Two busy sides exchange messages without system calls.
//
// A side never trusts the other: everything read from shared memory is read
// once and checked. Each side can write only its own pages.
//
// With a deadline of 0, a call that has to wait returns `WouldBlock`.

use core::sync::atomic::{AtomicU64, Ordering};

use kelvos_abi::{Error, Handle, PAGE_SIZE, rights};

use crate::calls;

const LARGEST: u64 = 1 << 30;
const READ_WRITE: u64 = rights::READ | rights::WRITE;
const LENGTH: usize = size_of::<u64>();
const SPINS: u32 = 100;

// Bits of both notifications.
const WAKE: u64 = 1;
const CLOSED: u64 = 2;

// The first bytes of the pages that one side writes.
#[repr(C)]
struct Header {
    // Bytes sent or received since the start.
    position: AtomicU64,
    waiting: AtomicU64,
}

// What the creator keeps. Dropping it does not close the two sides.
pub struct Channel {
    // Header of the sender and the messages.
    data: Handle,
    // Header of the receiver.
    receipts: Handle,
    // Signalled for the receiver and for the sender.
    filled: Handle,
    emptied: Handle,
}

fn check_size(size: u64) -> Result<(), Error> {
    if size.is_power_of_two() && (PAGE_SIZE..=LARGEST).contains(&size) {
        Ok(())
    } else {
        Err(Error::InvalidArgument)
    }
}

fn close_all(handles: &[Handle]) {
    for &handle in handles {
        let _ = calls::handle_close(handle);
    }
}

// Address space that one side needs.
pub const fn mapped_size(size: u64) -> u64 {
    size + 2 * PAGE_SIZE
}

impl Channel {
    // The size is a power of two and at least one page.
    pub fn create(size: u64) -> Result<Self, Error> {
        check_size(size)?;
        let mut channel = Self {
            data: Handle::INVALID,
            receipts: Handle::INVALID,
            filled: Handle::INVALID,
            emptied: Handle::INVALID,
        };
        channel.data = calls::memory_create_shareable(PAGE_SIZE + size)?;
        channel.receipts = calls::memory_create_shareable(PAGE_SIZE)?;
        channel.filled = calls::notification_create()?;
        channel.emptied = calls::notification_create()?;
        Ok(channel)
    }

    fn copies(&self, access: [u64; 4]) -> Result<[Handle; 4], Error> {
        let all = [self.data, self.receipts, self.filled, self.emptied];
        let mut copies = [Handle::INVALID; 4];
        for (index, (handle, access)) in all.into_iter().zip(access).enumerate() {
            match calls::handle_duplicate(handle, access | rights::TRANSFER, 0) {
                Ok(copy) => copies[index] = copy,
                Err(error) => {
                    close_all(&copies);
                    return Err(error);
                }
            }
        }
        Ok(copies)
    }

    // For `Sender::open`, here or in the process that gets them in a message.
    pub fn sender_handles(&self) -> Result<[Handle; 4], Error> {
        self.copies([READ_WRITE, rights::READ, rights::SIGNAL, rights::WAIT])
    }

    // For `Receiver::open`.
    pub fn receiver_handles(&self) -> Result<[Handle; 4], Error> {
        self.copies([rights::READ, READ_WRITE, rights::WAIT, rights::SIGNAL])
    }

    // Closes the channel when this process ends, even if it crashes.
    pub fn watch(&self, process: Handle) -> Result<(), Error> {
        calls::object_watch(process, self.filled, CLOSED)?;
        calls::object_watch(process, self.emptied, CLOSED)
    }

    // Takes the channel away from both sides.
    pub fn revoke(self) -> Result<(), Error> {
        for notification in [self.filled, self.emptied] {
            calls::notification_signal(notification, CLOSED)?;
        }
        for handle in [self.data, self.receipts, self.filled, self.emptied] {
            calls::handle_revoke(handle)?;
        }
        Ok(())
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        close_all(&[self.data, self.receipts, self.filled, self.emptied]);
    }
}

struct End {
    address: u64,
    size: u64,
    own: *const Header,
    other: *const Header,
    wake_self: Handle,
    wake_other: Handle,
    closed: bool,
}

impl End {
    fn open(
        [data, receipts, filled, emptied]: [Handle; 4],
        address: u64,
        size: u64,
        sends: bool,
    ) -> Result<Self, Error> {
        let access = if sends {
            [READ_WRITE, rights::READ]
        } else {
            [rights::READ, READ_WRITE]
        };
        let mapped = Self::map([data, receipts], address, size, access);
        // The mappings stay without the handles.
        close_all(&[data, receipts]);
        let second = match mapped {
            Ok(second) => second,
            Err(error) => {
                close_all(&[filled, emptied]);
                return Err(error);
            }
        };
        let (sender, receiver) = (address as *const Header, second as *const Header);
        Ok(if sends {
            Self {
                address,
                size,
                own: sender,
                other: receiver,
                wake_self: emptied,
                wake_other: filled,
                closed: false,
            }
        } else {
            Self {
                address,
                size,
                own: receiver,
                other: sender,
                wake_self: filled,
                wake_other: emptied,
                closed: false,
            }
        })
    }

    fn map(memory: [Handle; 2], address: u64, size: u64, access: [u64; 2]) -> Result<u64, Error> {
        check_size(size)?;
        let own = Handle::SELF_PROCESS;
        let first = PAGE_SIZE + size;
        let second = address.checked_add(first).ok_or(Error::InvalidArgument)?;
        calls::memory_map(own, memory[0], 0, address, first, access[0])?;
        let mapped = calls::memory_map(own, memory[1], 0, second, PAGE_SIZE, access[1]);
        if let Err(error) = mapped {
            let _ = calls::memory_unmap(own, address, first);
            return Err(error);
        }
        Ok(second)
    }

    fn own(&self) -> &Header {
        unsafe { &*self.own }
    }

    fn other(&self) -> &Header {
        unsafe { &*self.other }
    }

    // The place of a position, and how many bytes fit before the end.
    fn place(&self, position: u64, length: usize) -> (*mut u8, usize) {
        let offset = position & (self.size - 1);
        let first = length.min((self.size - offset) as usize);
        ((self.data() as u64 + offset) as *mut u8, first)
    }

    fn data(&self) -> *mut u8 {
        (self.address + PAGE_SIZE) as *mut u8
    }

    fn write(&self, position: u64, bytes: &[u8]) {
        let (place, first) = self.place(position, bytes.len());
        let (start, rest) = bytes.split_at(first);
        unsafe {
            place.copy_from_nonoverlapping(start.as_ptr(), start.len());
            self.data()
                .copy_from_nonoverlapping(rest.as_ptr(), rest.len());
        }
    }

    fn read(&self, position: u64, bytes: &mut [u8]) {
        let (place, first) = self.place(position, bytes.len());
        let (start, rest) = bytes.split_at_mut(first);
        unsafe {
            place.copy_to_nonoverlapping(start.as_mut_ptr(), start.len());
            self.data()
                .copy_to_nonoverlapping(rest.as_mut_ptr(), rest.len());
        }
    }

    // Lengths are aligned, so they are never split. Read only once.
    fn length_at(&self, position: u64) -> u64 {
        let (place, _) = self.place(position, LENGTH);
        unsafe { (*place.cast::<AtomicU64>()).load(Ordering::Relaxed) }
    }

    fn publish(&self, position: u64) {
        // In this order, either this side sees `waiting`, or the other side
        // sees the new position before it sleeps.
        self.own().position.store(position, Ordering::SeqCst);
        if self.other().waiting.load(Ordering::SeqCst) != 0 {
            let _ = calls::notification_signal(self.wake_other, WAKE);
        }
    }

    // Waits until the position of the other side is good enough.
    fn wait(
        &mut self,
        deadline: u64,
        enough: impl Fn(u64) -> Result<bool, Error>,
    ) -> Result<u64, Error> {
        for _ in 0..SPINS {
            let position = self.other().position.load(Ordering::Acquire);
            if enough(position)? {
                return Ok(position);
            }
            core::hint::spin_loop();
        }
        self.own().waiting.store(1, Ordering::SeqCst);
        let result = self.sleep(deadline, enough);
        self.own().waiting.store(0, Ordering::SeqCst);
        result
    }

    fn sleep(
        &mut self,
        deadline: u64,
        enough: impl Fn(u64) -> Result<bool, Error>,
    ) -> Result<u64, Error> {
        loop {
            let position = self.other().position.load(Ordering::SeqCst);
            if enough(position)? {
                return Ok(position);
            }
            if self.closed {
                return Err(Error::PeerClosed);
            }
            let bits = calls::notification_wait(self.wake_self, WAKE | CLOSED, deadline)?;
            self.closed = bits & CLOSED != 0;
        }
    }
}

impl Drop for End {
    fn drop(&mut self) {
        let _ = calls::notification_signal(self.wake_other, CLOSED);
        let size = mapped_size(self.size);
        let _ = calls::memory_unmap(Handle::SELF_PROCESS, self.address, size);
        close_all(&[self.wake_self, self.wake_other]);
    }
}

// The room that a message takes, with its length in front.
fn room(length: usize) -> Option<u64> {
    let bytes = length.checked_add(LENGTH)?;
    Some(bytes.checked_next_multiple_of(LENGTH)? as u64)
}

pub struct Sender {
    end: End,
    sent: u64,
    // The last known position of the receiver.
    received: u64,
}

impl Sender {
    // Uses up the handles, also on failure. A channel has only one sender.
    pub fn open(handles: [Handle; 4], address: u64, size: u64) -> Result<Self, Error> {
        Ok(Self {
            end: End::open(handles, address, size, true)?,
            sent: 0,
            received: 0,
        })
    }

    // Waits for room. `PeerClosed` is returned only when the channel is full.
    pub fn send(&mut self, bytes: &[u8], deadline: u64) -> Result<(), Error> {
        let (sent, size) = (self.sent, self.end.size);
        let need = room(bytes.len())
            .filter(|&need| need <= size)
            .ok_or(Error::InvalidArgument)?;
        let fits = move |received: u64| {
            let used = sent.wrapping_sub(received);
            let free = size.checked_sub(used).ok_or(Error::BadState)?;
            Ok(free >= need)
        };
        if !fits(self.received)? {
            self.received = self.end.wait(deadline, fits)?;
        }
        self.end.write(sent, &(bytes.len() as u64).to_le_bytes());
        self.end.write(sent + LENGTH as u64, bytes);
        self.sent = sent + need;
        self.end.publish(self.sent);
        Ok(())
    }
}

pub struct Receiver {
    end: End,
    received: u64,
    // The last known position of the sender.
    sent: u64,
}

impl Receiver {
    // Uses up the handles, also on failure. A channel has only one receiver.
    pub fn open(handles: [Handle; 4], address: u64, size: u64) -> Result<Self, Error> {
        Ok(Self {
            end: End::open(handles, address, size, false)?,
            received: 0,
            sent: 0,
        })
    }

    // Returns the length of the message. With `Limit` the buffer is too small,
    // and the message stays. `BadState` means that the sender broke the rules
    // or that the memory was taken back.
    pub fn receive(&mut self, buffer: &mut [u8], deadline: u64) -> Result<usize, Error> {
        let (received, size) = (self.received, self.end.size);
        if self.sent == received {
            self.sent = self.end.wait(deadline, move |sent| {
                let waiting = sent.wrapping_sub(received);
                if waiting > size || !waiting.is_multiple_of(LENGTH as u64) {
                    return Err(Error::BadState);
                }
                Ok(waiting > 0)
            })?;
        }
        let length = self.end.length_at(received) as usize;
        let taken = room(length)
            .filter(|&taken| taken <= self.sent - received)
            .ok_or(Error::BadState)?;
        let bytes = buffer.get_mut(..length).ok_or(Error::Limit)?;
        self.end.read(received + LENGTH as u64, bytes);
        self.received = received + taken;
        self.end.publish(self.received);
        Ok(length)
    }
}
