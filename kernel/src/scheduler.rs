use alloc::{boxed::Box, sync::Arc};
use core::{
    cell::UnsafeCell,
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};

use kelvos_abi::Error;

use crate::{
    arch, deadlines,
    list::List,
    memory::{stacks, tables},
    sync::{self, Event, Lock, Rank},
    thread::{ANY_CPU, BLOCKED, DEAD, Entry, NEW, PRIORITIES, READY, RUN, RUNNING, Thread},
};

pub const TICKS_PER_SECOND: u64 = 1000;
pub const SLICE_TICKS: u32 = 10;

struct Ready {
    queues: [List<Thread, RUN>; PRIORITIES],
    occupied: u32,
    running: Option<u8>,
}

impl Ready {
    fn push(&mut self, thread: Arc<Thread>, front: bool) {
        let priority = usize::from(thread.priority);
        self.occupied |= 1 << priority;
        if front {
            self.queues[priority].push_front(thread);
        } else {
            self.queues[priority].push_back(thread);
        }
    }

    fn pop(&mut self) -> Option<Arc<Thread>> {
        let priority = self.occupied.checked_ilog2()? as usize;
        let thread = self.queues[priority].pop();
        if self.queues[priority].is_empty() {
            self.occupied &= !(1 << priority);
        }
        thread
    }

    fn take_movable(&mut self) -> Option<Arc<Thread>> {
        let mut left = self.occupied;
        while let Some(priority) = left.checked_ilog2() {
            let queue = &mut self.queues[priority as usize];
            let thread = queue.remove(Thread::can_move);
            if queue.is_empty() {
                self.occupied &= !(1 << priority);
            }
            if thread.is_some() {
                return thread;
            }
            left &= !(1 << priority);
        }
        None
    }
}

struct Cpu {
    ready: Lock<Ready>,
    // Ready threads plus the running one, without idle.
    load: AtomicUsize,
    interrupts: AtomicU64,
    reschedule: AtomicBool,
    ticks: AtomicU64,
    halts: AtomicU64,
    local: UnsafeCell<Local>,
}

struct Local {
    current: Option<Arc<Thread>>,
    previous: Option<Arc<Thread>>,
    idle: Option<Arc<Thread>>,
}

unsafe impl Sync for Cpu {}

static CPUS: [Cpu; arch::MAX_CPUS] = [const {
    Cpu {
        ready: Lock::new(
            Rank::Ready,
            Ready {
                queues: [const { List::new() }; PRIORITIES],
                occupied: 0,
                running: None,
            },
        ),
        load: AtomicUsize::new(0),
        interrupts: AtomicU64::new(0),
        reschedule: AtomicBool::new(false),
        ticks: AtomicU64::new(0),
        halts: AtomicU64::new(0),
        local: UnsafeCell::new(Local {
            current: None,
            previous: None,
            idle: None,
        }),
    }
}; arch::MAX_CPUS];

static ONLINE: AtomicU64 = AtomicU64::new(0);
static ENDED: Lock<List<Thread, RUN>> = Lock::new(Rank::Ready, List::new());
static REAPER: Event = Event::new();

fn cpu() -> &'static Cpu {
    &CPUS[arch::cpu_id()]
}

// Only this CPU uses its Local, with interrupts off.
#[allow(clippy::mut_from_ref)]
fn local() -> &'static mut Local {
    unsafe { &mut *cpu().local.get() }
}

pub fn current() -> Arc<Thread> {
    local().current.clone().expect("no current thread")
}

pub fn start() -> ! {
    let idle = Thread::new(Entry::Kernel(Box::new(idle)), 0, None, None, None)
        .expect("no memory for the idle thread");
    idle.state.store(RUNNING, Ordering::Relaxed);
    idle.on_cpu.store(true, Ordering::Relaxed);
    let local = local();
    local.current = Some(idle.clone());
    local.idle = Some(idle.clone());
    ONLINE.fetch_or(1 << arch::cpu_id(), Ordering::Release);
    let mut unused = 0;
    unsafe { arch::switch_stack(&mut unused, *idle.stack_pointer.get()) };
    unreachable!()
}

fn idle() {
    loop {
        schedule();
        cpu().halts.fetch_add(1, Ordering::Relaxed);
        arch::wait_for_interrupt();
    }
}

