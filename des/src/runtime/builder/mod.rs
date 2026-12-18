//! # Defining aggregated objects
//!
//! | What | Implement on | Required? |
//! |---|---|---|
//! | [`Object`] | `T` | Yes |
//! | `Send + Sync + 'static` | `T` | Yes |
//! | Your interface trait | [`Obj<T>`] | Once per interface and type |
//! | [`Query`] | `dyn Interface` | Once per interface, with `View = Self` |
//! | [`Query`] | `T` or [`Obj<T>`] | Never by hand: every `T: Object` has it |
//! | Helpers without aggregate access | `T` (inherent `impl`) | Optional |
//! | Helpers needing `this()` | Extension trait on [`Obj<T>`] | Optional |
//!
//! # Rules
//!
//! 1. Register every interface in [`Object::interfaces`]. Implementing it is not enough.
//! 2. Do not register the concrete type. The framework does that.
//! 3. Query by the user type: `get_all::<Ethernet>()`, not `Obj<Ethernet>`.
//! 4. Do not store a `Ptr` or `Arc<Aggregate>` to your own aggregate: it leaks.
//! 5. Use interior mutability (atomics, `Mutex`) for mutable state.
//!

#[cfg(feature = "cqueue")]
use std::time::Duration;
use std::{fmt, fs, io, ops::Deref, path::Path, sync::Arc};

use rand::{RngCore, SeedableRng, rngs::StdRng};
use serde_norway::{Value, from_str};

use crate::{
    ObjectPath, Sim,
    gate::{GateClusterRef, GateRef},
    module::{Cfg, ModuleRef, Props, UnwindBehaviour},
    node::{Node, NodePtr, Obj, Object, Ptr, PtrObj},
    p2p::PointToPointDevice,
    processing::ProcessingStack,
    runtime::{
        IntoModuleTree, RunParameters, State, bench::Profiler, event::FutureEventSet,
        limit::RuntimeLimit, set_rng,
    },
    time::SimTime,
};

mod cfg;
mod globals;
mod guard;
mod spawner;

pub(crate) use self::cfg::SimConfiguration;
pub(crate) use self::globals::ModuleRoots;
pub(crate) use self::guard::SimGuard;

pub use self::globals::Globals;
pub use self::spawner::{Spawner, SpawnerKind};

/// A builder wrapping a `Sim` object.
///
/// This builder essential implements a construction function as follows:
/// ```ignore
/// fn build_node(ctx: ModuleContext, module_impl: impl Module) -> ModuleRef;
/// ```
#[must_use]
pub struct SimBuilder<A> {
    quiet: bool,
    rng: Box<dyn RngCore>,
    limit: RuntimeLimit,
    start_time: SimTime,

    #[cfg(feature = "cqueue")]
    pub(super) cqueue_num_buckets: usize,
    #[cfg(feature = "cqueue")]
    pub(super) cqueue_bucket_timespan: Duration,

    app: A,
    cfg: SimConfiguration,
    globals: Arc<Globals>,
}

impl<A> SimBuilder<A> {
    /// Creates a new simulation builder with the given application.
    pub fn new(app: A) -> Self {
        SimBuilder {
            quiet: false,
            rng: Box::new(rand::rngs::StdRng::from_rng(
                &mut rand::rngs::ThreadRng::default(),
            )),
            limit: RuntimeLimit::None,
            start_time: SimTime::ZERO,

            #[cfg(feature = "cqueue")]
            cqueue_num_buckets: 1028,
            #[cfg(feature = "cqueue")]
            cqueue_bucket_timespan: Duration::from_secs_f64(0.0025),

            app,
            cfg: SimConfiguration {
                stack: Arc::new(ProcessingStack::default),
                default_unwind_behavior: UnwindBehaviour::default(),
            },

            globals: Arc::default(),
        }
    }

    /// Sets the seed for the random number generator.
    pub fn seeded(mut self, seed: u64) -> Self {
        self.rng = Box::new(rand::rngs::StdRng::seed_from_u64(seed));
        self
    }

    /// Sets the cqueue options if this runtime uses a cqueue.
    /// NOP otherwise.
    #[cfg(feature = "cqueue")]
    pub fn cqueue_options(mut self, n: usize, t: Duration) -> Self {
        self.cqueue_num_buckets = n;
        self.cqueue_bucket_timespan = t;

        self
    }

    /// Suppressed runtime messages from the simulation framework.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Changes the maximum iteration number of a runtime.
    pub fn start_time(mut self, time: SimTime) -> Self {
        self.start_time = time;
        self
    }

