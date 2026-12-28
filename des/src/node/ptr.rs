use std::{
    fmt,
    ops::Deref,
    sync::{Arc, PoisonError, Weak},
};

use crate::node::Object;

use super::{BackLink, Node, ObjUID};

/// A shared aggregated object pointer
pub struct Ptr<T: ?Sized> {
    pub(super) agg: Arc<Node>,
    pub(super) owner: ObjUID,
    pub(super) obj: Arc<T>,
}

impl<T: ?Sized> Ptr<T> {
    /// The node this object is attached to.
    #[must_use]
    pub fn node(&self) -> Arc<Node> {
        self.agg.root()
    }

    /// A equality not based on the deref `T` but the identity
    /// of the object itself
    #[must_use]
    pub fn ptr_eq<U: ?Sized>(&self, other: &Ptr<U>) -> bool {
        self.owner == other.owner
    }

    /// The index of this instance of `Self`.
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn instance(&self) -> usize {
        self.agg
            .instance_of(self.owner)
            .expect("a live Ptr's object is always in its node")
    }

    /// The concrete type name
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn concrete_type_name(&self) -> &'static str {
        self.agg
            .type_name_of(self.owner)
            .expect("a live Ptr's object is always in its node")
    }

    pub(crate) fn uid(&self) -> ObjUID {
        self.owner
    }

    /// View the same object as U.
    #[must_use]
    pub fn cast<Q: ?Sized + Send + Sync + 'static>(&self) -> Option<Ptr<Q>> {
        self.agg.find(self.owner)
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
        self.agg.get_all::<Q>()
    }

    /// Gets the first object with a view matching the query.
    #[must_use]
    pub fn get_first_by<Q: ?Sized + Send + Sync + 'static>(
        self: &Arc<Self>,
        closure: impl FnMut(&Ptr<Q>) -> bool,
    ) -> Option<Ptr<Q>> {
        self.agg.get_first_by::<Q>(closure)
    }

    /// Some only if exactly one object is viewable as U.
    #[must_use]
    pub fn get_unique<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Option<Ptr<Q>> {
        self.agg.get_unique::<Q>()
    }

    /// A pointer that does not keep the object or its node alive. Finding the
    /// object's link scans the node's members, so it is O(objects in the node).
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn downgrade(&self) -> WeakPtr<T> {
        let link = self
            .agg
            .link_of(self.owner)
            .expect("a live Ptr's object is always in its node");
        WeakPtr {
            link,
            obj: Arc::downgrade(&self.obj),
        }
    }
}

impl<T: ?Sized> Clone for Ptr<T> {
    fn clone(&self) -> Self {
        Ptr {
            agg: self.agg.clone(),
            owner: self.owner,
            obj: self.obj.clone(),
        }
    }
}

impl<T: ?Sized> Deref for Ptr<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.obj.as_ref()
    }
}

impl<T: fmt::Debug> fmt::Debug for Ptr<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.deref().fmt(f)
    }
}

/// Like `std::sync::Weak` for a [`Ptr`]: it neither keeps the object nor its
/// node alive, so it is the way to store a back-reference without a cycle.
/// It follows the object across merges: it holds the object's link, which the
/// framework redirects to the surviving node.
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
        write!(f, "WeakPtr({:?})", self.uid())
    }
}
impl<T: ?Sized> WeakPtr<T> {
    /// A unique ID.
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn uid(&self) -> ObjUID {
        self.link
            .uid
            .get()
            .copied()
            .expect("a WeakPtr's object was added")
    }

    /// None once the object's node is gone.
    #[must_use]
    pub fn upgrade(&self) -> Option<Ptr<T>> {
        let home = self
            .link
            .node_backlink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()?;
        let obj = self.obj.upgrade()?;
        Some(Ptr {
            agg: home,
            owner: self.uid(),
            obj,
        })
    }
}
