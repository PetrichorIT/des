//! World

use std::{
    cell::RefCell,
    fmt,
    hash::{Hash, Hasher},
    ops::Deref,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use rand::{
    Rng, RngCore, SeedableRng,
    distr::{Distribution, StandardUniform},
    rngs::StdRng,
};

use crate::{
    Error, Failure,
    node::{Node, NodePtr, UnwindBehaviour},
    runtime::{SigHasher, WorldOptions},
    time::SimTime,
};

pub mod config;

mod exec;
mod mpi;
mod scheduler;

pub use self::exec::{fail, report};
pub use self::scheduler::*;

/// The shared global state of the world
pub struct World {
    nodes: Mutex<Vec<NodePtr>>,
    node_id: AtomicU32,

    #[allow(unused)]
    wkdir: Option<PathBuf>,
    default_unwind_behaviour: UnwindBehaviour,

    pub(crate) errors: Mutex<Vec<Error>>,
    pub(crate) failure: Mutex<Option<Failure>>,

    pub(crate) t_now: AtomicU64,
    pub(crate) rng: RngBox,
    pub(crate) sched: Box<dyn Scheduler>,
    pub(crate) sig: AtomicU64,
}

impl World {
    pub(crate) fn new(opts: WorldOptions) -> Self {
        let sched = opts
            .scheduler
            .unwrap_or(Box::new(StandardScheduler::new(CQueue::new(
                1024,
                Duration::from_secs_f64(0.0025),
            ))));
        let rng = Box::new(StdRng::seed_from_u64(opts.seed));

        Self {
            nodes: Mutex::default(),
            node_id: AtomicU32::default(),

            wkdir: opts.wkdir,
            default_unwind_behaviour: opts.default_unwind_behaviour,

            errors: Mutex::default(),
            failure: Mutex::default(),

            t_now: AtomicU64::new(opts.start_time.0),
            rng: RngBox(Mutex::new(rng)),
            sched,
            sig: AtomicU64::new(0),
        }
    }
}

impl fmt::Debug for World {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("World")
            .field("nodes", &self.nodes)
            .finish_non_exhaustive()
    }
}

pub(crate) struct RngBox(pub Mutex<Box<dyn RngCore + Send>>);

impl fmt::Debug for RngBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RngBox").finish()
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<World>>> = const { RefCell::new(None) }
}

static ALL_WORLDS: RwLock<Vec<Entry>> = RwLock::new(Vec::new());

struct Entry {
    world: Weak<World>,
    scopes: usize,
}

pub(crate) struct WorldEnterGuard {
    world: Arc<World>,
    prev: Option<Arc<World>>,
}

impl WorldEnterGuard {
    fn enter(world: &Arc<World>) -> Self {
        world.register();
        let mut scope = WorldEnterGuard {
            world: world.clone(),
            prev: None,
        };
        scope.prev = CURRENT.with(|c| c.replace(Some(world.clone())));
        scope
    }
}

impl Deref for WorldEnterGuard {
    type Target = Arc<World>;
    fn deref(&self) -> &Self::Target {
        &self.world
    }
}

impl Drop for WorldEnterGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        // The key is gone during thread teardown; then there is nothing to restore.
        let _ = CURRENT.try_with(|c| *c.borrow_mut() = prev);
        self.world.unregister();
    }
}

const PANIC_NO_WORLD: &str = "no world active for this thread";