    /// Changes the maximum iteration number of a runtime.
    pub fn max_itr(mut self, max_itr: usize) -> Self {
        self.limit.add(RuntimeLimit::EventCount(max_itr));
        self
    }

    /// Changes the maximum time of the runtime (default: inf).
    pub fn max_time(mut self, max_time: SimTime) -> Self {
        self.limit.add(RuntimeLimit::SimTime(max_time));
        self
    }

    /// Sets a custom limit to the end of the runtime, overwriting
    /// all `max_itr` and `max_time` options.
    pub fn limit(mut self, limit: RuntimeLimit) -> Self {
        self.limit.add(limit);
        self
    }

    /// Activates a pre-simulation RNG
    pub fn activate_rng(mut self) -> Self {
        set_rng(Box::new(StdRng::seed_from_u64(self.rng.next_u64())));
        self
    }

    /// Builds the simulation with the given application.
    pub fn build(self) -> Sim<A> {
        let guard = SimGuard::new();
        let future_event_set = FutureEventSet::new_with(&self);

        SimTime::set_now(self.start_time);
        set_rng(self.rng);

        Sim {
            error: Vec::new(),
            globals: self.globals,
            inner: self.app,
            param: RunParameters {
                state: State::Ready,
                limit: self.limit,
                event_id: 0,
                itr: 0,
                quiet: self.quiet,
                _guard: guard,
            },
            profiler: Profiler::default(),
            future_event_set,
        }
    }
}

impl<A> SimBuilder<A> {
    /// Retrieves the globals for the simulation.
    pub fn globals(&self) -> Arc<Globals> {
        self.globals.clone()
    }

    /// Retrieves a node.
    pub fn get(&self, path: impl AsRef<str>) -> Option<ModuleRef> {
        self.globals.get(path)
    }

    /// Retrieves a node.
    pub fn xget(&self, path: impl AsRef<str>) -> Option<NodePtr> {
        self.globals.xget(path)
    }

    /// Sets the default processing stack for the simulation.
    ///
    /// Note that this will only affect calls of `node` after
    /// this function was called.
    pub fn set_stack<T: Into<ProcessingStack>>(&mut self, stack: impl Fn() -> T + 'static) {
        let boxed: Arc<dyn Fn() -> ProcessingStack + 'static> = Arc::new(move || stack().into());
        self.cfg.stack = boxed;
    }

    /// Sets the default processing stack for the simulation.
    ///
    /// Note that this will only affect calls of `node` after
    /// this function was called.
    pub fn with_stack<T: Into<ProcessingStack>>(mut self, stack: impl Fn() -> T + 'static) -> Self {
        self.set_stack(stack);
        self
    }

    /// Sets the default unwind behavior for the simulation.
    ///
    /// Note that this will only affect calls of `node` after
    /// this function was called.
    pub fn with_default_unwind_behavior(mut self, behavior: UnwindBehaviour) -> Self {
        self.set_default_unwind_behavior(behavior);
        self
    }

    /// Sets the default processing stack for the simulation.
    ///
    /// Note that this will only affect calls of `node` after
    /// this function was called.
    pub fn set_default_unwind_behavior(&mut self, behavior: UnwindBehaviour) {
        self.cfg.default_unwind_behavior = behavior;
    }

    /// Includes raw parameter defintions in the simulation.
    ///
    /// If a parsing error is encountered, it will be silently
    /// ignored. Only successful parses will be applied to the
    /// module parameters.
    ///
    /// # Examples
    ///
    /// ```
    /// # use des::prelude::*;
    /// # use des::runtime::handlers::ModuleFn;
    /// use std::net::IpAddr;
    ///
    /// let mut sim = Sim::new(());
    /// sim.include_cfg("alice.addr: 198.2.1.45\nalice.role: host");
    /// sim.node("alice", ModuleFn::new(
    ///     || {
    ///         let addr = current().prop::<Option<Ipv4Addr>>("addr").unwrap().get().unwrap();
    ///         let role = current().prop::<String>("role").unwrap().get();
    ///     },
    ///     |_, _| {}
    /// ));
    /// /*
    ///     Note that the order of the previous operations does not matter,
    ///     since the setup code will only be executed when the simulation
    ///     is startin, so on `Runtime::run`.
    /// */
    ///
    /// let _ = sim.build().run();
    /// ```
    pub fn include_cfg(&mut self, raw: &str) {
        if let Ok(value) = from_str::<Value>(raw) {
            let cfg = Cfg::new(value);

            // update config of already existing modules
            self.globals.with(|mods| {
                for module in mods.nodes() {
                    cfg.capture_for(
                        &module.path.as_str().split('.').collect::<Vec<_>>(),
                        &mut module.props.write(),
                    );
                }
            });

            self.globals.add_cfg(cfg);
        }
    }

