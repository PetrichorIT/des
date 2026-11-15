use des_sync_utils::SwapLock;

use crate::{
    Error, ObjectPath,
    module::{Prop, PropType, Props, RawProp},
    node::{
        HandlerPtr, ProcessingCtx,
        mem::{Ptr, shared::Shared},
    },
};

/// A pointer that refers to a node specically
#[derive(Debug)]
pub struct NodePtr {
    shared: *mut Shared,
}

static ACTIVE_NODE: SwapLock<Option<NodePtr>> = SwapLock::new(None);

impl NodePtr {
    fn shared(&self) -> &Shared {
        unsafe { &*self.shared }
    }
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
    pub fn create() -> Self {
        Self::from_raw(Box::into_raw(Shared::create()))
    }

    /// Retrives the currently active node.
    pub fn current() -> Option<NodePtr> {
        ACTIVE_NODE.read().clone()
    }

    pub(crate) fn set_currently_active(mut ptr: Option<NodePtr>) -> Option<NodePtr> {
        ACTIVE_NODE.swap(&mut ptr);
        ptr
    }

    pub(crate) fn at_sim_start(&self) {
        self.shared_mut().at_sim_start()
    }

    /// Returns the `ObjectPath` of this node.
    pub fn path(&self) -> ObjectPath {
        self.shared().path()
    }

    pub(crate) fn set_name(&self, name: ObjectPath) {
        self.shared_mut().set_path(name);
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
    /// let sid = node.prop::<u32>("sid").expect("cannot retrieve");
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
    pub fn prop_raw(&self, key: &str) -> RawProp {
        self.shared_mut().prop_raw(key)
    }

    /// Returns the keys to all available props.
    ///
    /// See [`Prop`] for more information.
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
    pub fn get_object<T: 'static>(&self) -> Option<Ptr<T>> {
        self.shared().get_object()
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
    /// let gates = node.get_objects::<P2PGate>().unwrap();
    /// ```
    pub fn get_objects<T: 'static>(&self) -> Option<Ptr<T>> {
        self.shared().get_object()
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
    pub fn active_handler(&self) -> Option<HandlerPtr> {
        self.shared_mut().active_handler()
    }

    /// Retrieves the processing context associated with the current
    /// handler activation
    pub fn active_ctx(&self) -> Option<ProcessingCtx> {
        self.shared_mut().active_ctx()
    }

    // TBD:
    //
    // - child() -> just a remapping to global(me().path() + key)
    // - gate() -> To be implemented as an extension to normal object handling
    // - gates() -> multiple objects retrival (get_objects())
    // - shutdown/restart ????
    // - spawner() - relevant for props and registration with at_sim_time
    // - unwind hebaviour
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
