use std::sync::LazyLock;

use crate::{
    message::Message,
    node::PtrHandler,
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

pub fn schedule_node_activation(msg: Message, time: SimTime) {
    schedule_node_activation_with_handler(
        msg,
        time,
        PtrHandler::current().expect("must be current"),
    );
}

pub fn schedule_node_activation_with_handler(msg: Message, time: SimTime, handler: PtrHandler) {
    println!("scheduled {time} {:?}", handler.dyn_ptr);
    NODE_CTX.schedule_event(
        NetEvents::NodeActviationEvent(NodeActviationEvent { handler, msg }),
        time,
    );
}
