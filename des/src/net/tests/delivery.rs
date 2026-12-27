use crate::net::SendError;

use super::*;

#[test]
#[serial]
fn unidirectional_receive() {
    let mut sim = Sim::new(());
    let log_a = Log::default();
    let log_b = Log::default();

    let rx_a = sim.xnode_simple("alice", LogReceiver(log_a.clone()));
    let rx_b = sim.xnode_simple("bob", LogReceiver(log_b.clone()));

    let ch = sim.channel("chan", InstantTransmission);
    let tx_a = ch.attach(&rx_a).unwrap();
    let tx_b = ch.attach(&rx_b).unwrap();

    rx_a.node().add(SendOnSimStart(
        tx_a.erased(),
        TakeOnce::new(vec![
            (Message::default().with_kind(101), None), // Broadcast
            (Message::default().with_kind(102), Some(tx_b.endpoint())), // Direct
        ]),
    ));
    rx_b.node().add(SendOnSimStart(
        tx_b.erased(),
        TakeOnce::new(vec![(Message::default().with_kind(201), None)]),
    ));

    let _ = sim.build().run().assert_no_err();

    // Alice -> Bob
    let log_b = &log_b.lock().unwrap()[..];
    assert_eq!(log_b.len(), 2);
    assert_eq!(log_b[0].1.kind, 101);
    assert_eq!(log_b[1].1.kind, 102);

    // Bob -> Alice
    let log_a = &log_a.lock().unwrap()[..];
    assert_eq!(log_a.len(), 1);
    assert_eq!(log_a[0].1.kind, 201);
}

#[test]
#[serial]
fn delay_of_medium_is_applied_in_tx() {
    let delay = Duration::from_micros(250);
    let mut sim = Sim::new(());
    let log_a = Log::default();
    let log_b = Log::default();

    let rx_a = sim.xnode_simple("alice", LogReceiver(log_a.clone()));
    let rx_b = sim.xnode_simple(
        "bob",
        EchoReceiver {
            log: log_b.clone(),
            tx: OnceLock::new(),
        },
    );

    let ch = sim.channel("chan", FixedDelay(delay)); // ASSUMED: a medium with a constant delay
    let tx_a = ch.attach(&rx_a).unwrap();
    let tx_b = ch.attach(&rx_b).unwrap();
    rx_b.tx.set(tx_b.erased()).ok(); // bob needs its Tx for the reply, so it is set after attach

    rx_a.node().add(SendOnSimStart(
        tx_a.erased(),
        TakeOnce::new(vec![(
            Message::default().with_kind(101),
            Some(tx_b.endpoint()),
        )]),
    ));

    let _ = sim.build().run().assert_no_err();

    // Alice -> Bob: sent at start-up (t = 0), arrives one delay later
    let log_b = &log_b.lock().unwrap()[..];
    assert_eq!(log_b.len(), 1);
    assert_eq!(log_b[0].1.send_time, SimTime::ZERO);
    assert_eq!(log_b[0].0, delay);

    // Bob -> Alice: sent from inside `receive`, so stamped with the outer arrival time
    let log_a = &log_a.lock().unwrap()[..];
    assert_eq!(log_a.len(), 1);
    assert_eq!(log_a[0].1.kind, 202);
    assert_eq!(log_a[0].1.send_time, delay);
    assert_eq!(log_a[0].0, delay + delay);
}

#[test]
#[serial]
fn unicast_reaches_only_its_destination() {
    let delay = Duration::from_micros(250);
    let mut sim = Sim::new(());
    let log_a = Log::default();
    let log_b = Log::default();
    let log_c = Log::default();

    let rx_a = sim.xnode_simple("alice", LogReceiver(log_a.clone()));
    let rx_b = sim.xnode_simple("bob", LogReceiver(log_b.clone()));
    let rx_c = sim.xnode_simple("carol", LogReceiver(log_c.clone()));

    let ch = sim.channel("chan", FixedDelay(delay));
    let tx_a = ch.attach(&rx_a).unwrap();
    let tx_b = ch.attach(&rx_b).unwrap();
    let tx_c = ch.attach(&rx_c).unwrap();

    rx_a.node().add(SendOnSimStart(
        tx_a.erased(),
        TakeOnce::new(vec![
            (Message::default().with_kind(102), Some(tx_b.endpoint())), // to bob
            (Message::default().with_kind(103), Some(tx_c.endpoint())), // to carol
        ]),
    ));

    let _ = sim.build().run().assert_no_err();

    // Alice never hears herself, and nobody overhears the other's unicast.
    assert!(log_a.lock().unwrap().is_empty());

    let log_b = &log_b.lock().unwrap()[..];
    assert_eq!(log_b.len(), 1);
    assert_eq!(log_b[0].1.kind, 102);
    assert_eq!(log_b[0].1.dst, Some(tx_b.endpoint()));

    let log_c = &log_c.lock().unwrap()[..];
    assert_eq!(log_c.len(), 1);
    assert_eq!(log_c[0].1.kind, 103);
    assert_eq!(log_c[0].1.dst, Some(tx_c.endpoint()));

    for e in log_b.iter().chain(log_c.iter()) {
        assert_eq!(e.1.src, Some(tx_a.endpoint()));
        assert_eq!(e.1.send_time, SimTime::ZERO);
        assert_eq!(e.0, delay);
    }
}

