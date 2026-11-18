use std::time::Duration;

use des::{
    Error, ErrorKind, Failure, Sim,
    module::UnwindBehaviour,
    node::{Handler, ProcessingCtx, current},
    prelude::Message,
    runtime::handlers::AsyncHandler,
    time::sleep,
};
use serial_test::serial;

struct PanicAtHandle;
impl Handler for PanicAtHandle {
    fn receive(&self, _: ProcessingCtx, _: Message) -> Result<(), Error> {
        panic!("Oh no");
    }
}

#[serial]
#[test]
fn catch_panic_at_handle_message() {
    let mut sim = Sim::new(());
    let handler = sim.xnode_simple("alice", PanicAtHandle);

    let mut rt = sim.seeded(123).build();
    rt.schedule_message_to(Message::default(), handler.as_handler(), 5.0.into());
    let res = rt.run();

    assert!(res.error.is_some());
}

struct PanicAtSimStart;
impl Handler for PanicAtSimStart {
    fn at_sim_start(&mut self, _ctx: ProcessingCtx) {
        panic!("Oh no");
    }
}

#[serial]
#[test]
fn catch_panic_at_sim_start() {
    let mut sim = Sim::new(());
    let handler = sim.xnode_simple("alice", PanicAtSimStart);

    let mut rt = sim.seeded(123).build();
    rt.schedule_message_to(Message::default(), handler.as_handler(), 5.0.into());
    let _ = rt.run();
}

struct PanicAtSimEnd;
impl Handler for PanicAtSimEnd {
    fn at_sim_end(&mut self, _: ProcessingCtx) -> Result<(), Error> {
        panic!("Oh no");
    }
}

#[serial]
#[test]
fn catch_panic_at_sim_end() {
    let mut sim = Sim::new(());
    let handler = sim.xnode_simple("alice", PanicAtSimEnd);

    let mut rt = sim.seeded(123).build();
    rt.schedule_message_to(Message::default(), handler.as_handler(), 5.0.into());
    let _ = rt.run();
}

struct SimPanicAtHandle;
impl Handler for SimPanicAtHandle {
    fn receive(&self, _: ProcessingCtx, _: Message) -> Result<(), Error> {
        current().set_unwind_behaviour(UnwindBehaviour {
            on_panic_abort: true,
            ..Default::default()
        });
        panic!("Oh no");
    }
}

#[serial]
#[test]
fn unwind_sim_panic_at_handle_message() {
    let mut sim = Sim::new(());
    let handler = sim.xnode_simple("alice", SimPanicAtHandle);

    let mut rt = sim.seeded(123).build();
    rt.schedule_message_to(Message::default(), handler.as_handler(), 5.0.into());
    let err = rt.run().error.unwrap();
    assert!(matches!(err[0].kind, ErrorKind::ModulePanic(_)));
}

struct SimPanicAtSimStart;
impl Handler for SimPanicAtSimStart {
    fn at_sim_start(&mut self, _: ProcessingCtx) {
        current().set_unwind_behaviour(UnwindBehaviour {
            on_panic_abort: true,
            ..Default::default()
        });
        panic!("Oh no");
    }
}

#[serial]
#[test]
fn unwind_sim_panic_at_sim_start() {
    let mut sim = Sim::new(());
    let handler = sim.xnode_simple("alice", SimPanicAtSimStart);

    let mut rt = sim.seeded(123).build();
    rt.schedule_message_to(Message::default(), handler.as_handler(), 5.0.into());
    let err = rt.run().error.unwrap();
    assert!(matches!(err[0].kind, ErrorKind::ModulePanic(_)));
}

struct SimPanicAtSimEnd;
impl Handler for SimPanicAtSimEnd {
    fn at_sim_end(&mut self, _: ProcessingCtx) -> Result<(), Error> {
        current().set_unwind_behaviour(UnwindBehaviour {
            on_panic_abort: true,
            ..Default::default()
        });
        panic!("Oh no");
    }
}

#[serial]
#[test]
fn unwind_sim_panic_at_sim_end() {
    let mut sim = Sim::new(());
    let handler = sim.xnode_simple("alice", SimPanicAtSimEnd);

    let mut rt = sim.seeded(123).build();
    rt.schedule_message_to(Message::default(), handler.as_handler(), 5.0.into());
    let err = rt.run().error.unwrap();

    assert!(matches!(err[0].kind, ErrorKind::ModulePanic(_)));
}

struct PanicWithUnwindAllways;
impl Handler for PanicWithUnwindAllways {
    fn at_sim_start(&mut self, _stage: ProcessingCtx) {
        current().set_unwind_behaviour(UnwindBehaviour {
            on_panic_abort: true,
            ..UnwindBehaviour::default()
        });
    }
    fn receive(&self, _: ProcessingCtx, _: Message) -> Result<(), Error> {
        panic!("Oh no");
    }
}

