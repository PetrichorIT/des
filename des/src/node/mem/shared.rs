use std::{
    any::TypeId,
    collections::VecDeque,
    fmt::Debug,
    mem,
    ops::Deref,
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::{
    Error, ObjectPath,
    message::Message,
    module::{Prop, PropType, Props, RawProp},
    node::mem::container::ContainerPtrShared,
};

use super::{
    super::{Handler, HandlerId},
    NodePtr,
    container::{Container, ContainerPtrOwned},
    ptr::{HandlerPtr, Ptr},
    tree::HandlerTree,
};

pub(crate) struct Shared {
    // # Memory managment
    cnt: AtomicUsize,
    objects: Vec<ContainerPtrOwned>, // Multiple mentions of the same TypeID are allowed
    tree: HandlerTree<HandlerRef>,
    sticky: AtomicUsize, // whether there are some non-updateable ptrs to this shared

    // # Node information
    path: ObjectPath,
    props: Props,

    // # Event execution
    proc: ProcessingSourceCtx,
}

pub(super) struct HandlerRef {
    pub(super) id: HandlerId,
    pub(super) type_id: TypeId,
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
    call_signature: HandlerId,
    typ: ActivationType,
}

#[derive(Debug)]
enum ActivationType {
    Dispatch,
    DirectCall,
    Lifecycle,
}

impl Shared {
    pub(super) fn create() -> Box<Shared> {
        Box::new(Shared {
            cnt: AtomicUsize::new(0),
            objects: Vec::new(),
            tree: HandlerTree::default(),
            sticky: AtomicUsize::new(0),
            path: ObjectPath::default(),
            props: Props::default(),
            proc: ProcessingSourceCtx::default(),
        })
    }

    #[inline]
    pub(super) fn path(&self) -> ObjectPath {
        self.path.clone()
    }

    #[inline]
    pub(super) fn set_path(&mut self, path: ObjectPath) {
        self.path = path
    }

    #[inline]
    pub(super) fn prop<T: PropType>(&mut self, key: &str) -> Result<Prop<T>, Error> {
        self.props.get(key)
    }

    #[inline]
    pub(super) fn prop_raw(&mut self, key: &str) -> RawProp {
        self.props.get_raw(key)
    }

    #[inline]
    pub(super) fn prop_keys(&self) -> Vec<String> {
        self.props.keys()
    }

    #[inline]
    pub(super) fn set_props(&mut self, props: Props) {
        self.props = props;
    }

    pub(super) fn register_object(&mut self, oref: ContainerPtrOwned) {
        let prev = self.cnt.fetch_add(1, Ordering::SeqCst);
        self.objects.push(oref);
        tracing::trace!(prev, "register obj  @ {:?}", self as *const Self);
    }

    pub(super) fn register_reference(&self) {
        let prev = self.cnt.fetch_add(1, Ordering::SeqCst);
        tracing::trace!(prev, "register ref  @ {:?}", self as *const Self);
    }

    pub(super) fn register_noderef(&self) {
        self.cnt.fetch_add(1, Ordering::SeqCst);
        self.sticky.fetch_add(1, Ordering::SeqCst);
    }

    #[allow(invalid_reference_casting)]
    pub(super) fn register_handler<T: Handler>(&mut self, id: HandlerId, container: &Container<T>) {
        assert!(self.get_object::<T>().is_some()); // Maybe not that might be interesting
        let dyn_ptr: *const dyn Handler = &container.value;
        self.tree.insert(
            id.clone(),
            HandlerRef {
                id: id.clone(),
                type_id: TypeId::of::<T>(),
                ptr: ptr::from_ref(container).cast(),
                dyn_ptr: dyn_ptr.cast_mut(),
            },
        );

        let ptr = ptr::from_ref(container).cast_mut();
        unsafe { (&mut *ptr).registration = Some(id) }
    }

    //

    pub(super) fn deregister_reference(&self) {
        let prev = self.cnt.fetch_sub(1, Ordering::SeqCst);
        tracing::trace!(cnt = prev, "deregister ref @ {:?}", self as *const Self);

        if prev == 1 {
            // FIXME: this is a dirty fix since self will be invalidated
            unsafe {
                let ptr = ptr::from_ref(self).cast_mut();
                let boxed = Box::from_raw(ptr);
                drop(boxed);
            }
        }
    }

    pub(super) fn deregister_noderef(&self) {
        self.cnt.fetch_sub(1, Ordering::SeqCst);
        self.sticky.fetch_sub(1, Ordering::SeqCst);
    }

    //

    pub(super) fn is_sticky(&self) -> bool {
        self.sticky.load(Ordering::SeqCst) > 0
    }

    pub(super) fn group(&mut self, other: &mut Shared) {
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
            oref.update_shared(self_as_ptr);
            oref
        }));

        self.tree.extend(other.tree.own());
        self.check_integrity();

        unsafe {
            drop(Box::from_raw(other));
        }
    }

    fn check_integrity(&self) {
        // The following invariants must be true:
        // 1. All objects in self.objects must point to this coordinator
        // 2. All handlers in the tree must be in self.objects
        // 3. The sum of all ocnt in Container<T> must add up to cnt-sticky
        // 4. TypeIDs of containers must match the group entires

        let self_as_ptr = (self as *const Shared).cast_mut();
        let objcnt_sum: usize = self
            .objects
            .iter()
            .map(|object| {
                let container = object.container_header();
                assert_eq!(
                    container.shared, self_as_ptr,
                    "ill-formated group: different group ptr's"
                );
                assert_eq!(
                    container.type_id,
                    object.id(),
                    "ill-formated container: type-id mismatch"
                );
                container.ocnt.load(Ordering::SeqCst)
            })
            .sum();

        let noderef_cnt = self.sticky.load(Ordering::SeqCst);
        let group_cnt = self.cnt.load(Ordering::SeqCst);
        assert_eq!(
            objcnt_sum + noderef_cnt,
            group_cnt,
            "ill-formated group: cnt mismatch"
        );

        self.tree.iter().for_each(|leaf| {
            assert_eq!(
                self.objects
                    .iter()
                    .find(|e| e.id() == leaf.type_id)
                    .map(|e| e.as_shared().as_ptr()),
                Some(leaf.ptr)
            );
        });
    }

    fn next(&mut self) -> Option<(HandlerId, HandlerId, Message)> {
        self.proc.pending.pop_front()
    }

    pub(super) fn get_id_for_handler<T: Handler>(&self) -> Option<HandlerId> {
        self.tree
            .iter()
            .find_map(|e| (e.type_id == TypeId::of::<T>()).then_some(e.id.clone()))
    }

    pub(super) fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        let id = TypeId::of::<U>();
        let leaf = self.objects.iter().find(|oref| oref.id() == id)?;
        let container: ContainerPtrShared<U> = leaf.as_shared();

        Some(Ptr::from_raw(container))
    }

    pub(super) fn get_objects<U: 'static>(&self) -> Vec<Ptr<U>> {
        let id = TypeId::of::<U>();
        self.objects
            .iter()
            .filter(|oref| oref.id() == id)
            .map(|leaf| Ptr::from_raw(leaf.as_shared()))
            .collect()
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.tree = HandlerTree::default();
        for oref in self.objects.drain(..) {
            // SAFETY:
            // The fact that Shared is dropped implies that cnt=0 (SeqCst)
            // Thus no Ptr,HandlerPtr,NodePtr that points to this Shared exist
            // However containers in self.objects point to self
            // Thus no Ptr,HandlerPtr,NodePtr point to these containers
            //
            // Only internal PTRs in Shared may point to Container,
            // But Tree is dropped, so exclusive ownership.
            //
            // Additional vf is matched to T actual of *const Container<()>
            drop(oref);
        }
    }
}

