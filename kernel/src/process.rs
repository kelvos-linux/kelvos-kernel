use alloc::{
    boxed::Box,
    sync::{Arc, Weak},
    vec::Vec,
};
use core::{
    any::Any,
    fmt,
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};

use kelvos_abi::{
    BOOT_MAGIC, BOOT_MODULES, BootInfo, BootModule, Error, Handle, PAGE_SIZE, ProcessStatus,
    USER_END, USER_START, VERSION, rights, state,
};
use kelvos_elf::Program;

use crate::{
    arch, boot, deadlines,
    device::DevicePermit,
    handles::{Entry, HandleTable, Kind, Object, Source},
    ipc::Endpoint,
    log::Limiter,
    memory::{
        account::{Account, Charge, SpawnPermit},
        frames, heap,
        object::MemoryObject,
        page_up,
        space::AddressSpace,
        stacks,
    },
    notification::Watchers,
    scheduler,
    sync::{Event, Lock, Rank},
    thread::{self, HIGHEST, NORMAL, Owner, Thread},
    tree::{self, Node},
};

const STACK_SIZE: u64 = 64 * 1024;
const STACK_TOP: u64 = 0x7fff_0000_0000;
const BOOT_INFO: u64 = 0x7fff_1000_0000;
const MOST_THREADS: usize = 256;

pub struct Process {
    pub id: u64,
    pub account: Arc<Account>,
    pub max_priority: u8,
    pub space: Arc<AddressSpace>,
    // Above all shareable memory that the process creates.
    pub origin: Arc<Node>,
    // None once the process has ended.
    handles: Lock<Option<Box<HandleTable>>>,
    dying: AtomicBool,
    dead: AtomicBool,
    life: Lock<Life>,
    pub watchers: Watchers,
}

struct Member {
    thread: Weak<Thread>,
    // The memory of a thread stays until it leaves the list.
    _charge: Charge,
}

struct Life {
    threads: Vec<Member>,
    running: usize,
    started: bool,
    status: ProcessStatus,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static ALIVE: AtomicUsize = AtomicUsize::new(0);
static ALL_ENDED: Event = Event::new();
static FAULTS: Lock<Limiter> = Lock::new(Rank::Object, Limiter::new());
static LEFT_BEHIND: Lock<Option<Box<HandleTable>>> = Lock::new(Rank::Ready, None);

const RUNNING: ProcessStatus = ProcessStatus {
    state: state::RUNNING,
    code: 0,
};

impl Process {
    pub fn new(account: Arc<Account>, max_priority: u8) -> Result<Arc<Self>, Error> {
        let cost = heap::arc_cost::<Self>()
            + heap::arc_cost::<Account>()
            + heap::cost(size_of::<HandleTable>());
        let table = HandleTable::new(account.charge(cost)?);
        let table = Box::try_new(table).map_err(|_| Error::NoMemory)?;
        let process = Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            space: AddressSpace::new(&account)?,
            origin: Node::origin(&account)?,
            account,
            max_priority,
            handles: Lock::new(Rank::Handles, Some(table)),
            dying: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            watchers: Watchers::new(),
            life: Lock::new(
                Rank::Process,
                Life {
                    threads: Vec::new(),
                    running: 0,
                    started: false,
                    status: RUNNING,
                },
            ),
        };
        Arc::try_new(process).map_err(|_| Error::NoMemory)
    }

    pub fn create_thread(
        self: &Arc<Self>,
        entry: u64,
        stack: u64,
        argument: u64,
        priority: u8,
    ) -> Result<Arc<Thread>, Error> {
        let in_user_space = |address| (USER_START..=USER_END).contains(&address);
        if !in_user_space(entry) || !in_user_space(stack) {
            return Err(Error::InvalidArgument);
        }
        let ended = |member: &Member| member.thread.strong_count() == 0;
        self.life.lock().threads.retain(|member| !ended(member));
        let charge = self.account.charge(stacks::COST + deadlines::COST)?;
        let member_cost = heap::arc_cost::<Thread>() + heap::cost(4 * size_of::<Member>());
        let member_charge = self.account.charge(member_cost)?;
        let start = thread::Entry::User {
            entry,
            stack,
            argument,
        };
        let space = Some(self.space.clone());
        let thread = Thread::new(start, priority, space, Some(self.clone()), Some(charge))
            .ok_or(Error::NoMemory)?;

        let mut life = self.life.lock();
        if self.is_dying() {
            return Err(Error::BadState);
        }
        life.threads.retain(|member| !ended(member));
        if life.threads.len() >= MOST_THREADS {
            return Err(Error::Limit);
        }
        life.threads.try_reserve(1).map_err(|_| Error::NoMemory)?;
        life.threads.push(Member {
            thread: Arc::downgrade(&thread),
            _charge: member_charge,
        });
        drop(life);
        Ok(thread)
    }

