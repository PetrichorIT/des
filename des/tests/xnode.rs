use des::{
    Error, Sim,
    message::Message,
    node::{
        Handler, ProcessingCtx, Ptr, schedule_node_activation,
        schedule_node_activation_with_handler,
    },
    runtime::{EventSink, NetEvents, NodeActviationEvent},
    time::SimTime,
};
use serde::de::IntoDeserializer;

#[test]
fn echo_self() {
    let mut sim = Sim::new(()).max_itr(100).build();
    sim.add(
        NetEvents::NodeActviationEvent(NodeActviationEvent {
            handler: Ptr::new_attachment(EchoSelf).untyped(),
            msg: Message::default(),
        }),
        0.0.into(),
    );
    sim.run().assert_no_err();
}

struct EchoSelf;

impl Handler for EchoSelf {
    fn id(&self) -> des::node::HandlerId {
        "echo/self".into()
    }

    fn receive(
        &mut self,
        ctx: des::node::ProcessingCtx,
        msg: des::prelude::Message,
    ) -> Result<(), des::Error> {
        println!("{msg:?}");
        schedule_node_activation(Message::default().with_id(msg.id + 1), SimTime::now() + 1.0);
        Ok(())
    }
}

#[test]
fn echo_sender_receiver() {
    let mut sim = Sim::new(()).max_itr(100).build();

    let es = Ptr::new_attachment(EchoSender);
    let er = Ptr::new_attachment(EchoReceiver);
    er.aggregate(&es);

    sim.add(
        NetEvents::NodeActviationEvent(NodeActviationEvent {
            handler: er.untyped(),
            msg: Message::default(),
        }),
        0.0.into(),
    );
    sim.run().assert_no_err();
}

struct EchoReceiver;

impl Handler for EchoReceiver {
    fn id(&self) -> des::node::HandlerId {
        "echo/receiver".into()
    }
    fn receive(&mut self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
        ctx.send_to("echo/sender".into(), msg);
        Ok(())
    }
}

struct EchoSender;

impl Handler for EchoSender {
    fn id(&self) -> des::node::HandlerId {
        "echo/sender".into()
    }
    fn receive(&mut self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
        schedule_node_activation_with_handler(
            msg,
            SimTime::now() + 1.0,
            ctx.get_object::<EchoReceiver>().unwrap().untyped(),
        );
        Ok(())
    }
}
