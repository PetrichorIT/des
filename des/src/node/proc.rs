//! Processing
//!
//! This fie contains the basic event processing logic for nodes
//! including the async runtime intergration
//!
//! # Async model
//!
//! Tasks are not associated to any particular object, but rather
//! the how object itself. Async work happens in `Node::drain`, but
//! the runtime is entered with `rt_dispatch`. The model for event execution
//! should be:
//!
//! 1. Set active node
//! 2. Enter runtime ctx, schedule time drivers (if observable in sync)
//! 3. Execute object-closure (if handler activation)
//! 4. Nested calls to other objects using `Ptr::execute`
//! 5. Unset active node (TODO: maybe)
//! 6. `Node::drain`, execute async tasks work
//! 7. Time driver cleanup
//!
//! ## Nesting
//!
//! One node (from an async context) may call into another nodes context with `Ptr::execute`.
//! While this is tricky, we allow it. This causes a `rt_dispatch` / `drain` on the other node.
//! Note that this will be deferred and executed in the top-level drain. Drain must ensure
//! the right global configuration.
//!
//! ## Observables
//!
//! In the async context, the active node is set, the active object is unset
//!
//! ## Joining
//!
//! Tasks can be registered as joinable, so that the runtime tries to join these tasks
//! at the end of the simulation. This can be used to just forward task errors, but also
//! using `require_join` to ensure termination.

use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::VecDeque,
    fmt, mem,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use des_sync_utils::SwapLock;
use tokio::{
    runtime::{Builder, Handle, RngSeed, Runtime},
    task::{JoinHandle, yield_now},
};

use crate::{
    node::{Me, ObjUID, Object, Ptr, WeakPtr},
    runtime::{NetEvents, NodeEvent, NodeEventKind},
    time::{Driver, SimTime, TimerSlot},
};

use super::Node;

/// A node's runtime: created on first use, dropped by `sim_end`.
#[derive(Debug, Default)]
pub(super) struct Exec {
    /// Set when the runtime is created; read without locking, so tasks can spawn
    /// while a drain holds `rt`.
    pub handle: OnceLock<Handle>,
    /// Held for the duration of a drain (serializes drains) and by shutdown.
    pub rt: Mutex<Option<Runtime>>,
    pub closed: AtomicBool,
    pub driver: Mutex<Option<Driver>>,
    pub joining: Mutex<Vec<JoinHandle<()>>>,

    pub initiator: Mutex<Option<Initiator>>,
}

/// The initator of the current node activity
#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum Initiator {
    /// An object activation, scheduled through `Ptr::schedule_*`
    Object(WeakPtr<dyn Object>),
    /// A node event, not associated with any particular object.
    Node(Weak<Node>),
}

unsafe impl Send for Driver {}

impl Exec {
    pub(super) fn is_live(&self) -> bool {
        self.handle.get().is_some() && !self.closed.load(Ordering::Acquire)
    }

    fn handle(&self) -> Result<Handle, RuntimeClosed> {
        if self.closed.load(Ordering::Acquire) {
            return Err(RuntimeClosed);
        }

        if let Some(h) = self.handle.get() {
            return Ok(h.clone());
        }

        let mut g = self.rt.lock().unwrap_or_else(PoisonError::into_inner);
        if self.closed.load(Ordering::Acquire) {
            return Err(RuntimeClosed);
        }

        if g.is_none() {
            println!("[*] initializing tokio rt");

            // `event_interval(MAX)`: a drain runs every ready task before it looks at its own future again.

            let rt = if cfg!(test) {
                Builder::new_current_thread()
                    .event_interval(u32::MAX)
                    .rng_seed(RngSeed::from_bytes(&[1, 2, 3])) // Fixed seed so no RNG is needed, TODO: reconsider
                    .build()
                    .expect("a current-thread runtime always builds")
            } else {
                Builder::new_current_thread()
                    .event_interval(u32::MAX)
                    .rng_seed(RngSeed::from_bytes(
                        &crate::runtime::random::<u64>().to_le_bytes(),
                    ))
                    .build()
                    .expect("a current-thread runtime always builds")
            };

            let _ = self.handle.set(rt.handle().clone());
            *g = Some(rt);
            *self.driver.lock().unwrap() = Some(Driver::new()); // TODO: no really sync
        }

        Ok(self.handle.get().expect("set above").clone())
    }

