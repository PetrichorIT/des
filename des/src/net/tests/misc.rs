use super::*;

#[test]
fn the_erased_channel_answers_the_same_topology_questions() {
    let world = World::headless();
    let ch = Channel::new(FixedDelay(DELAY), &world);
    let (_na, a) = device("a", &world);
    let (_nb, b) = device("b", &world);
    let ta = ch.attach(&a).unwrap();
    let tb = ch.attach(&b).unwrap();
    let erased: Channel = ch.erased();

    assert_eq!(erased.peers(&ta.endpoint()), [tb.endpoint()]);
    assert_eq!(erased.receiver(&tb.endpoint()).unwrap().uid(), b.uid());

    assert!(erased.detach(&tb.endpoint()));
    assert!(!tb.is_attached() && erased.peers(&ta.endpoint()).is_empty());
}

#[test]
fn a_cloned_tx_is_the_same_endpoint() {
    let world = World::headless();
    let ch = Channel::new(FixedDelay(DELAY), &world);
    let (_n, d) = device("a", &world);
    let tx = ch.attach(&d).unwrap();
    let copy = tx.clone();
    copy.detach();
    assert!(!tx.is_attached(), "one endpoint, two handles");
    tx.detach();
}

#[test]
#[serial]
fn a_broadcast_to_a_thousand_endpoints_delivers_999_copies() {
    let mut sim = Sim::new(());
    let (log_sender, log_rest) = (Log::default(), Log::default());
    let sender = sim.simple_node("n0", LogReceiver(log_sender.clone()));
    let ch = sim.channel("chan", FixedDelay(DELAY));
    let tx = ch.attach(&sender).unwrap();
    for i in 1..1000 {
        let rx = sim.simple_node(&format!("n{i}"), LogReceiver(log_rest.clone()));
        ch.attach(&rx).unwrap();
    }
    sender.node().add(SendOnSimStart(
        tx.erased(),
        TakeOnce::new(vec![(Message::default().with_kind(1), None)]),
    ));
    let _ = sim.build().run().assert_no_err();

    assert!(log_sender.lock().unwrap().is_empty(), "no loopback");
    let log_rest = &log_rest.lock().unwrap()[..];
    assert_eq!(log_rest.len(), 999);
    assert!(
        log_rest
            .iter()
            .all(|e| e.1.dst.is_none() && e.1.src == Some(tx.endpoint()) && e.0 == DELAY)
    );
}
