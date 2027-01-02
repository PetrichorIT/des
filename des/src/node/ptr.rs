use std::{
    any::TypeId,
    fmt,
    ops::Deref,
    sync::{Arc, OnceLock, PoisonError, Weak},
};

use crate::node::Object;

use super::{BackLink, Node, ObjUID};

/// A shared aggregated object pointer.
///
/// A `Ptr` from a [`Bundle`](super::Bundle) has no node until the bundle is
/// attached. It picks the node up on first use and keeps it alive from then on.
pub struct Ptr<T: ?Sized> {
    node: OnceLock<Arc<Node>>,
    link: Arc<BackLink>,
    view: Arc<T>,
}

impl<T: ?Sized> Ptr<T> {
    pub(super) fn attached(node: Arc<Node>, link: Arc<BackLink>, view: Arc<T>) -> Self {
        Ptr {
            node: OnceLock::from(node),
            link,
            view,
        }
    }

    pub(super) fn unattached(link: Arc<BackLink>, view: Arc<T>) -> Self {
        Ptr {
            node: OnceLock::new(),
            link,
            view,
        }
    }

    pub(super) fn bind(&self, node: Arc<Node>) {
        self.node.set(node).expect("cannot bind a ptr twice");
    }

    /// The node, for every operation that needs one.
    // TODO: reconsider buffering node operations until attach (claude/TODO.md).
    #[track_caller]
    pub(super) fn home(&self) -> &Arc<Node> {
        if let Some(node) = self.node.get() {
            return node;
        }
        let Some(home) = self.link.home.get() else {
            panic!("the object is not attached to a node yet");
        };
        let Some(node) = home.node.upgrade() else {
            panic!("the object's node is gone");
        };
        self.node.get_or_init(|| node)
    }

    /// The node this object is attached to.
    ///
    /// # Panics
    ///
    /// Panics if the object is not attached yet.
    #[must_use]
    #[track_caller]
    pub fn node(&self) -> Arc<Node> {
        self.home().clone()
    }

    /// A equality not based on the deref `T` but the identity
    /// of the object itself
    #[must_use]
    pub fn ptr_eq<U: ?Sized>(&self, other: &Ptr<U>) -> bool {
        Arc::ptr_eq(&self.link, &other.link)
    }

    /// The index of this instance of `Self`.
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn instance(&self) -> usize {
        self.home()
            .instance_of(self.uid())
            .expect("a live Ptr's object is always in its node")
    }

    /// The concrete type name
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn concrete_type_name(&self) -> &'static str {
        self.home()
            .type_name_of(self.uid())
            .expect("a live Ptr's object is always in its node")
    }

    #[track_caller]
    pub(crate) fn uid(&self) -> ObjUID {
        let Some(home) = self.link.home.get() else {
            panic!("the object is not attached to a node yet");
        };
        home.uid
    }

    /// View the same object as U.
    #[must_use]
    pub fn cast<Q: ?Sized + Send + Sync + 'static>(&self) -> Option<Ptr<Q>> {
        if self.link.home.get().is_none() {
            let views = self.link.staged.get()?.upgrade()?;
            let views = views.lock().unwrap_or_else(PoisonError::into_inner);
            // The bundle may have been attached while we waited.
            if self.link.home.get().is_none() {
                let obj = views.get(&TypeId::of::<Q>())?.downcast_ref::<Arc<Q>>()?;
                return Some(Ptr::unattached(self.link.clone(), obj.clone()));
            }
        }
        self.home().find(self.uid())
    }

    /// View the same object as U.
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn cast_object(&self) -> Ptr<dyn Object> {
        self.cast::<dyn Object>()
            .expect("all members are at least objects")
    }

    /// Gets all objects with views matching the query.
    #[must_use]
    pub fn get_all<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Vec<Ptr<Q>> {
        self.home().get_all::<Q>()
    }

    /// Gets the first object with a view matching the query.
    #[must_use]
    pub fn get_first_by<Q: ?Sized + Send + Sync + 'static>(
        self: &Arc<Self>,
        closure: impl FnMut(&Ptr<Q>) -> bool,
    ) -> Option<Ptr<Q>> {
        self.home().get_first_by::<Q>(closure)
    }

    /// Some only if exactly one object is viewable as U.
    #[must_use]
    pub fn get_unique<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Option<Ptr<Q>> {
        self.home().get_unique::<Q>()
    }

    /// A pointer that does not keep the object or its node alive.
    #[must_use]
    pub fn downgrade(&self) -> WeakPtr<T> {
        WeakPtr {
            link: self.link.clone(),
            obj: Arc::downgrade(&self.view),
        }
    }
}

impl<T: ?Sized> Clone for Ptr<T> {
    fn clone(&self) -> Self {
        Ptr {
            node: self.node.clone(),
            link: self.link.clone(),
            view: self.view.clone(),
        }
    }
}

impl<T: ?Sized> Deref for Ptr<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.view.as_ref()
    }
}

impl<T: fmt::Debug> fmt::Debug for Ptr<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.deref().fmt(f)
    }
}

/// Like `std::sync::Weak` for a [`Ptr`]: it neither keeps the object nor its
/// node alive, so it is the way to store a back-reference without a cycle.
pub struct WeakPtr<T: ?Sized> {
    link: Arc<BackLink>,
    obj: Weak<T>,
}

impl<T: ?Sized> Clone for WeakPtr<T> {
    fn clone(&self) -> Self {
        WeakPtr {
            link: self.link.clone(),
            obj: self.obj.clone(),
        }
    }
}
impl<T: ?Sized> fmt::Debug for WeakPtr<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.link.home.get() {
            Some(home) => write!(f, "WeakPtr({:?})", home.uid),
            None => write!(f, "WeakPtr(unattached)"),
        }
    }
}
impl<T: ?Sized> WeakPtr<T> {
    /// A unique ID.
    ///
    /// # Panics
    ///
    /// Panics if the object is not attached yet.
    #[must_use]
    #[track_caller]
    pub fn uid(&self) -> ObjUID {
        let Some(home) = self.link.home.get() else {
            panic!("the object is not attached to a node yet");
        };
        home.uid
    }

    /// None once the object or its node is gone. Before the object is attached
    /// this succeeds while the object is alive.
    #[must_use]
    pub fn upgrade(&self) -> Option<Ptr<T>> {
        let obj = self.obj.upgrade()?;
        match self.link.home.get() {
            Some(home) => Some(Ptr::attached(home.node.upgrade()?, self.link.clone(), obj)),
            None => Some(Ptr::unattached(self.link.clone(), obj)),
        }
    }
}
