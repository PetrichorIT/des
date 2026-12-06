use std::{
    error::Error as StdError,
    sync::{Arc, LazyLock},
};

use tokio::task::JoinHandle;

use crate::{
    Error, ObjectPath,
    module::{Prop, PropType, Props, RawProp, UnwindBehaviour},
    node::{Node, Object, Ptr},
    runtime::{EventExecutionContext, Globals, HandlerActivationEvent, NetEvents},
    time::SimTime,
};

pub(crate) static EXEC_CTX: LazyLock<EventExecutionContext> =
    LazyLock::new(EventExecutionContext::default);

pub(crate) fn activate() {
    EXEC_CTX.ensure_empty();
}

pub(crate) fn deactivate() -> EventExecutionContext {
    assert!(Node::try_current().is_none());
    EXEC_CTX.clone()
}

pub(crate) fn exec() -> EventExecutionContext {
    EXEC_CTX.clone()
}

/// Retuns a handle to the context of the current node. This
/// handle can be used on inspect and change the node simulation
/// properties.
///
/// > *This function requires a node-context within the simulation*
///
/// # Example
///
/// ```
/// # use des::prelude::*;
///
/// struct MyModule;
/// impl Module for MyModule {
///     fn handle_message(&mut self, msg: Message) {
///         todo!();
///     }
/// }
/// ```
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

/// Schedules a event level handler activation using a specific closure
///
/// # Panics
///
/// This function panics if the provided handler is not of type `T`.
pub fn schedule_activation<T: ?Sized + Send + Sync + 'static>(
    handler: Ptr<T>,
    time: SimTime,
    act: impl FnOnce(Ptr<T>) + Send + 'static,
) {
    EXEC_CTX.schedule_event(
        NetEvents::HandlerActivationEvent(HandlerActivationEvent {
            handler: handler.owner,
            node: handler.node(),
            activation_fn: Box::new(move || act(handler)),
        }),
        time,
    );
}

/// Low-level event scheduling
#[track_caller]
pub fn schedule_event(events: NetEvents, time: SimTime) {
    EXEC_CTX.schedule_event(events, time);
}

/// Returns the globals of the runtime.
///
/// > *This function should only be called within the simulation*
///
/// # Panics
///
/// This function panics if the no runtime is currently active.
/// Note that a runtime is active if a instance of [`Sim`](super::Sim) exists.
#[must_use]
#[track_caller]
pub fn globals() -> Arc<Globals> {
    current().globals()
}

/// Reports an error that will fail the current simulation. This will
/// NOT terminate the simulation, but rather report the error at the end
/// of the simulation.
///
/// > *This function should only be called within the simulation*
///
/// # Panics
///
/// This function panics if the no runtime is currently active.
/// Note that a runtime is active if a instance of [`Sim`](super::Sim) exists.
#[track_caller]
pub fn report<E: Into<Box<dyn StdError + Send + Sync>>>(e: E) {
    EXEC_CTX.report_error(Error::other(e));
}

/// Fail the current simulation with the given error. This will terminate
/// the simulation after the current event has finished executing.
///
/// > *This function should only be called within the simulation*
///
/// # Panics
///
/// This function panics if the no runtime is currently active.
/// Note that a runtime is active if a instance of [`Sim`](super::Sim) exists.
#[track_caller]
pub fn fail<E: Into<Box<dyn StdError + Send + Sync>>>(e: E) {
    EXEC_CTX.report_failure(Error::other(e));
}

const PANIC_GLOBALS_DROPPED: &str = "could not retrieve globals, simulation shutting down";

impl Node {
    /// Returns the object path of the node.
    #[inline]
    pub fn path(&self) -> ObjectPath {
        self.table.read().path.clone()
    }

    #[inline]
    pub(crate) fn set_path(&self, path: ObjectPath) {
        self.table.write().path = path;
    }

    /// Returns a handle to the globals shared between nodes in the simulation.
    ///
    /// # Panics
    ///
    /// This function panics if the globals are dropped. This only happens in `Drop`
    /// implementations
    #[inline]
    pub fn globals(&self) -> Arc<Globals> {
        self.table
            .read()
            .globals
            .upgrade()
            .expect(PANIC_GLOBALS_DROPPED)
    }

    #[inline]
    pub(crate) fn set_globals(&self, globals: &Arc<Globals>) {
        self.table.write().globals = Arc::downgrade(globals);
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

    /// Returns a handle to a typed property on this module.
    ///
    /// See [`Prop`] for more information.
    ///
    /// # Examples
    ///
    /// ```
    /// use des::prelude::*;
    ///
    /// # let node = NodePtr::create();
    /// let sid = node.prop::<u32>("sid").unwrap();
    /// ```
    ///
    /// # Errors
    ///
    /// This function is a shorthand for `prop_raw(key).typed::<T>()`.
    /// See [`RawProp::typed`] for information on errors.
    #[inline]
    pub fn prop<T: PropType>(&self, key: &str) -> Result<Prop<T>, Error> {
        self.table.write().props.get(key)
    }

    /// Returns a untyped property handle for the property under the given key.
    ///
    /// See [`RawProp`] for more information.
    ///
    /// # Examples
    ///
    /// ```
    /// use des::prelude::*;
    ///
    /// # let node = NodePtr::create();
    /// let sid = node.prop_raw("sid").as_value();
    /// ```
    #[inline]
    pub fn prop_raw(&self, key: &str) -> RawProp {
        self.table.write().props.get_raw(key)
    }

    /// Returns the keys to all available props.
    ///
    /// See [`Prop`] for more information.
    #[inline]
    pub fn prop_keys(&self) -> Vec<String> {
        self.table.read().props.keys()
    }

    #[inline]
    pub(crate) fn set_props(&self, props: Props) {
        self.table.write().props = props;
    }

    /// Assigns a tokio handle to be joined by the end of the simulation.
    pub fn join(&mut self, handle: JoinHandle<()>) {
        // assert(self is active)
        self.table.write().proc.joining.push(handle);
    }
}
