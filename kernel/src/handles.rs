use alloc::{sync::Arc, vec::Vec};

use kelvos_abi::{Error, rights};

use crate::{
    ipc::{Endpoint, Receiver, Reply},
    memory::{
        account::{Account, Charge, SpawnPermit},
        heap,
        object::MemoryObject,
    },
    notification::Notification,
    process::Process,
    thread::Thread,
    tree::{self, Node},
};

const MOST_HANDLES: usize = 4096;
const FIRST_SIZE: usize = 16;
const COPY: u64 = rights::DUPLICATE | rights::TRANSFER;

#[derive(Clone)]
pub enum Object {
    Process(Arc<Process>),
    Thread(Arc<Thread>),
    Memory(Arc<MemoryObject>),
    SpawnPermit(Arc<SpawnPermit>),
    Endpoint(Arc<Endpoint>),
    Reply(Arc<Reply>),
    Notification(Arc<Notification>),
}

impl Object {
    pub fn all_rights(&self) -> u64 {
        match self {
            Self::Process(_) => COPY | rights::MANAGE | rights::TERMINATE | rights::WATCH,
            Self::Thread(_) => COPY | rights::WATCH | rights::START,
            Self::Memory(_) => rights::DUPLICATE | rights::READ | rights::WRITE | rights::EXECUTE,
            Self::SpawnPermit(_) => COPY | rights::CREATE,
            Self::Endpoint(_) => COPY | rights::SEND | rights::RECEIVE,
            Self::Reply(_) => 0,
            Self::Notification(_) => COPY | rights::SIGNAL | rights::WAIT,
        }
    }
}

impl Object {
    pub fn can_be_revoked(&self) -> bool {
        !matches!(self, Self::Memory(_) | Self::Reply(_))
    }
}

pub trait Kind: Sized {
    fn of(object: &Object) -> Option<&Arc<Self>>;
}

macro_rules! kind {
    ($name:ident, $type:ty) => {
        impl Kind for $type {
            fn of(object: &Object) -> Option<&Arc<Self>> {
                match object {
                    Object::$name(object) => Some(object),
                    _ => None,
                }
            }
        }
    };
}

kind!(Process, Process);
kind!(Thread, Thread);
kind!(Memory, MemoryObject);
kind!(SpawnPermit, SpawnPermit);
kind!(Endpoint, Endpoint);
kind!(Notification, Notification);

pub struct Target {
    pub object: Object,
    _receiver: Option<Receiver>,
}

impl Target {
    pub fn new(object: Object, rights: u64) -> Self {
        Self {
            _receiver: Receiver::new(&object, rights),
            object,
        }
    }
}

// What one handle stands for. Dropping it closes the handle.
pub struct Entry {
    pub node: Arc<Node>,
    pub rights: u64,
    pub badge: u64,
}

impl Entry {
    pub fn new(account: &Arc<Account>, object: Object, rights: u64) -> Result<Self, Error> {
        let mut entry = Self::empty(account)?;
        entry.rights = rights;
        entry.node.set(Target::new(object, rights));
        Ok(entry)
    }

    pub fn empty(account: &Arc<Account>) -> Result<Self, Error> {
        Ok(Self {
            node: Node::new(account)?,
            rights: 0,
            badge: 0,
        })
    }

    pub fn need(&self, rights: u64) -> Result<(), Error> {
        need(self.rights, rights)
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        drop(self.node.take());
    }
}

fn need(held: u64, rights: u64) -> Result<(), Error> {
    if held & rights == rights {
        Ok(())
    } else {
        Err(Error::AccessDenied)
    }
}

// A handle that was looked up, to be used without the table lock.
pub struct Source {
    pub object: Object,
    // Keeps an endpoint open while the handle is being copied.
    _receiver: Option<Receiver>,
    pub node: Arc<Node>,
    pub rights: u64,
    pub badge: u64,
}

impl Source {
    pub fn of(entry: &Entry) -> Result<Self, Error> {
        let object = entry.node.with(|target| target.object.clone())?;
        Ok(Self {
            _receiver: Receiver::new(&object, entry.rights),
            object,
            node: entry.node.clone(),
            rights: entry.rights,
            badge: entry.badge,
        })
    }

    pub fn need(&self, rights: u64) -> Result<(), Error> {
        need(self.rights, rights)
    }

    pub fn copy(&self, account: &Arc<Account>, rights: u64) -> Result<Entry, Error> {
        if rights & !self.object.all_rights() != 0 {
            return Err(Error::InvalidArgument);
        }
        self.need(rights)?;
        let mut copy = Entry::new(account, self.object.clone(), rights)?;
        copy.badge = self.badge;
        if self.object.can_be_revoked() {
            tree::link(&self.node, &copy.node)?;
        }
        Ok(copy)
    }
}

struct Slot {
    generation: u32,
    entry: Option<Entry>,
}

