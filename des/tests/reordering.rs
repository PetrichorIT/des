//! Records how stepping a simulation reorders same-time events.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use des::time::SimTime;
use des::{
    node::Object,
    world::{BQueue, StandardScheduler},
};
use des::{
    runtime::{Signature, SignatureKind, Sim, SimBuilder, SimOptions},
    world::PrioityQueue,
};
use des_cqueue::CQueue;
use serial_test::serial;

struct Probe;
impl Object for Probe {}

/// Runs three events, all at t = 10 ns, and returns the order they ran in.
fn record(
    q: impl PrioityQueue + Send + 'static,
    drive: impl FnOnce(&mut Sim),
) -> (Vec<usize>, Signature) {
    let order = Arc::new(Mutex::new(Vec::new()));
    let mut builder = SimBuilder::new(
        SimOptions::default()
            .capture(SignatureKind::Full)
            .scheduler(StandardScheduler::new(q))
            .quiet(),
    );
    let time = SimTime::now() + Duration::from_nanos(10);

    // one node per event, so that the event records differ
    for (i, name) in ["a", "b", "c"].into_iter().enumerate() {
        let order = order.clone();
        builder
            .simple_node(name, Probe)
            .schedule_activation_at(move |_| order.lock().unwrap().push(i), time);
    }

    let mut sim = builder.build();
    assert!(sim.start().is_ok());
    drive(&mut sim);
    let result = sim.finish().assert_no_err();

    let order = order.lock().unwrap().clone();
    (order, result.signature.expect("signature is captured"))
}

fn straight(sim: &mut Sim) {
    assert!(sim.dispatch_all().is_ok());
}

fn stepped(sim: &mut Sim) {
    assert!(sim.dispatch_n_events(1).is_ok());
    assert_eq!(sim.num_events_dispatched(), 1);
    assert!(sim.dispatch_all().is_ok());
}

/// Current behaviour, which violates R1: the event that hits the limit is popped
/// and scheduled again, behind the others with the same time.
///
/// Once fixed, both runs must give `[0, 1, 2]` and equal signatures.
#[test]
#[serial]
fn stepping_keeps_the_order_of_same_time_events() {
    let (straight_order, straight_sig) = record(CQueue::default(), straight);
    let (stepped_order, stepped_sig) = record(CQueue::default(), stepped);

    assert_eq!(straight_order, [0, 1, 2]);
    assert_eq!(stepped_order, [0, 1, 2]);
    assert_eq!(straight_sig, stepped_sig);
}

/// Current behaviour, which violates R1: the event that hits the limit is popped
/// and scheduled again, behind the others with the same time.
///
/// Once fixed, both runs must give `[0, 1, 2]` and equal signatures.
#[test]
#[serial]
fn bqueue_reorders() {
    let (straight_order, straight_sig) = record(BQueue::default(), straight);
    let (stepped_order, stepped_sig) = record(BQueue::default(), stepped);

    assert_eq!(straight_order, [0, 1, 2]);
    assert_eq!(stepped_order, [0, 2, 1]);

    assert_ne!(straight_sig, stepped_sig);
}