//
// # Debugging
//

impl Shared {
    pub fn fmt(&self) -> Fmt<'_> {
        Fmt { s: self }
    }
}

struct Fmt<'a> {
    s: &'a Shared,
}

struct FmtLeaf<'a> {
    l: &'a HandlerRef,
}

impl Debug for Fmt<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Group")
            .field("path", &self.s.path)
            .field("cnt", &self.s.cnt)
            .field("sticky", &self.s.sticky)
            .field("objects", &self.s.objects)
            .field(
                "tree",
                &self
                    .s
                    .tree
                    .iter()
                    .map(|l| FmtLeaf { l })
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl Debug for FmtLeaf<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        unsafe { write!(f, "({:?} @ {:?})", &(&*self.l.ptr).ocnt, self.l.ptr) }
    }
}

//
// # Event processing
//

/// A handle to the current processing context, used for event dispatching
#[derive(Debug, Clone)]
pub struct ProcessingCtx {
    src: HandlerId,
    call_signature: HandlerId,
    active: HandlerPtr,
}

impl Activation {
    fn span(&self) -> tracing::Span {
        tracing::trace_span!("", sig=?self.call_signature)
    }
}

impl ProcessingCtx {
    pub(crate) fn from_activation(act: &Activation) -> Self {
        ProcessingCtx {
            src: act.initiator.clone(),
            call_signature: act.call_signature.clone(),
            active: act.handler.clone(),
        }
    }