    /// See [`SimBuilder::include_cfg`]
    pub fn with_cfg(mut self, raw: &str) -> Self {
        self.include_cfg(raw);
        self
    }

    /// Tries to read and include parameters from a file into the simulation.
    ///
    /// See [`SimBuilder::include_cfg`] for more infomation.
    ///
    /// # Errors
    ///
    /// This function may fail if the reading from a file fails.
    pub fn include_cfg_file(&mut self, path: impl AsRef<Path>) -> io::Result<()> {
        self.include_cfg(&fs::read_to_string(path)?);
        Ok(())
    }

    /// Creates a gate on a already created module.
    ///
    /// The module will be defined `path` and the gate will be named `gate`.
    /// Should such a gate allready exist, the allready existing gate will be
    /// returned.
    ///
    /// # Examples
    ///
    /// ```
    /// # use des::prelude::*;
    /// # struct SomeModule;
    /// # impl Module for SomeModule {}
    /// let mut sim = Sim::new(());
    /// sim.node("alice", SomeModule);
    /// sim.node("bob", SomeModule);
    ///
    /// let a = sim.gate("alice", "in");
    /// let b = sim.gate("bob", "out");
    ///
    /// b.connect(a);
    ///
    /// let _ = sim.build().run();
    /// ```
    ///
    /// # Panics
    ///
    /// This function panic if no module exists at `path`.
    #[track_caller]
    pub fn gate(&mut self, path: impl Into<ObjectPath>, gate: &str) -> GateRef {
        Spawner::new_at_buildtime(path.into(), self).gate("", gate)
    }

    /// Creates a P2P gate on a already created module. Should such a gate already exist,
    /// the already existing gate will be returned.
    ///
    /// # Examples
    ///
    /// ```
    /// # use des::prelude::*;
    /// # struct SomeModule;
    /// # impl Object for SomeModule {}
    /// let mut sim = Sim::new(());
    /// sim.xnode_simple("alice", SomeModule);
    /// sim.xnode_simple("bob", SomeModule);
    ///
    /// let a = sim.xgate("alice", "in");
    /// let b = sim.xgate("bob", "out");
    ///
    /// b.connect(&a);
    ///
    /// let _ = sim.build().run();
    /// ```
    ///
    /// # Panics
    ///
    /// This function panic if no node exists at `path`.
    pub fn xgate(&mut self, path: impl Into<ObjectPath>, gate: &str) -> PtrObj<PointToPointDevice> {
        let path = path.into();
        let Some(node) = self.xget(&path) else {
            panic!("cannot create gate '{path}.{gate}', because node '{path}' does not exist")
        };

        node.gate(gate).unwrap_or_else(|| node.create_gate(gate))
    }

    /// Creates an abstrract gate on a already created module.
    ///
    /// The module will be defined `path` and the abstract gate will be in the namespace `gate`.
    /// Should the namespace already exist (defined as abstract), a reference to the
    /// existing abstract gate will be returned.
    ///
    /// # Examples
    ///
    /// ```
    /// # use des::prelude::*;
    /// # struct SomeModule;
    /// # impl Module for SomeModule {}
    /// let mut sim = Sim::new(());
    /// sim.node("alice", SomeModule);
    /// sim.node("bob", SomeModule);
    ///
    /// let a = sim.gate_cluster("alice", "in");
    /// let b = sim.gate_cluster("bob", "out");
    ///
    /// b.connect(a);
    ///
    /// let _ = sim.build().run();
    /// ```
    ///
    /// # Panics
    ///
    /// This function panic if node modules exists at `path`.
    #[track_caller]
    pub fn gate_cluster(&mut self, path: impl Into<ObjectPath>, name: &str) -> GateClusterRef {
        Spawner::new_at_buildtime(path.into(), self).gate_cluster("", name)
    }

    /// Creates a clust of gate gate on a allready created module.
    ///
    /// The module will be defined `path` and the gate cluster will be named `gate`.
    /// Should such a gate cluster allready exist, the allready existing gate will be
    /// returned.
    ///
    /// # Panics
    ///
    /// This function panics if either, not module exists at `path`, or
    /// some parts of the gate cluster allready exist, but others do not.
    #[track_caller]
    pub fn gates(&mut self, path: impl Into<ObjectPath>, gate: &str, size: usize) -> Vec<GateRef> {
        Spawner::new_at_buildtime(path.into(), self).gates("", gate, size)
    }