    /// Run every ready task (see `DRAIN_ROUNDS`). The main future is only ever a lone yield:
    /// anything that could wait would park the thread and hang the simulation.
    fn drain_once(&self) {
        let g = self.rt.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(rt) = g.as_ref() {
            rt.block_on(async {
                for _ in 0..DRAIN_ROUNDS {
                    yield_now().await;
                }
            });
        }
    }

    pub(super) fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        let rt = self
            .rt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(rt) = rt {
            rt.shutdown_background();
        } // drops pending tasks; allowed from any context
    }
}

//
// # Errors
//

/// The node's runtime has been torn down (after `sim_end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeClosed;
impl fmt::Display for RuntimeClosed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the node's runtime has been shut down")
    }
}
impl std::error::Error for RuntimeClosed {}

/// Why [`Me::spawn`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnError {
    /// An `Me` related error
    Me(String),
    /// A runtime has been closed
    Closed,
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpawnError::Me(e) => e.fmt(f),
            SpawnError::Closed => RuntimeClosed.fmt(f),
        }
    }
}

impl std::error::Error for SpawnError {}

impl From<RuntimeClosed> for SpawnError {
    fn from(_: RuntimeClosed) -> Self {
        SpawnError::Closed
    }
}

/// How many times one drain lets every ready task run once more. A task that yields
/// (explicitly, or by exhausting tokio's cooperative budget) advances one step per
/// round; a task that needs more rounds than this is picked up by the next drain.
pub(super) const DRAIN_ROUNDS: usize = 8;

/// Per-thread dispatch state: simulations are single-threaded, and a thread is "inside"
/// at most one runtime at a time.
#[derive(Default)]
struct Ctx {
    /// Number of `dispatch` calls currently on this thread's stack.
    depth: Cell<u32>,
    /// True while this thread is inside a drain (that is, inside some node's tasks).
    in_drain: Cell<bool>,
    /// Nodes whose drain was requested while it could not run yet.
    deferred: RefCell<Vec<Arc<Node>>>,
}
thread_local! { static CTX: Ctx = Ctx::default(); }

struct DepthGuard;
impl DepthGuard {
    fn enter() -> Self {
        CTX.with(|c| c.depth.set(c.depth.get() + 1));
        DepthGuard
    }
}
impl Drop for DepthGuard {
    fn drop(&mut self) {
        CTX.with(|c| c.depth.set(c.depth.get() - 1));
    }
}

struct DrainGuard;
impl DrainGuard {
    fn enter() -> Self {
        CTX.with(|c| c.in_drain.set(true));
        DrainGuard
    }
}
impl Drop for DrainGuard {
    fn drop(&mut self) {
        CTX.with(|c| c.in_drain.set(false));
    }
}

impl Node {
    /// Returns the initiating event
    pub fn initator(&self) -> Initiator {
        self.exec
            .initiator
            .lock()
            .unwrap()
            .clone()
            .expect("no init") // TODO: change API
    }

