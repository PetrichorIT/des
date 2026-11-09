use std::{
    any::{TypeId, type_name},
    collections::VecDeque,
    ops::Deref,
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::{Error, message::Message, node::mem::node::NodePtr};

use super::{
    Handler, HandlerId,
    container::{Container, drop_container_wrap},
    ptr::{HandlerPtr, Ptr},
    tree::HandlerTree,
};

pub struct Shared {
    cnt: AtomicUsize,
    objects: Vec<ObjectRef>,
    tree: HandlerTree<HandlerRef>,
    proc: ProcessingSourceCtx,
    sticky: AtomicUsize, // whether there are some non-updateable ptrs to this shared
}

pub(super) struct ObjectRef {
    id: TypeId,
    type_name: &'static str,
    ptr: *mut Container<()>,
    vf_drop_container: unsafe fn(*mut Container<()>),
}

pub(super) struct HandlerRef {
    pub(super) id: TypeId,
    pub(super) type_name: &'static str,
    pub(super) ptr: *const Container<()>,
    pub(super) dyn_ptr: *mut dyn Handler,
}

#[derive(Debug, Default)]
struct ProcessingSourceCtx {
    pending: VecDeque<(HandlerId, HandlerId, Message)>,
    activation: Option<Activation>,
}

#[derive(Debug)]
struct Activation {
    handler: HandlerPtr,
    initiator: HandlerId,
    typ: ActivationType,
}

#[derive(Debug)]
enum ActivationType {
    Dispatch,
    DirectCall,
    Lifecycle,
}

impl Shared {
    pub fn create_new() -> Box<Shared> {
        Box::new(Shared {
            cnt: AtomicUsize::new(0),
            objects: Vec::new(),
            tree: HandlerTree::default(),
            proc: ProcessingSourceCtx::default(),
            sticky: AtomicUsize::new(0),
        })
    }

    pub fn register_object<T: 'static>(&mut self, inner: &mut Box<Container<T>>) {
        let oref = ObjectRef {
            id: TypeId::of::<T>(),
            type_name: type_name::<T>(),
            ptr: Box::as_mut_ptr(inner).cast(),
            vf_drop_container: drop_container_wrap::<T>,
        };
        self.cnt.fetch_add(1, Ordering::SeqCst);
        self.objects.push(oref);
    }

    pub fn register_reference(&self) {
        self.cnt.fetch_add(1, Ordering::SeqCst);
    }

    pub fn register_noderef(&self) {
        self.cnt.fetch_add(1, Ordering::SeqCst);
        self.sticky.fetch_add(1, Ordering::SeqCst);
    }

    pub fn register_handler<T: Handler>(&mut self, inner: &Container<T>) {
        assert!(self.get_object::<T>().is_some()); // Maybe not that might be interesting
        let dyn_ptr: *const dyn Handler = &inner.value;
        self.tree.insert(
            inner.value.id(),
            HandlerRef {
                id: TypeId::of::<T>(),
                type_name: type_name::<T>(),
                ptr: ptr::from_ref(inner).cast(),
                dyn_ptr: dyn_ptr.cast_mut(),
            },
        );
    }

    //

    pub fn deregister_reference(&self) {
        let prev = self.cnt.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            // FIXME: this is a dirty fix since self will be invalidated
            unsafe {
                let ptr = ptr::from_ref(self).cast_mut();
                let boxed = Box::from_raw(ptr);
                drop(boxed);
            }
        }
    }

    pub fn deregister_noderef(&self) {
        self.cnt.fetch_sub(1, Ordering::SeqCst);
        self.sticky.fetch_sub(1, Ordering::SeqCst);
    }

    //

    pub fn is_sticky(&self) -> bool {
        self.sticky.load(Ordering::SeqCst) > 0
    }

    pub fn group(&mut self, other: &mut Shared) {
        assert!(
            !self.is_sticky() || !other.is_sticky(),
            "cannot aggregate two sticky elements"
        );
        assert_ne!(self as *mut Shared, other as *mut Shared);

        if other.is_sticky() {
            return other.group(self);
        }

        self.cnt
            .fetch_add(other.cnt.load(Ordering::SeqCst), Ordering::SeqCst);
        self.sticky
            .fetch_add(other.sticky.load(Ordering::SeqCst), Ordering::SeqCst);

        let self_as_ptr = self as *mut Shared;
        self.objects.extend(other.objects.drain(..).map(|oref| {
            unsafe {
                let container = &mut *(&mut *oref.ptr.cast::<Container<()>>());
                container.shared = self_as_ptr;
            }
            oref
        }));

        self.tree.extend(other.tree.own());
        self.check_integrity();

        unsafe {
            drop(Box::from_raw(other));
        }
    }

    fn check_integrity(&self) {}

    fn next(&mut self) -> Option<(HandlerId, HandlerId, Message)> {
        self.proc.pending.pop_front()
    }

    pub(super) fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        let id = TypeId::of::<U>();
        let leaf = self.objects.iter().find(|oref| oref.id == id)?;
        let container: *mut Container<U> = leaf.ptr.cast();

        Some(Ptr::from_raw(container))
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        for oref in self.objects.drain(..) {
            unsafe { (oref.vf_drop_container)(oref.ptr) }
        }
    }
}

