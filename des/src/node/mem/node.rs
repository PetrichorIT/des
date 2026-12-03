use std::{ptr, sync::Arc};

use des_sync_utils::SwapLock;
use tokio::task::JoinHandle;

use crate::{
    Error, Failure, ObjectPath,
    module::{Prop, PropType, Props, RawProp, UnwindBehaviour},
    node::{
        ProcessingCtx, PtrHandler,
        mem::{Ptr, container::Container, shared::Shared},
    },
    runtime::Globals,
};

/// A pointer that refers to a node specically
#[derive(Debug, PartialEq, Eq)]
pub struct NodePtr {
    shared: *mut Shared,
}

#[must_use]
pub(crate) struct NodeActiveGuard;
impl Drop for NodeActiveGuard {
    fn drop(&mut self) {
        ACTIVE_NODE.swap(&mut None);
    }
}

static ACTIVE_NODE: SwapLock<Option<NodePtr>> = SwapLock::new(None);

impl NodePtr {
    fn shared(&self) -> &Shared {
        unsafe { &*self.shared }
    }

    #[allow(clippy::mut_from_ref)]
    fn shared_mut(&self) -> &mut Shared {
        unsafe { &mut *self.shared }
    }

    pub(crate) fn from_raw(shared: *mut Shared) -> Self {
        unsafe {
            let shared = &*shared;
            shared.register_noderef();
        }

        Self { shared }
    }

    /// Creates a new raw node without name or props.
    #[must_use]
    pub fn create() -> Self {
        Self::from_raw(Box::into_raw(Shared::create()))
    }

    /// Retrives the currently active node.
    pub fn current() -> Option<NodePtr> {
        ACTIVE_NODE.read().clone()
    }

    pub(crate) fn set_currently_active(ptr: NodePtr) -> NodeActiveGuard {
        ACTIVE_NODE.swap(&mut Some(ptr));
        NodeActiveGuard
    }

    pub(crate) fn at_sim_start(&self) {
        self.shared_mut().at_sim_start();
    }

    pub(crate) fn at_sim_end(&self) -> Result<(), Failure> {
        self.shared_mut().at_sim_end()
    }

    pub(crate) fn wakeup(&self) -> Result<(), Failure> {
        self.shared_mut().wakeup()
    }

    /// Returns the `ObjectPath` of this node.
    #[must_use]
    pub fn path(&self) -> ObjectPath {
        self.shared().path()
    }

    pub(crate) fn set_path(&self, path: ObjectPath) {
        self.shared_mut().set_path(path);
    }

    /// Returns the `Globals` of this node.
    #[must_use]
    pub fn globals(&self) -> Arc<Globals> {
        self.shared().globals()
    }

    pub(crate) fn set_globals(&self, globals: &Arc<Globals>) {
        self.shared_mut().set_globals(globals);
    }

    /// Returns the `UnwindBeahviour` of this node.
    #[must_use]
    pub fn unwind_behaviour(&self) -> UnwindBehaviour {
        self.shared().unwind_behaviour()
    }

    /// Set the unwind behaviour from this moment forward
    pub fn set_unwind_behaviour(&self, unwind_behaviour: UnwindBehaviour) {
        self.shared_mut().set_unwind_behaviour(unwind_behaviour);
    }

    /// Returns a handle to a typed property on this module.
    ///
    /// See [`Prop`] for more information.
    ///
    /// # Examples
    ///
    /// ```
    /// use des::prelude::*;
    ///
    /// # let node = NodePtr::create();
    /// let sid = node.prop::<u32>("sid").unwrap();
    /// ```
    ///
    /// # Errors
    ///
    /// This function is a shorthand for `prop_raw(key).typed::<T>()`.
    /// See [`RawProp::typed`] for information on errors.
    pub fn prop<T: PropType>(&self, key: &str) -> Result<Prop<T>, Error> {
        self.shared_mut().prop(key)
    }

    /// Returns a untyped property handle for the property under the given key.
    ///
    /// See [`RawProp`] for more information.
    ///
    /// # Examples
    ///
    /// ```
    /// use des::prelude::*;
    ///
    /// # let node = NodePtr::create();
    /// let sid = node.prop_raw("sid").as_value();
    /// ```
    #[must_use]
    pub fn prop_raw(&self, key: &str) -> RawProp {
        self.shared_mut().prop_raw(key)
    }

