use crate::world::World;

use super::*;

/// One device with two ports: the endpoints differ, the ports can talk to each other, and the device hears both.
#[test]
#[serial]
fn one_device_attached_twice_has_two_independent_endpoints() {
    let mut sim = Sim::new(());
    let (log_a, log_b) = (Log::default(), Log::default());
    let rx_a = sim.simple_node("alice", LogReceiver(log_a.clone()));
    let rx_b = sim.simple_node("bob", LogReceiver(log_b.clone()));
    let ch = sim.channel("chan", FixedDelay(DELAY));
    let tx_a1 = ch.attach(&rx_a).unwrap();
    let tx_a2 = ch.attach(&rx_a).unwrap();
    let _tx_b = ch.attach(&rx_b).unwrap();
    assert_ne!(tx_a1.endpoint(), tx_a2.endpoint());

    rx_a.node().add(SendOnSimStart(
        tx_a1.erased(),
        TakeOnce::new(vec![
            (Message::default().with_kind(101), Some(tx_a2.endpoint())), // alice to herself, through her other port
            (Message::default().with_kind(102), None), // broadcast: the other port and bob, not port 1
        ]),
    ));
    let _ = sim.build().run().assert_no_err();

    let log_a = &log_a.lock().unwrap()[..];
    assert_eq!(
        log_a.iter().map(|e| e.1.kind).collect::<Vec<_>>(),
        [101, 102]
    );
    assert_eq!(log_a[0].1.src, Some(tx_a1.endpoint()));
    assert_eq!(log_a[0].1.dst, Some(tx_a2.endpoint()));
    assert_eq!(kinds(&log_b), [102]);
}

#[test]
#[serial]
fn one_device_on_two_channels_has_no_crosstalk() {
    let mut sim = Sim::new(());
    let (log_a, log_b, log_c) = (Log::default(), Log::default(), Log::default());
    let rx_a = sim.simple_node("alice", LogReceiver(log_a.clone()));
    let rx_b = sim.simple_node("bob", LogReceiver(log_b.clone()));
    let rx_c = sim.simple_node("carol", LogReceiver(log_c.clone()));
    let (ch1, ch2) = (
        sim.channel("ch1", FixedDelay(DELAY)),
        sim.channel("ch2", FixedDelay(DELAY)),
    );
    let _a1 = ch1.attach(&rx_a).unwrap();
    let _a2 = ch2.attach(&rx_a).unwrap();
    let tx_b = ch1.attach(&rx_b).unwrap();
    let tx_c = ch2.attach(&rx_c).unwrap();

    rx_b.node().add(SendOnSimStart(
        tx_b.erased(),
        TakeOnce::new(vec![(Message::default().with_kind(1), None)]),
    ));
    rx_c.node().add(SendOnSimStart(
        tx_c.erased(),
        TakeOnce::new(vec![(Message::default().with_kind(2), None)]),
    ));
    let _ = sim.build().run().assert_no_err();

    assert_eq!(kinds(&log_a), [1, 2], "alice hears both channels");
    assert!(
        log_b.lock().unwrap().is_empty(),
        "bob is not on carol's channel"
    );
    assert!(
        log_c.lock().unwrap().is_empty(),
        "carol is not on bob's channel"
    );
}

#[test]
fn a_pointer_to_a_trait_view_can_be_attached() {
    let world = World::headless();
    let (_n, rx) = device("a", &world);
    let view: Ptr<dyn Receiver> = rx.cast::<dyn Receiver>().unwrap();
    let ch = Channel::new(FixedDelay(DELAY), &world);
    let tx = ch.attach(&view).unwrap();
    assert_eq!(
        tx.endpoint().owner,
        rx.uid(),
        "the endpoint belongs to the object, whichever view attached it"
    );
}

