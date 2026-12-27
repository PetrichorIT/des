use super::*;

fn relay(spawned: bool, medium_delay: Option<Duration>) -> (Log, Duration) {
    let mut sim = Sim::new(());
    let log_c = Log::default();
    let rx_a = sim.xnode_simple("alice", LogReceiver(Log::default()));
    let rx_b = sim.xnode_simple(
        "bob",
        Forward {
            tx: OnceLock::new(),
            next: OnceLock::new(),
            spawned,
        },
    );
    let rx_c = sim.xnode_simple("carol", LogReceiver(log_c.clone()));
    let (tx_a, tx_b, tx_c);
    let delay = medium_delay.unwrap_or(Duration::ZERO);
    let ch = if medium_delay.is_some() {
        sim.channel("chan", FixedDelay(delay))
    } else {
        sim.channel("chan", FixedDelay(Duration::ZERO))
    }; // ASSUMED: FixedDelay(ZERO) acts like InstantTransmission
    tx_a = ch.attach(&rx_a).unwrap();
    tx_b = ch.attach(&rx_b).unwrap();
    tx_c = ch.attach(&rx_c).unwrap();
    rx_b.tx.set(tx_b.erased()).ok();
    rx_b.next.set(tx_c.endpoint()).ok();
    rx_a.node().add(SendOnSimStart(
        tx_a.erased(),
        TakeOnce::new(
            (1..=3)
                .map(|k| (Message::default().with_kind(k), Some(tx_b.endpoint())))
                .collect(),
        ),
    ));
    let _ = sim.build().run().assert_no_err();
    (log_c, delay)
}

/// A task spawned from `receive` runs in the receiver's instant: the forwarded message is stamped with bob's arrival time.
#[test]
#[serial]
fn forwarding_from_a_task_stays_in_the_same_instant_and_keeps_order() {
    let (log_c, delay) = relay(true, Some(DELAY));
    let log_c = &log_c.lock().unwrap()[..];
    assert_eq!(
        log_c.iter().map(|e| e.1.kind).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    for e in log_c {
        assert_eq!(e.1.send_time, delay, "forwarded when bob received it");
        assert_eq!(e.0, delay * 2);
    }
}

#[test]
#[serial]
fn a_zero_delay_relay_is_fifo_with_and_without_a_task() {
    for spawned in [false, true] {
        let (log_c, _) = relay(spawned, None);
        assert_eq!(kinds(&log_c), [1, 2, 3], "spawned = {spawned}");
        assert!(log_c.lock().unwrap().iter().all(|e| e.0 == Duration::ZERO));
    }
}

/// The receiving task runs when the message is delivered, not when it is sent.
#[test]
#[serial]
fn a_mailbox_task_wakes_at_delivery_not_at_send() {
    let mut sim = Sim::new(());
    let log_b = Log::default();
    let rx_a = sim.xnode_simple("alice", LogReceiver(Log::default()));
    let (mtx, mrx) = tokio::sync::mpsc::unbounded_channel();
    let rx_b = sim.xnode_simple(
        "bob",
        Mailbox {
            tx: mtx,
            rx: TakeOnce::new(mrx),
            log: log_b.clone(),
        },
    );
    let ch = sim.channel("chan", FixedDelay(DELAY));
    let tx_a = ch.attach(&rx_a).unwrap();
    let _tx_b = ch.attach(&rx_b).unwrap();
    rx_a.node().add(SendOnSimStart(
        tx_a.erased(),
        TakeOnce::new(vec![(Message::default().with_kind(101), None)]),
    ));
    let _ = sim.build().run().assert_no_err();

    let log_b = &log_b.lock().unwrap()[..];
    assert_eq!(log_b.len(), 1);
    assert_eq!(log_b[0].1.send_time, SimTime::ZERO);
    assert_eq!(log_b[0].0, DELAY, "the task ran at the delivery time");
}
