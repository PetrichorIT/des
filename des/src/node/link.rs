use std::{
    any::TypeId,
    collections::HashMap,
    fmt,
    marker::PhantomData,
    sync::{Arc, Mutex, OnceLock, Weak, atomic::AtomicBool},
};

use super::{AnyBox, Node, ObjUID, Ptr};

/// Where an attached object lives. Written once: without merging it never moves.
#[derive(Debug)]
pub(super) struct Home {
    pub(super) uid: ObjUID,
    pub(super) node: Weak<Node>,
}

/// The identity of one object, shared by its `Me`, `Ptr`s and `WeakPtr`s.
/// It holds only weak references, so it creates no cycle.
#[derive(Debug)]
pub(super) struct BackLink {
    pub(super) home: OnceLock<Home>,
    /// Views of an object that waits in a bundle.
    pub(super) staged: OnceLock<Weak<Mutex<Views>>>,
    /// Set once the link belongs to an object, attached or not.
    pub(super) claimed: AtomicBool,
}

impl BackLink {
    pub(super) fn empty() -> Self {
        BackLink {
            home: OnceLock::new(),
            staged: OnceLock::new(),
            claimed: AtomicBool::new(false),
        }
    }

    pub(super) fn uid(&self) -> Option<ObjUID> {
        self.home.get().map(|home| home.uid)
    }
}

/// The views of one object, by view type.
pub(super) type Views = HashMap<TypeId, AnyBox>;

#[derive(Debug)]
pub(super) struct View {
    pub(super) link: Arc<BackLink>,
    pub(super) arc: AnyBox,
}

impl View {
    /// The object UID
    #[must_use]
    pub(crate) fn uid(&self) -> Option<ObjUID> {
        self.link.uid()
    }

    /// The pointer for this view. `Q` is the type the view is filed under.
    pub(super) fn ptr<Q: ?Sized + Send + Sync + 'static>(
        &self,
        _node: &Arc<Node>,
    ) -> Option<Ptr<Q>> {
        let obj = self.arc.downcast_ref::<Arc<Q>>()?.clone();
        Some(Ptr::new(self.link.clone(), obj))
    }
}

/// Put a `Me<Self>` field in your struct, create it with `Me::new()`, and name
/// the field in `object!(Type { field })`. It starts **uninitialized**: the
/// object's id and node are assigned when it is attached to a node, by
/// [`Node::add`] or [`Node::attach_bundle`]. It holds only a weak link, so it
/// creates no reference cycle.
pub struct Me<T> {
    pub(super) link: Arc<BackLink>,
    _phantom: PhantomData<fn() -> T>,
}

impl<T> Default for Me<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Me<T> {
    /// Creates a new uninitailized `&self` pointer.
    #[must_use]
    pub fn new() -> Self {
        Me {
            link: Arc::new(BackLink::empty()),
            _phantom: PhantomData,
        }
    }

    /// False until the object has been attached to a node.
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.link.home.get().is_some()
    }

    /// The object's id, or None while uninitialized. It survives the node.
    #[must_use]
    pub fn uid(&self) -> Option<ObjUID> {
        self.link.home.get().map(|home| home.uid)
    }

    /// The node this object belongs to.
    ///
    /// # Panics
    ///
    /// This function panics if the self-ptr is uninitialized
    #[track_caller]
    #[must_use]
    pub fn node(&self) -> Arc<Node> {
        let Some(home) = self.link.home.get() else {
            panic!("Me<Self> is uninitialized");
        };
        match home.node.upgrade() {
            Some(node) => node,
            None => panic!("node is gone, called during drop"),
        }
    }
}

impl<T: Send + Sync + 'static> Me<T> {
    /// A pointer to this very object. Do not store the result in the object:
    /// that is a reference cycle.
    ///
    /// # Panics
    ///
    /// This function panics if the self pointer is not initialized or
    /// the node state is corrupted.
    #[must_use]
    pub fn this(&self) -> Ptr<T> {
        let uid = self.uid().expect("no this: uid");
        self.node().find(uid).expect("no this: not found")
    }

    /// A pointer to this very object. Do not store the result in the object:
    /// that is a reference cycle.
    #[must_use]
    pub fn try_this(&self) -> Option<Ptr<T>> {
        let uid = self.uid()?;
        self.node().find(uid)
    }
}

impl<T> fmt::Debug for Me<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.uid() {
            Some(uid) => write!(f, "Me({uid:?})"),
            None => f.write_str("Me(uninitialized)"),
        }
    }
}