#[test]
#[serial]
fn broadcast_reaches_everyone_but_the_sender() {
    let delay = Duration::from_micros(250);
    let mut sim = Sim::new(());
    let log_a = Log::default();
    let log_b = Log::default();
    let log_c = Log::default();

    let rx_a = sim.xnode_simple("alice", LogReceiver(log_a.clone()));
    let rx_b = sim.xnode_simple("bob", LogReceiver(log_b.clone()));
    let rx_c = sim.xnode_simple("carol", LogReceiver(log_c.clone()));

    let ch = sim.channel("chan", FixedDelay(delay));
    let tx_a = ch.attach(&rx_a).unwrap();
    let _tx_b = ch.attach(&rx_b).unwrap();
    let _tx_c = ch.attach(&rx_c).unwrap();

    rx_a.node().add(SendOnSimStart(
        tx_a.erased(),
        TakeOnce::new(vec![
            (Message::default().with_kind(101), None),
            (Message::default().with_kind(102), None),
        ]),
    ));

    let _ = sim.build().run().assert_no_err();

    // No loopback.
    assert!(log_a.lock().unwrap().is_empty());

    // Every other endpoint gets both messages, in send order, as broadcasts.
    for log in [&log_b, &log_c] {
        let log = &log.lock().unwrap()[..];
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].1.kind, 101);
        assert_eq!(log[1].1.kind, 102);
        for e in log {
            assert_eq!(e.1.dst, None);
            assert_eq!(e.1.src, Some(tx_a.endpoint()));
            assert_eq!(e.1.send_time, SimTime::ZERO);
            assert_eq!(e.0, delay);
        }
    }
}

/// With delay zero a message is still delivered by its own event, after the event that sent it.
#[test]
#[serial]
fn zero_delay_is_not_delivered_inline() {
    let mut sim = Sim::new(());
    let log = Log::default(); // one log for everybody: it records the global order
    let rx_a = sim.xnode_simple("alice", LogReceiver(log.clone()));
    let rx_b = sim.xnode_simple(
        "bob",
        EchoReceiver {
            log: log.clone(),
            tx: OnceLock::new(),
        },
    );
    let ch = sim.channel("chan", InstantTransmission);
    let tx_a = ch.attach(&rx_a).unwrap();
    let tx_b = ch.attach(&rx_b).unwrap();
    rx_b.tx.set(tx_b.erased()).ok();

    rx_a.node().add(SendOnSimStart(
        tx_a.erased(),
        TakeOnce::new(vec![
            (Message::default().with_kind(101), Some(tx_b.endpoint())), // bob answers this one with 202 from inside `receive`
            (Message::default().with_kind(102), Some(tx_b.endpoint())),
        ]),
    ));
    let _ = sim.build().run().assert_no_err();

    // 101 -> bob, 102 -> bob, then bob's reply -> alice. Inline delivery would give 101, 202, 102.
    assert_eq!(kinds(&log), [101, 102, 202]);
    assert!(log.lock().unwrap().iter().all(|e| e.0 == Duration::ZERO));
}