impl World {
    /// Enters the exclusive section of a world.
    pub fn enter<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        let _guard = self.enter_guard();
        f()
    }

    pub(crate) fn enter_guard(self: &Arc<World>) -> WorldEnterGuard {
        WorldEnterGuard::enter(self)
    }

    /// Retrieves the world instance.
    ///
    /// # Panics
    ///
    /// This function panics if there is no world active on this
    /// thread.
    #[must_use]
    #[track_caller]
    pub fn current() -> Arc<World> {
        Self::try_current().expect(PANIC_NO_WORLD)
    }

    /// Tries to retrieve the current world ctx.
    pub fn try_current() -> Option<Arc<World>> {
        Self::try_with_current(Arc::clone)
    }

    /// Access the world.
    ///
    /// # Panics
    ///
    /// This function panics if no world is currently active
    pub fn with_current<R>(f: impl FnOnce(&Arc<World>) -> R) -> R {
        Self::try_with_current(f).expect(PANIC_NO_WORLD)
    }

    /// Tries to access the world.
    pub fn try_with_current<R>(f: impl FnOnce(&Arc<World>) -> R) -> Option<R> {
        // `try_with` will return an error if the thread is currently shutting down.
        // This is OK since then we wont return a World either way, not even using fallback.
        CURRENT
            .try_with(|c| {
                let brw = c.borrow();
                if let Some(world) = brw.as_ref() {
                    Some(f(world))
                } else {
                    let active = ALL_WORLDS.read().unwrap_or_else(PoisonError::into_inner);
                    let mut live = active.iter().filter_map(|e| e.world.upgrade());
                    match (live.next(), live.next()) {
                        (Some(w), None) => Some(f(&w)),
                        _ => None,
                    }
                }
            })
            .ok()
            .flatten()
    }

    /// Without fallback.
    #[must_use]
    #[doc(hidden)]
    pub fn try_current_no_fallback() -> Option<Arc<World>> {
        CURRENT.try_with(|c| c.borrow().clone()).ok().flatten()
    }

    fn register(self: &Arc<World>) {
        let mut active = ALL_WORLDS.write().unwrap_or_else(PoisonError::into_inner);
        active.retain(|e| e.world.strong_count() > 0);
        match active
            .iter_mut()
            .find(|e| e.world.as_ptr() == Arc::as_ptr(self))
        {
            Some(e) => e.scopes += 1,
            None => active.push(Entry {
                world: Arc::downgrade(self),
                scopes: 1,
            }),
        }
    }

    fn unregister(self: &Arc<World>) {
        let mut active = ALL_WORLDS.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = active
            .iter()
            .position(|e| e.world.as_ptr() == Arc::as_ptr(self))
        {
            active[i].scopes -= 1;
            if active[i].scopes == 0 {
                active.swap_remove(i);
            }
        }
    }

    /// Returns a realtime event injector
    pub fn sched_injector(self: &Arc<World>) -> Option<RealtimeInjector> {
        self.sched.injector(self)
    }

    /// A headless world, that occupies the current world slote
    #[cfg(test)]
    pub(crate) fn headless() -> WorldEnterGuard {
        let world = Arc::new(World::new(WorldOptions {
            scheduler: Some(Box::new(NoSchedAllowScheduler)),
            ..Default::default()
        }));
        world.enter_guard()
    }

    pub(crate) fn now(&self) -> SimTime {
        SimTime(self.t_now.load(Ordering::Acquire))
    }

    pub(crate) fn advance_time(&self, next: SimTime) {
        assert!(next >= self.now(), "cannot time travel");
        self.t_now.store(next.0, Ordering::Release);
    }

    /// Adds a value to the event signature.
    pub fn add_to_sig(&self, h: &impl Hash) {
        let mut hasher = SigHasher::default();
        hasher.write_u64(self.sig.load(Ordering::Relaxed)); // chains onto earlier additions
        h.hash(&mut hasher);
        self.sig.store(hasher.finish(), Ordering::Relaxed);
    }

    /// Indicates whether this world is the process wide world.
    ///
    /// Usually true, but not in tests.
    pub fn is_public(self: &Arc<World>) -> bool {
        CURRENT.with(|g| g.borrow().as_ref().is_some_and(|p| Arc::ptr_eq(self, p)))
    }

    pub(crate) fn next_node_id(&self) -> u32 {
        self.node_id.fetch_add(1, Ordering::SeqCst)
    }

    pub(crate) fn default_unwind_behavior(&self) -> UnwindBehaviour {
        self.default_unwind_behaviour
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
        self.node_id.store(0, Ordering::SeqCst);
        // TODO: fix
    }
}

/// Generates a random instance of type T with a Standard distribution.
#[must_use]
#[track_caller]
pub fn random<T>() -> T
where
    StandardUniform: Distribution<T>,
{
    if let Some(node) = Node::try_current() {
        node.rng().random()
    } else {
        World::current().random::<T>()
    }
}

impl World {
    /// Returns a reference to a given rng.
    ///
    /// # Panics
    ///
    /// This function will panic if the RNG has not been initalized.
    /// This will be done once the `Runtime` was created.
    #[track_caller]
    pub fn world_rng(&self) -> MutexGuard<'_, Box<dyn RngCore + Send>> {
        self.rng.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Generates a random instance of type T with a Standard distribution.
    #[must_use]
    #[track_caller]
    pub fn random<T>(&self) -> T
    where
        StandardUniform: Distribution<T>,
    {
        self.world_rng().random::<T>()
    }

    /// Generates a random instance of type T with a distribution
    /// of type D.
    #[must_use]
    #[track_caller]
    pub fn sample<T, D>(&self, distr: D) -> T
    where
        D: Distribution<T>,
    {
        self.world_rng().sample::<T, D>(distr)
    }
}
