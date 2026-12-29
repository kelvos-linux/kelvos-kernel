use alloc::sync::Arc;
use core::{
    cell::UnsafeCell,
    sync::atomic::{AtomicUsize, Ordering},
};

use kelvos_abi::{Error, Handle, MESSAGE_BYTES, MESSAGE_HANDLES, Message, rights};

use crate::{
    arch,
    handles::{Entry, Object, Target},
    list::{Linked, List},
    memory::{
        account::{Account, Charge},
        heap,
    },
    process::Process,
    scheduler,
    sync::{Lock, Rank},
    thread::{PRIORITIES, Thread, WAIT},
};

const RECEIVE_SLOTS: usize = MESSAGE_HANDLES + 1;

type Entries = [Option<Entry>; MESSAGE_HANDLES];

pub struct Content {
    data: [u8; MESSAGE_BYTES],
    entries: Entries,
}

pub struct Endpoint {
    state: Lock<EndpointState>,
    receive_handles: AtomicUsize,
    _charge: Charge,
}

struct EndpointState {
    callers: [List<Reply, 0>; PRIORITIES],
    occupied: u32,
    receivers: List<Thread, WAIT>,
    closed: bool,
}

impl EndpointState {
    fn pop(&mut self) -> Option<Arc<Reply>> {
        let priority = self.occupied.checked_ilog2()? as usize;
        let reply = self.callers[priority].pop();
        self.update(priority);
        reply
    }

    fn update(&mut self, priority: usize) {
        if self.callers[priority].is_empty() {
            self.occupied &= !(1 << priority);
        }
    }

    fn wake_receiver(&mut self) {
        if let Some(receiver) = self.receivers.pop() {
            scheduler::wake(&receiver);
        }
    }
}

impl Endpoint {
    pub fn new(account: &Arc<Account>) -> Result<Arc<Self>, Error> {
        let state = EndpointState {
            callers: [const { List::new() }; PRIORITIES],
            occupied: 0,
            receivers: List::new(),
            closed: false,
        };
        Arc::try_new(Self {
            state: Lock::new(Rank::Object, state),
            receive_handles: AtomicUsize::new(0),
            _charge: account.charge(heap::arc_cost::<Self>())?,
        })
        .map_err(|_| Error::NoMemory)
    }

    // On a closed endpoint this drops the reply, which answers the call.
    fn send(&self, reply: Arc<Reply>, priority: usize) {
        let mut state = self.state.lock();
        if !state.closed {
            state.callers[priority].push_back(reply);
            state.occupied |= 1 << priority;
            state.wake_receiver();
        }
    }

    fn withdraw(&self, call: &Arc<Call>, priority: usize) -> Option<Arc<Reply>> {
        let mut state = self.state.lock();
        let reply = state.callers[priority].remove(|reply| Arc::ptr_eq(&reply.call, call));
        state.update(priority);
        reply
    }

    fn receive(&self, deadline: u64) -> Result<Arc<Reply>, Error> {
        let current = scheduler::current();
        loop {
            let mut state = self.state.lock();
            state.receivers.remove(|thread| thread.is(&current));
            if scheduler::is_dying() {
                if state.occupied != 0 {
                    state.wake_receiver();
                }
                return Err(Error::BadState);
            }
            if let Some(reply) = state.pop() {
                return Ok(reply);
            }
            if state.closed {
                return Err(Error::PeerClosed);
            }
            scheduler::may_wait(deadline)?;
            state.receivers.push_back(current.clone());
            scheduler::begin_wait();
            drop(state);
            scheduler::wait(deadline);
        }
    }

    fn close(&self) {
        let mut state = self.state.lock();
        state.closed = true;
        while !state.receivers.is_empty() {
            state.wake_receiver();
        }
        drop(state);
        loop {
            let reply = self.state.lock().pop();
            if reply.is_none() {
                return;
            }
        }
    }
}

// Counts the handles that can receive.
pub struct Receiver(Arc<Endpoint>);

impl Receiver {
    pub fn new(object: &Object, access: u64) -> Option<Self> {
        let Object::Endpoint(endpoint) = object else {
            return None;
        };
        if access & rights::RECEIVE == 0 {
            return None;
        }
        endpoint.receive_handles.fetch_add(1, Ordering::Relaxed);
        Some(Self(endpoint.clone()))
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        if self.0.receive_handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.close();
        }
    }
}

struct Call {
    badge: u64,
    state: Lock<CallState>,
    _charge: Charge,
}

struct CallState {
    // The client, until its call has ended.
    client: Option<Arc<Thread>>,
    message: Option<Content>,
    answer: Option<Result<Content, Error>>,
}

impl Call {
    // Gives the content back if the client is no longer waiting.
    fn answer(&self, answer: Result<Content, Error>) -> Option<Content> {
        let mut state = self.state.lock();
        let Some(client) = state.client.take() else {
            return answer.ok();
        };
        state.answer = Some(answer);
        scheduler::wake(&client);
        None
    }

    // The second value is the message, if the server never received it.
    fn wait(
        self: &Arc<Self>,
        endpoint: &Endpoint,
        priority: usize,
        deadline: u64,
    ) -> (Result<Content, Error>, Option<Content>) {
        loop {
            let mut state = self.state.lock();
            if let Some(answer) = state.answer.take() {
                return (answer, state.message.take());
            }
            if let Err(error) = scheduler::may_wait(deadline) {
                drop(state);
                let withdrawn = endpoint.withdraw(self, priority);
                let mut state = self.state.lock();
                if let Some(answer) = state.answer.take() {
                    return (answer, state.message.take());
                }
                state.client = None;
                let message = withdrawn.as_ref().and_then(|_| state.message.take());
                return (Err(error), message);
            }
            scheduler::begin_wait();
            drop(state);
            scheduler::wait(deadline);
        }
    }
}

