// use des::{
//     Error, Failure, Sim,
//     message::Message,
//     node::{
//         Handler, ProcessingCtx, Ptr, schedule_node_activation,
//         schedule_node_activation_with_handler, two_gates,
//     },
//     runtime::{EventSink, NetEvents, NodeActviationEvent},
//     time::SimTime,
// };
// use serial_test::serial;
//
// #[test]
// #[serial]
// fn echo_self() {
//     let mut sim = Sim::new(()).max_itr(100).build();
//
//     sim.add(
//         NetEvents::NodeActviationEvent(NodeActviationEvent {
//             handler: Ptr::new_handler(EchoSelf).as_handler(),
//             msg: Message::default(),
//         }),
//         0.0.into(),
//     );
//     sim.run().assert_no_err();
// }
//
// struct EchoSelf;
//
// impl Handler for EchoSelf {
//     fn id(&self) -> des::node::HandlerId {
//         "echo/self".into()
//     }
//
//     fn receive(
//         &self,
//         ctx: des::node::ProcessingCtx,
//         msg: des::prelude::Message,
//     ) -> Result<(), des::Error> {
//         println!("{msg:?}");
//         schedule_node_activation(Message::default().with_id(msg.id + 1), SimTime::now() + 1.0);
//         Ok(())
//     }
// }
//
// #[test]
// #[serial]
// fn echo_sender_receiver() {
//     let mut sim = Sim::new(()).max_itr(100).build();
//
//     let es = Ptr::new_handler(EchoSender);
//     let er = Ptr::new_handler(EchoReceiver);
//     er.attach(&es);
//
//     sim.add(
//         NetEvents::NodeActviationEvent(NodeActviationEvent {
//             handler: er.as_handler(),
//             msg: Message::default(),
//         }),
//         0.0.into(),
//     );
//     sim.run().assert_no_err();
// }
//
// struct EchoReceiver;
//
// impl Handler for EchoReceiver {
//     fn id(&self) -> des::node::HandlerId {
//         "echo/receiver".into()
//     }
//     fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
//         ctx.send_to("echo/sender".into(), msg);
//         Ok(())
//     }
// }
//
// struct EchoSender;
//
// impl Handler for EchoSender {
//     fn id(&self) -> des::node::HandlerId {
//         "echo/sender".into()
//     }
//     fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
//         schedule_node_activation_with_handler(
//             msg,
//             SimTime::now() + 1.0,
//             ctx.get_object::<EchoReceiver>().unwrap().as_handler(),
//         );
//         Ok(())
//     }
// }
//
// #[test]
// #[serial]
// fn gate_echo() {
//     let mut sim = Sim::new(()).max_itr(100).build();
//
//     let a = Ptr::new_handler(SimpleGateEchoer("A"));
//     let b = Ptr::new_handler(SimpleGateEchoer("B"));
//
//     let (ga, gb) = two_gates(&a, &b);
//
//     sim.add(
//         NetEvents::NodeActviationEvent(NodeActviationEvent {
//             handler: ga.as_handler(),
//             msg: Message::default(),
//         }),
//         0.0.into(),
//     );
//     sim.run().assert_no_err();
// }
//
// struct SimpleGateEchoer(&'static str);
//
// impl Handler for SimpleGateEchoer {
//     fn id(&self) -> des::node::HandlerId {
//         "echo/gate/simple".into()
//     }
//
//     fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
//         println!("recv({})", self.0);
//         ctx.send_to("core/gate".into(), msg);
//         Ok(())
//     }
// }
//
// #[test]
// #[serial]
// fn timer() -> Result<(), Failure> {
//     let sim = Sim::new(());
//     sim.xnode("alice").attach(Ptr::new_handler(TimerTest));
//     sim.max_itr(100).build().run().into_result().map(|_| ())
// }
//
// struct TimerTest;
//
// impl Handler for TimerTest {
//     fn id(&self) -> des::node::HandlerId {
//         "timer/test".into()
//     }
//
//     fn at_sim_start(&self, ctx: ProcessingCtx) {
//         println!("A");
//         ctx.timers().schedule(Message::default(), 1.0.into());
//     }
//
//     fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
//         let id = msg.id + 1;
//         ctx.timers().schedule(msg.with_id(id), SimTime::now() + 1.0);
//         Ok(())
//     }
// }
