use std::{
    any::{Any, TypeId},
    cell::LazyCell,
    collections::VecDeque,
    fmt::Debug,
    fs::{self, File},
    io::{BufWriter, Write},
    mem,
    ops::Deref,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};

use fxhash::FxHashMap;
use tokio::{
    runtime::{Builder, RngSeed, Runtime},
    task::{JoinHandle, LocalSet, yield_now},
};

use crate::{
    Error, ErrorKind, Failure, JoinErrorKind, ObjectPath,
    message::Message,
    module::{Prop, PropType, Props, RawProp, UnwindBehaviour},
    node, random,
    runtime::{Globals, NetEvents, NodeLifcycleEventKind, NodeLifecycleEvent},
    time::{Driver, SimTime, TimerSlot},
};

use super::{
    super::{Handler, HandlerId},
    container::{Container, ContainerPtrOwned, ContainerPtrShared},
    node::NodeActiveGuard,
    node::NodePtr,
    ptr::{Ptr, PtrHandler},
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
    globals: Weak<Globals>,
    unwind_behaviour: UnwindBehaviour,

    // # Event execution
    proc: ProcessingSourceCtx,
}

pub(super) struct HandlerRef {
    pub(super) id: HandlerId,
    pub(super) type_id: TypeId,
    pub(super) ptr: *const Container<()>,
    pub(super) dyn_ptr: *mut dyn Handler,
}

#[derive(Debug)]
struct ProcessingSourceCtx {
    pending: VecDeque<(HandlerId, HandlerId, Message)>,
    activation: Option<Activation>,

    tasks: LocalSet,
    rt: LazyCell<Arc<Runtime>>,
    driver: Option<Driver>,
    joining: Vec<JoinHandle<()>>,
}

