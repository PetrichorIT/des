use std::{
    cell::UnsafeCell,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug)]
pub struct TakeOnce<T> {
    value: UnsafeCell<Option<T>>,
    taken: AtomicBool,
}

impl<T> TakeOnce<T> {
    pub const fn new(value: T) -> Self {
        Self {
            value: UnsafeCell::new(Some(value)),
            taken: AtomicBool::new(false),
        }
    }

    pub fn take(&self) -> Option<T> {
        if self.taken.swap(true, Ordering::Relaxed) {
            return None;
        }
        // SAFETY: `swap` returns `false` for exactly one caller over the lifetime of `self`, and no
        // other method touches `value`, so this is the only access.
        unsafe { (*self.value.get()).take() }
    }

    pub fn is_taken(&self) -> bool {
        self.taken.load(Ordering::Relaxed)
    }
}

unsafe impl<T: Send> Sync for TakeOnce<T> {}
