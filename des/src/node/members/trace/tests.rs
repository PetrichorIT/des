use std::sync::{Arc, Mutex};

use serial_test::serial;

use crate::{
    Sim,
    node::{
        Me,
        members::{Prop, trace::TracedProp},
    },
};

struct Eth {
    me: Me<Self>,
    mtu: TracedProp<u16>,
    name: Prop<String>,
    up: Prop<bool>,
    ports: Prop<u8>,
}
component!(Eth { me } as "net::Eth"; members {
    "Mtu"   => mtu: "payload size" = 1500u16,
    "Name"  => name: "device name",
    "Up"    => up,
    "Ports" => ports: "fixed at start" = 4u8,
});

impl Eth {
    fn new() -> Self {
        Eth {
            me: Me::new(),
            mtu: Prop::new(1500).traced(),
            name: Prop::new("eth".to_string()),
            up: Prop::new(false),
            ports: Prop::construct_only(4),
        }
    }
}

#[test]
#[serial]
fn traced_prop_updates() {
    let mut sim = Sim::new();
    let eth = sim.simple_node("alice", Eth::new());
    let node = eth.node();

    let log = Arc::new(Mutex::new(Vec::<u16>::new()));
    let out = log.clone();
    let guard = node
        .trace_prop_typed("net::Eth", "Mtu", move |_ctx, _old, new| {
            log.lock().unwrap().push(*new)
        })
        .unwrap();

    eth.mtu.set(10).unwrap();
    eth.mtu.set(20).unwrap();
    eth.mtu.set(30).unwrap();

    assert_eq!(*out.lock().unwrap(), [10, 20, 30]);

    drop(guard);

    eth.mtu.set(40).unwrap();
    eth.mtu.set(50).unwrap();

    assert_eq!(*out.lock().unwrap(), [10, 20, 30]);
}
