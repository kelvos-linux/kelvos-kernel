use alloc::sync::Arc;
use core::{cell::UnsafeCell, ptr};

// The lock around the list also protects the links of its items.
pub trait Linked<const LINK: usize>: Sized {
    fn link(&self) -> &UnsafeCell<Option<Arc<Self>>>;
}

pub struct List<T, const LINK: usize> {
    head: Option<Arc<T>>,
    tail: *const T,
}

unsafe impl<T: Send + Sync, const LINK: usize> Send for List<T, LINK> {}

impl<T, const LINK: usize> List<T, LINK> {
    pub const fn new() -> Self {
        Self {
            head: None,
            tail: ptr::null(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.head.is_none()
    }
}

impl<T: Linked<LINK>, const LINK: usize> List<T, LINK> {
    pub fn push_back(&mut self, item: Arc<T>) {
        let pointer = Arc::as_ptr(&item);
        if self.head.is_none() {
            self.head = Some(item);
        } else {
            unsafe { *(*self.tail).link().get() = Some(item) };
        }
        self.tail = pointer;
    }

    pub fn push_front(&mut self, item: Arc<T>) {
        let Some(head) = self.head.take() else {
            return self.push_back(item);
        };
        unsafe { *item.link().get() = Some(head) };
        self.head = Some(item);
    }

    pub fn pop(&mut self) -> Option<Arc<T>> {
        let item = self.head.take()?;
        self.head = unsafe { (*item.link().get()).take() };
        Some(item)
    }

    pub fn remove(&mut self, matches: impl Fn(&T) -> bool) -> Option<Arc<T>> {
        let mut previous = ptr::null();
        let mut place: *mut Option<Arc<T>> = &mut self.head;
        unsafe {
            while let Some(item) = &*place {
                if matches(item) {
                    let item = (*place).take()?;
                    *place = (*item.link().get()).take();
                    if (*place).is_none() {
                        self.tail = previous;
                    }
                    return Some(item);
                }
                previous = Arc::as_ptr(item);
                place = item.link().get();
            }
        }
        None
    }

    pub fn for_each(&self, mut work: impl FnMut(&Arc<T>)) {
        let mut next = &self.head;
        while let Some(item) = next {
            work(item);
            next = unsafe { &*item.link().get() };
        }
    }
}
