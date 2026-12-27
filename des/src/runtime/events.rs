use crate::{
    Failure, Sim,
    node::{self, Node, NodePtr, Object, WeakPtr},
    runtime::event::SimLifecycle,
};
use std::{fmt::Debug, sync::Arc};

///
/// The event set for a [`Sim`].
#[derive(Debug)]
pub enum NetEvents {
    /// New handler activation API
    HandlerActivationEvent(HandlerActivationEvent),
    /// A shared node event
    NodeEvent(NodeEvent),
}

impl NetEvents {
    /// Handles the execution of a network event.
    ///
    /// # Errors
    ///
    /// Errors that may occur during the handling of the network event.
    pub fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        match self {
            Self::HandlerActivationEvent(event) => event.handle(rt),
            Self::NodeEvent(event) => event.handle(rt),
        }
    }
}

/// A generic handler activation event. This can be used as a framework building block.
///
/// The provided activation is executed in the normal event execution context for
/// the handler `handler`. If additional Payload is required, store in the closure
/// with a `move`.
pub struct HandlerActivationEvent {
    /// The handler that will be used to create the inital activation, where the closure is
    /// evaluated. Note that this event will not call any `Handler` specific APIs but leaf the
    /// activation to the closure
    pub handler: WeakPtr<dyn Object>,
    /// The shared aggregate
    pub node: Arc<Node>,
    /// The activation that performs the event actions. The closure is provided
    /// with a CTX to judge the execution enviroment.
    pub activation_fn: Box<dyn FnOnce() + Send>,
}

impl HandlerActivationEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        node::activate();
        self.node
            .handle_activation(self.handler, self.activation_fn);
        node::deactivate().finish_non_exclusive(rt)
    }
}

impl Debug for HandlerActivationEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandlerActivationEventNew")
            .field("activation", &self.handler)
            .finish_non_exhaustive()
    }
}

/// A node scoped event, not bound to any specific handler
pub struct NodeEvent {
    /// The node
    pub node: NodePtr,
    /// The kind
    pub kind: NodeEventKind,
}

/// The different kinds of node-wide events
#[derive(Debug)]
pub enum NodeEventKind {
    /// A wakeup for the tok-io drivers
    Wakeup,
}

impl NodeEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        node::activate();
        self.node.handle_node_scope(self.kind);
        node::deactivate().finish_non_exclusive(rt)
    }
}

impl Debug for NodeEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeEvent")
            .field("node", &self.node)
            .finish_non_exhaustive()
    }
}
