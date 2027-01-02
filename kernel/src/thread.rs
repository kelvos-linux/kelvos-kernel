use alloc::{boxed::Box, sync::Arc};
use core::{
    any::Any,
    cell::UnsafeCell,
    sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use crate::{
    arch,
    deadlines::Place,
    list::Linked,
    memory::{account::Charge, space::AddressSpace, stacks::Stack},
    notification::Watchers,
    scheduler,
};

pub const RUNNING: u8 = 0;
pub const READY: u8 = 1;
pub const BLOCKED: u8 = 2;
pub const DEAD: u8 = 3;
pub const NEW: u8 = 4;

pub const RUN: usize = 0;
pub const WAIT: usize = 1;

pub const ANY_CPU: usize = usize::MAX;
pub const PRIORITIES: usize = 32;
pub const HIGHEST: u8 = 31;
pub const NORMAL: u8 = 16;

pub enum Entry {
    Kernel(Box<dyn FnOnce() + Send>),
    User {
        entry: u64,
        stack: u64,
        argument: u64,
    },
}

pub trait Owner: Any + Send + Sync {
    fn is_dying(&self) -> bool;
    fn thread_ended(&self);
}

pub struct Thread {
    pub owner: Option<Arc<dyn Owner>>,
    _charge: Option<Charge>,
    pub float: arch::FloatState,
    pub priority: u8,
    pub space: Option<Arc<AddressSpace>>,
    pub state: AtomicU8,
    pub on_cpu: AtomicBool,
    pub cpu: AtomicUsize,
    pub pinned: AtomicUsize,
    pub slice: AtomicU32,
    pub ticks: AtomicU64,
    pub stack_pointer: UnsafeCell<u64>,
    links: [UnsafeCell<Option<Arc<Thread>>>; 2],
    pub wait_mask: AtomicU64,
    // Where the program keeps the data of this thread.
    pub local: AtomicU64,
    pub place: Place,
    pub watchers: Watchers,
    stack: Stack,
    entry: UnsafeCell<Option<Entry>>,
}

unsafe impl Send for Thread {}
unsafe impl Sync for Thread {}

impl Linked<RUN> for Thread {
    fn link(&self) -> &UnsafeCell<Option<Arc<Self>>> {
        &self.links[RUN]
    }
}

impl Linked<WAIT> for Thread {
    fn link(&self) -> &UnsafeCell<Option<Arc<Self>>> {
        &self.links[WAIT]
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        self.watchers.finish();
    }
}

impl Thread {
    pub fn new(
        entry: Entry,
        priority: u8,
        space: Option<Arc<AddressSpace>>,
        owner: Option<Arc<dyn Owner>>,
        charge: Option<Charge>,
    ) -> Option<Arc<Self>> {
        let stack = Stack::new()?;
        let stack_pointer = unsafe { arch::prepare_stack(stack.top(), start) };
        Arc::try_new(Self {
            owner,
            _charge: charge,
            float: arch::FloatState::new(),
            priority,
            space,
            state: AtomicU8::new(NEW),
            on_cpu: AtomicBool::new(false),
            cpu: AtomicUsize::new(arch::cpu_id()),
            pinned: AtomicUsize::new(ANY_CPU),
            slice: AtomicU32::new(scheduler::SLICE_TICKS),
            ticks: AtomicU64::new(0),
            stack_pointer: UnsafeCell::new(stack_pointer),
            links: [const { UnsafeCell::new(None) }; 2],
            wait_mask: AtomicU64::new(0),
            local: AtomicU64::new(0),
            place: Place::new()?,
            watchers: Watchers::new(),
            stack,
            entry: UnsafeCell::new(Some(entry)),
        })
        .ok()
    }

    pub fn stack_top(&self) -> u64 {
        self.stack.top()
    }

    pub fn is(&self, other: &Self) -> bool {
        core::ptr::eq(self, other)
    }

    // For a waiting thread. Its registers must be saved first.
    pub fn can_move(&self) -> bool {
        self.pinned.load(Ordering::Relaxed) == ANY_CPU && !self.on_cpu.load(Ordering::Acquire)
    }

    pub fn is_dead(&self) -> bool {
        self.state.load(Ordering::Acquire) == DEAD
    }
}

extern "C" fn start() -> ! {
    scheduler::finish_switch();
    let entry = unsafe { (*scheduler::current().entry.get()).take() };
    match entry.expect("thread started twice") {
        Entry::Kernel(work) => work(),
        Entry::User {
            entry,
            stack,
            argument,
        } => arch::enter_user(entry, stack, argument),
    }
    scheduler::exit()
}

pub struct Options {
    pub priority: u8,
    pub cpu: usize,
    pub space: Option<Arc<AddressSpace>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            priority: NORMAL,
            cpu: ANY_CPU,
            space: None,
        }
    }
}

pub fn spawn_with(options: Options, entry: impl FnOnce() + Send + 'static) -> Arc<Thread> {
    let thread = Thread::new(
        Entry::Kernel(Box::new(entry)),
        options.priority,
        options.space,
        None,
        None,
    )
    .expect("no memory for a kernel thread");
    thread.pinned.store(options.cpu, Ordering::Relaxed);
    scheduler::start_thread(&thread);
    thread
}

pub fn spawn(entry: impl FnOnce() + Send + 'static) -> Arc<Thread> {
    spawn_with(Options::default(), entry)
}
