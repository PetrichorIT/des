use serde_norway::Value;
use serial_test::serial;

use crate::{
    node::{
        Node,
        members::{Members, Prop, config::ConfigError},
    },
    object,
    world::World,
};

struct Ethernet {
    mtu: Prop<u32>,
}

object!(Ethernet: Members);
members!(Ethernet as "Ethernet" {
   "mtu" => mtu = 1,
});

#[test]
#[serial]
fn members() -> Result<(), ConfigError> {
    let world = World::headless();
    let node = Node::unnamed(&world);
    let eth = node.add(Ethernet {
        mtu: Prop::construct_only(520),
    });

    assert_eq!(eth.mtu.get(), 520);
    node.config_set("Ethernet", "mtu", &Value::from(12_000))?;
    assert_eq!(eth.mtu.get(), 12_000);
    Ok(())
}
