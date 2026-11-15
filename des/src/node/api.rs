use std::sync::LazyLock;

use crate::{
    message::Message,
    node::{HandlerPtr, NodePtr, ProcessingCtx},
    runtime::{EventExecutionContext, HandlerActivationEvent, NetEvents},
    time::SimTime,
};

pub(crate) static NODE_CTX: LazyLock<EventExecutionContext> =
    LazyLock::new(EventExecutionContext::default);

pub(crate) fn activate() {
    NODE_CTX.ensure_empty();
}

pub(crate) fn deactivate() -> EventExecutionContext {
    NODE_CTX.clone()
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

const ERR_NO_CURRENT_NODE: &'static str =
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

/// TODO: Doc
#[must_use]
#[track_caller]
pub fn ctx() -> ProcessingCtx {
    current().active_ctx().expect(ERR_NO_CURRENT_CTX)
}

const ERR_NO_CURRENT_CTX: &'static str =
    "cannot retrieve processing context, no node handler active";

/// Schedule a node activation to be executed at the given time.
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
pub fn schedule_node_activation(msg: Message, time: SimTime) {
    schedule_node_activation_with_handler(
        msg,
        time,
        HandlerPtr::current().expect("must be current"),
    );
}

/// TODO: Doc
#[track_caller]
pub fn schedule_node_activation_with_handler(msg: Message, time: SimTime, handler: HandlerPtr) {
    tracing::trace!(target: "core", "scheduled {time} {:?}", handler);
    NODE_CTX.schedule_event(
        NetEvents::HandlerActviationEvent(HandlerActivationEvent { handler, msg }),
        time,
    );
}