    pub fn start_thread(&self, thread: &Arc<Thread>) -> Result<(), Error> {
        let mut life = self.life.lock();
        if self.is_dying() || !scheduler::start_thread(thread) {
            return Err(Error::BadState);
        }
        life.running += 1;
        if !life.started {
            life.started = true;
            ALIVE.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    pub fn end(&self, state: u32, code: u32) {
        let mut life = self.life.lock();
        if self.dying.swap(true, Ordering::SeqCst) {
            return;
        }
        life.status = ProcessStatus { state, code };
        for thread in life.threads.iter().filter_map(|m| m.thread.upgrade()) {
            if !scheduler::wake(&thread) {
                scheduler::interrupt(&thread);
            }
        }
        let running = life.running;
        drop(life);
        if running == 0 {
            self.clean_up();
        }
    }

    fn clean_up(&self) {
        let handles = self.handles.lock().take();
        drop(handles);
        self.space.close();
        // Nobody keeps memory of a process that has ended.
        tree::revoke(&self.origin);
        self.account.end();
        self.dead.store(true, Ordering::Release);
        let mut life = self.life.lock();
        let started = life.started;
        let threads = core::mem::take(&mut life.threads);
        drop(life);
        for thread in threads.iter().filter_map(|m| m.thread.upgrade()) {
            // The others are told once they have ended.
            if thread.state.load(Ordering::Relaxed) == thread::NEW {
                thread.watchers.finish();
            }
        }
        self.watchers.finish();
        if started && ALIVE.fetch_sub(1, Ordering::Relaxed) == 1 {
            ALL_ENDED.signal();
        }
    }

    fn is_waiting_to_start(&self) -> bool {
        let life = self.life.lock();
        !life.started && !self.is_dying()
    }

    // Processes that never start could otherwise hold each other forever.
    pub fn may_hold(&self, object: &Object) -> bool {
        let other = match object {
            Object::Process(process) => process.clone(),
            Object::Thread(thread) => of_thread(thread),
            _ => return true,
        };
        other.id < self.id || !self.is_waiting_to_start() || !other.is_waiting_to_start()
    }

    pub fn status(&self) -> ProcessStatus {
        if self.dead.load(Ordering::Acquire) {
            self.life.lock().status
        } else {
            RUNNING
        }
    }

    pub fn insert(&self, object: Object, rights: u64) -> Result<u64, Error> {
        self.insert_entry(Entry::new(&self.account, object, rights)?)
    }

    pub fn insert_entry(&self, entry: Entry) -> Result<u64, Error> {
        let mut handles = self.handles.lock();
        let result = match handles.as_mut() {
            Some(table) => match table.reserve(1) {
                Ok(()) => Ok(table.insert(entry)),
                Err(error) => Err(error),
            },
            None => Err(Error::BadState),
        };
        // On failure the object is dropped after the lock is released.
        drop(handles);
        result
    }

    pub fn insert_all_rights(&self, object: Object) -> Result<u64, Error> {
        let rights = object.all_rights();
        self.insert(object, rights)
    }

    // The new handle goes away when `parent` is revoked.
    pub fn insert_below(&self, parent: &Arc<Node>, object: Object) -> Result<u64, Error> {
        let rights = object.all_rights();
        let entry = Entry::new(&self.account, object, rights)?;
        tree::link(parent, &entry.node)?;
        self.insert_entry(entry)
    }

    pub fn source(&self, handle: u64) -> Result<Source, Error> {
        let mut handles = self.handles.lock();
        let table = handles.as_mut().ok_or(Error::BadState)?;
        Source::of(table.get(handle)?)
    }

    pub fn find<T: Kind>(&self, handle: u64, rights: u64) -> Result<Arc<T>, Error> {
        let mut handles = self.handles.lock();
        let table = handles.as_mut().ok_or(Error::BadState)?;
        let entry = table.get(handle)?;
        let object = entry.node.with(|target| T::of(&target.object).cloned())?;
        let object = object.ok_or(Error::WrongType)?;
        entry.need(rights)?;
        Ok(object)
    }

    pub fn find_endpoint(&self, handle: u64, rights: u64) -> Result<(Arc<Endpoint>, u64), Error> {
        let source = self.source(handle)?;
        let endpoint = Endpoint::of(&source.object).ok_or(Error::WrongType)?;
        source.need(rights)?;
        Ok((endpoint.clone(), source.badge))
    }

    pub fn reserve_handles(&self, count: usize) -> Result<(), Error> {
        let mut handles = self.handles.lock();
        handles.as_mut().ok_or(Error::BadState)?.reserve(count)
    }

    pub fn release_handles(&self, count: usize) {
        if let Some(table) = self.handles.lock().as_mut() {
            table.release(count);
        }
    }

    // Uses up N reserved slots. An empty entry gives 0.
    pub fn fill_reserved<const N: usize>(
        &self,
        mut entries: [Option<Entry>; N],
    ) -> Result<[u64; N], Error> {
        let mut handles = self.handles.lock();
        let table = handles.as_mut().ok_or(Error::BadState)?;
        let mut result = [0; N];
        for (handle, entry) in result.iter_mut().zip(&mut entries) {
            // A handle in a message may have been revoked.
            match entry.take_if(|entry| !entry.node.is_empty()) {
                Some(entry) => *handle = table.insert(entry),
                None => table.release(1),
            }
        }
        Ok(result)
    }

    // Takes all of them or none. 0 means no handle.
    pub fn take_out<const N: usize>(
        &self,
        list: &[u64; N],
        check: impl Fn(usize, &Entry) -> Result<(), Error>,
    ) -> Result<[Option<Entry>; N], Error> {
        let mut entries = [const { None }; N];
        let mut handles = self.handles.lock();
        let table = handles.as_mut().ok_or(Error::BadState)?;
        for (index, &handle) in list.iter().enumerate().filter(|(_, handle)| **handle != 0) {
            let checked = table.get(handle).and_then(|entry| check(index, entry));
            if let Err(error) = checked {
                for (&handle, entry) in list.iter().zip(&mut entries) {
                    if let Some(entry) = entry.take() {
                        table.put_back(handle, entry);
                    }
                }
                return Err(error);
            }
            entries[index] = table.take_out(handle);
        }
        Ok(entries)
    }

    pub fn put_back<const N: usize>(&self, list: &[u64; N], mut entries: [Option<Entry>; N]) {
        if let Some(table) = self.handles.lock().as_mut() {
            for (&handle, entry) in list.iter().zip(&mut entries) {
                if let Some(entry) = entry.take() {
                    table.put_back(handle, entry);
                }
            }
        }
    }

    pub fn forget(&self, list: &[u64]) {
        if let Some(table) = self.handles.lock().as_mut() {
            for &handle in list.iter().filter(|handle| **handle != 0) {
                table.forget(handle);
            }
        }
    }

    pub fn find_process(self: &Arc<Self>, handle: u64, right: u64) -> Result<Arc<Self>, Error> {
        if handle != Handle::SELF_PROCESS.0 {
            return self.find(handle, right);
        }
        if right == rights::MANAGE {
            Ok(self.clone())
        } else {
            Err(Error::AccessDenied)
        }
    }

    pub fn close(&self, handle: u64) -> Result<(), Error> {
        let mut handles = self.handles.lock();
        let table = handles.as_mut().ok_or(Error::BadState)?;
        let entry = table.remove(handle)?;
        drop(handles);
        entry.node.with(|_| ())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // The reaper drops these, so a chain of processes cannot use up the stack.
        let handles = self.handles.lock().take();
        if let Some(mut table) = handles {
            let mut list = LEFT_BEHIND.lock();
            table.next = list.take();
            *list = Some(table);
            drop(list);
            scheduler::wake_reaper();
        }
    }
}

pub fn reap() {
    loop {
        let mut list = LEFT_BEHIND.lock();
        let Some(mut table) = list.take() else { return };
        *list = table.next.take();
        drop(list);
        drop(table);
    }
}

impl Owner for Process {
    fn is_dying(&self) -> bool {
        self.dying.load(Ordering::SeqCst)
    }

    fn thread_ended(&self) {
        let mut life = self.life.lock();
        life.running -= 1;
        if life.running > 0 {
            return;
        }
        if !self.dying.swap(true, Ordering::Release) {
            life.status = ProcessStatus {
                state: state::EXITED,
                code: 0,
            };
        }
        drop(life);
        self.clean_up();
    }
}

pub fn of_thread(thread: &Thread) -> Arc<Process> {
    let owner: Arc<dyn Any + Send + Sync> = thread.owner.clone().expect("not a user thread");
    owner.downcast().expect("unknown thread owner")
}

pub fn current() -> Arc<Process> {
    of_thread(&scheduler::current())
}

pub fn user_fault(vector: u32, text: fmt::Arguments) {
    let process = current();
    let allowed = FAULTS.lock().allow(arch::now());
    if let Some(hidden) = allowed {
        if hidden > 0 {
            crate::println!("{hidden} more crashes were not shown");
        }
        crate::println!("process {} stopped: {text}", process.id);
    }
    process.end(state::FAULTED, vector);
}

fn load(process: &Process, file: &[u8]) -> Result<u64, Error> {
    let program = Program::parse(file).map_err(|_| Error::InvalidArgument)?;
    let space = &process.space;
    for segment in program.segments() {
        let memory = MemoryObject::new(&process.account, segment.size)?;
        memory.write(0, segment.data);
        space.map(
            &memory,
            0,
            segment.address,
            segment.size,
            segment.protection,
        )?;
    }
    let stack = MemoryObject::new(&process.account, STACK_SIZE)?;
    let access = rights::READ | rights::WRITE;
    space.map(&stack, 0, STACK_TOP - STACK_SIZE, STACK_SIZE, access)?;
    Ok(program.entry)
}

fn boot_info(process: &Process, budget: u64) -> Result<BootInfo, Error> {
    let permit = SpawnPermit::new(budget)?;
    let devices = Arc::try_new(DevicePermit).map_err(|_| Error::NoMemory)?;
    let empty = BootModule {
        memory: Handle::INVALID,
        size: 0,
        name: [0; 32],
    };
    let mut info = BootInfo {
        magic: BOOT_MAGIC,
        abi_version: VERSION as u32,
        size: size_of::<BootInfo>() as u32,
        spawn_permit: Handle(process.insert_all_rights(Object::SpawnPermit(permit))?),
        module_count: 0,
        reserved: 0,
        modules: [empty; BOOT_MODULES],
        device_permit: Handle(process.insert_all_rights(Object::DevicePermit(devices))?),
    };
    for ((name, file), module) in boot::modules().zip(&mut info.modules) {
        let memory = MemoryObject::new(&process.account, page_up(file.len() as u64))?;
        memory.write(0, file);
        let access = rights::DUPLICATE | rights::READ | rights::EXECUTE;
        module.memory = Handle(process.insert(Object::Memory(memory), access)?);
        module.size = file.len() as u64;
        let length = name.len().min(module.name.len());
        module.name[..length].copy_from_slice(&name.as_bytes()[..length]);
        info.module_count += 1;
    }
    Ok(info)
}

pub fn start_first(name: &str) -> Result<Arc<Process>, Error> {
    let (_, file) = boot::modules()
        .find(|(module, _)| *module == name)
        .ok_or(Error::InvalidArgument)?;
    let free = frames::free_count() * PAGE_SIZE;
    let process = Process::new(Account::new(free / 4)?, HIGHEST)?;
    let entry = load(&process, file)?;

    let info = boot_info(&process, free / 2)?;
    let bytes =
        unsafe { core::slice::from_raw_parts((&raw const info).cast(), size_of::<BootInfo>()) };
    let page = MemoryObject::new(&process.account, PAGE_SIZE)?;
    page.write(0, bytes);
    process
        .space
        .map(&page, 0, BOOT_INFO, PAGE_SIZE, rights::READ)?;

    let thread = process.create_thread(entry, STACK_TOP, BOOT_INFO, NORMAL)?;
    process.start_thread(&thread)?;
    Ok(process)
}

pub fn wait(process: &Process) -> ProcessStatus {
    while process.status().state == state::RUNNING {
        scheduler::sleep(1_000_000);
    }
    process.status()
}

pub fn wait_for_all() {
    while ALIVE.load(Ordering::Relaxed) > 0 {
        ALL_ENDED.wait();
    }
}
