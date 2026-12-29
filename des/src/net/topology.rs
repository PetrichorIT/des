//! Topology information
use std::{
    borrow::Borrow,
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
            let (local, chan) = (tx.endpoint(), tx.channel());
            for peer in tx.peers() {
                if connected(chan, &local, &peer) {
                    out.push(Link {
                        local,
                        peer,
                        chan: chan.clone(),
                    });
                }
            }
        }
        out
    }

    pub(super) fn record_port(self: &Arc<Node>, tx: &Tx) {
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
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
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
    #[must_use]
    pub fn nodes(&self) -> &[NodePtr] {
        &self.nodes
    }

    /// The observed channels.
    #[must_use]
    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    #[allow(clippy::unused_self)]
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
    ///
    /// # Panics
    ///
    /// This function panics if the graph grows to large.
    #[must_use]
    pub fn clique(&self) -> UnGraph<NodePtr, Link> {
        // Enssure the API call order is reproducable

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
                            Link {
                                local: ea.ep,
                                peer: eb.ep,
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

fn connected(chan: &Channel, a: &Endpoint, b: &Endpoint) -> bool {
    let (x, y) = if a.id <= b.id { (a, b) } else { (b, a) };
    debug_assert_eq!(
        chan.medium().is_connected(a, b),
        chan.medium().is_connected(b, a),
        "Medium::is_connected must be symmetric"
    );
    chan.medium().is_connected(x, y)
}

/// A vertex that can represent both nodes and transmission domains.
#[derive(Debug, Clone)]
pub enum Vertex {
    /// A node vertex in the graph.
    Node(NodePtr),
    /// A transmission domain.
    Channel(Channel),
}

/// `local` can reach `peer` over `chan`: two connected endpoints of one channel, seen from `local`.
///
/// `C` is how the channel is held: an owned [`Channel`] (the default, for storing) or a `&Channel`
/// ([`LinkRef`], for iterating without cloning handles).
#[derive(Debug, Clone, Copy)]
pub struct Link<C = Channel> {
    /// The endpoint the link starts at.
    pub local: Endpoint,
    /// The endpoint it reaches.
    pub peer: Endpoint,
    /// The transmission domain that carries it.
    pub chan: C,
}

/// A [`Link`] that borrows its channel.
pub type LinkRef<'a> = Link<&'a Channel>;

impl<C: Borrow<Channel>> Link<C> {
    /// The channel.
    pub fn channel(&self) -> &Channel {
        self.chan.borrow()
    }

    /// The node that owns `peer`; `None` if its receiver is gone.
    pub fn peer_node(&self) -> Option<NodePtr> {
        self.channel().receiver(&self.peer).map(|p| p.node())
    }

    /// The same link without taking ownership of the channel.
    pub fn borrowed(&self) -> LinkRef<'_> {
        Link {
            local: self.local,
            peer: self.peer,
            chan: self.channel(),
        }
    }

    /// The same link seen from the other end.
    pub fn reversed(&self) -> LinkRef<'_> {
        Link {
            local: self.peer,
            peer: self.local,
            chan: self.channel(),
        }
    }

    /// An owned copy (clones the channel handle).
    pub fn to_link(&self) -> Link {
        Link {
            local: self.local,
            peer: self.peer,
            chan: self.channel().clone(),
        }
    }
}
