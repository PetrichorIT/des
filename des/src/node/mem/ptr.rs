use std::{
    cmp::Ordering,
    fmt::{Debug, Display},
    hash::{Hash, Hasher},
    ops::Deref,
};

use crate::{
    Error,
    message::Message,
    node::{
        Handler, HandlerId,
        mem::{
            container::{Container, ContainerPtrShared},
            node::NodePtr,
            shared::{HandlerRef, Shared},
        },
    },
};

/// A object attached to a node.
pub struct Ptr<T: 'static> {
    container: ContainerPtrShared<T>,
}

impl<T: 'static> Ptr<T> {
    pub(crate) fn container(&self) -> &Container<T> {
        &self.container
    }

    pub(crate) fn from_raw(container: ContainerPtrShared<T>) -> Self {
        Self { container }
    }

    /// Indicates whether a pair of `Ptr` point to the same instance of `T`.
    #[must_use]
    pub fn ptr_eq(lhs: &Self, rhs: &Self) -> bool {
        lhs.container == rhs.container
    }

    /// Indicates whether a pair of `Ptr` point are assigned to the same node
    ///
    /// This is a weaker guarntee than `Ptr::ptr_eq` as they may still point
    /// to different associated objects.
    #[must_use]
    pub fn same_node<U: 'static>(lhs: &Self, rhs: &Ptr<U>) -> bool {
        lhs.container().shared == rhs.container().shared
    }

    /// Returns a handle to the node, the object is attached to.
    #[must_use]
    pub fn node(&self) -> NodePtr {
        self.container().node()
    }

    // # Public

    /// NEW NEW NEW
    #[must_use]
    pub fn new(object: T) -> Self {
        let shared = Shared::create();
        Self::new_with(object, Box::into_raw(shared))
    }

    pub(crate) fn new_with(object: T, shared: *mut Shared) -> Self {
        Self {
            container: Container::create(object, shared),
        }
    }

    pub(crate) fn register_as_handler(&self, id: HandlerId)
    where
        T: Handler,
    {
        self.container().register_as_handler(id);
    }

    /// Attaches a new object to the node, this object is attached to
    pub fn attach<U: 'static>(&self, ptr: &Ptr<U>) {
        self.container()
            .shared_mut()
            .group(ptr.container().shared_mut());
    }

    /// Retrives an object of type `U` attached to the same node as this `Ptr`
    ///
    /// See [`NodePtr::get_object`] for more information.
    #[must_use]
    pub fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        self.container().get_object()
    }

    /// Retrives all objects of type `U` attached to the same node as this `Ptr`
    ///
    /// See [`NodePtr::get_objects`] for more information.
    #[must_use]
    pub fn get_objects<U: 'static>(&self) -> Vec<Ptr<U>> {
        self.container().get_objects()
    }

    /// Untypes the `Ptr` as `dyn Handler`.
    #[must_use]
    pub fn as_handler(&self) -> PtrHandler
    where
        T: Handler,
    {
        self.cast::<dyn Handler>(|v| v)
    }
}

impl<T: Handler> Ptr<T> {
    /// The ID under which this handler is registered, if it is registered.
    #[must_use]
    pub fn registration(&self) -> Option<HandlerId> {
        self.container().registration().cloned()
    }
}

// # Memory management

impl<T: 'static> Deref for Ptr<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.container().value
    }
}

impl<T> AsRef<Ptr<T>> for Ptr<T> {
    fn as_ref(&self) -> &Ptr<T> {
        self
    }
}

impl<T: 'static> Clone for Ptr<T> {
    fn clone(&self) -> Self {
        Self {
            container: self.container.clone(),
        }
    }
}

// # Note
// No Drop implementation need as the ContainerSharedPtr hold the ref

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

//
// # DYN Pointer
//

/// The most common `PtrDyn` for the trait `Handler`;
pub type PtrHandler = PtrDyn<dyn Handler>;

/// An indirect `Ptr`. Peforms mostly the same functions as `Ptr<T>` with the difference
/// that `T` can refer to a inner value `S` if `&S` is coercable to `&T`. This
/// can be used for dyn dispatch with `T = dyn SomeTrait`.
pub struct PtrDyn<T: ?Sized> {
    container: ContainerPtrShared<()>,
    ptr: *const T,
}

