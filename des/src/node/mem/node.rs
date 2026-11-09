use des_sync_utils::SwapLock;

use crate::node::{
    HandlerPtr, ProcessingCtx,
    mem::{Ptr, shared::Shared},
};

#[derive(Debug)]
pub struct NodePtr {
    shared: *mut Shared,
}

static ACTIVE_NODE: SwapLock<Option<NodePtr>> = SwapLock::new(None);

impl NodePtr {
    fn shared(&self) -> &mut Shared {
        unsafe { &mut *self.shared }
    }

    pub(crate) fn from_raw(shared: *mut Shared) -> Self {
        unsafe {
            let shared = &*shared;
            shared.register_noderef();
        }

        Self { shared }
    }

    pub fn create_new() -> Self {
        Self::from_raw(Box::into_raw(Shared::create_new()))
    }

    pub fn currently_active() -> Option<NodePtr> {
        ACTIVE_NODE.read().clone()
    }

    pub(crate) fn set_currently_active(mut ptr: Option<NodePtr>) -> Option<NodePtr> {
        ACTIVE_NODE.swap(&mut ptr);
        ptr
    }

    pub(crate) fn at_sim_start(&self) {
        self.shared().at_sim_start()
    }

    pub fn attach<U: 'static>(&self, ptr: &Ptr<U>) {
        self.shared().group(ptr.container().shared_mut());
    }

    pub fn active_handler(&self) -> Option<HandlerPtr> {
        self.shared().active_handler()
    }

    pub fn active_ctx(&self) -> Option<ProcessingCtx> {
        self.shared().active_ctx()
    }
}

unsafe impl Send for NodePtr {}
unsafe impl Sync for NodePtr {}

impl Clone for NodePtr {
    fn clone(&self) -> Self {
        self.shared().register_noderef();
        Self {
            shared: self.shared,
        }
    }
}

impl Drop for NodePtr {
    fn drop(&mut self) {
        self.shared().deregister_noderef();
    }
}
