//! World

use std::{
    cell::OnceCell,
    fmt,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
};

use rand::{
    Rng, RngCore, SeedableRng,
    distr::{Distribution, StandardUniform},
    rngs::StdRng,
};

use crate::{
    node::{NodePtr, UnwindBehaviour},
    runtime::EventExecutionContext,
};

pub mod config;

mod exec;

pub use self::exec::{fail, report};

/// The shared global state of the world
#[derive(Debug, Default)]
pub struct World {
    nodes: Mutex<Vec<NodePtr>>,
    node_id: AtomicU32,

    dir: Mutex<Option<PathBuf>>,
    default_unwind_behaviour: Mutex<UnwindBehaviour>,

    pub(crate) rng: RngBox,
    pub(crate) exec: EventExecutionContext,
}

pub(crate) struct RngBox(Mutex<Box<dyn RngCore + Send>>);

impl Default for RngBox {
    fn default() -> Self {
        Self(Mutex::new(Box::new(StdRng::seed_from_u64(rand::random()))))
    }
}

impl fmt::Debug for RngBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RngBox").finish()
    }
}

thread_local! {
    static CURRENT: OnceCell<Arc<World>> = const { OnceCell::new() }
}

impl World {
    /// Retrieves the world instance.
    #[must_use]
    pub fn current() -> Arc<World> {
        CURRENT.with(|c| c.get_or_init(Arc::default).clone())
    }

    pub(crate) fn next_node_id(&self) -> u32 {
        self.node_id.fetch_add(1, Ordering::SeqCst)
    }

    pub(crate) fn set_output_dir(&self, dir: PathBuf) {
        *self.dir.lock().unwrap_or_else(PoisonError::into_inner) = Some(dir);
    }

    pub(crate) fn default_unwind_behavior(&self) -> UnwindBehaviour {
        *self.default_unwind_behaviour.lock().unwrap()
    }

    pub(crate) fn set_default_unwind_behavior(&self, bh: UnwindBehaviour) {
        *self
            .default_unwind_behaviour
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = bh;
    }

    /// Indicates whether this world is the process wide world.
    ///
    /// Usually true, but not in tests.
    pub fn is_public(self: &Arc<World>) -> bool {
        CURRENT.with(|g| g.get().is_some_and(|p| Arc::ptr_eq(self, p)))
    }

    /// Registers a new node with the global registry.
    ///
    /// # Panics
    ///
    /// This function panic if the node is already registered, unnamed
    /// or another node with the same name exist.
    #[track_caller]
    pub fn add(&self, node: NodePtr) {
        assert_ne!(
            node.path().as_str(),
            "",
            "unnamed nodes are not allowed in global scope"
        );
        assert!(
            self.get(node.path().as_str()).is_none(),
            "node under this name already exists"
        );

        self.nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(node);
    }

    /// Retrieve the node based on a selector.
    #[must_use]
    pub fn get(&self, node_name: &str) -> Option<NodePtr> {
        self.nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|n| n.path() == node_name)
            .cloned()
    }

    /// Retrieves nodes based on a selector statement
    pub fn select(&self, node_selector: &str) -> Vec<NodePtr> {
        self.nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|n| n.path() == node_selector) // TODO: allow for wildcards
            .cloned()
            .collect()
    }

    /// All nodes
    pub fn nodes(&self) -> Vec<NodePtr> {
        self.nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Clears the world state. Only use if multiple simulations should run in one process.
    pub fn clear(&self) {
        self.nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        *self.dir.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.node_id.store(0, Ordering::SeqCst);
    }
}

/// Generates a random instance of type T with a Standard distribution.
#[must_use]
#[track_caller]
pub fn random<T>() -> T
where
    StandardUniform: Distribution<T>,
{
    World::current().random::<T>()
}

impl World {
    pub(crate) fn set_rng(&self, rng: Box<dyn RngCore + Send>) {
        *self.rng.0.lock().unwrap_or_else(PoisonError::into_inner) = rng;
    }

    /// Returns a reference to a given rng.
    ///
    /// # Panics
    ///
    /// This function will panic if the RNG has not been initalized.
    /// This will be done once the `Runtime` was created.
    #[track_caller]
    pub fn rng(&self) -> MutexGuard<'_, Box<dyn RngCore + Send>> {
        self.rng.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Generates a random instance of type T with a Standard distribution.
    #[must_use]
    #[track_caller]
    pub fn random<T>(&self) -> T
    where
        StandardUniform: Distribution<T>,
    {
        self.rng().random::<T>()
    }

    /// Generates a random instance of type T with a distribution
    /// of type D.
    #[must_use]
    #[track_caller]
    pub fn sample<T, D>(&self, distr: D) -> T
    where
        D: Distribution<T>,
    {
        self.rng().sample::<T, D>(distr)
    }
}