    /// Spawn a future on this node's runtime, creating the runtime on first use. The
    /// task first runs at the next drain: the end of the enclosing `dispatch`, or an
    /// explicit [`Node::drain`] (setup-time spawns therefore run when `sim_start` ends).
    ///
    /// # Errors
    ///
    /// Refuses to spawn if the runtime is closed.
    pub fn spawn<F>(self: &Arc<Self>, fut: F) -> Result<JoinHandle<F::Output>, RuntimeClosed>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        Ok(self.root().exec.handle()?.spawn(fut))
    }

    /// TODO: doc
    pub fn execute<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        self.rt_dispatch(unsafe { mem::transmute(&()) }, f)
    }

    #[allow(clippy::unused_self)]
    pub(super) fn rt_in_drain(&self) -> bool {
        CTX.with(|c| c.in_drain.get())
    }

    /// Run `f` as one simulation event of this node: the node's runtime context is entered, so
    /// ambient `tokio::spawn` works inside `f` and lands on this node, and when the outermost
    /// dispatch on this thread ends, every node touched is drained (zero simulated time).
    /// Dispatches nest; drains are deferred to the outermost one, so a handler is never
    /// interrupted by tasks. Creates the runtime on first use.
    pub(super) fn rt_dispatch<R>(
        self: &Arc<Self>,
        guard: &NodeActiveGuard,
        f: impl FnOnce() -> R,
    ) -> R {
        self.rt_dispatch_with(true, guard, f)
    }

    pub(super) fn rt_dispatch_with<R>(
        self: &Arc<Self>,
        create: bool,
        _guard: &NodeActiveGuard,
        f: impl FnOnce() -> R,
    ) -> R {
        let root = self.root();
        let handle = if create || root.exec.is_live() {
            root.exec.handle().ok()
        } else {
            None
        };
        let r = {
            let _depth = DepthGuard::enter();
            let _entered = handle.as_ref().map(|h| h.enter());

            self.driver_wakup_handles();
            f()
        };
        root.drain();
        r
    }

    /// Run this node's ready tasks to quiescence (up to `DRAIN_ROUNDS` steps for tasks that
    /// yield). Called inside a `dispatch` or a task it only records the request; the outermost
    /// dispatch or drain performs it.
    pub fn drain(self: &Arc<Self>) {
        let root = self.root();
        if !root.exec.is_live() {
            return;
        }
        let defer = CTX.with(|c| c.depth.get() > 0 || c.in_drain.get());
        if defer {
            CTX.with(|c| {
                let mut d = c.deferred.borrow_mut();
                if !d.iter().any(|n| Arc::ptr_eq(n, &root)) {
                    d.push(root);
                }
            });
            return;
        }
        let _in = DrainGuard::enter();
        let mut work: VecDeque<_> = VecDeque::from([root]);
        while let Some(n) = work.pop_front() {
            n.exec.drain_once();
            for d in CTX.with(|c| c.deferred.take()) {
                if !work.iter().any(|w| Arc::ptr_eq(w, &d)) {
                    work.push_back(d);
                }
            }
        }
    }
}

impl<T> Me<T> {
    /// Spawn on the object's node.
    ///
    /// # Errors
    ///
    /// Fails while the object is uninitialized or after `sim_end`.
    #[track_caller]
    pub fn spawn<F>(&self, fut: F) -> Result<JoinHandle<F::Output>, SpawnError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        Ok(self.node().spawn(fut)?)
    }
}

impl<T: Send + Sync + 'static> Me<T> {
    /// Spawn a future built from a pointer to this very object. The task owns the `Ptr`,
    /// which keeps the node alive until the task ends or `sim_end` drops it; hold a
    /// `WeakPtr` inside long-lived loops to avoid that.
    ///
    /// # Errors
    ///
    /// This function panic if the `Me` is uninitialized or
    /// the node-local tokio runtime refuses the operation.
    pub fn spawn_with<F, Fut>(&self, f: F) -> Result<JoinHandle<Fut::Output>, SpawnError>
    where
        F: FnOnce(Ptr<T>) -> Fut,
        Fut: Future + Send + 'static,
        Fut::Output: Send + 'static,
    {
        let this = self.this();
        Ok(this.node().spawn(f(this))?)
    }
}

static ACTIVE_NODE: SwapLock<Option<Arc<Node>>> = SwapLock::new(None);

#[must_use]
pub(super) struct NodeActiveGuard;

impl NodeActiveGuard {
    pub(super) fn activate(node: &Arc<Node>, initator: Initiator) -> Self {
        let world = node.world();
        assert!(
            world.is_public(),
            "Node that is about to do work is not connected to the defined world"
        );
        assert!(world.exec.is_empty());

        *node.exec.initiator.lock().unwrap() = Some(initator);
        ACTIVE_NODE.swap(&mut Some(node.clone()));
        NodeActiveGuard
    }
}

impl Drop for NodeActiveGuard {
    fn drop(&mut self) {
        ACTIVE_NODE.swap(&mut None);
    }
}

