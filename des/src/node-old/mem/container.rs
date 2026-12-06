use std::{
    any::{TypeId, type_name},
    fmt::Debug,
    mem::offset_of,
    ops::Deref,
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::node::{Handler, HandlerId, NodePtr, Ptr};

use super::shared::Shared;

#[repr(C)]
pub(crate) struct Container<T: ?Sized> {
    // Header
    pub(super) shared: *mut Shared,
    pub(super) ocnt: AtomicUsize, // TODO: not really used yet,
    pub(super) type_id: TypeId,
    pub(super) registration: Option<HandlerId>, // registration as a handler
    magic: u64,

    // Content
    pub(super) value: T,
}

const fn hash(s: &str, mut h: u64) -> u64 {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        h = (h ^ b[i] as u64).wrapping_mul(0x100_0000_01b3);
        i += 1;
    }
    h
}

const MAGIC: u64 = hash(file!(), line!() as u64 * 31 + column!() as u64);

#[derive(Debug)]
#[repr(transparent)]
pub(crate) struct ContainerPtrShared<T: 'static> {
    ptr: *const Container<T>,
}

unsafe impl<T: Send> Send for ContainerPtrShared<T> {}

pub(crate) struct ContainerPtrOwned {
    container: *mut Container<()>,
    type_id: TypeId,
    type_name: &'static str,
    v_drop: unsafe fn(*mut Container<()>),
}

impl<T: 'static> Container<T> {
    #[allow(unused)]
    pub(crate) unsafe fn infer_from_value(value: &T) -> Option<ContainerPtrShared<T>> {
        let offset = offset_of!(Container<T>, value);
        let rel_ptr = ptr::from_ref(value).cast::<u8>().wrapping_sub(offset);
        let ptr = rel_ptr.cast::<Container<T>>();

        // TODO: ensure that the wrapper acutally exist
        unsafe {
            if !ptr.is_aligned() {
                return None;
            }

            // SAFETY:
            // We only know the ptr is well-aligned, and there is a T at offet `offset`,
            // thus this could produce a invalid memory access.
            // - if this segfaults, nothing we can do about it
            // - if this is not a Container<T> but still initialized memory,
            // reading these fields (read-only) cannot create an issue.
            //
            // Caveats:
            // - Segfaults
            // - Random memory which matches MAGIC and TypeId
            let container = &*ptr;
            if container.magic != MAGIC {
                return None;
            }
            if container.type_id != TypeId::of::<T>() {
                return None;
            }
        }

        let this = ContainerPtrShared { ptr };
        this.register_reference();
        Some(this)
    }

    pub(crate) fn registration(&self) -> Option<&HandlerId> {
        self.registration.as_ref()
    }

    pub(super) fn shared(&self) -> &Shared {
        unsafe { &*self.shared }
    }

    #[allow(clippy::mut_from_ref)]
    pub(super) fn shared_mut(&self) -> &mut Shared {
        unsafe { &mut *self.shared }
    }

    pub(super) fn node(&self) -> NodePtr {
        NodePtr::from_raw(self.shared)
    }

    pub(super) fn create(value: T, shared: *mut Shared) -> ContainerPtrShared<T> {
        let this = Box::into_raw(Box::new(Self {
            shared,
            ocnt: AtomicUsize::new(1),
            type_id: TypeId::of::<T>(),
            registration: None,
            magic: MAGIC,
            value,
        }));
        let ptr_owned = ContainerPtrOwned {
            container: this.cast(),
            type_id: TypeId::of::<T>(),
            type_name: type_name::<T>(),
            v_drop: drop_container_wrap::<T>,
        };

        unsafe {
            (&mut *shared).register_object(ptr_owned);
        }

        ContainerPtrShared { ptr: this }
    }

    pub(super) fn register_reference(&self) {
        self.ocnt.fetch_add(1, Ordering::SeqCst);
        self.shared().register_reference();
    }

    pub(super) fn register_as_handler(&self, id: HandlerId)
    where
        T: Handler,
    {
        self.shared_mut().register_handler(id, self);
    }

    pub(super) fn deregister_reference(&self) {
        self.ocnt.fetch_sub(1, Ordering::SeqCst);
        self.shared().deregister_reference();
    }

    pub(super) fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        self.shared().get_object()
    }

    pub(super) fn get_objects<U: 'static>(&self) -> Vec<Ptr<U>> {
        self.shared().get_objects()
    }

    pub(super) fn upcast(untyped: &ContainerPtrShared<()>) -> Option<ContainerPtrShared<T>> {
        (TypeId::of::<T>() == untyped.type_id).then_some(untyped.cast())
    }
}

impl<T> ContainerPtrShared<T> {
    pub(super) fn from_ptr(ptr: *const Container<T>) -> Self {
        let this = Self { ptr };
        this.register_reference();
        this
    }

    pub(super) fn cast<U>(&self) -> ContainerPtrShared<U> {
        self.register_reference();
        ContainerPtrShared {
            ptr: self.ptr.cast(),
        }
    }

    pub(super) fn as_ptr(&self) -> *const Container<T> {
        self.ptr
    }
}

impl<T: 'static> Clone for ContainerPtrShared<T> {
    fn clone(&self) -> Self {
        self.register_reference();
        ContainerPtrShared { ptr: self.ptr }
    }
}

impl<T: 'static> Drop for ContainerPtrShared<T> {
    fn drop(&mut self) {
        self.deregister_reference();
    }
}

impl<T> PartialEq for ContainerPtrShared<T> {
    fn eq(&self, other: &Self) -> bool {
        self.ptr == other.ptr
    }
}

impl<T> Eq for ContainerPtrShared<T> {}

impl<T> Deref for ContainerPtrShared<T> {
    type Target = Container<T>;
    fn deref(&self) -> &Self::Target {
        // SAFETY:
        // Read only is always valid
        unsafe { &*self.ptr }
    }
}

impl ContainerPtrOwned {
    pub(crate) fn id(&self) -> TypeId {
        self.type_id
    }

    pub(super) fn update_shared(&mut self, shared: *mut Shared) {
        // SAFETY:
        // Mutable access is OK since ContainerPtrOwend is only used internally, an is the only
        // mutable reference to the container.
        unsafe {
            (&mut *self.container).shared = shared;
        }
    }

    pub(super) fn container_header(&self) -> &Container<()> {
        // SAFETY:
        // Read onyl references are always valid. This is only a header, so OK
        unsafe { &*self.container }
    }

    pub(crate) fn as_shared<T>(&self) -> ContainerPtrShared<T> {
        self.container_header().register_reference();
        ContainerPtrShared {
            ptr: self.container.cast_const().cast(),
        }
    }
}

impl Debug for ContainerPtrOwned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} ({})", self.container, self.type_name)
    }
}

// TODO: Dangerous, since we must be incredibly sure when we drop this
impl Drop for ContainerPtrOwned {
    fn drop(&mut self) {
        // SAFETY:
        // See Shared::drop
        unsafe { (self.v_drop)(self.container) }
    }
}

#[allow(unused)]
pub(super) unsafe fn drop_container_wrap<T>(this: *mut Container<()>) {
    unsafe {
        drop(Box::<Container<T>>::from_raw(this.cast::<Container<T>>()));
    }
}
