use std::ops::{Deref, DerefMut};

use des_sync_utils::SwapLock;

use crate::{
    Error,
    message::Message,
    node::{HandlerId, ProcessingCtx},
};

use super::{Handler, Ptr, Shared, aggregate, drop_ptr};

// TODO: Shared PTR will not be reset with aggregation, make another indirection
#[derive(Debug)]
pub struct PtrHandler {
    pub dyn_ptr: *const dyn Handler,
    pub shared: *mut Shared,
}

impl<T: Handler> Ptr<T> {
    pub fn untyped(&self) -> PtrHandler {
        self.inner().shared().inc();
        PtrHandler {
            dyn_ptr: &self.inner().value,
            shared: self.inner().shared,
        }
    }
}

static ACT_NODE: SwapLock<Option<PtrHandler>> = SwapLock::new(None);

impl PtrHandler {
    pub fn current() -> Option<Self> {
        ACT_NODE.read().clone()
    }
}

impl PtrHandler {
    pub(crate) fn shared(&self) -> &mut Shared {
        unsafe { &mut *self.shared }
    }

    pub fn aggregate<U: 'static>(&self, other: &Ptr<U>) {
        aggregate(self.shared(), other.inner().shared());
    }

    fn find(&self, id: &HandlerId) -> Option<PtrHandler> {
        self.shared().tree.find(id).map(|v| {
            self.shared().inc();
            PtrHandler {
                dyn_ptr: v.dyn_ptr,
                shared: self.shared,
            }
        })
    }

    pub fn start_event_processing(&self, msg: Message) -> Result<(), Error> {
        let shared = self.shared();
        shared
            .proc
            .pending
            .push_back((HandlerId::NULL, self.id(), msg));

        while let Some((src, dst, msg)) = self.shared().next() {
            println!("proc({src:?}, {dst:?}, ...)");
            let mut att = self.find(&dst).unwrap();

            let ctx = ProcessingCtx {
                src: src,
                me: dst,
                originator: self.clone(),
                active: att.clone(),
            };

            ACT_NODE.swap(&mut Some(att.clone())); // Was an +1 here
            // println!("- {}", att.type_name);
            att.receive(ctx, msg)?;

            ACT_NODE.swap(&mut None);
        }
        Ok(())
    }
}

impl Clone for PtrHandler {
    fn clone(&self) -> Self {
        self.shared().inc();
        Self {
            dyn_ptr: self.dyn_ptr,
            shared: self.shared,
        }
    }
}

impl Deref for PtrHandler {
    type Target = dyn Handler;
    fn deref(&self) -> &Self::Target {
        unsafe { &*self.dyn_ptr }
    }
}

impl DerefMut for PtrHandler {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { &mut *self.dyn_ptr.cast_mut() }
    }
}

impl Drop for PtrHandler {
    fn drop(&mut self) {
        drop_ptr(self.shared());
    }
}
