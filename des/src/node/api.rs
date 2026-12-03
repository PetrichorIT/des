use std::error::Error as StdError;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crate::Error;
use crate::node::{Activation, Handler};
use crate::runtime::HandlerActivationEvent;
use crate::{
    message::Message,
    node::{NodePtr, ProcessingCtx, PtrHandler},
    runtime::{EventExecutionContext, Globals, HandlerMessageReceiveEvent, NetEvents},
    time::SimTime,
};

pub(crate) static EXEC_CTX: LazyLock<EventExecutionContext> =
    LazyLock::new(EventExecutionContext::default);

pub(crate) fn activate() {
    EXEC_CTX.ensure_empty();
}

pub(crate) fn deactivate() -> EventExecutionContext {
    assert!(NodePtr::current().is_none());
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
pub fn current() -> NodePtr {
    try_current().expect(ERR_NO_CURRENT_NODE)
}

const ERR_NO_CURRENT_NODE: &str =
    "cannot retrieve current node context, no node currently in scope";

/// Retuns a handle to the context of the current node if some exists.
/// Returns `None` if not.
///
/// See [`current`].
#[must_use]
#[track_caller]
pub fn try_current() -> Option<NodePtr> {
    NodePtr::current()
}

/// Returns the processing context for the current handler activation.
///
/// # Panics
///
/// This function panics, if no handler is currently active.
#[must_use]
#[track_caller]
pub fn ctx() -> ProcessingCtx {
    current().active_ctx().expect(ERR_NO_CURRENT_CTX)
}

const ERR_NO_CURRENT_CTX: &str = "cannot retrieve processing context, no node handler active";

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
    schedule_message(msg, time, PtrHandler::current().expect("must be current"));
}

/// Schedules a message arrival to be executed in `dur` time.
///
/// See [`schedule_at`] for more information.
#[track_caller]
pub fn schedule_in(msg: Message, dur: Duration) {
    schedule_at(msg, SimTime::now() + dur);
}

/// TODO: Doc
#[track_caller]
pub fn schedule_message(msg: Message, time: SimTime, handler: PtrHandler) {
    EXEC_CTX.schedule_event(
        NetEvents::HandlerMessageReceiveEvent(HandlerMessageReceiveEvent { handler, msg }),
        time,
    );
}

/// Schedules a event level handler activation using a specific closure
///
/// # Panics
///
/// This function panics if the provided handler is not of type `T`.
#[deprecated]
pub fn schedule_activation<T: Handler + Send>(
    activation: Activation,
    time: SimTime,
    act: impl FnOnce(&T, ProcessingCtx) + Send + 'static,
) {
    let typed = activation.ptr.typed::<T>().expect("failed");
    EXEC_CTX.schedule_event(
        NetEvents::HandlerActivationEvent(HandlerActivationEvent {
            activation_fn: Box::new(move |ctx| act(&typed, ctx)),
            activation,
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
