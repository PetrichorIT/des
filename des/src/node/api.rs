use std::sync::{Arc, PoisonError};

use tokio::task::JoinHandle;

use crate::{
    ObjectPath,
    node::{Node, Ptr, UnwindBehaviour},
    time::SimTime,
};

/// Retuns a handle to the context of the current node. This
/// handle can be used on inspect and change the node simulation
/// properties.
///
/// > *This function requires a node-context within the simulation*
///
/// # Example
///
/// TODO
///
/// # Panics
///
/// This function will panic if not called within a modules context.
#[must_use]
#[track_caller]
pub fn current() -> Arc<Node> {
    Node::current()
}

/// Retuns a handle to the context of the current node if some exists.
/// Returns `None` if not.
///
/// See [`current`].
#[must_use]
#[track_caller]
pub fn try_current() -> Option<Arc<Node>> {
    Node::try_current()
}

impl Node {
    /// Returns the object path of the node.
    #[inline]
    pub fn path(&self) -> ObjectPath {
        self.table.read().path.clone()
    }

    /// The current unwind behaviour of this node.
    #[inline]
    pub fn unwind_behaviour(&self) -> UnwindBehaviour {
        self.table.read().unwind_behaviour
    }

    /// Sets the unwind behaviour for the node from this point forward.
    #[inline]
    pub fn set_unwind_behaviour(&self, unwind_behaviour: UnwindBehaviour) {
        self.table.write().unwind_behaviour = unwind_behaviour;
    }

    /// Assigns a tokio handle to be joined by the end of the simulation.
    pub fn join(&self, handle: JoinHandle<()>) {
        self.exec
            .joining
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(handle);
    }

    /// Schedules an activation of this handler, with the provided closure
    /// being executed in an event enviroment.
    pub fn dispatch<T: ?Sized + Send + Sync + 'static>(
        self: Arc<Self>,
        act: impl FnOnce(Ptr<T>) + Send + 'static,
    ) {
        self.dispatch_at::<T>(act, SimTime::now());
    }

    /// Schedules an activation of this handler, with the provided closure
    /// being executed in an event enviroment at the specified time.
    ///
    /// # Panics
    ///
    /// This function panics if ther is not object `T`.
    pub fn dispatch_at<T: ?Sized + Send + Sync + 'static>(
        self: Arc<Self>,
        act: impl FnOnce(Ptr<T>) + Send + 'static,
        time: SimTime,
    ) {
        self.get_unique::<T>()
            .expect(PANIC_NO_SUCH_OBJECT)
            .dispatch_at(act, time);
    }
}

const PANIC_NO_SUCH_OBJECT: &str = "no such unique object";

impl<T: ?Sized + Send + Sync + 'static> Ptr<T> {
    /// Schedules an activation of this handler, with the provided closure
    /// being executed in an event enviroment.
    pub fn dispatch(&self, act: impl FnOnce(Ptr<T>) + Send + 'static) {
        self.node()
            .world()
            .schedule_activation(self.clone(), SimTime::now(), act);
    }

    /// Schedules an activation of this handler, with the provided closure
    /// being executed in an event enviroment at the specified time.
    pub fn dispatch_at(&self, act: impl FnOnce(Ptr<T>) + Send + 'static, time: SimTime) {
        self.node()
            .world()
            .schedule_activation(self.clone(), time, act);
    }

    // pub fn execute(&self, act: impl FnOnce(Ptr<T>) + Send + 'static) {}
}
