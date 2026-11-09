use std::{
    any::TypeId,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::node::{Handler, Ptr};

use super::shared::Shared;

#[repr(C)]
pub(crate) struct Container<T: ?Sized> {
    pub(super) shared: *mut Shared,
    pub(super) ocnt: AtomicUsize,
    pub(super) type_id: TypeId,
    pub(super) value: T,
}

impl<T: 'static> Container<T> {
    pub(super) fn shared(&self) -> &Shared {
        unsafe { &*self.shared }
    }

    pub(super) fn shared_mut(&self) -> &mut Shared {
        unsafe { &mut *self.shared }
    }

    pub fn new(value: T, shared: *mut Shared) -> Box<Self> {
        let mut this = Box::new(Self {
            shared,
            ocnt: AtomicUsize::new(1),
            type_id: TypeId::of::<T>(),
            value,
        });
        unsafe {
            (&mut *this.shared).register_object(&mut this);
        }
        this
    }

    pub fn register_reference(&self) {
        self.ocnt.fetch_add(1, Ordering::SeqCst);
        self.shared().register_reference();
    }

    pub fn register_as_handler(&self)
    where
        T: Handler,
    {
        self.shared_mut().register_handler(self);
    }

    pub fn deregister_reference(&self) {
        self.ocnt.fetch_sub(1, Ordering::SeqCst);
        self.shared().deregister_reference();
    }

    pub fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        self.shared().get_object()
    }

    #[allow(invalid_reference_casting)]
    pub fn force_update(&self, f: impl FnOnce(&mut T)) {
        match self.ocnt.load(Ordering::SeqCst) {
            0 => unreachable!(),
            1 | 2 => {
                let this: *const T = &self.value;
                let this_mut = this.cast_mut();
                // SAFETY:
                // OCNT = 1 has ensured there is only one Ptr to the value
                // Ptr::update requires &mut self, thus this is the only access to the container
                // and thus the value
                unsafe { f(&mut *this_mut) }
            }
            _ => panic!("no exclusivity"),
        }
    }

    pub fn upcast(untyped: *const Container<()>) -> Option<*const Container<T>> {
        (TypeId::of::<T>() == unsafe { &*untyped }.type_id).then_some(untyped.cast())
    }
}

#[allow(unused)]
pub unsafe fn drop_container_wrap<T>(this: *mut Container<()>) {
    unsafe {
        drop(Box::from_raw(&mut *this.cast::<Container<T>>()));
    }
}
