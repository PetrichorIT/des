use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
};

use des::{
    ErrorKind, Sim,
    net::{Receiver, message::Message},
    runtime::handlers::AsyncObjectHandler,
    time::{Duration, SimTime, sleep},
};
use serial_test::serial;

#[test]
#[serial]
fn builder_async_fn_quasai_sync() {
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();

    let mut sim = Sim::new(());
    sim.simple_node(
        "alice",
        AsyncObjectHandler::new(move |_| {
            let d2 = d2.clone();
            async move {
                d2.store(true, Ordering::SeqCst);
            }
        }),
    );

    assert_eq!(done.load(Ordering::SeqCst), false);
    let _ = sim.seeded(123).build().run();
    assert_eq!(done.load(Ordering::SeqCst), true);
}

#[test]
#[serial]
fn builder_async_fn_sleep() {
    let time = Arc::new(AtomicU16::new(0));
    let t2 = time.clone();

    let mut sim = Sim::new(());
    sim.simple_node(
        "alice",
        AsyncObjectHandler::new(move |_| {
            let t2 = t2.clone();
            async move {
                sleep(Duration::from_secs(10)).await;
                t2.store(
                    SimTime::now().as_duration().as_secs() as u16,
                    Ordering::SeqCst,
                );
            }
        }),
    );

    assert_eq!(time.load(Ordering::SeqCst), 0);
    let _ = sim.seeded(123).build().run();
    assert_eq!(time.load(Ordering::SeqCst), 10);
}

#[test]
#[serial]
fn builder_async_fn_message_recv() {
    let counter = Arc::new(AtomicU16::new(0));
    let c2 = counter.clone();

    let mut sim = Sim::new(());
    let alice = sim.simple_node(
        "alice",
        AsyncObjectHandler::new(move |mut rx| {
            let c2 = c2.clone();
            async move {
                while let Some(msg) = rx.recv().await {
                    c2.fetch_add(msg.header.id, Ordering::SeqCst);
                }
            }
        }),
    );

    let alice = alice.cast::<dyn Receiver>().unwrap();

    let mut rt = sim.seeded(123).build();
    rt.schedule_message_to(Message::default().with_id(1), alice.clone(), 1.0.into());
    rt.schedule_message_to(Message::default().with_id(2), alice.clone(), 2.0.into());
    rt.schedule_message_to(Message::default().with_id(3), alice, 3.0.into());

    let _ = rt.run();
    assert_eq!(counter.load(Ordering::SeqCst), 6);
}

// #[test]
// #[serial]
// fn builder_async_fn_channeled() {
//     // des::tracing::init();
//
//     let counter = Arc::new(AtomicU16::new(0));
//     let c2 = counter.clone();
//
//     let mut sim = Sim::new(());
//     let tx = sim.xnode_simple(
//         "tx",
//         AsyncObjectHandler::new(|_| async move {
//             for i in 0..16 {
//                 sleep(Duration::from_secs(i)).await;
//                 let _ = send(Message::default().with_id(i as u16), "port");
//             }
//         }),
//     );
//     let rx = sim.xnode_simple(
//         "rx",
//         AsyncObjectHandler::new(move |mut rx| {
//             let c2 = c2.clone();
//             async move {
//                 while let Some(msg) = rx.recv().await {
//                     c2.fetch_add(msg.header.id, Ordering::SeqCst);
//                 }
//             }
//         }),
//     );
//
//     let txg = tx.node().create_gate("port");
//     let rxg = rx.node().create_gate("port");
//
//     txg.connect_with(
//         &rxg,
//         PointToPointChannelMetrics {
//             queue_limit: None,
//             ..Default::default()
//         },
//     );
//
//     let _ = sim.seeded(123).build().run();
//     assert_eq!(counter.load(Ordering::SeqCst), (0..16).sum());
// }

#[test]
#[serial]
fn builder_async_failable() {
    let mut sim = Sim::new(());
    sim.simple_node(
        "alice",
        AsyncObjectHandler::failable(|_| async move {
            if false {
                return Err(io::Error::new(io::ErrorKind::Other, "other"));
            }

            Ok(())
        }),
    );
    let _ = sim.build().run();
}

#[test]
#[serial]
fn builder_async_failable_with_fail() {
    let mut sim = Sim::new(());
    sim.simple_node(
        "alice",
        AsyncObjectHandler::failable(|_| async move {
            if true {
                return Err(io::Error::new(io::ErrorKind::Other, "other"));
            }
            Ok(())
        }),
    );
    let v = sim.build().run();

    assert!(matches!(
        v.error.unwrap()[0].kind,
        ErrorKind::ModuleFailed(_)
    ),);
}

#[test]
#[serial]
fn builder_async_no_join() {
    let mut sim = Sim::new(());
    sim.simple_node(
        "alice",
        AsyncObjectHandler::new(|_| async move { std::future::pending().await }),
    );

    let _ = sim.seeded(123).build().run();
}

#[test]
#[serial]
fn builder_async_require_join() {
    let mut sim = Sim::new(());
    sim.simple_node(
        "alice",
        AsyncObjectHandler::new(|_| async move { std::future::pending().await }).require_join(),
    );

    let v = sim.seeded(123).build().run();
    assert!(matches!(v.error.unwrap()[0].kind, ErrorKind::JoinError(_)));
}

// #[test]
// #[serial]
// fn builder_async_restart() {
//     static COUNTER: AtomicUsize = AtomicUsize::new(0);
//
//     let mut sim = Sim::new(());
//     let software = AsyncObjectHandler::io(|_| async move {
//         COUNTER.fetch_add(1, Ordering::SeqCst);
//
//         des::time::sleep(Duration::from_secs(10)).await;
//         current().shutdow_and_restart_in(Duration::from_secs(5));
//         std::future::pending().await
//     });
//     assert_eq!(format!("{software:?}"), "AsyncFn");
//
//     sim.xnode_simple("alice", software);
//
//     let _ = sim.seeded(123).max_time(25.0.into()).build().run();
//
//     // once at 0, 15, next would be 30
//     assert_eq!(COUNTER.load(Ordering::SeqCst), 2);
// }