    pub fn src(&self) -> HandlerId {
        self.src.clone()
    }

    pub fn call_signature(&self) -> HandlerId {
        self.call_signature.clone()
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
        queue.push_back((self.call_signature.clone(), to, msg));
    }

    pub fn with_harness<R>(
        &self,
        id: HandlerId,
        f: impl FnOnce(ProcessingCtx, HandlerPtr) -> R,
    ) -> R {
        self.active()
            .container_header()
            .shared_mut()
            .with_harness(id, f)
    }

    pub fn with_harness_raw<R>(
        &self,
        id: HandlerId,
        handler: HandlerPtr,
        f: impl FnOnce(ProcessingCtx, HandlerPtr) -> R,
    ) -> R {
        self.active()
            .container_header()
            .shared_mut()
            .with_harness_raw(id, handler.clone(), f)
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
                initiator: leaf.id.clone(),
                call_signature: leaf.id.clone(),
                typ: ActivationType::Lifecycle,
            };

            let ctx = ProcessingCtx::from_activation(&act);
            self.proc.activation = Some(act);

            handler.at_sim_start(ctx);
        }

        NodePtr::set_currently_active(None);
    }

    pub fn start_event_processing(&mut self, entry: HandlerPtr, msg: Message) -> Result<(), Error> {
        // TODO: find a better impl
        let leaf_id = self
            .tree
            .iter()
            .find(|v| v.ptr == entry.container_header())
            .map(|v| v.id.clone())
            .unwrap();

        self.proc.pending.push_back((HandlerId::NULL, leaf_id, msg));

        NodePtr::set_currently_active(Some(NodePtr::from_raw(self)));

        while let Some((src, dst, msg)) = self.next() {
            eprintln!("{}: proc({src:?}, {dst:?}, ...)", self.path);
            let handler = self.find(&dst).unwrap();
            let act = Activation {
                handler: handler.clone(),
                initiator: src.clone(),
                call_signature: dst,
                typ: ActivationType::Dispatch,
            };

            let ctx = ProcessingCtx::from_activation(&act);
            let span = act.span();
            self.proc.activation = Some(act);

            span.in_scope(|| handler.receive(ctx, msg))?;

            self.proc.activation = None;
        }

        NodePtr::set_currently_active(None);
        Ok(())
    }

    pub fn with_harness<R>(
        &mut self,
        id: HandlerId,
        f: impl FnOnce(ProcessingCtx, HandlerPtr) -> R,
    ) -> R {
        let Some(handler) = self.find(&id) else {
            todo!("{id:?}")
        };

        self.with_harness_raw(id, handler, f)
    }

    /// A small
    pub fn with_harness_raw<R>(
        &mut self,
        id: HandlerId,
        handler: HandlerPtr,
        f: impl FnOnce(ProcessingCtx, HandlerPtr) -> R,
    ) -> R {
        let act = Activation {
            initiator: self
                .proc
                .activation
                .as_ref()
                .map_or(HandlerId::NULL, |a| a.call_signature.clone()),
            handler: handler.clone(),
            call_signature: id,
            typ: ActivationType::DirectCall,
        };
        let ctx = ProcessingCtx::from_activation(&act);
        let span = act.span();

        let mut swap = Some(act);
        mem::swap(&mut swap, &mut self.proc.activation);

        let r = span.in_scope(|| f(ctx, handler));

        self.proc.activation = swap;
        r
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
