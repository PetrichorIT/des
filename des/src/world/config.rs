//! Global config API
use serde_norway::{Mapping, Value};

use crate::{
    node::members::{config::ConfigError, yaml},
    world::{PANIC_FAILED_LOCK, World},
};

impl World {
    /// Sets a config variable.
    pub fn config_set(
        &self,
        node_selector: &str,
        ty_selector: &str,
        prop: &str,
        value: &Value,
    ) -> Result<(), ConfigError> {
        let nodes = self.nodes(node_selector);
        for node in nodes {
            node.config_set(ty_selector, prop, value)?;
        }
        Ok(())
    }

    /// Applies a config file.
    pub fn config_apply(&self, doc: &Value) -> Result<(), ConfigError> {
        let bad = |why: &str| ConfigError::BadDocument(why.into());
        let types = yaml::map_entries(doc).ok_or_else(|| {
            bad("expected a mapping of node names to per-node configuration maps")
        })?;

        for (node_selector, props) in types {
            for node in self.nodes(&node_selector) {
                node.config_apply(props)?;
            }
        }

        Ok(())
    }

    /// Dumps a config file.
    pub fn config_dump(&self) -> Value {
        let mut mapping = Mapping::new();
        for node in self.nodes.lock().expect(PANIC_FAILED_LOCK).iter() {
            mapping.insert(Value::String(node.path().to_string()), node.config_dump());
        }
        Value::Mapping(mapping)
    }
}
