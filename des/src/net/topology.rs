//! Topology information
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use petgraph::graph::{NodeIndex, UnGraph};

use crate::{
    net::{Channel, ChannelCore, medium::Medium},
    node::{Node, NodePtr},
    world::World,
};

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

/// A snapshop of the simulation topology
#[derive(Debug)]
pub struct Topology {
    nodes: Vec<NodePtr>,
    channels: Vec<Channel>,
    ends: Vec<End>, // End { node: u32, chan: u32, ep: Endpoint }

    by_chan: Vec<Vec<u32>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct End {
    node: u32,
    chan: u32,
    ep: Endpoint,
}

impl World {
    /// Retrieves a snapshot of the current topology.
    #[must_use]
    pub fn topology(&self) -> Topology {
        Topology::collect(self)
    }
}

impl Topology {
    /// Retrieves a snapshot of the current topology.
    #[must_use]
    pub fn collect(world: &World) -> Self {
        let mut all = world.nodes();
        all.sort_by_key(|n| n.id());

        // (1) Add nodes that are not just pure channels
        // TODO: make detection different to allow for custom channel objects
        let mut nodes = Vec::new();
        for n in &all {
            let plumbing = n.get_all::<ChannelCore>().len() + n.get_all::<dyn Medium>().len();
            if n.member_count() > plumbing {
                nodes.push(n.clone());
            }
        }

        // (2) Map NodeID to node-list-index (will be NodeIndex)
        let node_ix: HashMap<u32, u32> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id(), i as u32))
            .collect();

        let mut channels = Vec::new();
        let mut ends = Vec::new();
        for n in &all {
            for core in n.get_all::<ChannelCore>() {
                let Some(chan) = Channel::from_core(core) else {
                    continue;
                };

                let j = channels.len() as u32;
                for ep in chan.endpoints() {
                    if let Some(&i) = node_ix.get(&ep.owner.node) {
                        ends.push(End {
                            node: i,
                            chan: j,
                            ep,
                        });
                    }
                }
                channels.push(chan);
            }
        }

        Self::from_parts(nodes, channels, ends)
    }

    /// Build the indices from raw parts (`ends` must reference valid node/channel positions).
    #[must_use]
    fn from_parts(nodes: Vec<NodePtr>, channels: Vec<Channel>, ends: Vec<End>) -> Self {
        let mut by_chan = vec![Vec::new(); channels.len()];
        for (k, e) in ends.iter().enumerate() {
            by_chan[e.chan as usize].push(k as u32);
        }

        Topology {
            nodes,
            channels,
            ends,
            by_chan,
        }
    }

    /// The observed nodes.
    pub fn nodes(&self) -> &[NodePtr] {
        &self.nodes
    }

    /// The observed channels.
    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    fn node_vertex(&self, i: u32) -> NodeIndex {
        NodeIndex::new(i as usize)
    }
    fn chan_vertex(&self, j: u32) -> NodeIndex {
        NodeIndex::new(self.nodes.len() + j as usize)
    }

    /// Retrieves a full detail graph.
    #[must_use]
    pub fn bipartite(&self) -> UnGraph<Vertex, Endpoint> {
        let mut g = UnGraph::with_capacity(self.nodes.len() + self.channels.len(), self.ends.len());
        for n in &self.nodes {
            g.add_node(Vertex::Node(n.clone()));
        }
        for c in &self.channels {
            g.add_node(Vertex::Channel(c.clone()));
        }
        for e in &self.ends {
            g.add_edge(self.node_vertex(e.node), self.chan_vertex(e.chan), e.ep);
        }
        g
    }

    /// Reachability graph.
    #[must_use]
    pub fn clique(&self) -> UnGraph<NodePtr, TopologyLink> {
        // Enssure the API call order is reproducable
        fn connected(chan: &Channel, a: &Endpoint, b: &Endpoint) -> bool {
            let (x, y) = if a.id <= b.id { (a, b) } else { (b, a) };
            chan.medium().is_connected(x, y)
        }

        let mut g = UnGraph::with_capacity(self.nodes.len(), 0);
        for n in &self.nodes {
            g.add_node(n.clone());
        }
        for (j, idxs) in self.by_chan.iter().enumerate() {
            let chan = &self.channels[j];
            assert!(idxs.len() < 64, "state explosion");
            for (a, &ia) in idxs.iter().enumerate() {
                for &ib in &idxs[a + 1..] {
                    let (ea, eb) = (&self.ends[ia as usize], &self.ends[ib as usize]);
                    if ea.node != eb.node && connected(chan, &ea.ep, &eb.ep) {
                        g.add_edge(
                            self.node_vertex(ea.node),
                            self.node_vertex(eb.node),
                            TopologyLink {
                                peers: [ea.ep, eb.ep],
                                chan: chan.clone(),
                            },
                        );
                    }
                }
            }
        }
        g
    }

    // pub fn wires(&self) -> UnGraph<NodePtr, Channel>; // degree-2 channels only
}

/// A vertex that can represent both nodes and transmission domains.
#[derive(Debug, Clone)]
pub enum Vertex {
    /// A node vertex in the graph.
    Node(NodePtr),
    /// A transmission domain.
    Channel(Channel),
}

/// A link in a simplified reachability graph.
#[derive(Debug, Clone)]
pub struct TopologyLink {
    /// The peers this links connects
    pub peers: [Endpoint; 2],
    /// The transmission domain which facilitates this connection.
    pub chan: Channel,
}