// TODO: event processing in shared

#[derive(Clone)]
pub struct ProcessingCtx {
    src: HandlerId,
    active: HandlerPtr,
}

impl ProcessingCtx {
    pub(crate) fn from_activation(act: &Activation) -> Self {
        ProcessingCtx {
            src: act.initiator.clone(),
            active: act.handler.clone(),
        }
    }

    pub fn src(&self) -> HandlerId {
        self.src.clone()
    }

    pub fn active(&self) -> HandlerPtr {
        self.active.clone()
    }

    #[deprecated]
    pub fn send_to(&self, to: HandlerId, msg: Message) {
        self.dispatch(msg, to);
    }

    pub fn dispatch(&self, msg: Message, to: HandlerId) {
        let queue = &mut self.active.container_header().shared_mut().proc.pending;
        queue.push_back((self.active().id(), to, msg));
    }
}

impl Shared {
    pub fn active_handler(&self) -> Option<HandlerPtr> {
        self.proc.activation.as_ref().map(|a| a.handler.clone())
    }

    pub fn active_ctx(&self) -> Option<ProcessingCtx> {
        self.proc
            .activation
            .as_ref()
            .map(ProcessingCtx::from_activation)
    }

    pub fn at_sim_start(&mut self) {
        NodePtr::set_currently_active(Some(NodePtr::from_raw(self)));

        for leaf in self.tree.iter() {
            let handler = HandlerPtr::from_tree(leaf);
            let act = Activation {
                handler: handler.clone(),
                initiator: handler.id(),
                typ: ActivationType::Lifecycle,
            };

            let ctx = ProcessingCtx::from_activation(&act);
            self.proc.activation = Some(act);

            handler.at_sim_start(ctx);
        }

        NodePtr::set_currently_active(None);
    }

    pub fn start_event_processing(&mut self, entry: HandlerPtr, msg: Message) -> Result<(), Error> {
        self.proc
            .pending
            .push_back((HandlerId::NULL, entry.id(), msg));

        NodePtr::set_currently_active(Some(NodePtr::from_raw(self)));

        while let Some((src, dst, msg)) = self.next() {
            println!("proc({src:?}, {dst:?}, ...)");
            let handler = self.find(&dst).unwrap();
            let act = Activation {
                handler: handler.clone(),
                initiator: src.clone(),
                typ: ActivationType::Dispatch,
            };

            let ctx = ProcessingCtx::from_activation(&act);
            self.proc.activation = Some(act);

            handler.receive(ctx, msg)?;
        }

        NodePtr::set_currently_active(None);
        Ok(())
    }

    fn find(&self, id: &HandlerId) -> Option<HandlerPtr> {
        self.tree.find(id).map(|v| HandlerPtr::from_tree(v))
    }
}

impl Deref for ProcessingCtx {
    type Target = HandlerPtr;
    fn deref(&self) -> &Self::Target {
        &self.active
    }
}
