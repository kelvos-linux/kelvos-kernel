use alloc::sync::Arc;
use core::{cell::UnsafeCell, ptr};

use kelvos_abi::Error;

use crate::{
    handles::Target,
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
    // Empty once the handle is closed or revoked.
    target: Lock<Option<Target>>,
    links: UnsafeCell<Links>,
    _charge: Charge,
}

// Protected by TREE. The pointers are valid because a node unlinks itself when dropped.
struct Links {
    parent: Option<Arc<Node>>,
    first_child: *const Node,
    previous: *const Node,
    next: *const Node,
    linked: bool,
    revoked: bool,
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
            revoked: false,
            depth: 1,
            revoking: 0,
        };
        Arc::try_new(Self {
            target: Lock::new(Rank::Node, None),
            links: UnsafeCell::new(links),
            _charge: account.charge(heap::arc_cost::<Self>())?,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn set(&self, target: Target) {
        *self.target.lock() = Some(target);
    }

    pub fn take(&self) -> Option<Target> {
        self.target.lock().take()
    }

    pub fn with<T>(&self, work: impl FnOnce(&Target) -> T) -> Result<T, Error> {
        self.target
            .lock()
            .as_ref()
            .map(work)
            .ok_or(Error::BadHandle)
    }

    pub fn is_empty(&self) -> bool {
        self.target.lock().is_none()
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
        if above.revoked {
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
        // Objects are dropped after the lock is released.
        let mut removed = [const { None }; BATCH];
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
                leaf.links().revoked = true;
                *place = leaf.take();
                leaf.unlink();
            }
        }
        drop(tree);
        drop(removed);
        scheduler::let_others_run();
    }
}