impl<T> Ptr<T> {
    /// Casts a owning pointer as a reference for `dyn Trait` usage. The provided function
    /// f should be the identity function `|v| v` that must only be provided for coercing a
    /// `&T` to a `&R` where `R` is expect to `dyn Something`
    ///
    /// TODO: if `#[feature(unsized, coerce_unsized)]` are stabalized that the identiy functionc
    /// can be dropped as a requirement for this API.
    pub fn cast<R: ?Sized>(&self, f: impl FnOnce(&T) -> &R) -> PtrDyn<R> {
        PtrDyn {
            container: self.container.cast(),
            ptr: f(&self.container.value),
        }
    }
}

impl<T: ?Sized> PtrDyn<T> {
    /// Retrieves the underlying real pointer to a concrete type `U`.
    ///
    /// If the provided type `U` is not the underlying type, returns `None`.
    #[must_use]
    pub fn typed<U>(&self) -> Option<Ptr<U>> {
        Container::upcast(&self.container).map(|container| Ptr { container })
    }

    /// Recasts this coerced pointer to another coreced pointer `R`. This requires knowledge
    /// of the real underlying type `U`. Returns `None` if the wrong underlying type is provided.
    /// To support the coercing, a identy coercing functionc `f` is required.
    #[must_use]
    pub fn recast<U: 'static, R: ?Sized>(&self, f: impl FnOnce(&U) -> &R) -> Option<PtrDyn<R>> {
        self.typed::<U>().map(|ptr| ptr.cast(f))
    }

    pub(crate) fn downcast<R: ?Sized>(&self, f: impl FnOnce(&T) -> &R) -> PtrDyn<R> {
        PtrDyn {
            container: self.container.clone(),
            ptr: f(unsafe { &*self.ptr }),
        }
    }

    //

    pub(crate) fn container_header(&self) -> &Container<()> {
        &self.container
    }

    /// The node this handler is attached to.
    #[must_use]
    pub fn node(&self) -> NodePtr {
        NodePtr::from_raw(self.container_header().shared)
    }

    /// Attaches an new object to the node, this object is attached to.
    pub fn attach<U: 'static>(&self, ptr: &Ptr<U>) {
        self.container_header()
            .shared_mut()
            .group(ptr.container().shared_mut());
    }

    /// Retrives an object of type `U` attached to the same node as this `Ptr`
    ///
    /// See [`NodePtr::get_object`] for more information.
    #[must_use]
    pub fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        self.container_header().get_object()
    }

    /// Retrives all objects of type `U` attached to the same node as this `Ptr`
    ///
    /// See [`NodePtr::get_objects`] for more information.
    #[must_use]
    pub fn get_objects<U: 'static>(&self) -> Vec<Ptr<U>> {
        self.container_header().get_objects()
    }

    /// TODO: Doc
    pub(crate) fn as_mut(&mut self) -> &mut T {
        // SAFETY:
        // Caller must ensure that T is exclusive
        unsafe { &mut *self.ptr.cast_mut() }
    }
}

impl PtrDyn<dyn Handler> {
    /// Retrieves the currently active handler.
    /// Returns `None` if there is no handler active.
    #[must_use]
    pub fn current() -> Option<Self> {
        NodePtr::current().and_then(|v| v.active_handler())
    }

    pub(crate) fn start_event_processing(&self, msg: Message) -> Result<(), Error> {
        self.container_header()
            .shared_mut()
            .start_event_processing(self.clone(), msg)
    }

    pub(super) fn from_tree(href: &HandlerRef) -> Self {
        Self {
            container: ContainerPtrShared::from_ptr(href.ptr),
            ptr: href.dyn_ptr,
        }
    }
}

impl<T: Handler> PtrDyn<T> {
    /// The ID under which this handler is registered, if it is registered.
    #[must_use]
    pub fn registration(&self) -> Option<HandlerId> {
        self.container_header().registration().cloned()
    }
}