const PANIC_NO_CURRENT_NODE: &str =
    "cannot retrieve current node context, no node currently in scope";

impl Node {
    /// See [`current`](super::api::current).
    ///
    /// # Panics
    ///
    /// This function panics if there is no active node.
    #[track_caller]
    pub fn current() -> Arc<Node> {
        ACTIVE_NODE.read().clone().expect(PANIC_NO_CURRENT_NODE)
    }

    /// See [`try_current`](super::api::try_current).
    #[track_caller]
    pub fn try_current() -> Option<Arc<Node>> {
        ACTIVE_NODE.read().clone()
    }
}

impl<T: ?Sized + Send + Sync + 'static> Ptr<T> {
    /// See [`Ptr::<T>::schedule_activation`].
    pub fn schedule_activation(&self, activation: impl FnOnce(Ptr<T>) + Send + 'static) {
        self.schedule_activation_at(activation, SimTime::now());
    }

    /// Schedules an activation of this handler, with the provided closure
    /// being executed in an event enviroment.
    pub fn schedule_activation_at(
        &self,
        activation: impl FnOnce(Ptr<T>) + Send + 'static,
        time: SimTime,
    ) {
        self.node()
            .world()
            .schedule_activation(self.clone(), time, activation);
    }

    /// Direct call to the resposible handler
    pub fn execute<R>(&self, activation: impl FnOnce(Ptr<T>) -> R + Send + 'static) -> R {
        assert!(Node::current().same(&self.node()));

        let ptr = self.clone();
        self.agg
            .handle_direct_activation(self.owner, move || activation(ptr))
    }
}

// # Main API

impl Node {
    pub(crate) fn handle_activation(
        self: &Arc<Self>,
        owner: WeakPtr<dyn Object>,
        f: impl FnOnce(),
    ) {
        println!("######");

        let guard = NodeActiveGuard::activate(self, Initiator::Object(owner));

        self.rt_dispatch(&guard, || {
            Harness::new(self).exec(f).catch();
        });

        self.finish(guard);
    }

    fn handle_direct_activation<R>(
        &self,
        _owner: ObjUID,
        f: impl FnOnce() -> R + Send + 'static,
    ) -> R {
        f() // TODO: discuss whether this API is needed anymore
    }
}

// # Helpers

impl Node {
    pub(super) fn finish(self: &Arc<Self>, guard: NodeActiveGuard) {
        self.driver_schedule_wakeups();
        drop(guard);
    }

    fn driver_wakup_handles(&self) {
        let driver = self.exec.driver.lock().unwrap().take();
        if let Some(mut driver) = driver {
            let bumpable = driver.bump();
            if driver.next_wakeup <= SimTime::now() {
                driver.next_wakeup = SimTime::MAX;
            }
            bumpable.into_iter().for_each(TimerSlot::wake_all);
            driver.set();
        } else {
            eprintln!("no timer driver @ driver wakeup handles");
        }
    }

    fn driver_schedule_wakeups(self: &Arc<Self>) {
        let Some(mut driver) = Driver::unset() else {
            // Somebody stole our driver
            #[cfg(feature = "log-internal")]
            tracing::error!("IO time driver missing after event execution");

            *self.exec.driver.lock().unwrap() = Some(Driver::new());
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

            self.world().schedule_event(
                NetEvents::NodeEvent(NodeEvent {
                    node: self.clone(),
                    kind: NodeEventKind::Wakeup,
                }),
                next_wakeup,
            );
        }

        *self.exec.driver.lock().unwrap() = Some(driver);
    }
}

#[must_use]
pub(super) struct Harness<'a> {
    #[allow(unused)]
    ctx: &'a Node,
    unwind: Option<Box<dyn Any + Send + 'static>>,
}

impl<'a> Harness<'a> {
    pub(super) fn new(ctx: &'a Node) -> Self {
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
            // let behaviour = self.ctx.unwind_behaviour;
            // self.ctx.state.set(State::Shutdown);
            // emit(SIGNAL_MODULE_PANICED, Body::empty());

            // if behaviour.on_panic_recover {
            //     //
            // }
        }
    }
}
