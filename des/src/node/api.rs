use std::sync::LazyLock;

use crate::{
    message::Message,
    node::{HandlerPtr, NodePtr, ProcessingCtx},
    runtime::{EventExecutionContext, NetEvents, NodeActviationEvent},
    time::SimTime,
};

pub(crate) static NODE_CTX: LazyLock<EventExecutionContext> =
    LazyLock::new(EventExecutionContext::default);

pub fn activate() {
    NODE_CTX.ensure_empty();
}

pub fn deactivate() -> EventExecutionContext {
    NODE_CTX.clone()
}

pub fn current() -> NodePtr {
    NodePtr::currently_active().expect("no node")
}

pub fn ctx() -> ProcessingCtx {
    NodePtr::currently_active()
        .expect("no node")
        .active_ctx()
        .expect("no ctx")
}

pub fn schedule_node_activation(msg: Message, time: SimTime) {
    schedule_node_activation_with_handler(
        msg,
        time,
        HandlerPtr::currently_active().expect("must be current"),
    );
}

pub fn schedule_node_activation_with_handler(msg: Message, time: SimTime, handler: HandlerPtr) {
    tracing::trace!(target: "core", "scheduled {time} {:?}", handler);
    NODE_CTX.schedule_event(
        NetEvents::NodeActviationEvent(NodeActviationEvent { handler, msg }),
        time,
    );
}