    /// Returns the keys to all available props.
    ///
    /// See [`Prop`] for more information.
    #[must_use]
    pub fn prop_keys(&self) -> Vec<String> {
        self.shared().prop_keys()
    }

    pub(crate) fn set_props(&self, props: Props) {
        self.shared_mut().set_props(props);
    }

    /// Retrieves an object of type `T` attached to this node.
    ///
    /// If multiple objects of type `T` exist, this retrieves the
    /// first one (in creation order).
    ///
    /// # Examples
    ///
    /// ```
    /// use des::prelude::*;
    /// # struct IPv4Table;
    /// # let node = NodePtr::create();
    /// # node.attach(&Ptr::new(IPv4Table));
    /// node.get_object::<IPv4Table>().unwrap();
    /// ```
    #[must_use]
    pub fn get_object<T: 'static>(&self) -> Option<Ptr<T>> {
        self.shared().get_object()
    }

    /// Retrieves the aggregation wrapper for the value of type `T`
    /// if there is one. This *does not* create a new `Ptr`, but rather
    /// returns an already existing one wrapping the value.
    ///
    /// Will return None if no wrapping pointer could be detected.
    ///
    /// # Panics
    ///
    /// If the value is not wrapped by a pointer and the prior memory region is uninitialized
    /// this function may segfault.
    pub fn get_ptr_for<T: 'static>(&self, self_ptr: &T) -> Option<Ptr<T>> {
        self.shared()
            .get_objects()
            .into_iter()
            .find(|ptr| ptr::from_ref::<T>(ptr) == ptr::from_ref(self_ptr))
            // SAFETY:
            // TODO: this is not safe it might segfault. However if not node-ptr can be found, it might be ok
            .or_else(|| unsafe { Container::<T>::infer_from_value(self_ptr).map(Ptr::from_raw) })
    }

    /// Retrieves **all** objects of type `T` attached to this node.
    ///
    /// # Examples
    ///
    /// ```
    /// use des::prelude::*;
    /// # struct P2PGate;
    ///
    /// # let node = NodePtr::create();
    /// # node.attach(&Ptr::new(P2PGate));
    /// let gates = node.get_objects::<P2PGate>();
    /// ```
    #[must_use]
    pub fn get_objects<T: 'static>(&self) -> Vec<Ptr<T>> {
        self.shared().get_objects()
    }

    /// Attaches an object to the node.
    ///
    /// This is done by merging the underlying proto-node of both parameters.
    pub fn attach<U: 'static>(&self, ptr: &Ptr<U>) {
        self.shared_mut().group(ptr.container().shared_mut());
    }

    /// Returns the currently active handler of this node.
    ///
    /// If the node is not active, returns `None`.
    #[must_use]
    pub fn active_handler(&self) -> Option<PtrHandler> {
        self.shared_mut().active_handler()
    }

    /// Retrieves the processing context associated with the current
    /// handler activation
    #[must_use]
    pub fn active_ctx(&self) -> Option<ProcessingCtx> {
        self.shared_mut().active_ctx()
    }

    /// Schedules a tokio threat to be joined
    pub fn join(&self, handle: JoinHandle<()>) {
        self.shared_mut().join(handle);
    }

    // TBD:
    //
    // - child() -> just a remapping to global(me().path() + key)
    // - gate() -> To be implemented as an extension to normal object handling
    // - gates() -> multiple objects retrival (get_objects())
    // - shutdown/restart ????
    // - spawner() - relevant for props and registration with at_sim_time
    // - unwind behaviour
    //
    // TODO:
    //
    // Make Ptr not createable outside the context of a NodePtr ?
}

unsafe impl Send for NodePtr {}
unsafe impl Sync for NodePtr {}

impl Clone for NodePtr {
    fn clone(&self) -> Self {
        self.shared_mut().register_noderef();
        Self {
            shared: self.shared,
        }
    }
}

impl Drop for NodePtr {
    fn drop(&mut self) {
        self.shared_mut().deregister_noderef();
    }
}
