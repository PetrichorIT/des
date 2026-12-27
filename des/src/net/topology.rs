//! Topology information
use std::sync::{Arc, Mutex};

use crate::node::Node;

use super::{Endpoint, Tx};

/// Framework-owned object, one per node (more after merges): the `Tx` of every device
/// attached from this node. Cleared by `at_sim_end` (when the node was started).
struct Ports(Mutex<Vec<Tx>>);
object!(Ports; { fn at_sim_end(&self) { self.0.lock().unwrap().clear(); } });

static FIND_OR_ADD: Mutex<()> = Mutex::new(());

impl Node {
    /// Every port attached from `node`, in attach order.
    pub fn ports(self: &Arc<Self>) -> Vec<Tx> {
        self.get_all::<Ports>()
            .iter()
            .flat_map(|p| p.0.lock().ok().map_or_default(|v| v.clone()))
            .collect()
    }

    /// Every (local port, peer port, peer node) reachable from `node`.
    pub fn neighbors(self: &Arc<Self>) -> Vec<Link> {
        let mut out = Vec::new();
        for tx in self.ports() {
            for peer in tx.peers() {
                if let Some(p) = tx.channel().receiver(&peer) {
                    out.push(Link {
                        local: tx.endpoint(),
                        peer,
                        peer_node: p.node(),
                    });
                }
            }
        }
        out
    }

    pub(super) fn record_port(self: &Arc<Node>, tx: &Tx) {
        let _g = FIND_OR_ADD.lock().unwrap();
        let ports = match self.get_all::<Ports>().into_iter().next() {
            Some(p) => p,
            None => self.add(Ports(Mutex::new(Vec::new()))),
        };
        ports.0.lock().unwrap().push(tx.clone());
    }

    pub(super) fn forget_port(self: &Arc<Self>, ep: &Endpoint) {
        for p in self.get_all::<Ports>() {
            p.0.lock().unwrap().retain(|t| t.endpoint() != *ep);
        }
    }
}

/// A topology link.
#[derive(Debug, Clone)]
pub struct Link {
    /// The local endpoint.
    pub local: Endpoint,
    /// The remote endpoint
    pub peer: Endpoint,
    /// The peer node.
    pub peer_node: Arc<Node>,
}
