use alloc::sync::{Arc, Weak};
use core::{cell::UnsafeCell, ptr};

use kelvos_abi::Error;

use crate::{
    memory::{PAGE_SIZE, account::Charge, frames, heap, space::AddressSpace},
    tree::Node,
};

// Ties a mapping of shareable memory to the handle that it was made with.
pub struct Lease {
    pub node: Arc<Node>,
    // The mapping shows this page once the memory is taken back.
    pub scratch: u64,
    space: Weak<AddressSpace>,
    links: UnsafeCell<Links>,
    _charge: Charge,
}

// Protected by the lock of the node. The pointers are valid because a lease
// unlinks itself when dropped.
struct Links {
    previous: *const Lease,
    next: *const Lease,
    linked: bool,
    taken_back: bool,
}

unsafe impl Send for Lease {}
unsafe impl Sync for Lease {}

impl Lease {
    pub fn new(space: &Arc<AddressSpace>, node: &Arc<Node>) -> Result<Arc<Self>, Error> {
        let cost = PAGE_SIZE + heap::arc_cost::<Self>();
        let charge = space.account.charge(cost)?;
        let lease = Self {
            node: node.clone(),
            scratch: frames::allocate_zeroed().ok_or(Error::NoMemory)?,
            space: Arc::downgrade(space),
            links: UnsafeCell::new(Links {
                previous: ptr::null(),
                next: ptr::null(),
                linked: false,
                taken_back: false,
            }),
            _charge: charge,
        };
        let lease = Arc::try_new(lease).map_err(|_| Error::NoMemory)?;
        node.add_lease(&lease)?;
        Ok(lease)
    }

    #[allow(clippy::mut_from_ref)]
    unsafe fn links(&self) -> &mut Links {
        unsafe { &mut *self.links.get() }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.node.remove_lease(self);
        frames::free(self.scratch, 0);
    }
}

// The leases of one node. Used only with the lock of the node held.
pub struct Leases {
    first: *const Lease,
}

impl Leases {
    pub const fn new() -> Self {
        Self { first: ptr::null() }
    }

    pub fn add(&mut self, lease: &Arc<Lease>) {
        unsafe {
            let links = lease.links();
            links.next = self.first;
            links.linked = true;
            if let Some(next) = self.first.as_ref() {
                next.links().previous = Arc::as_ptr(lease);
            }
        }
        self.first = Arc::as_ptr(lease);
    }

    pub fn remove(&mut self, lease: &Lease) {
        unsafe {
            let links = lease.links();
            if !links.linked {
                return;
            }
            links.linked = false;
            if let Some(next) = links.next.as_ref() {
                next.links().previous = links.previous;
            }
            if let Some(previous) = links.previous.as_ref() {
                previous.links().next = links.next;
            } else {
                self.first = links.next;
            }
        }
    }

    pub fn node(&self) -> Option<Arc<Node>> {
        unsafe { self.first.as_ref() }.map(|lease| lease.node.clone())
    }

    // An address space that may still reach the memory.
    pub fn next_space(&self) -> Option<Weak<AddressSpace>> {
        self.iter()
            .find(|lease| unsafe { !lease.links().taken_back })
            .map(|lease| lease.space.clone())
    }

    pub fn mark_taken_back(&mut self, space: &Weak<AddressSpace>) {
        for lease in self.iter().filter(|lease| lease.space.ptr_eq(space)) {
            unsafe { lease.links().taken_back = true };
        }
    }

    fn iter(&self) -> impl Iterator<Item = &Lease> {
        let first = unsafe { self.first.as_ref() };
        core::iter::successors(first, |lease| unsafe { lease.links().next.as_ref() })
    }
}