pub fn schedule() {
    sync::assert_unlocked();
    let cpu = cpu();
    let local = local();
    cpu.reschedule.store(false, Ordering::Relaxed);
    let previous = local.current.clone().expect("no current thread");
    let idle = local.idle.as_ref().expect("no idle thread");

    let mut ready = cpu.ready.lock();
    if previous.state.load(Ordering::Acquire) == RUNNING && !Arc::ptr_eq(&previous, idle) {
        previous.state.store(READY, Ordering::Relaxed);
        let unfinished = previous.slice.load(Ordering::Relaxed) < SLICE_TICKS;
        ready.push(previous.clone(), unfinished);
        cpu.load.fetch_add(1, Ordering::Relaxed);
    }
    if ready.running.is_some() {
        cpu.load.fetch_sub(1, Ordering::Relaxed);
    }
    let mut next = ready.pop();
    if next.is_none() {
        ready.running = None;
        drop(ready);
        let taken = take_from_others();
        ready = cpu.ready.lock();
        if let Some(thread) = taken {
            ready.push(thread, false);
            cpu.load.fetch_add(1, Ordering::Relaxed);
        }
        next = ready.pop();
    }
    ready.running = next.as_ref().map(|thread| thread.priority);
    let next = next.unwrap_or_else(|| idle.clone());
    drop(ready);

    next.state.store(RUNNING, Ordering::Relaxed);
    if Arc::ptr_eq(&next, &previous) {
        return;
    }
    next.on_cpu.store(true, Ordering::Relaxed);
    switch_space(&previous, &next);
    if previous.space.is_some() {
        previous.float.save();
    }
    if next.space.is_some() {
        next.float.restore();
        arch::set_local(next.local.load(Ordering::Relaxed));
    }
    arch::set_kernel_stack(next.stack_top());
    let save = previous.stack_pointer.get();
    let load = unsafe { *next.stack_pointer.get() };
    local.current = Some(next);
    local.previous = Some(previous);
    unsafe { arch::switch_stack(save, load) };
    finish_switch();
}

fn switch_space(previous: &Thread, next: &Thread) {
    let root = |thread: &Thread| thread.space.as_ref().map(Arc::as_ptr);
    if root(previous) == root(next) {
        return;
    }
    match &next.space {
        Some(space) => space.enter(),
        None => arch::load_page_table(tables::kernel_root()),
    }
    if let Some(space) = &previous.space {
        space.left();
    }
}

pub fn finish_switch() {
    if let Some(previous) = local().previous.take() {
        previous.on_cpu.store(false, Ordering::Release);
        if previous.is_dead() {
            ENDED.lock().push_back(previous);
            REAPER.signal();
        }
    }
}

pub fn flush_online_cpus() {
    arch::flush_cpus(&ONLINE);
}

pub fn wake_reaper() {
    REAPER.signal();
}

pub fn reap(more: fn()) {
    loop {
        REAPER.wait();
        loop {
            let ended = ENDED.lock().pop();
            let Some(thread) = ended else { break };
            if let Some(owner) = &thread.owner {
                owner.thread_ended();
            }
            thread.watchers.finish();
            drop(thread);
            more();
        }
        more();
        stacks::trim();
    }
}

pub fn yield_now() {
    current().slice.store(SLICE_TICKS, Ordering::Relaxed);
    schedule();
}

// Long work calls this between steps, with no lock held.
pub fn let_others_run() {
    sync::assert_unlocked();
    arch::take_interrupts();
}

pub fn exit() -> ! {
    current().state.store(DEAD, Ordering::Release);
    schedule();
    unreachable!()
}

pub fn wake(thread: &Arc<Thread>) -> bool {
    make_ready(thread, BLOCKED)
}

pub fn start_thread(thread: &Arc<Thread>) -> bool {
    make_ready(thread, NEW)
}

fn make_ready(thread: &Arc<Thread>, from: u8) -> bool {
    let woken = thread
        .state
        .compare_exchange(from, READY, Ordering::SeqCst, Ordering::Relaxed)
        .is_ok();
    if woken {
        enqueue(thread, choose_cpu(thread));
    }
    woken
}

pub fn online() -> impl Iterator<Item = usize> {
    let online = ONLINE.load(Ordering::Acquire);
    (0..arch::MAX_CPUS).filter(move |&cpu| online & 1 << cpu != 0)
}

