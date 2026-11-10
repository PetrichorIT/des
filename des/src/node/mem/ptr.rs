use std::{
    cmp::Ordering,
    fmt::{Debug, Display},
    hash::{Hash, Hasher},
    ops::Deref,
};

use crate::{
    Error,
    message::Message,
    node::mem::{
        Handler,
        container::Container,
        node::NodePtr,
        shared::{HandlerRef, Shared},
    },
};

pub struct Ptr<T: 'static> {
    container: *const Container<T>,
}

impl<T: 'static> Ptr<T> {
    pub(crate) fn container(&self) -> &Container<T> {
        unsafe { &*self.container }
    }

    pub(crate) fn from_raw(container: *const Container<T>) -> Self {
        // Register this reference
        unsafe {
            let container = &*container;
            container.register_reference();
        }

        Self { container }
    }

    pub fn ptr_eq(lhs: &Self, rhs: &Self) -> bool {
        lhs.container == rhs.container
    }

    pub fn same_node<U: 'static>(lhs: &Self, rhs: &Ptr<U>) -> bool {
        lhs.container().shared == rhs.container().shared
    }

    // # Public

    pub fn new(object: T) -> Self {
        let shared = Shared::create_new();
        Self::new_with(object, Box::into_raw(shared))
    }

    pub fn new_handler(object: T) -> Self
    where
        T: Handler,
    {
        let shared = Shared::create_new();
        let this = Self::new_with(object, Box::into_raw(shared));
        this.container().register_as_handler();
        this
    }

    pub(crate) fn new_with(object: T, shared: *mut Shared) -> Self {
        let container = Container::new(object, shared);
        Self {
            container: Box::into_raw(container).cast_const(),
        }
    }

    pub(crate) fn force_update(&mut self, f: impl FnOnce(&mut T)) {
        self.container().force_update(f)
    }

    pub fn attach<U: 'static>(&self, ptr: &Ptr<U>) {
        self.container()
            .shared_mut()
            .group(ptr.container().shared_mut());
    }

    pub fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        self.container().get_object()
    }

    pub fn untyped(&self) -> HandlerPtr
    where
        T: Handler,
    {
        HandlerPtr::from_ptr(self)
    }
}

// # Memory management

impl<T: 'static> Deref for Ptr<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.container().value
    }
}

impl<T: 'static> Clone for Ptr<T> {
    fn clone(&self) -> Self {
        self.container().register_reference();
        Self {
            container: self.container,
        }
    }
}

impl<T: 'static> Drop for Ptr<T> {
    fn drop(&mut self) {
        self.container().deregister_reference();
    }
}

// # Helper traits

impl<T: Debug> Debug for Ptr<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.container().value.fmt(f)
    }
}

impl<T: Display> Display for Ptr<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.container().value.fmt(f)
    }
}

impl<T: PartialEq> PartialEq for Ptr<T> {
    fn eq(&self, other: &Self) -> bool {
        self.container().value.eq(&other.container().value)
    }
}

impl<T: Eq> Eq for Ptr<T> {}

impl<T: PartialOrd> PartialOrd for Ptr<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        self.container().value.partial_cmp(&other.container().value)
    }
}

impl<T: Ord> Ord for Ptr<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.container().value.cmp(&other.container().value)
    }
}

impl<T: Hash> Hash for Ptr<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.container().value.hash(state);
    }
}

impl<T: 'static> From<T> for Ptr<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

/// A untyped ptr to some handler
pub struct HandlerPtr {
    container: *const Container<()>, // To ensure updates to shared are propagated
    dyn_ptr: *const dyn Handler,
}

impl HandlerPtr {
    pub(crate) fn container_header(&self) -> &Container<()> {
        unsafe { &*self.container }
    }

    pub fn currently_active() -> Option<Self> {
        NodePtr::currently_active().and_then(|v| v.active_handler())
    }

    pub fn from_ptr<T: Handler>(ptr: &Ptr<T>) -> Self {
        let this = HandlerPtr {
            container: ptr.container.cast(),
            dyn_ptr: &ptr.container().value,
        };
        this.container_header().register_reference();
        this
    }

    pub(crate) fn from_tree(href: &HandlerRef) -> Self {
        let this = HandlerPtr {
            container: href.ptr,
            dyn_ptr: href.dyn_ptr,
        };
        this.container_header().register_reference();
        this
    }

    pub(crate) fn start_event_processing(&self, msg: Message) -> Result<(), Error> {
        self.container_header()
            .shared_mut()
            .start_event_processing(self.clone(), msg)
    }

    pub fn attach<U: 'static>(&self, ptr: &Ptr<U>) {
        self.container_header()
            .shared_mut()
            .group(ptr.container().shared_mut());
    }

    pub fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        self.container_header().get_object()
    }

    pub fn node(&self) -> NodePtr {
        NodePtr::from_raw(self.container_header().shared)
    }

    pub fn typed<T: Handler>(&self) -> Option<Ptr<T>> {
        Container::upcast(self.container).map(|container| Ptr { container })
    }
}

unsafe impl Send for HandlerPtr {}
unsafe impl Sync for HandlerPtr {}

impl Deref for HandlerPtr {
    type Target = dyn Handler;
    fn deref(&self) -> &Self::Target {
        unsafe { &*self.dyn_ptr }
    }
}

impl Clone for HandlerPtr {
    fn clone(&self) -> Self {
        self.container_header().register_reference();
        Self {
            container: self.container,
            dyn_ptr: self.dyn_ptr,
        }
    }
}

impl Drop for HandlerPtr {
    fn drop(&mut self) {
        self.container_header().deregister_reference();
    }
}

// # Helpers

impl Debug for HandlerPtr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandlerPtr")
            .field("dyn", &self.dyn_ptr)
            .finish()
    }
}
