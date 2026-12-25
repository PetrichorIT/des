//! World

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};

use crate::node::NodePtr;

pub mod config;

/// The shared global state of the world
#[derive(Debug, Default)]
pub struct World {
    nodes: Mutex<Vec<NodePtr>>,
    dir: Mutex<Option<PathBuf>>,
}

static CURRENT: OnceLock<Arc<World>> = OnceLock::new();

const PANIC_FAILED_LOCK: &str = "failed to aquire lock";

impl World {
    /// Retrieves the world instance.
    pub fn get() -> Arc<World> {
        CURRENT.get_or_init(Arc::default).clone()
    }

    /// Indicates whether this world is the process wide world.
    ///
    /// Usually true, but not in tests.
    pub fn is_public(self: &Arc<World>) -> bool {
        CURRENT.get().is_some_and(|p| Arc::ptr_eq(self, p))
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
            self.node(node.path().as_str()).is_none(),
            "node under this name already exists"
        );

        self.nodes.lock().expect(PANIC_FAILED_LOCK).push(node);
    }

    /// Retrieve the node based on a selector.
    #[must_use]
    pub fn node(&self, node_name: &str) -> Option<NodePtr> {
        self.nodes
            .lock()
            .expect(PANIC_FAILED_LOCK)
            .iter()
            .find(|n| n.path() == node_name)
            .cloned()
    }

    /// Retrieves nodes based on a selector statement
    pub fn nodes(&self, node_selector: &str) -> Vec<NodePtr> {
        self.nodes
            .lock()
            .expect(PANIC_FAILED_LOCK)
            .iter()
            .filter(|n| n.path() == node_selector) // TODO: allow for wildcards
            .cloned()
            .collect()
    }

    /// Clears the world state. Only use if multiple simulations should run in one process.
    pub fn clear(&self) {
        self.nodes.lock().expect(PANIC_FAILED_LOCK).clear();
        *self.dir.lock().expect(PANIC_FAILED_LOCK) = None;
    }
}