#[derive(Debug)]
struct Activation {
    handler: PtrHandler,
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
            globals: Weak::new(),
            props: Props::default(),
            unwind_behaviour: UnwindBehaviour::default(),
            proc: ProcessingSourceCtx {
                pending: VecDeque::default(),
                activation: None,

                tasks: LocalSet::new(),
                rt: LazyCell::new(|| {
                    #[allow(unused_mut)]
                    let mut builder = Builder::new_current_thread();
                    #[cfg(feature = "unstable-tokio-enable-time")]
                    builder.enable_time();

                    Arc::new(
                        builder
                            .rng_seed(RngSeed::from_bytes(&random::<u64>().to_le_bytes()))
                            .build()
                            .expect("Failed to build tokio runtime"),
                    )
                }),
                driver: Some(Driver::new()),
                joining: Vec::new(),
            },
        })
    }

    #[inline]
    pub(super) fn path(&self) -> ObjectPath {
        self.path.clone()
    }

    #[inline]
    pub(super) fn set_path(&mut self, path: ObjectPath) {
        self.path = path;
    }

    #[inline]
    pub(super) fn globals(&self) -> Arc<Globals> {
        self.globals.upgrade().expect("globals dropped")
    }

    #[inline]
    pub(super) fn set_globals(&mut self, globals: &Arc<Globals>) {
        self.globals = Arc::downgrade(globals);
    }

    #[inline]
    pub(super) fn unwind_behaviour(&self) -> UnwindBehaviour {
        self.unwind_behaviour
    }

    #[inline]
    pub(super) fn set_unwind_behaviour(&mut self, unwind_behaviour: UnwindBehaviour) {
        self.unwind_behaviour = unwind_behaviour;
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
        self.cnt.fetch_add(1, Ordering::SeqCst);
        self.objects.push(oref);
        // tracing::trace!(prev, "register obj  @ {:?}", ptr::from_ref(self));
    }

    pub(super) fn register_reference(&self) {
        self.cnt.fetch_add(1, Ordering::SeqCst);
        // tracing::trace!(prev, "register ref  @ {:?}", ptr::from_ref(self));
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
            &id,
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
        // tracing::trace!(cnt = prev, "deregister ref @ {:?}", ptr::from_ref(self));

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
        assert_ne!(ptr::from_mut(self), ptr::from_mut(other));

        if other.is_sticky() {
            return other.group(self);
        }

        self.cnt
            .fetch_add(other.cnt.load(Ordering::SeqCst), Ordering::SeqCst);
        self.sticky
            .fetch_add(other.sticky.load(Ordering::SeqCst), Ordering::SeqCst);

        let self_as_ptr = ptr::from_mut(self);
        self.objects.extend(other.objects.drain(..).map(|mut oref| {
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

        let self_as_ptr = ptr::from_ref(self).cast_mut();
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

    pub(super) fn join(&mut self, handle: JoinHandle<()>) {
        // assert(self is active)
        self.proc.joining.push(handle);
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
// # Event processing
//

/// A handle to the current processing context, used for event dispatching
#[derive(Debug, Clone)]
pub struct ProcessingCtx {
    src: HandlerId,
    call_signature: HandlerId,
    active: PtrHandler,
}

impl Activation {
    fn span(&self) -> tracing::Span {
        tracing::trace_span!("", sig=?self.call_signature)
    }
}

impl ProcessingCtx {
    fn from_activation(act: &Activation) -> Self {
        ProcessingCtx {
            src: act.initiator.clone(),
            call_signature: act.call_signature.clone(),
            active: act.handler.clone(),
        }
    }

    /// The handler that dispatched this packet if there is one.
    /// Else `HandlerId::NULL`
    #[must_use]
    pub fn src(&self) -> HandlerId {
        self.src.clone()
    }

    /// The signature under which the executing handler was called.
    ///
    /// This might differ from `active().registration()` because of fabric
    /// fallback matching rules.
    #[must_use]
    pub fn call_signature(&self) -> HandlerId {
        self.call_signature.clone()
    }

    /// The executing handler
    #[must_use]
    pub fn active(&self) -> PtrHandler {
        self.active.clone()
    }

    /// Dispatch a messge to another handler
    ///
    /// This is an out-of-band API. If this function returned, the
    /// message is queued for dispatch, but the handler will not yet been invokeds
    ///
    /// Use other APIs for direct calls.
    pub fn dispatch(&self, msg: Message, to: HandlerId) {
        let queue = &mut self.active.container_header().shared_mut().proc.pending;
        queue.push_back((self.call_signature.clone(), to, msg));
    }

    pub(crate) fn with_harness<R>(
        &self,
        id: HandlerId,
        f: impl FnOnce(ProcessingCtx, PtrHandler) -> R,
    ) -> R {
        self.active()
            .container_header()
            .shared_mut()
            .with_harness(id, f)
    }

    #[allow(clippy::needless_pass_by_value)]
    pub(crate) fn with_harness_raw<R>(
        &self,
        id: HandlerId,
        handler: PtrHandler,
        f: impl FnOnce(ProcessingCtx, PtrHandler) -> R,
    ) -> R {
        self.active()
            .container_header()
            .shared_mut()
            .with_harness_raw(id, handler.clone(), f)
    }
}

impl Shared {
    pub(crate) fn active_handler(&self) -> Option<PtrHandler> {
        self.proc.activation.as_ref().map(|a| a.handler.clone())
    }

    pub(crate) fn active_ctx(&self) -> Option<ProcessingCtx> {
        self.proc
            .activation
            .as_ref()
            .map(ProcessingCtx::from_activation)
    }

    fn join_all_at_sim_end(&mut self, _guard: &NodeActiveGuard) -> Result<(), Vec<Error>> {
        let mut error = self.try_join_all().err().unwrap_or_default();
        for _ in self.proc.joining.drain(..) {
            error.push(Error::new_current(ErrorKind::JoinError(
                JoinErrorKind::NotFinished,
            )));
        }

        if error.is_empty() { Ok(()) } else { Err(error) }
    }

    fn try_join_all(&mut self) -> Result<(), Vec<Error>> {
        if self.proc.joining.is_empty() {
            return Ok(());
        }

        let mut error = Vec::new();

        // NOTE: calling this requires RNG to be set, to seed the runtime;
        // we want to do that only after the lazy cell has been inited but no such API exists.
        // -> check handles.len(), since they can only reaonsably be set after the first real activation of the node
        let _guard = self.proc.rt.enter();

        let mut remaining_handles = Vec::new();
        for handle in self.proc.joining.drain(..) {
            if !handle.is_finished() {
                remaining_handles.push(handle);
                continue;
            }

            match self.proc.rt.block_on(handle) {
                Ok(()) => {}
                Err(e) if e.is_panic() => {
                    // Should be reported already using the panic-hook
                }
                Err(e) => error.push(Error::new_current(ErrorKind::JoinError(
                    JoinErrorKind::Tokio(e),
                ))),
            }
        }

        self.proc.joining = remaining_handles;

        if error.is_empty() { Ok(()) } else { Err(error) }
    }

    fn driver_wakup_handles(&mut self) {
        let driver = self.proc.driver.take();
        if let Some(mut driver) = driver {
            let bumpable = driver.bump();
            if driver.next_wakeup <= SimTime::now() {
                driver.next_wakeup = SimTime::MAX;
            }
            bumpable.into_iter().for_each(TimerSlot::wake_all);
            driver.set();
        }
    }

    fn driver_schedule_wakeups(&mut self) {
        let Some(mut driver) = Driver::unset() else {
            // Somebody stole our driver
            #[cfg(feature = "log-internal")]
            tracing::error!("IO time driver missing after event execution");

            self.proc.driver = Some(Driver::new());
            return;
        };

        if let Some(next_wakeup) = driver.next()
            && next_wakeup < driver.next_wakeup
        {
            #[cfg(feature = "log-internal")]
            tracing::trace!(
                "scheduling new wakeup at {} (prev {})",
                next_wakeup,
                driver.next_wakeup
            );

            driver.next_wakeup = next_wakeup;

            node::api::schedule_event(
                NetEvents::NodeLifecycleEvent(NodeLifecycleEvent {
                    node: NodePtr::from_raw(self),
                    kind: NodeLifcycleEventKind::TimeDriverWakeup,
                }),
                next_wakeup,
            );
        }

        self.proc.driver = Some(driver);
    }

    // Todo: itr is not fae scine multi access to tree when atsimstart creates new handlers

    pub(crate) fn at_sim_start(&mut self) {
        let guard = NodePtr::set_currently_active(NodePtr::from_raw(self));

        self.driver_wakup_handles();

        for leaf in self.tree.iter().collect::<Vec<_>>() {
            let handler = PtrHandler::from_tree(leaf);
            let act = Activation {
                handler: handler.clone(),
                initiator: leaf.id.clone(),
                call_signature: leaf.id.clone(),
                typ: ActivationType::Lifecycle,
            };

            let ctx = ProcessingCtx::from_activation(&act);

            self.proc.activation = Some(act);

            self.proc.tasks.block_on(&self.proc.rt, async {
                let mut handler = handler;

                Harness::new(self)
                    .exec(|| handler.as_mut().at_sim_start(ctx))
                    .catch();
                yield_now().await;
            });
        }

        self.continue_fabric_processing(&guard).unwrap();
    }

    pub(crate) fn at_sim_end(&mut self) -> Result<(), Failure> {
        let guard = NodePtr::set_currently_active(NodePtr::from_raw(self));

        self.driver_wakup_handles();

        let mut errors = Vec::<Error>::new();
        for leaf in self.tree.iter().collect::<Vec<_>>() {
            let handler = PtrHandler::from_tree(leaf);
            let act = Activation {
                handler: handler.clone(),
                initiator: leaf.id.clone(),
                call_signature: leaf.id.clone(),
                typ: ActivationType::Lifecycle,
            };

            let ctx = ProcessingCtx::from_activation(&act);

            self.proc.activation = Some(act);

            let err = self
                .proc
                .tasks
                .block_on(&self.proc.rt, async {
                    let mut handler = handler;
                    let mut result = Ok(());
                    Harness::new(self)
                        .exec(|| result = handler.as_mut().at_sim_end(ctx))
                        .catch();
                    result?;

                    yield_now().await;
                    Ok::<(), Error>(())
                })
                .err();
            errors.extend(err);
        }

        self.continue_fabric_processing(&guard)?;

        self.join_all_at_sim_end(&guard)?;

        self.export_statistics_report()?;

        Ok(())
    }

    pub(crate) fn wakeup(&mut self) -> Result<(), Failure> {
        let guard = NodePtr::set_currently_active(NodePtr::from_raw(self));

        self.driver_wakup_handles();

        let mut errors = Vec::<Error>::new();
        for leaf in self.tree.iter() {
            let handler = PtrHandler::from_tree(leaf);
            let act = Activation {
                handler: handler.clone(),
                initiator: leaf.id.clone(),
                call_signature: leaf.id.clone(),
                typ: ActivationType::Lifecycle,
            };

            self.proc.activation = Some(act);

            let err = self
                .proc
                .tasks
                .block_on(&self.proc.rt, async {
                    yield_now().await;
                    Ok::<(), Error>(())
                })
                .err();
            errors.extend(err);
        }

        self.continue_fabric_processing(&guard)?;

        Ok(())
    }

    pub(crate) fn handle_activation(
        &mut self,
        handler: PtrHandler,
        f: impl FnOnce(ProcessingCtx),
    ) -> Result<(), Error> {
        let guard = NodePtr::set_currently_active(NodePtr::from_raw(self));
        self.driver_wakup_handles();

        let act = Activation {
            handler: handler.clone(),
            initiator: HandlerId::NULL,
            call_signature: HandlerId::NULL,
            typ: ActivationType::DirectCall,
        };

        let ctx = ProcessingCtx::from_activation(&act);
        self.proc.activation = Some(act);

        self.proc.tasks.block_on(&self.proc.rt, async {
            let mut result = ();
            Harness::new(self).exec(|| result = f(ctx)).catch();

            yield_now().await;
        });

        self.proc.activation = None;

        self.continue_fabric_processing(&guard)
    }

    #[allow(clippy::needless_pass_by_value)]
    pub(crate) fn receive_message(&mut self, entry: PtrHandler, msg: Message) -> Result<(), Error> {
        let guard = NodePtr::set_currently_active(NodePtr::from_raw(self));

        // TODO: find a better impl
        let leaf_id = self
            .tree
            .iter()
            .find(|v| v.ptr == entry.container_header())
            .map(|v| v.id.clone())
            .unwrap();

        self.proc.pending.push_back((HandlerId::NULL, leaf_id, msg));

        self.continue_fabric_processing(&guard)
    }

    fn export_statistics_report(&mut self) -> Result<(), Failure> {
        if let Some(dir) = self.globals().dir() {
            let mut statistics = FxHashMap::default();
            for key in self.prop_keys() {
                let prop = self.prop_raw(&key);
                if prop.is_statistic()
                    && let Some(encoded) = prop.as_value()
                {
                    statistics.insert(key, encoded);
                }
            }

            if !statistics.is_empty() {
                let mut path = dir;
                path.push(self.path.as_str());
                path.set_extension("statistics.yml");

                if let Some(parent) = path.parent() {
                    let _ = fs::create_dir_all(parent);
                }

                let mut file = BufWriter::new(File::create(path)?);
                file.write_all(
                    serde_norway::to_string(&statistics)
                        .map_err(Error::other)?
                        .as_bytes(),
                )?;
            }
        }
        Ok(())
    }

    fn continue_fabric_processing(&mut self, _guard: &NodeActiveGuard) -> Result<(), Error> {
        self.driver_wakup_handles();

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
            self.proc.activation = Some(act);

            self.proc.tasks.block_on(&self.proc.rt, async {
                let mut result = Ok(());
                Harness::new(self)
                    .exec(|| result = handler.receive(ctx, msg))
                    .catch();
                result?;

                yield_now().await;
                Ok::<(), crate::Error>(())
            })?;

            self.proc.activation = None;
        }

        self.driver_schedule_wakeups();
        Ok(())
    }

    pub(crate) fn with_harness<R>(
        &mut self,
        id: HandlerId,
        f: impl FnOnce(ProcessingCtx, PtrHandler) -> R,
    ) -> R {
        let Some(handler) = self.find(&id) else {
            todo!("{id:?}")
        };

        self.with_harness_raw(id, handler, f)
    }

    /// A small
    pub(crate) fn with_harness_raw<R>(
        &mut self,
        id: HandlerId,
        handler: PtrHandler,
        f: impl FnOnce(ProcessingCtx, PtrHandler) -> R,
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

    fn find(&self, id: &HandlerId) -> Option<PtrHandler> {
        self.tree.find(id).map(|v| PtrHandler::from_tree(v))
    }
}

impl Deref for ProcessingCtx {
    type Target = PtrHandler;
    fn deref(&self) -> &Self::Target {
        &self.active
    }
}

//
//
//

#[must_use]
pub(super) struct Harness<'a> {
    ctx: &'a Shared,
    unwind: Option<Box<dyn Any + Send + 'static>>,
}

impl<'a> Harness<'a> {
    pub(super) fn new(ctx: &'a Shared) -> Self {
        Harness { ctx, unwind: None }
    }

    pub(super) fn exec(mut self, f: impl FnOnce()) -> Self {
        self.unwind = catch_unwind(AssertUnwindSafe(f)).err();
        self
    }

    pub(super) fn catch(self) {
        // The panic report procedure was completed within the panic hook.
        // However sync panics will auto-crash the node, so start the
        // unwind / restart process if required.
        if self.unwind.is_some() {
            let behaviour = self.ctx.unwind_behaviour;
            // self.ctx.state.set(State::Shutdown);
            // emit(SIGNAL_MODULE_PANICED, Body::empty());

            if behaviour.on_panic_recover {
                //
            }
        }
    }

    pub(super) fn pass(self) {
        std::mem::drop(self);
    }
}