pub struct HandleTable {
    slots: Vec<Slot>,
    free: Vec<u32>,
    reserved: usize,
    charge: Charge,
    pub next: Option<alloc::boxed::Box<HandleTable>>,
}

fn table_cost(slots: usize) -> u64 {
    if slots == 0 {
        return 0;
    }
    heap::cost(slots * size_of::<Slot>()) + heap::cost(slots * size_of::<u32>())
}

impl HandleTable {
    pub fn new(charge: Charge) -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            reserved: 0,
            charge,
            next: None,
        }
    }

    fn grow(&mut self) -> Result<(), Error> {
        let old = self.slots.len();
        let new = (old * 2).clamp(FIRST_SIZE, MOST_HANDLES);
        if new == old {
            return Err(Error::Limit);
        }
        let more = new - old;
        self.slots
            .try_reserve_exact(more)
            .map_err(|_| Error::NoMemory)?;
        let missing = new - self.free.len();
        self.free
            .try_reserve_exact(missing)
            .map_err(|_| Error::NoMemory)?;
        self.charge.grow(table_cost(new) - table_cost(old))?;
        for index in (old..new).rev() {
            self.free.push(index as u32);
        }
        self.slots.resize_with(new, || Slot {
            generation: 1,
            entry: None,
        });
        Ok(())
    }

    pub fn reserve(&mut self, count: usize) -> Result<(), Error> {
        if self.free.len() < self.reserved + count {
            self.remove_revoked();
        }
        while self.free.len() < self.reserved + count {
            self.grow()?;
        }
        self.reserved += count;
        Ok(())
    }

    fn remove_revoked(&mut self) {
        for index in 0..self.slots.len() {
            let entry = &mut self.slots[index].entry;
            if entry.as_ref().is_some_and(|entry| entry.node.is_empty()) {
                *entry = None;
                self.forget(index as u64);
            }
        }
    }

    pub fn release(&mut self, count: usize) {
        self.reserved -= count;
    }

    // Uses one reserved slot.
    pub fn insert(&mut self, entry: Entry) -> u64 {
        self.reserved -= 1;
        let index = self.free.pop().expect("no slot was reserved");
        let slot = &mut self.slots[index as usize];
        slot.entry = Some(entry);
        u64::from(slot.generation) << 32 | u64::from(index)
    }

    fn slot(&mut self, handle: u64) -> Result<&mut Slot, Error> {
        let generation = (handle >> 32) as u32;
        self.slots
            .get_mut(handle as u32 as usize)
            .filter(|slot| slot.generation == generation && slot.entry.is_some())
            .ok_or(Error::BadHandle)
    }

    pub fn get(&mut self, handle: u64) -> Result<&Entry, Error> {
        let slot = self.slot(handle)?;
        let entry = slot.entry.as_ref().ok_or(Error::BadHandle)?;
        if entry.node.is_empty() {
            return Err(Error::BadHandle);
        }
        Ok(entry)
    }

    pub fn remove(&mut self, handle: u64) -> Result<Entry, Error> {
        let entry = self.slot(handle)?.entry.take();
        self.forget(handle);
        entry.ok_or(Error::BadHandle)
    }

    // The handle cannot be used until `put_back` or `forget`.
    pub fn take_out(&mut self, handle: u64) -> Option<Entry> {
        self.slot(handle).ok()?.entry.take()
    }

    pub fn put_back(&mut self, handle: u64, entry: Entry) {
        self.slots[handle as u32 as usize].entry = Some(entry);
    }

    pub fn forget(&mut self, handle: u64) {
        let slot = &mut self.slots[handle as u32 as usize];
        // A slot whose generation runs out is never used again.
        if let Some(next) = slot.generation.checked_add(1) {
            slot.generation = next;
            self.free.push(handle as u32);
        }
    }
}

pub mod tests {
    use super::*;

    pub fn table() {
        let account = Account::new(1 << 30).unwrap();
        let mut table = HandleTable::new(account.charge(0).unwrap());
        let object = Object::SpawnPermit(SpawnPermit::new(0).unwrap());
        let add = |table: &mut HandleTable| {
            table.reserve(1)?;
            let entry = Entry::new(&account, object.clone(), rights::CREATE)?;
            Ok::<_, Error>(table.insert(entry))
        };
        let first = add(&mut table).unwrap();
        assert!(first == 1 << 32);
        table.remove(first).unwrap();
        assert!(table.get(first).is_err() && table.remove(first).is_err());
        let second = add(&mut table).unwrap();
        assert!(second == 2 << 32 && table.get(first).is_err());

        table.slots[0].generation = u32::MAX;
        let last = u64::from(u32::MAX) << 32;
        table.remove(last).unwrap();
        assert!(table.get(last).is_err());
        let count = (0..MOST_HANDLES)
            .take_while(|_| add(&mut table).is_ok())
            .count();
        assert!(count == MOST_HANDLES - 1, "a retired slot was used");
        assert!(add(&mut table).err() == Some(Error::Limit));
    }
}
