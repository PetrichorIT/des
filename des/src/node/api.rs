use std::{
    error::Error as StdError,
    sync::{Arc, LazyLock},
    time::Duration,
};

use tokio::task::JoinHandle;

use crate::{
    Error, ObjectPath,
    message::Message,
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

/// Schedule a message arrival to be executed at the given time.
///
/// This is a low level primitive to interact with the simulation runtime.
/// Most public APIs like `schedule_at` or `send` are built on top of this function.
///
/// > *This function should only be called within the simulation*
///
/// # Panics
///
/// This function panics if the no runtime is currently active.
/// Note that a runtime is active if a instance of [`Sim`](super::Sim) exists.
#[track_caller]
pub fn schedule_at(msg: Message, time: SimTime) {
    assert!(time >= SimTime::now(), "cannot schedule events in the past");
    schedule_message(
        msg,
        time,
        Node::current()
            .get_active::<dyn Object>()
            .expect("must be current"),
    );
}

/// TODO: Doc
#[track_caller]
pub fn schedule_message(msg: Message, time: SimTime, handler: Ptr<dyn Object>) {
    EXEC_CTX.schedule_event(
        NetEvents::HandlerActivationEvent(HandlerActivationEvent {
            handler: handler.owner,
            node: handler.node(),
            activation_fn: Box::new(move || handler.receive_from(msg)),
        }),
        time,
    );
}

/// Schedules a message arrival to be executed in `dur` time.
///
/// See [`schedule_at`] for more information.
#[track_caller]
pub fn schedule_in(msg: Message, dur: Duration) {
    schedule_at(msg, SimTime::now() + dur);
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

#[track_caller]
pub(crate) fn fail_with_error(error: Error) {
    EXEC_CTX.report_failure(error);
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
    /// # let node = Node::create();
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
    /// # let node = Node::create();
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
    pub fn join(&self, handle: JoinHandle<()>) {
        // assert(self is active)
        self.table.write().proc.joining.push(handle);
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
        schedule_activation(self.clone(), SimTime::now(), act);
    }

    /// Schedules an activation of this handler, with the provided closure
    /// being executed in an event enviroment at the specified time.
    pub fn dispatch_at(&self, act: impl FnOnce(Ptr<T>) + Send + 'static, time: SimTime) {
        schedule_activation(self.clone(), time, act);
    }

    // pub fn execute(&self, act: impl FnOnce(Ptr<T>) + Send + 'static) {}
}