// Dropping this without an answer tells the client that the server is gone.
pub struct Reply {
    call: Arc<Call>,
    next: UnsafeCell<Option<Arc<Reply>>>,
}

unsafe impl Send for Reply {}
unsafe impl Sync for Reply {}

impl Linked<0> for Reply {
    fn link(&self) -> &UnsafeCell<Option<Arc<Self>>> {
        &self.next
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.call.answer(Err(Error::PeerClosed));
    }
}

fn read_message(pointer: u64) -> Result<Message, Error> {
    let mut bytes = [0; size_of::<Message>()];
    arch::copy_from_user(&mut bytes, pointer)?;
    let message = unsafe { bytes.as_ptr().cast::<Message>().read_unaligned() };
    if message.badge != 0 || message.reply != Handle::INVALID {
        return Err(Error::InvalidArgument);
    }
    Ok(message)
}

fn deliver<const N: usize>(
    process: &Process,
    pointer: u64,
    data: [u8; MESSAGE_BYTES],
    badge: u64,
    entries: [Option<Entry>; N],
) -> Result<u64, Error> {
    let handles = process.fill_reserved(entries)?;
    let message = Message {
        data,
        handles: core::array::from_fn(|index| Handle(handles[index])),
        badge,
        reply: Handle(handles.get(MESSAGE_HANDLES).copied().unwrap_or(0)),
    };
    let bytes =
        unsafe { core::slice::from_raw_parts((&raw const message).cast(), size_of::<Message>()) };
    let copied = arch::copy_to_user(pointer, bytes);
    if copied.is_err() {
        for handle in handles.into_iter().filter(|&handle| handle != 0) {
            let _ = process.close(handle);
        }
    }
    copied.map(|()| 0)
}

pub fn call(process: &Process, handle: u64, pointer: u64, deadline: u64) -> Result<u64, Error> {
    let message = read_message(pointer)?;
    let (endpoint, badge) = process.find_endpoint(handle, rights::SEND)?;
    scheduler::may_wait(deadline)?;

    let current = scheduler::current();
    let priority = usize::from(current.priority);
    let cost = heap::arc_cost::<Call>() + heap::arc_cost::<Reply>();
    let call = Arc::try_new(Call {
        badge,
        state: Lock::new(
            Rank::Object,
            CallState {
                client: Some(current),
                message: None,
                answer: None,
            },
        ),
        _charge: process.account.charge(cost)?,
    })
    .map_err(|_| Error::NoMemory)?;
    let reply = Arc::try_new(Reply {
        call: call.clone(),
        next: UnsafeCell::new(None),
    })
    .map_err(|_| Error::NoMemory)?;

    process.reserve_handles(MESSAGE_HANDLES)?;
    let handles = message.handles.map(|handle| handle.0);
    let entries = match process.take_out(&handles, |_, entry| entry.need(rights::TRANSFER)) {
        Ok(entries) => entries,
        Err(error) => {
            process.release_handles(MESSAGE_HANDLES);
            return Err(error);
        }
    };
    call.state.lock().message = Some(Content {
        data: message.data,
        entries,
    });
    endpoint.send(reply, priority);

    let (answer, unread) = call.wait(&endpoint, priority, deadline);
    match unread {
        Some(content) => process.put_back(&handles, content.entries),
        None => process.forget(&handles),
    }
    match answer {
        Ok(content) => deliver(process, pointer, content.data, 0, content.entries),
        Err(error) => {
            process.release_handles(MESSAGE_HANDLES);
            Err(error)
        }
    }
}

pub fn receive(process: &Process, handle: u64, pointer: u64, deadline: u64) -> Result<u64, Error> {
    let endpoint = process.find::<Endpoint>(handle, rights::RECEIVE)?;
    let answer = Entry::empty(&process.account)?;
    process.reserve_handles(RECEIVE_SLOTS)?;
    let reply = match endpoint.receive(deadline) {
        Ok(reply) => reply,
        Err(error) => {
            process.release_handles(RECEIVE_SLOTS);
            return Err(error);
        }
    };
    let badge = reply.call.badge;
    let message = reply.call.state.lock().message.take();
    let Content { data, entries } = message.expect("a call was received twice");
    let [a, b, c, d] = entries;
    answer.node.set(Target::new(Object::Reply(reply), 0));
    let entries = [a, b, c, d, Some(answer)];
    deliver(process, pointer, data, badge, entries)
}

pub fn reply(process: &Process, handle: u64, pointer: u64) -> Result<u64, Error> {
    let message = read_message(pointer)?;
    if handle == 0 {
        return Err(Error::BadHandle);
    }
    let [a, b, c, d] = message.handles.map(|handle| handle.0);
    let handles = [a, b, c, d];
    let taken = process.take_out(&[handle, a, b, c, d], |index, entry| {
        if index > 0 {
            return entry.need(rights::TRANSFER);
        }
        match entry
            .node
            .with(|target| matches!(target.object, Object::Reply(_)))?
        {
            true => Ok(()),
            false => Err(Error::WrongType),
        }
    })?;
    let [reply, a, b, c, d] = taken;
    process.forget(&[handle]);
    let target = reply.and_then(|entry| entry.node.take());
    let Some(Object::Reply(reply)) = target.map(|target| target.object) else {
        unreachable!()
    };
    let content = Content {
        data: message.data,
        entries: [a, b, c, d],
    };
    match reply.call.answer(Ok(content)) {
        Some(content) => {
            process.put_back(&handles, content.entries);
            Err(Error::PeerClosed)
        }
        None => {
            process.forget(&handles);
            Ok(0)
        }
    }
}
