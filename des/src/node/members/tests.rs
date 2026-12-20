use serde_norway::Value;

use crate::{
    node::{
        Node,
        members::{Members, Prop, config::ConfigError},
    },
    object,
};

struct Ethernet {
    mtu: Prop<u32>,
}

object!(Ethernet: Members);
members!(Ethernet as "Ethernet" {
   "mtu" => mtu = 1,
});

#[test]
fn members() -> Result<(), ConfigError> {
    Ok(())
}