    /// Creates a new module block within the simulation.
    ///
    /// A "node" is a block of modules at a given `path`. This may include:
    /// - no modules at all
    /// - just one module exactly at the given `path`
    /// - multiple modules, one at `path`, the others as direct or indirect children of this root module.
    ///
    /// The provided parameter `module_block` must be some type that implements the trait `ModuleBlock`.
    /// This trait can be used to create all components of the required block, within the local scope
    /// defined by `path`. Modules themself also implement `ModuleBlock` so modules themselfs can be
    /// build into a block of size 1.
    ///
    /// Custom implementations of `ModuleBlock` can not only create modules based
    /// on config data, but also gates and connections between these modules. Note
    /// that `ModuleBlock::build` is confined to the scope defined by `path`, since
    /// it uses a [`Spawner`] builder.
    ///
    /// See [`Spawner`] for more information.
    ///
    /// # Examples
    ///
    /// ```
    /// # use des::prelude::*;
    /// struct MyModule {
    ///     state: i32,
    /// }
    /// impl Module for MyModule {
    ///     fn handle_message(&mut self, msg: Message) {
    ///         /* Do something */
    ///     }
    /// }
    ///
    /// let mut sim = Sim::new(());
    /// sim.node("alice", MyModule { state: 42 });
    ///
    /// let _ = sim.build().run();
    /// ```
    pub fn node<M: IntoModuleTree>(
        &mut self,
        path: impl Into<ObjectPath>,
        module_block: M,
    ) -> M::Ret {
        let scoped = Spawner::new_at_buildtime(path.into(), self);
        module_block.build(scoped)
    }

    /// XNODE
    #[track_caller]
    pub fn xnode(&mut self, path: impl Into<ObjectPath>) -> NodeBuilder {
        NodeBuilder::new(path.into(), self)
    }

    /// XNODE
    #[allow(clippy::missing_panics_doc)]
    #[track_caller]
    pub fn xnode_simple<U: Object>(
        &mut self,
        path: impl Into<ObjectPath>,
        handler: U,
    ) -> Ptr<Obj<U>> {
        NodeBuilder::new(path.into(), self)
            .attach(handler)
            .finish()
            .get_unique::<U>()
            .unwrap()
    }

    /// Returns the contained `Sim`, ending the building phase.
    pub fn freeze(self) -> Sim<A> {
        self.build()
    }
}

impl<A> Deref for SimBuilder<A> {
    type Target = Globals;

    fn deref(&self) -> &Self::Target {
        &self.globals
    }
}

impl<A> fmt::Debug for SimBuilder<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimBuilder").finish()
    }
}

/// A builder for nodes.
#[derive(Debug)]
pub struct NodeBuilder {
    node: NodePtr,
}

impl NodeBuilder {
    #[track_caller]
    pub(crate) fn new<A>(path: ObjectPath, builder: &SimBuilder<A>) -> Self {
        assert!(
            builder.xget(path.as_ref()).is_none(),
            "cannot create node '{path}', node already exists"
        );

        let node = Node::create();
        if let Some(parent) = path.nonzero_parent() {
            assert!(
                builder.xget(parent.as_ref()).is_some(),
                "cannot create node '{path}', since parent node '{parent}' is required, but does not exist"
            );
        }

        let mut props = Props::default();
        let path_parts = path.as_str().split('.').collect::<Vec<_>>();
        builder.globals.capture_for(&path_parts, &mut props);

        node.set_path(path);
        node.set_globals(&builder.globals);
        node.set_props(props);
        node.set_unwind_behaviour(builder.cfg.default_unwind_behavior);

        builder.globals.add_xnode(node.clone());
        NodeBuilder { node }
    }

    /// Attaches a handler
    pub fn attach<U: Object>(self, object: U) -> Self {
        self.node.add(object);
        // ptr.register_as_handler(id.into());
        self
    }

    /// Attaches a handler
    #[allow(clippy::needless_pass_by_value, clippy::return_self_not_must_use)]
    pub fn attach_ptr<U>(self, object: &Ptr<U>) -> Self {
        self.node.merge(&object.node());
        // ptr.register_as_handler(id.into());
        self
    }

    /// Attaches a non-handler
    pub fn provide<U: Object>(self, object: U) {
        self.node.add(object);
    }

    /// TODO: Doc
    #[must_use]
    pub fn finish(self) -> NodePtr {
        self.node
    }
}

impl Deref for NodeBuilder {
    type Target = Arc<Node>;
    fn deref(&self) -> &Self::Target {
        &self.node
    }
}