fn choose_cpu(thread: &Thread) -> usize {
    let last = thread.cpu.load(Ordering::Relaxed);
    // Its registers are not saved yet, so no other CPU may run it.
    if thread.on_cpu.load(Ordering::Acquire) {
        return last;
    }
    let pinned = thread.pinned.load(Ordering::Relaxed);
    if pinned != ANY_CPU {
        return pinned;
    }
    let load = |cpu: usize| CPUS[cpu].load.load(Ordering::Relaxed);
    let best = online().min_by_key(|&cpu| load(cpu)).unwrap_or(last);
    if load(best) < load(last) { best } else { last }
}

fn busy_others() -> impl Iterator<Item = usize> {
    let this = arch::cpu_id();
    let has_waiting = |cpu: usize| CPUS[cpu].load.load(Ordering::Relaxed) > 1;
    online().filter(move |&cpu| cpu != this && has_waiting(cpu))
}

// For a CPU with nothing to do. It must not hold its own queue.
fn take_from_others() -> Option<Arc<Thread>> {
    busy_others().find_map(|other| {
        let other = &CPUS[other];
        let mut ready = other.ready.lock();
        let thread = ready.take_movable()?;
        other.load.fetch_sub(1, Ordering::Relaxed);
        thread.cpu.store(arch::cpu_id(), Ordering::Relaxed);
        Some(thread)
    })
}

fn enqueue(thread: &Arc<Thread>, target: usize) {
    let cpu = &CPUS[target];
    thread.cpu.store(target, Ordering::Relaxed);
    let mut ready = cpu.ready.lock();
    ready.push(thread.clone(), false);
    cpu.load.fetch_add(1, Ordering::Relaxed);
    let preempts = Some(thread.priority) > ready.running;
    drop(ready);
    if preempts {
        cpu.reschedule.store(true, Ordering::Release);
        if target != arch::cpu_id() {
            arch::apic::send(target, arch::apic::RESCHEDULE);
        }
    }
}

pub fn interrupt(thread: &Thread) {
    let cpu = thread.cpu.load(Ordering::Relaxed);
    if thread.on_cpu.load(Ordering::Acquire) && cpu != arch::cpu_id() {
        poke(cpu);
    }
}

pub fn poke(cpu: usize) {
    arch::apic::send(cpu, arch::apic::RESCHEDULE);
}

pub fn is_dying() -> bool {
    let owner = &current().owner;
    owner.as_ref().is_some_and(|owner| owner.is_dying())
}

pub fn may_wait(deadline: u64) -> Result<(), Error> {
    if is_dying() {
        Err(Error::BadState)
    } else if deadline == 0 {
        Err(Error::WouldBlock)
    } else if arch::now() >= deadline {
        Err(Error::TimedOut)
    } else {
        Ok(())
    }
}

// Call this with the object locked, then unlock it and call `wait`.
pub fn begin_wait() {
    current().state.swap(BLOCKED, Ordering::SeqCst);
}

pub fn wait(deadline: u64) {
    let current = current();
    // The process may have been killed before this thread was blocked.
    if is_dying() {
        wake(&current);
    }
    if deadline != u64::MAX {
        deadlines::add(deadline, &current);
    }
    schedule();
    if deadline != u64::MAX {
        deadlines::cancel(&current);
    }
}

pub fn sleep_until(deadline: u64) {
    while arch::now() < deadline {
        begin_wait();
        wait(deadline);
    }
}

pub fn sleep(nanoseconds: u64) {
    sleep_until(arch::now() + nanoseconds);
}

pub fn tick() {
    let cpu = cpu();
    cpu.ticks.fetch_add(1, Ordering::Relaxed);
    if arch::cpu_id() == 0 {
        deadlines::wake_expired(arch::now());
    }

    let current = current();
    current.ticks.fetch_add(1, Ordering::Relaxed);
    let idle = local().idle.as_ref();
    if idle.is_some_and(|idle| Arc::ptr_eq(idle, &current)) && busy_others().next().is_some() {
        cpu.reschedule.store(true, Ordering::Relaxed);
    }
    if current.slice.fetch_sub(1, Ordering::Relaxed) == 1 {
        current.slice.store(SLICE_TICKS, Ordering::Relaxed);
        cpu.reschedule.store(true, Ordering::Relaxed);
    }
}

pub fn poked() {
    cpu().interrupts.fetch_add(1, Ordering::Relaxed);
    leave();
}

pub fn leave_to_user() {
    loop {
        if is_dying() {
            exit();
        }
        if !cpu().reschedule.load(Ordering::Relaxed) {
            return;
        }
        schedule();
    }
}

pub fn leave() {
    if cpu().reschedule.load(Ordering::Relaxed) {
        schedule();
    }
}
