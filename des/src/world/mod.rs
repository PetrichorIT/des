//! World

use std::{
    cell::OnceCell,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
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

    pub(crate) exec: EventExecutionContext,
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