/// A long reply chain advances time by exactly one delay per hop and ends.
#[test]
#[serial]
fn reply_chain_advances_one_delay_per_hop_and_ends() {
    const LIMIT: u16 = 20;
    let mut sim = Sim::new(());
    let log = Log::default();
    let rx_a = sim.xnode_simple(
        "alice",
        PingPong {
            log: log.clone(),
            tx: OnceLock::new(),
            limit: LIMIT,
        },
    );
    let rx_b = sim.xnode_simple(
        "bob",
        PingPong {
            log: log.clone(),
            tx: OnceLock::new(),
            limit: LIMIT,
        },
    );
    let ch = sim.channel("chan", FixedDelay(DELAY));
    let tx_a = ch.attach(&rx_a).unwrap();
    let tx_b = ch.attach(&rx_b).unwrap();
    rx_a.tx.set(tx_a.erased()).ok();
    rx_b.tx.set(tx_b.erased()).ok();
    rx_a.node().add(SendOnSimStart(
        tx_a.erased(),
        TakeOnce::new(vec![(
            Message::default().with_kind(1),
            Some(tx_b.endpoint()),
        )]),
    ));
    let _ = sim.build().run().assert_no_err();

    let log = &log.lock().unwrap()[..];
    assert_eq!(log.len(), LIMIT as usize);
    for (i, e) in log.iter().enumerate() {
        assert_eq!(e.1.kind, i as u16 + 1);
        assert_eq!(e.0, DELAY * (i as u32 + 1), "one hop per delay");
        assert_eq!(
            e.1.send_time,
            DELAY * i as u32,
            "each reply is sent at the previous arrival"
        );
        let from = if i % 2 == 0 {
            tx_a.endpoint()
        } else {
            tx_b.endpoint()
        };
        assert_eq!(e.1.src, Some(from), "the senders alternate");
    }
}

#[test]
#[serial]
fn broadcast_without_peers_succeeds_and_delivers_nothing() {
    let mut sim = Sim::new(());
    let log = Log::default();
    let rx_a = sim.xnode_simple("alice", LogReceiver(log.clone()));
    let ch = sim.channel("chan", FixedDelay(DELAY));
    let tx_a = ch.attach(&rx_a).unwrap();
    let results = Arc::default();
    rx_a.node().add(ProbeOnSimStart {
        tx: tx_a.erased(),
        msgs: TakeOnce::new(vec![(Message::default().with_kind(101), None)]),
        detach_first: false,
        results: Arc::clone(&results),
    });
    let _ = sim.build().run().assert_no_err();

    assert_eq!(*results.lock().unwrap(), [Ok(())]);
    assert!(log.lock().unwrap().is_empty());
}

/// What the sender is told: unknown destination, sending to itself, sending after detaching.
#[test]
#[serial]
fn send_errors_are_reported_to_the_sender() {
    let mut sim = Sim::new(());
    let log_a = Log::default();
    let log_x = Log::default();
    let rx_a = sim.xnode_simple("alice", LogReceiver(log_a.clone()));
    let rx_b = sim.xnode_simple("bob", LogReceiver(Log::default()));
    let rx_x = sim.xnode_simple("xavier", LogReceiver(log_x.clone())); // on another channel

    let ch = sim.channel("ch0", FixedDelay(DELAY));
    let other = sim.channel("ch1", FixedDelay(DELAY));
    let tx_a = ch.attach(&rx_a).unwrap();
    let _tx_b = ch.attach(&rx_b).unwrap();
    let tx_x = other.attach(&rx_x).unwrap();

    let results = Arc::default();
    rx_a.node().add(ProbeOnSimStart {
        tx: tx_a.erased(),
        msgs: TakeOnce::new(vec![
            (Message::default().with_kind(1), Some(tx_x.endpoint())), // not on this channel
            (Message::default().with_kind(2), Some(tx_a.endpoint())), // itself
        ]),
        detach_first: false,
        results: Arc::clone(&results),
    });
    let _ = sim.build().run().assert_no_err();

    assert_eq!(
        *results.lock().unwrap(),
        [
            Err(SendError::UnknownDestination),
            Err(SendError::UnknownDestination)
        ]
    );
    assert!(log_a.lock().unwrap().is_empty() && log_x.lock().unwrap().is_empty());
}

#[test]
#[serial]
fn a_detached_sender_gets_removed_and_nothing_is_delivered() {
    let mut sim = Sim::new(());
    let log_b = Log::default();
    let rx_a = sim.xnode_simple("alice", LogReceiver(Log::default()));
    let rx_b = sim.xnode_simple("bob", LogReceiver(log_b.clone()));
    let ch = sim.channel("chan", FixedDelay(DELAY));
    let tx_a = ch.attach(&rx_a).unwrap();
    let tx_b = ch.attach(&rx_b).unwrap();

    let results = Arc::default();
    rx_a.node().add(ProbeOnSimStart {
        tx: tx_a.erased(),
        msgs: TakeOnce::new(vec![
            (Message::default().with_kind(1), None),
            (Message::default().with_kind(2), Some(tx_b.endpoint())),
        ]),
        detach_first: true,
        results: Arc::clone(&results),
    });
    let _ = sim.build().run().assert_no_err();

    assert_eq!(
        *results.lock().unwrap(),
        [Err(SendError::Detached), Err(SendError::Detached)]
    );
    assert!(log_b.lock().unwrap().is_empty());
    assert!(!tx_a.is_attached());
}
