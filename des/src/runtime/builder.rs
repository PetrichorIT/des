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

use std::{fmt, ops::Deref, sync::Arc};

use crate::{
    ObjectPath, Sim,
    net::{Channel, medium::Medium},
    node::{Bundle, Node, NodePtr, Object, Ptr},
    runtime::{
        RunOptions, RunParameters, Signature, SignatureKind, SignatureRecorder, State,
        bench::Profiler, limit::RuntimeLimit, options::SimOptions,
    },
    time::SimTime,
    world::{World, WorldEnterGuard},
};

/// A builder wrapping a `Sim` object.
///
/// This builder essential implements a construction function as follows:
/// ```ignore
/// fn build_node(ctx: ModuleContext, module_impl: impl Module) -> ModuleRef;
/// ```
#[must_use]
pub struct SimBuilder {
    options: RunOptions,
    world: WorldEnterGuard,
}

impl Default for SimBuilder {
    fn default() -> Self {
        Self::new(SimOptions::default())
    }
}

impl SimBuilder {
    /// Creates a new simulation builder with the given application.
    pub fn new(options: SimOptions) -> Self {
        let world = Arc::new(World::new(options.wo)).enter_guard();

        SimBuilder {
            options: options.ro,
            world,
        }
    }

    /// Captures a signature of the following kind
    pub fn capture(mut self, sig: SignatureKind) -> Self {
        self.options.capture_sig = sig;
        self
    }

    /// Compares the run agains this existing signature.
    pub fn expect(mut self, sig: Signature) -> Self {
        self.options.expected_sig = Some(sig);
        self
    }

    /// Suppressed runtime messages from the simulation framework.
    pub fn quiet(mut self) -> Self {
        self.options.quiet = true;
        self
    }

    /// Changes the maximum iteration number of a runtime.
    pub fn max_itr(mut self, max_itr: usize) -> Self {
        self.options.limit.add(RuntimeLimit::EventCount(max_itr));
        self
    }

    /// Changes the maximum time of the runtime (default: inf).
    pub fn max_time(mut self, max_time: SimTime) -> Self {
        self.options.limit.add(RuntimeLimit::SimTime(max_time));
        self
    }

    /// Sets a custom limit to the end of the runtime, overwriting
    /// all `max_itr` and `max_time` options.
    pub fn limit(mut self, limit: RuntimeLimit) -> Self {
        self.options.limit.add(limit);
        self
    }

    /// Builds the simulation with the given application.
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn build(self) -> Sim {
        Sim {
            world: self.world,
            param: RunParameters {
                state: State::Ready,
                event_id: 0,
                itr: 0,
            },
            recorder: SignatureRecorder::new(
                self.options.capture_sig,
                self.options.expected_sig.clone(),
            ),
            options: self.options,
            profiler: Profiler::default(),
        }
    }

    /// Retrieves the globals for the simulation.
    #[must_use]
    pub fn world(&self) -> Arc<World> {
        self.world.clone()
    }

    /// Retrieves a node.
    pub fn get(&self, path: impl AsRef<str>) -> Option<NodePtr> {
        self.world.get(path.as_ref())
    }

    /// XNODE
    #[track_caller]
    pub fn node(&mut self, path: impl Into<ObjectPath>) -> NodeBuilder {
        NodeBuilder::new(path.into(), self)
    }

    /// XNODE
    #[allow(clippy::missing_panics_doc)]
    #[track_caller]
    pub fn simple_node<U: Object>(&mut self, path: impl Into<ObjectPath>, handler: U) -> Ptr<U> {
        NodeBuilder::new(path.into(), self)
            .attach(handler)
            .finish()
            .get_unique::<U>()
            .unwrap()
    }

    /// Creates a channel
    pub fn channel<M: Medium + Object>(
        &mut self,
        path: impl Into<ObjectPath>,
        medium: M,
    ) -> Channel<M> {
        Channel::named(path.into(), medium, &self.world)
    }

    /// Returns the contained `Sim`, ending the building phase.
    #[deprecated]
    #[must_use]
    pub fn freeze(self) -> Sim {
        self.build()
    }
}

impl Deref for SimBuilder {
    type Target = Arc<World>;
    fn deref(&self) -> &Self::Target {
        &self.world
    }
}

impl fmt::Debug for SimBuilder {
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
    #[allow(clippy::needless_pass_by_value)]
    pub(crate) fn new(path: ObjectPath, builder: &SimBuilder) -> Self {
        assert!(
            builder.get(path.as_ref()).is_none(),
            "cannot create node '{path}', node already exists"
        );

        if let Some(parent) = path.nonzero_parent() {
            assert!(
                builder.get(parent.as_ref()).is_some(),
                "cannot create node '{path}', since parent node '{parent}' is required, but does not exist"
            );
        }

        let node = Node::new_in(path.clone(), &builder.world);
        node.set_unwind_behaviour(builder.world.default_unwind_behavior());
        node.world().add(node.clone());

        NodeBuilder { node }
    }

    /// Attaches a handler
    #[allow(clippy::return_self_not_must_use)]
    pub fn attach<U: Object>(self, object: U) -> Self {
        self.node.add(object);
        self
    }

    /// Attaches all objects of a bundle to the node that is being built.
    pub fn attach_bundle(&mut self, bundle: Bundle) {
        self.node.attach_bundle(bundle);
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