/// A device detaches itself while receiving. Its answer (sent before) still arrives, the next message to it is dropped.
#[test]
#[serial]
fn detaching_from_inside_receive() {
    let mut sim = Sim::new(());
    let (log_a, log_b, log_c) = (Log::default(), Log::default(), Log::default());
    let rx_a = sim.simple_node("alice", LogReceiver(log_a.clone()));
    let rx_b = sim.simple_node(
        "bob",
        LeaveOnReceive {
            log: log_b.clone(),
            tx: OnceLock::new(),
        },
    );
    let rx_c = sim.simple_node("carol", LogReceiver(log_c.clone()));
    let ch = sim.channel("chan", FixedDelay(DELAY));
    let tx_a = ch.attach(&rx_a).unwrap();
    let tx_b = ch.attach(&rx_b).unwrap();
    let _tx_c = ch.attach(&rx_c).unwrap();
    rx_b.tx.set(tx_b.erased()).ok();

    rx_a.node().add(SendOnSimStart(
        tx_a.erased(),
        TakeOnce::new(vec![
            (Message::default().with_kind(101), None),
            (Message::default().with_kind(102), None),
        ]),
    ));
    let _ = sim.build().run().assert_no_err();

    assert_eq!(
        kinds(&log_b),
        [101],
        "bob left while receiving the first message; the second is dropped"
    );
    assert_eq!(kinds(&log_c), [101, 102]);
    let log_a = &log_a.lock().unwrap()[..];
    assert_eq!(log_a.len(), 1);
    assert_eq!(
        log_a[0].1.kind, 99,
        "bob's answer, sent before he left, still arrives"
    );
    assert_eq!(log_a[0].1.send_time, DELAY);
    assert_eq!(log_a[0].0, DELAY * 2);
    assert!(!tx_b.is_attached());
}

/// `on_attach` is shown live, attached endpoints only; `receiver` forgets detached ones.
#[test]
fn on_attach_sees_only_live_attached_endpoints() {
    let world = World::headless();
    let ch = Channel::new(RecordAttach::default(), &world);
    let (_na, a) = device("a", &world);
    let (nb, b) = device("b", &world);
    let (nc, c) = device("c", &world);
    let (_nd, d) = device("d", &world);
    let ta = ch.attach(&a).unwrap();
    let tb = ch.attach(&b).unwrap();
    let _tc = ch.attach(&c).unwrap();
    tb.detach();
    assert!(ch.receiver(&tb.endpoint()).is_none() && ch.receiver(&ta.endpoint()).is_some());
    drop((nc, c)); // c's device dies
    let _td = ch.attach(&d).unwrap();

    let seen = ch.medium().seen.lock().unwrap();
    assert_eq!(seen.iter().map(Vec::len).collect::<Vec<_>>(), [0, 1, 2, 1]);
    assert_eq!(
        seen[3],
        [ta.endpoint()],
        "neither the detached b nor the dead c"
    );
    let _ = nb;
}

//
// # Topology
//

#[test]
fn neighbor_pairs_of_n_endpoints() {
    let world = World::headless();
    for n in [1usize, 2, 5] {
        let ch = Channel::new(FixedDelay(DELAY), &world);
        let devs: Vec<_> = (0..n).map(|i| device(&format!("d{i}"), &world)).collect();
        for (_, d) in &devs {
            ch.attach(d).unwrap();
        }
        let total: usize = devs.iter().map(|(node, _)| node.neighbors().len()).sum();
        assert_eq!(total, n * (n - 1), "n = {n}");
    }
}

#[test]
fn a_node_without_ports_has_an_empty_topology() {
    let world = World::headless();
    let (node, _rx) = device("lonely", &world);
    assert!(node.ports().is_empty() && node.neighbors().is_empty());
}

#[test]
fn two_devices_on_one_node_and_one_channel_see_each_other() {
    let world = World::headless();
    let ch = Channel::new(FixedDelay(DELAY), &world);
    let node = Node::new_in("n".into(), &world);
    let d1 = node.add(LogReceiver(Log::default()));
    let d2 = node.add(LogReceiver(Log::default()));
    let t1 = ch.attach(&d1).unwrap();
    let t2 = ch.attach(&d2).unwrap();

    let links = node.neighbors();
    assert_eq!(links.len(), 2);
    assert!(
        links.iter().all(|l| l.peer_node().unwrap().same(&node)),
        "the peer node is the node itself"
    );
    assert!(
        links
            .iter()
            .any(|l| l.local == t1.endpoint() && l.peer == t2.endpoint())
    );
    assert!(
        links
            .iter()
            .any(|l| l.local == t2.endpoint() && l.peer == t1.endpoint())
    );
}

#[test]
fn neighbors_shrink_when_a_peer_detaches_or_dies() {
    let world = World::headless();
    let ch = Channel::new(FixedDelay(DELAY), &world);
    let (na, a) = device("a", &world);
    let (nb, b) = device("b", &world);
    let (nc, c) = device("c", &world);
    ch.attach(&a).unwrap();
    let tb = ch.attach(&b).unwrap();
    ch.attach(&c).unwrap();
    assert_eq!(na.neighbors().len(), 2);

    tb.detach();
    assert_eq!(na.neighbors().len(), 1, "b detached");
    assert!(nb.neighbors().is_empty(), "and b has no neighbors any more");

    drop((nc, c));
    assert!(na.neighbors().is_empty(), "c died");
}