#[serial]
#[test]
fn unwind_behaviour_unwind_always_panics() {
    let mut sim = Sim::new(());
    let handler = sim.xnode_simple("alice", PanicWithUnwindAllways);

    let mut rt = sim.seeded(123).build();
    rt.schedule_message_to(Message::default(), handler.as_handler(), 5.0.into());
    let err = rt.run().error.unwrap();
    assert!(matches!(err[0].kind, ErrorKind::ModulePanic(_)));
}

// struct PanicAtRecvWithRestart;
// impl Module for PanicAtRecvWithRestart {
//     fn at_sim_start(&mut self, _stage: usize) {
//         current().set_unwind_behaviour(UnwindBehaviour {
//             on_panic_recover: true,
//             ignore_panics: true,
//             ..Default::default()
//         });
//     }
//
//     fn handle_message(&mut self, _msg: Message) {
//         panic!();
//     }
// }
//
// #[serial]
// #[test]
// fn unwind_and_restart() -> Result<(), Failure> {
//     // des::tracing::init();
//
//     let mut sim = Sim::new(());
//     sim.node("alice", PanicAtRecvWithRestart);
//     sim.node(
//         "bob",
//         ModuleFn::new(
//             || schedule_at(Message::default(), 10.0.into()),
//             |_, _| {
//                 let alice = globals().get(&"alice").unwrap();
//                 assert!(alice.is_active());
//             },
//         ),
//     );
//     let gate = sim.gate("alice", "port");
//
//     let mut rt = sim.seeded(123).build();
//     rt.add_message_onto(gate, Message::default(), 5.0.into());
//     rt.run().into_result().map(|_| ())
// }
//
#[serial]
#[test]
fn task_panic_unobserved() -> Result<(), Failure> {
    let mut sim = Sim::new(());
    sim.set_default_unwind_behavior(UnwindBehaviour {
        ignore_panics: true,
        ..Default::default()
    });

    sim.xnode_simple(
        "alice",
        AsyncHandler::once(|_| async move {
            tokio::spawn(async move {
                sleep(Duration::from_secs(10)).await;
            });

            tokio::spawn(async move {
                sleep(Duration::from_secs(1)).await;
                panic!("tokio task paniced")
            });
        }),
    );

    let rt = sim.seeded(123).build();
    let res = rt.run();
    assert!(res.error.is_none());
    assert_eq!(res.time, 10.0);

    Ok(())
}

#[serial]
#[test]
fn task_panic_will_only_report() -> Result<(), Failure> {
    let mut sim = Sim::new(());
    sim.xnode_simple(
        "alice",
        AsyncHandler::once(|_| async move {
            current().join(tokio::spawn(async move {
                sleep(Duration::from_secs(10)).await;
            }));

            current().join(tokio::spawn(async move {
                sleep(Duration::from_secs(1)).await;
                panic!("tokio task paniced")
            }));
        }),
    );

    let rt = sim.seeded(123).build();
    let res = rt.run();
    assert!(res.error.is_some());
    assert_eq!(res.time, 10.0);

    Ok(())
}

#[serial]
#[test]
fn task_spawned_panic_will_crash() -> Result<(), Failure> {
    let mut sim = Sim::new(());
    sim.set_default_unwind_behavior(UnwindBehaviour {
        on_panic_abort: true,
        ..Default::default()
    });
    sim.xnode_simple(
        "alice",
        AsyncHandler::once(|_| async move {
            current().join(tokio::spawn(async move {
                sleep(Duration::from_secs(10)).await;
            }));

            current().join(tokio::spawn(async move {
                sleep(Duration::from_secs(1)).await;
                panic!("tokio task paniced")
            }));
        }),
    );

    let rt = sim.seeded(123).build();
    let res = rt.run();
    assert!(res.error.is_some());
    assert_eq!(res.time, 1.0);

    Ok(())
}

#[serial]
#[test]
fn task_async_handler_panic_will_crash() -> Result<(), Failure> {
    let mut sim = Sim::new(());
    sim.set_default_unwind_behavior(UnwindBehaviour {
        on_panic_abort: true,
        ..Default::default()
    });
    sim.xnode_simple(
        "alice",
        AsyncHandler::once(|_| async move {
            sleep(Duration::from_secs(1)).await;
            panic!("tokio task paniced")
        }),
    );

    let rt = sim.seeded(123).build();
    let res = rt.run();
    assert!(res.error.is_some());
    assert_eq!(res.time, 1.0);

    Ok(())
}
