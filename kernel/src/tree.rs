use alloc::sync::Arc;
use core::{
    cell::UnsafeCell,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

use kelvos_abi::Error;

use crate::{
    handles::Target,
    lease::{Lease, Leases},
    memory::{
        account::{Account, Charge},
        heap,
    },
    scheduler,
    sync::{Lock, Rank},
};

const DEEPEST: u8 = 16;
const BATCH: usize = 64;

static TREE: Lock<()> = Lock::new(Rank::Tree, ());

// One node for each handle. It stays in the tree while it has children.
pub struct Node {
    state: Lock<State>,
    revoked: AtomicBool,
    links: UnsafeCell<Links>,
    _charge: Charge,
}

struct State {
    // Empty once the handle is closed or revoked.
    target: Option<Target>,
    // Mappings made with the handle. They can outlive it.
    leases: Leases,
}

// Protected by TREE. The pointers are valid because a node unlinks itself when dropped.
struct Links {
    parent: Option<Arc<Node>>,
    first_child: *const Node,
    previous: *const Node,
    next: *const Node,
    linked: bool,
    depth: u8,
    revoking: u32,
}

unsafe impl Send for Node {}
unsafe impl Sync for Node {}

impl Node {
    pub fn new(account: &Arc<Account>) -> Result<Arc<Self>, Error> {
        let links = Links {
            parent: None,
            first_child: ptr::null(),
            previous: ptr::null(),
            next: ptr::null(),
            linked: false,
            depth: 1,
            revoking: 0,
        };
        let state = State {
            target: None,
            leases: Leases::new(),
        };
        Arc::try_new(Self {
            state: Lock::new(Rank::Node, state),
            revoked: AtomicBool::new(false),
            links: UnsafeCell::new(links),
            _charge: account.charge(heap::arc_cost::<Self>())?,
        })
        .map_err(|_| Error::NoMemory)
    }

    // Stands above all shareable memory of a process, and has no handle.
    pub fn origin(account: &Arc<Account>) -> Result<Arc<Self>, Error> {
        let node = Self::new(account)?;
        let tree = TREE.lock();
        unsafe { node.links().depth = 0 };
        drop(tree);
        Ok(node)
    }

    pub fn set(&self, target: Target) {
        self.state.lock().target = Some(target);
    }

    pub fn take(&self) -> Option<Target> {
        self.state.lock().target.take()
    }

    pub fn with<T>(&self, work: impl FnOnce(&Target) -> T) -> Result<T, Error> {
        self.state
            .lock()
            .target
            .as_ref()
            .map(work)
            .ok_or(Error::BadHandle)
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().target.is_none()
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::SeqCst)
    }

    pub fn add_lease(&self, lease: &Arc<Lease>) -> Result<(), Error> {
        let mut state = self.state.lock();
        if state.target.is_none() {
            return Err(Error::BadHandle);
        }
        state.leases.add(lease);
        Ok(())
    }

    pub fn remove_lease(&self, lease: &Lease) {
        self.state.lock().leases.remove(lease);
    }

    // The node itself, if memory was mapped with it.
    fn leased(&self) -> Option<Arc<Node>> {
        self.state.lock().leases.node()
    }

    // Two revokes may do this together. Each returns only when all access has ended.
    fn take_back_memory(&self) {
        loop {
            let next = self.state.lock().leases.next_space();
            let Some(space) = next else { return };
            if let Some(space) = space.upgrade() {
                space.take_back(self);
            }
            self.state.lock().leases.mark_taken_back(&space);
            scheduler::let_others_run();
        }
    }

    #[allow(clippy::mut_from_ref)]
    unsafe fn links(&self) -> &mut Links {
        unsafe { &mut *self.links.get() }
    }

    unsafe fn unlink(&self) {
        unsafe {
            let links = self.links();
            if !links.linked {
                return;
            }
            links.linked = false;
            if let Some(next) = links.next.as_ref() {
                next.links().previous = links.previous;
            }
            if let Some(previous) = links.previous.as_ref() {
                previous.links().next = links.next;
            } else if let Some(parent) = &links.parent {
                parent.links().first_child = links.next;
            }
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let tree = TREE.lock();
        unsafe { self.unlink() };
        drop(tree);
    }
}

pub fn link(parent: &Arc<Node>, child: &Arc<Node>) -> Result<(), Error> {
    let _tree = TREE.lock();
    unsafe {
        let above = parent.links();
        if parent.is_revoked() {
            return Err(Error::BadHandle);
        }
        let mut next = Some(parent);
        while let Some(node) = next {
            if node.links().revoking > 0 {
                return Err(Error::BadState);
            }
            next = node.links().parent.as_ref();
        }
        if above.depth == DEEPEST {
            return Err(Error::Limit);
        }
        let links = child.links();
        links.depth = above.depth + 1;
        links.parent = Some(parent.clone());
        links.next = above.first_child;
        links.linked = true;
        if let Some(sibling) = above.first_child.as_ref() {
            sibling.links().previous = Arc::as_ptr(child);
        }
        above.first_child = Arc::as_ptr(child);
    }
    Ok(())
}

pub fn revoke(top: &Arc<Node>) {
    let tree = TREE.lock();
    unsafe { top.links().revoking += 1 };
    drop(tree);
    loop {
        // Objects and parents are dropped after the lock is released.
        let mut removed = [const { None }; BATCH];
        let mut leased = None;
        let tree = TREE.lock();
        for place in &mut removed {
            unsafe {
                let mut leaf: &Node = top;
                while let Some(child) = leaf.links().first_child.as_ref() {
                    leaf = child;
                }
                if ptr::eq(leaf, &**top) {
                    top.links().revoking -= 1;
                    return;
                }
                leaf.revoked.store(true, Ordering::SeqCst);
                let target = leaf.take();
                leased = leaf.leased();
                if leased.is_some() {
                    *place = Some((target, None));
                    break;
                }
                leaf.unlink();
                // A handle that stays in a table must not keep the nodes above it.
                *place = Some((target, leaf.links().parent.take()));
            }
        }
        drop(tree);
        if let Some(node) = leased {
            node.take_back_memory();
            // Until here, another revoke of this branch finds the node and helps.
            let tree = TREE.lock();
            let parent = unsafe {
                node.unlink();
                node.links().parent.take()
            };
            drop(tree);
            drop(parent);
        }
        drop(removed);
        scheduler::let_others_run();
    }
}