impl<T: ?Sized> Deref for PtrDyn<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        unsafe { &*self.ptr }
    }
}

unsafe impl<T: ?Sized> Send for PtrDyn<T> {}
unsafe impl<T: ?Sized> Sync for PtrDyn<T> {}

impl<T: ?Sized> Clone for PtrDyn<T> {
    fn clone(&self) -> Self {
        Self {
            container: self.container.clone(),
            ptr: self.ptr,
        }
    }
}

// # Helpers

impl<T: ?Sized> Debug for PtrDyn<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PtrDyn")
            .field("dyn", &self.ptr)
            .finish_non_exhaustive()
    }
}

// /// A untyped ptr to some handler
// pub struct HandlerPtr {
//     container: ContainerPtrShared<()>, // To ensure updates to shared are propagated
//     id: HandlerId,
//     dyn_ptr: *const dyn Handler,
// }
//
// impl HandlerPtr {
//     pub(crate) fn container_header(&self) -> &Container<()> {
//         &self.container
//     }
//
//     /// The registration of the handler on the current node.
//     pub fn id(&self) -> HandlerId {
//         self.id.clone()
//     }
//
//     /// The node this handler is attached to.
//     pub fn node(&self) -> NodePtr {
//         NodePtr::from_raw(self.container_header().shared)
//     }
//
//     /// Retrieves the currently active handler.
//     /// Returns `None` if there is no handler active.
//     pub fn current() -> Option<Self> {
//         NodePtr::current().and_then(|v| v.active_handler())
//     }
//
//     pub(super) fn from_ptr<T: Handler>(ptr: &Ptr<T>) -> Self {
//         HandlerPtr {
//             id: ptr.container().get_id_for_handler().unwrap(),
//             container: ptr.container.cast(),
//             dyn_ptr: &ptr.container().value,
//         }
//     }
//
//     pub(super) fn from_tree(href: &HandlerRef) -> Self {
//         HandlerPtr {
//             container: ContainerPtrShared::from_ptr(href.ptr),
//             id: href.id.clone(),
//             dyn_ptr: href.dyn_ptr,
//         }
//     }
//
//     pub(crate) fn start_event_processing(&self, msg: Message) -> Result<(), Error> {
//         self.container_header()
//             .shared_mut()
//             .start_event_processing(self.clone(), msg)
//     }
//
//     pub fn attach<U: 'static>(&self, ptr: &Ptr<U>) {
//         self.container_header()
//             .shared_mut()
//             .group(ptr.container().shared_mut());
//     }
//
//     /// Retrives an object of type `U` attached to the same node as this `Ptr`
//     ///
//     /// See [`NodePtr::get_object`] for more information.
//     pub fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
//         self.container_header().get_object()
//     }
//
//     /// Retrives all objects of type `U` attached to the same node as this `Ptr`
//     ///
//     /// See [`NodePtr::get_objects`] for more information.
//     pub fn get_objects<U: 'static>(&self) -> Vec<Ptr<U>> {
//         self.container_header().get_objects()
//     }
//
//     /// Casts the pointer to a concrete type `T`.
//     ///
//     /// If `T` is not the underlying type, returns `None`.
//     pub fn typed<T: Handler>(&self) -> Option<Ptr<T>> {
//         Container::upcast(&self.container).map(|container| Ptr { container })
//     }
// }
//
// unsafe impl Send for HandlerPtr {}
// unsafe impl Sync for HandlerPtr {}
//
// impl Deref for HandlerPtr {
//     type Target = dyn Handler;
//     fn deref(&self) -> &Self::Target {
//         unsafe { &*self.dyn_ptr }
//     }
// }
//
// impl Clone for HandlerPtr {
//     fn clone(&self) -> Self {
//         Self {
//             id: self.id.clone(),
//             container: self.container.clone(),
//             dyn_ptr: self.dyn_ptr,
//         }
//     }
// }
//
// // # Helpers
//
// impl Debug for HandlerPtr {
//     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
//         f.debug_struct("HandlerPtr")
//             .field("dyn", &self.dyn_ptr)
//             .finish()
//     }
// }
