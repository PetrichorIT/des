//! Whole-simulation tests for run signatures.

use std::{num::NonZeroU64, sync::Arc, time::Duration};

use des::net::{Receiver, medium::FixedDelay, message::Message};
use des::object;
use des::runtime::{Signature, SignatureKind};
use des::runtime::{SimBuilder, SimOptions};
use des::time::SimTime;
use rand::RngCore;
use serial_test::serial;

struct Peer;
object!(Peer: Receiver);

impl Receiver for Peer {
    fn receive(&self, _msg: Message) {}
}

/// One message from `a` to `b`, sent at `at_ns` with kind `kind`.
#[derive(Clone, Copy)]
struct Outgoing {
    at_ns: u64,
    kind: u16,
}

const BASE: [Outgoing; 2] = [
    Outgoing { at_ns: 10, kind: 1 },
    Outgoing { at_ns: 20, kind: 1 },
];

fn at(ns: u64) -> SimTime {
    SimTime::now() + Duration::from_nanos(ns)
}

/// Two nodes on a 5 ns link. `extra_draws` RNG draws happen at t = 100 ns.
fn simulate(options: SimOptions, sends: &[Outgoing], extra_draws: usize) -> Option<Signature> {
    let mut sim = SimBuilder::new(options);
    let a = sim.simple_node("a", Peer);
    let b = sim.simple_node("b", Peer);
    let link = sim.channel("link", FixedDelay(Duration::from_nanos(5)));
    link.attach(&b).unwrap();
    // exactly one sender and one receiver, so each send has one arrival
    let tx = Arc::new(link.attach(&a).unwrap());

    for &Outgoing { at_ns, kind } in sends {
        let tx = tx.clone();
        a.schedule_activation_at(
            move |_| {
                tx.send(Message::default().with_kind(kind)).unwrap();
            },
            at(at_ns),
        );
    }
    b.schedule_activation_at(
        move |b| {
            for _ in 0..extra_draws {
                b.node().rng().next_u64();
            }
        },
        at(100),
    );

    let result = sim.build().run();
    result.signature.clone()
}

fn options(mode: SignatureKind) -> SimOptions {
    SimOptions::default().capture(mode)
}

fn full(sends: &[Outgoing]) -> Signature {
    simulate(options(SignatureKind::Full), sends, 0).expect("run failed or signature off")
}

#[test]
#[serial]
fn off_produces_no_signature() {
    assert!(simulate(options(SignatureKind::None), &BASE, 0).is_none());
}

#[test]
#[serial]
fn identical_runs_are_identical() {
    assert_eq!(full(&BASE), full(&BASE));
}

#[test]
#[serial]
fn modes_agree() {
    let all = full(&BASE);
    let last = simulate(options(SignatureKind::Final), &BASE, 0).unwrap();
    let n = NonZeroU64::new(2).unwrap();
    let every = simulate(options(SignatureKind::Every(n)), &BASE, 0).unwrap();

    assert_eq!((last.value, every.value), (all.value, all.value));
    assert_eq!(all.trace.len() as u64, all.events);
    assert!(last.trace.is_empty());
    let sampled: Vec<u64> = all.trace.iter().skip(1).step_by(2).copied().collect();
    assert_eq!(every.trace, sampled);
}

#[test]
#[serial]
fn rng_draws_change_only_the_final_value() {
    let base = full(&BASE);
    let drawn = simulate(options(SignatureKind::Full), &BASE, 1).unwrap();

    assert_eq!(base.trace, drawn.trace);
    assert_ne!(base.value, drawn.value);
}

#[test]
#[serial]
fn seed_changes_the_final_value() {
    let base = full(&BASE);
    let seeded = simulate(options(SignatureKind::Full).seeded(7), &BASE, 0).unwrap();

    assert_ne!(base.value, seeded.value);
}

#[test]
#[serial]
fn expected_signature_passes_for_the_same_run() {
    let expected = full(&BASE);
    simulate(options(SignatureKind::None).expect(expected), &BASE, 0);
}

#[test]
#[serial]
#[should_panic(expected = "first: 3, last: 3")]
fn timing_change_fails_at_the_diverging_event() {
    let expected = full(&BASE);
    let sends = [
        BASE[0],
        Outgoing {
            at_ns: 21,
            ..BASE[1]
        },
    ];
    simulate(options(SignatureKind::None).expect(expected), &sends, 0);
}

// /// Needs the arrival hook: only the message kind differs, no event changes.
// #[test]
// #[serial]
// fn message_kind_is_traced_at_arrival() {
//     let base = full(&BASE);
//     let other = full(&[BASE[0], Outgoing { kind: 2, ..BASE[1] }]);
//
//     assert_eq!(base.events, other.events);
//     assert_ne!(base.value, other.value);
//     // events by time: send 10, arrival 15, send 20, arrival 25, idle 100
//     assert_eq!(base.trace[..3], other.trace[..3]);
//     assert_ne!(base.trace[3], other.trace[3]);
// }
//
// #[test]
// #[serial]
// #[should_panic(expected = "first: 4, last: 4")]
// fn kind_change_fails_at_the_arrival() {
//     let expected = full(&BASE);
//     let sends = [BASE[0], Outgoing { kind: 2, ..BASE[1] }];
//     simulate(options(SignatureKind::None).expect(expected), &sends, 0);
// }
